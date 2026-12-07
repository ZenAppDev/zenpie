//! Layer A（`inproc`）：Stage 0–2 守门衔接能力槽位总线（`SlotBus`）端到端场景。
//!
//! 场景目录对照见 `docs/architecture/06-e2e-testing.md` §2.2。

#![forbid(unsafe_code)]

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use zenpie_e2e::{
    E2eWorld, GateLatch, PluginSpec, chain_handler, echo_handler, fn_handler, utf8_body,
};
use zenpie_host::bus::{BusError, CallContext, EntityError, ErrorCode, PluginError};
use zenpie_host::{Activation, Slot};

/// E2E-BUS-001: 清单驱动 `use_slots` 白名单授权放行、越权零泄露拒绝与停用即时撤权。
#[tokio::test]
async fn e2e_bus_001_manifest_driven_use_slots_grant_denial_and_revocation() {
    let mut world = E2eWorld::new("E2E-BUS-001");

    // Given：磁盘装入三层独占插件：router 只声明可调 mcp（未声明 websearch），mcp 声明可调 websearch。
    world.given_plugin(PluginSpec::new("router-core", Slot::Router).use_slots(&[Slot::Mcp]));
    world.given_plugin(PluginSpec::new("mcp-hub", Slot::Mcp).use_slots(&[Slot::Websearch]));
    world.given_plugin(PluginSpec::new("websearch-hub", Slot::Websearch));
    world.given_active(&["router-core", "mcp-hub", "websearch-hub"]);
    world.given_trusted(&["router-core", "mcp-hub", "websearch-hub"]);

    // When：从磁盘跑完 Stage 0–2 并将 Ready 清单授权同步到 SlotBus。
    let boot = world.when_boot_gate();
    assert_eq!(
        boot.ready_ids(),
        vec!["mcp-hub", "router-core", "websearch-hub"]
    );
    world.when_sync_bus_grants(&boot);

    let ws_calls = Arc::new(AtomicUsize::new(0));
    let bus = Arc::clone(world.bus());
    bus.activate(
        Slot::Router,
        "router-core",
        chain_handler(Arc::clone(&bus), Slot::Mcp),
    )
    .expect("激活 router");
    bus.activate(
        Slot::Mcp,
        "mcp-hub",
        chain_handler(Arc::clone(&bus), Slot::Websearch),
    )
    .expect("激活 mcp");
    bus.activate(
        Slot::Websearch,
        "websearch-hub",
        echo_handler("ws", Arc::clone(&ws_calls)),
    )
    .expect("激活 websearch");

    // Then 1：沿清单已授权路径 `host -> router -> mcp -> websearch` 调用畅通。
    let ok = bus
        .invoke(&CallContext::host(), Slot::Router, "query", b"zenpie")
        .await;
    assert_eq!(utf8_body(ok), "ws:query:zenpie");
    assert_eq!(ws_calls.load(Ordering::SeqCst), 1);

    // When / Then 2：`router-core` 试图绕过 `mcp` 直调未声明的 `websearch`（以及未激活的 `skills`），
    // 必须在触达目标前即被拦截为 `capability-denied`，且不泄露目标槽位是否激活。
    bus.activate(
        Slot::Router,
        "router-core",
        chain_handler(Arc::clone(&bus), Slot::Websearch),
    )
    .expect("重挂 router 尝试越权直调 websearch");
    let err_ws = bus
        .invoke(&CallContext::host(), Slot::Router, "query", b"bypass")
        .await
        .expect_err("越权直调 websearch 必须被拒");
    assert_eq!(
        err_ws,
        BusError::CapabilityDenied {
            caller: "router-core".to_string(),
            slot: Slot::Websearch,
        }
    );
    assert_eq!(err_ws.code().as_wit(), "capability-denied");
    assert_eq!(
        ws_calls.load(Ordering::SeqCst),
        1,
        "被拒调用不得触达目标插件"
    );

    bus.activate(
        Slot::Router,
        "router-core",
        chain_handler(Arc::clone(&bus), Slot::Skills),
    )
    .expect("重挂 router 尝试探测未激活 skills");
    let err_skills = bus
        .invoke(&CallContext::host(), Slot::Router, "probe", b"")
        .await
        .expect_err("越权探测未激活槽位同样必须返回 capability-denied");
    assert_eq!(err_skills.code(), ErrorCode::CapabilityDenied);

    // When / Then 3：用户在配置中停用 `mcp-hub` 并重新同步 Stage 2 授权，总线立即收回 `mcp-hub` 的调用权。
    world.when_disable("mcp-hub");
    let after_disable = world.when_boot_gate();
    world.when_sync_bus_grants(&after_disable);

    let revoked_err = bus
        .invoke(&CallContext::host(), Slot::Mcp, "query", b"after-disable")
        .await
        .expect_err("mcp-hub 被撤权后不得继续转调 websearch");
    assert_eq!(
        revoked_err,
        BusError::CapabilityDenied {
            caller: "mcp-hub".to_string(),
            slot: Slot::Websearch,
        }
    );
}

