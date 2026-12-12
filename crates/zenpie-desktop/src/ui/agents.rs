//! Live AI Tools page (`AI 工具`): top global default strategy strip, 2-pane Master-Detail
//! tool selector & tabbed tool detail workspace, global `AGENTS.md` rules section, and unified
//! 520px in-page floating drawers for preview/rollback, model selection, and rules editing.

mod actions;
mod detail;
mod detail_tabs;
mod drawer;
mod model_picker;
mod row;
mod sections;
mod sheets;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod visual_tests;

use std::collections::BTreeMap;
use std::sync::{LazyLock, Mutex};

use cpui::{Key, Ui};
use cpui_icons::IconName;
use zenpie_api::{ModelPolicyDto, WebSearchMode};

use actions::{agent_sync_fingerprint, resolve_agent_has_pending_changes};
use detail::{AgentDetailTab, AgentDetailViewFlags, render_agent_detail_card};
use model_picker::{ModelPickerEntry, build_model_picker_entries_for_router};
use sections::{
    render_agent_rail_item, render_agent_router_missing_banner,
    render_global_context_limit_section, render_global_rules_section, render_global_strategy_strip,
    render_web_search_mode_section,
};
use sheets::{
    AgentDefaultModelSheetState, AgentsMdSheetState, clear_agent_sheet_states,
    render_agent_model_sheet, render_agents_md_sheet,
};

use super::ShellView;
use super::components::{
    c, empty_state_card, floating_page_drawer, label, page_header_bar,
    page_header_bar_with_title_slot, scroll_column, tonal_section,
};
use super::models::resolve_router_engine_availability;
use crate::agent_sync::{
    AgentOwnershipMode, AgentSyncPolicy, available_agent_models_with_keypools,
};
use crate::matrix::MatrixRow;
use crate::plugins::PluginHost;
use crate::session::LiveAgentRow;
use crate::tokens::{sidebar_collapsed, size, type_scale};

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

pub(super) const GLOBAL_CONTEXT_LIMIT_PRESETS: &[(&str, Option<u64>)] = &[
    ("不限制", None),
    ("128K", Some(131_072)),
    ("200K", Some(200_000)),
    ("256K", Some(262_144)),
    ("512K", Some(524_288)),
    ("1M", Some(1_048_576)),
];

pub(super) const AGENT_WEB_SEARCH_MODES: [(WebSearchMode, &str); 4] = [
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
        "agent-omp" => return "Oh My Pi".to_string(),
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
}
