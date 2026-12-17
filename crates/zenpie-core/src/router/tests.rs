use serde_json::json;

use super::*;

#[test]
fn resolve_route_exact_handles_provider_qualified_and_aliases() {
    let cfg = RouterConfig::from_legacy_value(&json!({
        "routes": [
            {
                "name": "claude-sonnet-4",
                "strategy": "failover",
                "auto_discovered": true,
                "candidates": [
                    {"plugin": "provider-std", "provider": "anthropic", "model": "claude-sonnet-4", "protocol": "anthropic"},
                    {"plugin": "provider-copilot", "provider": "copilot", "model": "claude-sonnet-4", "protocol": "openai"}
                ]
            },
            {
                "name": "anthropic/claude-sonnet-4",
                "strategy": "failover",
                "auto_discovered": true,
                "candidates": [
                    {"plugin": "provider-zenmux", "provider": "zenmux-builder", "model": "anthropic/claude-sonnet-4", "protocol": "anthropic"}
                ]
            }
        ],
        "aliases": {
            "smart": "claude-sonnet-4",
            "remote-code": "corp-gpu/deepseek-r1"
        },
        "default_route": "claude-sonnet-4"
    }));
    assert!(cfg.routes[0].auto_discovered);
    let legacy = cfg.to_legacy_value();
    assert_eq!(legacy["routes"][0]["auto_discovered"], true);

    let copilot = cfg
        .resolve_route_exact("copilot/claude-sonnet-4")
        .expect("provider-qualified");
    assert_eq!(copilot.candidates.len(), 1);
    assert_eq!(copilot.candidates[0].provider.as_deref(), Some("copilot"));
    assert_eq!(copilot.candidates[0].model, "claude-sonnet-4");

    let zenmux = cfg
        .resolve_route_exact("zenmux-builder/anthropic/claude-sonnet-4")
        .expect("slashed upstream model");
    assert_eq!(zenmux.candidates.len(), 1);
    assert_eq!(
        zenmux.candidates[0].provider.as_deref(),
        Some("zenmux-builder")
    );
    assert_eq!(zenmux.candidates[0].model, "anthropic/claude-sonnet-4");

    let peer_alias = cfg.resolve_route_exact("remote-code").expect("peer alias");
    assert_eq!(
        peer_alias.candidates[0].peer_id.as_deref(),
        Some("corp-gpu")
    );
    assert_eq!(peer_alias.candidates[0].model, "deepseek-r1");

    assert!(cfg.resolve_route_exact("nonexistent").is_none());
    assert!(cfg.resolve_route("nonexistent").is_some());
}

