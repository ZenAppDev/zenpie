use serde_json::json;
use zenpie_api::{
    KeyPoolSpec, ProviderQuotaEntry, ProviderQuotaSnapshot, ProviderQuotaStatus, RouterConfigDto,
};
use zenpie_core::config::{GatewayConfig, NewPoolKey};
use zenpie_core::router::RouterConfig;
use zenpie_host::wasm::HostKeyPools;

use super::config_routes::{
    get_router, put_router, router_from_dto, router_to_dto, validate_router_dto,
};
use super::providers::{
    ConfiguredQuotaAction, ProviderDescriptor, classify_quota_error, interpret_quota_value,
    parse_provider_descriptors, plan_configured_quota_check, provider_quota_pool_configured,
    retain_configured_quota_entry,
};

#[test]
fn quota_error_classification_covers_all_plugin_conventions() {
    assert_eq!(
        classify_quota_error(Some("unsupported")),
        ProviderQuotaStatus::Unsupported
    );
    assert_eq!(
        classify_quota_error(Some("invalid-input")),
        ProviderQuotaStatus::Unconfigured
    );
    assert_eq!(
        classify_quota_error(Some("needs-reauth")),
        ProviderQuotaStatus::Unconfigured
    );
    assert_eq!(
        classify_quota_error(Some("auth-expired")),
        ProviderQuotaStatus::Unconfigured
    );
    assert_eq!(
        classify_quota_error(Some("not-found")),
        ProviderQuotaStatus::Unconfigured
    );
    assert_eq!(
        classify_quota_error(Some("unconfigured")),
        ProviderQuotaStatus::Unconfigured
    );
    assert_eq!(
        classify_quota_error(Some("unauthorized")),
        ProviderQuotaStatus::Error
    );
    assert_eq!(
        classify_quota_error(Some("timeout")),
        ProviderQuotaStatus::Error
    );
    assert_eq!(
        classify_quota_error(Some("internal")),
        ProviderQuotaStatus::Error
    );
}

#[test]
fn provider_descriptor_parser_reads_optional_quota_hints() {
    let raw = json!([
        {
            "id": "zenmux-builder",
            "name": "ZenMux Builder Plan",
            "auth": ["api_key"],
            "quota_supported": true,
            "quota_pool": "zenmux-management"
        },
        {
            "id": "openai",
            "quota_supported": false
        },
        {
            "id": "minimax-cn",
            "label": "MiniMax (CN)",
            "auth": ["api_key"]
        },
        {
            "id": "copilot",
            "name": "GitHub Copilot",
            "auth": ["device_code"]
        },
        {"id": ""}
    ]);
    let list = parse_provider_descriptors(&raw);
    assert_eq!(list.len(), 4);
    assert_eq!(list[0].id, "zenmux-builder");
    assert_eq!(list[0].name, "ZenMux Builder Plan");
    assert_eq!(list[0].auth, vec!["api_key".to_string()]);
    assert_eq!(list[0].quota_supported, Some(true));
    assert_eq!(list[0].quota_pool.as_deref(), Some("zenmux-management"));
    assert_eq!(list[1].id, "openai");
    assert_eq!(list[1].name, "openai");
    assert_eq!(list[1].quota_supported, Some(false));
    assert_eq!(list[2].name, "MiniMax (CN)");
    assert_eq!(list[2].quota_supported, None);
    assert_eq!(list[3].auth, vec!["device_code".to_string()]);
}

#[test]
fn adaptive_quota_pool_check_distinguishes_configured_regions() {
    let key = zenpie_core::crypto::MasterKey::generate().expect("key");
    let mut cfg = GatewayConfig::default();
    cfg.add_pool_key(
        &key,
        "provider-minimax",
        "minimax-cn",
        NewPoolKey {
            label: "cn",
            secret: "sk-cn-1234",
            weight: 1,
            priority: 0,
        },
    )
    .expect("add cn");

    let cn = ProviderDescriptor {
        id: "minimax-cn".into(),
        name: "MiniMax CN".into(),
        pool: "minimax-cn".into(),
        auth: vec!["api_key".into()],
        quota_supported: Some(true),
        ..Default::default()
    };
    let global = ProviderDescriptor {
        id: "minimax-global".into(),
        name: "MiniMax Global".into(),
        pool: "minimax-global".into(),
        auth: vec!["api_key".into()],
        quota_supported: Some(true),
        ..Default::default()
    };
    let zenmux = ProviderDescriptor {
        id: "zenmux-builder".into(),
        name: "ZenMux Builder".into(),
        pool: "zenmux-builder".into(),
        auth: vec!["api_key".into()],
        quota_supported: Some(true),
        quota_pool: Some("zenmux-management".into()),
        ..Default::default()
    };

    assert!(provider_quota_pool_configured(
        &cfg,
        "provider-minimax",
        &cn
    ));
    assert!(!provider_quota_pool_configured(
        &cfg,
        "provider-minimax",
        &global
    ));
    assert!(!provider_quota_pool_configured(
        &cfg,
        "provider-zenmux",
        &zenmux
    ));
}

