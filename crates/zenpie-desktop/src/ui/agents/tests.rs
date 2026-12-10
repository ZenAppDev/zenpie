use std::collections::BTreeSet;
use std::sync::Arc;

use gpui_kit::component::input::{InputEvent, InputState};
use zenpie_api::{
    InferenceModelItem, ModelPolicyDto, ModelProviderOrigin, ProviderModelItem, ProviderModelLimit,
    ProviderModelsEntry, ProviderModelsResponse,
};

use super::model_picker::{
    ModelPickerEntry, apply_agent_model_choice, build_model_picker_entries_with_keypools,
    resolve_model_entry,
};
use super::sheets::AgentDefaultModelSheet;
use super::*;
use crate::agent_sync::AgentSyncPolicy;
use crate::session::LiveAgentRow;

fn build_model_picker_entries(
    detailed_models: &[InferenceModelItem],
    provider_models: &ProviderModelsResponse,
    router_settings: &serde_json::Value,
    model_policy: &ModelPolicyDto,
    agent_id: &str,
) -> Vec<ModelPickerEntry> {
    build_model_picker_entries_with_keypools(
        detailed_models,
        provider_models,
        router_settings,
        model_policy,
        agent_id,
        None,
    )
}

#[core::prelude::v1::test]
fn effort_labels_map_exact_plugin_levels() {
    assert_eq!(effort_display_label("off", false), "off");
    assert_eq!(effort_display_label("none", false), "off");
    assert_eq!(effort_display_label("none", true), "none");
    assert_eq!(effort_display_label("minimal", false), "minimal");
    assert_eq!(effort_display_label("low", false), "low");
    assert_eq!(effort_display_label("medium", false), "medium");
    assert_eq!(effort_display_label("high", false), "high");
    assert_eq!(effort_display_label("xhigh", false), "xhigh");
    assert_eq!(effort_display_label("max", false), "max");
}

#[core::prelude::v1::test]
fn friendly_names_strip_adapter_suffix_and_only_installed_rows_partition() {
    use crate::agent_sync::{AgentPrivateState, AgentRulesSupport};

    assert_eq!(
        friendly_tool_name("agent-opencode", "OpenCode Adapter"),
        "OpenCode"
    );
    assert_eq!(friendly_tool_name("agent-zed", "Zed adapter"), "Zed");
    assert_eq!(
        friendly_tool_name("agent-claude", "Claude Code Adapter"),
        "Claude Code"
    );
    assert_eq!(
        friendly_tool_name("agent-custom", "Cursor Adapter"),
        "Cursor"
    );
    assert_eq!(
        friendly_tool_name("agent-custom", "My Tool adapter"),
        "My Tool"
    );
    assert_eq!(friendly_tool_name("agent-custom", " Adapter"), "custom");

    let make_row = |id: &str, name: &str, active: bool, detected: bool| LiveAgentRow {
        plugin_id: id.into(),
        name: name.into(),
        version: "1.0.0".into(),
        active,
        detected,
        binary_path: detected.then(|| format!("/usr/local/bin/{id}")),
        last_snapshot: None,
        rules_support: AgentRulesSupport::default(),
        private_state: AgentPrivateState::default(),
        policy: AgentSyncPolicy::default(),
    };

    let only_two = vec![
        make_row("agent-pi", "Pi Adapter", true, true),
        make_row("agent-zed", "Zed Adapter", true, true),
    ];
    let (active, inactive) = partition_installed_agent_rows(&only_two);
    assert_eq!(active.len(), 2);
    assert!(inactive.is_empty());

    let mixed = vec![
        make_row("agent-pi", "Pi Adapter", true, true),
        make_row("agent-zed", "Zed Adapter", true, true),
        make_row("agent-claude", "Claude Code Adapter", true, false),
        make_row("agent-codex", "Codex Adapter", true, false),
        make_row("agent-opencode", "OpenCode Adapter", false, true),
    ];
    let (active2, inactive2) = partition_installed_agent_rows(&mixed);
    let active_ids: Vec<&str> = active2.iter().map(|r| r.plugin_id.as_str()).collect();
    let inactive_ids: Vec<&str> = inactive2.iter().map(|r| r.plugin_id.as_str()).collect();
    assert_eq!(active_ids, vec!["agent-pi", "agent-zed"]);
    assert_eq!(
        inactive_ids,
        vec!["agent-claude", "agent-codex", "agent-opencode"]
    );

    let (active0, inactive0) = partition_installed_agent_rows(&[]);
    assert!(active0.is_empty());
    assert!(inactive0.is_empty());
}

