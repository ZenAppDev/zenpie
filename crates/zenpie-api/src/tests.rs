use std::collections::BTreeMap;

use serde_json::Value;

use super::*;

#[test]
fn plugin_state_wire_shape() {
    let info = PluginInfo {
        id: "mcp-hub".into(),
        name: "MCP Hub".into(),
        description: "MCP 工具与检索中枢".into(),
        version: "0.1.0".into(),
        kind: "wasm".into(),
        slots: vec![SlotInfo {
            slot: "mcp".into(),
            cardinality: "exclusive".into(),
        }],
        sha256: None,
        source: "x".into(),
        enabled: true,
        state: PluginState::Active {
            instantiated: false,
        },
        ui: None,
        capabilities: Value::Null,
        icon_svg: Some("<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 24 24\"/>".into()),
        ..Default::default()
    };
    let v = serde_json::to_value(&info).expect("ser");
    assert_eq!(v["state"], "active");
    assert_eq!(v["instantiated"], false);
    assert_eq!(v["description"], "MCP 工具与检索中枢");
    assert!(v["icon_svg"].as_str().is_some());
    let back: PluginInfo = serde_json::from_value(v.clone()).expect("de");
    assert_eq!(back, info);

    let mut legacy = v;
    legacy.as_object_mut().expect("obj").remove("description");
    legacy.as_object_mut().expect("obj").remove("icon_svg");
    let legacy_back: PluginInfo = serde_json::from_value(legacy).expect("legacy de");
    assert_eq!(legacy_back.description, "");
    assert_eq!(legacy_back.icon_svg, None);
}

#[test]
fn masking() {
    assert_eq!(mask_secret("tvly-abcdef9f2a"), "tvly••••9f2a");
    assert_eq!(mask_secret("short"), "••••");
    assert_eq!(
        paths::plugin("mcp-hub", "confirm"),
        "/api/v1/plugins/mcp-hub/confirm"
    );
}

#[test]
fn network_zone_inference_matches_spec() {
    assert_eq!(
        NetworkZone::infer_from_url("http://127.0.0.1:3625"),
        NetworkZone::Local
    );
    assert_eq!(
        NetworkZone::infer_from_url("http://localhost:3625"),
        NetworkZone::Local
    );
    assert_eq!(
        NetworkZone::infer_from_url("https://[::1]:3625"),
        NetworkZone::Local
    );
    assert_eq!(
        NetworkZone::infer_from_url("https://192.168.1.50:3625"),
        NetworkZone::Intranet
    );
    assert_eq!(
        NetworkZone::infer_from_url("https://10.0.5.12:3625"),
        NetworkZone::Intranet
    );
    assert_eq!(
        NetworkZone::infer_from_url("https://100.88.1.2:3625"),
        NetworkZone::Intranet
    );
    assert_eq!(
        NetworkZone::infer_from_url("https://gpu.corp.internal:3625"),
        NetworkZone::Intranet
    );
    assert_eq!(
        NetworkZone::infer_from_url("https://zp.example.com"),
        NetworkZone::External
    );
    assert_eq!(
        NetworkZone::infer_from_url("http://app.localhost:3625"),
        NetworkZone::Local
    );
    assert_eq!(
        NetworkZone::infer_from_url("https://[::ffff:127.0.0.1]:3625"),
        NetworkZone::Local
    );
    assert_eq!(
        NetworkZone::infer_from_url("https://[::ffff:192.168.1.5]:3625"),
        NetworkZone::Intranet
    );
    assert_eq!(
        NetworkZone::infer_from_url("https://nas.home.arpa:3625"),
        NetworkZone::Intranet
    );
    assert_eq!(
        NetworkZone::infer_from_url("https://box.tailnet.ts.net:3625"),
        NetworkZone::Intranet
    );
    assert_eq!(
        NetworkZone::infer_from_url("http://mac-studio:3625"),
        NetworkZone::Intranet
    );
    assert_eq!(NetworkZone::classify_host(""), NetworkZone::External);
}

#[test]
fn effort_ladder_and_mcp_slug_helpers_are_consistent() {
    assert!(is_canonical_effort("High"));
    assert!(!is_canonical_effort("turbo"));
    assert_eq!(effort_rank("off"), Some(0));
    assert_eq!(effort_rank("max"), Some(EFFORT_ORDER.len() - 1));
    assert_eq!(
        normalize_effort_list(&[
            "HIGH".into(),
            "default".into(),
            "low".into(),
            "high".into(),
            "".into(),
            "unknown".into(),
        ]),
        vec!["low", "high"]
    );
    let supported = vec!["low".to_string(), "high".to_string()];
    assert_eq!(clamp_effort("medium", &supported).as_deref(), Some("high"));
    assert_eq!(
        clamp_effort("minimal", &["none".to_string(), "high".to_string()]).as_deref(),
        Some("high")
    );
    assert_eq!(clamp_effort("xhigh", &supported).as_deref(), Some("high"));
    assert_eq!(
        clamp_effort("off", &["none".to_string()]).as_deref(),
        Some("none")
    );
}