#[test]
fn redact_quota_json_scrubs_warning_and_nested_raw_fields() {
    let pools = HostKeyPools::default();
    let mut ok_val = json!({
        "plan": "demo",
        "warning": "上游提示 Bearer tok_warn_9988 需要检查",
        "extra": {
            "auth": "sk-raw-secret-123456",
            "notes": ["正常说明", "vela_ctrl_nested_7788"]
        }
    });
    crate::gateway::pipeline::redact_value_in_place(&pools, &[], &mut ok_val);
    let snap: ProviderQuotaSnapshot =
        serde_json::from_value(ok_val.clone()).expect("deserialize snapshot");
    let warn = snap.warning.as_deref().unwrap_or("");
    assert!(warn.contains("上游提示"));
    assert!(!warn.contains("tok_warn_9988"));
    let raw_str = ok_val.to_string();
    assert!(!raw_str.contains("tok_warn_9988"));
    assert!(!raw_str.contains("sk-raw-secret-123456"));
    assert!(!raw_str.contains("vela_ctrl_nested_7788"));
    assert!(raw_str.contains("正常说明"));
}

#[test]
fn parse_provider_descriptors_passes_through_generic_extra_pools() {
    let raw = json!([
        {
            "id": "acme-cloud",
            "name": "Acme Cloud",
            "auth": ["api_key"],
            "quota_supported": true,
            "quota_pool": "acme-mgr",
            "protocols": ["openai_chat", "anthropic"],
            "extra_pools": [
                {
                    "pool": "acme-mgr",
                    "label": "Management Key",
                    "description": "Used only for balance and usage queries",
                    "purpose": "quota",
                    "optional": true,
                    "prefixes": ["sk-mg-v1-", "sk-mgmt-"],
                    "console_url": "https://example.com/platform/management"
                },
                {
                    "pool": "acme-mgr",
                    "label": "Duplicate should be deduplicated"
                },
                {
                    "pool": "acme-billing"
                },
                {
                    "pool": "   "
                }
            ]
        },
        {
            "id": "legacy-provider",
            "name": "Legacy Provider"
        }
    ]);
    let descs = parse_provider_descriptors(&raw);
    assert_eq!(descs.len(), 2);
    assert_eq!(descs[0].extra_pools.len(), 2);
    assert_eq!(
        descs[0].extra_pools[0],
        KeyPoolSpec {
            pool: "acme-mgr".into(),
            label: "Management Key".into(),
            description: Some("Used only for balance and usage queries".into()),
            purpose: Some("quota".into()),
            optional: true,
            prefixes: vec!["sk-mg-v1-".into(), "sk-mgmt-".into()],
            console_url: Some("https://example.com/platform/management".into()),
        }
    );
    assert_eq!(
        descs[0].extra_pools[1],
        KeyPoolSpec {
            pool: "acme-billing".into(),
            label: "acme-billing".into(),
            description: None,
            purpose: None,
            optional: false,
            prefixes: Vec::new(),
            console_url: None,
        }
    );
    assert!(descs[1].extra_pools.is_empty());
}

