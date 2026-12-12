//! Live AI Tools page (`AI 工具`): top global default strategy strip, 2-pane Master-Detail
//! tool selector & tabbed tool detail workspace, global `AGENTS.md` rules section, and unified
//! 520px in-page floating drawers for preview/rollback, model selection, and rules editing.

mod detail;
mod drawer;
mod model_picker;
mod row;
mod sheets;
#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::hash::{Hash, Hasher};
use std::sync::{LazyLock, Mutex};

use cpui::{Key, Ui};
use cpui_icons::IconName;
use zenpie_api::{ModelPolicyDto, WebSearchMode};

use detail::{AgentDetailTab, AgentDetailViewFlags, render_agent_detail_card};
use model_picker::{ModelPickerEntry, build_model_picker_entries_for_router, resolve_model_entry};
use sheets::{
    AgentDefaultModelSheetState, AgentsMdSheetState, clear_agent_sheet_states,
    open_agent_model_sheet_state, open_agents_md_sheet_state, render_agent_model_sheet,
    render_agents_md_sheet,
};

use super::ShellView;
use super::components::{
    c, dot, empty_state_card, floating_page_drawer, label, mono_text, page_header_bar,
    page_header_bar_with_title_slot, pointer_on_hover, scroll_column, segmented_control,
    state_layer_hover, status_pill, tonal_section, weight,
};
use super::key_sheet::sheet_error_box;
use super::models::route_catalog::{
    format_context_input_value, matches_context_preset, normalize_policy_dto,
    parse_context_tokens_input,
};
use super::models::{RouterEngineAvailability, resolve_router_engine_availability};
use super::state::{format_bytes, row_key};
use crate::agent_sync::{
    AgentOwnershipMode, AgentSyncPolicy, available_agent_models_with_keypools,
};
use crate::matrix::MatrixRow;
use crate::pages::Status;
use crate::plugins::PluginHost;
use crate::session::{Command, LiveAgentRow};
use crate::shell::{PluginCategory, PluginSection};
use crate::tokens::{Palette, sidebar_collapsed, size, type_scale};

pub(super) const AGENTS_MD_TEMPLATE: &str = "\
# Global Agent Instructions

- Prefer concise, verifiable edits and run relevant local tests before finishing.
- Keep secrets, API keys, and tokens out of source code, logs, and commits.
- Preserve unrelated local changes in the workspace.
";

/// Unified context window presets shared with `ui/models.rs` for 1-click inline switching.
pub(super) const AGENT_CONTEXT_PRESETS: &[(&str, u64)] = &[
    ("128K", 131_072),
    ("200K", 200_000),
    ("256K", 262_144),
    ("512K", 524_288),
    ("1M", 1_048_576),
];

const GLOBAL_CONTEXT_LIMIT_PRESETS: &[(&str, Option<u64>)] = &[
    ("不限制", None),
    ("128K", Some(131_072)),
    ("200K", Some(200_000)),
    ("256K", Some(262_144)),
    ("512K", Some(524_288)),
    ("1M", Some(1_048_576)),
];

const AGENT_WEB_SEARCH_MODES: [(WebSearchMode, &str); 4] = [
    (WebSearchMode::Auto, "自动"),
    (WebSearchMode::NativeOnly, "仅使用模型自带搜索"),
    (WebSearchMode::Emulate, "使用搜索工具"),
    (WebSearchMode::Off, "关闭"),
];

#[derive(Default)]
struct AgentsUiState {
    selected_agent: Option<String>,
    search_query: String,
    detail_tab: AgentDetailTab,
    context_resync_hint_agent: Option<String>,
    custom_mcp_agents: BTreeMap<String, bool>,
    custom_skills_agents: BTreeMap<String, bool>,
    pending_probed: BTreeMap<String, u64>,
    global_ctx_initialized: bool,
    global_ctx_server_cap: Option<u64>,
    global_ctx_text: String,
    global_ctx_error: Option<String>,
    agents_md_sheet: Option<AgentsMdSheetState>,
    model_sheet: Option<AgentDefaultModelSheetState>,
}

static AGENTS_UI_STATE: LazyLock<Mutex<AgentsUiState>> =
    LazyLock::new(|| Mutex::new(AgentsUiState::default()));

fn with_agents_ui<R>(f: impl FnOnce(&mut AgentsUiState) -> R) -> R {
    let mut guard = AGENTS_UI_STATE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    f(&mut guard)
}

/// Deferred UI action emitted inside `live_agents` closures and applied cleanly on `&mut ShellView`.
enum AgentUiAction {
    Redetect,
    OpenPluginsMarketplace,
    OpenRouterMarketplace,
    OpenCorePlugins,
    EnableRouterPlugin {
        id: String,
        host: PluginHost,
    },
    EnablePlugin(String),
    OpenAgentsMd {
        path_display: String,
        content: String,
    },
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
        synced: bool,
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
        preview: zenpie_agent::Preview,
    },
    RollbackSync {
        plugin_id: String,
        snapshot: String,
        close_preview: bool,
    },
    ClosePreview,
}

fn strip_adapter_suffix(raw: &str) -> &str {
    let mut s = raw.trim();
    loop {
        if s.eq_ignore_ascii_case("adapter") {
            return "";
        }
        let suffix_len = " adapter".len();
        if s.len() >= suffix_len
            && s.is_char_boundary(s.len() - suffix_len)
            && s[s.len() - suffix_len..].eq_ignore_ascii_case(" adapter")
        {
            s = s[..s.len() - suffix_len].trim_end();
            continue;
        }
        break;
    }
    s
}

pub(super) fn canonical_agent_id(plugin_id: &str) -> String {
    plugin_id
        .strip_prefix("agent-")
        .unwrap_or(plugin_id)
        .to_string()
}

pub(super) fn friendly_tool_name(plugin_id: &str, fallback_name: &str) -> String {
    match plugin_id.trim().to_ascii_lowercase().as_str() {
        "agent-claude" => return "Claude Code".to_string(),
        "agent-codex" => return "Codex".to_string(),
        "agent-opencode" => return "OpenCode".to_string(),
        "agent-zed" => return "Zed".to_string(),
        "agent-pi" => return "Pi".to_string(),
        "agent-dsh" => return "DSH".to_string(),
        _ => {}
    }
    let cleaned = strip_adapter_suffix(fallback_name);
    if cleaned.is_empty() {
        strip_adapter_suffix(&canonical_agent_id(plugin_id)).to_string()
    } else {
        cleaned.to_string()
    }
}

/// Split installed agent plugins into `(detected_active_rows, undetected_or_disabled_rows)`.
pub(super) fn partition_installed_agent_rows(
    rows: &[LiveAgentRow],
) -> (Vec<&LiveAgentRow>, Vec<&LiveAgentRow>) {
    let detected = rows.iter().filter(|r| r.active && r.detected).collect();
    let other = rows.iter().filter(|r| !r.active || !r.detected).collect();
    (detected, other)
}