/// E2E-BUS-002: 跨槽位调用链防环检测、最大跳数上限与截止时间预算透传。
#[tokio::test(start_paused = true)]
async fn e2e_bus_002_cycle_detection_max_hops_and_deadline_propagation() {
    let mut world = E2eWorld::new("E2E-BUS-002");
    world.given_bus_max_hops(2);

    // Given：四个独占插件均经磁盘 Stage 0–2 放行并按清单同步授权。
    world.given_plugin(PluginSpec::new("router-core", Slot::Router).use_slots(&[Slot::Mcp]));
    world.given_plugin(
        PluginSpec::new("mcp-hub", Slot::Mcp).use_slots(&[Slot::Router, Slot::Websearch]),
    );
    world
        .given_plugin(PluginSpec::new("websearch-hub", Slot::Websearch).use_slots(&[Slot::Skills]));
    world.given_plugin(PluginSpec::new("skills-hub", Slot::Skills));
    world.given_active(&["router-core", "mcp-hub", "websearch-hub", "skills-hub"]);
    world.given_trusted(&["router-core", "mcp-hub", "websearch-hub", "skills-hub"]);

    let boot = world.when_boot_gate();
    world.when_sync_bus_grants(&boot);

    // When / Then 1：构造 `router -> mcp -> router` 环路，总线立即检出并返回完整环路径。
    let bus = Arc::clone(world.bus());
    bus.activate(
        Slot::Router,
        "router-core",
        chain_handler(Arc::clone(&bus), Slot::Mcp),
    )
    .expect("激活 router");
    bus.activate(
        Slot::Mcp,
        "mcp-hub",
        chain_handler(Arc::clone(&bus), Slot::Router),
    )
    .expect("激活回调成环的 mcp");

    let cycle_err = bus
        .invoke(&CallContext::host(), Slot::Router, "loop", b"")
        .await
        .expect_err("环路调用必须被拦截");
    assert_eq!(
        cycle_err,
        BusError::CycleDetected {
            path: vec![
                "router-core".to_string(),
                "mcp-hub".to_string(),
                "router-core".to_string(),
            ],
        }
    );
    assert_eq!(cycle_err.code().as_wit(), "invalid-input");

    // When / Then 2：消除环路改为无环三跳 `host -> router(1) -> mcp(2) -> websearch(3 > max_hops=2)`。
    bus.activate(
        Slot::Mcp,
        "mcp-hub",
        chain_handler(Arc::clone(&bus), Slot::Websearch),
    )
    .expect("切换 mcp -> websearch");
    bus.activate(
        Slot::Websearch,
        "websearch-hub",
        echo_handler("ws", Arc::new(AtomicUsize::new(0))),
    )
    .expect("激活 websearch");

    let hops_err = bus
        .invoke(&CallContext::host(), Slot::Router, "deep", b"")
        .await
        .expect_err("超出最大跳数必须被拒");
    assert_eq!(hops_err, BusError::MaxHopsExceeded { max: 2 });

    // When / Then 3：在暂停时钟下注入 3 秒预算调用挂起 30 秒的慢下游，无需真实墙钟等待即精确超时。
    bus.activate(
        Slot::Mcp,
        "mcp-hub",
        fn_handler(|_ctx, _method, _payload| async move {
            tokio::time::sleep(Duration::from_secs(30)).await;
            Ok(b"late".to_vec())
        }),
    )
    .expect("激活慢速 mcp");

    let ctx = CallContext::host().with_budget(Duration::from_secs(3));
    let timeout_err = bus
        .invoke(&ctx, Slot::Router, "slow", b"")
        .await
        .expect_err("上游超时预算必须逐跳透传并中止慢调用");
    assert_eq!(timeout_err, BusError::Timeout);
    assert_eq!(timeout_err.code().as_wit(), "timeout");
}

