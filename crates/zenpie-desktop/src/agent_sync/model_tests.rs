use serde_json::json;
use zenpie_api::{
    InferenceModelItem, ModelPolicyDto, ProviderModelFetchStatus, ProviderModelItem,
    ProviderModelsEntry, ProviderModelsResponse,
};

use super::models::merge_live_or_fallback_models;
use super::protocols::filter_chat_live_models;
use super::*;

#[test]
fn available_and_merged_models_filter_disabled_legacy_routes_and_unconfigured_providers() {
    // Legacy routes (without `auto_discovered: true`) pointing to disabled ZenMux models
    // and an unconfigured GLM Pay-As-You-Go variant MUST be filtered out.
    let router = json!({
        "default_route": "baidu/ernie-x1",
        "routes": [
            {
                "name": "glm-5.4",
                "candidates": [{"plugin": "provider-glm", "provider": "glm-bigmodel", "model": "glm-5.4"}]
            },
            {
                "name": "glm-coding-5.4",
                "candidates": [{"plugin": "provider-glm", "provider": "glm-bigmodel-coding", "model": "glm-5.4"}]
            },
            {
                "name": "anthropic/claude-sonnet-4",
                "candidates": [{"plugin": "provider-zenmux", "provider": "zenmux-builder", "model": "anthropic/claude-sonnet-4"}]
            },
            {
                "name": "baidu/ernie-x1",
                "candidates": [{"plugin": "provider-zenmux", "provider": "zenmux-builder", "model": "baidu/ernie-x1"}]
            },
            {
                "name": "deepseek/deepseek-r1",
                "candidates": [{"plugin": "provider-zenmux", "provider": "zenmux-builder", "model": "deepseek/deepseek-r1"}]
            }
        ],
        "aliases": {
            "baidu-alias": "baidu/ernie-x1",
            "remote-peer": "office-gpu/llama-4"
        }
    });
    let pm = ProviderModelsResponse {
        providers: vec![
            ProviderModelsEntry {
                plugin_id: "provider-glm".into(),
                provider_id: "glm-bigmodel-coding".into(),
                label: "Zhipu GLM Coding Plan (CN · BigModel)".into(),
                pool: "glm-bigmodel-coding".into(),
                selection_mode: "allowlist".into(),
                models: vec![
                    ProviderModelItem {
                        id: "glm-5.4".into(),
                        enabled: true,
                        ..Default::default()
                    },
                    ProviderModelItem {
                        id: "glm-4.5".into(),
                        enabled: false,
                        ..Default::default()
                    },
                ],
                ..Default::default()
            },
            ProviderModelsEntry {
                plugin_id: "provider-glm".into(),
                provider_id: "glm-bigmodel".into(),
                label: "Zhipu GLM Pay As You Go (CN · BigModel)".into(),
                pool: "glm-bigmodel".into(),
                status: ProviderModelFetchStatus::Unconfigured,
                models: vec![ProviderModelItem {
                    id: "glm-5.4".into(),
                    enabled: true,
                    ..Default::default()
                }],
                ..Default::default()
            },
            ProviderModelsEntry {
                plugin_id: "provider-zenmux".into(),
                provider_id: "zenmux-builder".into(),
                label: "ZenMux Builder Plan".into(),
                pool: "zenmux-builder".into(),
                selection_mode: "allowlist".into(),
                models: vec![
                    ProviderModelItem {
                        id: "anthropic/claude-sonnet-4".into(),
                        enabled: true,
                        ..Default::default()
                    },
                    ProviderModelItem {
                        id: "baidu/ernie-x1".into(),
                        enabled: false,
                        ..Default::default()
                    },
                    ProviderModelItem {
                        id: "deepseek/deepseek-r1".into(),
                        enabled: false,
                        ..Default::default()
                    },
                ],
                ..Default::default()
            },
        ],
        ..Default::default()
    };

    let (gw_default, avail) = available_agent_models(&router, &pm);
    // Disabled default_route is cleared instead of resurrected.
    assert_eq!(gw_default, None);
    assert!(avail.iter().any(|m| m == "glm-coding-5.4"));
    assert!(avail.iter().any(|m| m == "glm-5.4"));
    assert!(avail.iter().any(|m| m == "anthropic/claude-sonnet-4"));
    assert!(avail.iter().any(|m| m == "remote-peer"));
    assert!(!avail.iter().any(|m| m == "baidu/ernie-x1"));
    assert!(!avail.iter().any(|m| m == "deepseek/deepseek-r1"));
    assert!(!avail.iter().any(|m| m == "baidu-alias"));
    assert!(!avail.iter().any(|m| m == "glm-4.5"));

    // `merge_gateway_models` must NOT resurrect disabled `default_route` when live /v1/models omitted it.
    let merged = merge_gateway_models(&["glm-5.4".into()], Some(&router));
    assert_eq!(merged, vec!["glm-5.4".to_string()]);

    // Explicit empty live `/v1/models` (0 enabled models) must stay empty instead of falling back.
    let empty_live = merge_live_or_fallback_models(Some(&[]), Some(&router), Some(&pm));
    assert!(empty_live.is_empty());

    // Offline fallback (live = None) uses filtered `available_agent_models`.
    let fallback = merge_live_or_fallback_models(None, Some(&router), Some(&pm));
    assert!(!fallback.iter().any(|m| m == "baidu/ernie-x1"));
    assert!(!fallback.iter().any(|m| m == "deepseek/deepseek-r1"));
}

