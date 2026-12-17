use serde_json::json;
use zenpie_api::{
    InferenceModelItem, ModelPolicyDto, ModelProviderOrigin, ProviderModelFetchStatus,
    ProviderModelItem, ProviderModelLimit, ProviderModelsEntry, ProviderModelsResponse,
};

use super::keep_existing_model_label;
use super::model_picker::{
    AgentModelChoice, CUSTOM_ROUTE_FILTER_ID, CUSTOM_ROUTE_LABEL, ModelPickerEntry,
    ModelPickerInput, apply_agent_model_choice, build_model_picker_entries_for_router,
    build_model_picker_entries_with_keypools, resolve_model_entry,
};
use super::sheets::{AgentDefaultModelSheetState, ModelPickerFilter, model_option_meta_line};
use crate::agent_sync::AgentSyncPolicy;

fn allowlist_provider_models() -> ProviderModelsResponse {
    ProviderModelsResponse {
        providers: vec![
            ProviderModelsEntry {
                plugin_id: "provider-std".into(),
                provider_id: "openai".into(),
                label: "OpenAI".into(),
                selection_mode: "allowlist".into(),
                status: ProviderModelFetchStatus::Ok,
                models: vec![ProviderModelItem {
                    id: "gpt-5".into(),
                    name: "GPT-5".into(),
                    enabled: true,
                    limit: Some(ProviderModelLimit {
                        context: Some(400_000),
                        output: Some(128_000),
                    }),
                    reasoning_efforts: vec![
                        "low".into(),
                        "medium".into(),
                        "high".into(),
                        "xhigh".into(),
                    ],
                    ..Default::default()
                }],
                ..Default::default()
            },
            ProviderModelsEntry {
                plugin_id: "provider-std".into(),
                provider_id: "anthropic".into(),
                label: "Anthropic".into(),
                selection_mode: "allowlist".into(),
                status: ProviderModelFetchStatus::Ok,
                models: vec![ProviderModelItem {
                    id: "claude-sonnet-4".into(),
                    name: "Claude Sonnet 4".into(),
                    enabled: true,
                    limit: Some(ProviderModelLimit {
                        context: Some(200_000),
                        output: Some(64_000),
                    }),
                    reasoning_efforts: vec!["low".into(), "medium".into(), "high".into()],
                    ..Default::default()
                }],
                ..Default::default()
            },
        ],
        ..Default::default()
    }
}

