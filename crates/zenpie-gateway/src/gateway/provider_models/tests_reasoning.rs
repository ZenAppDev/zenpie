//! 模型厂商分类器、`models.dev` 目录富化、透传协议自愈与 WebSearch 能力解析测试。

use std::collections::{BTreeMap, BTreeSet};

use serde_json::json;
use zenpie_api::{ProviderModelFetchStatus, ProviderModelItem, ProviderModelsEntry};
use zenpie_core::config::GatewayConfig;

use super::models_dev::parse_models_dev_catalog;
use super::reasoning::{
    capabilities_has_reasoning, fallback_reasoning_efforts, is_anthropic_adaptive_model,
    is_claude_4_6_model, is_gemini_4_xhigh_model, is_glm_always_thinking_model,
    is_glm_effort_model, is_minimax_fixed_thinking_model, is_openai_adaptive_none_model,
    protocol_from_supported_api,
};
use super::routes_sync::{
    normalize_provider_models, parse_model_web_search_capability, sync_routes_with_config_detailed,
};
use super::store::{ProviderMeta, ProviderModelsStore};

#[test]
fn claude_4_6_and_openai_adaptive_none_classifiers_match_vendor_versions() {
    assert!(is_claude_4_6_model("claude-sonnet-4-6"));
    assert!(is_claude_4_6_model("claude-sonnet-4-6-20260201"));
    assert!(is_claude_4_6_model("anthropic/claude-opus-4.6"));
    assert!(is_claude_4_6_model("claude-sonnet-4-6@20260201"));
    assert!(!is_claude_4_6_model("claude-opus-4-7"));
    assert!(!is_claude_4_6_model("claude-opus-4.7"));
    assert!(!is_claude_4_6_model("claude-sonnet-4-5"));
    assert!(!is_claude_4_6_model("claude-5-sonnet"));

    for adaptive in [
        "gpt-5.1",
        "gpt-5.1-mini",
        "gpt-5.1-2025-11-13",
        "gpt-5.2",
        "gpt-5.3-mini",
        "gpt-6",
        "gpt-6.2",
        "openai/gpt-5.2",
    ] {
        assert!(
            is_openai_adaptive_none_model(adaptive),
            "`{adaptive}` should accept reasoning_effort=none"
        );
    }
    for non_adaptive in [
        "gpt-5",
        "gpt-5-mini",
        "gpt-5.1-codex",
        "gpt-5.1-codex-mini",
        "gpt-5.2-pro",
        "gpt-5.1-chat-latest",
        "gpt-6-codex",
        "gpt-6-pro",
        "gpt-6-chat",
        "gpt-4o",
        "gpt-4.1",
        "o1",
        "o3",
        "o3-mini",
        "o4-mini",
        "deepseek-reasoner",
        "deepseek-chat",
        "glm-5",
        "qwen3-max",
        "MiniMax-M2.5",
        "kimi-k2.5",
        "mistral-large",
        "grok-3",
    ] {
        assert!(
            !is_openai_adaptive_none_model(non_adaptive),
            "`{non_adaptive}` must NOT receive reasoning_effort=none"
        );
    }

    // GLM 5.2+ uses enabled+effort (not adaptive); Claude 4.6+ and MiniMax M3.1+/M4 use adaptive.
    assert!(is_anthropic_adaptive_model("claude-opus-4-7"));
    assert!(is_anthropic_adaptive_model("MiniMax-M3.1-Flash"));
    assert!(is_anthropic_adaptive_model("MiniMax-M4"));
    assert!(!is_anthropic_adaptive_model("glm-5.4"));
    assert!(!is_anthropic_adaptive_model("gemini-4-neon"));
    assert!(is_glm_effort_model("z-ai/glm-5.2"));
    assert!(is_glm_effort_model("glm-5.4"));
    assert!(is_glm_always_thinking_model("glm-5.3"));
    assert!(!is_glm_always_thinking_model("glm-5.2"));
    assert!(is_gemini_4_xhigh_model("google/gemini-4-neon"));
    assert!(is_gemini_4_xhigh_model("gemini-4-hydrogen"));
    assert!(!is_gemini_4_xhigh_model("google/gemini-4-argon"));
}

