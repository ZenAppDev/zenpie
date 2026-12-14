use std::collections::BTreeMap;

use crate::crypto::MasterKey;
use crate::router::RouterConfig;

use super::*;

#[test]
fn roundtrip_and_fail_closed_on_wrong_key() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("gateway.json");
    let key = MasterKey::generate().expect("key");
    let mut cfg = GatewayConfig::default();
    let id = cfg
        .add_pool_key(
            &key,
            "provider-std",
            "openai",
            NewPoolKey {
                label: "main",
                secret: "sk-live-1",
                weight: 1,
                priority: 0,
            },
        )
        .expect("add");
    cfg.save(&path).expect("save");
    let raw = std::fs::read_to_string(&path).expect("read");
    assert!(
        !raw.contains("sk-live-1") && raw.contains("enc:v1:"),
        "明文不得落盘"
    );

    let loaded = GatewayConfig::load(&path, &key).expect("load");
    let keys = loaded
        .pool_keys(&key, "provider-std", "openai")
        .expect("keys");
    assert_eq!(keys[0].id, id);
    assert_eq!(keys[0].secret, "sk-live-1");
    assert!(!format!("{keys:?}").contains("sk-live-1"), "Debug 必须打码");

    let wrong = MasterKey::generate().expect("key");
    assert!(matches!(
        GatewayConfig::load(&path, &wrong),
        Err(ConfigError::Crypto { .. })
    ));
    std::fs::write(&path, "{not json").expect("write");
    assert!(matches!(
        GatewayConfig::load(&path, &key),
        Err(ConfigError::Parse { .. })
    ));
    assert_eq!(
        GatewayConfig::load(&dir.path().join("missing.json"), &key).expect("default"),
        GatewayConfig::default()
    );
}

#[test]
fn update_pool_key_rotates_secret_and_updates_metadata() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("gateway.json");
    let key = MasterKey::generate().expect("key");
    let mut cfg = GatewayConfig::default();
    assert!(!cfg.has_pool_keys("provider-minimax", "minimax-cn"));
    let id = cfg
        .add_pool_key(
            &key,
            "provider-minimax",
            "minimax-cn",
            NewPoolKey {
                label: "cn-old",
                secret: "sk-old-secret",
                weight: 1,
                priority: 0,
            },
        )
        .expect("add");
    assert!(cfg.has_pool_keys("provider-minimax", "minimax-cn"));
    assert!(!cfg.has_pool_keys("provider-minimax", "minimax-global"));

    // Metadata-only update keeps secret untouched.
    let rotated = cfg
        .update_pool_key(
            &key,
            "provider-minimax",
            "minimax-cn",
            id,
            UpdatePoolKey {
                label: Some("cn-renamed"),
                secret: None,
                weight: Some(0), // clamped to 1
                priority: Some(3),
            },
        )
        .expect("meta update");
    assert_eq!(rotated, Some(false));
    let keys = cfg
        .pool_keys(&key, "provider-minimax", "minimax-cn")
        .expect("keys");
    assert_eq!(keys[0].label, "cn-renamed");
    assert_eq!(keys[0].secret, "sk-old-secret");
    assert_eq!(keys[0].weight, 1);
    assert_eq!(keys[0].priority, 3);

    // Secret rotation re-seals under the same key_id and never leaks plaintext on disk.
    let rotated = cfg
        .update_pool_key(
            &key,
            "provider-minimax",
            "minimax-cn",
            id,
            UpdatePoolKey {
                label: None,
                secret: Some("sk-new-secret"),
                weight: Some(4),
                priority: None,
            },
        )
        .expect("secret rotate");
    assert_eq!(rotated, Some(true));
    cfg.save(&path).expect("save");
    let raw = std::fs::read_to_string(&path).expect("read");
    assert!(!raw.contains("sk-old-secret") && !raw.contains("sk-new-secret"));
    let loaded = GatewayConfig::load(&path, &key).expect("load");
    let keys = loaded
        .pool_keys(&key, "provider-minimax", "minimax-cn")
        .expect("keys");
    assert_eq!(keys[0].id, id);
    assert_eq!(keys[0].label, "cn-renamed");
    assert_eq!(keys[0].secret, "sk-new-secret");
    assert_eq!(keys[0].weight, 4);
    assert_eq!(keys[0].priority, 3);

    // Missing pool / key returns Ok(None).
    assert_eq!(
        cfg.update_pool_key(
            &key,
            "provider-minimax",
            "minimax-cn",
            999,
            UpdatePoolKey::default()
        )
        .expect("missing key"),
        None
    );

    // Removing the last pool cleans up the empty plugin entry too.
    assert!(cfg.remove_pool("provider-minimax", "minimax-cn"));
    assert!(!cfg.remove_pool("provider-minimax", "minimax-cn"));
    assert!(!cfg.has_pool_keys("provider-minimax", "minimax-cn"));
    assert!(!cfg.keypools.contains_key("provider-minimax"));
}

