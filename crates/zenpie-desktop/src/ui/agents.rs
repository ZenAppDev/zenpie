//! Live AI Tools page (`AI 工具`): Google Workspace stacked 52px tool rows, unambiguous
//! model + provider attribution, plugin-driven thinking effort selector, effective context cap
//! hints, and smooth 520px preview & rollback drawer.

mod drawer;
mod model_picker;
mod row;
mod sheets;
#[cfg(test)]
mod tests;

use std::sync::{LazyLock, Mutex};

use cpui::Ui;
use cpui_icons::IconName;
use zenpie_api::ModelPolicyDto;

use model_picker::{ModelPickerEntry, build_model_picker_entries_for_router, resolve_model_entry};
use row::AgentRowViewFlags;
use sheets::{AgentDefaultModelSheetState, open_agent_model_sheet_state, render_agent_model_sheet};

use super::ShellView;
use super::components::{
    c, dot, empty_state_card, hairline_h, label, padded_page, page_header_bar, pointer_on_hover,
    scroll_column, state_layer_hover, status_pill, tonal_section, weight,
};
use super::models::{RouterEngineAvailability, resolve_router_engine_availability};
use crate::agent_sync::{AgentSyncPolicy, available_agent_models_with_keypools};
use crate::pages::Status;
use crate::plugins::PluginHost;
use crate::session::{Command, LiveAgentRow};
use crate::shell::{PageId, PluginCategory, PluginSection};
use crate::tokens::{Palette, type_scale};

/// Unified context window presets shared with `ui/models.rs` for 1-click inline switching.
pub(super) const AGENT_CONTEXT_PRESETS: &[(&str, u64)] = &[
    ("128K", 131_072),
    ("200K", 200_000),
    ("256K", 262_144),
    ("512K", 524_288),
    ("1M", 1_048_576),
];