#[core::prelude::v1::test]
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
        Some("claude-sonnet-4-6".into()),
    );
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
        Some("gpt-5".into()),
    );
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
        Some("claude-sonnet-4-6".into()),
    );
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
        Some("gpt-4o".into()),
    );
    assert_eq!(pol4.default_model.as_deref(), Some("gpt-4o"));
    assert_eq!(pol4.reasoning_effort, None);
    assert!(!mp4.per_agent_reasoning_effort.contains_key("opencode"));

    let (pol5, mp5) =
        apply_agent_model_choice("agent-opencode", &pol4, &mp4, Some("gpt-5"), &entries, None);
    assert_eq!(pol5.default_model, None);
    assert_eq!(pol5.reasoning_effort.as_deref(), Some("xhigh"));
    assert_eq!(
        mp5.per_agent_reasoning_effort
            .get("opencode")
            .map(String::as_str),
        Some("xhigh")
    );
}

#[core::prelude::v1::test]
fn context_formatter_handles_power_of_two_and_decimal() {
    assert_eq!(format_context_tokens(524_288), "512K");
    assert_eq!(format_context_tokens(200_000), "200K");
    assert_eq!(format_context_tokens(1_048_576), "1M");
    assert_eq!(format_context_tokens(1_000_000), "1M");
}

#[core::prelude::v1::test]
fn model_picker_disambiguates_duplicate_providers_and_caps_context() {
    let pm = ProviderModelsResponse {
        providers: vec![
            ProviderModelsEntry {
                plugin_id: "provider-std".into(),
                provider_id: "anthropic".into(),
                label: "Anthropic".into(),
                models: vec![ProviderModelItem {
                    id: "claude-sonnet-4".into(),
                    enabled: true,
                    limit: Some(ProviderModelLimit {
                        context: Some(1_000_000),
                        output: Some(64_000),
                    }),
                    reasoning_efforts: vec!["low".into(), "medium".into(), "high".into()],
                    ..ProviderModelItem::default()
                }],
                ..ProviderModelsEntry::default()
            },
            ProviderModelsEntry {
                plugin_id: "provider-zenmux".into(),
                provider_id: "zenmux".into(),
                label: "ZenMux Builder".into(),
                models: vec![ProviderModelItem {
                    id: "claude-sonnet-4".into(),
                    enabled: true,
                    limit: Some(ProviderModelLimit {
                        context: Some(200_000),
                        output: Some(32_000),
                    }),
                    reasoning_efforts: vec![],
                    ..ProviderModelItem::default()
                }],
                ..ProviderModelsEntry::default()
            },
        ],
        ..ProviderModelsResponse::default()
    };
    let detailed = vec![InferenceModelItem {
        id: "claude-sonnet-4".into(),
        providers: vec![ModelProviderOrigin {
            plugin: "provider-std".into(),
            provider: "anthropic".into(),
            label: "Anthropic".into(),
        }],
        reasoning_efforts: vec!["low".into(), "medium".into(), "high".into()],
        limit: Some(ProviderModelLimit {
            context: Some(1_000_000),
            output: Some(64_000),
        }),
        ..InferenceModelItem::default()
    }];
    let policy = ModelPolicyDto {
        global_max_context_tokens: Some(524_288),
        ..ModelPolicyDto::default()
    };

    let entries =
        build_model_picker_entries(&detailed, &pm, &serde_json::json!({}), &policy, "claude");
    let anthropic = entries
        .iter()
        .find(|e| e.id == "anthropic/claude-sonnet-4")
        .expect("qualified anthropic entry");
    assert_eq!(anthropic.provider_label, "Anthropic");
    assert_eq!(anthropic.effective_context, Some(524_288));
    assert!(anthropic.context_capped);
    assert_eq!(anthropic.reasoning_efforts.len(), 3);

    let zenmux = entries
        .iter()
        .find(|e| e.id == "zenmux/claude-sonnet-4")
        .expect("qualified zenmux entry");
    assert_eq!(zenmux.provider_label, "ZenMux Builder");
    assert_eq!(zenmux.effective_context, Some(200_000));
    assert!(!zenmux.context_capped);
    assert!(zenmux.reasoning_efforts.is_empty());
    assert_eq!(entries.len(), 2);
}

