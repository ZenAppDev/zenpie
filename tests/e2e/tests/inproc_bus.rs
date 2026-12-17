#![forbid(unsafe_code)]

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use zenpie_e2e::{
    E2eWorld, GateLatch, PluginSpec, chain_handler, echo_handler, fn_handler, utf8_body,
};
use zenpie_host::bus::{BusError, CallContext, EntityError, ErrorCode, PluginError};
use zenpie_host::{Activation, Slot};

#[tokio::test]
async fn e2e_bus_001_manifest_driven_use_slots_grant_denial_and_revocation() {
    let mut world = E2eWorld::new("E2E-BUS-001");

    world.given_plugin(PluginSpec::new("router-core", Slot::Router).use_slots(&[Slot::Mcp]));
    world.given_plugin(PluginSpec::new("mcp-hub", Slot::Mcp).use_slots(&[Slot::Skills]));
    world.given_plugin(PluginSpec::new("skills-hub", Slot::Skills));
    world.given_active(&["router-core", "mcp-hub", "skills-hub"]);
    world.given_trusted(&["router-core", "mcp-hub", "skills-hub"]);

    let boot = world.when_boot_gate();
    assert_eq!(
        boot.ready_ids(),
        vec!["mcp-hub", "router-core", "skills-hub"]
    );
    world.when_sync_bus_grants(&boot);

    let sk_calls = Arc::new(AtomicUsize::new(0));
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
        chain_handler(Arc::clone(&bus), Slot::Skills),
    )
    .expect("激活 mcp");
    bus.activate(
        Slot::Skills,
        "skills-hub",
        echo_handler("sk", Arc::clone(&sk_calls)),
    )
    .expect("激活 skills");

    let ok = bus
        .invoke(&CallContext::host(), Slot::Router, "query", b"zenpie")
        .await;
    assert_eq!(utf8_body(ok), "sk:query:zenpie");
    assert_eq!(sk_calls.load(Ordering::SeqCst), 1);

    bus.activate(
        Slot::Router,
        "router-core",
        chain_handler(Arc::clone(&bus), Slot::Skills),
    )
    .expect("重挂 router 尝试越权直调 skills");
    let err_sk = bus
        .invoke(&CallContext::host(), Slot::Router, "query", b"bypass")
        .await
        .expect_err("越权直调 skills 必须被拒");
    assert_eq!(
        err_sk,
        BusError::CapabilityDenied {
            caller: "router-core".to_string(),
            slot: Slot::Skills,
        }
    );
    assert_eq!(err_sk.code().as_wit(), "capability-denied");
    assert_eq!(
        sk_calls.load(Ordering::SeqCst),
        1,
        "被拒调用不得触达目标插件"
    );

    bus.activate(
        Slot::Router,
        "router-core",
        chain_handler(Arc::clone(&bus), Slot::Provider),
    )
    .expect("重挂 router 尝试探测 provider");
    let err_skills = bus
        .invoke(&CallContext::host(), Slot::Router, "probe", b"")
        .await
        .expect_err("越权探测未声明槽位同样必须返回 capability-denied，不泄露其路由状态");
    assert_eq!(err_skills.code(), ErrorCode::CapabilityDenied);

    world.when_disable("mcp-hub");
    let after_disable = world.when_boot_gate();
    world.when_sync_bus_grants(&after_disable);

    let revoked_err = bus
        .invoke(&CallContext::host(), Slot::Mcp, "query", b"after-disable")
        .await
        .expect_err("mcp-hub 被撤权后不得继续转调 skills");
    assert_eq!(
        revoked_err,
        BusError::CapabilityDenied {
            caller: "mcp-hub".to_string(),
            slot: Slot::Skills,
        }
    );
}