#[test]
fn pipeline_contract_defaults_and_roundtrip() {
    let cfg = PipelineConfig {
        middlewares: vec![MiddlewareBinding {
            plugin_id: "middleware-redact".into(),
            ..MiddlewareBinding::default()
        }],
        observers: vec![ObserverBinding {
            plugin_id: "observer-ledger".into(),
            ..ObserverBinding::default()
        }],
    };
    let raw = serde_json::to_string(&cfg).expect("ser");
    let back: PipelineConfig = serde_json::from_str(&raw).expect("de");
    assert_eq!(back, cfg);
    assert_eq!(
        back.middlewares[0].on_error,
        MiddlewareErrorPolicy::FailOpen
    );
    assert_eq!(back.middlewares[0].timeout_ms, 2000);
    assert_eq!(
        back.middlewares[0].surfaces,
        vec![PipelineSurface::Inference, PipelineSurface::Mcp]
    );
    assert_eq!(back.observers[0].queue_capacity, 1024);
    assert_eq!(back.observers[0].flush_interval_secs, 30);
    assert_eq!(back.observers[0].timeout_ms, 3000);
    assert_eq!(
        back.observers[0].events.len(),
        DEFAULT_OBSERVER_EVENTS.len()
    );
    assert_eq!(
        paths::observer_flush("observer-ledger"),
        "/api/v1/observers/observer-ledger/flush"
    );
}

#[test]
fn provider_quota_contract_deserializes_zenmux_and_generic_payloads() {
    assert_eq!(paths::PROVIDERS_QUOTA, "/api/v1/providers/quota");
    let builder_raw = serde_json::json!({
        "plan": "zenmux-builder",
        "label": "ZenMux Builder Plan",
        "tier": "pro",
        "account_status": "suspended",
        "healthy": false,
        "warning": "账户状态异常",
        "expires_at": "2027-01-01T00:00:00Z",
        "effective_usd_per_flow": 0.01,
        "unit": "Flows",
        "windows": [
            {"name": "5 小时", "used": 12.0, "limit": 100.0, "usage_percent": 12.0, "resets_at": "2026-12-09T12:00:00Z", "remaining_resets": 2},
            {"name": "本月", "used": null, "limit": 500.0, "resets_at": null}
        ]
    });
    let builder: ProviderQuotaSnapshot =
        serde_json::from_value(builder_raw).expect("zenmux builder");
    assert_eq!(builder.plan.as_deref(), Some("zenmux-builder"));
    assert_eq!(builder.tier.as_deref(), Some("pro"));
    assert_eq!(builder.healthy, Some(false));
    assert_eq!(builder.windows.len(), 2);
    assert_eq!(builder.windows[0].remaining_resets, Some(2));
    assert_eq!(builder.windows[1].used, None);
    assert_eq!(builder.windows[1].limit, Some(500.0));

    let payg_raw = serde_json::json!({
        "provider_id": "zenmux-payg",
        "label": "ZenMux Pay As You Go",
        "currency": "usd",
        "balance": -1.25,
        "display": "-$1.2500",
        "top_up": 0.0,
        "bonus": 0.0,
        "windows": []
    });
    let payg: ProviderQuotaSnapshot = serde_json::from_value(payg_raw).expect("payg");
    assert_eq!(payg.plan.as_deref(), Some("zenmux-payg"));
    assert_eq!(payg.balance, Some(-1.25));
    assert_eq!(payg.display.as_deref(), Some("-$1.2500"));

    let resp = ProviderQuotaResponse {
        fetched_at: 1_700_000_000,
        entries: vec![
            ProviderQuotaEntry {
                plugin_id: "provider-zenmux".into(),
                provider_id: "zenmux-builder".into(),
                label: "ZenMux Builder Plan".into(),
                quota_pool: Some("zenmux-management".into()),
                status: ProviderQuotaStatus::Ok,
                quota: Some(builder),
                ..ProviderQuotaEntry::default()
            },
            ProviderQuotaEntry {
                plugin_id: "provider-std".into(),
                provider_id: "openai".into(),
                label: "openai".into(),
                status: ProviderQuotaStatus::Unsupported,
                ..ProviderQuotaEntry::default()
            },
        ],
    };
    let wire = serde_json::to_string(&resp).expect("ser");
    let back: ProviderQuotaResponse = serde_json::from_str(&wire).expect("de");
    assert_eq!(back, resp);
}

