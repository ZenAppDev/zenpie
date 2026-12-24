mod actions;
pub mod attribution;
pub mod detail;
pub mod detail_tabs;
pub mod launch_card;
pub mod model_list;
pub mod model_picker;
pub mod row;
pub mod sections;
pub mod sheets;
pub mod tier_models;

use super::ShellView;
use super::components::{
    ContainerDynExt, c, c_alpha, dot, empty_state_card, filter_chip, label, modal_window_sized,
    padded_page, page_header_bar, pointer_on_hover, scroll_column, segmented_control,
    state_layer_hover, status_pill, tonal_section, weight,
};
use super::models::resolve_router_engine_availability;
use super::models::route_catalog::effective_router_settings_value;
use crate::agent_labels::AgentModelSupport;
use crate::agent_sync::{
    AgentOwnershipMode, AgentSyncPolicy, available_agent_models_with_keypools,
};
use crate::matrix::MatrixRow;
use crate::pages::Status;
use crate::session::LiveAgentRow;
use crate::tokens::{Palette, grid_columns, sidebar_collapsed, size, type_scale};
pub use crate::ui::key_sheet::format_context_tokens;
use crate::ui::motion::modal_progress;
use crate::ui::state::LiveMatrix;
use crate::ui::svg_icon::plugin_icon_badge;
use actions::{agent_sync_fingerprint, resolve_agent_has_pending_changes};
use attribution::{AgentAttributionSheetState, render_agent_attribution_sheet};
use cpui::Ui;
use cpui_icons::IconName;
use detail::{AgentDetailTab, AgentDetailViewFlags, render_agent_detail_card};
use model_list::{AgentModelListSheetState, render_agent_model_list_sheet};
use model_picker::{
    ModelPickerEntry, ModelPickerInput, build_model_picker_entries_for_router, resolve_model_entry,
};
pub use row::inline_choice_pill;
use sections::{
    render_global_context_limit_section, render_global_strategy_strip,
    render_web_search_mode_section,
};
use sheets::{AgentDefaultModelSheetState, clear_agent_sheet_states, render_agent_model_sheet};
use std::collections::BTreeMap;
use std::sync::{LazyLock, Mutex};
use tier_models::{AgentTierSheetState, render_agent_tier_sheet};
use zenpie_api::{ModelPolicyDto, WebSearchMode};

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
    pub modal_agent: Option<String>,
    pub filter_idx: usize,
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
    pub model_list_sheet: Option<AgentModelListSheetState>,
    pub tier_sheet: Option<AgentTierSheetState>,
    pub attribution_sheet: Option<AgentAttributionSheetState>,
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
    with_agents_ui(|s| *s = AgentsUiState::default());
}

