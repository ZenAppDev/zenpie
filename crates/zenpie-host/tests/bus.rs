//! 能力槽位总线的验收测试（03-plugin-abi.md §2.1、§2.2，01-architecture.md §9）。

use std::future::Future;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use tokio::sync::{Mutex, Notify, oneshot};
use zenpie_host::Slot;
use zenpie_host::bus::{
    BoxFuture, BusError, CallContext, EntityError, ErrorCode, HandlerFactory, PluginError, SlotBus,
    SlotHandler,
};

// ---------- 测试辅助 ----------

type CallFn = dyn Fn(CallContext, String, Vec<u8>) -> BoxFuture<'static, Result<Vec<u8>, BusError>>
    + Send
    + Sync;

struct FnHandler(Box<CallFn>);

impl SlotHandler for FnHandler {
    fn invoke<'a>(
        &'a self,
        ctx: &'a CallContext,
        method: &'a str,
        payload: &'a [u8],
    ) -> BoxFuture<'a, Result<Vec<u8>, BusError>> {
        (self.0)(ctx.clone(), method.to_string(), payload.to_vec())
    }
}

fn handler<F, Fut>(f: F) -> Arc<dyn SlotHandler>
where
    F: Fn(CallContext, String, Vec<u8>) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Result<Vec<u8>, BusError>> + Send + 'static,
{
    Arc::new(FnHandler(Box::new(move |ctx, method, payload| {
        Box::pin(f(ctx, method, payload))
    })))
}

/// 返回 `tag:method:payload`，并统计被调用次数。
fn echo(tag: &'static str, calls: Arc<AtomicUsize>) -> Arc<dyn SlotHandler> {
    handler(move |_ctx, method, payload| {
        calls.fetch_add(1, Ordering::SeqCst);
        async move { Ok(format!("{tag}:{method}:{}", String::from_utf8_lossy(&payload)).into_bytes()) }
    })
}

/// 收到调用后转发给 `next` 槽位，用来搭调用链。
fn forward(bus: Arc<SlotBus>, next: Slot) -> Arc<dyn SlotHandler> {
    handler(move |ctx, method, payload| {
        let bus = Arc::clone(&bus);
        async move { bus.invoke(&ctx, next, &method, &payload).await }
    })
}

fn counter() -> Arc<AtomicUsize> {
    Arc::new(AtomicUsize::new(0))
}

fn text(result: Result<Vec<u8>, BusError>) -> String {
    String::from_utf8(result.expect("call should succeed")).expect("utf-8 payload")
}

// ---------- 白名单授权 ----------

#[tokio::test]
async fn host_can_invoke_active_exclusive_slot() {
    let bus = SlotBus::new();
    bus.activate(Slot::Skills, "skills-hub", echo("sk", counter()))
        .expect("skills is exclusive");
    let out = bus
        .invoke(&CallContext::host(), Slot::Skills, "search", b"rust")
        .await;
    assert_eq!(text(out), "sk:search:rust");
}

#[tokio::test]
async fn undeclared_slot_is_denied_before_reaching_target() {
    let bus = Arc::new(SlotBus::new());
    let sk_calls = counter();
    bus.activate(
        Slot::Mcp,
        "mcp-hub",
        forward(Arc::clone(&bus), Slot::Skills),
    )
    .expect("activate mcp");
    bus.activate(Slot::Skills, "skills-hub", echo("sk", sk_calls.clone()))
        .expect("activate skills");
    // mcp-hub 没有登记 use_slots。

    let err = bus
        .invoke(&CallContext::host(), Slot::Mcp, "tool", b"q")
        .await
        .expect_err("must be denied");
    assert_eq!(
        err,
        BusError::CapabilityDenied {
            caller: "mcp-hub".to_string(),
            slot: Slot::Skills,
        }
    );
    assert_eq!(err.code(), ErrorCode::CapabilityDenied);
    assert_eq!(sk_calls.load(Ordering::SeqCst), 0, "目标插件不应被调用");
}

