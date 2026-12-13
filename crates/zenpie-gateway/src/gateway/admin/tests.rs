use serde_json::json;
use zenpie_api::{
    KeyPoolSpec, ProviderQuotaEntry, ProviderQuotaSnapshot, ProviderQuotaStatus, RouterConfigDto,
};
use zenpie_core::config::{GatewayConfig, NewPoolKey};
use zenpie_core::router::RouterConfig;
use zenpie_host::wasm::HostKeyPools;

use super::config_routes::{router_from_dto, router_to_dto};
use super::providers::{
    ConfiguredQuotaAction, ProviderDescriptor, classify_quota_error, interpret_quota_value,
    parse_provider_descriptors, plan_configured_quota_check, provider_quota_pool_configured,
    redact_quota_json, retain_configured_quota_entry,
};

#[test]
fn quota_error_classification_covers_all_plugin_conventions() {
    assert_eq!(
        classify_quota_error(Some("unsupported"), "不支持"),
        ProviderQuotaStatus::Unsupported
    );
    assert_eq!(
        classify_quota_error(
            Some("invalid-input"),
            "查看额度需要 ZenMux 管理 Key（sk-mgmt- 开头）"
        ),
        ProviderQuotaStatus::Unconfigured
    );
    assert_eq!(
        classify_quota_error(Some("needs-reauth"), "KeyPool 为空"),
        ProviderQuotaStatus::Unconfigured
    );
    assert_eq!(
        classify_quota_error(Some("auth-expired"), "OAuth token expired"),
        ProviderQuotaStatus::Unconfigured
    );
    assert_eq!(
        classify_quota_error(Some("not-found"), "尚未配置凭据"),
        ProviderQuotaStatus::Unconfigured
    );
    assert_eq!(
        classify_quota_error(Some("unconfigured"), "尚未配置 API Key"),
        ProviderQuotaStatus::Unconfigured
    );
    assert_eq!(
        classify_quota_error(Some("unauthorized"), "ZenMux 管理 Key 无效或已被吊销"),
        ProviderQuotaStatus::Error
    );
    assert_eq!(
        classify_quota_error(Some("timeout"), "上游超时"),
        ProviderQuotaStatus::Error
    );
    assert_eq!(
        classify_quota_error(Some("internal"), "上游返回 500"),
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
        quota_pool: None,
        protocols: Vec::new(),
        supports_custom_instances: None,
        default_base_url: None,
        extra_pools: Vec::new(),
    };
    let global = ProviderDescriptor {
        id: "minimax-global".into(),
        name: "MiniMax Global".into(),
        pool: "minimax-global".into(),
        auth: vec!["api_key".into()],
        quota_supported: Some(true),
        quota_pool: None,
        protocols: Vec::new(),
        supports_custom_instances: None,
        default_base_url: None,
        extra_pools: Vec::new(),
    };
    let zenmux = ProviderDescriptor {
        id: "zenmux-builder".into(),
        name: "ZenMux Builder".into(),
        pool: "zenmux-builder".into(),
        auth: vec!["api_key".into()],
        quota_supported: Some(true),
        quota_pool: Some("zenmux-management".into()),
        protocols: Vec::new(),
        supports_custom_instances: None,
        default_base_url: None,
        extra_pools: Vec::new(),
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
    redact_quota_json(&pools, &mut ok_val);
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
        protocols: Vec::new(),
        supports_custom_instances: None,
        default_base_url: None,
        extra_pools: Vec::new(),
    };
    let payg = ProviderDescriptor {
        id: "zenmux-payg".into(),
        name: "ZenMux Pay As You Go".into(),
        pool: "zenmux-payg".into(),
        auth: vec!["api_key".into()],
        quota_supported: Some(true),
        quota_pool: Some("zenmux-management".into()),
        protocols: Vec::new(),
        supports_custom_instances: None,
        default_base_url: None,
        extra_pools: Vec::new(),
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
        quota_pool: None,
        protocols: Vec::new(),
        supports_custom_instances: Some(true),
        default_base_url: None,
        extra_pools: Vec::new(),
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