#[test]
fn provider_and_mcp_server_dtos_roundtrip() {
    assert_eq!(paths::PROVIDERS, "/api/v1/providers");
    assert_eq!(paths::PROVIDERS_MODELS, "/api/v1/providers/models");
    assert_eq!(
        paths::PROVIDERS_MODELS_REFRESH,
        "/api/v1/providers/models/refresh"
    );
    let refresh_req: RefreshProviderModelsRequest =
        serde_json::from_str("{}").expect("default refresh req");
    assert!(refresh_req.sync_routes);
    let models_resp = ProviderModelsResponse {
        ttl_secs: 1800,
        updated_at: 1_700_000_000,
        providers: vec![ProviderModelsEntry {
            plugin_id: "provider-minimax".into(),
            provider_id: "minimax-cn".into(),
            label: "MiniMax CN".into(),
            pool: "minimax-cn".into(),
            protocols: vec!["openai".into(), "anthropic".into()],
            status: ProviderModelFetchStatus::Ok,
            models: vec![ProviderModelItem {
                id: "MiniMax-M5".into(),
                name: "MiniMax M5".into(),
                protocols: vec!["openai".into(), "anthropic".into()],
                ..ProviderModelItem::default()
            }],
            fetched_at: 1_700_000_000,
            added: vec!["MiniMax-M5".into()],
            ..ProviderModelsEntry::default()
        }],
        routes_added: vec!["MiniMax-M5".into()],
    };
    let models_wire = serde_json::to_string(&models_resp).expect("ser models");
    let models_back: ProviderModelsResponse =
        serde_json::from_str(&models_wire).expect("de models");
    assert_eq!(models_back, models_resp);
    assert_eq!(paths::MCP_SERVERS, "/api/v1/mcp/servers");
    assert_eq!(
        paths::mcp_server("context7"),
        "/api/v1/mcp/servers/context7"
    );
    assert_eq!(
        paths::mcp_server_test("context7"),
        "/api/v1/mcp/servers/context7/test"
    );
    assert_eq!(
        paths::provider_authorize("provider-copilot", "copilot"),
        "/api/v1/providers/provider-copilot/copilot/authorize"
    );
    assert_eq!(
        paths::provider_finish("provider-copilot", "copilot"),
        "/api/v1/providers/provider-copilot/copilot/finish"
    );

    let update = UpdatePoolKeyRequest {
        label: Some("cn-main".into()),
        secret: Some("sk-rotated".into()),
        weight: Some(2),
        priority: Some(0),
    };
    assert_eq!(
        serde_json::from_str::<UpdatePoolKeyRequest>(
            &serde_json::to_string(&update).expect("ser update")
        )
        .expect("de update"),
        update
    );

    let prov = ProviderDescriptorInfo {
        plugin_id: "provider-copilot".into(),
        plugin_name: "GitHub Copilot".into(),
        provider_id: "copilot".into(),
        name: "GitHub Copilot".into(),
        auth: vec!["device_code".into()],
        quota_supported: Some(true),
        quota_pool: None,
        ..Default::default()
    };
    assert_eq!(
        serde_json::from_str::<ProviderDescriptorInfo>(
            &serde_json::to_string(&prov).expect("ser prov")
        )
        .expect("de prov"),
        prov
    );

    let server = McpServerInfo {
        plugin_id: "mcp-hub".into(),
        id: "context7".into(),
        label: "Context7".into(),
        url: "https://mcp.context7.com/mcp".into(),
        command: None,
        args: Vec::new(),
        env: Vec::new(),
        auth_pool: Some("context7".into()),
        auth_headers: vec![McpServerAuthHeaderInfo {
            name: "authorization".into(),
            pool: "context7".into(),
            bearer: true,
            keys: vec![PoolKeyStatus {
                id: 1,
                label: "main".into(),
                masked: "ctx7••••1234".into(),
                health: "healthy".into(),
                cooldown_secs: None,
                weight: 1,
                priority: 0,
            }],
        }],
        source: None,
        canonical_slug: Some("context7".into()),
        oauth: None,
    };
    assert_eq!(
        serde_json::from_str::<McpServerInfo>(&serde_json::to_string(&server).expect("ser server"))
            .expect("de server"),
        server
    );

    let env_in = McpEnvInput {
        name: "API_TOKEN".into(),
        secret: Some("super-secret-env".into()),
        ..McpEnvInput::default()
    };
    let hdr_in = McpAuthHeaderInput {
        name: "authorization".into(),
        bearer: true,
        secret: Some("super-secret-header".into()),
        ..McpAuthHeaderInput::default()
    };
    assert!(!format!("{env_in:?}").contains("super-secret-env"));
    assert!(!format!("{hdr_in:?}").contains("super-secret-header"));
}

#[test]
fn request_trace_telemetry_fields_default_and_roundtrip() {
    let legacy = serde_json::json!({
        "request_id": "req_legacy",
        "instance_id": "inst_a",
        "started_at_ms": 1_700_000_000_000u64,
        "kind": "inference",
        "status": 200,
        "total_ms": 120
    });
    let parsed: RequestTrace = serde_json::from_value(legacy).expect("de legacy trace");
    assert_eq!(parsed.ttft_ms, None);
    assert_eq!(parsed.input_tokens, None);
    assert_eq!(parsed.output_tokens, None);
    assert_eq!(parsed.cache_read_tokens, None);
    assert_eq!(parsed.cache_write_tokens, None);

    let full = RequestTrace {
        request_id: "req_tel".into(),
        instance_id: "inst_a".into(),
        started_at_ms: 1_700_000_000_000,
        kind: "inference".into(),
        model: Some("claude-sonnet-4".into()),
        protocol: Some("anthropic".into()),
        status: 200,
        total_ms: 1_800,
        ttft_ms: Some(320),
        input_tokens: Some(1_000),
        output_tokens: Some(250),
        cache_read_tokens: Some(750),
        cache_write_tokens: Some(100),
        ..Default::default()
    };
    let wire = serde_json::to_string(&full).expect("ser trace");
    let back: RequestTrace = serde_json::from_str(&wire).expect("de trace");
    assert_eq!(back, full);
}