#[test]
fn peer_api_key_is_encrypted_and_url_policy_enforced() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("gateway.json");
    let key = MasterKey::generate().expect("key");
    let sealed =
        GatewayConfig::seal_peer_api_key(&key, "cloud-hk", "zpk_live_peer_secret").expect("seal");
    assert!(sealed.starts_with("enc:v1:"));
    let mut cfg = GatewayConfig {
        instance_id: "inst_test1".into(),
        ..GatewayConfig::default()
    };
    cfg.peers.push(PeerRecord {
        id: "cloud-hk".into(),
        name: "香港云".into(),
        zone: "external".into(),
        env: Some("远端云".into()),
        inference_url: "https://zp.example.com".into(),
        admin_url: Some("https://admin.zp.example.com".into()),
        api_key: sealed,
        proxy: Some("direct".into()),
        extra_roots: Vec::new(),
        allow_insecure_http: false,
        enabled: true,
    });
    cfg.save(&path).expect("save");
    let raw = std::fs::read_to_string(&path).expect("read");
    assert!(!raw.contains("zpk_live_peer_secret"));

    let loaded = GatewayConfig::load(&path, &key).expect("load");
    assert_eq!(
        loaded.peer_api_key(&key, "cloud-hk").expect("decrypt"),
        "zpk_live_peer_secret"
    );

    let wrong = MasterKey::generate().expect("wrong");
    assert!(matches!(
        GatewayConfig::load(&path, &wrong),
        Err(ConfigError::Crypto { .. })
    ));

    assert!(validate_peer_url("https://zp.example.com", "external", false).is_ok());
    assert!(validate_peer_url("http://zp.example.com", "external", false).is_ok());
    assert!(validate_peer_url("http://10.0.0.5:3625", "intranet", false).is_ok());
    assert!(validate_peer_url("http://100.64.0.5:3625", "intranet", false).is_ok());
    assert!(validate_peer_url("http://localhost:3625", "local", false).is_ok());
    assert!(validate_peer_url("http://127.0.0.1:3625", "local", false).is_ok());
    assert!(validate_peer_url("http://169.254.169.254/latest", "intranet", true).is_err());
    assert!(validate_peer_url("http://0.0.0.0:3625", "local", true).is_err());
    assert!(validate_peer_url("http://user:pass@10.0.0.5:3625", "intranet", true).is_err());
    assert!(validate_peer_url("ftp://10.0.0.5:3625", "intranet", true).is_err());
}

#[test]
fn pipeline_config_defaults_and_validation() {
    let mut p = PipelineConfigRecord::default();
    assert!(p.is_empty());
    assert!(p.ensure_middleware("mw-a"));
    assert!(!p.ensure_middleware("mw-a"));
    assert!(p.ensure_observer("obs-a"));
    assert!(!p.ensure_observer("obs-a"));
    assert!(p.validate().is_ok());

    p.middlewares
        .push(MiddlewareConfigRecord::with_defaults("mw-a"));
    assert!(p.validate().is_err(), "重复中间件应被拒绝");
    p.middlewares.pop();

    p.observers[0].queue_capacity = MAX_OBSERVER_QUEUE_CAPACITY + 1;
    assert!(p.validate().is_err(), "超出队列硬上限应被拒绝");
    p.observers[0].queue_capacity = 128;
    assert!(p.validate().is_ok());
}