/// E2E-BUS-003: 独占槽位 `ArcSwap` 无停机原子切换与旧代在途请求排空。
#[tokio::test]
async fn e2e_bus_003_exclusive_slot_atomic_cutover_and_inflight_drain() {
    let mut world = E2eWorld::new("E2E-BUS-003");

    // Given：安装两个 `websearch` 独占候选插件并完成信任确认，初始仅启用 `websearch-hub`（第 1 代）。
    world.given_plugin(PluginSpec::new("websearch-hub", Slot::Websearch));
    world.given_plugin(PluginSpec::new("websearch-searx", Slot::Websearch));
    world.given_trusted(&["websearch-hub", "websearch-searx"]);
    world.given_active(&["websearch-hub"]);

    let initial_boot = world.when_boot_gate();
    assert_eq!(initial_boot.ready_ids(), vec!["websearch-hub"]);

    let latch = Arc::new(GateLatch::new());
    let latch_for_gen1 = Arc::clone(&latch);
    let bus = Arc::clone(world.bus());
    let prev = bus
        .activate(
            Slot::Websearch,
            "websearch-hub",
            fn_handler(move |_ctx, method, payload| {
                let latch = Arc::clone(&latch_for_gen1);
                async move {
                    latch.enter_and_wait().await;
                    let q = String::from_utf8_lossy(&payload);
                    Ok(format!("gen1-hub:{method}:{q}").into_bytes())
                }
            }),
        )
        .expect("首次激活 websearch-hub");
    assert!(prev.is_none());

    // Given：第 1 代上有一个正在处理的在途慢请求。
    let bus_inflight = Arc::clone(&bus);
    let inflight_task = tokio::spawn(async move {
        bus_inflight
            .invoke(&CallContext::host(), Slot::Websearch, "search", b"inflight")
            .await
    });
    latch.wait_entered().await;

    // When：用户切换独占槽位到 `websearch-searx`，通过 Stage 2 核验后在总线上原子换代。
    world.when_disable("websearch-hub");
    world.when_enable("websearch-searx");
    let switch_boot = world.when_boot_gate();
    assert_eq!(switch_boot.ready_ids(), vec!["websearch-searx"]);

    let retired = bus
        .activate(
            Slot::Websearch,
            "websearch-searx",
            echo_handler("gen2-searx", Arc::new(AtomicUsize::new(0))),
        )
        .expect("原子切流至 websearch-searx")
        .expect("切流应交还被换下的第 1 代路由");

    // Then：新请求立刻命中第 2 代 `websearch-searx`，同时旧代保留 `inflight == 1` 等待排空。
    assert_eq!(retired.slot(), Slot::Websearch);
    assert_eq!(retired.plugin_id(), "websearch-hub");
    assert_eq!(retired.generation(), 1);
    assert_eq!(retired.inflight(), 1);

    let fresh_resp = bus
        .invoke(&CallContext::host(), Slot::Websearch, "search", b"fresh")
        .await;
    assert_eq!(utf8_body(fresh_resp), "gen2-searx:search:fresh");
    assert_eq!(
        bus.active(Slot::Websearch)
            .map(|r| (r.plugin_id, r.generation)),
        Some(("websearch-searx".to_string(), 2))
    );

    // When / Then：放行旧代在途请求，请求零丢包正常返回，且 `retired.drain` 立即排空归零。
    latch.release_all();
    let inflight_resp = inflight_task.await.expect("在途协程不应 panic");
    assert_eq!(utf8_body(inflight_resp), "gen1-hub:search:inflight");
    assert!(retired.drain(Duration::from_secs(5)).await);
    assert_eq!(retired.inflight(), 0);
}