#[tokio::test(start_paused = true)]
async fn e2e_bus_002_cycle_detection_max_hops_and_deadline_propagation() {
    let mut world = E2eWorld::new("E2E-BUS-002");
    world.given_bus_max_hops(2);

    world.given_plugin(PluginSpec::new("router-core", Slot::Router).use_slots(&[Slot::Mcp]));
    world.given_plugin(
        PluginSpec::new("mcp-hub", Slot::Mcp).use_slots(&[Slot::Router, Slot::Skills]),
    );
    world.given_plugin(PluginSpec::new("skills-hub", Slot::Skills));
    world.given_active(&["router-core", "mcp-hub", "skills-hub"]);
    world.given_trusted(&["router-core", "mcp-hub", "skills-hub"]);

    let boot = world.when_boot_gate();
    world.when_sync_bus_grants(&boot);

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

    bus.activate(
        Slot::Mcp,
        "mcp-hub",
        chain_handler(Arc::clone(&bus), Slot::Skills),
    )
    .expect("切换 mcp -> skills");
    bus.activate(
        Slot::Skills,
        "skills-hub",
        echo_handler("sk", Arc::new(AtomicUsize::new(0))),
    )
    .expect("激活 skills");

    let hops_err = bus
        .invoke(&CallContext::host(), Slot::Router, "deep", b"")
        .await
        .expect_err("超出最大跳数必须被拒");
    assert_eq!(hops_err, BusError::MaxHopsExceeded { max: 2 });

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

#[tokio::test]
async fn e2e_bus_003_exclusive_slot_atomic_cutover_and_inflight_drain() {
    let mut world = E2eWorld::new("E2E-BUS-003");

    world.given_plugin(PluginSpec::new("mcp-hub", Slot::Mcp));
    world.given_plugin(PluginSpec::new("mcp-community", Slot::Mcp));
    world.given_trusted(&["mcp-hub", "mcp-community"]);
    world.given_active(&["mcp-hub"]);

    let initial_boot = world.when_boot_gate();
    assert_eq!(initial_boot.ready_ids(), vec!["mcp-hub"]);

    let latch = Arc::new(GateLatch::new());
    let latch_for_gen1 = Arc::clone(&latch);
    let bus = Arc::clone(world.bus());
    let prev = bus
        .activate(
            Slot::Mcp,
            "mcp-hub",
            fn_handler(move |_ctx, method, payload| {
                let latch = Arc::clone(&latch_for_gen1);
                async move {
                    latch.enter_and_wait().await;
                    let q = String::from_utf8_lossy(&payload);
                    Ok(format!("gen1-hub:{method}:{q}").into_bytes())
                }
            }),
        )
        .expect("首次激活 mcp-hub");
    assert!(prev.is_none());

    let bus_inflight = Arc::clone(&bus);
    let inflight_task = tokio::spawn(async move {
        bus_inflight
            .invoke(&CallContext::host(), Slot::Mcp, "search", b"inflight")
            .await
    });
    latch.wait_entered().await;

    world.when_disable("mcp-hub");
    world.when_enable("mcp-community");
    let switch_boot = world.when_boot_gate();
    assert_eq!(switch_boot.ready_ids(), vec!["mcp-community"]);

    let retired = bus
        .activate(
            Slot::Mcp,
            "mcp-community",
            echo_handler("gen2-community", Arc::new(AtomicUsize::new(0))),
        )
        .expect("原子切流至 mcp-community")
        .expect("切流应交还被换下的第 1 代路由");

    assert_eq!(retired.slot(), Slot::Mcp);
    assert_eq!(retired.plugin_id(), "mcp-hub");
    assert_eq!(retired.generation(), 1);
    assert_eq!(retired.inflight(), 1);

    let fresh_resp = bus
        .invoke(&CallContext::host(), Slot::Mcp, "search", b"fresh")
        .await;
    assert_eq!(utf8_body(fresh_resp), "gen2-community:search:fresh");
    assert_eq!(
        bus.active(Slot::Mcp).map(|r| (r.plugin_id, r.generation)),
        Some(("mcp-community".to_string(), 2))
    );

    latch.release_all();
    let inflight_resp = inflight_task.await.expect("在途协程不应 panic");
    assert_eq!(utf8_body(inflight_resp), "gen1-hub:search:inflight");
    assert!(retired.drain(Duration::from_secs(5)).await);
    assert_eq!(retired.inflight(), 0);
}

#[tokio::test]
async fn e2e_bus_004_lazy_plugin_dormant_single_flight_and_retry_after_failure() {
    let mut world = E2eWorld::new("E2E-BUS-004");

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

    let active_before = bus.active(Slot::Mcp).expect("mcp 路由应已注册");
    assert!(!active_before.instantiated);
    assert_eq!(init_attempts.load(Ordering::SeqCst), 0);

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

#[test]
fn e2e_bus_005_multi_slot_coexistence_entity_conflict_and_unregister() {
    let mut world = E2eWorld::new("E2E-BUS-005");

    world.given_plugin(PluginSpec::new("provider-std", Slot::Provider));
    world.given_plugin(PluginSpec::new("provider-community", Slot::Provider));
    world.given_active(&["provider-std", "provider-community"]);
    world.given_trusted(&["provider-std", "provider-community"]);

    let boot = world.when_boot_gate();

    assert_eq!(boot.ready_ids(), vec!["provider-community", "provider-std"]);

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