/// Format token counts compactly (`524288 -> 512K`, `200000 -> 200K`, `1048576 -> 1M`).
pub(super) fn format_context_tokens(tokens: u64) -> String {
    if tokens >= 1_000_000 {
        if tokens.is_multiple_of(1_048_576) {
            format!("{}M", tokens / 1_048_576)
        } else if tokens.is_multiple_of(1_000_000) {
            format!("{}M", tokens / 1_000_000)
        } else {
            format!("{:.1}M", tokens as f64 / 1_000_000.0)
        }
    } else if tokens >= 1_024 && tokens.is_multiple_of(1_024) && !tokens.is_multiple_of(1_000) {
        format!("{}K", tokens / 1_024)
    } else if tokens >= 1_000 {
        format!("{}K", (tokens + 500) / 1_000)
    } else {
        tokens.to_string()
    }
}

/// Format plugin-reported thinking effort token using canonical levels (`low`/`medium`/`high`/`xhigh`/`max`).
pub(super) fn effort_display_label(level: &str, has_both_off_and_none: bool) -> String {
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

/// Legacy column-alignment helper kept under `#[cfg(test)]` for geometry regression coverage.
#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct AgentRowColumns {
    pub(super) name_w: f32,
    pub(super) model_w: f32,
    pub(super) effort_w: f32,
    pub(super) context_w: f32,
    pub(super) actions_w: f32,
    pub(super) show_effort_col: bool,
    pub(super) row_gap: f32,
}

#[cfg(test)]
impl AgentRowColumns {
    pub(super) const NORMAL_NAME_W: f32 = 118.0;
    pub(super) const NORMAL_MODEL_W: f32 = 204.0;
    pub(super) const NORMAL_EFFORT_W: f32 = 154.0;
    pub(super) const NORMAL_CONTEXT_W: f32 = 114.0;
    pub(super) const NORMAL_ACTIONS_W: f32 = 126.0;
    pub(super) const COMPACT_NAME_W: f32 = 100.0;
    pub(super) const COMPACT_MODEL_W: f32 = 154.0;
    pub(super) const COMPACT_EFFORT_W: f32 = 140.0;
    pub(super) const COMPACT_CONTEXT_W: f32 = 104.0;
    pub(super) const COMPACT_ACTIONS_W: f32 = 122.0;

    pub(super) fn compute(drawer_open: bool, any_row_has_effort: bool) -> Self {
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

    pub(super) fn model_col_x(self) -> f32 {
        self.name_w + self.row_gap
    }

    pub(super) fn effort_col_x(self) -> f32 {
        self.name_w + self.row_gap + self.model_w + self.row_gap
    }

    pub(super) fn context_col_x(self) -> f32 {
        if self.show_effort_col {
            self.effort_col_x() + self.effort_w + self.row_gap
        } else {
            self.model_col_x() + self.model_w + self.row_gap
        }
    }
}

/// Derive a representative global default policy summary from the active detected agents.
fn derive_global_policy_defaults(
    detected_rows: &[&LiveAgentRow],
) -> (AgentOwnershipMode, bool, bool, bool, bool) {
    if detected_rows.is_empty() {
        return (AgentOwnershipMode::Merge, true, true, true, true);
    }
    let first = &detected_rows[0].policy;
    let mode = if detected_rows.iter().all(|r| r.policy.mode == first.mode) {
        first.mode
    } else {
        AgentOwnershipMode::Merge
    };
    let sync_models = detected_rows.iter().any(|r| r.policy.sync_models);
    let sync_mcp = detected_rows.iter().any(|r| r.policy.sync_mcp);
    let sync_skills = detected_rows.iter().any(|r| r.policy.sync_skills);
    let sync_rules = detected_rows
        .iter()
        .filter(|r| r.rules_support.global_path.is_some())
        .any(|r| r.policy.sync_rules);
    (mode, sync_models, sync_mcp, sync_skills, sync_rules)
}

impl ShellView {
    /// Clear transient in-page drawers owned by the `AI 工具` page when leaving or hiding.
    pub(super) fn clear_agent_drawers(&mut self) {
        clear_agent_sheet_states();
        if let Some(live) = &mut self.live {
            live.agent_preview = None;
        }
    }