pub enum AgentUiAction {
    Redetect,
    GotoDefaults,
    GotoTools,
    CloseDetail,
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
    OpenModelListSheet {
        plugin_id: String,
        agent_name: String,
        policy: AgentSyncPolicy,
        gateway_default: Option<String>,
        entries: Vec<ModelPickerEntry>,
    },
    ApplyModelList {
        plugin_id: String,
        policy: AgentSyncPolicy,
    },
    OpenTierSheet {
        plugin_id: String,
        agent_name: String,
        policy: AgentSyncPolicy,
        entries: Vec<ModelPickerEntry>,
    },
    OpenAttributionSheet {
        plugin_id: String,
        agent_name: String,
        policy: AgentSyncPolicy,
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
    ProbePending {
        plugin_id: String,
        policy: AgentSyncPolicy,
        fingerprint: u64,
    },
    RollbackSync {
        plugin_id: String,
        snapshot: String,
    },
    CopyLaunchCommand {
        plugin_id: String,
    },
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
    (
        rows.iter().filter(|r| r.active && r.detected).collect(),
        rows.iter().filter(|r| !r.active || !r.detected).collect(),
    )
}

pub fn effort_display_label(level: &str, has_both_off_and_none: bool) -> String {
    let low = level.trim().to_ascii_lowercase();
    match low.as_str() {
        "none" if !has_both_off_and_none => "off".into(),
        _ => low,
    }
}

#[inline(never)]
fn render_connecting(ui: &mut Ui<'_>, p: &Palette, title: &str, subtitle: &str) {
    padded_page(ui).gap(16.0).show(|ui| {
        page_header_bar(ui, p, title, Some(subtitle), |_| {});
        tonal_section(ui, p).p(20.0).show(|ui| {
            label(ui, type_scale::SUB, p.text_secondary, "正在连接本地服务…");
        });
    });
}

fn agent_subtitle(
    row: &LiveAgentRow,
    mcp_enabled: bool,
    skills_enabled: bool,
    gateway_default: Option<&str>,
    catalog: &[ModelPickerEntry],
) -> String {
    if !row.active {
        return "已停用".into();
    }
    if !row.detected {
        return "本机未安装".into();
    }
    if row.policy.mode == AgentOwnershipMode::Private {
        return "未接管".into();
    }
    match row.capabilities.model_support {
        AgentModelSupport::None => {
            let mut dims = Vec::new();
            if mcp_enabled && row.capabilities.supports_mcp && row.policy.sync_mcp {
                dims.push("MCPs");
            }
            if skills_enabled && row.policy.sync_skills {
                dims.push("技能");
            }
            if row.rules_support.global_path.is_some() && row.policy.sync_rules {
                dims.push("规则");
            }
            if dims.is_empty() {
                "不接入模型".into()
            } else {
                dims.join(" · ")
            }
        }
        AgentModelSupport::Manual => "手动配置模型".into(),
        AgentModelSupport::Sync => {
            if !row.policy.sync_models {
                return "保持原有模型配置".into();
            }
            let pinned = row
                .policy
                .default_model
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty());
            match pinned.or(gateway_default) {
                Some(mid) => {
                    let name =
                        resolve_model_entry(mid, catalog).map_or(mid, |e| e.display_model.as_str());
                    desktop_model::model_names::display_model_name(name)
                }
                None => "未选择模型".into(),
            }
        }
    }
}

fn render_agent_grid_card(
    ui: &mut Ui<'_>,
    p: &Palette,
    live: &LiveMatrix,
    row: &LiveAgentRow,
    subtitle: &str,
) -> bool {
    let display_name = friendly_tool_name(&row.plugin_id, &row.name);
    let hover_bg = state_layer_hover(p, false);
    let (pill_st, pill_lbl) = if !row.active {
        (Status::Idle, "已停用")
    } else if !row.detected {
        (Status::Idle, "本机未安装")
    } else if row.policy.mode == AgentOwnershipMode::FullTakeover
        && row.private_state.has_any_private()
    {
        (Status::Warn, "覆盖本地")
    } else if row.policy.mode == AgentOwnershipMode::Private {
        (Status::Idle, "未接管")
    } else {
        (Status::Ok, "已接管")
    };
    let dot_st = if !row.active || !row.detected || row.policy.mode == AgentOwnershipMode::Private {
        Status::Idle
    } else {
        Status::Ok
    };
    let (_, resp) = ui
        .column()
        .w_fill()
        .min_w(0.0)
        .p(16.0)
        .gap(10.0)
        .rounded(size::CARD_RADIUS)
        .bg(c(p.elevated))
        .border(1.0, c(p.hairline))
        .hover(|s| s.bg(hover_bg))
        .show_with_response(|ui| {
            ui.row()
                .w_fill()
                .items_center()
                .justify_between()
                .gap(10.0)
                .show(|ui| {
                    ui.row().min_w(0.0).items_center().gap(10.0).show(|ui| {
                        plugin_icon_badge(
                            ui,
                            p,
                            &row.plugin_id,
                            live.plugin_icon_svg(&row.plugin_id),
                            IconName::Terminal,
                            26.0,
                        );
                        ui.column().min_w(0.0).gap(2.0).show(|ui| {
                            label(ui, type_scale::BODY, p.text_primary, &display_name)
                                .font_weight(weight(600))
                                .truncate();
                            ui.row().items_center().gap(5.0).show(|ui| {
                                dot(ui, p, dot_st);
                                label(ui, type_scale::CAPTION, p.text_secondary, subtitle)
                                    .truncate();
                            });
                        });
                    });
                    status_pill(ui, p, pill_st, pill_lbl);
                });
        });
    pointer_on_hover(ui, &resp);
    resp.clicked()
}

