use crate::agent_sync::{AgentOwnershipMode, AgentSyncPolicy};
use crate::matrix::MatrixRow;
use crate::session::LiveAgentRow;
pub use crate::ui::key_sheet::format_context_tokens;
use detail::AgentDetailTab;
use model_picker::ModelPickerEntry;
use sheets::AgentDefaultModelSheetState;
use std::collections::BTreeMap;
use std::sync::{LazyLock, Mutex};
use zenpie_api::{ModelPolicyDto, WebSearchMode};

#[derive(Debug, Clone, Default)]
pub struct AgentsLayoutProbe {
    pub rail_rect: Option<cpui::Rect>,
    pub detail_card_rect: Option<cpui::Rect>,
    pub config_subcard_rect: Option<cpui::Rect>,
    pub context_row_rect: Option<cpui::Rect>,
    pub last_config_row_rect: Option<cpui::Rect>,
    pub launch_card_rect: Option<cpui::Rect>,
    pub defaults_ctx_card_rect: Option<cpui::Rect>,
    pub defaults_web_card_rect: Option<cpui::Rect>,
    pub defaults_policy_card_rect: Option<cpui::Rect>,
    pub collapsed_switcher_rect: Option<cpui::Rect>,
}

std::thread_local! {
    pub static LAST_AGENTS_PROBE: std::cell::RefCell<AgentsLayoutProbe> =
        std::cell::RefCell::new(AgentsLayoutProbe::default());
}

pub const AGENT_RAIL_W: f32 = 260.0;

pub const AGENT_CONTEXT_PRESETS: &[(&str, u64)] = crate::context_presets::TRAY_CONTEXT_PRESETS;

pub const GLOBAL_CONTEXT_LIMIT_PRESETS: &[(&str, Option<u64>)] = &[
    ("不限制", None),
    ("128K", Some(128_000)),
    ("200K", Some(200_000)),
    ("256K", Some(256_000)),
    ("512K", Some(512_000)),
    ("1M", Some(1_000_000)),
];

pub const AGENT_WEB_SEARCH_MODES: [(WebSearchMode, &str, &str); 4] = [
    (WebSearchMode::Auto, "自动", "优先使用模型自带搜索"),
    (
        WebSearchMode::NativeOnly,
        "仅使用模型自带搜索",
        "仅依赖模型内置联网能力",
    ),
    (
        WebSearchMode::Emulate,
        "使用搜索工具",
        "始终使用已配置的外部搜索工具",
    ),
    (WebSearchMode::Off, "关闭", "禁用默认联网搜索能力"),
];

#[derive(Default)]
pub struct AgentsUiState {
    pub selected_agent: Option<String>,
    pub search_query: String,
    pub detail_tab: AgentDetailTab,
    pub custom_mcp_agents: BTreeMap<String, bool>,
    pub custom_skills_agents: BTreeMap<String, bool>,
    pub draft_takeover_modes: BTreeMap<String, AgentOwnershipMode>,
    pub pending_probed: BTreeMap<String, u64>,
    pub global_ctx_initialized: bool,
    pub global_ctx_server_cap: Option<u64>,
    pub global_ctx_text: String,
    pub global_ctx_error: Option<String>,
    pub model_sheet: Option<AgentDefaultModelSheetState>,
}

pub static AGENTS_UI_STATE: LazyLock<Mutex<AgentsUiState>> =
    LazyLock::new(|| Mutex::new(AgentsUiState::default()));

pub fn with_agents_ui<R>(f: impl FnOnce(&mut AgentsUiState) -> R) -> R {
    let mut guard = AGENTS_UI_STATE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    f(&mut guard)
}

pub fn reset_agents_ui_for_workspace_switch() {
    with_agents_ui(|ui_st| {
        *ui_st = AgentsUiState::default();
    });
}

pub enum AgentUiAction {
    Redetect,
    GotoDefaults,
    GotoTools,
    OpenPluginsMarketplace,
    OpenCorePlugins,
    EnablePlugin(String),
    OpenModelSheet {
        plugin_id: String,
        agent_name: String,
        policy: AgentSyncPolicy,
        model_policy: ModelPolicyDto,
        gateway_default: Option<String>,
        entries: Vec<ModelPickerEntry>,
    },
    SaveEffort {
        plugin_id: String,
        agent_id: String,
        current_policy: AgentSyncPolicy,
        current_model_policy: ModelPolicyDto,
        effort: Option<String>,
    },
    SaveContextCap {
        plugin_id: String,
        display_name: String,
        current_model_policy: ModelPolicyDto,
        cap: Option<u64>,
    },
    SaveGlobalContextCap {
        current_model_policy: ModelPolicyDto,
        cap: Option<u64>,
    },
    SetWebSearchMode(WebSearchMode),
    ApplyPolicy {
        plugin_id: String,
        policy: AgentSyncPolicy,
    },
    ApplyModelChoice {
        plugin_id: String,
        policy: AgentSyncPolicy,
        model_policy: Option<ModelPolicyDto>,
    },
    SaveMatrixRows(Vec<MatrixRow>),
    ApplyGlobalDefaults {
        mode: AgentOwnershipMode,
        sync_models: bool,
        sync_mcp: bool,
        sync_skills: bool,
        sync_rules: bool,
    },
    PlanSync {
        plugin_id: String,
        policy: AgentSyncPolicy,
    },
    SwitchPreviewMode {
        plugin_id: String,
        mode: AgentOwnershipMode,
    },
    ProbePending {
        plugin_id: String,
        policy: AgentSyncPolicy,
        fingerprint: u64,
    },
    PlanUnsync {
        plugin_id: String,
    },
    ApplySync {
        plugin_id: String,
    },
    TogglePreviewSkill(crate::ui::state::SkillBundleKey),
    SetAllPreviewSkillsExpanded(bool),
    TogglePreviewSkillFile(String),
    RetryPreviewFileDiff(String),
    RequestPreviewConfigDiff(String),
    TogglePreviewFullDiff(String),
    RollbackSync {
        plugin_id: String,
        snapshot: String,
        close_preview: bool,
    },
    CopyLaunchCommand {
        plugin_id: String,
        effective_model: Option<String>,
    },
    ClosePreview,
}

