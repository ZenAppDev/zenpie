//! Live AI Tools 2-subpage workspace (`AI 工具` -> `工具配置` + `默认策略`):
//! - `PageId::Agents` (`工具配置`): Full-height 2-pane Master-Detail tool selector & tabbed
//!   tool detail workspace with 520px floating preview/model drawers.
//! - `PageId::AgentDefaults` (`默认策略`): Dedicated global policy form (global context cap,
//!   default web search mode, batch default integration policy) with zero cross-page duplication.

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
use model_picker::{ModelPickerEntry, build_model_picker_entries_for_router, resolve_model_entry};
use sections::{
    render_agent_rail_item, render_agent_router_missing_banner,
    render_global_context_limit_section, render_global_strategy_strip,
    render_web_search_mode_section, web_search_short_label,
};
use sheets::{AgentDefaultModelSheetState, clear_agent_sheet_states, render_agent_model_sheet};

use super::ShellView;
use super::components::{
    c, empty_state_card, floating_page_drawer, hairline_h, label, page_header_bar,
    page_header_bar_with_title_slot, pointer_on_hover, scroll_column, segmented_control,
    state_layer_hover, tonal_section, weight,
};
use super::models::resolve_router_engine_availability;
use crate::agent_sync::{
    AgentOwnershipMode, AgentSyncPolicy, available_agent_models_with_keypools,
};
use crate::matrix::MatrixRow;
use crate::plugins::PluginHost;
use crate::session::LiveAgentRow;
use crate::tokens::{sidebar_collapsed, size, type_scale};

#[cfg(test)]
#[derive(Debug, Clone, Default)]
pub(super) struct AgentsLayoutProbe {
    pub(super) rail_rect: Option<cpui::Rect>,
    pub(super) detail_card_rect: Option<cpui::Rect>,
    pub(super) config_subcard_rect: Option<cpui::Rect>,
    pub(super) context_row_rect: Option<cpui::Rect>,
    pub(super) last_config_row_rect: Option<cpui::Rect>,
    pub(super) defaults_ctx_card_rect: Option<cpui::Rect>,
    pub(super) defaults_web_card_rect: Option<cpui::Rect>,
    pub(super) defaults_policy_card_rect: Option<cpui::Rect>,
    pub(super) collapsed_switcher_rect: Option<cpui::Rect>,
}

#[cfg(test)]
std::thread_local! {
    pub(super) static LAST_AGENTS_PROBE: std::cell::RefCell<AgentsLayoutProbe> =
        std::cell::RefCell::new(AgentsLayoutProbe::default());
}

/// Unified decimal context window presets shared with tray popover & model policy controls.
pub(super) const AGENT_CONTEXT_PRESETS: &[(&str, u64)] = crate::tray::TRAY_CONTEXT_PRESETS;

pub(super) const GLOBAL_CONTEXT_LIMIT_PRESETS: &[(&str, Option<u64>)] = &[
    ("不限制", None),
    ("128K", Some(128_000)),
    ("200K", Some(200_000)),
    ("256K", Some(256_000)),
    ("512K", Some(512_000)),
    ("1M", Some(1_000_000)),
];