#[test]
fn route_b_hub_and_provider_capability_dtos_roundtrip() {
    assert_eq!(paths::ROUTER, "/api/v1/router");
    assert_eq!(paths::PROTOCOL, "/api/v1/protocol");
    assert_eq!(
        paths::plugin_ui("provider-openai", "describe"),
        "/api/v1/plugins/provider-openai/ui/describe"
    );

    let cap = ProviderCapabilityInfo {
        plugin_id: "provider-openai".into(),
        plugin_name: "OpenAI".into(),
        provider_id: "openai".into(),
        name: "OpenAI".into(),
        auth: vec!["api_key".into()],
        quota_supported: Some(false),
        quota_pool: None,
        protocols: vec!["openai_chat".into(), "openai_responses".into()],
        supports_custom_instances: true,
        supports_custom_endpoints: false,
        default_base_url: Some("https://api.openai.com/v1".into()),
        extra_pools: vec![KeyPoolSpec {
            pool: "openai-admin".into(),
            label: "Management Key".into(),
            description: Some("Optional quota/admin key".into()),
            purpose: Some("quota".into()),
            optional: true,
            prefixes: vec!["sk-admin-".into()],
            console_url: Some(
                "https://platform.openai.com/settings/organization/admin-keys".into(),
            ),
        }],
        ..Default::default()
    };
    let wire = serde_json::to_string(&cap).expect("ser cap");
    let cap_back: ProviderCapabilityInfo = serde_json::from_str(&wire).expect("de cap");
    assert_eq!(cap_back, cap);
    let legacy: ProviderDescriptorInfo = serde_json::from_str(&wire).expect("de legacy");
    assert_eq!(legacy, ProviderDescriptorInfo::from(cap));

    let decision_cfg = serde_json::json!({
        "enabled": true,
        "kind": "systemone",
        "model": "jev-latest",
        "min_confidence": 0.6
    });
    let router = RouterConfigDto {
        routes: vec![
            RouterRouteDto {
                name: "smart-coding".into(),
                decision: Some(decision_cfg.clone()),
                candidates: vec![RouterCandidateDto {
                    id: Some("sonnet-default".into()),
                    description: Some("General coding".into()),
                    plugin: Some("provider-std".into()),
                    provider: Some("anthropic".into()),
                    model: "claude-sonnet-4-5".into(),
                    protocol: Some("anthropic".into()),
                    ..Default::default()
                }],
                ..Default::default()
            },
            RouterRouteDto {
                name: "gpt-4o".into(),
                candidates: vec![RouterCandidateDto {
                    plugin: Some("provider-std".into()),
                    provider: Some("openai".into()),
                    model: "gpt-4o".into(),
                    protocol: Some("openai_chat".into()),
                    ..Default::default()
                }],
                ..Default::default()
            },
        ],
        aliases: BTreeMap::from([("default".into(), "gpt-4o".into())]),
        default_route: Some("gpt-4o".into()),
        disabled_direct_models: Default::default(),
    };
    let router_wire = serde_json::to_value(&router).expect("ser router");
    assert_eq!(router_wire["routes"][0]["decision"], decision_cfg);
    assert_eq!(
        router_wire["routes"][0]["candidates"][0]["id"],
        "sonnet-default"
    );
    assert_eq!(
        router_wire["routes"][0]["candidates"][0]["description"],
        "General coding"
    );
    assert!(router_wire["routes"][1].get("decision").is_none());
    assert!(
        router_wire["routes"][1]["candidates"][0]
            .get("id")
            .is_none()
    );
    assert_eq!(
        serde_json::from_value::<RouterConfigDto>(router_wire).expect("de router"),
        router
    );

    let legacy_status: Status = serde_json::from_value(serde_json::json!({
        "version": "0.4.0",
        "inference_addr": "127.0.0.1:3625",
        "admin_addr": "127.0.0.1:3626",
        "uptime_secs": 1,
        "safe_mode": false,
        "revision": 1
    }))
    .expect("de legacy status");
    assert!(legacy_status.mcp_enabled);
    assert!(!legacy_status.skills_enabled);
    assert_eq!(legacy_status.web_search_mode, WebSearchMode::Auto);
}