#[test]
fn allowlist_custom_route_in_detailed_models_preserves_rich_metadata() {
    let pm = allowlist_provider_models();
    let router = json!({
        "routes": [
            {
                "name": "my-coding",
                "strategy": "failover",
                "candidates": [
                    {"plugin": "provider-std", "provider": "openai", "model": "gpt-5"},
                    {"plugin": "provider-std", "provider": "anthropic", "model": "claude-sonnet-4"}
                ]
            },
            {
                "name": "peer-route",
                "strategy": "failover",
                "candidates": [
                    {"target": "peer", "peer_id": "cloud-hk", "model": "o3-remote"}
                ]
            }
        ]
    });
    let detailed = vec![
        InferenceModelItem {
            id: "my-coding".into(),
            owned_by: "zenpie".into(),
            providers: vec![
                ModelProviderOrigin {
                    plugin: "provider-std".into(),
                    provider: "openai".into(),
                    label: "OpenAI".into(),
                },
                ModelProviderOrigin {
                    plugin: "provider-std".into(),
                    provider: "anthropic".into(),
                    label: "Anthropic".into(),
                },
            ],
            reasoning_efforts: vec!["low".into(), "medium".into(), "high".into(), "xhigh".into()],
            limit: Some(ProviderModelLimit {
                context: Some(400_000),
                output: Some(128_000),
            }),
            ..Default::default()
        },
        InferenceModelItem {
            id: "peer-route".into(),
            owned_by: "zenpie".into(),
            providers: vec![],
            reasoning_efforts: vec!["medium".into(), "high".into()],
            limit: Some(ProviderModelLimit {
                context: Some(200_000),
                output: None,
            }),
            ..Default::default()
        },
    ];
    let policy = ModelPolicyDto {
        global_max_context_tokens: Some(256_000),
        ..Default::default()
    };

    let entries = build_model_picker_entries_with_keypools(
        &detailed, &pm, &router, &policy, "opencode", None,
    );

    let coding = resolve_model_entry("my-coding", &entries).expect("my-coding must be preserved");
    assert_eq!(coding.provider_id, CUSTOM_ROUTE_FILTER_ID);
    assert_eq!(coding.provider_label, CUSTOM_ROUTE_LABEL);
    assert_eq!(coding.native_context, Some(400_000));
    assert_eq!(coding.effective_context, Some(256_000));
    assert!(coding.context_capped);
    assert_eq!(
        coding.reasoning_efforts,
        vec!["low", "medium", "high", "xhigh"]
    );

    let peer_route =
        resolve_model_entry("peer-route", &entries).expect("peer-route must be preserved");
    assert_eq!(peer_route.provider_id, CUSTOM_ROUTE_FILTER_ID);
    assert_eq!(peer_route.provider_label, CUSTOM_ROUTE_LABEL);
    assert_eq!(peer_route.native_context, Some(200_000));
    assert_eq!(peer_route.effective_context, Some(200_000));
    assert!(!peer_route.context_capped);
    assert_eq!(peer_route.reasoning_efforts, vec!["medium", "high"]);
}

#[test]
fn router_fallback_derives_efforts_context_and_provider_label_for_custom_routes() {
    let pm = allowlist_provider_models();
    let router = json!({
        "routes": [
            {
                "name": "coding-auto-efforts",
                "strategy": "failover",
                "candidates": [
                    {"plugin": "provider-std", "provider": "openai", "model": "gpt-5"},
                    {"plugin": "provider-std", "provider": "anthropic", "model": "claude-sonnet-4"}
                ]
            },
            {
                "name": "coding-explicit-efforts",
                "strategy": "failover",
                "reasoning_efforts": ["high", "low"],
                "candidates": [
                    {"plugin": "provider-std", "provider": "openai", "model": "gpt-5"}
                ]
            }
        ]
    });
    let policy = ModelPolicyDto {
        global_max_context_tokens: Some(256_000),
        ..Default::default()
    };

    // Empty detailed_models forces the `router_active` fallback branch.
    let entries =
        build_model_picker_entries_with_keypools(&[], &pm, &router, &policy, "opencode", None);

    let auto = resolve_model_entry("coding-auto-efforts", &entries).expect("auto fallback route");
    assert_eq!(auto.provider_id, CUSTOM_ROUTE_FILTER_ID);
    assert_eq!(auto.provider_label, CUSTOM_ROUTE_LABEL);
    assert_eq!(auto.native_context, Some(400_000));
    assert_eq!(auto.effective_context, Some(256_000));
    assert!(auto.context_capped);
    assert_eq!(
        auto.reasoning_efforts,
        vec!["low", "medium", "high", "xhigh"]
    );

    let explicit =
        resolve_model_entry("coding-explicit-efforts", &entries).expect("explicit fallback route");
    assert_eq!(explicit.provider_id, CUSTOM_ROUTE_FILTER_ID);
    assert_eq!(explicit.provider_label, CUSTOM_ROUTE_LABEL);
    assert_eq!(explicit.native_context, Some(400_000));
    assert_eq!(explicit.effective_context, Some(256_000));
    assert_eq!(explicit.reasoning_efforts, vec!["low", "high"]);
}