/// E2E-BUS-004: `lazy` 插件 `Dormant` 待命、首次失败不缓存与高并发 Single-Flight 唯一实例化。
#[tokio::test]
async fn e2e_bus_004_lazy_plugin_dormant_single_flight_and_retry_after_failure() {
    let mut world = E2eWorld::new("E2E-BUS-004");

    // Given：清单声明 `activation = "lazy"` 的 `mcp-hub` 通过 Stage 0–2 校验。
    world.given_plugin(PluginSpec::new("mcp-hub", Slot::Mcp).activation(Activation::Lazy));
    world.given_active(&["mcp-hub"]);
    world.given_trusted(&["mcp-hub"]);
    let boot = world.when_boot_gate();
    assert_eq!(boot.ready_ids(), vec!["mcp-hub"]);

    let init_attempts = Arc::new(AtomicUsize::new(0));
    let fail_first = Arc::new(AtomicBool::new(true));
    let init_latch = Arc::new(GateLatch::new());
    let invoke_count = Arc::new(AtomicUsize::new(0));

    let attempts_cl = Arc::clone(&init_attempts);
    let fail_cl = Arc::clone(&fail_first);
    let latch_cl = Arc::clone(&init_latch);
    let invokes_cl = Arc::clone(&invoke_count);

    let bus = Arc::clone(world.bus());
    bus.activate_lazy(
        Slot::Mcp,
        "mcp-hub",
        Box::new(move || {
            let attempts = Arc::clone(&attempts_cl);
            let fail = Arc::clone(&fail_cl);
            let latch = Arc::clone(&latch_cl);
            let invokes = Arc::clone(&invokes_cl);
            Box::pin(async move {
                let n = attempts.fetch_add(1, Ordering::SeqCst) + 1;
                if fail.swap(false, Ordering::SeqCst) {
                    return Err(PluginError::new(
                        ErrorCode::Internal,
                        format!("transient init failure #{n}"),
                    ));
                }
                latch.enter_and_wait().await;
                Ok(echo_handler("lazy-mcp", invokes))
            })
        }),
    )
    .expect("挂载懒加载 mcp-hub");

    // Then 1：未被调用前保持 Dormant 待命态（`instantiated == false`，零初始化调用）。
    let active_before = bus.active(Slot::Mcp).expect("mcp 路由应已注册");
    assert!(!active_before.instantiated);
    assert_eq!(init_attempts.load(Ordering::SeqCst), 0);

    // When / Then 2：首次调用遭遇瞬时初始化失败，返回 `InstantiateFailed` 且失败结果不被缓存。
    let first_err = bus
        .invoke(&CallContext::host(), Slot::Mcp, "list_tools", b"")
        .await
        .expect_err("首次故障注入应返回实例化失败");
    assert!(matches!(
        first_err,
        BusError::InstantiateFailed { ref plugin, .. } if plugin == "mcp-hub"
    ));
    assert!(!bus.active(Slot::Mcp).expect("路由仍在").instantiated);
    assert_eq!(init_attempts.load(Ordering::SeqCst), 1);

    // When / Then 3：并发涌入 8 个请求，Single-Flight 锁确保底层工厂只再执行 1 次（累计 2 次）。
    let mut handles = Vec::new();
    for idx in 0..8usize {
        let bus_cl = Arc::clone(&bus);
        handles.push(tokio::spawn(async move {
            bus_cl
                .invoke(
                    &CallContext::host(),
                    Slot::Mcp,
                    "call_tool",
                    format!("req-{idx}").as_bytes(),
                )
                .await
        }));
    }

    init_latch.wait_entered().await;
    assert_eq!(init_attempts.load(Ordering::SeqCst), 2);
    init_latch.release_all();

    for (idx, handle) in handles.into_iter().enumerate() {
        let out = handle.await.expect("并发调用任务不应 panic");
        assert_eq!(utf8_body(out), format!("lazy-mcp:call_tool:req-{idx}"));
    }
    assert_eq!(
        init_attempts.load(Ordering::SeqCst),
        2,
        "8 个并发请求必须共享同一次成功实例化"
    );
    assert_eq!(invoke_count.load(Ordering::SeqCst), 8);
    assert!(bus.active(Slot::Mcp).expect("路由已激活").instantiated);
}