#[test]
fn wave2_model_selection_policy_trace_network_and_log_dtos_roundtrip() {
    assert_eq!(
        paths::PROVIDERS_MODELS_SELECTION,
        "/api/v1/providers/models/selection"
    );
    assert_eq!(paths::MODELS_POLICY, "/api/v1/models/policy");
    assert_eq!(paths::NETWORK, "/api/v1/network");
    assert_eq!(paths::NETWORK_TEST, "/api/v1/network/test");
    assert_eq!(paths::LOGS_FILES, "/api/v1/logs/files");
    assert_eq!(paths::LOGS_TAIL, "/api/v1/logs/tail");

    let legacy_model: ProviderModelItem =
        serde_json::from_value(serde_json::json!({"id": "gpt-4o"})).expect("legacy model");
    assert!(legacy_model.enabled);
    assert!(legacy_model.reasoning_efforts.is_empty());
    assert_eq!(legacy_model.default_reasoning_effort, None);
    assert!(ProviderModelItem::default().enabled);
    assert_eq!(ProviderModelsEntry::default().selection_mode, "all");

    let sel = UpdateProviderModelsSelectionRequest {
        plugin_id: "provider-zenmux".into(),
        provider_id: "zenmux-builder".into(),
        mode: "allowlist".into(),
        enabled: vec!["anthropic/claude-sonnet-4-6".into()],
        disabled: vec![],
    };
    assert_eq!(
        serde_json::from_str::<UpdateProviderModelsSelectionRequest>(
            &serde_json::to_string(&sel).expect("ser sel")
        )
        .expect("de sel"),
        sel
    );

    let policy = ModelPolicyDto {
        global_max_context_tokens: Some(524_288),
        per_agent_max_context_tokens: BTreeMap::from([("claude".into(), 200_000)]),
        per_agent_reasoning_effort: BTreeMap::from([("claude".into(), "high".into())]),
    };
    assert_eq!(policy.cap_context(None, Some(1_000_000)), Some(524_288));
    assert_eq!(policy.cap_context(None, Some(128_000)), Some(128_000));
    assert_eq!(
        policy.cap_context(Some("claude"), Some(1_000_000)),
        Some(200_000)
    );
    assert_eq!(
        serde_json::from_str::<ModelPolicyDto>(
            &serde_json::to_string(&policy).expect("ser policy")
        )
        .expect("de policy"),
        policy
    );

    let trace = RequestTrace {
        request_id: "req_detail".into(),
        instance_id: "inst_1".into(),
        started_at_ms: 1_700_000_000_000,
        kind: "inference".into(),
        status: 200,
        total_ms: 950,
        actual_model: Some("claude-sonnet-4-6".into()),
        served_model: Some("claude-sonnet-4-6-20260201".into()),
        reasoning_effort: Some("high".into()),
        reasoning_tokens: Some(640),
        reasoning_observed: true,
        stop_reason: Some("end_turn".into()),
        error_summary: None,
        ..Default::default()
    };
    assert_eq!(
        serde_json::from_str::<RequestTrace>(&serde_json::to_string(&trace).expect("ser trace"))
            .expect("de trace"),
        trace
    );

    let net = NetworkConfigDto {
        no_proxy: "localhost,127.0.0.1".into(),
        effective_source: Some("profile:us".into()),
        effective_proxy: Some("socks5h://127.0.0.1:1080".into()),
        default_target: ProxyTargetDto::Profile("us".into()),
        proxies: vec![ProxyProfileDto {
            id: "us".into(),
            name: "US Gateway".into(),
            url: "socks5h://127.0.0.1:1080".into(),
            no_proxy: Some(".internal".into()),
        }],
        scopes: NetworkScopeRoutesDto {
            ota_update: ProxyTargetDto::Direct,
            git_sync: ProxyTargetDto::Profile("us".into()),
            ..Default::default()
        },
        provider_routes: std::collections::BTreeMap::from([(
            "provider-std/openai".into(),
            ProxyTargetDto::Profile("us".into()),
        )]),
        agent_routes: std::collections::BTreeMap::from([(
            "claude-code".into(),
            ProxyTargetDto::Direct,
        )]),
        plugin_routes: std::collections::BTreeMap::from([(
            "tools-git-sync".into(),
            ProxyTargetDto::System,
        )]),
    };
    assert_eq!(
        serde_json::from_str::<NetworkConfigDto>(&serde_json::to_string(&net).expect("ser net"))
            .expect("de net"),
        net
    );

    let net_test = NetworkTestRequest {
        config: Some(net),
        test_url: Some("https://api.github.com".into()),
        target: Some(ProxyTargetDto::Profile("us".into())),
        proxy_url: None,
    };
    assert_eq!(
        serde_json::from_str::<NetworkTestRequest>(
            &serde_json::to_string(&net_test).expect("ser net_test")
        )
        .expect("de net_test"),
        net_test
    );

    let proto_req = UpdateProviderProtocolRequest {
        plugin_id: "provider-std".into(),
        provider_id: "openai".into(),
        protocol: Some("openai_responses".into()),
    };
    assert_eq!(
        serde_json::from_str::<UpdateProviderProtocolRequest>(
            &serde_json::to_string(&proto_req).expect("ser proto_req")
        )
        .expect("de proto_req"),
        proto_req
    );
    assert_eq!(paths::PROVIDER_PROTOCOL, "/api/v1/providers/protocol");

    let log_file = LogFileInfo {
        name: "zenpie-runtime.2026-12-09.log".into(),
        path: "/tmp/logs/zenpie-runtime.2026-12-09.log".into(),
        size_bytes: 1024,
        modified_at: 1_700_000_000,
    };
    assert_eq!(
        serde_json::from_str::<LogFileInfo>(&serde_json::to_string(&log_file).expect("ser log"))
            .expect("de log"),
        log_file
    );
}