#[core::prelude::v1::test]
fn model_picker_hides_disabled_vendors_and_never_duplicates_single_provider_glm() {
    use zenpie_api::{PoolKeyStatus, PoolStatus, ProviderModelFetchStatus};

    let keypools = vec![
        PoolStatus {
            plugin: "provider-glm".into(),
            pool: "glm-bigmodel-coding".into(),
            strategy: "round_robin".into(),
            keys: vec![PoolKeyStatus {
                id: 1,
                health: "healthy".into(),
                ..Default::default()
            }],
        },
        PoolStatus {
            plugin: "provider-minimax".into(),
            pool: "minimax-cn".into(),
            strategy: "round_robin".into(),
            keys: vec![PoolKeyStatus {
                id: 1,
                health: "healthy".into(),
                ..Default::default()
            }],
        },
        PoolStatus {
            plugin: "provider-zenmux".into(),
            pool: "zenmux-builder".into(),
            strategy: "round_robin".into(),
            keys: vec![PoolKeyStatus {
                id: 1,
                health: "healthy".into(),
                ..Default::default()
            }],
        },
    ];

    let pm = ProviderModelsResponse {
        providers: vec![
            ProviderModelsEntry {
                plugin_id: "provider-glm".into(),
                provider_id: "glm-bigmodel".into(),
                label: "Zhipu GLM Pay As You Go (CN · BigModel)".into(),
                pool: "glm-bigmodel".into(),
                status: ProviderModelFetchStatus::Ok,
                models: vec![ProviderModelItem {
                    id: "glm-5.4".into(),
                    enabled: true,
                    ..Default::default()
                }],
                ..Default::default()
            },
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
                        limit: Some(ProviderModelLimit {
                            context: Some(1_048_576),
                            output: Some(64_000),
                        }),
                        reasoning_efforts: vec!["low".into(), "medium".into(), "high".into()],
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
                plugin_id: "provider-minimax".into(),
                provider_id: "minimax-cn".into(),
                label: "MiniMax (China)".into(),
                pool: "minimax-cn".into(),
                selection_mode: "allowlist".into(),
                models: vec![ProviderModelItem {
                    id: "MiniMax-M4".into(),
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
                        id: "atria-asi/model-x".into(),
                        enabled: false,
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
                    ProviderModelItem {
                        id: "qwen/qwen3-coder".into(),
                        enabled: false,
                        ..Default::default()
                    },
                ],
                ..Default::default()
            },
        ],
        ..Default::default()
    };

    let detailed = vec![
        InferenceModelItem {
            id: "glm-5.4".into(),
            providers: vec![ModelProviderOrigin {
                plugin: "provider-glm".into(),
                provider: "glm-bigmodel-coding".into(),
                label: "Zhipu GLM Coding Plan (CN · BigModel)".into(),
            }],
            reasoning_efforts: vec!["low".into(), "medium".into(), "high".into()],
            ..Default::default()
        },
        InferenceModelItem {
            id: "glm-bigmodel-coding/glm-5.4".into(),
            providers: vec![ModelProviderOrigin {
                plugin: "provider-glm".into(),
                provider: "glm-bigmodel-coding".into(),
                label: "Zhipu GLM Coding Plan (CN · BigModel)".into(),
            }],
            reasoning_efforts: vec!["low".into(), "medium".into(), "high".into()],
            ..Default::default()
        },
        InferenceModelItem {
            id: "MiniMax-M4".into(),
            providers: vec![ModelProviderOrigin {
                plugin: "provider-minimax".into(),
                provider: "minimax-cn".into(),
                label: "MiniMax (China)".into(),
            }],
            ..Default::default()
        },
        InferenceModelItem {
            id: "anthropic/claude-sonnet-4".into(),
            providers: vec![ModelProviderOrigin {
                plugin: "provider-zenmux".into(),
                provider: "zenmux-builder".into(),
                label: "ZenMux Builder Plan".into(),
            }],
            ..Default::default()
        },
    ];

    let router_settings = serde_json::json!({
        "default_route": "MiniMax-M4",
        "routes": [
            {"name": "glm-5.4", "candidates": [{"plugin": "provider-glm", "provider": "glm-bigmodel", "model": "glm-5.4"}]},
            {"name": "glm-4.5", "candidates": [{"plugin": "provider-glm", "provider": "glm-bigmodel-coding", "model": "glm-4.5"}]},
            {"name": "atria-asi/model-x", "candidates": [{"plugin": "provider-zenmux", "provider": "zenmux-builder", "model": "atria-asi/model-x"}]},
            {"name": "baidu/ernie-x1", "candidates": [{"plugin": "provider-zenmux", "provider": "zenmux-builder", "model": "baidu/ernie-x1"}]},
            {"name": "deepseek/deepseek-r1", "candidates": [{"plugin": "provider-zenmux", "provider": "zenmux-builder", "model": "deepseek/deepseek-r1"}]},
            {"name": "qwen/qwen3-coder", "candidates": [{"plugin": "provider-zenmux", "provider": "zenmux-builder", "model": "qwen/qwen3-coder"}]}
        ]
    });

    let entries = build_model_picker_entries_with_keypools(
        &detailed,
        &pm,
        &router_settings,
        &ModelPolicyDto::default(),
        "zed",
        Some(&keypools),
    );

    let ids: Vec<&str> = entries.iter().map(|e| e.id.as_str()).collect();
    assert_eq!(
        ids,
        vec!["glm-5.4", "MiniMax-M4", "anthropic/claude-sonnet-4"],
        "ONLY enabled models from configured providers may appear, with zero bare+prefixed duplicates"
    );

    let provider_ids: BTreeSet<&str> = entries
        .iter()
        .filter(|e| !e.provider_id.is_empty())
        .map(|e| e.provider_id.as_str())
        .collect();
    assert_eq!(
        provider_ids,
        BTreeSet::from(["glm-bigmodel-coding", "minimax-cn", "zenmux-builder"])
    );
    assert!(!provider_ids.contains("anthropic"));
    assert!(!provider_ids.contains("baidu"));
    assert!(!provider_ids.contains("deepseek"));
    assert!(!provider_ids.contains("qwen"));
    assert!(!provider_ids.contains("glm-bigmodel"));

    let resolved =
        resolve_model_entry("glm-bigmodel-coding/glm-5.4", &entries).expect("resolved glm");
    assert_eq!(resolved.id, "glm-5.4");
    assert_eq!(resolved.reasoning_efforts.len(), 3);
    assert!(resolved.matches_model_id("glm-bigmodel-coding/glm-5.4"));
}