#[test]
fn legacy_roundtrip_preserves_decision_and_candidate_id_description() {
    let decision_cfg = json!({
        "enabled": true,
        "kind": "systemone",
        "base_url": "https://decision.example.com/v1",
        "model": "jev-latest",
        "pool": "jev-main",
        "timeout_ms": 800,
        "min_confidence": 0.6,
        "affinity_ttl_secs": 3600,
        "instructions": "pick carefully",
        "nested": { "weights": [1, 2, 3] }
    });
    let raw = json!({
        "routes": [
            {
                "name": "smart-coding",
                "strategy": "failover",
                "decision": decision_cfg,
                "candidates": [
                    {
                        "id": "sonnet-default",
                        "description": "Routine coding tasks",
                        "supports_images": false,
                        "plugin": "provider-std",
                        "provider": "anthropic",
                        "model": "claude-sonnet-4-5",
                        "protocol": "anthropic"
                    },
                    {
                        "plugin": "provider-std",
                        "provider": "openai",
                        "model": "gpt-4o",
                        "protocol": "openai"
                    }
                ]
            },
            {
                "name": "plain-route",
                "strategy": "failover",
                "candidates": [
                    {
                        "plugin": "provider-std",
                        "provider": "openai",
                        "model": "gpt-4o-mini",
                        "protocol": "openai"
                    }
                ]
            }
        ],
        "aliases": { "smart": "smart-coding" },
        "default_route": "smart-coding"
    });

    let parsed = RouterConfig::from_legacy_value(&raw);
    assert_eq!(parsed.routes.len(), 2);
    assert_eq!(parsed.routes[0].decision.as_ref(), Some(&decision_cfg));
    assert_eq!(
        parsed.routes[0].candidates[0].id.as_deref(),
        Some("sonnet-default")
    );
    assert_eq!(
        parsed.routes[0].candidates[0].description.as_deref(),
        Some("Routine coding tasks")
    );
    assert_eq!(parsed.routes[0].candidates[0].supports_images, Some(false));
    assert_eq!(parsed.routes[0].candidates[1].id, None);
    assert_eq!(parsed.routes[0].candidates[1].description, None);
    assert_eq!(parsed.routes[0].candidates[1].supports_images, None);
    assert_eq!(parsed.routes[1].decision, None);

    let serialized = parsed.to_legacy_value();
    assert_eq!(serialized["routes"][0]["decision"], decision_cfg);
    assert_eq!(
        serialized["routes"][0]["candidates"][0]["id"],
        "sonnet-default"
    );
    assert_eq!(
        serialized["routes"][0]["candidates"][0]["description"],
        "Routine coding tasks"
    );
    assert_eq!(
        serialized["routes"][0]["candidates"][0]["supports_images"],
        false
    );
    assert!(serialized["routes"][0]["candidates"][1].get("id").is_none());
    assert!(
        serialized["routes"][0]["candidates"][1]
            .get("supports_images")
            .is_none()
    );
    assert!(
        serialized["routes"][0]["candidates"][1]
            .get("description")
            .is_none()
    );
    assert!(serialized["routes"][1].get("decision").is_none());

    let reparsed = RouterConfig::from_legacy_value(&serialized);
    assert_eq!(reparsed, parsed);
}

#[test]
fn protocol_constants_and_normalization_aliases() {
    assert_eq!(
        CHAT_PROTOCOLS,
        &["openai_chat", "openai_responses", "anthropic", "gemini"]
    );
    assert_eq!(
        PASSTHROUGH_PROTOCOLS,
        &["embeddings", "rerank", "images", "videos"]
    );
    assert_eq!(
        STANDARD_PROTOCOLS,
        &[
            "openai_chat",
            "openai_responses",
            "anthropic",
            "gemini",
            "embeddings",
            "rerank",
            "images",
            "videos",
        ]
    );

    for alias in [
        "openai",
        "openai_chat",
        "openai-chat",
        "chat",
        "  OpenAI-Chat ",
    ] {
        assert_eq!(normalize_protocol(alias), "openai_chat");
        assert!(is_chat_protocol(alias));
        assert!(!is_passthrough_only_protocol(alias));
    }
    for alias in [
        "responses",
        "openai_responses",
        "openai-responses",
        " RESPONSES ",
    ] {
        assert_eq!(normalize_protocol(alias), "openai_responses");
        assert!(is_chat_protocol(alias));
        assert!(!is_passthrough_only_protocol(alias));
    }
    for alias in ["anthropic", "messages", " Messages "] {
        assert_eq!(normalize_protocol(alias), "anthropic");
        assert!(is_chat_protocol(alias));
        assert!(!is_passthrough_only_protocol(alias));
    }
    for alias in ["gemini", " GEMINI "] {
        assert_eq!(normalize_protocol(alias), "gemini");
        assert!(is_chat_protocol(alias));
        assert!(!is_passthrough_only_protocol(alias));
    }
    for alias in [
        "embeddings",
        "embedding",
        "openai_embeddings",
        "openai-embeddings",
        " OpenAI-Embeddings ",
    ] {
        assert_eq!(normalize_protocol(alias), "embeddings");
        assert!(is_passthrough_only_protocol(alias));
        assert!(!is_chat_protocol(alias));
    }
    for alias in ["rerank", "reranking", "openai_rerank", " OpenAI_Rerank "] {
        assert_eq!(normalize_protocol(alias), "rerank");
        assert!(is_passthrough_only_protocol(alias));
        assert!(!is_chat_protocol(alias));
    }
    for alias in ["images", "image", "images/generations", "images/edits"] {
        assert_eq!(normalize_protocol(alias), "images");
        assert!(is_passthrough_only_protocol(alias));
        assert!(!is_chat_protocol(alias));
    }
    for alias in ["videos", "video", "videos/generations"] {
        assert_eq!(normalize_protocol(alias), "videos");
        assert!(is_passthrough_only_protocol(alias));
        assert!(!is_chat_protocol(alias));
    }

    assert_eq!(normalize_protocol("  Custom_Proto  "), "custom_proto");
    assert!(!is_chat_protocol("Custom_Proto"));
    assert!(!is_passthrough_only_protocol("Custom_Proto"));
    assert_eq!(normalize_protocol("   "), "");
    assert!(!is_chat_protocol("   "));
    assert!(!is_passthrough_only_protocol("   "));
}