pub fn canonical_agent_id(plugin_id: &str) -> String {
    crate::agent_labels::canonical_agent_key(plugin_id)
}

pub fn friendly_tool_name(plugin_id: &str, fallback_name: &str) -> String {
    crate::agent_labels::resolve_agent_label_with_fallback(plugin_id, fallback_name)
}

pub fn keep_existing_model_label(agent_name: &str) -> String {
    format!("保持 {agent_name} 的原有模型配置")
}

pub fn partition_installed_agent_rows(
    rows: &[LiveAgentRow],
) -> (Vec<&LiveAgentRow>, Vec<&LiveAgentRow>) {
    let detected = rows.iter().filter(|r| r.active && r.detected).collect();
    let other = rows.iter().filter(|r| !r.active || !r.detected).collect();
    (detected, other)
}

pub fn effort_display_label(level: &str, has_both_off_and_none: bool) -> String {
    match level.trim().to_ascii_lowercase().as_str() {
        "off" => "off".into(),
        "none" => {
            if has_both_off_and_none {
                "none".into()
            } else {
                "off".into()
            }
        }
        "minimal" => "minimal".into(),
        "low" => "low".into(),
        "medium" => "medium".into(),
        "high" => "high".into(),
        "xhigh" => "xhigh".into(),
        "max" => "max".into(),
        other => other.to_string(),
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AgentRowColumns {
    pub name_w: f32,
    pub model_w: f32,
    pub effort_w: f32,
    pub context_w: f32,
    pub actions_w: f32,
    pub show_effort_col: bool,
    pub row_gap: f32,
}

impl AgentRowColumns {
    pub const NORMAL_NAME_W: f32 = 118.0;
    pub const NORMAL_MODEL_W: f32 = 204.0;
    pub const NORMAL_EFFORT_W: f32 = 154.0;
    pub const NORMAL_CONTEXT_W: f32 = 114.0;
    pub const NORMAL_ACTIONS_W: f32 = 126.0;
    pub const COMPACT_NAME_W: f32 = 100.0;
    pub const COMPACT_MODEL_W: f32 = 154.0;
    pub const COMPACT_EFFORT_W: f32 = 140.0;
    pub const COMPACT_CONTEXT_W: f32 = 104.0;
    pub const COMPACT_ACTIONS_W: f32 = 122.0;

    pub fn compute(drawer_open: bool, any_row_has_effort: bool) -> Self {
        if drawer_open {
            Self {
                name_w: Self::COMPACT_NAME_W,
                model_w: Self::COMPACT_MODEL_W,
                effort_w: if any_row_has_effort {
                    Self::COMPACT_EFFORT_W
                } else {
                    0.0
                },
                context_w: Self::COMPACT_CONTEXT_W,
                actions_w: Self::COMPACT_ACTIONS_W,
                show_effort_col: any_row_has_effort,
                row_gap: 8.0,
            }
        } else {
            Self {
                name_w: Self::NORMAL_NAME_W,
                model_w: Self::NORMAL_MODEL_W,
                effort_w: if any_row_has_effort {
                    Self::NORMAL_EFFORT_W
                } else {
                    0.0
                },
                context_w: Self::NORMAL_CONTEXT_W,
                actions_w: Self::NORMAL_ACTIONS_W,
                show_effort_col: any_row_has_effort,
                row_gap: 8.0,
            }
        }
    }

    pub fn model_col_x(self) -> f32 {
        self.name_w + self.row_gap
    }

    pub fn effort_col_x(self) -> f32 {
        self.name_w + self.row_gap + self.model_w + self.row_gap
    }

    pub fn context_col_x(self) -> f32 {
        if self.show_effort_col {
            self.effort_col_x() + self.effort_w + self.row_gap
        } else {
            self.model_col_x() + self.model_w + self.row_gap
        }
    }
}

pub mod detail;
pub mod detail_tabs;
pub mod drawer;
pub mod launch_card;
pub mod model_picker;
#[cfg(test)]
pub mod route_picker_tests;
pub mod row;
pub mod sections;
pub mod sheets;
pub use row::inline_choice_pill;