#[test]
fn router_dto_conversion_preserves_decision_and_candidate_metadata() {
    let decision_cfg = json!({
        "enabled": true,
        "kind": "systemone",
        "model": "jev-latest",
        "timeout_ms": 800,
        "min_confidence": 0.6
    });
    let initial = RouterConfig::from_legacy_value(&json!({
        "routes": [
            {
                "name": "smart-coding",
                "strategy": "failover",
                "decision": decision_cfg,
                "candidates": [
                    {
                        "id": "sonnet-default",
                        "description": "Routine development",
                        "supports_images": false,
                        "plugin": "provider-alpha",
                        "provider": "anthropic",
                        "model": "claude-sonnet-4-5",
                        "protocol": "anthropic"
                    }
                ]
            },
            {
                "name": "plain",
                "strategy": "failover",
                "candidates": [
                    {
                        "plugin": "provider-alpha",
                        "provider": "openai",
                        "model": "gpt-4o",
                        "protocol": "openai"
                    }
                ]
            }
        ]
    }));

    let dto = router_to_dto(&initial);
    let wire = serde_json::to_value(&dto).expect("serialize dto");
    let decoded_dto: RouterConfigDto = serde_json::from_value(wire).expect("deserialize dto");
    let roundtripped = router_from_dto(decoded_dto);
    assert_eq!(roundtripped, initial);
    assert_eq!(
        roundtripped.routes[0].decision.as_ref(),
        Some(&decision_cfg)
    );
    assert_eq!(
        roundtripped.routes[0].candidates[0].id.as_deref(),
        Some("sonnet-default")
    );
    assert_eq!(
        roundtripped.routes[0].candidates[0].description.as_deref(),
        Some("Routine development")
    );
    assert_eq!(
        roundtripped.routes[0].candidates[0].supports_images,
        Some(false)
    );
    assert_eq!(roundtripped.routes[1].decision, None);
    assert_eq!(roundtripped.routes[1].candidates[0].supports_images, None);
    assert_eq!(roundtripped.routes[1].candidates[0].id, None);
    assert_eq!(roundtripped.routes[1].candidates[0].description, None);
}

#[test]
fn configured_quota_plan_and_retain_surface_dedicated_management_pool_v1_0_2() {
    let key = zenpie_core::crypto::MasterKey::generate().expect("key");
    let mut cfg = GatewayConfig::default();
    cfg.add_pool_key(
        &key,
        "provider-zenmux",
        "zenmux-builder",
        NewPoolKey {
            label: "builder",
            secret: "sk-zm-builder-1234",
            weight: 1,
            priority: 0,
        },
    )
    .expect("add builder key");

    let builder = ProviderDescriptor {
        id: "zenmux-builder".into(),
        name: "ZenMux Builder Plan".into(),
        pool: "zenmux-builder".into(),
        auth: vec!["api_key".into()],
        quota_supported: Some(true),
        quota_pool: Some("zenmux-management".into()),
        ..Default::default()
    };
    let payg = ProviderDescriptor {
        id: "zenmux-payg".into(),
        name: "ZenMux Pay As You Go".into(),
        pool: "zenmux-payg".into(),
        auth: vec!["api_key".into()],
        quota_supported: Some(true),
        quota_pool: Some("zenmux-management".into()),
        ..Default::default()
    };

    // Builder has inference key but lacks management key -> actionable prompt!
    assert_eq!(
        plan_configured_quota_check(&cfg, "provider-zenmux", &builder),
        ConfiguredQuotaAction::PromptDedicatedPool("zenmux-management".into())
    );
    // PayG has neither inference key nor management key -> skipped.
    assert_eq!(
        plan_configured_quota_check(&cfg, "provider-zenmux", &payg),
        ConfiguredQuotaAction::Skip
    );

    let prompt_entry = ProviderQuotaEntry {
        plugin_id: "provider-zenmux".into(),
        provider_id: "zenmux-builder".into(),
        label: "ZenMux Builder Plan".into(),
        quota_pool: Some("zenmux-management".into()),
        status: ProviderQuotaStatus::Unconfigured,
        quota: None,
        message: Some("尚未填写独立管理/配额密钥".into()),
        latency_ms: 0,
    };
    assert!(retain_configured_quota_entry(&cfg, &prompt_entry));

    // Truly unconfigured provider (e.g. minimax-global) stays hidden.
    let unconfigured_minimax = ProviderQuotaEntry {
        plugin_id: "provider-minimax".into(),
        provider_id: "minimax-global".into(),
        label: "MiniMax Global".into(),
        quota_pool: None,
        status: ProviderQuotaStatus::Unconfigured,
        quota: None,
        message: None,
        latency_ms: 0,
    };
    assert!(!retain_configured_quota_entry(&cfg, &unconfigured_minimax));

    // Once management key is added, both plans can run live quota queries.
    cfg.add_pool_key(
        &key,
        "provider-zenmux",
        "zenmux-management",
        NewPoolKey {
            label: "mgmt",
            secret: "sk-mgmt-9999",
            weight: 1,
            priority: 0,
        },
    )
    .expect("add mgmt key");
    assert_eq!(
        plan_configured_quota_check(&cfg, "provider-zenmux", &builder),
        ConfiguredQuotaAction::Query
    );
    assert_eq!(
        plan_configured_quota_check(&cfg, "provider-zenmux", &payg),
        ConfiguredQuotaAction::Query
    );
}