#[test]
fn peer_backed_custom_route_fallback_derives_metadata_from_peer_detailed_models() {
    let pm = allowlist_provider_models();
    let router = json!({
        "routes": [{
            "name": "remote-reasoner",
            "strategy": "failover",
            "candidates": [
                {"target": "peer", "peer_id": "cloud-hk", "model": "o3-remote"}
            ]
        }]
    });
    // Only the peer's own model entry is in detailed_models; custom route falls back to router_settings.
    let detailed = vec![InferenceModelItem {
        id: "cloud-hk/o3-remote".into(),
        owned_by: "peer:cloud-hk".into(),
        reasoning_efforts: vec!["medium".into(), "high".into()],
        limit: Some(ProviderModelLimit {
            context: Some(300_000),
            output: Some(64_000),
        }),
        ..Default::default()
    }];
    let policy = ModelPolicyDto {
        global_max_context_tokens: Some(200_000),
        ..Default::default()
    };

    let peers = [zenpie_api::PeerInfo {
        id: "cloud-hk".into(),
        name: "香港节点".into(),
        enabled: true,
        ..Default::default()
    }];
    let entries = build_model_picker_entries_for_router(ModelPickerInput {
        detailed_models: &detailed,
        provider_models: &pm,
        router_settings: &router,
        model_policy: &policy,
        agent_id: "opencode",
        keypools: None,
        peers: &peers,
        router_active: true,
    });
    let remote =
        resolve_model_entry("remote-reasoner", &entries).expect("remote-reasoner fallback");
    assert_eq!(remote.provider_id, CUSTOM_ROUTE_FILTER_ID);
    assert_eq!(remote.provider_label, CUSTOM_ROUTE_LABEL);
    assert_eq!(remote.native_context, Some(300_000));
    assert_eq!(remote.effective_context, Some(200_000));
    assert!(remote.context_capped);
    assert_eq!(remote.reasoning_efforts, vec!["medium", "high"]);

    // Direct remote server model retains its concrete server filter & friendly name.
    let direct_peer =
        resolve_model_entry("cloud-hk/o3-remote", &entries).expect("direct peer model");
    assert_eq!(direct_peer.provider_id, "peer:cloud-hk");
    assert_eq!(direct_peer.provider_label, "远程服务器 香港节点");
}

#[test]
fn model_picker_strictly_scopes_to_enabled_custom_routes_and_enabled_direct_models() {
    let pm = allowlist_provider_models();
    let router = json!({
        "routes": [
            {
                "name": "enabled-route",
                "enabled": true,
                "strategy": "failover",
                "candidates": [
                    {"plugin": "provider-std", "provider": "anthropic", "model": "claude-sonnet-4"}
                ]
            },
            {
                "name": "disabled-route",
                "enabled": false,
                "strategy": "failover",
                "candidates": [
                    {"plugin": "provider-std", "provider": "anthropic", "model": "claude-sonnet-4"}
                ]
            }
        ],
        "aliases": {
            "fast-alias": "enabled-route"
        },
        "disabled_direct_models": [
            "openai/gpt-5",
            "cloud-hk/disabled-remote"
        ]
    });
    let detailed = vec![
        // Bare ID of a disabled direct model must still be filtered out!
        InferenceModelItem {
            id: "gpt-5".into(),
            owned_by: "openai".into(),
            providers: vec![ModelProviderOrigin {
                plugin: "provider-std".into(),
                provider: "openai".into(),
                label: "OpenAI".into(),
            }],
            ..Default::default()
        },
        InferenceModelItem {
            id: "claude-sonnet-4".into(),
            owned_by: "anthropic".into(),
            providers: vec![ModelProviderOrigin {
                plugin: "provider-std".into(),
                provider: "anthropic".into(),
                label: "Anthropic".into(),
            }],
            ..Default::default()
        },
        InferenceModelItem {
            id: "cloud-hk/enabled-remote".into(),
            owned_by: "peer:cloud-hk".into(),
            ..Default::default()
        },
        InferenceModelItem {
            id: "cloud-hk/disabled-remote".into(),
            owned_by: "peer:cloud-hk".into(),
            ..Default::default()
        },
        InferenceModelItem {
            id: "cloud-off/off-model".into(),
            owned_by: "peer:cloud-off".into(),
            ..Default::default()
        },
        InferenceModelItem {
            id: "disabled-route".into(),
            owned_by: "zenpie".into(),
            ..Default::default()
        },
    ];
    let peers = vec![
        zenpie_api::PeerInfo {
            id: "cloud-hk".into(),
            name: "香港节点".into(),
            enabled: true,
            ..Default::default()
        },
        zenpie_api::PeerInfo {
            id: "cloud-off".into(),
            name: "停用节点".into(),
            enabled: false,
            ..Default::default()
        },
    ];

    let default_policy = ModelPolicyDto::default();
    let entries = build_model_picker_entries_for_router(ModelPickerInput {
        detailed_models: &detailed,
        provider_models: &pm,
        router_settings: &router,
        model_policy: &default_policy,
        agent_id: "pi",
        keypools: None,
        peers: &peers,
        router_active: true,
    });
    let ids: Vec<&str> = entries.iter().map(|e| e.id.as_str()).collect();
    assert_eq!(
        ids,
        vec![
            "claude-sonnet-4",
            "cloud-hk/enabled-remote",
            "enabled-route"
        ],
        "must only include enabled custom routes and enabled direct models (no disabled routes/directs/peers/aliases)"
    );
    let route = resolve_model_entry("enabled-route", &entries).expect("enabled route");
    assert!(route.is_custom_route());
    assert_eq!(route.provider_label, CUSTOM_ROUTE_LABEL);
}