#[tokio::test]
async fn denial_does_not_leak_whether_target_slot_is_active() {
    // 未授权的调用方拿到的永远是 capability-denied，而不是 no-active-plugin。
    let bus = Arc::new(SlotBus::new());
    bus.activate(
        Slot::Mcp,
        "mcp-hub",
        forward(Arc::clone(&bus), Slot::Skills),
    )
    .expect("activate mcp");
    let err = bus
        .invoke(&CallContext::host(), Slot::Mcp, "tool", b"")
        .await
        .expect_err("must be denied");
    assert_eq!(err.code(), ErrorCode::CapabilityDenied);
}

#[tokio::test]
async fn granted_slot_passes_and_revoke_takes_effect_immediately() {
    let bus = Arc::new(SlotBus::new());
    bus.activate(
        Slot::Mcp,
        "mcp-hub",
        forward(Arc::clone(&bus), Slot::Skills),
    )
    .expect("activate mcp");
    bus.activate(Slot::Skills, "skills-hub", echo("sk", counter()))
        .expect("activate skills");
    bus.grant("mcp-hub", &[Slot::Skills, Slot::Router]);

    let out = bus
        .invoke(&CallContext::host(), Slot::Mcp, "search", b"q")
        .await;
    assert_eq!(text(out), "sk:search:q");

    bus.revoke("mcp-hub");
    let err = bus
        .invoke(&CallContext::host(), Slot::Mcp, "search", b"q")
        .await
        .expect_err("revoked");
    assert_eq!(err.code(), ErrorCode::CapabilityDenied);
}

// ---------- 槽位寻址 ----------

#[tokio::test]
async fn empty_exclusive_slot_reports_no_active_plugin() {
    let bus = SlotBus::new();
    let err = bus
        .invoke(&CallContext::host(), Slot::Router, "chat", b"")
        .await
        .expect_err("nothing active");
    assert_eq!(err, BusError::NoActivePlugin(Slot::Router));
    assert_eq!(err.code(), ErrorCode::Unsupported);
}

#[tokio::test]
async fn multi_slots_are_not_routable_yet() {
    let bus = SlotBus::new();
    assert!(matches!(
        bus.activate(Slot::Provider, "provider-std", echo("p", counter())),
        Err(BusError::MultiSlotNotRoutable(Slot::Provider))
    ));
    let err = bus
        .invoke(&CallContext::host(), Slot::Agent, "x", b"")
        .await
        .expect_err("multi slot");
    assert_eq!(err, BusError::MultiSlotNotRoutable(Slot::Agent));
}

#[tokio::test]
async fn raw_slot_names_are_parsed() {
    let bus = SlotBus::new();
    bus.activate(Slot::Skills, "skills-hub", echo("sk", counter()))
        .expect("activate skills");
    let out = bus
        .invoke_raw(&CallContext::host(), "skills", "list", b"")
        .await;
    assert_eq!(text(out), "sk:list:");

    let err = bus
        .invoke_raw(&CallContext::host(), "Skills", "list", b"")
        .await
        .expect_err("slot names are case-sensitive");
    assert_eq!(err, BusError::UnknownSlot("Skills".to_string()));
    assert_eq!(err.code(), ErrorCode::InvalidInput);
}

// ---------- 防环与跳数 ----------

#[tokio::test]
async fn cycle_between_two_plugins_is_detected() {
    let bus = Arc::new(SlotBus::new());
    bus.activate(
        Slot::Mcp,
        "mcp-hub",
        forward(Arc::clone(&bus), Slot::Skills),
    )
    .expect("activate mcp");
    bus.activate(
        Slot::Skills,
        "skills-hub",
        forward(Arc::clone(&bus), Slot::Mcp),
    )
    .expect("activate skills");
    bus.grant("mcp-hub", &[Slot::Skills]);
    bus.grant("skills-hub", &[Slot::Mcp]);

    let err = bus
        .invoke(&CallContext::host(), Slot::Mcp, "loop", b"")
        .await
        .expect_err("cycle");
    assert_eq!(
        err,
        BusError::CycleDetected {
            path: vec![
                "mcp-hub".to_string(),
                "skills-hub".to_string(),
                "mcp-hub".to_string(),
            ],
        }
    );
    assert_eq!(err.code(), ErrorCode::InvalidInput);
}