#[core::prelude::v1::test]
fn agent_row_columns_align_model_and_effort_pills_identically_across_rows() {
    let normal = AgentRowColumns::compute(false, true);
    assert!(normal.show_effort_col);
    assert_eq!(normal.name_w, AgentRowColumns::NORMAL_NAME_W);
    assert_eq!(normal.model_w, AgentRowColumns::NORMAL_MODEL_W);
    assert_eq!(normal.effort_w, AgentRowColumns::NORMAL_EFFORT_W);
    assert_eq!(normal.context_w, AgentRowColumns::NORMAL_CONTEXT_W);
    assert_eq!(normal.model_col_x(), 126.0);
    assert_eq!(normal.effort_col_x(), 338.0);
    assert_eq!(normal.context_col_x(), 500.0);
    assert!(normal.effort_w >= 152.0);
    assert!(normal.context_col_x() + normal.context_w + 180.0 <= 796.0);

    let no_effort = AgentRowColumns::compute(false, false);
    assert!(!no_effort.show_effort_col);
    assert_eq!(no_effort.effort_w, 0.0);
    assert_eq!(no_effort.context_col_x(), 338.0);

    let drawer = AgentRowColumns::compute(true, true);
    assert!(drawer.show_effort_col);
    assert!(drawer.model_w < normal.model_w);
    assert!(drawer.effort_col_x() < normal.effort_col_x());
    assert!(drawer.context_col_x() < normal.context_col_x());
}

