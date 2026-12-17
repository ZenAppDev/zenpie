use serde_json::json;
use zenpie_api::{
    InferenceModelItem, ModelPolicyDto, ProviderModelFetchStatus, ProviderModelItem,
    ProviderModelsEntry, ProviderModelsResponse,
};

use super::models::{merge_live_or_fallback_models, merge_live_or_fallback_models_with_plugins};
use super::protocols::filter_chat_live_models;
use super::*;

#[test]
fn sync_names_distinguish_kiro_ids_and_keep_route_aliases() {
    let catalog = ProviderModelsResponse {
        providers: vec![ProviderModelsEntry {
            provider_id: "kiro".into(),
            label: "Kiro (AWS)".into(),
            status: ProviderModelFetchStatus::Ok,
            models: [
                ("claude-opus-5.5", "claude-opus-5.5"),
                ("claude-opus-5-5", ""),
                ("claude-sonnet-4", "Sonnet Custom (Kiro)"),
                ("glm-5.3", "glm-5.3"),
            ]
            .into_iter()
            .map(|(id, name)| ProviderModelItem {
                id: id.into(),
                name: name.into(),
                capabilities: (id == "glm-5.3").then(|| json!({"catalog_name":"GLM-5.3"})),
                enabled: true,
                ..Default::default()
            })
            .collect(),
            ..Default::default()
        }],
        ..Default::default()
    };
    let router = json!({"routes":[
        {"name":"fast", "candidates":[{"provider":"kiro","model":"claude-sonnet-4"}]}
    ]});
    let live = [InferenceModelItem {
        id: "kiro/claude-opus-5.5".into(),
        providers: vec![zenpie_api::ModelProviderOrigin {
            provider: "kiro".into(),
            label: "Kiro (AWS)".into(),
            ..Default::default()
        }],
        ..Default::default()
    }];
    let ids = [
        live[0].id.clone(),
        "claude-sonnet-4".into(),
        "fast".into(),
        "glm-5.3".into(),
    ];
    let details = build_agent_model_details(&ids, &live, Some(&catalog), Some(&router), None, None);
    assert_eq!(details[0].id, ids[0]);
    assert_eq!(
        details[0].display_name.as_deref(),
        Some("Claude Opus 5.5 (Kiro (AWS))")
    );
    assert_eq!(
        details[1].display_name.as_deref(),
        Some("Sonnet Custom (Kiro (AWS))")
    );
    assert_eq!(
        details[2].display_name.as_deref(),
        Some("fast (Kiro (AWS))")
    );

    assert_eq!(
        details[3].display_name.as_deref(),
        Some("GLM-5.3 (Kiro (AWS))")
    );
    assert_eq!(details[3].id, "glm-5.3");

    let both = [ids[0].clone(), "kiro/claude-opus-5-5".into()];
    let details = build_agent_model_details(&both, &live, Some(&catalog), None, None, None);
    assert_eq!(details.len(), both.len());
    for (detail, id) in details.iter().zip(&both) {
        assert_eq!(&detail.id, id);
        assert_eq!(
            detail.display_name,
            Some(format!("Claude Opus 5.5 (Kiro (AWS)) [{id}]"))
        );
    }
}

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
    assert!(avail.iter().any(|m| m == "glm-bigmodel-coding/glm-5.4"));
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
    // Nearest-effort clamping: unsupported explicit choices clamp to closest level (tie -> higher)
    // instead of jumping to highest_supported_effort; off <-> none are treated as equivalent.
    let glm = to_vec(&["low", "high", "max"]);
    let with_none = to_vec(&["none", "high"]);
    assert_eq!(
        reconcile_effort_for_model(Some("medium"), &glm).as_deref(),
        Some("high")
    );
    assert_eq!(
        reconcile_effort_for_model(Some("xhigh"), &glm).as_deref(),
        Some("max")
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
    // `xhigh` on Claude 4.6 (`low, medium, high, max`) is equidistant from `high` and `max`: tie goes up.
    assert_eq!(
        resolve_sync_reasoning_effort(
            &reasoning_details,
            &unsupported_both_policy,
            Some(&unsupported_gw),
            "opencode"
        )
        .as_deref(),
        Some("max")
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
    for alias in [
        "anthropic",
        "anthropic_messages",
        "anthropic-messages",
        "messages",
    ] {
        assert_eq!(normalize_protocol(alias), "anthropic");
        assert!(is_chat_protocol(alias));
    }
    assert_eq!(normalize_protocol("gemini"), "gemini");
    assert!(is_chat_protocol("gemini"));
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
    for alias in ["rerank", "reranking", "openai_rerank"] {
        assert_eq!(normalize_protocol(alias), "rerank");
        assert!(!is_chat_protocol(alias));
        assert!(is_passthrough_only_protocol(alias));
    }
    for alias in ["images", "image", "images/generations", "images/edits"] {
        assert_eq!(normalize_protocol(alias), "images");
        assert!(!is_chat_protocol(alias));
        assert!(is_passthrough_only_protocol(alias));
    }
    for alias in ["videos", "video", "videos/generations"] {
        assert_eq!(normalize_protocol(alias), "videos");
        assert!(!is_chat_protocol(alias));
        assert!(is_passthrough_only_protocol(alias));
    }
    assert_eq!(normalize_protocol(" Custom_Proto "), "custom_proto");
    assert!(!is_chat_protocol("custom_proto"));
    assert!(is_pure_passthrough_protocols(&["custom_proto"]));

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
            "zenmux-builder/claude-sonnet-4".to_string(),
            "zenmux-builder/omni-chat-embed".to_string(),
            "zenmux-builder/legacy-untagged-custom".to_string(),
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
            "zenmux-builder/claude-sonnet-4".to_string(),
            "zenmux-builder/omni-chat-embed".to_string(),
            "zenmux-builder/legacy-untagged-custom".to_string(),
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

#[test]
fn cap_model_limits_always_takes_minimum_never_inflates_and_clamps_output_to_context() {
    let mut policy = ModelPolicyDto {
        global_max_context_tokens: Some(524_288),
        ..ModelPolicyDto::default()
    };
    policy
        .per_agent_max_context_tokens
        .insert("pi".into(), 262_144);
    policy
        .per_agent_max_context_tokens
        .insert("tight".into(), 65_536);

    // 1. User cap (262_144) smaller than both real context (1M) and real output (524_288):
    //    BOTH context and output clamp down to 262_144 (never maxTokens > contextWindow).
    assert_eq!(
        cap_model_limits(Some(&policy), Some("pi"), Some(1_048_576), Some(524_288)),
        (Some(262_144), Some(262_144))
    );
    assert_eq!(
        cap_model_limits(Some(&policy), Some("pi"), Some(1_048_000), Some(328_000)),
        (Some(262_144), Some(262_144))
    );

    // 2. Real output (131_072) smaller than user cap (262_144): preserves real smaller output.
    assert_eq!(
        cap_model_limits(Some(&policy), Some("pi"), Some(1_048_576), Some(131_072)),
        (Some(262_144), Some(131_072))
    );

    // 3. User cap (524_288) LARGER than real context (128_000) and real output (32_768):
    //    NEVER inflates either limit.
    assert_eq!(
        cap_model_limits(Some(&policy), None, Some(128_000), Some(32_768)),
        (Some(128_000), Some(32_768))
    );

    // 4. Buggy upstream reporting output > real context under a larger cap: clamps output to real context.
    assert_eq!(
        cap_model_limits(Some(&policy), None, Some(128_000), Some(200_000)),
        (Some(128_000), Some(128_000))
    );

    // 5. Tight cap below real output clamps BOTH context and output down to cap.
    assert_eq!(
        cap_model_limits(Some(&policy), Some("tight"), Some(1_048_576), Some(131_072)),
        (Some(65_536), Some(65_536))
    );

    // 6. Unknown context stays None (never fabricated), while output still respects cap.
    assert_eq!(
        cap_model_limits(Some(&policy), Some("pi"), None, Some(328_000)),
        (None, Some(262_144))
    );
}

#[test]
fn build_agent_model_details_clamps_live_and_catalog_limits_and_preserves_real_efforts() {
    use zenpie_api::{ModelProviderOrigin, ProviderModelLimit};

    let mut policy = ModelPolicyDto {
        global_max_context_tokens: Some(524_288),
        ..ModelPolicyDto::default()
    };
    policy
        .per_agent_max_context_tokens
        .insert("pi".into(), 262_144);

    // Simulate live `/v1/models` returning uncapped `output: 524_288` on Muse and `output: 232_000`
    // while provider catalog reports stricter real `output: 131_072` on MiMo, plus full 6-tier efforts.
    let live_items = vec![
        InferenceModelItem {
            id: "meta/muse-ember-1.1".into(),
            owned_by: "ZenMux".into(),
            providers: vec![ModelProviderOrigin {
                plugin: "provider-zenmux".into(),
                provider: "zenmux-builder".into(),
                label: "ZenMux Builder".into(),
            }],
            limit: Some(ProviderModelLimit {
                context: Some(1_048_576),
                output: Some(524_288),
            }),
            reasoning_efforts: vec![
                "max".into(),
                "low".into(),
                "minimal".into(),
                "xhigh".into(),
                "medium".into(),
                "high".into(),
            ],
            ..InferenceModelItem::default()
        },
        InferenceModelItem {
            id: "mimo-v2.6-pro".into(),
            owned_by: "MiMo".into(),
            providers: vec![ModelProviderOrigin {
                plugin: "provider-mimo".into(),
                provider: "mimo".into(),
                label: "MiMo".into(),
            }],
            limit: Some(ProviderModelLimit {
                context: Some(1_048_576),
                output: Some(232_000),
            }),
            reasoning_efforts: vec!["none".into(), "high".into()],
            ..InferenceModelItem::default()
        },
    ];
    let pm = ProviderModelsResponse {
        providers: vec![ProviderModelsEntry {
            plugin_id: "provider-mimo".into(),
            provider_id: "mimo".into(),
            label: "MiMo".into(),
            pool: "mimo".into(),
            status: ProviderModelFetchStatus::Ok,
            models: vec![ProviderModelItem {
                id: "mimo-v2.6-pro".into(),
                enabled: true,
                limit: Some(ProviderModelLimit {
                    context: Some(1_048_576),
                    output: Some(131_072),
                }),
                reasoning_efforts: vec!["none".into(), "high".into()],
                ..ProviderModelItem::default()
            }],
            ..ProviderModelsEntry::default()
        }],
        ..ProviderModelsResponse::default()
    };

    let details = build_agent_model_details(
        &["meta/muse-ember-1.1".into(), "mimo-v2.6-pro".into()],
        &live_items,
        Some(&pm),
        None,
        Some(&policy),
        Some("pi"),
    );
    assert_eq!(details.len(), 2);
    assert_eq!(details[0].max_tokens, Some(262_144));
    assert_eq!(details[0].max_output_tokens, Some(262_144));
    assert_eq!(
        details[0].reasoning_efforts,
        vec!["minimal", "low", "medium", "high", "xhigh", "max"]
    );
    // Cross-checked against catalog's stricter `output: 131_072` (smaller wins!).
    assert_eq!(details[1].max_tokens, Some(262_144));
    assert_eq!(details[1].max_output_tokens, Some(131_072));
    assert_eq!(details[1].reasoning_efforts, vec!["none", "high"]);
}

#[test]
fn orphaned_routes_from_uninstalled_or_disabled_provider_plugins_are_excluded_from_agent_sync() {
    use std::collections::BTreeSet;

    let router = json!({
        "default_route": "mimo-v2.6-pro",
        "routes": [
            {
                "name": "deepseek/deepseek-v4.1-flash",
                "candidates": [{"plugin": "provider-zenmux", "provider": "zenmux-builder", "model": "deepseek/deepseek-v4.1-flash"}]
            },
            {
                "name": "glm-5.4",
                "candidates": [{"plugin": "provider-glm", "provider": "glm-bigmodel-coding", "model": "glm-5.4"}]
            },
            {
                "name": "mimo-v2.6-pro",
                "auto_discovered": false,
                "candidates": [{"plugin": "provider-mimo", "provider": "mimo", "model": "mimo-v2.6-pro"}]
            },
            {
                "name": "mimo-v2.6-pro-ultraspeed",
                "auto_discovered": true,
                "candidates": [{"plugin": "provider-mimo", "provider": "mimo", "model": "mimo-v2.6-pro-ultraspeed"}]
            },
            {
                "name": "mixed-chat",
                "candidates": [
                    {"plugin": "provider-mimo", "provider": "mimo", "model": "mimo-v2.6-pro"},
                    {"plugin": "provider-zenmux", "provider": "zenmux-builder", "model": "deepseek/deepseek-v4.1-flash"}
                ]
            },
            {
                "name": "office-llama",
                "candidates": [{"target": "peer", "peer_id": "office-gpu", "model": "llama-4"}]
            }
        ],
        "aliases": {
            "mimo-fast": "mimo-v2.6-pro",
            "remote-peer": "office-gpu/llama-4"
        }
    });
    let pm = ProviderModelsResponse {
        providers: vec![
            ProviderModelsEntry {
                plugin_id: "provider-zenmux".into(),
                provider_id: "zenmux-builder".into(),
                label: "ZenMux Builder Plan".into(),
                pool: "zenmux-builder".into(),
                status: ProviderModelFetchStatus::Ok,
                models: vec![ProviderModelItem {
                    id: "deepseek/deepseek-v4.1-flash".into(),
                    enabled: true,
                    ..Default::default()
                }],
                ..Default::default()
            },
            ProviderModelsEntry {
                plugin_id: "provider-glm".into(),
                provider_id: "glm-bigmodel-coding".into(),
                label: "Zhipu GLM Coding Plan".into(),
                pool: "glm-bigmodel-coding".into(),
                status: ProviderModelFetchStatus::Ok,
                models: vec![ProviderModelItem {
                    id: "glm-5.4".into(),
                    enabled: true,
                    ..Default::default()
                }],
                ..Default::default()
            },
        ],
        ..Default::default()
    };

    // 1. Offline/fallback catalog excludes orphaned `provider-mimo` routes & aliases while keeping
    //    active providers, mixed routes with an active fallback, and peer routes.
    let (gw_default, avail) = available_agent_models_with_keypools(&router, &pm, None);
    assert_eq!(gw_default, None);
    assert!(!avail.iter().any(|m| m == "mimo-v2.6-pro"));
    assert!(!avail.iter().any(|m| m == "mimo-v2.6-pro-ultraspeed"));
    assert!(!avail.iter().any(|m| m == "mimo-fast"));
    assert!(avail.iter().any(|m| m == "deepseek/deepseek-v4.1-flash"));
    assert!(avail.iter().any(|m| m == "glm-5.4"));
    assert!(avail.iter().any(|m| m == "mixed-chat"));
    assert!(avail.iter().any(|m| m == "office-llama"));
    assert!(avail.iter().any(|m| m == "remote-peer"));

    // 2. Even if an older/remote gateway's live `/v1/models` leaked `mimo-v2.6-pro`,
    //    `merge_live_or_fallback_models_with_plugins` strips dead uninstalled routes cleanly.
    let active_plugins =
        BTreeSet::from(["provider-zenmux".to_string(), "provider-glm".to_string()]);
    let leaked_live = vec![
        "deepseek/deepseek-v4.1-flash".to_string(),
        "glm-5.4".to_string(),
        "mimo-v2.6-pro".to_string(),
        "mimo-v2.6-pro-ultraspeed".to_string(),
        "office-llama".to_string(),
    ];
    let merged = merge_live_or_fallback_models_with_plugins(
        Some(&leaked_live),
        Some(&router),
        Some(&pm),
        None,
        Some(&active_plugins),
    );
    assert_eq!(
        merged,
        vec![
            "deepseek/deepseek-v4.1-flash".to_string(),
            "glm-5.4".to_string(),
            "office-llama".to_string(),
        ]
    );

    // 3. When ALL local provider plugins are uninstalled (`empty_pm`, `empty_active`),
    //    dead provider routes disappear while peer routes still survive.
    let empty_pm = ProviderModelsResponse::default();
    let empty_active = BTreeSet::new();
    let fallback_none = merge_live_or_fallback_models_with_plugins(
        None,
        Some(&router),
        Some(&empty_pm),
        None,
        Some(&empty_active),
    );
    assert!(!fallback_none.iter().any(|m| m == "mimo-v2.6-pro"));
    assert!(
        !fallback_none
            .iter()
            .any(|m| m == "mimo-v2.6-pro-ultraspeed")
    );
    assert!(fallback_none.iter().any(|m| m == "office-llama"));

    // 4. `build_agent_model_details` never emits unlabeled details for orphaned uninstalled routes.
    let details = build_agent_model_details(
        &leaked_live,
        &[],
        Some(&pm),
        Some(&router),
        None,
        Some("pi"),
    );
    let detail_ids: Vec<&str> = details.iter().map(|d| d.id.as_str()).collect();
    assert_eq!(
        detail_ids,
        vec!["deepseek/deepseek-v4.1-flash", "glm-5.4", "office-llama"]
    );
    assert_eq!(
        details[0].provider_label.as_deref(),
        Some("ZenMux Builder Plan")
    );
    assert_eq!(
        details[1].provider_label.as_deref(),
        Some("Zhipu GLM Coding Plan")
    );
}