#[tokio::test]
async fn plugin_occupying_two_slots_cannot_call_itself() {
    let bus = Arc::new(SlotBus::new());
    bus.activate(Slot::Mcp, "dual", forward(Arc::clone(&bus), Slot::Skills))
        .expect("activate mcp");
    bus.activate(Slot::Skills, "dual", echo("dual", counter()))
        .expect("activate skills");
    bus.grant("dual", &[Slot::Skills]);

    let err = bus
        .invoke(&CallContext::host(), Slot::Mcp, "x", b"")
        .await
        .expect_err("self call");
    assert_eq!(
        err,
        BusError::CycleDetected {
            path: vec!["dual".to_string(), "dual".to_string()],
        }
    );
}

#[tokio::test]
async fn hop_limit_is_enforced() {
    let bus = Arc::new(SlotBus::with_max_hops(2));
    bus.activate(
        Slot::Router,
        "router-core",
        forward(Arc::clone(&bus), Slot::Mcp),
    )
    .expect("activate router");
    bus.activate(
        Slot::Mcp,
        "mcp-hub",
        forward(Arc::clone(&bus), Slot::Skills),
    )
    .expect("activate mcp");
    bus.activate(Slot::Skills, "skills-hub", echo("sk", counter()))
        .expect("activate skills");
    bus.grant("router-core", &[Slot::Mcp]);
    bus.grant("mcp-hub", &[Slot::Skills]);

    // 宿主 -> router（第 1 跳）-> mcp（第 2 跳）-> skills（第 3 跳，超限）
    let err = bus
        .invoke(&CallContext::host(), Slot::Router, "x", b"")
        .await
        .expect_err("hop limit");
    assert_eq!(err, BusError::MaxHopsExceeded { max: 2 });
    assert_eq!(err.code(), ErrorCode::InvalidInput);

    // 只走两跳则成功。
    let out = bus.invoke(&CallContext::host(), Slot::Mcp, "x", b"").await;
    assert_eq!(text(out), "sk:x:");
}

// ---------- 超时预算 ----------