pub(super) const AGENT_WEB_SEARCH_MODES: [(WebSearchMode, &str, &str); 4] = [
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
struct AgentsUiState {
    selected_agent: Option<String>,
    search_query: String,
    detail_tab: AgentDetailTab,
    custom_mcp_agents: BTreeMap<String, bool>,
    custom_skills_agents: BTreeMap<String, bool>,
    pending_probed: BTreeMap<String, u64>,
    global_ctx_initialized: bool,
    global_ctx_server_cap: Option<u64>,
    global_ctx_text: String,
    global_ctx_error: Option<String>,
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

/// Clear workspace-scoped AI tool UI state when switching between local and remote workspaces.
pub(in crate::ui) fn reset_agents_ui_for_workspace_switch() {
    with_agents_ui(|ui_st| {
        *ui_st = AgentsUiState::default();
    });
}

/// Deferred UI action emitted inside `live_agents` closures and applied cleanly on `&mut ShellView`.
enum AgentUiAction {
    Redetect,
    GotoDefaults,
    GotoTools,
    OpenPluginsMarketplace,
    OpenRouterMarketplace,
    OpenCorePlugins,
    EnableRouterPlugin {
        id: String,
        host: PluginHost,
    },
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

pub(super) fn canonical_agent_id(plugin_id: &str) -> String {
    crate::agent_labels::canonical_agent_key(plugin_id)
}

pub(super) fn friendly_tool_name(plugin_id: &str, fallback_name: &str) -> String {
    crate::agent_labels::resolve_agent_label_with_fallback(plugin_id, fallback_name)
}

/// Split installed agent plugins into `(detected_active_rows, undetected_or_disabled_rows)`.
pub(super) fn partition_installed_agent_rows(
    rows: &[LiveAgentRow],
) -> (Vec<&LiveAgentRow>, Vec<&LiveAgentRow>) {
    let detected = rows.iter().filter(|r| r.active && r.detected).collect();
    let other = rows.iter().filter(|r| !r.active || !r.detected).collect();
    (detected, other)
}

/// Format token counts compactly (`512000` / `524288 -> 512K`, `200000 -> 200K`, `1000000` / `1048576 -> 1M`).
pub(super) use crate::ui::key_sheet::format_context_tokens;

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

    /// Live `AI 工具 → 工具配置` page (`PageId::Agents`):
    /// full-height 2-pane Master-Detail tool browser & tabbed tool workspace, plus 520px floating drawers.
    pub(super) fn live_agents(&mut self, ui: &mut Ui<'_>) {
        #[cfg(test)]
        LAST_AGENTS_PROBE.with(|slot| *slot.borrow_mut() = AgentsLayoutProbe::default());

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
                        "工具配置",
                        Some("逐一配置各款 AI 编程工具的模型、思考强度、上下文与 MCPs / 技能 / 规则同步"),
                        |_| {},
                    );
                    tonal_section(ui, &p).p(20.0).children(|ui| {
                        label(ui, type_scale::SUB, p.text_secondary, "正在连接本地服务…");
                    });
                });
            return;
        };

        let (selected_agent_pref, mut search_query, detail_tab) = with_agents_ui(|s| {
            (
                s.selected_agent.clone(),
                s.search_query.clone(),
                s.detail_tab,
            )
        });

        let viewport_w = ui.window_size().0;
        let effective_collapsed = self.sidebar_collapsed || sidebar_collapsed(viewport_w);
        let sidebar_w = if effective_collapsed {
            size::SIDEBAR_COLLAPSED_W
        } else {
            size::SIDEBAR_W
        };
        let content_avail = (viewport_w - sidebar_w - 2.0 * size::CONTENT_PAD.1).max(320.0);
        let stack_panes = content_avail < 700.0;
        let rail_w = if content_avail >= 980.0 { 276.0 } else { 248.0 };

        let allow_escape = !self.palette_open && !self.remote_sheet_open;
        let mut actions = Vec::new();
        let mut next_selected_agent: Option<String> = None;
        let mut router_blocked_outer = false;

        ui.column().fill().overflow_hidden().children(|ui| {
            ui.column()
                .fill()
                .overflow_hidden()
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
                    let (detected_rows, inactive_rows) =
                        partition_installed_agent_rows(&live.agent_rows);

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

                    // 1. Pinned Page Header Bar (title + inline refresh + collapsed-sidebar subpage switch)
                    let mut redetect_clicked = false;
                    let mut switch_to_defaults = false;
                    page_header_bar_with_title_slot(
                        ui,
                        &p,
                        "工具配置",
                        Some(if is_local {
                            "逐一配置各款 AI 编程工具的模型、思考强度、上下文与 MCPs / 技能 / 规则同步，写入前可预览差异并自动备份"
                        } else {
                            "正在编辑远程服务器的各工具同步策略；本机工具文件写入已锁定"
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
                            if effective_collapsed {
                                let (picked, sw_resp) =
                                    ui.row().items_center().children_with_response(|ui| {
                                        segmented_control(ui, &p, &["工具配置", "默认策略"], 0)
                                    });
                                #[cfg(test)]
                                LAST_AGENTS_PROBE.with(|slot| {
                                    slot.borrow_mut().collapsed_switcher_rect =
                                        Some(sw_resp.rect());
                                });
                                #[cfg(not(test))]
                                let _ = sw_resp;
                                if picked == Some(1) {
                                    switch_to_defaults = true;
                                }
                            }
                        },
                    );
                    if redetect_clicked {
                        actions.push(AgentUiAction::Redetect);
                    }
                    if switch_to_defaults {
                        actions.push(AgentUiAction::GotoDefaults);
                    }

                    if router_blocked {
                        render_agent_router_missing_banner(
                            ui,
                            &p,
                            &router_availability,
                            &mut actions,
                        );
                    }

                    // 2. Full-height 2-pane Master-Detail workspace (zero global cards below!)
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

                        // Shared model catalog lookup for scannable 2-line rail items.
                        let catalog_entries = build_model_picker_entries_for_router(
                            &live.detailed_models,
                            &live.provider_models,
                            &live.router_settings,
                            &live.model_policy,
                            "",
                            Some(live.keypools.as_slice()),
                            !router_blocked,
                        );
                        let rail_subtitle_for = |row: &LiveAgentRow| -> String {
                            if !row.active {
                                return "已停用".to_string();
                            }
                            if !row.detected {
                                return "本机未安装".to_string();
                            }
                            if row.policy.mode == AgentOwnershipMode::Private {
                                return "不接管".to_string();
                            }
                            let pinned = row
                                .policy
                                .default_model
                                .as_deref()
                                .map(str::trim)
                                .filter(|s| !s.is_empty());
                            let eff = pinned.or(gateway_default_model.as_deref());
                            match eff {
                                Some(mid) => resolve_model_entry(mid, &catalog_entries)
                                    .map(|e| e.display_model.clone())
                                    .unwrap_or_else(|| mid.to_string()),
                                None => "未配置默认模型".to_string(),
                            }
                        };

                        let global_ctx_lbl = live
                            .model_policy
                            .global_max_context_tokens
                            .filter(|&v| v > 0)
                            .map(format_context_tokens)
                            .unwrap_or_else(|| "不限".to_string());
                        let global_search_lbl = web_search_short_label(live.web_search_policy.mode);
                        let global_summary_line =
                            format!("上限 {global_ctx_lbl} · 联网 {global_search_lbl}");

                        let render_rail = |ui: &mut Ui<'_>,
                                           search_query: &mut String,
                                           next_selected_agent: &mut Option<String>,
                                           actions: &mut Vec<AgentUiAction>| {
                            let rail = tonal_section(ui, &p).p(14.0).gap(12.0);
                            let rail = if stack_panes {
                                rail.w_fill()
                            } else {
                                rail.w(rail_w).h_fill().overflow_hidden()
                            };
                            let (_, rail_resp) = rail.children_with_response(|ui| {
                                ui.row()
                                    .w_fill()
                                    .flex_wrap()
                                    .items_center()
                                    .justify_between()
                                    .gap(8.0)
                                    .children(|ui| {
                                        ui.row().min_w(0.0).items_center().gap(6.0).children(
                                            |ui| {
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
                                            },
                                        );
                                        if ui
                                            .button("添加工具")
                                            .icon(IconName::Plus)
                                            .outline()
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

                                let render_tool_list =
                                    |ui: &mut Ui<'_>, next_selected_agent: &mut Option<String>| {
                                        if filtered_detected.is_empty()
                                            && filtered_inactive.is_empty()
                                        {
                                            ui.row()
                                                .w_fill()
                                                .py(18.0)
                                                .justify_center()
                                                .children(|ui| {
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
                                                    let sub = rail_subtitle_for(row);
                                                    if render_agent_rail_item(
                                                        ui, &p, live, row, &sub, is_sel,
                                                    ) {
                                                        *next_selected_agent =
                                                            Some(row.plugin_id.clone());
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
                                                        let sub = rail_subtitle_for(row);
                                                        if render_agent_rail_item(
                                                            ui, &p, live, row, &sub, is_sel,
                                                        ) {
                                                            *next_selected_agent =
                                                                Some(row.plugin_id.clone());
                                                        }
                                                    }
                                                }
                                            });
                                        }
                                    };

                                if stack_panes {
                                    render_tool_list(ui, next_selected_agent);
                                } else {
                                    scroll_column(ui).gap(4.0).children(|ui| {
                                        render_tool_list(ui, next_selected_agent);
                                    });
                                }

                                // Compact pinned footer linking to `默认策略` (zero duplicated controls or truncation)
                                hairline_h(ui, &p);
                                let footer_hover = state_layer_hover(&p, false);
                                ui.column().w_fill().gap(4.0).children(|ui| {
                                    ui.row()
                                        .w_fill()
                                        .items_center()
                                        .justify_between()
                                        .gap(6.0)
                                        .children(|ui| {
                                            label(
                                                ui,
                                                type_scale::CAPTION,
                                                p.text_tertiary(),
                                                "全局默认",
                                            );
                                            let (_, link_resp) = ui
                                                .row()
                                                .px(6.0)
                                                .py(2.0)
                                                .rounded(6.0)
                                                .hover(|s| s.bg(footer_hover))
                                                .items_center()
                                                .gap(4.0)
                                                .children_with_response(|ui| {
                                                    label(
                                                        ui,
                                                        type_scale::CAPTION,
                                                        p.accent_text(),
                                                        "默认策略",
                                                    )
                                                    .font_weight(weight(500));
                                                    ui.icon(IconName::ArrowRight)
                                                        .size(11.0)
                                                        .text_color(c(p.accent_text()));
                                                });
                                            ui.tooltip(
                                                &link_resp,
                                                "前往「AI 工具 → 默认策略」调整全局上下文、联网搜索与批量接入策略",
                                            );
                                            pointer_on_hover(ui, &link_resp);
                                            if link_resp.clicked() {
                                                actions.push(AgentUiAction::GotoDefaults);
                                            }
                                        });
                                    label(
                                        ui,
                                        type_scale::CAPTION,
                                        p.text_secondary,
                                        &global_summary_line,
                                    )
                                    .w_fill()
                                    .tabular_nums(true)
                                    .truncate();
                                });
                            });
                            #[cfg(test)]
                            LAST_AGENTS_PROBE.with(|slot| {
                                slot.borrow_mut().rail_rect = Some(rail_resp.rect());
                            });
                            #[cfg(not(test))]
                            let _ = rail_resp;
                        };

                        let render_detail = |ui: &mut Ui<'_>, actions: &mut Vec<AgentUiAction>| {
                            let col = ui.column().w_fill().min_w(0.0).gap(16.0);
                            let col = if stack_panes {
                                col
                            } else {
                                col.h_fill().overflow_hidden()
                            };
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
                                            has_pending_changes: selected_probe.unwrap_or(false),
                                            fill_height: !stack_panes,
                                        },
                                        actions,
                                    );
                                }
                            });
                        };

                        if stack_panes {
                            scroll_column(ui).pb(size::CONTENT_PAD.0).gap(16.0).children(|ui| {
                                render_rail(
                                    ui,
                                    &mut search_query,
                                    &mut next_selected_agent,
                                    &mut actions,
                                );
                                render_detail(ui, &mut actions);
                            });
                        } else {
                            ui.row()
                                .fill()
                                .min_w(0.0)
                                .min_h(0.0)
                                .pb(size::CONTENT_PAD.0)
                                .items_stretch()
                                .gap(16.0)
                                .children(|ui| {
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
            let sheet_shown = !router_blocked_outer
                && render_agent_model_sheet(ui, &p, &tx_for_sheets, allow_escape);
            if !sheet_shown
                && let Some(live) = self.live.as_ref()
                && let Some((pid, preview)) = &live.agent_preview
            {
                if allow_escape && ui.take_key(Key::Escape) {
                    drawer_actions.push(AgentUiAction::ClosePreview);
                }
                let drawer = floating_page_drawer(ui, &p, 0.0, 1.0, |ui| {
                    drawer::render_agent_preview_drawer(
                        ui,
                        &p,
                        live,
                        pid,
                        preview,
                        &mut drawer_actions,
                    );
                });
                if drawer.outside_clicked {
                    drawer_actions.push(AgentUiAction::ClosePreview);
                }
            }
            for action in drawer_actions {
                self.handle_agent_action(action);
            }
        });
    }

    /// Live `AI 工具 → 默认策略` page (`PageId::AgentDefaults`):
    /// dedicated form for cross-tool global context cap, default web search mode,
    /// and batch default integration policy.
    pub(super) fn live_agent_defaults(&mut self, ui: &mut Ui<'_>) {
        #[cfg(test)]
        LAST_AGENTS_PROBE.with(|slot| *slot.borrow_mut() = AgentsLayoutProbe::default());

        let p = *self.palette();
        let mcp_enabled = self.is_mcp_enabled();
        let skills_enabled = self.is_skills_enabled();
        let viewport_w = ui.window_size().0;
        let effective_collapsed = self.sidebar_collapsed || sidebar_collapsed(viewport_w);
        let sidebar_w = if effective_collapsed {
            size::SIDEBAR_COLLAPSED_W
        } else {
            size::SIDEBAR_W
        };
        let content_avail = (viewport_w - sidebar_w - 2.0 * size::CONTENT_PAD.1).max(320.0);

        if self.live.is_none() {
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
                        "默认策略",
                        Some(
                            "统一配置所有 AI 工具共享的上下文上限、默认联网搜索方式与批量接入策略",
                        ),
                        |_| {},
                    );
                    tonal_section(ui, &p).p(20.0).children(|ui| {
                        label(ui, type_scale::SUB, p.text_secondary, "正在连接本地服务…");
                    });
                });
            return;
        }

        let mut actions = Vec::new();
        ui.column()
            .fill()
            .overflow_hidden()
            .pt(size::CONTENT_PAD.0)
            .px(size::CONTENT_PAD.1)
            .gap(16.0)
            .children(|ui| {
                let Some(live) = self.live.as_ref() else {
                    return;
                };
                let (detected_rows, _) = partition_installed_agent_rows(&live.agent_rows);
                let mut switch_to_tools = false;

                page_header_bar(
                    ui,
                    &p,
                    "默认策略",
                    Some("统一配置所有 AI 工具共享的上下文上限、默认联网搜索方式与批量接入策略；单个工具可在「工具配置」中单独覆盖"),
                    |ui| {
                        if effective_collapsed {
                            let (picked, sw_resp) =
                                ui.row().items_center().children_with_response(|ui| {
                                    segmented_control(ui, &p, &["工具配置", "默认策略"], 1)
                                });
                            #[cfg(test)]
                            LAST_AGENTS_PROBE.with(|slot| {
                                slot.borrow_mut().collapsed_switcher_rect = Some(sw_resp.rect());
                            });
                            #[cfg(not(test))]
                            let _ = sw_resp;
                            if picked == Some(0) {
                                switch_to_tools = true;
                            }
                        }
                    },
                );
                if switch_to_tools {
                    actions.push(AgentUiAction::GotoTools);
                }

                scroll_column(ui).pb(size::CONTENT_PAD.0).gap(16.0).children(|ui| {
                    render_global_context_limit_section(
                        ui,
                        &p,
                        live,
                        &detected_rows,
                        &mut actions,
                    );
                    render_web_search_mode_section(ui, &p, live, content_avail, &mut actions);
                    render_global_strategy_strip(
                        ui,
                        &p,
                        &detected_rows,
                        mcp_enabled,
                        skills_enabled,
                        &mut actions,
                    );
                });
            });

        for action in actions {
            self.handle_agent_action(action);
        }
    }
}