#[test]
fn adaptive_effort_defaults_to_highest_adapts_unsupported_and_clears_non_reasoning() {
    let to_vec =
        |items: &[&str]| -> Vec<String> { items.iter().map(|s| (*s).to_string()).collect() };

    // 1. `highest_supported_effort` follows canonical ranking and ignores off/none.
    assert_eq!(highest_supported_effort(&[]), None);
    assert_eq!(highest_supported_effort(&to_vec(&["off", "none"])), None);
    assert_eq!(
        highest_supported_effort(&to_vec(&["off", "minimal"])),
        Some("minimal")
    );
    assert_eq!(
        highest_supported_effort(&to_vec(&["low", "medium", "high"])),
        Some("high")
    );
    assert_eq!(
        highest_supported_effort(&to_vec(&["low", "medium", "high", "xhigh"])),
        Some("xhigh")
    );
    assert_eq!(
        highest_supported_effort(&to_vec(&["low", "medium", "high", "xhigh", "max"])),
        Some("max")
    );
    assert_eq!(
        highest_supported_effort(&to_vec(&["off", "turbo", "ultra"])),
        Some("ultra")
    );

    // 2. `reconcile_effort_for_model` clears non-reasoning, keeps supported, adapts missing/unsupported.
    let gpt5 = to_vec(&["low", "medium", "high", "xhigh"]);
    let claude46 = to_vec(&["low", "medium", "high", "max"]);
    let with_off = to_vec(&["off", "low", "medium", "high"]);

    assert_eq!(reconcile_effort_for_model(Some("high"), &[]), None);
    assert_eq!(reconcile_effort_for_model(None, &[]), None);
    assert_eq!(
        reconcile_effort_for_model(None, &claude46).as_deref(),
        Some("max")
    );
    assert_eq!(
        reconcile_effort_for_model(Some("default"), &gpt5).as_deref(),
        Some("xhigh")
    );
    // Switching from Claude 4.6 (`max`) to GPT-5 (`low..xhigh`) adapts automatically to `xhigh`.
    assert_eq!(
        reconcile_effort_for_model(Some("max"), &gpt5).as_deref(),
        Some("xhigh")
    );
    // Supported choice is preserved (case-insensitive).
    assert_eq!(
        reconcile_effort_for_model(Some("MEDIUM"), &gpt5).as_deref(),
        Some("medium")
    );
    assert_eq!(
        reconcile_effort_for_model(Some("off"), &with_off).as_deref(),
        Some("off")
    );

    // 3. `resolve_sync_reasoning_effort` & `build_agent_sync_input_with_details` enforce real model efforts.
    let non_reasoning_details = vec![AgentModelDetail {
        id: "gpt-4o".into(),
        reasoning_efforts: vec![],
        ..AgentModelDetail::default()
    }];
    let reasoning_details = vec![AgentModelDetail {
        id: "claude-sonnet-4-6".into(),
        reasoning_efforts: claude46.clone(),
        ..AgentModelDetail::default()
    }];
    let mut gw_policy = ModelPolicyDto::default();
    gw_policy
        .per_agent_reasoning_effort
        .insert("opencode".into(), "medium".into());

    // Non-reasoning model MUST NOT receive any `reasoning_effort`, even if policy/gateway set one.
    let policy_with_high = AgentSyncPolicy {
        reasoning_effort: Some("high".into()),
        ..AgentSyncPolicy::default()
    };
    assert_eq!(
        resolve_sync_reasoning_effort(
            &non_reasoning_details,
            &policy_with_high,
            Some(&gw_policy),
            "opencode"
        ),
        None
    );
    let non_reasoning_input = build_agent_sync_input_with_details(
        "http://127.0.0.1:3625",
        Some("zpk_test"),
        &["gpt-4o".into()],
        &non_reasoning_details,
        Some("high"),
        None,
        &[],
        &[],
        &[],
        &policy_with_high,
    );
    assert!(
        non_reasoning_input["gateway"]
            .get("reasoning_effort")
            .is_none()
    );

    // Reasoning model with unset policy & unset gateway defaults to highest supported (`max`).
    let unset_policy = AgentSyncPolicy::default();
    let default_eff =
        resolve_sync_reasoning_effort(&reasoning_details, &unset_policy, None, "opencode");
    assert_eq!(default_eff.as_deref(), Some("max"));
    let default_sync_input = build_agent_sync_input_with_details(
        "http://127.0.0.1:3625",
        Some("zpk_test"),
        &["claude-sonnet-4-6".into()],
        &reasoning_details,
        None,
        None,
        &[],
        &[],
        &[],
        &unset_policy,
    );
    assert_eq!(default_sync_input["gateway"]["reasoning_effort"], "max");

    // Precedence: supported explicit agent policy > supported gateway policy > highest supported.
    assert_eq!(
        resolve_sync_reasoning_effort(
            &reasoning_details,
            &policy_with_high,
            Some(&gw_policy),
            "opencode"
        )
        .as_deref(),
        Some("high")
    );
    assert_eq!(
        resolve_sync_reasoning_effort(
            &reasoning_details,
            &unset_policy,
            Some(&gw_policy),
            "opencode"
        )
        .as_deref(),
        Some("medium")
    );
    // Nearest-effort clamping: unsupported explicit choices clamp to closest level (tie -> lower)
    // instead of jumping to highest_supported_effort; off <-> none are treated as equivalent.
    let glm = to_vec(&["low", "high", "max"]);
    let with_none = to_vec(&["none", "high"]);
    assert_eq!(
        reconcile_effort_for_model(Some("medium"), &glm).as_deref(),
        Some("low")
    );
    assert_eq!(
        reconcile_effort_for_model(Some("xhigh"), &glm).as_deref(),
        Some("high")
    );
    assert_eq!(
        reconcile_effort_for_model(Some("off"), &with_none).as_deref(),
        Some("none")
    );
    assert_eq!(
        reconcile_effort_for_model(Some("none"), &with_off).as_deref(),
        Some("off")
    );
    assert_eq!(
        reconcile_effort_for_model(Some("low"), &to_vec(&["medium", "high", "xhigh"])).as_deref(),
        Some("medium")
    );

    let unsupported_both_policy = AgentSyncPolicy {
        reasoning_effort: Some("xhigh".into()),
        ..AgentSyncPolicy::default()
    };
    let mut unsupported_gw = ModelPolicyDto::default();
    unsupported_gw
        .per_agent_reasoning_effort
        .insert("opencode".into(), "minimal".into());
    // `xhigh` on Claude 4.6 (`low, medium, high, max`) clamps to nearest lower tier `high`.
    assert_eq!(
        resolve_sync_reasoning_effort(
            &reasoning_details,
            &unsupported_both_policy,
            Some(&unsupported_gw),
            "opencode"
        )
        .as_deref(),
        Some("high")
    );
    // When policy is unset and gateway requests `minimal` on Claude 4.6, clamps to `low`.
    assert_eq!(
        resolve_sync_reasoning_effort(
            &reasoning_details,
            &unset_policy,
            Some(&unsupported_gw),
            "opencode"
        )
        .as_deref(),
        Some("low")
    );
}