#[derive(Default)]
struct AgentsUiState {
    show_inactive: bool,
    expanded_agent: Option<String>,
    effort_picker_agent: Option<String>,
    context_picker_agent: Option<String>,
    context_resync_hint_agent: Option<String>,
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
    GotoRoutingPolicy,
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
    ApplyPolicy {
        plugin_id: String,
        policy: AgentSyncPolicy,
    },
    PlanSync {
        plugin_id: String,
        policy: AgentSyncPolicy,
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

/// Fixed column geometry shared by every row in the detected AI Tools list.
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

    #[cfg(test)]
    pub(super) fn model_col_x(self) -> f32 {
        self.name_w + self.row_gap
    }

    #[cfg(test)]
    pub(super) fn effort_col_x(self) -> f32 {
        self.name_w + self.row_gap + self.model_w + self.row_gap
    }

    #[cfg(test)]
    pub(super) fn context_col_x(self) -> f32 {
        if self.show_effort_col {
            self.effort_col_x() + self.effort_w + self.row_gap
        } else {
            self.model_col_x() + self.model_w + self.row_gap
        }
    }
}

impl ShellView {
    /// Live `AI 工具` page: stacked 52px tool rows, collapsible disabled-tools section,
    /// 520px right-hand preview & rollback drawer, and default model picker sheet.
    pub(super) fn live_agents(&mut self, ui: &mut Ui<'_>) {
        let p = *self.palette();

        // Consume one-shot deep-link focus triggers immediately.
        if let Some(live) = &mut self.live
            && let Some(target_pid) = live.pending_focus_agent.take()
        {
            let in_inactive = live
                .agent_rows
                .iter()
                .any(|r| r.plugin_id == target_pid && (!r.active || !r.detected));
            with_agents_ui(|s| {
                s.expanded_agent = Some(target_pid);
                s.effort_picker_agent = None;
                s.context_picker_agent = None;
                if in_inactive {
                    s.show_inactive = true;
                }
            });
        }

        let Some(live) = self.live.as_ref() else {
            padded_page(ui).gap(16.0).children(|ui| {
                page_header_bar(
                    ui,
                    &p,
                    "AI 工具",
                    Some("统一同步各编程工具的模型、思考强度、工具集与全局规则，写入前可预览变更并自动备份"),
                    |_| {},
                );
                tonal_section(ui, &p).p(20.0).children(|ui| {
                    label(ui, type_scale::SUB, p.text_secondary, "正在连接本地服务…");
                });
            });
            return;
        };

        let is_local = live.active_workspace.is_local();
        let router_availability = resolve_router_engine_availability(
            live.router_status.as_ref(),
            live.local_plugins.as_ref(),
        );
        let router_blocked = router_availability.is_blocked();
        let (gateway_default_model, _) = if router_blocked {
            (None, Vec::new())
        } else {
            available_agent_models_with_keypools(
                &live.router_settings,
                &live.provider_models,
                Some(live.keypools.as_slice()),
            )
        };
        let drawer_open = live.agent_preview.is_some();
        let (detected_rows, inactive_rows) = partition_installed_agent_rows(&live.agent_rows);

        let (
            show_inactive,
            expanded_agent,
            effort_picker_agent,
            context_picker_agent,
            context_resync_hint_agent,
        ) = with_agents_ui(|s| {
            (
                s.show_inactive,
                s.expanded_agent.clone(),
                s.effort_picker_agent.clone(),
                s.context_picker_agent.clone(),
                s.context_resync_hint_agent.clone(),
            )
        });

        let mut actions = Vec::new();
        let tx_for_sheets = live.tx.clone();

        ui.row().fill().children(|ui| {
            ui.column().fill().children(|ui| {
                padded_page(ui).gap(16.0).children(|ui| {
                    page_header_bar(
                        ui,
                        &p,
                        "AI 工具",
                        Some(if is_local {
                            "统一同步各编程工具的模型、思考强度、工具集与全局规则，写入前可预览变更并自动备份"
                        } else {
                            "正在编辑远程服务器的各工具同步策略；本机工具文件写入已锁定"
                        }),
                        |ui| {
                            if is_local
                                && ui
                                    .button("重新检测")
                                    .icon(IconName::Refresh)
                                    .outline()
                                    .small()
                                    .clicked()
                            {
                                actions.push(AgentUiAction::Redetect);
                            }
                        },
                    );

                    scroll_column(ui).gap(16.0).children(|ui| {
                        if router_blocked {
                            render_agent_router_missing_banner(
                                ui,
                                &p,
                                &router_availability,
                                &mut actions,
                            );
                        }
                        if detected_rows.is_empty() {
                            let (empty_title, empty_desc) = if inactive_rows.is_empty() {
                                (
                                    "还没有已检测到的 AI 工具",
                                    "前往插件管理安装所需 AI 工具接入插件，即可一键同步配置。",
                                )
                            } else {
                                (
                                    "本机暂未检测到已启用的 AI 工具",
                                    "已安装的接入插件未在本机找到对应程序或处于停用状态；安装后可点击右上角「重新检测」。",
                                )
                            };
                            empty_state_card(ui, &p, IconName::Cpu, empty_title, empty_desc, |ui| {
                                if ui.button("前往插件市场").primary().clicked() {
                                    actions.push(AgentUiAction::OpenPluginsMarketplace);
                                }
                            });
                        } else {
                            let row_entries: Vec<Vec<ModelPickerEntry>> = detected_rows
                                .iter()
                                .map(|row| {
                                    let agent_id = canonical_agent_id(&row.plugin_id);
                                    build_model_picker_entries_for_router(
                                        &live.detailed_models,
                                        &live.provider_models,
                                        &live.router_settings,
                                        &live.model_policy,
                                        &agent_id,
                                        Some(live.keypools.as_slice()),
                                        !router_blocked,
                                    )
                                })
                                .collect();
                            let any_row_has_effort = detected_rows
                                .iter()
                                .zip(row_entries.iter())
                                .any(|(row, entries)| {
                                    let eff = row
                                        .policy
                                        .default_model
                                        .as_deref()
                                        .map(str::trim)
                                        .filter(|s| !s.is_empty())
                                        .or(gateway_default_model.as_deref());
                                    eff.and_then(|mid| resolve_model_entry(mid, entries))
                                        .is_some_and(|e| !e.reasoning_efforts.is_empty())
                                });
                            let cols = AgentRowColumns::compute(drawer_open, any_row_has_effort);

                            tonal_section(ui, &p).children(|ui| {
                                for (idx, (row, entries)) in
                                    detected_rows.iter().zip(row_entries).enumerate()
                                {
                                    if idx > 0 {
                                        hairline_h(ui, &p);
                                    }
                                    let flags = AgentRowViewFlags {
                                        cols,
                                        gateway_default_model: gateway_default_model.as_deref(),
                                        router_blocked,
                                        is_expanded: expanded_agent.as_deref()
                                            == Some(row.plugin_id.as_str()),
                                        is_effort_open: effort_picker_agent.as_deref()
                                            == Some(row.plugin_id.as_str()),
                                        is_context_open: context_picker_agent.as_deref()
                                            == Some(row.plugin_id.as_str()),
                                        is_resync_hint: context_resync_hint_agent.as_deref()
                                            == Some(row.plugin_id.as_str()),
                                    };
                                    ui.key(("agent-row", row.plugin_id.as_str()), |ui| {
                                        row::render_agent_stacked_row(
                                            ui,
                                            &p,
                                            live,
                                            row,
                                            entries,
                                            flags,
                                            &mut actions,
                                        );
                                    });
                                }
                            });
                        }

                        if !inactive_rows.is_empty() {
                            render_inactive_agents_section(
                                ui,
                                &p,
                                &inactive_rows,
                                show_inactive,
                                drawer_open,
                                &mut actions,
                            );
                        }
                    });
                });
            });

            if let Some((pid, preview)) = &live.agent_preview {
                drawer::render_agent_preview_drawer(ui, &p, live, pid, preview, &mut actions);
            }
        });

        // Apply queued UI actions before rendering modal sheets so open_dialog triggers on the same frame.
        for action in actions {
            self.handle_agent_action(ui, action);
        }

        // Render modal sheet if open (locked when core router plugin is missing/disabled).
        if !router_blocked {
            render_agent_model_sheet(ui, &p, &tx_for_sheets);
        }
    }