    /// Live `AI 工具` page: top global default strategy strip, 2-pane Master-Detail tool
    /// browser & tabbed detail workspace, global `AGENTS.md` rules card, and unified 520px
    /// in-page floating drawers.
    pub(super) fn live_agents(&mut self, ui: &mut Ui<'_>) {
        let p = *self.palette();
        let mcp_enabled = self.is_mcp_enabled();
        let skills_enabled = self.is_skills_enabled();

        // Consume one-shot deep-link focus triggers immediately.
        if let Some(live) = &mut self.live
            && let Some(target_pid) = live.pending_focus_agent.take()
        {
            with_agents_ui(|s| {
                s.selected_agent = Some(target_pid);
            });
        }

        let Some(tx_for_sheets) = self.live.as_ref().map(|l| l.tx.clone()) else {
            ui.column()
                .w_fill()
                .h_fill()
                .pt(size::CONTENT_PAD.0)
                .px(size::CONTENT_PAD.1)
                .gap(16.0)
                .children(|ui| {
                    page_header_bar(
                        ui,
                        &p,
                        "AI 工具",
                        Some("统一同步各编程工具的模型、思考强度、MCPs 与全局规则，写入前可预览变更并自动备份"),
                        |_| {},
                    );
                    tonal_section(ui, &p).p(20.0).children(|ui| {
                        label(ui, type_scale::SUB, p.text_secondary, "正在连接本地服务…");
                    });
                });
            return;
        };

        let (selected_agent_pref, mut search_query, detail_tab, context_resync_hint_agent) =
            with_agents_ui(|s| {
                (
                    s.selected_agent.clone(),
                    s.search_query.clone(),
                    s.detail_tab,
                    s.context_resync_hint_agent.clone(),
                )
            });

        let viewport_w = ui.window_size().0;
        let sidebar_w = if self.sidebar_collapsed || sidebar_collapsed(viewport_w) {
            size::SIDEBAR_COLLAPSED_W
        } else {
            size::SIDEBAR_W
        };
        let content_avail = (viewport_w - sidebar_w - 2.0 * size::CONTENT_PAD.1).max(320.0);
        let stack_panes = content_avail < 700.0;
        let rail_w = if content_avail >= 980.0 { 268.0 } else { 228.0 };

        let allow_escape = !self.palette_open && !self.remote_sheet_open;
        let mut actions = Vec::new();
        let mut next_selected_agent: Option<String> = None;
        let mut router_blocked_outer = false;

        ui.column().fill().overflow_hidden().children(|ui| {
            ui.column()
                .w_fill()
                .h_fill()
                .pt(size::CONTENT_PAD.0)
                .px(size::CONTENT_PAD.1)
                .gap(16.0)
                .children(|ui| {
                let Some(live) = self.live.as_ref() else {
                    return;
                };
                let is_local = live.active_workspace.is_local();
                let router_availability = resolve_router_engine_availability(
                    live.router_status.as_ref(),
                    live.local_plugins.as_ref(),
                );
                let router_blocked = router_availability.is_blocked();
                router_blocked_outer = router_blocked;
                let (gateway_default_model, _) = if router_blocked {
                    (None, Vec::new())
                } else {
                    available_agent_models_with_keypools(
                        &live.router_settings,
                        &live.provider_models,
                        Some(live.keypools.as_slice()),
                    )
                };
                let (detected_rows, inactive_rows) = partition_installed_agent_rows(&live.agent_rows);

                // Resolve active selection: keep persisted selection if present, otherwise pick
                // first detected active tool, else first installed tool.
                let selected_row: Option<&LiveAgentRow> = selected_agent_pref
                    .as_deref()
                    .and_then(|id| live.agent_rows.iter().find(|r| r.plugin_id == id))
                    .or_else(|| detected_rows.first().copied())
                    .or_else(|| inactive_rows.first().copied());

                let selected_probe = selected_row.and_then(|sel| {
                    if !sel.active || !sel.detected {
                        return None;
                    }
                    let fp = agent_sync_fingerprint(live, sel);
                    if is_local {
                        let already_checked = live
                            .agent_pending_changes
                            .get(&sel.plugin_id)
                            .is_some_and(|&(checked_fp, _)| checked_fp == fp);
                        let already_probed = with_agents_ui(|s| {
                            s.pending_probed.get(&sel.plugin_id).copied() == Some(fp)
                        });
                        if !already_checked && !already_probed {
                            with_agents_ui(|s| {
                                s.pending_probed.insert(sel.plugin_id.clone(), fp);
                            });
                            actions.push(AgentUiAction::ProbePending {
                                plugin_id: sel.plugin_id.clone(),
                                policy: sel.policy.clone(),
                                fingerprint: fp,
                            });
                        }
                    }
                    let has_pending = resolve_agent_has_pending_changes(live, sel);
                    Some(has_pending)
                });

                // 1. Page Header Bar (title + inline refresh icon on left; rollback & preview CTA on right)
                let mut redetect_clicked = false;
                page_header_bar_with_title_slot(
                    ui,
                    &p,
                    "AI 工具",
                    Some(if is_local {
                        "统一同步各编程工具的模型、思考强度、MCPs 与全局规则，写入前可预览变更并自动备份"
                    } else {
                        "正在编辑远程服务器的全局规则（AGENTS.md）与各工具同步策略；本机工具文件写入已锁定"
                    }),
                    |ui| {
                        if is_local
                            && ui
                                .button("重新检测")
                                .icon(IconName::Refresh)
                                .ghost()
                                .icon_only()
                                .tooltip("重新检测本机 AI 工具")
                                .clicked()
                        {
                            redetect_clicked = true;
                        }
                    },
                    |ui| {
                        if let Some(sel) = selected_row {
                            let sel_active_detected = sel.active && sel.detected;
                            if sel_active_detected {
                                let has_pending = selected_probe.unwrap_or(false);
                                let preview_disabled = !is_local || !has_pending;
                                let preview_tooltip = if !is_local {
                                    "远程工作区不支持写入本机工具配置"
                                } else if !has_pending {
                                    "当前本机配置已是最新，暂无待应用变更"
                                } else {
                                    "预览将写入本机配置文件的差异并确认应用"
                                };
                                match sel.policy.mode {
                                    AgentOwnershipMode::Private => {
                                        if ui
                                            .button("解除同步")
                                            .outline()
                                            .disabled(preview_disabled)
                                            .tooltip(if !is_local {
                                                "远程工作区不支持写入本机工具配置"
                                            } else if !has_pending {
                                                "当前本机配置无可解除的 ZenPie 同步区"
                                            } else {
                                                "预览并清理本机配置中的 ZenPie 同步区"
                                            })
                                            .clicked()
                                        {
                                            actions.push(AgentUiAction::PlanUnsync {
                                                plugin_id: sel.plugin_id.clone(),
                                            });
                                        }
                                    }
                                    AgentOwnershipMode::Merge => {
                                        if ui
                                            .button("预览变更")
                                            .primary()
                                            .disabled(preview_disabled)
                                            .tooltip(preview_tooltip)
                                            .clicked()
                                        {
                                            actions.push(AgentUiAction::PlanSync {
                                                plugin_id: sel.plugin_id.clone(),
                                                policy: sel.policy.clone(),
                                            });
                                        }
                                    }
                                    AgentOwnershipMode::FullTakeover => {
                                        if ui
                                            .button("预览变更")
                                            .danger()
                                            .disabled(preview_disabled)
                                            .tooltip(preview_tooltip)
                                            .clicked()
                                        {
                                            actions.push(AgentUiAction::PlanSync {
                                                plugin_id: sel.plugin_id.clone(),
                                                policy: sel.policy.clone(),
                                            });
                                        }
                                    }
                                }
                            }
                        }
                    },
                );
                if redetect_clicked {
                    actions.push(AgentUiAction::Redetect);
                }

                scroll_column(ui).gap(16.0).children(|ui| {
                    if router_blocked {
                        render_agent_router_missing_banner(
                            ui,
                            &p,
                            &router_availability,
                            &mut actions,
                        );
                    }
                    // 2. Main 2-pane Master-Detail workspace
                    if live.agent_rows.is_empty() {
                        empty_state_card(
                            ui,
                            &p,
                            IconName::Wrench,
                            "还没有已安装的 AI 工具插件",
                            "前往插件管理安装所需 AI 工具接入插件，即可一键同步模型、MCPs 与全局规则。",
                            |ui| {
                                if ui.button("浏览 AI 工具插件").primary().clicked() {
                                    actions.push(AgentUiAction::OpenPluginsMarketplace);
                                }
                            },
                        );
                    } else {
                        let q_lower = search_query.trim().to_ascii_lowercase();
                        let matches_query = |r: &&LiveAgentRow| -> bool {
                            if q_lower.is_empty() {
                                return true;
                            }
                            let friendly = friendly_tool_name(&r.plugin_id, &r.name);
                            friendly.to_ascii_lowercase().contains(&q_lower)
                                || r.plugin_id.to_ascii_lowercase().contains(&q_lower)
                                || r.name.to_ascii_lowercase().contains(&q_lower)
                        };
                        let filtered_detected: Vec<&LiveAgentRow> =
                            detected_rows.iter().copied().filter(matches_query).collect();
                        let filtered_inactive: Vec<&LiveAgentRow> =
                            inactive_rows.iter().copied().filter(matches_query).collect();

                        let render_rail = |ui: &mut Ui<'_>,
                                           search_query: &mut String,
                                           next_selected_agent: &mut Option<String>,
                                           actions: &mut Vec<AgentUiAction>| {
                            let rail = tonal_section(ui, &p).p(14.0).gap(10.0);
                            let rail = if stack_panes {
                                rail.w_fill()
                            } else {
                                rail.w(rail_w).h_fill()
                            };
                            rail.children(|ui| {
                                ui.row()
                                    .w_fill()
                                    .items_center()
                                    .justify_between()
                                    .gap(8.0)
                                    .children(|ui| {
                                        ui.row().items_center().gap(6.0).children(|ui| {
                                            label(
                                                ui,
                                                type_scale::GROUP,
                                                p.text_primary,
                                                "全部工具",
                                            );
                                            ui.row()
                                                .px(7.0)
                                                .py(1.0)
                                                .rounded_full()
                                                .bg(c(p.surface_container_high()))
                                                .items_center()
                                                .children(|ui| {
                                                    label(
                                                        ui,
                                                        type_scale::CAPTION,
                                                        p.text_secondary,
                                                        live.agent_rows.len(),
                                                    )
                                                    .tabular_nums(true);
                                                });
                                        });
                                        if ui
                                            .button("添加工具")
                                            .icon(IconName::Plus)
                                            .primary()
                                            .clicked()
                                        {
                                            actions.push(AgentUiAction::OpenPluginsMarketplace);
                                        }
                                    });

                                ui.text_input(search_query)
                                    .placeholder("搜索工具名称")
                                    .icon(IconName::Search)
                                    .clearable()
                                    .w_fill();

                                if filtered_detected.is_empty() && filtered_inactive.is_empty() {
                                    ui.row().w_fill().py(18.0).justify_center().children(|ui| {
                                        label(
                                            ui,
                                            type_scale::SUB,
                                            p.text_tertiary(),
                                            "没有匹配的 AI 工具",
                                        );
                                    });
                                } else {
                                    ui.column().w_fill().gap(4.0).children(|ui| {
                                        for row in &filtered_detected {
                                            let is_sel = selected_row
                                                .is_some_and(|s| s.plugin_id == row.plugin_id);
                                            if render_agent_rail_item(ui, &p, live, row, is_sel) {
                                                *next_selected_agent = Some(row.plugin_id.clone());
                                            }
                                        }

                                        if !filtered_inactive.is_empty() {
                                            if !filtered_detected.is_empty() {
                                                ui.row()
                                                    .w_fill()
                                                    .pt(8.0)
                                                    .pb(2.0)
                                                    .px(6.0)
                                                    .children(|ui| {
                                                        label(
                                                            ui,
                                                            type_scale::CAPTION,
                                                            p.text_tertiary(),
                                                            format!(
                                                                "未检测到或已停用（{}）",
                                                                filtered_inactive.len()
                                                            ),
                                                        );
                                                    });
                                            }
                                            for row in &filtered_inactive {
                                                let is_sel = selected_row.is_some_and(|s| {
                                                    s.plugin_id == row.plugin_id
                                                });
                                                if render_agent_rail_item(
                                                    ui, &p, live, row, is_sel,
                                                ) {
                                                    *next_selected_agent =
                                                        Some(row.plugin_id.clone());
                                                }
                                            }
                                        }
                                    });
                                }
                            });
                        };

                        let render_detail = |ui: &mut Ui<'_>, actions: &mut Vec<AgentUiAction>| {
                            let col = ui.column().w_fill().min_w(0.0).gap(16.0);
                            let col = if stack_panes { col } else { col.h_fill() };
                            col.children(|ui| {
                                if let Some(sel) = selected_row {
                                    let aid = canonical_agent_id(&sel.plugin_id);
                                    let entries = build_model_picker_entries_for_router(
                                        &live.detailed_models,
                                        &live.provider_models,
                                        &live.router_settings,
                                        &live.model_policy,
                                        &aid,
                                        Some(live.keypools.as_slice()),
                                        !router_blocked,
                                    );
                                    let is_resync_hint = context_resync_hint_agent.as_deref()
                                        == Some(sel.plugin_id.as_str());
                                    render_agent_detail_card(
                                        ui,
                                        &p,
                                        live,
                                        sel,
                                        entries,
                                        AgentDetailViewFlags {
                                            gateway_default_model: gateway_default_model.as_deref(),
                                            router_blocked,
                                            mcp_enabled,
                                            skills_enabled,
                                            active_tab: detail_tab,
                                            is_resync_hint,
                                        },
                                        actions,
                                    );
                                }
                            });
                        };

                        if stack_panes {
                            ui.column().w_fill().gap(16.0).children(|ui| {
                                render_rail(
                                    ui,
                                    &mut search_query,
                                    &mut next_selected_agent,
                                    &mut actions,
                                );
                                render_detail(ui, &mut actions);
                            });
                        } else {
                            ui.row().w_fill().items_stretch().gap(16.0).children(|ui| {
                                render_rail(
                                    ui,
                                    &mut search_query,
                                    &mut next_selected_agent,
                                    &mut actions,
                                );
                                render_detail(ui, &mut actions);
                            });
                        }
                    }

                    // 3. Global context limit card (positioned directly above global AGENTS.md)
                    render_global_context_limit_section(ui, &p, live, &mut actions);

                    // 4. Global AGENTS.md card
                    render_global_rules_section(ui, &p, live, &mut actions);

                    // 5. Web search mode card (positioned directly above default integration policy)
                    render_web_search_mode_section(ui, &p, live, &mut actions);

                    // 6. Default integration policy strip (positioned at the bottom)
                    if !detected_rows.is_empty() {
                        render_global_strategy_strip(
                            ui,
                            &p,
                            &detected_rows,
                            mcp_enabled,
                            skills_enabled,
                            &mut actions,
                        );
                    }
                });
            });

            with_agents_ui(|s| {
                s.search_query = search_query;
                if let Some(pid) = next_selected_agent {
                    s.selected_agent = Some(pid);
                }
            });

            // Apply queued page actions before rendering in-page floating drawers so drawer
            // opens/switches take effect on the same frame.
            for action in actions.drain(..) {
                self.handle_agent_action(action);
            }

            let mut drawer_actions = Vec::new();
            let sheet_shown = render_agents_md_sheet(ui, &p, &tx_for_sheets, allow_escape)
                || (!router_blocked_outer
                    && render_agent_model_sheet(ui, &p, &tx_for_sheets, allow_escape));
            if !sheet_shown
                && let Some(live) = self.live.as_ref()
                && let Some((pid, preview)) = &live.agent_preview
            {
                if allow_escape && ui.take_key(Key::Escape) {
                    drawer_actions.push(AgentUiAction::ClosePreview);
                }
                let _ = floating_page_drawer(ui, &p, 0.0, 1.0, |ui| {
                    drawer::render_agent_preview_drawer(
                        ui,
                        &p,
                        live,
                        pid,
                        preview,
                        &mut drawer_actions,
                    );
                });
            }
            for action in drawer_actions {
                self.handle_agent_action(action);
            }
        });
    }