#[test]
fn inference_model_item_protocols_default_omission_and_roundtrip() {
    let bare = InferenceModelItem {
        id: "gpt-4o".into(),
        owned_by: "openai".into(),
        ..Default::default()
    };
    let bare_wire = serde_json::to_value(&bare).expect("ser bare model");
    assert!(bare_wire.get("protocols").is_none());

    let legacy: InferenceModelItem = serde_json::from_value(serde_json::json!({
        "id": "claude-sonnet-4-6",
        "owned_by": "anthropic"
    }))
    .expect("de legacy model");
    assert_eq!(legacy.id, "claude-sonnet-4-6");
    assert!(legacy.protocols.is_empty());
    assert!(!legacy.translated);

    let embed = InferenceModelItem {
        id: "text-embedding-3-large".into(),
        owned_by: "openai".into(),
        protocols: vec!["embeddings".into()],
        translated: false,
        providers: vec![ModelProviderOrigin {
            plugin: "provider-std".into(),
            provider: "openai".into(),
            label: "OpenAI".into(),
        }],
        ..Default::default()
    };
    let embed_wire = serde_json::to_value(&embed).expect("ser embed model");
    assert_eq!(embed_wire["protocols"], serde_json::json!(["embeddings"]));
    let embed_back: InferenceModelItem =
        serde_json::from_value(embed_wire).expect("de embed model");
    assert_eq!(embed_back, embed);
}

#[test]
fn web_search_and_mcp_registry_source_dtos_roundtrip() {
    assert_eq!(paths::WEB_SEARCH_POLICY, "/api/v1/web-search/policy");
    assert_eq!(
        paths::MCP_REGISTRY_SOURCES,
        "/api/v1/mcp/registries/sources"
    );
    assert_eq!(federation_headers::SEARCHING, "x-zenpie-searching");

    assert_eq!(WebSearchMode::default(), WebSearchMode::Auto);
    assert!(WebSearchMode::Auto.is_default());
    assert_eq!(
        WebSearchMode::parse("native_only"),
        Some(WebSearchMode::NativeOnly)
    );
    assert_eq!(
        WebSearchMode::parse("emulate"),
        Some(WebSearchMode::Emulate)
    );
    assert_eq!(WebSearchMode::parse("off"), Some(WebSearchMode::Off));
    assert_eq!(WebSearchMode::NativeOnly.as_str(), "native_only");

    let policy = WebSearchPolicyDto {
        mode: WebSearchMode::NativeOnly,
        per_provider: BTreeMap::from([
            ("provider-std/openai".into(), WebSearchMode::Auto),
            ("provider-std/deepseek".into(), WebSearchMode::Emulate),
        ]),
    };
    let policy_wire = serde_json::to_string(&policy).expect("ser policy");
    assert_eq!(
        serde_json::from_str::<WebSearchPolicyDto>(&policy_wire).expect("de policy"),
        policy
    );

    let item = ProviderModelItem {
        id: "gpt-4o".into(),
        web_search: Some(ModelWebSearchCapability {
            protocols: vec!["openai_responses".into()],
            with_function_tools: true,
            quirks: vec!["responses_only".into()],
        }),
        ..Default::default()
    };
    let item_wire = serde_json::to_string(&item).expect("ser item");
    assert_eq!(
        serde_json::from_str::<ProviderModelItem>(&item_wire).expect("de item"),
        item
    );

    let trace = RequestTrace {
        web_search_requests: Some(2),
        web_search_mode: Some("emulated".into()),
        ..Default::default()
    };
    let trace_wire = serde_json::to_value(&trace).expect("ser trace");
    assert_eq!(trace_wire["web_search_requests"], 2);
    assert_eq!(trace_wire["web_search_mode"], "emulated");
    assert_eq!(
        serde_json::from_value::<RequestTrace>(trace_wire).expect("de trace"),
        trace
    );

    let source = mcp_registry::SourceDescriptor {
        id: "smithery".into(),
        label: "Smithery".into(),
        enabled: true,
        auth_configured: false,
        attribution: Some("Powered by Smithery".into()),
    };
    let source_wire = serde_json::to_string(&source).expect("ser source");
    assert_eq!(
        serde_json::from_str::<mcp_registry::SourceDescriptor>(&source_wire).expect("de source"),
        source
    );

    let search = mcp_registry::Search {
        query: "github".into(),
        source: Some("official".into()),
        ..Default::default()
    };
    assert_eq!(
        serde_json::from_str::<mcp_registry::Search>(
            &serde_json::to_string(&search).expect("ser search")
        )
        .expect("de search"),
        search
    );

    let preview_req = mcp_registry::PreviewRequest {
        name: "io.github.org/srv".into(),
        source: Some("glama".into()),
        ..Default::default()
    };
    assert_eq!(
        serde_json::from_str::<mcp_registry::PreviewRequest>(
            &serde_json::to_string(&preview_req).expect("ser preview req")
        )
        .expect("de preview req"),
        preview_req
    );
}