    fn handle_agent_action(&mut self, ui: &mut Ui<'_>, action: AgentUiAction) {
        match action {
            AgentUiAction::Redetect => {
                if let Some(live) = &mut self.live {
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
            AgentUiAction::GotoRoutingPolicy => {
                self.goto(PageId::Routing);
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
                ui.open_dialog(sheets::AGENT_MODEL_SHEET_KEY);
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
                with_agents_ui(|s| s.effort_picker_agent = None);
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
                with_agents_ui(|s| s.context_picker_agent = None);
            }
            AgentUiAction::ApplyPolicy { plugin_id, policy } => {
                self.apply_agent_policy(&plugin_id, policy);
            }
            AgentUiAction::PlanSync { plugin_id, policy } => {
                if let Some(live) = &mut self.live {
                    let _ = live.tx.send(Command::PlanAgentSync { plugin_id, policy });
                    live.message = Some("正在生成变更预览…".into());
                }
            }
            AgentUiAction::PlanUnsync { plugin_id } => {
                if let Some(live) = &mut self.live {
                    let _ = live.tx.send(Command::PlanAgentUnsync { plugin_id });
                    live.message = Some("正在生成解除同步预览…".into());
                }
            }
            AgentUiAction::ApplySync { plugin_id, preview } => {
                if let Some(live) = &mut self.live {
                    let _ = live.tx.send(Command::ApplyAgentSync { plugin_id, preview });
                }
            }
            AgentUiAction::RollbackSync {
                plugin_id,
                snapshot,
                close_preview,
            } => {
                if let Some(live) = &mut self.live {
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
            ui.column().w_fill().gap(3.0).children(|ui| {
                ui.row().items_center().flex_wrap().gap(8.0).children(|ui| {
                    dot(ui, p, Status::Warn);
                    label(ui, type_scale::BODY, p.text_primary, &title).font_weight(weight(600));
                    status_pill(ui, p, Status::Warn, pill);
                });
                label(ui, type_scale::SUB, p.text_secondary, detail).w_fill();
            });
            ui.row().items_center().gap(6.0).children(|ui| {
                if let Some((sec_lbl, sec_act)) = secondary
                    && ui.button(sec_lbl).outline().small().clicked()
                {
                    actions.push(sec_act);
                }
                if ui.button(primary_lbl).primary().small().clicked() {
                    actions.push(primary_act);
                }
            });
        });
}

fn render_inactive_agents_section(
    ui: &mut Ui<'_>,
    p: &Palette,
    inactive_rows: &[&LiveAgentRow],
    show_inactive: bool,
    drawer_open: bool,
    actions: &mut Vec<AgentUiAction>,
) {
    let hover_bg = state_layer_hover(p, false);
    let mut toggle_clicked = false;

    tonal_section(ui, p).children(|ui| {
        let (_, resp) = ui
            .row()
            .w_fill()
            .h(46.0)
            .px(18.0)
            .items_center()
            .justify_between()
            .gap(12.0)
            .hover(|s| s.bg(hover_bg))
            .children_with_response(|ui| {
                ui.row().items_center().gap(8.0).children(|ui| {
                    ui.icon(if show_inactive {
                        IconName::ChevronDown
                    } else {
                        IconName::ChevronRight
                    })
                    .size(14.0)
                    .text_color(c(p.text_secondary));
                    label(
                        ui,
                        type_scale::SUB,
                        p.text_secondary,
                        format!("未检测到或已停用（{}）", inactive_rows.len()),
                    );
                });
                label(
                    ui,
                    type_scale::SUB,
                    p.text_tertiary(),
                    if show_inactive { "收起" } else { "展开" },
                );
            });
        pointer_on_hover(ui, &resp);
        if resp.clicked() {
            toggle_clicked = true;
        }

        if show_inactive {
            let inactive_cols = AgentRowColumns::compute(drawer_open, false);
            for row in inactive_rows {
                hairline_h(ui, p);
                let display = friendly_tool_name(&row.plugin_id, &row.name);
                let status_badge = match (row.detected, row.active) {
                    (false, true) => "本机未安装",
                    (false, false) => "本机未安装 · 已停用",
                    (true, false) => "已停用",
                    (true, true) => "已启用",
                };
                ui.key(("agent-inactive", row.plugin_id.as_str()), |ui| {
                    ui.row()
                        .w_fill()
                        .h(52.0)
                        .px(18.0)
                        .items_center()
                        .justify_between()
                        .gap(inactive_cols.row_gap)
                        .children(|ui| {
                            ui.row().w_fill().items_center().gap(10.0).children(|ui| {
                                ui.row()
                                    .w(inactive_cols.name_w)
                                    .items_center()
                                    .gap(10.0)
                                    .children(|ui| {
                                        dot(ui, p, Status::Idle);
                                        label(ui, type_scale::BODY, p.text_primary, &display)
                                            .w_fill()
                                            .truncate();
                                    });
                                ui.row()
                                    .px(8.0)
                                    .py(2.0)
                                    .rounded_full()
                                    .bg(c(p.surface_container_high()))
                                    .items_center()
                                    .children(|ui| {
                                        label(ui, type_scale::SUB, p.text_secondary, status_badge);
                                    });
                            });

                            ui.row()
                                .w(210.0)
                                .items_center()
                                .justify_end()
                                .children(|ui| {
                                    if !row.active {
                                        if ui.button("启用").outline().small().clicked() {
                                            actions.push(AgentUiAction::EnablePlugin(
                                                row.plugin_id.clone(),
                                            ));
                                        }
                                    } else {
                                        label(
                                            ui,
                                            type_scale::SUB,
                                            p.text_tertiary(),
                                            "安装该工具后点击「重新检测」",
                                        );
                                    }
                                });
                        });
                });
            }
        }
    });

    if toggle_clicked {
        with_agents_ui(|s| s.show_inactive = !s.show_inactive);
    }
}