fn render_agent_grid(
    ui: &mut Ui<'_>,
    p: &Palette,
    live: &LiveMatrix,
    (rows, cols): (&[&LiveAgentRow], u32),
    (mcp_enabled, skills_enabled): (bool, bool),
    (gw_default, catalog): (Option<&str>, &[ModelPickerEntry]),
    open_modal: &mut Option<String>,
) {
    ui.grid_cols(cols)
        .w_fill()
        .gap(size::GRID_GAP)
        .items_stretch()
        .show(|ui| {
            for row in rows {
                let sub = agent_subtitle(row, mcp_enabled, skills_enabled, gw_default, catalog);
                ui.key(row.plugin_id.as_str(), |ui| {
                    if render_agent_grid_card(ui, p, live, row, &sub) {
                        *open_modal = Some(row.plugin_id.clone());
                    }
                });
            }
        });
}

impl ShellView {
    pub(super) fn clear_agent_sheets(&mut self) {
        with_agents_ui(|s| s.modal_agent = None);
        clear_agent_sheet_states();
    }

    pub(super) fn live_agents(&mut self, ui: &mut Ui<'_>) {
        let p = *self.palette();
        let mcp_enabled = self.is_mcp_enabled();
        let skills_enabled = self.is_skills_enabled();
        if let Some(live) = &mut self.live
            && let Some(target_pid) = live.pending_focus_agent.take()
        {
            with_agents_ui(|s| s.modal_agent = Some(target_pid));
        }
        if self.live.is_none() {
            render_connecting(
                ui,
                &p,
                "AI 工具",
                "点击任意 AI 工具卡片，在对话框中配置模型、MCPs、技能与同步策略",
            );
            return;
        }

        let (modal_pref, mut filter_idx, mut search_query, detail_tab, sub_open) =
            with_agents_ui(|s| {
                (
                    s.modal_agent.clone(),
                    s.filter_idx,
                    s.search_query.clone(),
                    s.detail_tab,
                    s.model_sheet.is_some()
                        || s.model_list_sheet.is_some()
                        || s.tier_sheet.is_some()
                        || s.attribution_sheet.is_some(),
                )
            });
        let cols = grid_columns(ui.window_size().0) as u32;
        let allow_escape = !self.palette_open && !self.remote_sheet_open;
        let reduce_motion = self.reduce_motion();
        let mut actions = Vec::new();
        let mut open_modal_agent = None;
        let mut close_modal = false;

        ui.column().fill().bg(c(p.canvas)).overflow_hidden().show(|ui| {
            let Some(live) = self.live.as_ref() else { return };
            let is_local = live.active_workspace.is_local();
            let router_active = !resolve_router_engine_availability(live.router_status.as_ref(), live.local_plugins.as_ref()).is_blocked();
            let eff_router = effective_router_settings_value(&live.router_config, &live.router_settings);
            let gw_default = router_active
                .then(|| available_agent_models_with_keypools(&eff_router, &live.provider_models, Some(&live.keypools)).0)
                .flatten();
            let (detected, inactive) = partition_installed_agent_rows(&live.agent_rows);
            let modal_row = modal_pref.as_deref().and_then(|id| live.agent_rows.iter().find(|r| r.plugin_id == id));
            let modal_probe = modal_row.and_then(|sel| {
                if !sel.active || !sel.detected {
                    return None;
                }
                if sel.policy.mode == AgentOwnershipMode::Private {
                    return Some(false);
                }
                let fp = agent_sync_fingerprint(live, sel);
                if is_local {
                    let checked = live.agent_pending_changes.get(&sel.plugin_id).is_some_and(|&(f, _)| f == fp);
                    let probed = with_agents_ui(|s| s.pending_probed.get(&sel.plugin_id).copied() == Some(fp));
                    if !checked && !probed {
                        with_agents_ui(|s| s.pending_probed.insert(sel.plugin_id.clone(), fp));
                        actions.push(AgentUiAction::ProbePending {
                            plugin_id: sel.plugin_id.clone(),
                            policy: sel.policy.clone(),
                            fingerprint: fp,
                        });
                    }
                }
                Some(resolve_agent_has_pending_changes(live, sel))
            });
            let entries_for = |agent_id: &str| {
                build_model_picker_entries_for_router(ModelPickerInput {
                    detailed_models: &live.detailed_models,
                    provider_models: &live.provider_models,
                    router_settings: &eff_router,
                    model_policy: &live.model_policy,
                    agent_id,
                    keypools: Some(&live.keypools),
                    peers: &live.peers,
                    router_active,
                })
            };
            let catalog = entries_for("");

            padded_page(ui).gap(14.0).show(|ui| {
                page_header_bar(ui, &p, "AI 工具", Some("点击任意 AI 工具卡片，在对话框中配置模型、MCPs、技能与同步策略"), |ui| {
                    if is_local && ui.button("重新检测").icon(IconName::Refresh).outline().clicked() {
                        actions.push(AgentUiAction::Redetect);
                    }
                    if ui.button("+ 添加 AI 工具").primary().clicked() {
                        actions.push(AgentUiAction::OpenPluginsMarketplace);
                    }
                });
                if live.agent_rows.is_empty() {
                    empty_state_card(ui, &p, IconName::Wrench, "还没有已安装的 AI 工具插件", "前往插件管理安装所需 AI 工具接入插件，即可一键同步模型、MCPs 与全局规则。", |ui| {
                        if ui.button("浏览 AI 工具插件").primary().clicked() {
                            actions.push(AgentUiAction::OpenPluginsMarketplace);
                        }
                    });
                    return;
                }

                let q = search_query.trim().to_ascii_lowercase();
                let matches_q = |r: &&LiveAgentRow| {
                    q.is_empty()
                        || [friendly_tool_name(&r.plugin_id, &r.name), r.plugin_id.clone(), r.name.clone()]
                            .iter()
                            .any(|s| s.to_ascii_lowercase().contains(&q))
                };
                let f_detected: Vec<&LiveAgentRow> = detected
                    .iter()
                    .copied()
                    .filter(matches_q)
                    .filter(|r| match filter_idx {
                        2 => r.policy.mode != AgentOwnershipMode::Private,
                        3 => false,
                        _ => true,
                    })
                    .collect();
                let f_inactive: Vec<&LiveAgentRow> = inactive
                    .iter()
                    .copied()
                    .filter(matches_q)
                    .filter(|_| matches!(filter_idx, 0 | 3))
                    .collect();
                let taken_cnt = detected.iter().filter(|r| r.policy.mode != AgentOwnershipMode::Private).count();

                ui.row().w_fill().flex_wrap().items_center().justify_between().gap(10.0).show(|ui| {
                    let chips = [
                        format!("全部 ({})", live.agent_rows.len()),
                        format!("已检测 ({})", detected.len()),
                        format!("已接管 ({taken_cnt})"),
                        format!("未安装/停用 ({})", inactive.len()),
                    ];
                    ui.row().flex_wrap().items_center().gap(6.0).show(|ui| {
                        for (idx, txt) in chips.iter().enumerate() {
                            if filter_chip(ui, &p, txt, filter_idx == idx).clicked() {
                                filter_idx = idx;
                            }
                        }
                    });
                    ui.row()
                        .w(260.0)
                        .h(34.0)
                        .px(12.0)
                        .gap(6.0)
                        .rounded_full()
                        .bg(c(p.surface_container))
                        .border(1.0, c_alpha(p.hairline, 0.85))
                        .items_center()
                        .show(|ui| {
                            ui.icon(IconName::Search).size(13.0).text_color(c(p.text_tertiary));
                            ui.text_input(&mut search_query).placeholder("搜索 AI 工具名称…").w_fill().unframed();
                        });
                });

                scroll_column(ui).gap(16.0).show(|ui| {
                    if f_detected.is_empty() && f_inactive.is_empty() {
                        empty_state_card(ui, &p, IconName::Search, "没有匹配的 AI 工具", "请尝试更换筛选条件或清空搜索关键词。", |_| {});
                        return;
                    }
                    if !f_detected.is_empty() {
                        render_agent_grid(ui, &p, live, (&f_detected, cols), (mcp_enabled, skills_enabled), (gw_default.as_deref(), &catalog), &mut open_modal_agent);
                    }
                    if !f_inactive.is_empty() {
                        ui.column().w_fill().gap(10.0).show(|ui| {
                            label(ui, type_scale::SUB, p.text_tertiary, format!("未检测到或已停用（{}）", f_inactive.len()))
                                .font_weight(weight(600));
                            render_agent_grid(ui, &p, live, (&f_inactive, cols), (mcp_enabled, skills_enabled), (gw_default.as_deref(), &catalog), &mut open_modal_agent);
                        });
                    }
                });
            });

            let detail_progress =
                modal_progress(ui, "agent-detail-modal", modal_row.is_some(), reduce_motion);
            if let Some(sel) = modal_row {
                let entries = entries_for(&canonical_agent_id(&sel.plugin_id));
                let modal = modal_window_sized(ui, &p, 780.0, 700.0, detail_progress, allow_escape && !sub_open, |ui| {
                    render_agent_detail_card(
                        ui,
                        &p,
                        live,
                        sel,
                        entries,
                        AgentDetailViewFlags {
                            gateway_default_model: gw_default.as_deref(),
                            mcp_enabled,
                            skills_enabled,
                            active_tab: detail_tab,
                            has_pending_changes: modal_probe.unwrap_or(false),
                            fill_height: true,
                        },
                        &mut actions,
                    );
                });
                close_modal = modal.should_close() && !sub_open;
            }
        });

        with_agents_ui(|s| {
            s.filter_idx = filter_idx;
            s.search_query = search_query;
            if close_modal {
                s.modal_agent = None;
            }
            if let Some(pid) = open_modal_agent {
                s.modal_agent = Some(pid);
            }
        });
        for action in actions.drain(..) {
            self.handle_agent_action(action);
        }
        let mut sheet_actions = Vec::new();
        render_agent_model_sheet(ui, &p, allow_escape, reduce_motion, &mut sheet_actions);
        render_agent_model_list_sheet(ui, &p, allow_escape, reduce_motion, &mut sheet_actions);
        render_agent_tier_sheet(ui, &p, allow_escape, reduce_motion, &mut sheet_actions);
        render_agent_attribution_sheet(ui, &p, allow_escape, reduce_motion, &mut sheet_actions);
        for action in sheet_actions {
            self.handle_agent_action(action);
        }
    }