#[test]
fn inflight_and_usage_dtos_roundtrip() {
    assert_eq!(paths::REQUESTS_INFLIGHT, "/api/v1/requests/inflight");
    assert_eq!(paths::USAGE_STATUS, "/api/v1/usage/status");
    assert_eq!(paths::USAGE_SUMMARY, "/api/v1/usage/summary");
    assert_eq!(paths::USAGE_TRACES, "/api/v1/usage/traces");
    assert_eq!(paths::USAGE_FLOW_METRICS, "/api/v1/usage/flow-metrics");
    assert_eq!(paths::USAGE_CLEAR, "/api/v1/usage/clear");
    assert_eq!(paths::usage_trace("req_1"), "/api/v1/usage/traces/req_1");
    assert_eq!(
        paths::usage_trace_preview("req_1"),
        "/api/v1/usage/traces/req_1/preview"
    );

    let flight = InFlightRequest {
        request_id: "req_live_1".into(),
        instance_id: "inst_a".into(),
        kind: "inference".into(),
        agent: Some("claude".into()),
        provider: Some("anthropic".into()),
        model: Some("claude-sonnet-4-6".into()),
        protocol: Some("anthropic".into()),
        phase: RequestPhase::ToolCalling,
        started_at_ms: 1_700_000_000_000,
        phase_since_ms: 1_700_000_000_500,
        ttft_ms: Some(280),
        active_tool: Some("Read".into()),
        output_tokens_est: Some(42),
    };
    assert_eq!(
        serde_json::from_str::<InFlightRequest>(&serde_json::to_string(&flight).expect("ser"))
            .expect("de"),
        flight
    );
    assert!(!RequestPhase::Thinking.is_terminal());
    assert!(RequestPhase::Completed.is_terminal());
    assert!(RequestPhase::Cancelled.is_terminal());
    assert!(RequestPhase::Failed.is_terminal());
    assert_eq!(RequestPhase::Cancelled.as_str(), "cancelled");
    assert_eq!(
        serde_json::from_str::<RequestPhase>("\"cancelled\"").expect("de cancelled"),
        RequestPhase::Cancelled
    );

    let detail = TraceDetailDto {
        available: true,
        plugin_id: Some("usage-observer".into()),
        found: true,
        has_preview: true,
        trace: Some(UsageTraceSummaryDto {
            request_id: "req_live_1".into(),
            kind: "inference".into(),
            status: 200,
            context_breakdown: Some(ContextBreakdownDto {
                tokens: 12_000,
                counted: true,
                held: false,
                turns: 3,
                parts: vec![ContextPartDto {
                    kind: "system".into(),
                    tokens: 2_000,
                    items: vec![ContextItemDto {
                        name: "System Prompt".into(),
                        tag: "prompt".into(),
                        n: 1,
                        tokens: 2_000,
                    }],
                }],
            }),
            ..Default::default()
        }),
        ..Default::default()
    };
    assert_eq!(
        serde_json::from_str::<TraceDetailDto>(&serde_json::to_string(&detail).expect("ser"))
            .expect("de"),
        detail
    );

    let summary = UsageSummaryDto {
        available: true,
        range: "today".into(),
        requests: 5,
        ..Default::default()
    };
    assert_eq!(
        serde_json::from_str::<UsageSummaryDto>(&serde_json::to_string(&summary).expect("ser"))
            .expect("de"),
        summary
    );

    let flow = FlowMetricsDto {
        available: true,
        tok_per_sec: 42.5,
        p50_ttft_ms: Some(310),
        requests_last_min: 4,
        recent_edges: vec![("claude".into(), "anthropic".into())],
        ..Default::default()
    };
    assert_eq!(
        serde_json::from_str::<FlowMetricsDto>(&serde_json::to_string(&flow).expect("ser"))
            .expect("de"),
        flow
    );
}