#[test]
fn switching_models_reconciles_thinking_effort_adaptively_and_clears_non_reasoning() {
    let entries = vec![
        ModelPickerEntry {
            id: "gpt-4o".into(),
            display_model: "gpt-4o".into(),
            provider_id: "openai".into(),
            provider_label: "OpenAI".into(),
            native_context: Some(128_000),
            effective_context: Some(128_000),
            context_capped: false,
            reasoning_efforts: vec![],
        },
        ModelPickerEntry {
            id: "claude-sonnet-4-6".into(),
            display_model: "claude-sonnet-4-6".into(),
            provider_id: "anthropic".into(),
            provider_label: "Anthropic".into(),
            native_context: Some(1_000_000),
            effective_context: Some(1_000_000),
            context_capped: false,
            reasoning_efforts: vec!["low".into(), "medium".into(), "high".into(), "max".into()],
        },
        ModelPickerEntry {
            id: "gpt-5".into(),
            display_model: "gpt-5".into(),
            provider_id: "openai".into(),
            provider_label: "OpenAI".into(),
            native_context: Some(400_000),
            effective_context: Some(400_000),
            context_capped: false,
            reasoning_efforts: vec!["low".into(), "medium".into(), "high".into(), "xhigh".into()],
        },
    ];

    let (pol1, mp1) = apply_agent_model_choice(
        "agent-opencode",
        &AgentSyncPolicy::default(),
        &ModelPolicyDto::default(),
        None,
        &entries,
        AgentModelChoice::Model("claude-sonnet-4-6".into()),
    );
    assert!(pol1.sync_models);
    assert_eq!(pol1.default_model.as_deref(), Some("claude-sonnet-4-6"));
    assert_eq!(pol1.reasoning_effort.as_deref(), Some("max"));
    assert_eq!(
        mp1.per_agent_reasoning_effort
            .get("opencode")
            .map(String::as_str),
        Some("max")
    );

    let (pol2, mp2) = apply_agent_model_choice(
        "agent-opencode",
        &pol1,
        &mp1,
        None,
        &entries,
        AgentModelChoice::Model("gpt-5".into()),
    );
    assert!(pol2.sync_models);
    assert_eq!(pol2.default_model.as_deref(), Some("gpt-5"));
    assert_eq!(pol2.reasoning_effort.as_deref(), Some("xhigh"));
    assert_eq!(
        mp2.per_agent_reasoning_effort
            .get("opencode")
            .map(String::as_str),
        Some("xhigh")
    );

    let mut pol_med = pol2.clone();
    pol_med.reasoning_effort = Some("medium".into());
    let (pol3, mp3) = apply_agent_model_choice(
        "agent-opencode",
        &pol_med,
        &mp2,
        None,
        &entries,
        AgentModelChoice::Model("claude-sonnet-4-6".into()),
    );
    assert!(pol3.sync_models);
    assert_eq!(pol3.reasoning_effort.as_deref(), Some("medium"));
    assert_eq!(
        mp3.per_agent_reasoning_effort
            .get("opencode")
            .map(String::as_str),
        Some("medium")
    );

    let (pol4, mp4) = apply_agent_model_choice(
        "agent-opencode",
        &pol3,
        &mp3,
        None,
        &entries,
        AgentModelChoice::Model("gpt-4o".into()),
    );
    assert!(pol4.sync_models);
    assert_eq!(pol4.default_model.as_deref(), Some("gpt-4o"));
    assert_eq!(pol4.reasoning_effort, None);
    assert!(!mp4.per_agent_reasoning_effort.contains_key("opencode"));

    let (pol5, mp5) = apply_agent_model_choice(
        "agent-opencode",
        &pol4,
        &mp4,
        Some("gpt-5"),
        &entries,
        AgentModelChoice::FollowGatewayDefault,
    );
    assert!(pol5.sync_models);
    assert_eq!(pol5.default_model, None);
    assert_eq!(pol5.reasoning_effort.as_deref(), Some("xhigh"));
    assert_eq!(
        mp5.per_agent_reasoning_effort
            .get("opencode")
            .map(String::as_str),
        Some("xhigh")
    );

    let (pol_keep, mp_keep) = apply_agent_model_choice(
        "agent-opencode",
        &pol5,
        &mp5,
        Some("gpt-5"),
        &entries,
        AgentModelChoice::KeepExisting,
    );
    assert!(!pol_keep.sync_models);
    assert_eq!(mp_keep, mp5);

    let (pol_resumed, mp_resumed) = apply_agent_model_choice(
        "agent-opencode",
        &pol_keep,
        &mp_keep,
        Some("gpt-5"),
        &entries,
        AgentModelChoice::Model("claude-sonnet-4-6".into()),
    );
    assert!(pol_resumed.sync_models);
    assert_eq!(
        pol_resumed.default_model.as_deref(),
        Some("claude-sonnet-4-6")
    );
    assert_eq!(pol_resumed.reasoning_effort.as_deref(), Some("max"));
    assert_eq!(
        mp_resumed
            .per_agent_reasoning_effort
            .get("opencode")
            .map(String::as_str),
        Some("max")
    );

    let (pol_follow, _) = apply_agent_model_choice(
        "agent-opencode",
        &pol_keep,
        &mp_keep,
        Some("gpt-5"),
        &entries,
        AgentModelChoice::FollowGatewayDefault,
    );
    assert!(pol_follow.sync_models);
    assert_eq!(pol_follow.default_model, None);
}