#[test]
fn models_dev_cache_enriches_all_providers_prefers_maker_and_heals_zenmux() {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = ProviderModelsStore::open_with_ttl(dir.path(), 1800);

    let catalog_json = json!({
        "anthropic": {
            "models": {
                "claude-opus-4-7": {
                    "id": "claude-opus-4-7",
                    "reasoning": true,
                    "reasoning_options": [
                        {"type": "toggle"},
                        {"type": "effort", "values": ["low", "medium", "high", "xhigh", "max"]}
                    ]
                },
                "claude-3-5-sonnet": {
                    "id": "claude-3-5-sonnet",
                    "reasoning": false
                }
            }
        },
        "openai": {
            "models": {
                "gpt-5.4": {
                    "id": "gpt-5.4",
                    "reasoning": true,
                    "reasoning_options": [
                        {"type": "effort", "values": ["none", "low", "medium", "high", "xhigh"]}
                    ]
                },
                "gpt-5.1-codex": {
                    "id": "gpt-5.1-codex",
                    "reasoning": true,
                    "reasoning_options": [
                        {"type": "effort", "values": ["low", "medium", "high"]}
                    ]
                },
                "gpt-6.2-sol": {
                    "id": "gpt-6.2-sol",
                    "reasoning": true,
                    "reasoning_options": [
                        {"type": "effort", "values": ["low", "medium", "high", "xhigh", "max"]}
                    ]
                },
                "gpt-4o": {
                    "id": "gpt-4o",
                    "reasoning": false
                }
            }
        },
        "google": {
            "models": {
                "gemini-4-neon": {
                    "id": "gemini-4-neon",
                    "reasoning": true,
                    "reasoning_options": [
                        {"type": "effort", "values": ["low", "medium", "high", "xhigh"]}
                    ]
                },
                "gemini-2.5-flash": {
                    "id": "gemini-2.5-flash",
                    "reasoning": true,
                    "reasoning_options": [
                        {"type": "toggle"},
                        {"type": "budget", "min": 0, "max": 24576}
                    ]
                }
            }
        },
        "deepseek": {
            "models": {
                "deepseek-v3.2": {
                    "id": "deepseek-v3.2",
                    "reasoning": true,
                    "reasoning_options": [{"type": "toggle"}]
                },
                "deepseek-r1": {
                    "id": "deepseek-r1",
                    "reasoning": true
                }
            }
        },
        "zenmux": {
            "models": {
                // Intentionally lagging ZenMux catalog entry: maker catalog MUST win.
                "anthropic/claude-opus-4.7": {
                    "id": "anthropic/claude-opus-4.7",
                    "reasoning": true,
                    "reasoning_options": [
                        {"type": "effort", "values": ["low", "medium", "high"]}
                    ]
                },
                "openai/gpt-5.4": {
                    "id": "openai/gpt-5.4",
                    "reasoning": true,
                    "reasoning_options": [
                        {"type": "effort", "values": ["low", "medium", "high"]}
                    ]
                },
                "custom-vendor/zenmux-only-think": {
                    "id": "custom-vendor/zenmux-only-think",
                    "reasoning": true,
                    "reasoning_options": [
                        {"type": "effort", "values": ["low", "high", "max"]}
                    ]
                }
            }
        }
    });
    let parsed = parse_models_dev_catalog(&catalog_json);
    store.models_dev.save_catalog(parsed, 1_000);

    // 1. ZenMux with stale 1.0.2 hardcoded guesses & broken `reasoning: false` on gpt-5.1-codex is self-healed.
    let zenmux_models = vec![
        ProviderModelItem {
            id: "anthropic/claude-opus-4.7".into(),
            name: "Claude Opus 4.7".into(),
            capabilities: Some(json!({"reasoning": true})),
            reasoning_efforts: vec!["low".into(), "medium".into(), "high".into()],
            ..ProviderModelItem::default()
        },
        ProviderModelItem {
            id: "openai/gpt-5.1-codex".into(),
            name: "GPT-5.1 Codex".into(),
            capabilities: Some(json!({"reasoning": false})),
            ..ProviderModelItem::default()
        },
        ProviderModelItem {
            id: "openai/gpt-6.3-sol".into(),
            name: "GPT-6.3 Sol".into(),
            ..ProviderModelItem::default()
        },
        ProviderModelItem {
            id: "deepseek/deepseek-r1".into(),
            name: "DeepSeek R1".into(),
            capabilities: Some(json!({"reasoning": true})),
            reasoning_efforts: vec!["low".into(), "medium".into(), "high".into()],
            ..ProviderModelItem::default()
        },
        ProviderModelItem {
            id: "custom-vendor/zenmux-only-think".into(),
            name: "ZenMux Only".into(),
            ..ProviderModelItem::default()
        },
    ];
    store.record_result(
        ProviderMeta {
            plugin_id: "provider-zenmux",
            provider_id: "zenmux",
            label: "ZenMux",
            pool: "zenmux",
            protocols: &["openai".into()],
        },
        Ok(zenmux_models),
        20,
        1_000,
    );

    // 2. Non-ZenMux custom relay with missing capabilities, bare IDs, and relay prefixes.
    let relay_models = vec![
        ProviderModelItem {
            id: "claude-opus-4-7".into(),
            name: "Claude Opus 4.7".into(),
            ..ProviderModelItem::default()
        },
        ProviderModelItem {
            id: "[vip]gpt-5.4".into(),
            name: "VIP GPT-5.4".into(),
            ..ProviderModelItem::default()
        },
        ProviderModelItem {
            id: "openrouter/google/gemini-4-neon".into(),
            name: "Gemini 4 Neon".into(),
            ..ProviderModelItem::default()
        },
        ProviderModelItem {
            id: "bedrock/us.anthropic.claude-opus-4-7-v1:0".into(),
            name: "Bedrock Opus 4.7".into(),
            ..ProviderModelItem::default()
        },
        ProviderModelItem {
            id: "gemini-2.5-flash".into(),
            name: "Gemini 2.5 Flash".into(),
            ..ProviderModelItem::default()
        },
        ProviderModelItem {
            id: "deepseek-v3.2".into(),
            name: "DeepSeek V3.2".into(),
            ..ProviderModelItem::default()
        },
        ProviderModelItem {
            id: "gpt-4o".into(),
            name: "GPT-4o".into(),
            ..ProviderModelItem::default()
        },
        ProviderModelItem {
            id: "gpt-3-legacy".into(),
            name: "GPT-3 Legacy".into(),
            ..ProviderModelItem::default()
        },
    ];
    store.record_result(
        ProviderMeta {
            plugin_id: "provider-std",
            provider_id: "my-custom-relay",
            label: "Custom Relay",
            pool: "my-custom-relay",
            protocols: &["openai".into()],
        },
        Ok(relay_models),
        15,
        1_000,
    );

    let snap = store.snapshot(1_010);
    let zm_map: BTreeMap<&str, &ProviderModelItem> = snap
        .providers
        .iter()
        .find(|p| p.provider_id == "zenmux")
        .expect("zenmux provider")
        .models
        .iter()
        .map(|m| (m.id.as_str(), m))
        .collect();
    // Maker catalog beats lagging ZenMux catalog AND heals stale cached efforts.
    assert_eq!(
        zm_map["anthropic/claude-opus-4.7"].reasoning_efforts,
        vec!["low", "medium", "high", "xhigh", "max"]
    );
    // Broken `reasoning: false` on gpt-5.1-codex healed via models.dev.
    assert!(capabilities_has_reasoning(
        &zm_map["openai/gpt-5.1-codex"].capabilities
    ));
    assert_eq!(
        zm_map["openai/gpt-5.1-codex"].reasoning_efforts,
        vec!["low", "medium", "high"]
    );
    // Unseen future model gpt-6.3-sol inherits from gpt-6.2-sol via versionless kin.
    assert_eq!(
        zm_map["openai/gpt-6.3-sol"].reasoning_efforts,
        vec!["low", "medium", "high", "xhigh", "max"]
    );
    // Fixed-thinking DeepSeek R1 healed to [] (no fake effort dropdown).
    assert!(zm_map["deepseek/deepseek-r1"].reasoning_efforts.is_empty());
    // Provider-specific ZenMux catalog fallback works when maker catalog lacks model.
    assert_eq!(
        zm_map["custom-vendor/zenmux-only-think"].reasoning_efforts,
        vec!["low", "high", "max"]
    );

    let relay_map: BTreeMap<&str, &ProviderModelItem> = snap
        .providers
        .iter()
        .find(|p| p.provider_id == "my-custom-relay")
        .expect("custom relay provider")
        .models
        .iter()
        .map(|m| (m.id.as_str(), m))
        .collect();
    assert!(capabilities_has_reasoning(
        &relay_map["claude-opus-4-7"].capabilities
    ));
    assert_eq!(
        relay_map["claude-opus-4-7"].reasoning_efforts,
        vec!["low", "medium", "high", "xhigh", "max"]
    );
    assert!(capabilities_has_reasoning(
        &relay_map["[vip]gpt-5.4"].capabilities
    ));
    assert_eq!(
        relay_map["[vip]gpt-5.4"].reasoning_efforts,
        vec!["none", "low", "medium", "high", "xhigh"]
    );
    assert_eq!(
        relay_map["openrouter/google/gemini-4-neon"].reasoning_efforts,
        vec!["low", "medium", "high", "xhigh"]
    );
    assert_eq!(
        relay_map["bedrock/us.anthropic.claude-opus-4-7-v1:0"].reasoning_efforts,
        vec!["low", "medium", "high", "xhigh", "max"]
    );
    assert_eq!(
        relay_map["gemini-2.5-flash"].reasoning_efforts,
        vec!["none", "low", "medium", "high", "max"]
    );
    assert_eq!(
        relay_map["deepseek-v3.2"].reasoning_efforts,
        vec!["none", "high"]
    );
    assert!(relay_map["gpt-4o"].reasoning_efforts.is_empty());
    // Older generation model must NOT kin-inherit from newer GPT-5/6.
    assert!(relay_map["gpt-3-legacy"].reasoning_efforts.is_empty());

    // Persisted models-dev-efforts.json survives reopening store and overrides stale static fallbacks on provider-std.
    let reopened = ProviderModelsStore::open_with_ttl(dir.path(), 1800);
    let (_, found) = reopened
        .find_model("provider-std", "my-custom-relay", "[vip]gpt-5.4")
        .expect("found cached relay model");
    assert_eq!(
        found.reasoning_efforts,
        vec!["none", "low", "medium", "high", "xhigh"]
    );
    // Provider-std with stale hardcoded efforts is upgraded by live models.dev while keeping custom models intact.
    reopened.record_result(
        ProviderMeta {
            plugin_id: "provider-std",
            provider_id: "openai",
            label: "OpenAI",
            pool: "openai",
            protocols: &["openai".into()],
        },
        Ok(vec![
            ProviderModelItem {
                id: "gpt-5.4".into(),
                name: "GPT-5.4".into(),
                capabilities: Some(json!({"reasoning": true})),
                reasoning_efforts: vec!["low".into(), "high".into()],
                ..ProviderModelItem::default()
            },
            ProviderModelItem {
                id: "my-private-think".into(),
                name: "Private Think".into(),
                capabilities: Some(json!({"reasoning": true})),
                reasoning_efforts: vec!["medium".into(), "xhigh".into()],
                ..ProviderModelItem::default()
            },
        ]),
        10,
        1_020,
    );
    let (_, upgraded) = reopened
        .find_model("provider-std", "openai", "gpt-5.4")
        .expect("upgraded gpt-5.4");
    assert_eq!(
        upgraded.reasoning_efforts,
        vec!["none", "low", "medium", "high", "xhigh"]
    );
    let (_, private) = reopened
        .find_model("provider-std", "openai", "my-private-think")
        .expect("private model");
    assert_eq!(private.reasoning_efforts, vec!["medium", "xhigh"]);
    // Codex alignment checks: gpt-5.1-codex-max includes xhigh; gpt-5.3-codex accepts none; MiniMax M3 supports off.
    assert_eq!(
        fallback_reasoning_efforts("gpt-5.1-codex-max", &[], None, &[], &None),
        vec!["low", "medium", "high", "xhigh"]
    );
    assert_eq!(
        fallback_reasoning_efforts("gpt-5-codex", &[], None, &[], &None),
        vec!["low", "medium", "high"]
    );
    assert!(is_openai_adaptive_none_model("gpt-5.3-codex"));
    assert!(!is_minimax_fixed_thinking_model("MiniMax-M3"));
    assert!(is_minimax_fixed_thinking_model("MiniMax-M3.1-Flash"));
    assert!(is_minimax_fixed_thinking_model("MiniMax-M4"));
}