#[test]
fn router_config_preserves_decision_and_candidate_metadata_without_legacy_mirror() {
    let decision_cfg = serde_json::json!({
        "enabled": true,
        "kind": "openai_chat",
        "base_url": "https://decision.example.com/v1",
        "model": "router-judge",
        "pool": "judge-pool",
        "min_confidence": 0.72
    });
    let router_val = serde_json::json!({
        "routes": [
            {
                "name": "smart-coding",
                "strategy": "failover",
                "decision": decision_cfg,
                "candidates": [
                    {
                        "id": "fast-tier",
                        "description": "Simple lookups",
                        "supports_images": false,
                        "plugin": "provider-std",
                        "provider": "openai",
                        "model": "gpt-4o-mini",
                        "protocol": "openai"
                    }
                ]
            },
            {
                "name": "plain-model",
                "strategy": "failover",
                "auto_discovered": true,
                "candidates": [
                    {
                        "plugin": "provider-std",
                        "provider": "openai",
                        "model": "gpt-4o",
                        "protocol": "openai"
                    }
                ]
            }
        ]
    });

    let cfg = GatewayConfig {
        router: RouterConfig::from_legacy_value(&router_val),
        ..GatewayConfig::default()
    };

    assert!(!cfg.plugin_settings.contains_key("router-core"));
    let roundtripped = cfg.router.to_legacy_value();
    assert_eq!(roundtripped["routes"][0]["decision"], decision_cfg);
    assert_eq!(
        roundtripped["routes"][0]["candidates"][0]["id"],
        "fast-tier"
    );
    assert_eq!(
        roundtripped["routes"][0]["candidates"][0]["description"],
        "Simple lookups"
    );
    assert_eq!(
        roundtripped["routes"][0]["candidates"][0]["supports_images"],
        false
    );
    assert!(roundtripped["routes"][1].get("decision").is_none());
    assert!(
        roundtripped["routes"][1]["candidates"][0]
            .get("id")
            .is_none()
    );
    assert!(
        roundtripped["routes"][1]["candidates"][0]
            .get("description")
            .is_none()
    );
}

#[test]
fn web_search_mode_global_and_per_provider_roundtrip() {
    let mut cfg = GatewayConfig::default();
    assert_eq!(cfg.web_search_mode, WebSearchMode::Auto);
    assert_eq!(
        cfg.effective_web_search_mode("provider-std", "openai"),
        WebSearchMode::Auto
    );

    cfg.web_search_mode = WebSearchMode::Emulate;
    cfg.set_provider_web_search_mode("provider-std", "openai", Some(WebSearchMode::NativeOnly));
    cfg.provider_web_search_modes
        .insert("minimax".into(), WebSearchMode::Off);

    assert_eq!(
        cfg.effective_web_search_mode("provider-std", "openai"),
        WebSearchMode::NativeOnly
    );
    assert_eq!(
        cfg.effective_web_search_mode("provider-minimax", "minimax"),
        WebSearchMode::Off
    );
    assert_eq!(
        cfg.effective_web_search_mode("provider-zenmux", "zenmux"),
        WebSearchMode::Emulate
    );

    let wire = serde_json::to_string(&cfg).expect("ser");
    let back: GatewayConfig = serde_json::from_str(&wire).expect("de");
    assert_eq!(back.web_search_mode, WebSearchMode::Emulate);
    assert_eq!(
        back.effective_web_search_mode("provider-std", "openai"),
        WebSearchMode::NativeOnly
    );

    cfg.set_provider_web_search_mode("provider-std", "openai", None);
    assert_eq!(
        cfg.effective_web_search_mode("provider-std", "openai"),
        WebSearchMode::Emulate
    );
}

#[test]
fn model_visibility_all_and_allowlist_modes_roundtrip() {
    let mut cfg = GatewayConfig::default();
    assert!(cfg.is_model_enabled("provider-zenmux", "zenmux-builder", "anthropic/claude-4"));
    assert!(!cfg.is_model_enabled("provider-zenmux", "zenmux-builder", "  "));

    // All mode: everything enabled except disabled list.
    cfg.set_model_selection(
        "provider-std",
        "openai",
        ProviderModelSelection {
            mode: ModelSelectionMode::All,
            enabled: vec![],
            disabled: vec!["gpt-4o-mini".into(), " gpt-4o-mini ".into()],
        },
    );
    assert!(cfg.is_model_enabled("provider-std", "openai", "gpt-5"));
    assert!(!cfg.is_model_enabled("provider-std", "openai", "gpt-4o-mini"));

    // Allowlist mode: only explicitly enabled models are active.
    cfg.set_model_selection(
        "provider-zenmux",
        "zenmux-builder",
        ProviderModelSelection {
            mode: ModelSelectionMode::Allowlist,
            enabled: vec!["anthropic/claude-sonnet-4-6".into()],
            disabled: vec![],
        },
    );
    assert!(cfg.is_model_enabled(
        "provider-zenmux",
        "zenmux-builder",
        "anthropic/claude-sonnet-4-6"
    ));
    assert!(!cfg.is_model_enabled("provider-zenmux", "zenmux-builder", "openai/gpt-5"));

    // Resetting back to default removes map key.
    cfg.set_model_selection("provider-std", "openai", ProviderModelSelection::default());
    assert!(!cfg.model_visibility.contains_key("provider-std/openai"));

    // JSON roundtrip preserves visibility.
    let wire = serde_json::to_string(&cfg).expect("ser");
    let back: GatewayConfig = serde_json::from_str(&wire).expect("de");
    assert_eq!(back.model_visibility, cfg.model_visibility);
}