#[core::prelude::v1::test]
fn model_picker_never_steals_reasoning_efforts_across_providers() {
    let pm = ProviderModelsResponse {
        providers: vec![
            ProviderModelsEntry {
                plugin_id: "provider-std".into(),
                provider_id: "anthropic".into(),
                label: "Anthropic".into(),
                models: vec![ProviderModelItem {
                    id: "claude-sonnet-4".into(),
                    enabled: true,
                    reasoning_efforts: vec!["low".into(), "medium".into(), "high".into()],
                    ..ProviderModelItem::default()
                }],
                ..ProviderModelsEntry::default()
            },
            ProviderModelsEntry {
                plugin_id: "provider-zenmux".into(),
                provider_id: "zenmux".into(),
                label: "ZenMux".into(),
                models: vec![ProviderModelItem {
                    id: "claude-sonnet-4".into(),
                    enabled: true,
                    reasoning_efforts: vec![],
                    ..ProviderModelItem::default()
                }],
                ..ProviderModelsEntry::default()
            },
        ],
        ..ProviderModelsResponse::default()
    };
    let detailed = vec![
        InferenceModelItem {
            id: "anthropic/claude-sonnet-4".into(),
            providers: vec![ModelProviderOrigin {
                plugin: "provider-std".into(),
                provider: "anthropic".into(),
                label: "Anthropic".into(),
            }],
            reasoning_efforts: vec!["low".into(), "medium".into(), "high".into()],
            ..InferenceModelItem::default()
        },
        InferenceModelItem {
            id: "zenmux/claude-sonnet-4".into(),
            providers: vec![ModelProviderOrigin {
                plugin: "provider-zenmux".into(),
                provider: "zenmux".into(),
                label: "ZenMux".into(),
            }],
            reasoning_efforts: vec![],
            ..InferenceModelItem::default()
        },
    ];

    let entries = build_model_picker_entries(
        &detailed,
        &pm,
        &serde_json::json!({}),
        &ModelPolicyDto::default(),
        "opencode",
    );
    let zenmux = entries
        .iter()
        .find(|e| e.id == "zenmux/claude-sonnet-4")
        .expect("zenmux entry");
    assert!(
        zenmux.reasoning_efforts.is_empty(),
        "provider with empty reasoning_efforts must not borrow efforts from another provider"
    );
}

#[core::prelude::v1::test]
fn model_picker_excludes_pure_passthrough_models_while_preserving_mixed_chat_models() {
    let pm = ProviderModelsResponse {
        providers: vec![ProviderModelsEntry {
            plugin_id: "provider-zenmux".into(),
            provider_id: "zenmux".into(),
            label: "ZenMux".into(),
            models: vec![
                ProviderModelItem {
                    id: "claude-sonnet-4".into(),
                    protocols: vec!["anthropic".into()],
                    enabled: true,
                    ..ProviderModelItem::default()
                },
                ProviderModelItem {
                    id: "omni-chat-embed".into(),
                    protocols: vec!["openai_chat".into(), "embeddings".into()],
                    enabled: true,
                    ..ProviderModelItem::default()
                },
                ProviderModelItem {
                    id: "text-embedding-3-large".into(),
                    protocols: vec!["embeddings".into()],
                    enabled: true,
                    ..ProviderModelItem::default()
                },
            ],
            ..ProviderModelsEntry::default()
        }],
        ..ProviderModelsResponse::default()
    };
    let detailed = vec![
        InferenceModelItem {
            id: "claude-sonnet-4".into(),
            protocols: vec!["anthropic".into()],
            providers: vec![ModelProviderOrigin {
                plugin: "provider-zenmux".into(),
                provider: "zenmux".into(),
                label: "ZenMux".into(),
            }],
            ..InferenceModelItem::default()
        },
        InferenceModelItem {
            id: "omni-chat-embed".into(),
            protocols: vec!["openai_chat".into(), "embeddings".into()],
            providers: vec![ModelProviderOrigin {
                plugin: "provider-zenmux".into(),
                provider: "zenmux".into(),
                label: "ZenMux".into(),
            }],
            ..InferenceModelItem::default()
        },
        InferenceModelItem {
            id: "text-embedding-3-large".into(),
            protocols: vec!["embeddings".into()],
            providers: vec![ModelProviderOrigin {
                plugin: "provider-zenmux".into(),
                provider: "zenmux".into(),
                label: "ZenMux".into(),
            }],
            ..InferenceModelItem::default()
        },
        InferenceModelItem {
            id: "peer-gpu/bge-reranker-v2".into(),
            owned_by: "peer:peer-gpu".into(),
            protocols: vec!["rerank".into()],
            ..InferenceModelItem::default()
        },
    ];

    let entries = build_model_picker_entries(
        &detailed,
        &pm,
        &serde_json::json!({}),
        &ModelPolicyDto::default(),
        "opencode",
    );
    let ids: Vec<&str> = entries.iter().map(|e| e.id.as_str()).collect();
    assert_eq!(ids, vec!["claude-sonnet-4", "omni-chat-embed"]);
}