#[test]
fn effective_protocols_provider_vs_peer_defaults() {
    let untagged_provider = RouteCandidateConfig {
        plugin: Some("provider-std".into()),
        provider: Some("openai".into()),
        model: "gpt-4o".into(),
        ..Default::default()
    };
    assert_eq!(
        untagged_provider.effective_protocols(),
        vec!["openai_chat".to_string()]
    );

    let tagged_provider = RouteCandidateConfig {
        plugin: Some("provider-std".into()),
        provider: Some("jina".into()),
        model: "jina-embeddings-v3".into(),
        protocols: vec!["openai-embeddings".into(), "embedding".into()],
        ..Default::default()
    };
    assert_eq!(
        tagged_provider.effective_protocols(),
        vec!["embeddings".to_string()]
    );

    let untagged_peer = RouteCandidateConfig {
        target: Some("peer".into()),
        peer_id: Some("corp-gpu".into()),
        model: "bge-m3".into(),
        ..Default::default()
    };
    let expected_standard: Vec<String> = STANDARD_PROTOCOLS
        .iter()
        .map(|s| (*s).to_string())
        .collect();
    assert_eq!(untagged_peer.effective_protocols(), expected_standard);
    assert_eq!(untagged_peer.effective_protocols().len(), 8);

    let explicit_peer = RouteCandidateConfig {
        target: Some("peer".into()),
        peer_id: Some("corp-gpu".into()),
        model: "bge-m3".into(),
        protocols: vec!["embeddings".into()],
        ..Default::default()
    };
    assert_eq!(explicit_peer.effective_protocols(), expected_emb());
}

fn expected_emb() -> Vec<String> {
    vec!["embeddings".to_string()]
}

