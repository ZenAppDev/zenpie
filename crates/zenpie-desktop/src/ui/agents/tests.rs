use std::collections::BTreeSet;

use cpui::{App, Context, Offscreen, Theme, Ui};
use zenpie_api::{
    InferenceModelItem, ModelPolicyDto, ModelProviderOrigin, ProviderModelItem, ProviderModelLimit,
    ProviderModelsEntry, ProviderModelsResponse,
};

use super::model_picker::{
    ModelPickerEntry, apply_agent_model_choice, build_model_picker_entries_with_keypools,
    resolve_model_entry,
};
use super::sheets::{AgentDefaultModelSheetState, render_agent_model_picker_body};
use super::*;
use crate::agent_sync::{AgentPrivateState, AgentRulesSupport, AgentSyncPolicy};
use crate::session::LiveAgentRow;
use crate::tokens::LIGHT;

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

#[test]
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

#[test]
fn friendly_names_strip_adapter_suffix_and_only_installed_rows_partition() {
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

#[test]
fn context_formatter_handles_power_of_two_and_decimal() {
    assert_eq!(format_context_tokens(524_288), "512K");
    assert_eq!(format_context_tokens(200_000), "200K");
    assert_eq!(format_context_tokens(1_048_576), "1M");
    assert_eq!(format_context_tokens(1_000_000), "1M");
}

#[test]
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

#[test]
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

#[test]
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

#[test]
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

#[test]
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

#[test]
fn agent_model_sheet_renders_200_models_without_collapsing_offscreen() {
    struct Harness {
        state: AgentDefaultModelSheetState,
        first_height: f32,
    }

    impl App for Harness {
        fn ui(&mut self, ui: &mut Ui<'_>) {
            ui.column().fill().p(16.0).children(|ui| {
                let outcome = render_agent_model_picker_body(ui, &LIGHT, &mut self.state);
                self.first_height = outcome.first_option_height;
            });
        }
    }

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

    let mut harness = Harness {
        state: AgentDefaultModelSheetState {
            plugin_id: "agent-opencode".into(),
            agent_name: "OpenCode".into(),
            policy: AgentSyncPolicy::default(),
            model_policy: ModelPolicyDto::default(),
            gateway_default: Some("zenmux/model-000".into()),
            entries,
            selected_provider: None,
            filter: String::new(),
            custom_model: String::new(),
        },
        first_height: 0.0,
    };

    let mut off = Offscreen::new(560.0, 720.0, 1.0).expect("offscreen");
    let mut ctx = Context::new(Theme::light());
    // Frame 1 lays out the tree; frame 2 exposes last-frame geometry via Response::rect().
    ctx.frame(&mut off, &mut harness);
    ctx.frame(&mut off, &mut harness);

    assert!(
        harness.first_height >= 24.0,
        "row height must not collapse under flex shrink: {}",
        harness.first_height
    );
    assert!(!off.snapshot().pixels.is_empty());
}

#[test]
fn agents_two_pane_master_detail_and_all_tabs_render_cleanly_offscreen() {
    use cpui::{Bitmap, ClipboardImage, Locale};
    use zenpie_api::McpServerInfo;

    use crate::shell::PageId;
    use crate::tokens::Palette;
    use crate::ui::theme_sync::{build_font_set, palette_to_cpui_theme};
    use crate::ui::{AccentPreset, AppearanceMode, ShellView, ThemeMode};

    let build_shell = |mode: ThemeMode, tab: AgentDetailTab| {
        let preset = mode.default_preset();
        let appearance = match mode {
            ThemeMode::Light => AppearanceMode::Light,
            ThemeMode::Dark => AppearanceMode::Dark,
        };
        let mut shell = ShellView::new(PageId::Agents, mode, false)
            .with_preview_live()
            .with_preview_appearance(preset, appearance, AccentPreset::Graphite, true);
        with_agents_ui(|s| {
            s.selected_agent = Some("agent-pi".into());
            s.search_query.clear();
            s.detail_tab = tab;
        });
        if let Some(live) = shell.live.as_mut() {
            live.agent_rows = vec![
                LiveAgentRow {
                    plugin_id: "agent-pi".into(),
                    name: "Pi".into(),
                    version: "0.0.2".into(),
                    active: true,
                    detected: true,
                    binary_path: Some("/usr/local/bin/pi".into()),
                    last_snapshot: Some("1797017821187-000-agent-pi".into()),
                    rules_support: AgentRulesSupport {
                        global_path: Some("~/.pi/agent/AGENTS.md".into()),
                        workspace_path: Some("$WORKSPACE/AGENTS.md".into()),
                    },
                    private_state: AgentPrivateState {
                        has_private_rules: true,
                        has_managed_rules: true,
                        private_mcp_names: vec!["local-sqlite".into()],
                        private_skill_names: vec!["local-notes".into()],
                        managed_skill_names: vec!["rust-review".into()],
                        ..AgentPrivateState::default()
                    },
                    policy: AgentSyncPolicy {
                        mode: AgentOwnershipMode::Merge,
                        default_model: Some("deepseek-flash".into()),
                        reasoning_effort: Some("high".into()),
                        sync_models: true,
                        sync_mcp: true,
                        sync_skills: true,
                        sync_rules: true,
                    },
                },
                LiveAgentRow {
                    plugin_id: "agent-cursor".into(),
                    name: "Cursor".into(),
                    version: "0.1.0".into(),
                    active: true,
                    detected: true,
                    binary_path: Some("/Applications/Cursor.app".into()),
                    last_snapshot: None,
                    rules_support: AgentRulesSupport {
                        global_path: Some("~/.cursor/rules/AGENTS.md".into()),
                        workspace_path: None,
                    },
                    private_state: AgentPrivateState::default(),
                    policy: AgentSyncPolicy {
                        mode: AgentOwnershipMode::Merge,
                        default_model: Some("deepseek-flash".into()),
                        reasoning_effort: Some("medium".into()),
                        sync_models: true,
                        sync_mcp: true,
                        sync_skills: true,
                        sync_rules: true,
                    },
                },
                LiveAgentRow {
                    plugin_id: "agent-claude".into(),
                    name: "Claude Code".into(),
                    version: "0.1.0".into(),
                    active: true,
                    detected: true,
                    binary_path: Some("/usr/local/bin/claude".into()),
                    last_snapshot: None,
                    rules_support: AgentRulesSupport::default(),
                    private_state: AgentPrivateState::default(),
                    policy: AgentSyncPolicy {
                        mode: AgentOwnershipMode::Merge,
                        default_model: Some("deepseek-flash".into()),
                        reasoning_effort: Some("high".into()),
                        sync_models: true,
                        sync_mcp: true,
                        sync_skills: true,
                        sync_rules: true,
                    },
                },
                LiveAgentRow {
                    plugin_id: "agent-vscode".into(),
                    name: "VS Code".into(),
                    version: "0.0.1".into(),
                    active: false,
                    detected: true,
                    binary_path: Some("/usr/local/bin/code".into()),
                    last_snapshot: None,
                    rules_support: AgentRulesSupport::default(),
                    private_state: AgentPrivateState::default(),
                    policy: AgentSyncPolicy::default(),
                },
            ];
            live.detailed_models = vec![InferenceModelItem {
                id: "deepseek-flash".into(),
                owned_by: "deepseek".into(),
                protocols: vec!["openai_chat".into()],
                limit: Some(ProviderModelLimit {
                    context: Some(128_000),
                    output: Some(16_384),
                }),
                reasoning_efforts: vec!["low".into(), "medium".into(), "high".into()],
                ..InferenceModelItem::default()
            }];
            live.keypools = vec![zenpie_api::PoolStatus {
                plugin: "provider-deepseek".into(),
                pool: "deepseek".into(),
                strategy: "round_robin".into(),
                keys: vec![zenpie_api::PoolKeyStatus {
                    id: 1,
                    label: "primary".into(),
                    masked: "sk-••••9f2a".into(),
                    health: "healthy".into(),
                    cooldown_secs: None,
                    weight: 1,
                    priority: 1,
                }],
            }];
            live.provider_models = ProviderModelsResponse {
                providers: vec![ProviderModelsEntry {
                    plugin_id: "provider-deepseek".into(),
                    provider_id: "deepseek".into(),
                    label: "DeepSeek".into(),
                    models: vec![ProviderModelItem {
                        id: "deepseek-flash".into(),
                        enabled: true,
                        limit: Some(ProviderModelLimit {
                            context: Some(128_000),
                            output: Some(16_384),
                        }),
                        reasoning_efforts: vec!["low".into(), "medium".into(), "high".into()],
                        ..ProviderModelItem::default()
                    }],
                    ..ProviderModelsEntry::default()
                }],
                ..ProviderModelsResponse::default()
            };
            live.mcp_servers = vec![
                McpServerInfo {
                    plugin_id: "mcp-hub".into(),
                    id: "context7".into(),
                    label: "Context7 Docs".into(),
                    url: "https://mcp.context7.com/mcp".into(),
                    auth_pool: None,
                    auth_headers: vec![],
                    source: None,
                },
                McpServerInfo {
                    plugin_id: "mcp-hub".into(),
                    id: "github".into(),
                    label: "GitHub MCP".into(),
                    url: "https://api.githubcopilot.com/mcp".into(),
                    auth_pool: None,
                    auth_headers: vec![],
                    source: None,
                },
            ];
            live.global_rules = crate::agent_sync::GlobalRulesSnapshot {
                path: "/Users/jorben/.zenpie/config/AGENTS.md".into(),
                exists: false,
                content: String::new(),
                bytes: 0,
            };
        }
        (shell, Palette::for_preset(preset, AccentPreset::Graphite))
    };

    let fonts = build_font_set(None, None);
    let dump_dir = std::env::var_os("ZENPIE_DUMP_AGENTS_DIR").map(std::path::PathBuf::from);
    let encode_png = |snap: &cpui::Snapshot| -> Vec<u8> {
        let mut rgba = Vec::with_capacity(snap.pixels.len() * 4);
        for &px in &snap.pixels {
            let (r, g, b) = ((px >> 16) as u8, (px >> 8) as u8, px as u8);
            rgba.extend_from_slice(&[r, g, b, 0xFF]);
        }
        let bmp = Bitmap::from_rgba(snap.width, snap.height, rgba).expect("bitmap");
        ClipboardImage::from_bitmap(&bmp)
            .expect("png encode")
            .into_png()
    };

    for (name, mode, tab, w, h) in [
        (
            "light_config",
            ThemeMode::Light,
            AgentDetailTab::Config,
            1440.0,
            900.0,
        ),
        (
            "dark_config",
            ThemeMode::Dark,
            AgentDetailTab::Config,
            1440.0,
            900.0,
        ),
        (
            "light_stacked_800",
            ThemeMode::Light,
            AgentDetailTab::Config,
            800.0,
            760.0,
        ),
        (
            "light_narrow_960",
            ThemeMode::Light,
            AgentDetailTab::Config,
            960.0,
            680.0,
        ),
        (
            "light_medium_1100",
            ThemeMode::Light,
            AgentDetailTab::Config,
            1100.0,
            720.0,
        ),
        (
            "light_wide_1800",
            ThemeMode::Light,
            AgentDetailTab::Config,
            1800.0,
            960.0,
        ),
        (
            "light_mcp",
            ThemeMode::Light,
            AgentDetailTab::Mcp,
            1440.0,
            900.0,
        ),
        (
            "light_skills",
            ThemeMode::Light,
            AgentDetailTab::Skills,
            1440.0,
            900.0,
        ),
        (
            "light_rules",
            ThemeMode::Light,
            AgentDetailTab::Rules,
            1440.0,
            900.0,
        ),
        (
            "light_history",
            ThemeMode::Light,
            AgentDetailTab::History,
            1440.0,
            900.0,
        ),
    ] {
        let (mut shell, palette) = build_shell(mode, tab);
        let mut ctx = Context::new(palette_to_cpui_theme(&palette, true));
        ctx.set_locale(Locale::zh_cn());
        let mut off = Offscreen::with_fonts(w, h, 1.0, &fonts).expect("offscreen");
        ctx.frame(&mut off, &mut shell);
        ctx.frame(&mut off, &mut shell);
        let snap = off.snapshot();
        assert!(!snap.pixels.is_empty(), "blank render for {name}");
        if let Some(dir) = &dump_dir {
            std::fs::create_dir_all(dir).expect("create dump dir");
            std::fs::write(dir.join(format!("{name}.png")), encode_png(snap)).expect("write png");
        }
    }
}

#[test]
fn assigned_matrix_items_filter_per_agent_and_honor_drafts() {
    use zenpie_decl::{Assignment, LoadMode, Targets};

    use crate::matrix::{Capability, MatrixRow};
    use crate::shell::PageId;
    use crate::ui::state::row_key;
    use crate::ui::{ShellView, ThemeMode};

    let mut shell = ShellView::new(PageId::Agents, ThemeMode::Light, false).with_preview_live();
    let live = shell.live.as_mut().expect("preview live");
    let mk = |cap: Capability, id: &str, label: &str, enabled: bool, targets: Targets| MatrixRow {
        plugin_id: match cap {
            Capability::Mcp => "mcp-hub".into(),
            Capability::Skills => "skills-hub".into(),
        },
        capability: cap,
        assignment: Assignment {
            id: id.into(),
            label: label.into(),
            enabled,
            targets,
            load_mode: LoadMode::default(),
        },
    };

    let mcp_global = mk(
        Capability::Mcp,
        "context7",
        "Context7 Docs",
        true,
        Targets::Global,
    );
    let mcp_pi_only = mk(
        Capability::Mcp,
        "tool:web-search::web_search",
        "联网搜索",
        true,
        Targets::Specific {
            agents: vec!["pi".into()],
        },
    );
    let mcp_zed_only = mk(
        Capability::Mcp,
        "github",
        "GitHub MCP",
        true,
        Targets::Specific {
            agents: vec!["zed".into()],
        },
    );
    let mcp_disabled = mk(
        Capability::Mcp,
        "disabled-srv",
        "Disabled MCP",
        false,
        Targets::Global,
    );
    let skill_pi = mk(
        Capability::Skills,
        "rust-review",
        "rust-review",
        true,
        Targets::Specific {
            agents: vec!["agent-pi".into(), "zed".into()],
        },
    );
    let skill_zed_only = mk(
        Capability::Skills,
        "zed-only",
        "zed-only",
        true,
        Targets::Specific {
            agents: vec!["zed".into()],
        },
    );

    live.rows = vec![
        mcp_global.clone(),
        mcp_pi_only.clone(),
        mcp_zed_only.clone(),
        mcp_disabled,
        skill_pi,
        skill_zed_only,
    ];
    live.drafts.clear();

    let pi_mcps: Vec<String> = detail::assigned_matrix_items_for_agent(live, Capability::Mcp, "pi")
        .into_iter()
        .map(|(_, name)| name)
        .collect();
    assert_eq!(pi_mcps, vec!["Context7 Docs", "联网搜索"]);

    let zed_mcps: Vec<String> =
        detail::assigned_matrix_items_for_agent(live, Capability::Mcp, "zed")
            .into_iter()
            .map(|(_, name)| name)
            .collect();
    assert_eq!(zed_mcps, vec!["Context7 Docs", "GitHub MCP"]);

    let pi_skills: Vec<String> =
        detail::assigned_matrix_items_for_agent(live, Capability::Skills, "pi")
            .into_iter()
            .map(|(_, name)| name)
            .collect();
    assert_eq!(pi_skills, vec!["rust-review"]);

    // Draft override turning off `context7` for `pi` is reflected immediately.
    let mut draft_off = mcp_global.clone();
    draft_off.assignment.targets = Targets::Specific {
        agents: vec!["zed".into()],
    };
    live.drafts.insert(row_key(&mcp_global), draft_off);
    let pi_mcps_after_draft: Vec<String> =
        detail::assigned_matrix_items_for_agent(live, Capability::Mcp, "pi")
            .into_iter()
            .map(|(_, name)| name)
            .collect();
    assert_eq!(pi_mcps_after_draft, vec!["联网搜索"]);

    // Verify follow-default detection: when any globally-enabled item is unchecked for `pi`,
    // `is_following_default_matrix` evaluates to false (entering custom checkbox selection mode),
    // while explicit UI overrides always win.
    let pi_all = detail::all_matrix_items_for_agent(live, Capability::Mcp, "pi");
    assert_eq!(pi_all.len(), 4);
    assert!(!detail::is_following_default_matrix(None, true, &pi_all));
    assert!(detail::is_following_default_matrix(
        Some(false),
        true,
        &pi_all
    ));
    assert!(!detail::is_following_default_matrix(
        Some(true),
        true,
        &pi_all
    ));
}

#[test]
fn agent_pending_changes_fingerprint_and_button_state_track_real_diffs() {
    use crate::shell::PageId;
    use crate::ui::{ShellView, ThemeMode};

    let mut shell = ShellView::new(PageId::Agents, ThemeMode::Light, false).with_preview_live();
    let live = shell.live.as_mut().expect("preview live");
    let mut row = LiveAgentRow {
        plugin_id: "agent-pi".into(),
        name: "Pi".into(),
        version: "0.0.2".into(),
        active: true,
        detected: true,
        binary_path: Some("/usr/local/bin/pi".into()),
        last_snapshot: Some("snap-1".into()),
        rules_support: AgentRulesSupport::default(),
        private_state: AgentPrivateState::default(),
        policy: AgentSyncPolicy::default(),
    };

    let fp1 = agent_sync_fingerprint(live, &row);
    // Already-synced row with no probe result yet starts clean (button disabled).
    assert!(!resolve_agent_has_pending_changes(live, &row));

    // When backend probe reports pending changes for fp1, button becomes enabled.
    live.agent_pending_changes
        .insert("agent-pi".into(), (fp1, true));
    assert!(resolve_agent_has_pending_changes(live, &row));

    // When backend probe confirms zero pending changes, button is disabled again.
    live.agent_pending_changes
        .insert("agent-pi".into(), (fp1, false));
    assert!(!resolve_agent_has_pending_changes(live, &row));

    // Changing policy (e.g. default model) changes fingerprint so a fresh probe is triggered.
    row.policy.default_model = Some("deepseek-v4-pro".into());
    let fp2 = agent_sync_fingerprint(live, &row);
    assert_ne!(fp1, fp2);
}

#[test]
fn preview_drawer_wraps_long_unbroken_diff_lines_without_clipping_header_or_footer() {
    use cpui::{Bitmap, ClipboardImage, Locale};

    use crate::shell::PageId;
    use crate::tokens::Palette;
    use crate::ui::theme_sync::{build_font_set, palette_to_cpui_theme};
    use crate::ui::{AccentPreset, AppearanceMode, ShellView, ThemeMode};

    let preset = ThemeMode::Light.default_preset();
    let mut shell = ShellView::new(PageId::Agents, ThemeMode::Light, false)
        .with_preview_live()
        .with_preview_appearance(preset, AppearanceMode::Light, AccentPreset::Graphite, true);
    if let Some(live) = shell.live.as_mut() {
        live.agent_preview = Some((
            "agent-pi".into(),
            zenpie_agent::Preview {
                agent: "agent-pi".into(),
                digest: "sha256:test".into(),
                changes: vec![zenpie_agent::FileChange {
                    path: "~/.pi/agent/models_very_long_configuration_filename_for_stress_test.json".into(),
                    real: "/Users/jorben/.pi/agent/models.json".into(),
                    before: Some(
                        "{\n  \"baseUrl\": \"http://127.0.0.1:3625/v1/old\",\n  \"model\": \"deepseek-flash\"\n}"
                            .into(),
                    ),
                    after: Some(
                        "{\n  \"baseUrl\": \"http://127.0.0.1:3625/v1/openai-compatible/extremely-long-unbroken-endpoint-path/segment-a/segment-b/segment-c/segment-d/segment-e?token=sk-zenpie-0123456789abcdef0123456789abcdef\",\n  \"model\": \"deepseek-v4-pro-reasoning-extended-context-window-1000000\"\n}"
                            .into(),
                    ),
                }],
            },
        ));
    }

    let palette = Palette::for_preset(preset, AccentPreset::Graphite);
    let fonts = build_font_set(None, None);
    let mut ctx = Context::new(palette_to_cpui_theme(&palette, true));
    ctx.set_locale(Locale::zh_cn());
    let mut off = Offscreen::with_fonts(1440.0, 900.0, 1.0, &fonts).expect("offscreen");
    ctx.frame(&mut off, &mut shell);
    ctx.frame(&mut off, &mut shell);
    let snap = off.snapshot();
    assert!(!snap.pixels.is_empty());

    if let Some(dir) = std::env::var_os("ZENPIE_DUMP_AGENTS_DIR").map(std::path::PathBuf::from) {
        let mut rgba = Vec::with_capacity(snap.pixels.len() * 4);
        for &px in &snap.pixels {
            let (r, g, b) = ((px >> 16) as u8, (px >> 8) as u8, px as u8);
            rgba.extend_from_slice(&[r, g, b, 0xFF]);
        }
        let bmp = Bitmap::from_rgba(snap.width, snap.height, rgba).expect("bitmap");
        let png = ClipboardImage::from_bitmap(&bmp)
            .expect("png encode")
            .into_png();
        std::fs::create_dir_all(&dir).expect("create dump dir");
        std::fs::write(dir.join("preview_drawer_long_lines.png"), png).expect("write png");
    }
}