#[test]
fn protocol_normalization_and_pure_passthrough_classification_match_spec() {
    for alias in ["openai", "openai_chat", "OpenAI-Chat", " CHAT "] {
        assert_eq!(normalize_protocol(alias), "openai_chat");
        assert!(is_chat_protocol(alias));
        assert!(!is_passthrough_only_protocol(alias));
    }
    for alias in ["responses", "openai_responses", "OpenAI-Responses"] {
        assert_eq!(normalize_protocol(alias), "openai_responses");
        assert!(is_chat_protocol(alias));
        assert!(!is_passthrough_only_protocol(alias));
    }
    for alias in ["anthropic", "Claude"] {
        assert_eq!(normalize_protocol(alias), "anthropic");
        assert!(is_chat_protocol(alias));
    }
    for alias in ["gemini", "GOOGLE"] {
        assert_eq!(normalize_protocol(alias), "gemini");
        assert!(is_chat_protocol(alias));
    }
    for alias in [
        "embeddings",
        "embedding",
        "openai_embeddings",
        "OpenAI-Embeddings",
    ] {
        assert_eq!(normalize_protocol(alias), "embeddings");
        assert!(!is_chat_protocol(alias));
        assert!(is_passthrough_only_protocol(alias));
    }
    for alias in ["rerank", "reranking", "openai_rerank", "Cohere_Rerank"] {
        assert_eq!(normalize_protocol(alias), "rerank");
        assert!(!is_chat_protocol(alias));
        assert!(is_passthrough_only_protocol(alias));
    }
    for alias in [
        "systemone",
        "system_one",
        "System-One",
        "decisions",
        "decision",
        "JEV",
    ] {
        assert_eq!(normalize_protocol(alias), "systemone");
        assert!(!is_chat_protocol(alias));
        assert!(is_passthrough_only_protocol(alias));
    }
    assert_eq!(normalize_protocol(" Custom_Proto "), "custom_proto");

    // Empty/untagged protocols and mixed chat+passthrough are NOT pure passthrough.
    let empty: Vec<&str> = vec![];
    assert!(!is_pure_passthrough_protocols(&empty));
    assert!(!is_pure_passthrough_protocols(&["  "]));
    assert!(!is_pure_passthrough_protocols(&["openai", "embeddings"]));
    assert!(!is_pure_passthrough_protocols(&["anthropic", "rerank"]));
    assert!(!is_pure_passthrough_protocols(&[
        "gemini",
        "systemone",
        "embeddings"
    ]));

    // Pure passthrough (including aliases and multi-passthrough) ARE excluded.
    assert!(is_pure_passthrough_protocols(&["embeddings"]));
    assert!(is_pure_passthrough_protocols(&["openai-embeddings"]));
    assert!(is_pure_passthrough_protocols(&["cohere_rerank"]));
    assert!(is_pure_passthrough_protocols(&["decisions"]));
    assert!(is_pure_passthrough_protocols(&[
        "embeddings",
        "rerank",
        "jev"
    ]));
}