#[test]
fn canonical_quota_schema_parses_statuses_quota_pool_and_summary_fields() {
    let key = zenpie_core::crypto::MasterKey::generate().expect("key");
    let mut cfg = GatewayConfig::default();
    cfg.add_pool_key(
        &key,
        "provider-zenmux",
        "zenmux-builder",
        NewPoolKey {
            label: "builder",
            secret: "sk-zm-builder-1234",
            weight: 1,
            priority: 0,
        },
    )
    .expect("add builder key");

    let desc = ProviderDescriptor {
        id: "zenmux-builder".into(),
        name: "ZenMux Builder Plan".into(),
        pool: "zenmux-builder".into(),
        auth: vec!["api_key".into()],
        quota_supported: Some(true),
        supports_custom_instances: Some(true),
        ..Default::default()
    };
    assert_eq!(desc.supports_custom_instances, Some(true));

    let pools = HostKeyPools::default();

    // 1. Canonical status: "unconfigured" with explicit quota_pool + secret redaction
    let unconf = interpret_quota_value(
        &pools,
        "provider-zenmux",
        &desc,
        json!({
            "ok": {
                "status": "unconfigured",
                "plan": "zenmux-builder",
                "quota_pool": "zenmux-management",
                "message": "请前往管理池 zenmux-management 配置密钥（勿传 sk-raw-secret-1234）"
            }
        }),
        8,
    );
    assert_eq!(unconf.status, ProviderQuotaStatus::Unconfigured);
    assert_eq!(unconf.quota_pool.as_deref(), Some("zenmux-management"));
    let unconf_msg = unconf.message.as_deref().unwrap_or("");
    assert!(!unconf_msg.contains("sk-raw-secret-1234"), "{unconf_msg}");
    assert!(retain_configured_quota_entry(&cfg, &unconf));

    // 2. Canonical status: "unsupported" & "error"
    let unsup = interpret_quota_value(
        &pools,
        "provider-minimax",
        &desc,
        json!({"ok": {"status": "unsupported", "message": "PAYG Key 不支持套餐窗口"}}),
        4,
    );
    assert_eq!(unsup.status, ProviderQuotaStatus::Unsupported);

    let err_entry = interpret_quota_value(
        &pools,
        "provider-zenmux",
        &desc,
        json!({"ok": {"status": "error", "message": "上游 502 Bearer tok_err_9988"}}),
        9,
    );
    assert_eq!(err_entry.status, ProviderQuotaStatus::Error);
    assert!(
        !err_entry
            .message
            .as_deref()
            .unwrap_or("")
            .contains("tok_err_9988")
    );

    // 3. Canonical status: "ok" synthesizing summary window when top-level used/limit/remaining given
    let ok_entry = interpret_quota_value(
        &pools,
        "provider-acme",
        &desc,
        json!({
            "ok": {
                "status": "ok",
                "plan": "acme-pro",
                "label": "Acme Pro",
                "currency": "USD",
                "used": 25.0,
                "limit": 100.0,
                "remaining": 75.0,
                "reset_at": "2026-10-18T00:00:00Z"
            }
        }),
        11,
    );
    assert_eq!(ok_entry.status, ProviderQuotaStatus::Ok);
    let snap = ok_entry.quota.expect("quota snapshot");
    assert_eq!(snap.balance, Some(75.0));
    assert_eq!(snap.windows.len(), 1);
    assert_eq!(snap.windows[0].usage_percent, Some(25.0));
    assert_eq!(
        snap.windows[0].resets_at.as_deref(),
        Some("2026-10-18T00:00:00Z")
    );
}