#[tokio::test]
async fn exhausted_budget_never_reaches_handler() {
    let bus = SlotBus::new();
    let calls = counter();
    bus.activate(Slot::Skills, "skills-hub", echo("sk", calls.clone()))
        .expect("activate");
    let ctx = CallContext::host().with_budget(Duration::ZERO);
    let err = bus
        .invoke(&ctx, Slot::Skills, "search", b"")
        .await
        .expect_err("no budget");
    assert_eq!(err, BusError::Timeout);
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

#[tokio::test(start_paused = true)]
async fn slow_handler_is_cut_off_at_deadline() {
    let bus = SlotBus::new();
    bus.activate(
        Slot::Skills,
        "skills-hub",
        handler(|_ctx, _m, _p| async {
            tokio::time::sleep(Duration::from_secs(10)).await;
            Ok(b"too late".to_vec())
        }),
    )
    .expect("activate");

    let start = tokio::time::Instant::now();
    let ctx = CallContext::host().with_budget(Duration::from_secs(1));
    let err = bus
        .invoke(&ctx, Slot::Skills, "search", b"")
        .await
        .expect_err("timeout");
    assert_eq!(err, BusError::Timeout);
    assert_eq!(err.code(), ErrorCode::Timeout);
    assert_eq!(start.elapsed(), Duration::from_secs(1));
}

#[tokio::test(start_paused = true)]
async fn deadline_propagates_unchanged_across_hops() {
    let bus = Arc::new(SlotBus::new());
    let seen = Arc::new(Mutex::new(Vec::new()));

    let seen_mcp = Arc::clone(&seen);
    let bus_mcp = Arc::clone(&bus);
    bus.activate(
        Slot::Mcp,
        "mcp-hub",
        handler(move |ctx, method, payload| {
            let seen = Arc::clone(&seen_mcp);
            let bus = Arc::clone(&bus_mcp);
            async move {
                seen.lock()
                    .await
                    .push((ctx.chain().to_vec(), ctx.deadline()));
                tokio::time::sleep(Duration::from_millis(300)).await;
                bus.invoke(&ctx, Slot::Skills, &method, &payload).await
            }
        }),
    )
    .expect("activate mcp");

    let seen_sk = Arc::clone(&seen);
    bus.activate(
        Slot::Skills,
        "skills-hub",
        handler(move |ctx, _m, _p| {
            let seen = Arc::clone(&seen_sk);
            async move {
                seen.lock()
                    .await
                    .push((ctx.chain().to_vec(), ctx.deadline()));
                Ok(ctx
                    .remaining()
                    .map(|d| d.as_millis().to_string())
                    .unwrap_or_default()
                    .into_bytes())
            }
        }),
    )
    .expect("activate skills");
    bus.grant("mcp-hub", &[Slot::Skills]);

    let ctx = CallContext::host().with_budget(Duration::from_secs(1));
    let deadline = ctx.deadline();
    let remaining = text(bus.invoke(&ctx, Slot::Mcp, "search", b"").await);
    // 上游消耗了 300ms，下游只剩 700ms：预算是逐跳透传的截止时间，不是每跳重新计时。
    assert_eq!(remaining, "700");

    let seen = seen.lock().await;
    assert_eq!(seen[0], (vec!["mcp-hub".to_string()], deadline));
    assert_eq!(
        seen[1],
        (
            vec!["mcp-hub".to_string(), "skills-hub".to_string()],
            deadline
        )
    );
}

#[test]
fn downstream_cannot_extend_budget() {
    let tight = tokio::time::Instant::now() + Duration::from_secs(1);
    let ctx = CallContext::host()
        .with_deadline(tight)
        .with_deadline(tight + Duration::from_secs(60));
    assert_eq!(ctx.deadline(), Some(tight));
}

// ---------- 原子切流与排空 ----------

#[tokio::test]
async fn switching_routes_new_calls_and_returns_retired_generation() {
    let bus = SlotBus::new();
    assert!(
        bus.activate(Slot::Router, "router-core", echo("a", counter()))
            .expect("activate a")
            .is_none()
    );
    let first = bus.active(Slot::Router).expect("active").generation;

    let retired = bus
        .activate(Slot::Router, "router-alt", echo("b", counter()))
        .expect("activate b")
        .expect("router-core is retired");
    assert_eq!(retired.plugin_id(), "router-core");
    assert_eq!(retired.slot(), Slot::Router);
    assert_eq!(retired.generation(), first);
    assert_eq!(retired.inflight(), 0);

    let active = bus.active(Slot::Router).expect("active");
    assert_eq!(active.plugin_id, "router-alt");
    assert!(active.generation > first);
    let out = bus
        .invoke(&CallContext::host(), Slot::Router, "chat", b"")
        .await;
    assert_eq!(text(out), "b:chat:");
}

#[tokio::test]
async fn hot_reload_of_same_plugin_bumps_generation() {
    let bus = SlotBus::new();
    bus.activate(Slot::Mcp, "mcp-hub", echo("v1", counter()))
        .expect("v1");
    let retired = bus
        .activate(Slot::Mcp, "mcp-hub", echo("v2", counter()))
        .expect("v2")
        .expect("v1 retired");
    assert_eq!(retired.plugin_id(), "mcp-hub");
    assert_eq!(
        bus.active(Slot::Mcp).expect("active").generation,
        retired.generation() + 1
    );
}

#[tokio::test]
async fn deactivate_empties_slot() {
    let bus = SlotBus::new();
    bus.activate(Slot::Skills, "skills-hub", echo("sk", counter()))
        .expect("activate");
    let retired = bus
        .deactivate(Slot::Skills)
        .expect("exclusive")
        .expect("was active");
    assert_eq!(retired.plugin_id(), "skills-hub");
    assert!(bus.active(Slot::Skills).is_none());
    assert!(bus.deactivate(Slot::Skills).expect("exclusive").is_none());
}

#[tokio::test(start_paused = true)]
async fn retired_generation_drains_inflight_calls_before_release() {
    let bus = Arc::new(SlotBus::new());
    let (started_tx, started_rx) = oneshot::channel::<()>();
    let started_tx = Arc::new(std::sync::Mutex::new(Some(started_tx)));
    let release = Arc::new(Notify::new());

    let release_a = Arc::clone(&release);
    bus.activate(
        Slot::Router,
        "router-core",
        handler(move |_ctx, _m, _p| {
            let release = Arc::clone(&release_a);
            let tx = started_tx.lock().expect("lock").take();
            async move {
                if let Some(tx) = tx {
                    let _ = tx.send(());
                }
                release.notified().await;
                Ok(b"old".to_vec())
            }
        }),
    )
    .expect("activate a");

    let bus_call = Arc::clone(&bus);
    let inflight = tokio::spawn(async move {
        bus_call
            .invoke(&CallContext::host(), Slot::Router, "chat", b"")
            .await
    });
    started_rx.await.expect("old call started");

    let retired = bus
        .activate(Slot::Router, "router-alt", echo("new", counter()))
        .expect("activate b")
        .expect("retired");
    assert_eq!(retired.inflight(), 1);
    // 新请求立刻落到新代。
    let out = bus
        .invoke(&CallContext::host(), Slot::Router, "chat", b"")
        .await;
    assert_eq!(text(out), "new:chat:");
    // 旧代还有在途调用，排空等待超时。
    assert!(!retired.drain(Duration::from_millis(100)).await);

    release.notify_one();
    // 在途调用在旧代上正常完成。
    assert_eq!(text(inflight.await.expect("join")), "old");
    assert!(retired.drain(Duration::from_millis(100)).await);
    assert_eq!(retired.inflight(), 0);
}

// ---------- 懒加载 ----------

fn lazy_factory(instantiations: Arc<AtomicUsize>, fail_first: bool) -> HandlerFactory {
    Box::new(move || {
        let n = instantiations.fetch_add(1, Ordering::SeqCst) + 1;
        Box::pin(async move {
            tokio::time::sleep(Duration::from_millis(50)).await;
            if fail_first && n == 1 {
                Err(PluginError::new(ErrorCode::Internal, "cold start failed"))
            } else {
                Ok(echo("lazy", counter()))
            }
        })
    })
}

#[tokio::test(start_paused = true)]
async fn lazy_plugin_instantiates_once_under_concurrency() {
    let bus = Arc::new(SlotBus::new());
    let instantiations = counter();
    bus.activate_lazy(
        Slot::Skills,
        "skills-hub",
        lazy_factory(instantiations.clone(), false),
    )
    .expect("activate lazy");
    assert!(!bus.active(Slot::Skills).expect("active").instantiated);

    let mut set = tokio::task::JoinSet::new();
    for i in 0..32 {
        let bus = Arc::clone(&bus);
        set.spawn(async move {
            bus.invoke(
                &CallContext::host(),
                Slot::Skills,
                "q",
                i.to_string().as_bytes(),
            )
            .await
        });
    }
    let mut ok = 0;
    while let Some(result) = set.join_next().await {
        assert!(text(result.expect("join")).starts_with("lazy:q:"));
        ok += 1;
    }
    assert_eq!(ok, 32);
    assert_eq!(instantiations.load(Ordering::SeqCst), 1, "single-flight");
    assert!(bus.active(Slot::Skills).expect("active").instantiated);
}

#[tokio::test(start_paused = true)]
async fn failed_lazy_instantiation_is_retried_on_next_call() {
    let bus = SlotBus::new();
    let instantiations = counter();
    bus.activate_lazy(
        Slot::Skills,
        "skills-hub",
        lazy_factory(instantiations.clone(), true),
    )
    .expect("activate lazy");

    let err = bus
        .invoke(&CallContext::host(), Slot::Skills, "q", b"")
        .await
        .expect_err("first instantiation fails");
    assert!(
        matches!(err, BusError::InstantiateFailed { ref plugin, .. } if plugin == "skills-hub")
    );
    assert_eq!(err.code(), ErrorCode::Internal);
    assert!(!bus.active(Slot::Skills).expect("active").instantiated);

    let out = bus
        .invoke(&CallContext::host(), Slot::Skills, "q", b"")
        .await;
    assert_eq!(text(out), "lazy:q:");
    assert_eq!(instantiations.load(Ordering::SeqCst), 2);
}

#[tokio::test(start_paused = true)]
async fn lazy_instantiation_counts_against_budget() {
    let bus = SlotBus::new();
    bus.activate_lazy(Slot::Skills, "skills-hub", lazy_factory(counter(), false))
        .expect("activate lazy");
    // 实例化要 50ms，预算只有 10ms。
    let ctx = CallContext::host().with_budget(Duration::from_millis(10));
    let err = bus
        .invoke(&ctx, Slot::Skills, "q", b"")
        .await
        .expect_err("timeout during cold start");
    assert_eq!(err, BusError::Timeout);
}

// ---------- 错误透传 ----------

#[tokio::test]
async fn plugin_errors_pass_through_intact() {
    let bus = SlotBus::new();
    let original = PluginError {
        code: ErrorCode::QuotaExhausted,
        message: "daily quota used up".to_string(),
        retry_after_ms: Some(60_000),
    };
    let returned = original.clone();
    bus.activate(
        Slot::Skills,
        "skills-hub",
        handler(move |_ctx, _m, _p| {
            let e = returned.clone();
            async move { Err(BusError::Plugin(e)) }
        }),
    )
    .expect("activate");
    let err = bus
        .invoke(&CallContext::host(), Slot::Skills, "q", b"")
        .await
        .expect_err("plugin error");
    assert_eq!(err.code(), ErrorCode::QuotaExhausted);
    assert_eq!(err.into_plugin_error(), original);
}

#[test]
fn bus_errors_fold_into_plugin_errors_with_wit_codes() {
    let e = BusError::NoActivePlugin(Slot::Router).into_plugin_error();
    assert_eq!(e.code, ErrorCode::Unsupported);
    assert!(e.message.contains("router"));
    assert_eq!(e.retry_after_ms, None);
}

// ---------- 多例实体 id ----------

#[test]
fn duplicate_entity_id_fails_for_later_plugin_only() {
    let bus = SlotBus::new();
    let entities = bus.entities();
    entities
        .register(Slot::Provider, "openai", "provider-std")
        .expect("first registration");
    assert_eq!(
        entities.register(Slot::Provider, "openai", "provider-alt"),
        Err(EntityError::Conflict {
            slot: Slot::Provider,
            entity_id: "openai".to_string(),
            owner: "provider-std".to_string(),
        })
    );
    // 已有插件不受影响。
    assert_eq!(
        entities.owner(Slot::Provider, "openai").as_deref(),
        Some("provider-std")
    );
    // 同名 id 在不同多例槽位互不冲突。
    entities
        .register(Slot::Agent, "openai", "agent-openai")
        .expect("different slot");
}

#[test]
fn re_registering_own_entity_is_idempotent_and_unregister_frees_ids() {
    let bus = SlotBus::new();
    let entities = bus.entities();
    entities
        .register(Slot::Provider, "openai", "provider-std")
        .expect("register");
    entities
        .register(Slot::Provider, "anthropic", "provider-std")
        .expect("register");
    entities
        .register(Slot::Provider, "openai", "provider-std")
        .expect("hot reload replays registration");
    assert_eq!(
        entities.entities_of("provider-std"),
        vec![
            (Slot::Provider, "anthropic".to_string()),
            (Slot::Provider, "openai".to_string()),
        ]
    );

    assert_eq!(entities.unregister_plugin("provider-std"), 2);
    entities
        .register(Slot::Provider, "openai", "provider-alt")
        .expect("freed id can be taken");
}

#[test]
fn exclusive_slots_have_no_entity_ids() {
    let bus = SlotBus::new();
    assert_eq!(
        bus.entities().register(Slot::Router, "x", "router-core"),
        Err(EntityError::NotMultiSlot(Slot::Router))
    );
}

// ---------- 契约防漂移 ----------

#[test]
fn error_codes_mirror_wit_source_of_truth() {
    let wit = include_str!("../../../wit/zenpie-plugin.wit");
    let start = wit
        .find("enum error-code {")
        .expect("error-code enum in WIT");
    let body = &wit[start + "enum error-code {".len()..];
    let body = &body[..body.find('}').expect("enum closes")];
    let from_wit: Vec<&str> = body
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    let ours: Vec<&str> = ErrorCode::ALL.iter().map(|c| c.as_wit()).collect();
    assert_eq!(ours, from_wit);
}

#[test]
fn slot_names_round_trip() {
    for slot in Slot::ALL {
        assert_eq!(Slot::parse(slot.as_str()), Some(slot));
    }
    assert_eq!(Slot::parse("unknown"), None);
}

#[tokio::test]
async fn exclusive_lease_blocks_retired_drain_until_dropped() {
    let bus = SlotBus::new();
    bus.activate(Slot::Protocol, "protocol-v1", echo("v1", counter()))
        .expect("activate v1");

    let lease = bus
        .acquire_exclusive(Slot::Protocol)
        .await
        .expect("acquire v1 lease");
    assert_eq!(lease.slot(), Slot::Protocol);
    assert_eq!(lease.plugin_id(), "protocol-v1");
    assert_eq!(lease.generation(), 1);

    let retired = bus
        .activate(Slot::Protocol, "protocol-v2", echo("v2", counter()))
        .expect("activate v2")
        .expect("v1 retired");
    assert_eq!(retired.slot(), Slot::Protocol);
    assert_eq!(retired.plugin_id(), "protocol-v1");
    assert_eq!(retired.inflight(), 1);
    assert!(
        !retired.drain(Duration::from_millis(20)).await,
        "持有租约时旧代不能排空"
    );

    // 新租约立即命中新一代
    let lease_v2 = bus
        .acquire_exclusive(Slot::Protocol)
        .await
        .expect("acquire v2 lease");
    assert_eq!(lease_v2.plugin_id(), "protocol-v2");
    assert_eq!(lease_v2.generation(), 2);

    // 释放旧代租约后立即排空
    drop(lease);
    assert!(retired.drain(Duration::from_secs(1)).await);
    assert_eq!(retired.inflight(), 0);
    drop(lease_v2);
}

// ---------- 多例槽位寻址（provider:<plugin_id>） ----------

fn forward_raw(bus: Arc<SlotBus>, target: &'static str) -> Arc<dyn SlotHandler> {
    handler(move |ctx, method, payload| {
        let bus = Arc::clone(&bus);
        async move { bus.invoke_raw(&ctx, target, &method, &payload).await }
    })
}

#[tokio::test]
async fn multi_slot_addressing_enforces_grants_routing_and_cycles() {
    let bus = Arc::new(SlotBus::new());
    let hits_std = counter();
    let hits_volc = counter();
    bus.activate_multi(
        Slot::Provider,
        "provider-std",
        echo("std", hits_std.clone()),
    )
    .expect("activate provider-std");
    bus.activate_multi(
        Slot::Provider,
        "provider-volcengine",
        echo("volc", hits_volc.clone()),
    )
    .expect("activate provider-volcengine");

    // 1. 裸多例槽位名仍然返回 MultiSlotNotRoutable
    let bare = bus
        .invoke_raw(&CallContext::host(), "provider", "call", b"{}")
        .await
        .expect_err("bare multi slot not routable");
    assert_eq!(bare, BusError::MultiSlotNotRoutable(Slot::Provider));

    // 2. 未在 use_slots 声明 provider 的插件被拒绝（且在探测目标是否存在之前拦截）
    bus.activate_multi(
        Slot::Tools,
        "tools-untrusted",
        forward_raw(Arc::clone(&bus), "provider:nonexistent"),
    )
    .expect("activate untrusted tools");
    let denied = bus
        .invoke_raw(&CallContext::host(), "tools:tools-untrusted", "call", b"{}")
        .await
        .expect_err("capability denied before existence check");
    assert_eq!(
        denied,
        BusError::CapabilityDenied {
            caller: "tools-untrusted".to_string(),
            slot: Slot::Provider,
        }
    );

    // 3. 授权 use_slots = [Slot::Provider] 的 tools 插件可定向调用指定 provider:<id>
    bus.grant("tools-media-gen", &[Slot::Provider]);
    bus.activate_multi(
        Slot::Tools,
        "tools-media-gen",
        handler({
            let bus = Arc::clone(&bus);
            move |ctx, method, payload| {
                let bus = Arc::clone(&bus);
                async move {
                    let target = String::from_utf8_lossy(&payload).to_string();
                    bus.invoke_raw(&ctx, &target, &method, b"req").await
                }
            }
        }),
    )
    .expect("activate tools-media-gen");

    let out_std = bus
        .invoke_raw(
            &CallContext::host(),
            "tools:tools-media-gen",
            "call",
            b"provider:provider-std",
        )
        .await;
    assert_eq!(text(out_std), "std:call:req");
    let out_volc = bus
        .invoke_raw(
            &CallContext::host(),
            "tools:tools-media-gen",
            "call",
            b"provider:provider-volcengine",
        )
        .await;
    assert_eq!(text(out_volc), "volc:call:req");
    assert_eq!(hits_std.load(Ordering::SeqCst), 1);
    assert_eq!(hits_volc.load(Ordering::SeqCst), 1);

    // 4. 目标插件不存在时返回 PluginNotActive（映射到 unsupported）
    let missing = bus
        .invoke_raw(
            &CallContext::host(),
            "tools:tools-media-gen",
            "call",
            b"provider:provider-missing",
        )
        .await
        .expect_err("missing provider");
    assert_eq!(
        missing,
        BusError::PluginNotActive {
            slot: Slot::Provider,
            plugin_id: "provider-missing".to_string(),
        }
    );
    assert_eq!(missing.code(), ErrorCode::Unsupported);

    // 5. 防环检测对多例插件同样生效
    bus.activate_multi(
        Slot::Provider,
        "provider-loop",
        forward_raw(Arc::clone(&bus), "provider:provider-loop"),
    )
    .expect("activate loop provider");
    let no_grant = bus
        .invoke_raw(
            &CallContext::host(),
            "provider:provider-loop",
            "call",
            b"{}",
        )
        .await;
    assert!(matches!(no_grant, Err(BusError::CapabilityDenied { .. })));
    bus.grant("provider-loop", &[Slot::Provider]);
    let cycle = bus
        .invoke_raw(
            &CallContext::host(),
            "provider:provider-loop",
            "call",
            b"{}",
        )
        .await
        .expect_err("self cycle");
    assert!(matches!(cycle, BusError::CycleDetected { .. }));

    // 6. 独占槽位不允许冒号寻址，空 plugin_id 同样拒绝
    assert!(matches!(
        bus.invoke_raw(&CallContext::host(), "mcp:mcp-hub", "call-tool", b"{}")
            .await,
        Err(BusError::UnknownSlot(_))
    ));
    assert!(matches!(
        bus.invoke_raw(&CallContext::host(), "provider:", "call", b"{}")
            .await,
        Err(BusError::UnknownSlot(_))
    ));

    // 7. 停用后立即不可调用
    let retired = bus
        .deactivate_multi(Slot::Provider, "provider-std")
        .expect("deactivate")
        .expect("was active");
    assert!(retired.drain(Duration::from_secs(1)).await);
    assert!(matches!(
        bus.invoke_raw(
            &CallContext::host(),
            "tools:tools-media-gen",
            "call",
            b"provider:provider-std",
        )
        .await,
        Err(BusError::PluginNotActive { .. })
    ));
}
