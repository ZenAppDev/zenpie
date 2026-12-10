use serde_json::json;

use super::*;

fn sample_config() -> RouterConfig {
    RouterConfig::from_legacy_value(&json!({
        "routes": [
            {
                "name": "gpt-4o",
                "strategy": "round_robin",
                "candidates": [
                    {"plugin": "provider-std", "provider": "openai", "model": "gpt-4o", "protocol": "openai"},
                    {"plugin": "provider-std", "provider": "deepseek", "model": "deepseek-chat", "protocol": "openai"},
                    {"plugin": "provider-std", "provider": "anthropic", "model": "claude-sonnet-4", "protocol": "anthropic"}
                ]
            },
            {
                "name": "strict-anthropic",
                "strategy": "failover",
                "allow_protocol_translation": false,
                "candidates": [
                    {"plugin": "provider-std", "provider": "anthropic", "model": "claude-sonnet-4", "protocol": "anthropic"}
                ]
            }
        ],
        "aliases": {
            "smart": "gpt-4o",
            "remote-code": "corp-gpu/deepseek-r1"
        },
        "default_route": "gpt-4o"
    }))
}

#[test]
fn resolves_routes_aliases_default_and_two_tier_translation() {
    let cfg = sample_config();
    let mut engine = RouterEngine::new();
    let trans = vec![
        "anthropic".into(),
        "gemini".into(),
        "openai_responses".into(),
    ];

    // Round-robin rotates Tier 1 same-protocol candidates while keeping Tier 2 translated candidate last.
    let r1 = engine.select_candidates(&cfg, "gpt-4o", "openai", &trans);
    assert_eq!(r1.len(), 3);
    assert_eq!(r1[0].provider.as_deref(), Some("openai"));
    assert!(!r1[0].translated);
    assert_eq!(r1[1].provider.as_deref(), Some("deepseek"));
    assert!(!r1[1].translated);
    assert_eq!(r1[2].provider.as_deref(), Some("anthropic"));
    assert!(r1[2].translated);
    assert_eq!(r1[2].protocol.as_deref(), Some("anthropic"));

    let r2 = engine.select_candidates(&cfg, "gpt-4o", "openai_chat", &trans);
    assert_eq!(r2[0].provider.as_deref(), Some("deepseek"));
    assert_eq!(r2[1].provider.as_deref(), Some("openai"));
    assert_eq!(r2[2].provider.as_deref(), Some("anthropic"));

    // Alias to peer synthesizes a peer candidate.
    let peer = engine.select_candidates(&cfg, "remote-code", "anthropic", &[]);
    assert_eq!(peer.len(), 1);
    assert_eq!(peer[0].target, "peer");
    assert_eq!(peer[0].peer_id.as_deref(), Some("corp-gpu"));
    assert_eq!(peer[0].model, "deepseek-r1");

    // Route with allow_protocol_translation = false refuses cross-protocol fallback.
    let strict = engine.select_candidates(&cfg, "strict-anthropic", "openai_chat", &trans);
    assert!(strict.is_empty());

    // Unknown model falls back to default_route.
    let fallback = engine.select_candidates(&cfg, "nonexistent", "openai", &[]);
    assert_eq!(fallback.len(), 2);
}

#[test]
fn circuit_breaker_demotes_after_three_failures_and_recovers_on_success() {
    let cfg = RouterConfig::from_legacy_value(&json!({
        "routes": [{
            "name": "m",
            "strategy": "failover",
            "candidates": [
                {"plugin": "p", "provider": "a", "model": "m1", "protocol": "openai"},
                {"plugin": "p", "provider": "b", "model": "m2", "protocol": "openai"}
            ]
        }]
    }));
    let mut engine = RouterEngine::new();
    let fail_a = RouteOutcome {
        target: "provider".into(),
        plugin: Some("p".into()),
        provider: Some("a".into()),
        peer_id: None,
        model: "m1".into(),
        ok: false,
    };
    engine.record_outcome(&fail_a);
    engine.record_outcome(&fail_a);
    assert_eq!(
        engine.select_candidates(&cfg, "m", "openai", &[])[0]
            .provider
            .as_deref(),
        Some("a")
    );

    engine.record_outcome(&fail_a);
    let after_trip = engine.select_candidates(&cfg, "m", "openai", &[]);
    assert_eq!(after_trip[0].provider.as_deref(), Some("b"));
    assert_eq!(after_trip[1].provider.as_deref(), Some("a"));

    engine.record_outcome(&RouteOutcome { ok: true, ..fail_a });
    let recovered = engine.select_candidates(&cfg, "m", "openai", &[]);
    assert_eq!(recovered[0].provider.as_deref(), Some("a"));
}