#[test]
fn supported_apis_derives_passthrough_protocols_strips_default_openai_and_clears_reasoning() {
    for (raw_api, expected_proto) in [
        ("chat.completions", "openai_chat"),
        ("chat_completions", "openai_chat"),
        ("chat", "openai_chat"),
        ("openai_chat", "openai_chat"),
        ("/v1/chat/completions", "openai_chat"),
        ("responses", "openai_responses"),
        ("/v1/responses", "openai_responses"),
        ("openai_responses", "openai_responses"),
        ("messages", "anthropic"),
        ("/v1/messages", "anthropic"),
        ("anthropic", "anthropic"),
        ("generateContent", "gemini"),
        ("/v1beta/streamGenerateContent", "gemini"),
        ("gemini", "gemini"),
        ("embeddings", "embeddings"),
        ("/v1/embeddings", "embeddings"),
        ("/embedding", "embeddings"),
        ("openai_embeddings", "embeddings"),
        ("OPENAI-EMBEDDINGS", "embeddings"),
        ("rerank", "rerank"),
        ("/v1/reranking", "rerank"),
        ("openai_rerank", "rerank"),
        ("COHERE_RERANK", "rerank"),
        ("systemone", "systemone"),
        ("/v1/system_one", "systemone"),
        ("system-one", "systemone"),
        ("decisions", "systemone"),
        ("decision", "systemone"),
        ("JEV", "systemone"),
    ] {
        assert_eq!(
            protocol_from_supported_api(raw_api),
            Some(expected_proto),
            "supported_api `{raw_api}`"
        );
    }

    let raw = json!([
        // Pure passthrough via supported_apis (plugin returned default `protocols: ["openai"]` + spurious reasoning)
        {
            "id": "text-embedding-3-large",
            "protocols": ["openai"],
            "supported_apis": ["/v1/embeddings"],
            "capabilities": {"reasoning": true},
            "reasoning_efforts": ["low", "high"],
            "default_reasoning_effort": "high"
        },
        {
            "id": "bge-reranker-v2-m3",
            "supported_apis": ["cohere_rerank", "reranking"],
            "capabilities": {"reasoning": true}
        },
        {
            "id": "jev-decision-v1",
            "protocols": ["openai_chat"],
            "supported_apis": ["/v1/decisions"]
        },
        // Multi-passthrough without chat
        {
            "id": "multi-rag",
            "protocols": ["openai"],
            "supported_apis": ["embedding", "/v1/rerank"]
        },
        // Pure passthrough declared directly via `protocols` (no `supported_apis`)
        {
            "id": "direct-embed",
            "protocols": ["embeddings"],
            "capabilities": {"reasoning": true},
            "reasoning_efforts": ["medium", "high"],
            "default_reasoning_effort": "medium"
        },
        // Hybrid chat + passthrough model keeps chat protocols + reasoning efforts and appends passthrough
        {
            "id": "omni-chat-embed",
            "protocols": ["openai"],
            "supported_apis": ["chat.completions", "responses", "/v1/embeddings"],
            "capabilities": {"reasoning": true}
        }
    ]);

    let list = normalize_provider_models(&raw, &["openai".into()]);
    let by_id: BTreeMap<&str, &ProviderModelItem> =
        list.iter().map(|m| (m.id.as_str(), m)).collect();

    assert_eq!(
        by_id["text-embedding-3-large"].protocols,
        vec!["embeddings"]
    );
    assert!(by_id["text-embedding-3-large"].reasoning_efforts.is_empty());
    assert_eq!(
        by_id["text-embedding-3-large"].default_reasoning_effort,
        None
    );

    assert_eq!(by_id["bge-reranker-v2-m3"].protocols, vec!["rerank"]);
    assert!(by_id["bge-reranker-v2-m3"].reasoning_efforts.is_empty());

    assert_eq!(by_id["jev-decision-v1"].protocols, vec!["systemone"]);
    assert!(by_id["jev-decision-v1"].reasoning_efforts.is_empty());

    assert_eq!(by_id["multi-rag"].protocols, vec!["embeddings", "rerank"]);
    assert!(by_id["multi-rag"].reasoning_efforts.is_empty());

    assert_eq!(by_id["direct-embed"].protocols, vec!["embeddings"]);
    assert!(by_id["direct-embed"].reasoning_efforts.is_empty());
    assert_eq!(by_id["direct-embed"].default_reasoning_effort, None);

    assert_eq!(
        by_id["omni-chat-embed"].protocols,
        vec!["openai", "openai_responses", "embeddings"]
    );
    assert_eq!(
        by_id["omni-chat-embed"].reasoning_efforts,
        vec!["low", "medium", "high"]
    );
}