#[test]
fn agent_sync_excludes_pure_passthrough_across_local_config_catalog_and_live_models() {
    let router = json!({
        "default_route": "text-embedding-3-large",
        "routes": [
            {
                "name": "claude-sonnet-4",
                "candidates": [
                    {"plugin": "provider-zenmux", "provider": "zenmux-builder", "model": "claude-sonnet-4", "protocols": ["anthropic", "openai_chat"]}
                ]
            },
            {
                "name": "omni-chat-embed",
                "candidates": [
                    {"plugin": "provider-zenmux", "provider": "zenmux-builder", "model": "omni-chat-embed", "protocols": ["openai_chat", "embeddings"]}
                ]
            },
            {
                "name": "legacy-untagged-custom",
                "candidates": [
                    {"plugin": "provider-zenmux", "provider": "zenmux-builder", "model": "legacy-untagged-custom"}
                ]
            },
            {
                "name": "text-embedding-3-large",
                "auto_discovered": true,
                "candidates": [
                    {"plugin": "provider-zenmux", "provider": "zenmux-builder", "model": "text-embedding-3-large", "protocols": ["embeddings"]}
                ]
            },
            {
                "name": "jina-reranker-v2",
                "candidates": [
                    {"plugin": "provider-zenmux", "provider": "zenmux-builder", "model": "jina-reranker-v2", "protocol": "rerank"}
                ]
            },
            {
                "name": "jev-decision-v1",
                "candidates": [
                    {"plugin": "provider-zenmux", "provider": "zenmux-builder", "model": "jev-decision-v1", "protocol": "decisions"}
                ]
            }
        ],
        "aliases": {
            "embed-alias": "text-embedding-3-large",
            "rerank-route-alias": "jina-reranker-v2",
            "rerank-direct": "zenmux-builder/bge-reranker-v2-m3",
            "remote-chat": "peer-office/deepseek-r1"
        }
    });

    let pm = ProviderModelsResponse {
        providers: vec![ProviderModelsEntry {
            plugin_id: "provider-zenmux".into(),
            provider_id: "zenmux-builder".into(),
            label: "ZenMux Builder".into(),
            pool: "zenmux-builder".into(),
            status: ProviderModelFetchStatus::Ok,
            models: vec![
                ProviderModelItem {
                    id: "claude-sonnet-4".into(),
                    protocols: vec!["anthropic".into(), "openai_chat".into()],
                    enabled: true,
                    ..ProviderModelItem::default()
                },
                ProviderModelItem {
                    id: "omni-chat-embed".into(),
                    protocols: vec!["openai_chat".into(), "embeddings".into()],
                    supported_apis: vec!["chat.completions".into(), "embeddings".into()],
                    enabled: true,
                    ..ProviderModelItem::default()
                },
                ProviderModelItem {
                    id: "legacy-untagged-custom".into(),
                    protocols: Vec::new(),
                    enabled: true,
                    ..ProviderModelItem::default()
                },
                ProviderModelItem {
                    id: "text-embedding-3-large".into(),
                    protocols: vec!["embeddings".into()],
                    enabled: true,
                    ..ProviderModelItem::default()
                },
                ProviderModelItem {
                    id: "bge-reranker-v2-m3".into(),
                    // Stale default "openai" in protocols overridden by pure passthrough supported_apis
                    protocols: vec!["openai".into()],
                    supported_apis: vec!["/v1/rerank".into()],
                    enabled: true,
                    ..ProviderModelItem::default()
                },
                ProviderModelItem {
                    id: "jev-decision-v1".into(),
                    protocols: vec!["systemone".into()],
                    enabled: true,
                    ..ProviderModelItem::default()
                },
            ],
            ..ProviderModelsEntry::default()
        }],
        ..ProviderModelsResponse::default()
    };

    // 1. Offline catalog + router_settings (`available_agent_models_with_keypools`)
    let (gw_default, avail) = available_agent_models_with_keypools(&router, &pm, None);
    assert_eq!(
        gw_default, None,
        "pure passthrough default_route must not be promoted for coding agents"
    );
    assert_eq!(
        avail,
        vec![
            "claude-sonnet-4".to_string(),
            "omni-chat-embed".to_string(),
            "legacy-untagged-custom".to_string(),
            "remote-chat".to_string(),
        ]
    );

    // 2. Router-only fallback (`provider_models = None`) strips pure passthrough routes & their aliases,
    //    while keeping untagged external targets that have no protocol metadata when catalog is absent.
    let router_only = merge_live_or_fallback_models(None, Some(&router), None);
    assert_eq!(
        router_only,
        vec![
            "claude-sonnet-4".to_string(),
            "omni-chat-embed".to_string(),
            "legacy-untagged-custom".to_string(),
            "remote-chat".to_string(),
            "rerank-direct".to_string(),
        ]
    );
    // With `provider_models = Some(&pm)`, `rerank-direct` is also recognized as pure passthrough and stripped.
    let with_catalog_fallback = merge_live_or_fallback_models(None, Some(&router), Some(&pm));
    assert_eq!(
        with_catalog_fallback,
        vec![
            "claude-sonnet-4".to_string(),
            "omni-chat-embed".to_string(),
            "legacy-untagged-custom".to_string(),
            "remote-chat".to_string(),
        ]
    );

    // 3. Live `/v1/models` with `InferenceModelItem.protocols` filters pure passthrough EVEN when
    //    `provider_models` and `router_settings` caches are both `None` (including peer passthrough models).
    let live_items = vec![
        InferenceModelItem {
            id: "claude-sonnet-4".into(),
            owned_by: "ZenMux".into(),
            protocols: vec!["anthropic".into(), "openai_chat".into()],
            ..InferenceModelItem::default()
        },
        InferenceModelItem {
            id: "omni-chat-embed".into(),
            owned_by: "ZenMux".into(),
            protocols: vec!["openai_chat".into(), "embeddings".into()],
            ..InferenceModelItem::default()
        },
        InferenceModelItem {
            id: "legacy-untagged-custom".into(),
            owned_by: "zenpie".into(),
            protocols: Vec::new(),
            ..InferenceModelItem::default()
        },
        InferenceModelItem {
            id: "text-embedding-3-large".into(),
            owned_by: "ZenMux".into(),
            protocols: vec!["embeddings".into()],
            ..InferenceModelItem::default()
        },
        InferenceModelItem {
            id: "peer-gpu/bge-reranker-v2".into(),
            owned_by: "peer:peer-gpu".into(),
            protocols: vec!["rerank".into()],
            ..InferenceModelItem::default()
        },
        InferenceModelItem {
            id: "jev-decision-v1".into(),
            owned_by: "ZenMux".into(),
            protocols: vec!["systemone".into()],
            ..InferenceModelItem::default()
        },
    ];
    let chat_live = filter_chat_live_models(&live_items, None, None);
    let chat_live_ids: Vec<String> = chat_live.iter().map(|m| m.id.clone()).collect();
    assert_eq!(
        chat_live_ids,
        vec![
            "claude-sonnet-4".to_string(),
            "omni-chat-embed".to_string(),
            "legacy-untagged-custom".to_string(),
        ]
    );

    let merged_live = merge_live_or_fallback_models(Some(&chat_live_ids), None, None);
    let details = build_agent_model_details(&merged_live, &chat_live, None, None, None, None);
    let detail_ids: Vec<&str> = details.iter().map(|d| d.id.as_str()).collect();
    assert_eq!(
        detail_ids,
        vec![
            "claude-sonnet-4",
            "omni-chat-embed",
            "legacy-untagged-custom"
        ]
    );

    // 4. Live `/v1/models` containing ONLY passthrough models yields empty `gateway.models` (no fallback resurrection).
    let passthrough_only_live = vec![InferenceModelItem {
        id: "text-embedding-3-large".into(),
        protocols: vec!["embeddings".into()],
        ..InferenceModelItem::default()
    }];
    let filtered_empty = filter_chat_live_models(&passthrough_only_live, Some(&router), Some(&pm));
    let empty_ids: Vec<String> = filtered_empty.iter().map(|m| m.id.clone()).collect();
    assert!(empty_ids.is_empty());
    assert!(merge_live_or_fallback_models(Some(&empty_ids), Some(&router), Some(&pm)).is_empty());
}