#[test]
fn model_policy_caps_context_without_inflating_and_resolves_per_agent_overrides() {
    let policy = ModelPolicyConfig {
        global_max_context_tokens: Some(524_288),
        per_agent_max_context_tokens: BTreeMap::from([
            ("claude".into(), 200_000),
            ("codex".into(), 1_000_000),
        ]),
        per_agent_reasoning_effort: BTreeMap::from([
            ("claude".into(), "high".into()),
            ("zed".into(), "medium".into()),
        ]),
    }
    .normalized();

    assert_eq!(policy.effective_context_cap(None), Some(524_288));
    assert_eq!(
        policy.effective_context_cap(Some("opencode")),
        Some(524_288)
    );
    assert_eq!(policy.effective_context_cap(Some("claude")), Some(200_000));
    assert_eq!(policy.effective_context_cap(Some("codex")), Some(1_000_000));

    // Capping 1M model to 512k globally and 200k for claude.
    assert_eq!(policy.cap_context(None, Some(1_048_576)), Some(524_288));
    assert_eq!(
        policy.cap_context(Some("claude"), Some(1_048_576)),
        Some(200_000)
    );
    // Never inflates smaller models!
    assert_eq!(policy.cap_context(None, Some(128_000)), Some(128_000));
    assert_eq!(
        policy.cap_context(Some("codex"), Some(128_000)),
        Some(128_000)
    );
    // Never fabricates a limit for unknown native context.
    assert_eq!(policy.cap_context(None, None), None);
    assert_eq!(policy.cap_context(Some("claude"), None), None);

    assert_eq!(
        policy.reasoning_effort_for_agent(Some("claude")),
        Some("high")
    );
    assert_eq!(
        policy.reasoning_effort_for_agent(Some("zed")),
        Some("medium")
    );
    assert_eq!(policy.reasoning_effort_for_agent(Some("pi")), None);
    assert_eq!(policy.reasoning_effort_for_agent(None), None);
}

#[test]
fn provider_preferred_protocol_precedence_and_auto_clear_roundtrip() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("gateway.json");
    let key = MasterKey::generate().expect("key");
    let mut cfg = GatewayConfig::default();

    assert_eq!(
        cfg.provider_preferred_protocol("provider-std", "openai"),
        None
    );

    // Plugin-level fallback applies to providers under that plugin.
    cfg.set_provider_preferred_protocol("provider-std", "", Some("anthropic"));
    assert_eq!(
        cfg.provider_preferred_protocol("provider-std", "openai")
            .as_deref(),
        Some("anthropic")
    );

    // Composite `plugin/provider` takes precedence over plugin-level override.
    cfg.set_provider_preferred_protocol("provider-std", "openai", Some("  OpenAI_Responses  "));
    assert_eq!(
        cfg.provider_preferred_protocol("provider-std", "openai")
            .as_deref(),
        Some("openai_responses")
    );
    assert_eq!(
        cfg.provider_preferred_protocol("provider-std", "anthropic")
            .as_deref(),
        Some("anthropic")
    );

    cfg.save(&path).expect("save");
    let mut loaded = GatewayConfig::load(&path, &key).expect("load");
    assert_eq!(
        loaded
            .provider_preferred_protocol("provider-std", "openai")
            .as_deref(),
        Some("openai_responses")
    );

    // `"auto"` clears the composite override cleanly.
    loaded.set_provider_preferred_protocol("provider-std", "openai", Some("auto"));
    assert!(
        !loaded
            .provider_protocols
            .contains_key("provider-std/openai")
    );
    assert_eq!(
        loaded
            .provider_preferred_protocol("provider-std", "openai")
            .as_deref(),
        Some("anthropic")
    );
    loaded.set_provider_preferred_protocol("provider-std", "", None);
    assert!(loaded.provider_protocols.is_empty());
}