/// E2E-BUS-005: 多例槽位并存激活、实体 ID 跨插件冲突守门与停用卸载释放。
#[test]
fn e2e_bus_005_multi_slot_coexistence_entity_conflict_and_unregister() {
    let mut world = E2eWorld::new("E2E-BUS-005");

    // Given：两个多例 `provider` 插件同时安装、启用并确认信任。
    world.given_plugin(PluginSpec::new("provider-std", Slot::Provider));
    world.given_plugin(PluginSpec::new("provider-community", Slot::Provider));
    world.given_active(&["provider-std", "provider-community"]);
    world.given_trusted(&["provider-std", "provider-community"]);

    // When：执行 Stage 0–2 守门。
    let boot = world.when_boot_gate();

    // Then 1：与独占槽位不同，多例槽位允许 0..N 个插件同时处于 `Ready`。
    assert_eq!(boot.ready_ids(), vec!["provider-community", "provider-std"]);

    // When / Then 2：独占槽位不可注册实体 ID；多例槽位同一插件重放幂等，跨插件抢注返回 `Conflict`。
    let entities = world.bus().entities();
    assert_eq!(
        entities.register(Slot::Router, "default", "router-core"),
        Err(EntityError::NotMultiSlot(Slot::Router))
    );

    entities
        .register(Slot::Provider, "openai", "provider-std")
        .expect("provider-std 注册 openai");
    entities
        .register(Slot::Provider, "anthropic", "provider-std")
        .expect("provider-std 注册 anthropic");
    entities
        .register(Slot::Provider, "openai", "provider-std")
        .expect("同一插件热重载重复注册同一实体 ID 应幂等通过");

    let conflict = entities
        .register(Slot::Provider, "openai", "provider-community")
        .expect_err("不同插件抢注已被占用的实体 ID 必须被拒");
    assert_eq!(
        conflict,
        EntityError::Conflict {
            slot: Slot::Provider,
            entity_id: "openai".to_string(),
            owner: "provider-std".to_string(),
        }
    );
    entities
        .register(Slot::Provider, "deepseek", "provider-community")
        .expect("注册未冲突的实体 ID 应成功");

    // When / Then 3：卸载/停用 `provider-std` 释放其名下实体后，`provider-community` 可合法接管 `"openai"`。
    assert_eq!(entities.unregister_plugin("provider-std"), 2);
    assert_eq!(entities.owner(Slot::Provider, "openai"), None);
    entities
        .register(Slot::Provider, "openai", "provider-community")
        .expect("原归属插件释放后新插件可接管注册");
    assert_eq!(
        entities.owner(Slot::Provider, "openai").as_deref(),
        Some("provider-community")
    );
}