#[test]
fn model_policy_dto_canonical_agent_lookup_handles_aliases_and_exact_precedence() {
    assert_eq!(canonical_agent_policy_key("Alpha Agent"), "alpha");
    assert_eq!(canonical_agent_policy_key("agent_alpha"), "alpha");
    assert_eq!(canonical_agent_policy_key("agent-alpha-agent"), "alpha");
    assert_eq!(canonical_agent_policy_key("agent"), "agent");

    let policy = ModelPolicyDto {
        global_max_context_tokens: Some(524_288),
        per_agent_max_context_tokens: BTreeMap::from([
            ("alpha".into(), 200_000),
            ("Legacy Tool Agent".into(), 128_000),
            ("tool_exact".into(), 64_000),
            ("tool-exact".into(), 96_000),
        ]),
        per_agent_reasoning_effort: BTreeMap::from([
            ("alpha".into(), "max".into()),
            ("agent-beta".into(), "high".into()),
            ("tool_exact".into(), "low".into()),
            ("tool-exact".into(), "high".into()),
        ]),
    };

    assert_eq!(
        policy.effective_context_cap(Some("tool_exact")),
        Some(64_000)
    );
    assert_eq!(
        policy.reasoning_effort_for_agent(Some("tool_exact")),
        Some("low")
    );
    assert_eq!(
        policy.effective_context_cap(Some("tool-exact")),
        Some(96_000)
    );
    assert_eq!(
        policy.reasoning_effort_for_agent(Some("tool-exact")),
        Some("high")
    );

    for alias in ["Alpha", "Alpha Agent", "agent-alpha", "alpha_agent"] {
        assert_eq!(policy.effective_context_cap(Some(alias)), Some(200_000));
        assert_eq!(policy.reasoning_effort_for_agent(Some(alias)), Some("max"));
    }
    assert_eq!(
        policy.effective_context_cap(Some("legacy-tool")),
        Some(128_000)
    );
    assert_eq!(
        policy.reasoning_effort_for_agent(Some("beta")),
        Some("high")
    );
    assert_eq!(
        policy.reasoning_effort_for_agent(Some("Beta Agent")),
        Some("high")
    );
    assert_eq!(policy.reasoning_effort_for_agent(None), None);
}

#[test]
fn model_policy_dto_normalized_deduplicates_aliases_preferring_canonical_key() {
    let normalized = ModelPolicyDto {
        global_max_context_tokens: Some(262_144),
        per_agent_max_context_tokens: BTreeMap::from([
            ("Alpha Agent".into(), 100_000),
            ("alpha".into(), 200_000),
            ("agent_beta".into(), 128_000),
        ]),
        per_agent_reasoning_effort: BTreeMap::from([
            ("agent-alpha".into(), "low".into()),
            ("alpha".into(), "HIGH".into()),
            ("Beta Agent".into(), "medium".into()),
        ]),
    }
    .normalized();

    assert_eq!(
        normalized.per_agent_max_context_tokens,
        BTreeMap::from([("alpha".into(), 200_000), ("beta".into(), 128_000)])
    );
    assert_eq!(
        normalized.per_agent_reasoning_effort,
        BTreeMap::from([
            ("alpha".into(), "high".into()),
            ("beta".into(), "medium".into())
        ])
    );
}

#[test]
fn mcp_oauth_dtos_roundtrip_and_redact_secrets_in_debug() {
    assert_eq!(
        paths::mcp_server_oauth_authorize("notion"),
        "/api/v1/mcp/servers/notion/oauth/authorize"
    );
    assert_eq!(
        paths::mcp_server_oauth_finish("notion"),
        "/api/v1/mcp/servers/notion/oauth/finish"
    );
    assert_eq!(
        paths::mcp_server_oauth_logout("notion"),
        "/api/v1/mcp/servers/notion/oauth/logout"
    );

    let app = McpOAuthAppInput {
        enabled: true,
        client_id: Some("cid-123".into()),
        client_secret: Some("super-secret-client".into()),
        callback_port: Some(33418),
        scopes: Some("read write".into()),
        ..McpOAuthAppInput::default()
    };
    let app_dbg = format!("{app:?}");
    assert!(!app_dbg.contains("super-secret-client"));
    assert!(app_dbg.contains("<redacted>"));
    assert_eq!(
        serde_json::from_str::<McpOAuthAppInput>(&serde_json::to_string(&app).expect("ser"))
            .expect("de"),
        app
    );

    let finish = McpOAuthFinishRequest {
        auth_id: "st_1".into(),
        callback_url: "http://127.0.0.1:5000/callback?code=secret_code_xyz&state=st_1".into(),
    };
    assert!(!format!("{finish:?}").contains("secret_code_xyz"));

    let info = McpServerOAuthInfo {
        enabled: true,
        signed_in: true,
        pool: Some("mcp-notion-oauth".into()),
        issuer: Some("https://auth.notion.so".into()),
        has_refresh_token: true,
        expires_at: Some(1_700_003_600),
        ..McpServerOAuthInfo::default()
    };
    assert_eq!(
        serde_json::from_str::<McpServerOAuthInfo>(&serde_json::to_string(&info).expect("ser"))
            .expect("de"),
        info
    );

    let auth_resp = McpOAuthAuthorizeResponse {
        status: "needs_host_grant".into(),
        plugin_id: "sample-mcp".into(),
        hosts: vec!["auth.notion.so".into()],
        stage: Some("authorization_server_metadata".into()),
        ..McpOAuthAuthorizeResponse::default()
    };
    assert_eq!(
        serde_json::from_str::<McpOAuthAuthorizeResponse>(
            &serde_json::to_string(&auth_resp).expect("ser")
        )
        .expect("de"),
        auth_resp
    );
}