#[test]
fn route_sync_self_heals_auto_discovered_passthrough_routes_without_touching_user_routes() {
    let mut cfg = GatewayConfig::default();
    let initial_router = json!({
        "routes": [
            {
                "name": "text-embedding-3-large",
                "strategy": "failover",
                "auto_discovered": true,
                "candidates": [{
                    "target": "provider",
                    "plugin": "provider-zenmux",
                    "provider": "zenmux",
                    "pool": "zenmux",
                    "model": "text-embedding-3-large",
                    "protocols": ["openai"]
                }]
            },
            {
                "name": "bge-reranker-v2",
                "strategy": "failover",
                "auto_discovered": true,
                "candidates": [{
                    "target": "provider",
                    "plugin": "provider-zenmux",
                    "provider": "zenmux",
                    "pool": "zenmux",
                    "model": "bge-reranker-v2",
                    "protocol": "openai"
                }]
            },
            {
                "name": "jev-user-custom",
                "strategy": "round_robin",
                "auto_discovered": false,
                "candidates": [{
                    "target": "provider",
                    "plugin": "provider-zenmux",
                    "provider": "zenmux",
                    "pool": "zenmux",
                    "model": "jev-user-custom",
                    "protocols": ["openai"]
                }]
            }
        ]
    });
    cfg.router = zenpie_core::router::RouterConfig::from_legacy_value(&initial_router);
    cfg.sync_router_legacy_mirror();

    let entries = vec![ProviderModelsEntry {
        plugin_id: "provider-zenmux".into(),
        provider_id: "zenmux".into(),
        label: "ZenMux".into(),
        pool: "zenmux".into(),
        protocols: vec!["openai".into()],
        status: ProviderModelFetchStatus::Ok,
        models: vec![
            ProviderModelItem {
                id: "text-embedding-3-large".into(),
                name: "text-embedding-3-large".into(),
                protocols: vec!["openai".into()],
                supported_apis: vec!["embeddings".into()],
                enabled: true,
                ..ProviderModelItem::default()
            },
            ProviderModelItem {
                id: "bge-reranker-v2".into(),
                name: "bge-reranker-v2".into(),
                protocols: vec!["rerank".into()],
                supported_apis: vec!["rerank".into()],
                enabled: true,
                ..ProviderModelItem::default()
            },
            ProviderModelItem {
                id: "jev-user-custom".into(),
                name: "jev-user-custom".into(),
                protocols: vec!["systemone".into()],
                supported_apis: vec!["systemone".into()],
                enabled: true,
                ..ProviderModelItem::default()
            },
        ],
        ..ProviderModelsEntry::default()
    }];

    let (added, pruned, healed) =
        sync_routes_with_config_detailed(&mut cfg, &entries, &BTreeSet::new());
    assert!(added.is_empty());
    assert_eq!(pruned, 0);
    assert_eq!(healed, 2);

    let embed_route = cfg
        .router
        .routes
        .iter()
        .find(|r| r.name == "text-embedding-3-large")
        .expect("embed route");
    assert_eq!(embed_route.candidates[0].protocols, vec!["embeddings"]);
    assert_eq!(embed_route.candidates[0].protocol, None);

    let rerank_route = cfg
        .router
        .routes
        .iter()
        .find(|r| r.name == "bge-reranker-v2")
        .expect("rerank route");
    assert_eq!(rerank_route.candidates[0].protocols, vec!["rerank"]);
    assert_eq!(rerank_route.candidates[0].protocol, None);

    // User-created route (`auto_discovered == false`) MUST remain untouched!
    let user_route = cfg
        .router
        .routes
        .iter()
        .find(|r| r.name == "jev-user-custom")
        .expect("user route");
    assert_eq!(user_route.strategy, "round_robin");
    assert_eq!(user_route.candidates[0].protocols, vec!["openai"]);

    // Second sync is strictly idempotent (`healed == 0`).
    let (_, _, healed_again) =
        sync_routes_with_config_detailed(&mut cfg, &entries, &BTreeSet::new());
    assert_eq!(healed_again, 0);
}

#[test]
fn parse_model_web_search_capability_normalizes_protocols_and_quirks() {
    let cap = parse_model_web_search_capability(Some(&json!({
        "protocols": ["Messages", "openai-responses", "anthropic"],
        "with_function_tools": true,
        "quirks": ["Omit_Include_Sources", "omit_include_sources"]
    })))
    .expect("web_search cap");
    assert_eq!(cap.protocols, vec!["anthropic", "openai_responses"]);
    assert!(cap.with_function_tools);
    assert_eq!(cap.quirks, vec!["omit_include_sources"]);

    let empty = parse_model_web_search_capability(Some(&json!({
        "protocols": [],
        "with_function_tools": false,
        "quirks": []
    })))
    .expect("explicit empty cap");
    assert!(empty.protocols.is_empty());
    assert!(!empty.with_function_tools);
}