#[test]
fn route_group_native_protocols_aggregates_standard_order() {
    let group = RouteGroupConfig {
        name: "mixed-hub".into(),
        candidates: vec![
            RouteCandidateConfig {
                protocol: Some("anthropic".into()),
                ..Default::default()
            },
            RouteCandidateConfig {
                protocol: Some("openai".into()),
                ..Default::default()
            },
            RouteCandidateConfig {
                protocols: vec!["openai-embeddings".into(), "reranking".into()],
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    assert_eq!(
        group.native_protocols(),
        vec!["openai_chat", "anthropic", "embeddings", "rerank"]
    );
}

#[test]
fn route_group_reasoning_efforts_roundtrip_and_alias_inheritance() {
    let legacy = json!({
        "routes": [
            {
                "name": "legacy-no-efforts",
                "candidates": [{"provider": "openai", "model": "gpt-5"}]
            },
            {
                "name": "bounded-reasoning",
                "reasoning_efforts": ["low", "medium"],
                "candidates": [{"provider": "openai", "model": "o3-mini"}]
            }
        ],
        "aliases": {
            "fast-think": "bounded-reasoning"
        }
    });
    let cfg = RouterConfig::from_legacy_value(&legacy);
    assert!(cfg.routes[0].reasoning_efforts.is_empty());
    assert_eq!(cfg.routes[1].reasoning_efforts, vec!["low", "medium"]);

    let back = cfg.to_legacy_value();
    assert!(back["routes"][0].get("reasoning_efforts").is_none());
    assert_eq!(
        back["routes"][1]["reasoning_efforts"],
        json!(["low", "medium"])
    );

    let via_alias = cfg
        .resolve_route_exact("fast-think")
        .expect("alias resolves");
    assert_eq!(via_alias.name, "fast-think");
    assert_eq!(via_alias.reasoning_efforts, vec!["low", "medium"]);
}

#[test]
fn route_group_display_name_and_max_context_roundtrip_and_alias_inheritance() {
    let legacy = json!({
        "routes": [
            {
                "name": "coding",
                "display_name": "主力编程路线",
                "max_context_tokens": 1000000,
                "candidates": [{"provider": "openai", "model": "gpt-5"}]
            }
        ],
        "aliases": {
            "code": "coding"
        }
    });
    let cfg = RouterConfig::from_legacy_value(&legacy);
    assert_eq!(cfg.routes[0].display_name.as_deref(), Some("主力编程路线"));
    assert_eq!(cfg.routes[0].max_context_tokens, Some(1_000_000));

    let back = cfg.to_legacy_value();
    assert_eq!(back["routes"][0]["display_name"], json!("主力编程路线"));
    assert_eq!(back["routes"][0]["max_context_tokens"], json!(1_000_000));

    let via_alias = cfg.resolve_route_exact("code").expect("alias resolves");
    assert_eq!(via_alias.display_name.as_deref(), Some("主力编程路线"));
    assert_eq!(via_alias.max_context_tokens, Some(1_000_000));
}

#[test]
fn route_candidate_enabled_defaults_true_and_persists_false() {
    let legacy = json!({
        "routes": [{
            "name": "coding",
            "candidates": [
                {"provider": "anthropic", "model": "claude-sonnet-4"},
                {"provider": "openai", "model": "gpt-5", "enabled": false}
            ]
        }]
    });
    let cfg = RouterConfig::from_legacy_value(&legacy);
    assert!(cfg.routes[0].candidates[0].enabled);
    assert!(!cfg.routes[0].candidates[1].enabled);

    let back = cfg.to_legacy_value();
    assert!(back["routes"][0]["candidates"][0].get("enabled").is_none());
    assert_eq!(back["routes"][0]["candidates"][1]["enabled"], json!(false));
}

#[test]
fn route_enabled_and_disabled_direct_models_roundtrip_and_block_resolution() {
    let legacy = json!({
        "default_route": "paused-route",
        "disabled_direct_models": ["openai/gpt-5", "cloud-hk/o3-remote"],
        "routes": [
            {
                "name": "active-route",
                "candidates": [{"provider": "anthropic", "model": "claude-sonnet-4"}]
            },
            {
                "name": "paused-route",
                "enabled": false,
                "candidates": [{"provider": "openai", "model": "gpt-5"}]
            }
        ],
        "aliases": {
            "paused-alias": "paused-route",
            "disabled-peer": "cloud-hk/o3-remote"
        }
    });
    let cfg = RouterConfig::from_legacy_value(&legacy);
    assert!(cfg.routes[0].enabled);
    assert!(!cfg.routes[1].enabled);
    assert!(cfg.has_route("paused-route"));
    assert!(cfg.resolve_route_exact("active-route").is_some());
    assert!(cfg.resolve_route_exact("paused-route").is_none());
    assert!(cfg.resolve_route_exact("paused-alias").is_none());
    assert!(cfg.resolve_route_exact("disabled-peer").is_none());
    assert!(cfg.resolve_route("unknown-model").is_none());
    assert!(cfg.is_direct_model_disabled("openai/gpt-5"));
    assert!(cfg.is_direct_model_disabled("cloud-hk/o3-remote"));
    assert!(!cfg.is_direct_model_disabled("anthropic/claude-sonnet-4"));

    let back = cfg.to_legacy_value();
    assert!(back["routes"][0].get("enabled").is_none());
    assert_eq!(back["routes"][1]["enabled"], json!(false));
    assert_eq!(
        back["disabled_direct_models"],
        json!(["cloud-hk/o3-remote", "openai/gpt-5"])
    );
}