    pub(super) fn live_agent_defaults(&mut self, ui: &mut Ui<'_>) {
        let p = *self.palette();
        let mcp_enabled = self.is_mcp_enabled();
        let skills_enabled = self.is_skills_enabled();
        let viewport_w = ui.window_size().0;
        let collapsed = self.sidebar_collapsed || sidebar_collapsed(viewport_w);
        let sidebar_w = if collapsed {
            size::SIDEBAR_COLLAPSED_W
        } else {
            size::SIDEBAR_W
        };
        let content_avail = (viewport_w - sidebar_w - 2.0 * size::CONTENT_PAD.1).max(320.0);

        if self.live.is_none() {
            render_connecting(
                ui,
                &p,
                "默认策略",
                "统一配置所有 AI 工具共享的上下文上限、默认联网搜索方式与批量接入策略",
            );
            return;
        }
        let mut actions = Vec::new();
        ui.column().fill().overflow_hidden().pt(size::CONTENT_PAD.0).px(size::CONTENT_PAD.1).gap(16.0).show(|ui| {
            let Some(live) = self.live.as_ref() else { return };
            let (detected, _) = partition_installed_agent_rows(&live.agent_rows);
            let mut goto_tools = false;
            page_header_bar(
                ui,
                &p,
                "默认策略",
                Some("统一配置所有 AI 工具共享的上下文上限、默认联网搜索方式与批量接入策略；单个 AI 工具可在「工具配置」中单独覆盖"),
                |ui| {
                    if collapsed {
                        let picked = ui.row().items_center().show_ret(|ui| segmented_control(ui, &p, &["工具配置", "默认策略"], 1));
                        goto_tools = picked == Some(0);
                    }
                },
            );
            if goto_tools {
                actions.push(AgentUiAction::GotoTools);
            }
            scroll_column(ui).pb(size::CONTENT_PAD.0).gap(16.0).show(|ui| {
                render_global_context_limit_section(ui, &p, live, &detected, &mut actions);
                render_web_search_mode_section(ui, &p, live, content_avail, &mut actions);
                render_global_strategy_strip(ui, &p, &detected, mcp_enabled, skills_enabled, &mut actions);
            });
        });
        for action in actions {
            self.handle_agent_action(action);
        }
    }
}