#[core::prelude::v1::test]
fn agent_model_sheet_scrolls_smoothly_with_200_models() {
    gpui_kit::run_test(
        1,
        &[0],
        1,
        &mut |dispatcher, _seed| {
            let exec = Arc::new(dispatcher.clone());
            let mut cx = TestAppContext::build(dispatcher.clone(), None);
            let cx = &mut cx;
            cx.update(gpui_kit::component::init);

            let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
            let entries: Vec<ModelPickerEntry> = (0..200)
                .map(|idx| ModelPickerEntry {
                    id: format!("zenmux/model-{idx:03}"),
                    display_model: format!("model-{idx:03}"),
                    provider_id: "zenmux-builder".into(),
                    provider_label: "ZenMux Builder".into(),
                    native_context: Some(200_000),
                    effective_context: Some(200_000),
                    context_capped: false,
                    reasoning_efforts: if idx % 2 == 0 {
                        vec!["low".into(), "medium".into(), "high".into()]
                    } else {
                        vec![]
                    },
                })
                .collect();

            let (_, cx) = cx.add_window_view(|window, cx| {
                let filter = cx.new(|cx| InputState::new(window, cx));
                let custom_model = cx.new(|cx| InputState::new(window, cx));
                let filter_sub =
                    cx.subscribe_in(&filter, window, |_, _, event: &InputEvent, _, cx| {
                        if matches!(event, InputEvent::Change) {
                            cx.notify();
                        }
                    });
                AgentDefaultModelSheet {
                    tx,
                    plugin_id: "agent-opencode".into(),
                    agent_name: "OpenCode".into(),
                    policy: AgentSyncPolicy::default(),
                    model_policy: ModelPolicyDto::default(),
                    gateway_default: Some("zenmux/model-000".into()),
                    entries,
                    selected_provider: None,
                    filter,
                    custom_model,
                    reduce_motion: true,
                    _filter_sub: filter_sub,
                }
            });
            let cx: &mut VisualTestContext = cx;
            let draw = |cx: &mut VisualTestContext| {
                cx.run_until_parked();
                cx.update(|window, cx| {
                    _ = window.draw(cx);
                });
            };
            draw(cx);

            let first = cx
                .debug_bounds("agent-model-opt-0")
                .expect("agent-model-opt-0 rendered");
            assert!(
                f32::from(first.size.height) >= 24.0,
                "row height must not collapse under flex shrink: {:?}",
                first.size.height
            );
            let y0 = first.origin.y;
            let scroll_pt = point(first.origin.x + px(40.), first.origin.y + px(10.));
            cx.simulate_event(ScrollEvent {
                position: scroll_pt,
                delta: ScrollDelta::Pixels(point(px(0.), px(-240.))),
                ..Default::default()
            });
            draw(cx);

            let moved = cx
                .debug_bounds("agent-model-opt-0")
                .map(|b| b.origin.y)
                .unwrap_or(y0);
            assert!(
                moved < y0,
                "200-model agent picker list must scroll upward: y0={y0:?}, moved={moved:?}"
            );
            drop(exec);
        },
        None,
    );
}