#[test]
fn random_strategy_is_deterministic_and_list_models_aggregates_protocols() {
    let cfg = RouterConfig::from_legacy_value(&json!({
        "routes": [{
            "name": "rand-m",
            "strategy": "random",
            "candidates": [
                {"plugin": "p", "provider": "a", "model": "m1", "protocols": ["openai", "openai_responses"]},
                {"plugin": "p", "provider": "b", "model": "m2", "protocol": "gemini"}
            ]
        }],
        "aliases": {"r": "rand-m"}
    }));
    let models = RouterEngine::list_models(&cfg);
    assert_eq!(models.len(), 2);
    assert_eq!(
        models[0].protocols,
        vec!["openai_chat", "openai_responses", "gemini"]
    );
    assert_eq!(models[1].id, "r");

    let mut engine = RouterEngine::new();
    let got = engine.select_candidates(&cfg, "rand-m", "openai_chat", &["gemini".to_string()]);
    assert_eq!(got.len(), 2);
    assert_eq!(got[0].provider.as_deref(), Some("a"));
    assert_eq!(got[1].provider.as_deref(), Some("b"));
    assert!(got[1].translated);
}

#[test]
fn provider_qualified_model_resolution_targets_specific_provider_and_preserves_auto_discovered() {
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
        "default_route": "claude-sonnet-4"
    }));
    assert!(cfg.routes[0].auto_discovered);
    let legacy = cfg.to_legacy_value();
    assert_eq!(legacy["routes"][0]["auto_discovered"], true);

    let models = RouterEngine::list_models(&cfg);
    assert_eq!(models[0].origins.len(), 2);
    assert_eq!(models[0].origins[0].provider, "anthropic");
    assert_eq!(models[0].origins[1].provider, "copilot");

    let mut engine = RouterEngine::new();
    // Explicitly target copilot even though anthropic is first on bare claude-sonnet-4.
    let copilot = engine.select_candidates_exact(&cfg, "copilot/claude-sonnet-4", "openai", &[]);
    assert_eq!(copilot.len(), 1);
    assert_eq!(copilot[0].provider.as_deref(), Some("copilot"));
    assert_eq!(copilot[0].model, "claude-sonnet-4");

    // Explicitly target zenmux-builder whose upstream model ID itself contains '/'.
    let zenmux = engine.select_candidates_exact(
        &cfg,
        "zenmux-builder/anthropic/claude-sonnet-4",
        "anthropic",
        &[],
    );
    assert_eq!(zenmux.len(), 1);
    assert_eq!(zenmux[0].provider.as_deref(), Some("zenmux-builder"));
    assert_eq!(zenmux[0].model, "anthropic/claude-sonnet-4");

    // Unknown model returns empty for exact lookup, while default lookup still works.
    assert!(
        engine
            .select_candidates_exact(&cfg, "nonexistent", "anthropic", &[])
            .is_empty()
    );
    assert_eq!(
        engine
            .select_default_candidates(&cfg, "anthropic", &[])
            .len(),
        1
    );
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
        &["embeddings", "rerank", "systemone"]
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
            "systemone",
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
    for alias in ["anthropic", "claude", " Claude "] {
        assert_eq!(normalize_protocol(alias), "anthropic");
        assert!(is_chat_protocol(alias));
        assert!(!is_passthrough_only_protocol(alias));
    }
    for alias in ["gemini", "google", " GOOGLE "] {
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
    for alias in [
        "rerank",
        "reranking",
        "openai_rerank",
        "cohere_rerank",
        " Cohere_Rerank ",
    ] {
        assert_eq!(normalize_protocol(alias), "rerank");
        assert!(is_passthrough_only_protocol(alias));
        assert!(!is_chat_protocol(alias));
    }
    for alias in [
        "systemone",
        "system_one",
        "system-one",
        "decisions",
        "decision",
        "jev",
        " JEV ",
    ] {
        assert_eq!(normalize_protocol(alias), "systemone");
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
    assert_eq!(untagged_peer.effective_protocols().len(), 7);

    let explicit_peer = RouteCandidateConfig {
        target: Some("peer".into()),
        peer_id: Some("corp-gpu".into()),
        model: "bge-m3".into(),
        protocols: vec!["embeddings".into()],
        ..Default::default()
    };
    assert_eq!(
        explicit_peer.effective_protocols(),
        vec!["embeddings".to_string()]
    );
}

#[test]
fn passthrough_tier1_only_and_tier2_isolation() {
    let cfg = RouterConfig::from_legacy_value(&json!({
        "routes": [
            {
                "name": "mixed-hub",
                "strategy": "failover",
                "allow_protocol_translation": true,
                "candidates": [
                    {
                        "plugin": "provider-std",
                        "provider": "openai",
                        "model": "gpt-4o",
                        "protocol": "openai",
                        "allow_protocol_translation": true
                    },
                    {
                        "plugin": "provider-std",
                        "provider": "anthropic",
                        "model": "claude-sonnet-4",
                        "protocol": "anthropic",
                        "allow_protocol_translation": true
                    },
                    {
                        "plugin": "provider-std",
                        "provider": "openai-embed",
                        "model": "text-embedding-3-small",
                        "protocol": "openai-embeddings",
                        "allow_protocol_translation": true
                    },
                    {
                        "plugin": "provider-std",
                        "provider": "cohere",
                        "model": "rerank-v3.5",
                        "protocol": "cohere_rerank",
                        "allow_protocol_translation": true
                    },
                    {
                        "plugin": "provider-std",
                        "provider": "typesafe",
                        "model": "jev-latest",
                        "protocol": "jev",
                        "allow_protocol_translation": true
                    },
                    {
                        "plugin": "provider-zenmux",
                        "provider": "zenmux",
                        "model": "multi-cap",
                        "protocols": ["anthropic", "embeddings"],
                        "allow_protocol_translation": true
                    }
                ]
            },
            {
                "name": "pure-embed",
                "strategy": "failover",
                "allow_protocol_translation": true,
                "candidates": [
                    {
                        "plugin": "provider-std",
                        "provider": "voyage",
                        "model": "voyage-code-3",
                        "protocol": "embeddings"
                    }
                ]
            }
        ],
        "aliases": {
            "embed-alias": "pure-embed"
        }
    }));

    let all_protos: Vec<String> = STANDARD_PROTOCOLS
        .iter()
        .map(|s| (*s).to_string())
        .collect();
    let mut engine = RouterEngine::new();

    // Passthrough inbound ignores `allow_protocol_translation` and `translatable_protocols`:
    // ONLY Tier-1 same-protocol candidates are emitted, never Tier-2.
    let emb = engine.select_candidates(&cfg, "mixed-hub", "embedding", &all_protos);
    assert_eq!(emb.len(), 2);
    assert_eq!(emb[0].provider.as_deref(), Some("openai-embed"));
    assert_eq!(emb[0].protocol.as_deref(), Some("embeddings"));
    assert!(!emb[0].translated);
    assert_eq!(emb[1].provider.as_deref(), Some("zenmux"));
    assert_eq!(emb[1].protocol.as_deref(), Some("embeddings"));
    assert!(!emb[1].translated);

    let rerank = engine.select_candidates(&cfg, "mixed-hub", "reranking", &all_protos);
    assert_eq!(rerank.len(), 1);
    assert_eq!(rerank[0].provider.as_deref(), Some("cohere"));
    assert_eq!(rerank[0].protocol.as_deref(), Some("rerank"));
    assert!(!rerank[0].translated);

    let s1 = engine.select_candidates(&cfg, "mixed-hub", "decisions", &all_protos);
    assert_eq!(s1.len(), 1);
    assert_eq!(s1[0].provider.as_deref(), Some("typesafe"));
    assert_eq!(s1[0].protocol.as_deref(), Some("systemone"));
    assert!(!s1[0].translated);

    // Chat inbound never selects pure passthrough candidates in Tier-2, even if caller
    // passes passthrough protocols in `translatable_protocols`. Multi-capability candidate
    // (`["anthropic", "embeddings"]`) may only be selected via its chat protocol (`anthropic`).
    let chat = engine.select_candidates(&cfg, "mixed-hub", "openai_chat", &all_protos);
    assert_eq!(chat.len(), 3);
    assert_eq!(chat[0].provider.as_deref(), Some("openai"));
    assert!(!chat[0].translated);
    assert_eq!(chat[1].provider.as_deref(), Some("anthropic"));
    assert_eq!(chat[1].protocol.as_deref(), Some("anthropic"));
    assert!(chat[1].translated);
    assert_eq!(chat[2].provider.as_deref(), Some("zenmux"));
    assert_eq!(chat[2].protocol.as_deref(), Some("anthropic"));
    assert!(chat[2].translated);

    // Pure passthrough route refuses all chat protocols and provider-qualified chat calls.
    for chat_proto in CHAT_PROTOCOLS {
        assert!(
            engine
                .select_candidates(&cfg, "pure-embed", chat_proto, &all_protos)
                .is_empty()
        );
        assert!(
            engine
                .select_candidates_exact(&cfg, "voyage/voyage-code-3", chat_proto, &all_protos)
                .is_empty()
        );
    }

    // `list_models` disables `allow_protocol_translation` for pure passthrough routes/aliases.
    let listed = RouterEngine::list_models(&cfg);
    let pure = listed
        .iter()
        .find(|m| m.id == "pure-embed")
        .expect("pure-embed");
    assert_eq!(pure.protocols, vec!["embeddings"]);
    assert!(!pure.allow_protocol_translation);
    let pure_alias = listed
        .iter()
        .find(|m| m.id == "embed-alias")
        .expect("embed-alias");
    assert_eq!(pure_alias.protocols, vec!["embeddings"]);
    assert!(!pure_alias.allow_protocol_translation);
}

#[test]
fn default_route_anti_crosstalk_and_peer_passthrough_matching() {
    let all_protos: Vec<String> = STANDARD_PROTOCOLS
        .iter()
        .map(|s| (*s).to_string())
        .collect();

    // Legacy untagged default_route + explicit chat route must NEVER catch passthrough requests.
    let chat_default_cfg = RouterConfig::from_legacy_value(&json!({
        "routes": [
            {
                "name": "legacy-chat",
                "strategy": "failover",
                "allow_protocol_translation": true,
                "candidates": [
                    {"plugin": "provider-std", "provider": "openai", "model": "gpt-4o-mini"},
                    {"plugin": "provider-std", "provider": "anthropic", "model": "claude-haiku-4-5", "protocol": "anthropic"}
                ]
            }
        ],
        "aliases": {
            "peer-embed": "node-b/bge-m3"
        },
        "default_route": "legacy-chat"
    }));
    let mut engine = RouterEngine::new();
    for passthrough in ["embeddings", "rerank", "systemone", "jev", "cohere_rerank"] {
        assert!(
            engine
                .select_candidates(&chat_default_cfg, "legacy-chat", passthrough, &all_protos)
                .is_empty()
        );
        assert!(
            engine
                .select_candidates(
                    &chat_default_cfg,
                    "unregistered-model",
                    passthrough,
                    &all_protos,
                )
                .is_empty()
        );
        assert!(
            engine
                .select_default_candidates(&chat_default_cfg, passthrough, &all_protos)
                .is_empty()
        );
    }

    // Peer alias without explicit protocols matches all 7 standard protocols in Tier-1.
    for passthrough in PASSTHROUGH_PROTOCOLS {
        let peer_sel =
            engine.select_candidates_exact(&chat_default_cfg, "peer-embed", passthrough, &[]);
        assert_eq!(peer_sel.len(), 1);
        assert_eq!(peer_sel[0].target, "peer");
        assert_eq!(peer_sel[0].peer_id.as_deref(), Some("node-b"));
        assert_eq!(peer_sel[0].model, "bge-m3");
        assert_eq!(peer_sel[0].protocol.as_deref(), Some(*passthrough));
        assert!(!peer_sel[0].translated);
    }

    // Conversely, if default_route points to a pure passthrough route, chat requests never match it.
    let embed_default_cfg = RouterConfig::from_legacy_value(&json!({
        "routes": [
            {
                "name": "only-embed",
                "strategy": "failover",
                "allow_protocol_translation": true,
                "candidates": [
                    {"plugin": "provider-std", "provider": "openai", "model": "text-embedding-3-large", "protocols": ["embeddings"]}
                ]
            }
        ],
        "default_route": "only-embed"
    }));
    for chat_proto in CHAT_PROTOCOLS {
        assert!(
            engine
                .select_candidates(&embed_default_cfg, "unknown-chat", chat_proto, &all_protos)
                .is_empty()
        );
        assert!(
            engine
                .select_default_candidates(&embed_default_cfg, chat_proto, &all_protos)
                .is_empty()
        );
    }
}