#[test]
fn model_picker_meta_line_only_shows_id_and_provider_or_server() {
    let entry_distinct = ModelPickerEntry {
        id: "kiro/claude-opus-5.5".into(),
        display_model: "Claude Opus 5.5".into(),
        provider_id: "kiro".into(),
        provider_label: "Kiro".into(),
        native_context: Some(1_000_000),
        effective_context: Some(512_000),
        context_capped: true,
        reasoning_efforts: vec!["low".into(), "medium".into(), "high".into()],
    };
    let meta = model_option_meta_line(&entry_distinct);
    assert_eq!(meta, "kiro/claude-opus-5.5 · Kiro");
    assert!(!meta.contains("上下文"));
    assert!(!meta.contains("思考强度"));
    assert!(!meta.contains("当前默认"));

    let entry_remote = ModelPickerEntry {
        id: "peer-hk/deepseek-v3".into(),
        display_model: "DeepSeek V3".into(),
        provider_id: "peer:peer-hk".into(),
        provider_label: "远程服务器 peer-hk".into(),
        native_context: Some(200_000),
        effective_context: Some(200_000),
        context_capped: false,
        reasoning_efforts: vec!["high".into()],
    };
    assert_eq!(
        model_option_meta_line(&entry_remote),
        "peer-hk/deepseek-v3 · 远程服务器 peer-hk"
    );

    let entry_same_id = ModelPickerEntry {
        id: "MiniMax-M4".into(),
        display_model: "MiniMax-M4".into(),
        provider_id: "minimax-cn".into(),
        provider_label: "MiniMax (China)".into(),
        native_context: Some(200_000),
        effective_context: Some(200_000),
        context_capped: false,
        reasoning_efforts: vec![],
    };
    assert_eq!(model_option_meta_line(&entry_same_id), "MiniMax (China)");

    assert_eq!(keep_existing_model_label("Pi"), "保持 Pi 的原有模型配置");
    assert_eq!(keep_existing_model_label("agy"), "保持 agy 的原有模型配置");
}