#[tokio::test]
async fn background_loops_keep_zero_event_receivers_and_wake_on_real_lifecycle_events() {
    use std::sync::Arc;

    use crate::gateway::state::SharedInit;
    use zenpie_core::crypto::MasterKey;
    use zenpie_host::HostPolicy;
    use zenpie_host::probe::CrashGuard;
    use zenpie_host::wasm::HttpPolicy;
    use zenpie_x::dirs::Dirs;

    let tmp = tempfile::tempdir().expect("tmp");
    let dirs = Dirs::resolve(Some(&tmp.path().to_string_lossy())).expect("dirs");
    dirs.ensure().expect("ensure");
    let guard = Arc::new(CrashGuard::open(&dirs.state).expect("guard"));
    let shared = crate::gateway::Shared::new(SharedInit {
        dirs,
        instance_id: "inst_wake_test".into(),
        key: MasterKey::from_bytes([5u8; 32]),
        config: GatewayConfig::default(),
        host_policy: HostPolicy::default(),
        http_policy: HttpPolicy::default(),
        allow_stdio_mcp: true,
        guard,
        safe_mode: false,
    })
    .expect("shared");

    // Verify all 4 background loops subscribe to 0 broadcast receivers on `shared.events`.
    let t_peer = tokio::spawn(crate::gateway::federation::peer_probe_loop(Arc::clone(
        &shared,
    )));
    let t_sync = tokio::spawn(crate::gateway::sync::background_fetch_loop(Arc::clone(
        &shared,
    )));
    let t_models = tokio::spawn(crate::gateway::provider_models::auto_refresh_loop(
        Arc::clone(&shared),
        Arc::clone(&shared.provider_models),
    ));
    let t_quota = tokio::spawn(super::quota_cache::background_quota_refresh_loop(
        Arc::clone(&shared),
    ));
    tokio::task::yield_now().await;
    assert_eq!(
        shared.events.receiver_count(),
        0,
        "background loops must use dedicated Notify handles and never subscribe to shared.events"
    );
    assert!(!shared.has_event_subscribers());

    // Shut down spawned loops before asserting direct Notify routing cleanly.
    shared.request_shutdown();
    for handle in [t_peer, t_sync, t_models, t_quota] {
        tokio::time::timeout(std::time::Duration::from_secs(2), handle)
            .await
            .expect("background loop must exit promptly on shutdown")
            .expect("join");
    }

    // Verify real emitted events wake their exact target Notify handles (and noisy traffic does not).
    let drain = |notify: &tokio::sync::Notify| {
        let mut fut = std::pin::pin!(notify.notified());
        fut.as_mut().enable();
        let waker = std::task::Waker::noop();
        let mut cx = std::task::Context::from_waker(waker);
        let _ = fut.as_mut().poll(&mut cx);
    };
    let assert_wakes = |notify: &tokio::sync::Notify, event: &str, data: serde_json::Value| {
        drain(notify);
        let mut fut = std::pin::pin!(notify.notified());
        fut.as_mut().enable();
        shared.emit(event, data);
        let waker = std::task::Waker::noop();
        let mut cx = std::task::Context::from_waker(waker);
        assert!(
            fut.as_mut().poll(&mut cx).is_ready(),
            "event {event:?} must wake target Notify"
        );
    };
    let assert_no_wake = |notify: &tokio::sync::Notify, event: &str, data: serde_json::Value| {
        drain(notify);
        let mut fut = std::pin::pin!(notify.notified());
        fut.as_mut().enable();
        shared.emit(event, data);
        let waker = std::task::Waker::noop();
        let mut cx = std::task::Context::from_waker(waker);
        assert!(
            fut.as_mut().poll(&mut cx).is_pending(),
            "noisy event {event:?} must not wake background Notify"
        );
    };

    for (ev, data) in [
        ("keypool.changed", json!({"plugin": "p"})),
        ("plugin.state_changed", json!([])),
        ("plugin.reloaded", json!({"id": "p"})),
        ("plugin.updated", json!({"id": "p"})),
        ("plugin.rolled_back", json!({"id": "p"})),
        ("plugin.settings_changed", json!({"plugin_id": "p"})),
        ("storage.changed", json!({"freed_bytes": 1})),
        ("config.changed", json!({"what": "sync.imported"})),
        ("config.changed", json!({"what": "plugin.enabled"})),
    ] {
        assert_wakes(&shared.models_wake, ev, data);
    }
    for (ev, data) in [
        ("config.changed", json!({"what": "peer.added"})),
        ("config.changed", json!({"what": "peer.updated"})),
        ("config.changed", json!({"what": "peer.removed"})),
        ("config.changed", json!({"what": "sync.imported"})),
    ] {
        assert_wakes(&shared.peer_wake, ev, data);
    }
    assert_wakes(
        &shared.sync_wake,
        "sync.status_changed",
        json!({"what": "config.updated"}),
    );

    // High-frequency SSE traffic and probe health transitions must not wake background loops.
    assert_no_wake(
        &shared.peer_wake,
        "request.phase",
        json!({"phase": "start"}),
    );
    assert_no_wake(&shared.peer_wake, "peer.state_changed", json!({"id": "p1"}));
    assert_no_wake(&shared.sync_wake, "monitor.updated", json!({"kind": "log"}));
    assert_no_wake(
        &shared.models_wake,
        "request.phase",
        json!({"phase": "completed"}),
    );
}