    fn handle_agent_action(&mut self, action: AgentUiAction) {
        match action {
            AgentUiAction::Redetect => {
                with_agents_ui(|s| s.pending_probed.clear());
                if let Some(live) = &mut self.live {
                    live.agent_pending_changes.clear();
                    let _ = live.tx.send(Command::RedetectAgents);
                    live.message = Some("正在重新检测本机 AI 工具…".into());
                }
            }
            AgentUiAction::OpenPluginsMarketplace => {
                self.open_plugins(PluginSection::Marketplace, PluginCategory::Agent);
            }
            AgentUiAction::OpenRouterMarketplace => {
                self.open_plugins(PluginSection::Marketplace, PluginCategory::Core);
            }
            AgentUiAction::OpenCorePlugins => {
                self.open_plugins(PluginSection::Installed, PluginCategory::Core);
            }
            AgentUiAction::EnableRouterPlugin { id, host } => {
                if let Some(live) = &mut self.live {
                    let _ = live.tx.send(Command::SwitchExclusive {
                        id,
                        slot: "router".to_string(),
                        host,
                    });
                    live.message = Some("正在启用智能路由组件…".into());
                }
            }
            AgentUiAction::EnablePlugin(pid) => {
                if let Some(live) = &mut self.live {
                    let _ = live.tx.send(Command::SetPluginEnabled {
                        id: pid,
                        host: PluginHost::Local,
                        enabled: true,
                    });
                    live.message = Some("正在启用工具接入…".into());
                }
            }
            AgentUiAction::OpenAgentsMd {
                path_display,
                content,
            } => {
                open_agents_md_sheet_state(path_display, content);
                if let Some(live) = &mut self.live {
                    live.agent_preview = None;
                }
            }
            AgentUiAction::OpenModelSheet {
                plugin_id,
                agent_name,
                policy,
                model_policy,
                gateway_default,
                entries,
            } => {
                open_agent_model_sheet_state(
                    plugin_id,
                    agent_name,
                    policy,
                    model_policy,
                    gateway_default,
                    entries,
                );
                if let Some(live) = &mut self.live {
                    live.agent_preview = None;
                }
            }
            AgentUiAction::SaveEffort {
                plugin_id,
                agent_id,
                current_policy,
                current_model_policy,
                effort,
            } => {
                self.save_agent_reasoning_effort(
                    &plugin_id,
                    &agent_id,
                    &current_policy,
                    &current_model_policy,
                    effort,
                );
            }
            AgentUiAction::SaveContextCap {
                plugin_id,
                display_name,
                current_model_policy,
                cap,
                synced,
            } => {
                self.save_agent_context_cap(
                    &plugin_id,
                    &display_name,
                    &current_model_policy,
                    cap,
                    synced,
                );
            }
            AgentUiAction::SaveGlobalContextCap {
                current_model_policy,
                cap,
            } => {
                let mut next = current_model_policy;
                next.global_max_context_tokens = cap;
                let normalized = normalize_policy_dto(&next);
                if let Some(live) = &mut self.live {
                    live.model_policy = normalized.clone();
                    let _ = live.tx.send(Command::SaveModelPolicy(normalized));
                }
                let toast = match cap {
                    Some(v) => format!("已更新全局上下文上限为 {}", format_context_tokens(v)),
                    None => "已取消全局上下文上限限制".to_string(),
                };
                self.push_toast(toast, false);
            }
            AgentUiAction::SetWebSearchMode(mode) => {
                if let Some(live) = &mut self.live {
                    live.web_search_policy.mode = mode;
                    let _ = live.tx.send(Command::SetWebSearchMode(mode));
                }
            }
            AgentUiAction::ApplyPolicy { plugin_id, policy } => {
                self.apply_agent_policy(&plugin_id, policy);
            }
            AgentUiAction::SaveMatrixRows(batch) => {
                if batch.is_empty() {
                    return;
                }
                if let Some(live) = &mut self.live {
                    for updated in &batch {
                        let rk = row_key(updated);
                        live.drafts.remove(&rk);
                        if let Some(saved) = live.rows.iter_mut().find(|r| row_key(r) == rk) {
                            *saved = updated.clone();
                        }
                    }
                    if batch.len() == 1 {
                        let _ = live.tx.send(Command::SaveMatrix(batch[0].clone()));
                    } else {
                        let _ = live.tx.send(Command::SaveMatrixBatch(batch));
                    }
                }
            }
            AgentUiAction::ApplyGlobalDefaults {
                mode,
                sync_models,
                sync_mcp,
                sync_skills,
                sync_rules,
            } => {
                let updates: Vec<(String, AgentSyncPolicy)> = self
                    .live
                    .as_ref()
                    .map(|l| {
                        l.agent_rows
                            .iter()
                            .filter(|r| r.active && r.detected)
                            .map(|r| {
                                let mut next = r.policy.clone();
                                if next.mode != AgentOwnershipMode::Private {
                                    next.mode = mode;
                                }
                                next.sync_models = sync_models;
                                next.sync_mcp = sync_mcp;
                                next.sync_skills = sync_skills;
                                if r.rules_support.global_path.is_some() {
                                    next.sync_rules = sync_rules;
                                }
                                (r.plugin_id.clone(), next)
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                let count = updates.len();
                for (pid, pol) in updates {
                    self.apply_agent_policy(&pid, pol);
                }
                if count > 0 {
                    self.push_toast(format!("已将默认接入策略应用到 {count} 个 AI 工具"), false);
                }
            }
            AgentUiAction::PlanSync { plugin_id, policy } => {
                clear_agent_sheet_states();
                if let Some(live) = &mut self.live {
                    let _ = live.tx.send(Command::PlanAgentSync { plugin_id, policy });
                    live.message = Some("正在生成变更预览…".into());
                }
            }
            AgentUiAction::ProbePending {
                plugin_id,
                policy,
                fingerprint,
            } => {
                if let Some(live) = &mut self.live {
                    let _ = live.tx.send(Command::ProbeAgentPending {
                        plugin_id,
                        policy,
                        fingerprint,
                    });
                }
            }
            AgentUiAction::PlanUnsync { plugin_id } => {
                clear_agent_sheet_states();
                if let Some(live) = &mut self.live {
                    let _ = live.tx.send(Command::PlanAgentUnsync { plugin_id });
                    live.message = Some("正在生成解除同步预览…".into());
                }
            }
            AgentUiAction::ApplySync { plugin_id, preview } => {
                with_agents_ui(|s| {
                    s.pending_probed.remove(&plugin_id);
                });
                if let Some(live) = &mut self.live {
                    live.agent_pending_changes.remove(&plugin_id);
                    let _ = live.tx.send(Command::ApplyAgentSync { plugin_id, preview });
                }
            }
            AgentUiAction::RollbackSync {
                plugin_id,
                snapshot,
                close_preview,
            } => {
                with_agents_ui(|s| {
                    s.pending_probed.remove(&plugin_id);
                });
                if let Some(live) = &mut self.live {
                    live.agent_pending_changes.remove(&plugin_id);
                    let _ = live.tx.send(Command::RollbackAgentSync {
                        plugin_id,
                        snapshot,
                    });
                    if close_preview {
                        live.agent_preview = None;
                    }
                }
            }
            AgentUiAction::ClosePreview => {
                if let Some(live) = &mut self.live {
                    live.agent_preview = None;
                }
            }
        }
    }
}

/// Warning banner shown when the core `router` plugin is missing or disabled.
fn render_agent_router_missing_banner(
    ui: &mut Ui<'_>,
    p: &Palette,
    availability: &RouterEngineAvailability,
    actions: &mut Vec<AgentUiAction>,
) {
    let (pill, title, detail, primary_lbl, primary_act, secondary) = match availability {
        RouterEngineAvailability::Disabled {
            id,
            host,
            needs_confirm,
        } => (
            if *needs_confirm {
                "待确认权限"
            } else {
                "已停用"
            },
            format!("路由核心组件（{id}）当前未启用，已锁定工具模型配置"),
            "未启用核心路由组件时无法为 AI 工具选择默认模型；启用智能路由核心组件后即可配置并同步模型。",
            if *needs_confirm {
                "前往插件管理"
            } else {
                "立即启用"
            },
            if *needs_confirm {
                AgentUiAction::OpenCorePlugins
            } else {
                AgentUiAction::EnableRouterPlugin {
                    id: id.clone(),
                    host: *host,
                }
            },
            (!*needs_confirm).then_some(("插件管理", AgentUiAction::OpenCorePlugins)),
        ),
        _ => (
            "未安装",
            "未安装智能路由核心组件（router-core），已锁定工具模型配置".to_string(),
            "请先在「插件管理 · 插件市场」安装并启用官方智能路由核心组件，之后即可为各款 AI 工具选择与同步默认模型。",
            "前往插件市场安装",
            AgentUiAction::OpenRouterMarketplace,
            None,
        ),
    };
    tonal_section(ui, p)
        .p(14.0)
        .flex_row()
        .items_center()
        .justify_between()
        .gap(12.0)
        .children(|ui| {
            ui.column().w_fill().min_w(0.0).gap(3.0).children(|ui| {
                ui.row().items_center().flex_wrap().gap(8.0).children(|ui| {
                    dot(ui, p, Status::Warn);
                    label(ui, type_scale::BODY, p.text_primary, &title).font_weight(weight(600));
                    status_pill(ui, p, Status::Warn, pill);
                });
                label(ui, type_scale::SUB, p.text_secondary, detail).w_fill();
            });
            ui.row().items_center().gap(6.0).children(|ui| {
                if let Some((sec_lbl, sec_act)) = secondary
                    && ui.button(sec_lbl).outline().clicked()
                {
                    actions.push(sec_act);
                }
                if ui.button(primary_lbl).primary().clicked() {
                    actions.push(primary_act);
                }
            });
        });
}

/// Web search mode card (`默认联网搜索方式`) positioned directly above `默认接入策略`.
fn render_web_search_mode_section(
    ui: &mut Ui<'_>,
    p: &Palette,
    live: &super::state::LiveMatrix,
    actions: &mut Vec<AgentUiAction>,
) {
    let ws_idx = AGENT_WEB_SEARCH_MODES
        .iter()
        .position(|(m, _)| *m == live.web_search_policy.mode)
        .unwrap_or(0);
    let ws_labels: [&str; 4] = AGENT_WEB_SEARCH_MODES.map(|(_, l)| l);

    tonal_section(ui, p)
        .px(20.0)
        .py(16.0)
        .gap(10.0)
        .children(|ui| {
            ui.row()
                .w_fill()
                .items_center()
                .justify_between()
                .flex_wrap()
                .gap(12.0)
                .children(|ui| {
                    ui.column().w_fill().min_w(0.0).gap(2.0).children(|ui| {
                    label(ui, type_scale::GROUP, p.text_primary, "默认联网搜索方式");
                    label(
                        ui,
                        type_scale::SUB,
                        p.text_secondary,
                        "自动模式优先使用模型自带联网搜索，不支持时自动切换到已启用的搜索工具。",
                    );
                });
                    if let Some(idx) = segmented_control(ui, p, &ws_labels, ws_idx)
                        && let Some((mode, _)) = AGENT_WEB_SEARCH_MODES.get(idx).copied()
                    {
                        actions.push(AgentUiAction::SetWebSearchMode(mode));
                    }
                });
        });
}

/// Bottom default integration policy card (`默认接入策略`).
fn render_global_strategy_strip(
    ui: &mut Ui<'_>,
    p: &Palette,
    detected_rows: &[&LiveAgentRow],
    mcp_enabled: bool,
    skills_enabled: bool,
    actions: &mut Vec<AgentUiAction>,
) {
    let (mode, mut sync_models, mut sync_mcp, mut sync_skills, mut sync_rules) =
        derive_global_policy_defaults(detected_rows);
    let mut next_mode = match mode {
        AgentOwnershipMode::FullTakeover => AgentOwnershipMode::FullTakeover,
        _ => AgentOwnershipMode::Merge,
    };
    let mode_idx = usize::from(next_mode == AgentOwnershipMode::FullTakeover);
    let mut changed = false;

    tonal_section(ui, p)
        .px(18.0)
        .py(14.0)
        .gap(10.0)
        .children(|ui| {
            ui.row()
                .w_fill()
                .flex_wrap()
                .items_baseline()
                .gap(10.0)
                .children(|ui| {
                    label(ui, type_scale::GROUP, p.text_primary, "默认接入策略");
                    label(
                        ui,
                        type_scale::SUB,
                        p.text_secondary,
                        "修改后将一键应用到已启用的 AI 工具，也可在上方各工具详情中单独覆盖",
                    );
                });

            ui.row()
                .w_fill()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(16.0)
                .children(|ui| {
                    ui.row()
                        .flex_wrap()
                        .items_center()
                        .gap(14.0)
                        .children(|ui| {
                            label(ui, type_scale::SUB, p.text_secondary, "接入范围");
                            if ui.checkbox(&mut sync_models, "模型配置").changed() {
                                changed = true;
                            }
                            if mcp_enabled && ui.checkbox(&mut sync_mcp, "MCPs").changed() {
                                changed = true;
                            }
                            if skills_enabled && ui.checkbox(&mut sync_skills, "技能库").changed()
                            {
                                changed = true;
                            }
                            if ui.checkbox(&mut sync_rules, "AGENTS.md").changed() {
                                changed = true;
                            }
                        });

                    ui.row().items_center().gap(10.0).children(|ui| {
                        label(ui, type_scale::SUB, p.text_secondary, "接入方式");
                        if let Some(idx) =
                            segmented_control(ui, p, &["合并本地", "覆盖本地"], mode_idx)
                        {
                            next_mode = if idx == 1 {
                                AgentOwnershipMode::FullTakeover
                            } else {
                                AgentOwnershipMode::Merge
                            };
                            changed = true;
                        }
                    });
                });
        });

    if changed {
        actions.push(AgentUiAction::ApplyGlobalDefaults {
            mode: next_mode,
            sync_models,
            sync_mcp,
            sync_skills,
            sync_rules,
        });
    }
}

/// Compact selectable item in the left AI tools rail.
fn render_agent_rail_item(
    ui: &mut Ui<'_>,
    p: &Palette,
    live: &super::state::LiveMatrix,
    row: &LiveAgentRow,
    selected: bool,
) -> bool {
    let display = friendly_tool_name(&row.plugin_id, &row.name);
    let agent_id = canonical_agent_id(&row.plugin_id);
    let is_active_detected = row.active && row.detected;
    let mode = row.policy.mode;

    let status_dot = if !is_active_detected || mode == AgentOwnershipMode::Private {
        Status::Idle
    } else if mode == AgentOwnershipMode::FullTakeover && row.private_state.has_any_private() {
        Status::Warn
    } else {
        Status::Ok
    };

    // Show explicitly chosen default model name; leave empty when no default model is selected.
    let model_badge: Option<String> = row
        .policy
        .default_model
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|pinned| {
            let router_active = !resolve_router_engine_availability(
                live.router_status.as_ref(),
                live.local_plugins.as_ref(),
            )
            .is_blocked();
            let entries = build_model_picker_entries_for_router(
                &live.detailed_models,
                &live.provider_models,
                &live.router_settings,
                &live.model_policy,
                &agent_id,
                Some(live.keypools.as_slice()),
                router_active,
            );
            resolve_model_entry(pinned, &entries)
                .map(|e| e.display_model.clone())
                .unwrap_or_else(|| pinned.to_string())
        });

    let hover_bg = state_layer_hover(p, selected);
    let mut clicked = false;

    ui.key(("agent-rail-item", row.plugin_id.as_str()), |ui| {
        let (_, resp) = ui
            .row()
            .w_fill()
            .h(44.0)
            .px(12.0)
            .rounded(8.0)
            .when(selected, |r| r.bg(c(p.primary_container())))
            .hover(|s| s.bg(hover_bg))
            .items_center()
            .justify_between()
            .gap(8.0)
            .children_with_response(|ui| {
                ui.row()
                    .w_fill()
                    .min_w(0.0)
                    .items_center()
                    .gap(9.0)
                    .children(|ui| {
                        dot(ui, p, status_dot);
                        label(
                            ui,
                            type_scale::BODY,
                            if selected {
                                p.on_primary_container()
                            } else {
                                p.text_primary
                            },
                            &display,
                        )
                        .w_fill()
                        .font_weight(weight(if selected { 600 } else { 500 }))
                        .truncate();
                    });

                if let Some(model_name) = &model_badge {
                    ui.row()
                        .max_w(130.0)
                        .px(8.0)
                        .py(2.0)
                        .rounded_full()
                        .bg(c(if selected {
                            p.canvas
                        } else {
                            p.surface_container_high()
                        }))
                        .items_center()
                        .children(|ui| {
                            label(
                                ui,
                                type_scale::CAPTION,
                                if selected {
                                    p.accent_text()
                                } else {
                                    p.text_secondary
                                },
                                model_name,
                            )
                            .truncate();
                        });
                }
            });
        pointer_on_hover(ui, &resp);
        if resp.clicked() {
            clicked = true;
        }
    });

    clicked
}

/// Global context limit card (`全局上下文限制`) positioned directly above `全局AGENTS.md`.
fn render_global_context_limit_section(
    ui: &mut Ui<'_>,
    p: &Palette,
    live: &super::state::LiveMatrix,
    actions: &mut Vec<AgentUiAction>,
) {
    let server_cap = live
        .model_policy
        .global_max_context_tokens
        .filter(|&v| v > 0);
    let (mut input_text, mut err_msg) = with_agents_ui(|s| {
        if !s.global_ctx_initialized || s.global_ctx_server_cap != server_cap {
            s.global_ctx_initialized = true;
            s.global_ctx_server_cap = server_cap;
            s.global_ctx_text = format_context_input_value(server_cap);
            s.global_ctx_error = None;
        }
        (s.global_ctx_text.clone(), s.global_ctx_error.clone())
    });

    let hover_bg = state_layer_hover(p, false);
    let mut apply_custom = false;

    tonal_section(ui, p).px(20.0).py(16.0).gap(10.0).children(|ui| {
        ui.column().w_fill().gap(2.0).children(|ui| {
            label(ui, type_scale::GROUP, p.text_primary, "全局上下文限制");
            label(
                ui,
                type_scale::SUB,
                p.text_secondary,
                "自动将超过上限的超大上下文模型限制到该值，避免长对话占满费用或触发截断错误；不会放大原本更小的模型。",
            );
        });

        ui.row()
            .w_fill()
            .items_center()
            .flex_wrap()
            .gap(10.0)
            .children(|ui| {
                ui.row()
                    .p(3.0)
                    .gap(2.0)
                    .rounded(size::COMPACT_TRACK_RADIUS)
                    .bg(c(p.surface_container_high))
                    .items_center()
                    .flex_wrap()
                    .children(|ui| {
                        for &(lbl, val) in GLOBAL_CONTEXT_LIMIT_PRESETS {
                            let active = matches_context_preset(server_cap, val);
                            let (_, resp) = ui
                                .row()
                                .h(28.0)
                                .px(12.0)
                                .rounded(size::COMPACT_CONTROL_RADIUS)
                                .items_center()
                                .when(active, |d| d.bg(c(p.primary_container)))
                                .when(!active, |d| d.hover(|h| h.bg(hover_bg)))
                                .children_with_response(|ui| {
                                    label(
                                        ui,
                                        type_scale::SUB,
                                        if active {
                                            p.on_primary_container
                                        } else {
                                            p.text_secondary
                                        },
                                        lbl,
                                    )
                                    .font_weight(weight(if active { 600 } else { 500 }));
                                });
                            pointer_on_hover(ui, &resp);
                            if resp.clicked() && !active {
                                input_text = format_context_input_value(val);
                                err_msg = None;
                                actions.push(AgentUiAction::SaveGlobalContextCap {
                                    current_model_policy: live.model_policy.clone(),
                                    cap: val,
                                });
                            }
                        }
                    });

                let parsed_dirty = parse_context_tokens_input(&input_text)
                    .map(|p_val| p_val != server_cap)
                    .unwrap_or(true);
                let g_resp = ui
                    .text_input(&mut input_text)
                    .placeholder("自定义，如 200K / 524288")
                    .w(196.0)
                    .response();
                if g_resp.changed() {
                    err_msg = None;
                }
                if g_resp.submitted() {
                    apply_custom = true;
                }
                if parsed_dirty && ui.button("应用").outline().clicked() {
                    apply_custom = true;
                }
            });

        if let Some(err) = &err_msg {
            sheet_error_box(ui, p, err);
        }
    });

    if apply_custom {
        match parse_context_tokens_input(&input_text) {
            Ok(parsed) => {
                err_msg = None;
                input_text = format_context_input_value(parsed);
                actions.push(AgentUiAction::SaveGlobalContextCap {
                    current_model_policy: live.model_policy.clone(),
                    cap: parsed,
                });
            }
            Err(msg) => {
                err_msg = Some(msg);
            }
        }
    }

    with_agents_ui(|s| {
        s.global_ctx_text = input_text;
        s.global_ctx_error = err_msg;
    });
}

/// Clean `全局AGENTS.md` tonal section positioned directly above the default governance policy strip.
fn render_global_rules_section(
    ui: &mut Ui<'_>,
    p: &Palette,
    live: &super::state::LiveMatrix,
    actions: &mut Vec<AgentUiAction>,
) {
    let rules = &live.global_rules;
    let has_content = rules.exists && !rules.content.trim().is_empty();
    let path_display = if rules.path.as_os_str().is_empty() {
        "~/.zenpie/config/AGENTS.md".to_string()
    } else {
        rules.path.display().to_string()
    };
    let sync_enabled = live
        .sync
        .as_ref()
        .is_some_and(|s| s.enabled && s.config.sync_agents_md);

    let status_summary = if has_content {
        format!(
            "已配置 · {} · {}",
            format_bytes(rules.bytes as u64),
            if sync_enabled {
                "已开启多设备同步"
            } else if live.active_workspace.is_local() {
                "仅保存在本机"
            } else {
                "保存在当前远程服务器"
            }
        )
    } else if rules.exists {
        "文件为空 · 点击右侧开始编写".to_string()
    } else {
        "尚未创建 · 编写后可同步给所有已选 AI 工具".to_string()
    };

    let preview_lines: Vec<&str> = rules
        .content
        .lines()
        .filter(|l| !l.trim().is_empty())
        .take(4)
        .collect();
    let total_non_empty = rules
        .content
        .lines()
        .filter(|l| !l.trim().is_empty())
        .count();

    tonal_section(ui, p).px(20.0).py(16.0).gap(10.0).children(|ui| {
        ui.row()
            .w_fill()
            .items_center()
            .justify_between()
            .gap(12.0)
            .children(|ui| {
                ui.column().w_fill().gap(2.0).children(|ui| {
                    label(ui, type_scale::GROUP, p.text_primary, "全局AGENTS.md");
                    label(ui, type_scale::SUB, p.text_secondary, &status_summary);
                });
                ui.row().items_center().gap(8.0).children(|ui| {
                    if ui
                        .button(if has_content {
                            "编辑规则"
                        } else {
                            "创建规则"
                        })
                        .outline()
                        .clicked()
                    {
                        actions.push(AgentUiAction::OpenAgentsMd {
                            path_display: path_display.clone(),
                            content: rules.content.clone(),
                        });
                    }
                });
            });

        mono_text(ui, p.text_tertiary(), &path_display).truncate();

        if preview_lines.is_empty() {
            label(
                ui,
                type_scale::SUB,
                p.text_secondary,
                "在这里写下所有 AI 工具通用的协作习惯与约束，同步时会自动写入各工具的规则文件。",
            );
        } else {
            ui.column()
                .w_fill()
                .p(12.0)
                .rounded(8.0)
                .bg(c(p.surface_container_high()))
                .gap(2.0)
                .children(|ui| {
                    for line in &preview_lines {
                        mono_text(ui, p.text_primary, line).truncate();
                    }
                    if total_non_empty > 4 {
                        label(
                            ui,
                            type_scale::SUB,
                            p.text_secondary,
                            format!("共 {total_non_empty} 行规则，点击「编辑规则」查看完整内容"),
                        );
                    }
                });
        }
    });
}

/// Deterministic fingerprint of every live input that can affect an AI tool's planned sync diff.
pub(super) fn agent_sync_fingerprint(live: &super::state::LiveMatrix, row: &LiveAgentRow) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    let aid = canonical_agent_id(&row.plugin_id);

    row.plugin_id.hash(&mut h);
    row.active.hash(&mut h);
    row.detected.hash(&mut h);
    row.last_snapshot.hash(&mut h);

    match row.policy.mode {
        AgentOwnershipMode::Private => 0u8,
        AgentOwnershipMode::Merge => 1u8,
        AgentOwnershipMode::FullTakeover => 2u8,
    }
    .hash(&mut h);
    row.policy.default_model.hash(&mut h);
    row.policy.reasoning_effort.hash(&mut h);
    row.policy.sync_models.hash(&mut h);
    row.policy.sync_mcp.hash(&mut h);
    row.policy.sync_skills.hash(&mut h);
    row.policy.sync_rules.hash(&mut h);

    row.private_state.has_private_rules.hash(&mut h);
    row.private_state.has_managed_rules.hash(&mut h);
    row.private_state.private_mcp_names.hash(&mut h);
    row.private_state.private_skill_names.hash(&mut h);
    row.private_state.managed_skill_names.hash(&mut h);

    live.model_policy.global_max_context_tokens.hash(&mut h);
    live.model_policy
        .per_agent_max_context_tokens
        .get(&aid)
        .hash(&mut h);
    live.model_policy
        .per_agent_reasoning_effort
        .get(&aid)
        .hash(&mut h);

    live.global_rules.exists.hash(&mut h);
    live.global_rules.bytes.hash(&mut h);
    live.global_rules.content.hash(&mut h);

    for base in &live.rows {
        let eff = live.drafts.get(&row_key(base)).unwrap_or(base);
        eff.plugin_id.hash(&mut h);
        eff.assignment.id.hash(&mut h);
        eff.assignment.enabled.hash(&mut h);
        match &eff.assignment.targets {
            zenpie_decl::Targets::Global => 0u8.hash(&mut h),
            zenpie_decl::Targets::Specific { agents } => {
                1u8.hash(&mut h);
                agents.hash(&mut h);
            }
            _ => 2u8.hash(&mut h),
        }
    }
    for srv in &live.mcp_servers {
        srv.id.hash(&mut h);
        srv.url.hash(&mut h);
        srv.label.hash(&mut h);
        srv.auth_pool.hash(&mut h);
    }
    live.detailed_models.len().hash(&mut h);
    for m in &live.detailed_models {
        m.id.hash(&mut h);
        m.owned_by.hash(&mut h);
        m.reasoning_efforts.hash(&mut h);
    }
    live.provider_models.updated_at.hash(&mut h);
    if let Ok(router_json) = serde_json::to_string(&live.router_settings) {
        router_json.hash(&mut h);
    }

    h.finish()
}

/// Determine whether the `预览变更` / `解除同步` header button should be enabled for `row`.
pub(super) fn resolve_agent_has_pending_changes(
    live: &super::state::LiveMatrix,
    row: &LiveAgentRow,
) -> bool {
    if let Some(&(_, has_changes)) = live.agent_pending_changes.get(&row.plugin_id) {
        return has_changes;
    }
    // Before the first probe returns: already-synced tools default to clean (disabled),
    // while never-synced tools in Merge/FullTakeover stay enabled until probed.
    let sel_synced = row.last_snapshot.is_some()
        || row.private_state.has_managed_rules
        || !row.private_state.managed_skill_names.is_empty();
    match row.policy.mode {
        AgentOwnershipMode::Private => sel_synced,
        AgentOwnershipMode::Merge | AgentOwnershipMode::FullTakeover => !sel_synced,
    }
}