#[test]
fn model_picker_filters_partition_all_custom_routes_and_direct_models() {
    assert_eq!(
        ModelPickerFilter::ALL_TABS,
        [
            (ModelPickerFilter::All, "全部"),
            (ModelPickerFilter::CustomRoutes, "自定义路由"),
            (ModelPickerFilter::DirectModels, "直连模型"),
        ]
    );

    let mut state = AgentDefaultModelSheetState {
        plugin_id: "agent-pi".into(),
        agent_name: "Pi".into(),
        policy: AgentSyncPolicy::default(),
        model_policy: ModelPolicyDto::default(),
        gateway_default: None,
        entries: vec![
            ModelPickerEntry {
                id: "my-coding".into(),
                display_model: "My Coding".into(),
                provider_id: CUSTOM_ROUTE_FILTER_ID.into(),
                provider_label: CUSTOM_ROUTE_LABEL.into(),
                native_context: None,
                effective_context: None,
                context_capped: false,
                reasoning_efforts: vec![],
            },
            ModelPickerEntry {
                id: "anthropic/claude-sonnet-4".into(),
                display_model: "Claude Sonnet 4".into(),
                provider_id: "anthropic".into(),
                provider_label: "Anthropic".into(),
                native_context: None,
                effective_context: None,
                context_capped: false,
                reasoning_efforts: vec![],
            },
            ModelPickerEntry {
                id: "peer-hk/deepseek-v3".into(),
                display_model: "DeepSeek V3".into(),
                provider_id: "peer:peer-hk".into(),
                provider_label: "远程服务器 香港节点".into(),
                native_context: None,
                effective_context: None,
                context_capped: false,
                reasoning_efforts: vec![],
            },
        ],
        source_filter: ModelPickerFilter::All,
        filter: String::new(),
        custom_model: String::new(),
    };

    let all_ids: Vec<&str> = state
        .filtered_entries()
        .into_iter()
        .map(|e| e.id.as_str())
        .collect();
    assert_eq!(
        all_ids,
        vec![
            "my-coding",
            "anthropic/claude-sonnet-4",
            "peer-hk/deepseek-v3"
        ]
    );

    state.source_filter = ModelPickerFilter::CustomRoutes;
    let route_ids: Vec<&str> = state
        .filtered_entries()
        .into_iter()
        .map(|e| e.id.as_str())
        .collect();
    assert_eq!(route_ids, vec!["my-coding"]);

    state.source_filter = ModelPickerFilter::DirectModels;
    let direct_ids: Vec<&str> = state
        .filtered_entries()
        .into_iter()
        .map(|e| e.id.as_str())
        .collect();
    assert_eq!(
        direct_ids,
        vec!["anthropic/claude-sonnet-4", "peer-hk/deepseek-v3"]
    );
}