#[tokio::test]
async fn router_put_and_get_validate_normalize_and_persist_reasoning_efforts() {
    use std::sync::Arc;

    use axum::Json;
    use axum::extract::State;
    use axum::http::StatusCode;
    use axum::response::IntoResponse;
    use zenpie_api::{RouterCandidateDto, RouterRouteDto};
    use zenpie_core::crypto::MasterKey;
    use zenpie_host::HostPolicy;
    use zenpie_host::probe::CrashGuard;
    use zenpie_host::wasm::HttpPolicy;
    use zenpie_x::dirs::Dirs;

    use crate::gateway::state::SharedInit;

    let tmp = tempfile::tempdir().expect("tmp");
    let dirs = Dirs::resolve(Some(&tmp.path().to_string_lossy())).expect("dirs");
    dirs.ensure().expect("ensure");
    let guard = Arc::new(CrashGuard::open(&dirs.state).expect("guard"));
    let shared = crate::gateway::Shared::new(SharedInit {
        dirs,
        instance_id: "inst_router_test".into(),
        key: MasterKey::from_bytes([7u8; 32]),
        config: GatewayConfig::default(),
        host_policy: HostPolicy::default(),
        http_policy: HttpPolicy::default(),
        allow_stdio_mcp: true,
        guard,
        safe_mode: false,
    })
    .expect("shared");

    // 1. Unknown, empty, and "default" effort tokens are rejected with 400 + Chinese error message.
    for bad in ["ultra", "", "default", "super-high"] {
        let bad_dto = RouterConfigDto {
            routes: vec![RouterRouteDto {
                name: "coding-fast".into(),
                reasoning_efforts: vec!["low".into(), bad.into()],
                candidates: vec![RouterCandidateDto {
                    provider: Some("openai".into()),
                    model: "o3-mini".into(),
                    ..Default::default()
                }],
                ..Default::default()
            }],
            ..Default::default()
        };
        let err = validate_router_dto(&bad_dto).expect_err("must reject invalid effort");
        let resp = err.into_response();
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
        let bytes = axum::body::to_bytes(resp.into_body(), 4096)
            .await
            .expect("body");
        let v: serde_json::Value = serde_json::from_slice(&bytes).expect("json");
        assert_eq!(v["code"], "invalid_input");
        let msg = v["message"].as_str().unwrap_or_default();
        assert!(msg.contains("coding-fast"), "msg={msg}");
        assert!(msg.contains("low / medium / high"), "msg={msg}");

        assert!(
            put_router(State(Arc::clone(&shared)), Json(bad_dto))
                .await
                .is_err()
        );
    }

    // 2. Valid mixed-case, duplicated, out-of-order tokens are normalized to canonical order and persisted.
    let good_dto = RouterConfigDto {
        routes: vec![
            RouterRouteDto {
                name: "coding-bounded".into(),
                reasoning_efforts: vec!["HIGH".into(), "low".into(), "Medium".into(), "low".into()],
                candidates: vec![RouterCandidateDto {
                    plugin: Some("provider-custom".into()),
                    provider: Some("openai".into()),
                    model: "o3-mini".into(),
                    ..Default::default()
                }],
                ..Default::default()
            },
            RouterRouteDto {
                name: "coding-inherit".into(),
                reasoning_efforts: Vec::new(),
                candidates: vec![RouterCandidateDto {
                    plugin: Some("provider-custom".into()),
                    provider: Some("openai".into()),
                    model: "gpt-5".into(),
                    ..Default::default()
                }],
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    let Json(put_body) = put_router(State(Arc::clone(&shared)), Json(good_dto))
        .await
        .expect("put_router succeeds");
    assert_eq!(put_body["ok"], json!(true));

    let Json(fetched) = get_router(State(Arc::clone(&shared))).await;
    assert_eq!(fetched.routes.len(), 2);
    assert_eq!(
        fetched.routes[0].reasoning_efforts,
        vec!["low", "medium", "high"]
    );
    assert!(fetched.routes[1].reasoning_efforts.is_empty());

    // Verify disk persistence via router_from_dto / router_to_dto roundtrip.
    let core_cfg = router_from_dto(fetched.clone());
    assert_eq!(
        core_cfg.routes[0].reasoning_efforts,
        vec!["low", "medium", "high"]
    );
    assert_eq!(router_to_dto(&core_cfg), fetched);
}
