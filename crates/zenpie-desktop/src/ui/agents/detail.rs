//! Right-pane AI Tool detail card following the tabbed workspace design:
//! pinned header (sync toggle + name + status pill + sync summary + pending/preview CTA),
//! underline tabs (`模型配置`, `MCPs`, `技能库`, `AGENTS.md`, `变更记录`), and content-hugging
//! scrollable tab body (default model selector, thinking effort slider, context cap presets
//! with global jump link, and per-tool integration mode).

use cpui::Ui;
use cpui_icons::IconName;

#[cfg(test)]
use super::LAST_AGENTS_PROBE;
#[cfg(test)]
pub(super) use super::detail_tabs::{
    all_matrix_items_for_agent, assigned_matrix_items_for_agent, is_following_default_matrix,
};
use super::detail_tabs::{render_history_tab, render_mcp_tab, render_rules_tab, render_skills_tab};
use super::model_picker::{ModelPickerEntry, resolve_model_entry};
use super::row::inline_choice_pill;
use super::{
    AGENT_CONTEXT_PRESETS, AgentUiAction, canonical_agent_id, effort_display_label,
    format_context_tokens, friendly_tool_name, with_agents_ui,
};
use crate::agent_sync::{AgentOwnershipMode, resolve_effective_agent_effort};
use crate::pages::Status;
use crate::session::LiveAgentRow;
use crate::tokens::{Palette, type_scale};
use crate::ui::components::{
    c, c_alpha, dot, hairline_h, label, mono_chip, pointer_on_hover, scroll_column,
    state_layer_hover, status_pill, tonal_section, weight,
};
use crate::ui::models::route_catalog::matches_context_preset;
use crate::ui::state::LiveMatrix;
use crate::ui::svg_icon::{plugin_icon_badge, render_plugin_icon};

const MCP_TAB_ICON_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="currentColor" fill-rule="evenodd"><path d="M15.688 2.343a2.588 2.588 0 00-3.61 0l-9.626 9.44a.863.863 0 01-1.203 0 .823.823 0 010-1.18l9.626-9.44a4.313 4.313 0 016.016 0 4.116 4.116 0 011.204 3.54 4.3 4.3 0 013.609 1.18l.05.05a4.115 4.115 0 010 5.9l-8.706 8.537a.274.274 0 000 .393l1.788 1.754a.823.823 0 010 1.18.863.863 0 01-1.203 0l-1.788-1.753a1.92 1.92 0 010-2.754l8.706-8.538a2.47 2.47 0 000-3.54l-.05-.049a2.588 2.588 0 00-3.607-.003l-7.172 7.034-.002.002-.098.097a.863.863 0 01-1.204 0 .823.823 0 010-1.18l7.273-7.133a2.47 2.47 0 00-.003-3.537z"/><path d="M14.485 4.703a.823.823 0 000-1.18.863.863 0 00-1.204 0l-7.119 6.982a4.115 4.115 0 000 5.9 4.314 4.314 0 006.016 0l7.12-6.982a.823.823 0 000-1.18.863.863 0 00-1.204 0l-7.119 6.982a2.588 2.588 0 01-3.61 0 2.47 2.47 0 010-3.54l7.12-6.982z"/></svg>"#;

const SKILLS_TAB_ICON_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M12 5v16"/><path d="M20.001 19A2 2 0 0022 17V5a2 2 0 00-1.999-2L16 3.002A5 5 0 0012 5a5 5 0 00-4-2H4a2 2 0 00-2 2v12a2 2 0 001.999 2H8a5 5 0 014 2 5 5 0 014-2z"/></svg>"#;

/// Shared rendering context passed to all tabs inside the right-pane detail card.
pub(super) struct DetailTabCtx<'a> {
    pub(super) p: &'a Palette,
    pub(super) live: &'a LiveMatrix,
    pub(super) row: &'a LiveAgentRow,
    pub(super) agent_id: &'a str,
    pub(super) display_name: &'a str,
    pub(super) synced: bool,
    pub(super) is_local: bool,
    pub(super) sub_card_bg: cpui::Color,
    pub(super) sub_card_border: cpui::Color,
}

/// Active tab inside the right-hand AI Tool detail card.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum AgentDetailTab {
    #[default]
    Config,
    Mcp,
    Skills,
    Rules,
    History,
}

impl AgentDetailTab {
    pub(super) fn icon(self) -> IconName {
        match self {
            Self::Config => IconName::Cpu,
            Self::Mcp => IconName::Layers,
            Self::Skills => IconName::Bookmark,
            Self::Rules => IconName::FileText,
            Self::History => IconName::History,
        }
    }

    pub(super) fn icon_svg(self) -> Option<&'static str> {
        match self {
            Self::Mcp => Some(MCP_TAB_ICON_SVG),
            Self::Skills => Some(SKILLS_TAB_ICON_SVG),
            Self::Config | Self::Rules | Self::History => None,
        }
    }

    pub(super) fn visible_tabs(
        mcp_enabled: bool,
        skills_enabled: bool,
    ) -> Vec<(Self, &'static str)> {
        let mut tabs = vec![(Self::Config, "模型配置")];
        if mcp_enabled {
            tabs.push((Self::Mcp, "MCPs"));
        }
        if skills_enabled {
            tabs.push((Self::Skills, "技能库"));
        }
        tabs.push((Self::Rules, "AGENTS.md"));
        tabs.push((Self::History, "变更记录"));
        tabs
    }
}

pub(super) struct AgentDetailViewFlags<'a> {
    pub(super) gateway_default_model: Option<&'a str>,
    pub(super) router_blocked: bool,
    pub(super) mcp_enabled: bool,
    pub(super) skills_enabled: bool,
    pub(super) active_tab: AgentDetailTab,
    pub(super) has_pending_changes: bool,
    pub(super) fill_height: bool,
}

fn format_agent_sync_summary(
    row: &LiveAgentRow,
    mcp_enabled: bool,
    skills_enabled: bool,
) -> String {
    if !row.active {
        return "插件已停用，启用后即可参与本机检测与同步".to_string();
    }
    if !row.detected {
        return "暂未检测到本机安装路径".to_string();
    }
    if row.policy.mode == AgentOwnershipMode::Private {
        return "不接管 · 仅保留本机原有配置".to_string();
    }
    let mode_lbl = match row.policy.mode {
        AgentOwnershipMode::FullTakeover => "覆盖本地",
        _ => "合并本地",
    };
    let mut parts = Vec::new();
    if row.policy.sync_models {
        parts.push("模型");
    }
    if mcp_enabled && row.policy.sync_mcp {
        parts.push("MCPs");
    }
    if skills_enabled && row.policy.sync_skills {
        parts.push("技能");
    }
    if row.rules_support.global_path.is_some() && row.policy.sync_rules {
        parts.push("规则");
    }
    if parts.is_empty() {
        format!("{mode_lbl} · 暂未开启同步项")
    } else {
        format!("{mode_lbl} · 同步 {}", parts.join(" / "))
    }
}

/// Render the right-pane detail card for the currently selected AI tool.
pub(super) fn render_agent_detail_card(
    ui: &mut Ui<'_>,
    p: &Palette,
    live: &LiveMatrix,
    row: &LiveAgentRow,
    entries: Vec<ModelPickerEntry>,
    flags: AgentDetailViewFlags<'_>,
    actions: &mut Vec<AgentUiAction>,
) {
    let pid = row.plugin_id.as_str();
    let agent_id = canonical_agent_id(pid);
    let display_name = friendly_tool_name(pid, &row.name);
    let policy = &row.policy;
    let mode = policy.mode;
    let is_local = live.active_workspace.is_local();
    let is_detected_active = row.active && row.detected;

    let synced = row.last_snapshot.is_some()
        || row.private_state.has_managed_rules
        || !row.private_state.managed_skill_names.is_empty();

    let (pill_status, status_text) = if !row.active {
        (Status::Idle, "已停用")
    } else if !row.detected {
        (Status::Idle, "本机未安装")
    } else if mode == AgentOwnershipMode::FullTakeover && row.private_state.has_any_private() {
        (Status::Warn, "覆盖本地")
    } else if mode == AgentOwnershipMode::Private {
        (Status::Idle, "不接管")
    } else if synced {
        (Status::Ok, "已启用")
    } else {
        (Status::Ok, "已检测到")
    };

    let sync_summary = format_agent_sync_summary(row, flags.mcp_enabled, flags.skills_enabled);

    let tabs = AgentDetailTab::visible_tabs(flags.mcp_enabled, flags.skills_enabled);
    let active_tab = if tabs.iter().any(|(t, _)| *t == flags.active_tab) {
        flags.active_tab
    } else {
        AgentDetailTab::Config
    };

    let sub_card_bg = c_alpha(p.canvas, if p.is_dark() { 0.48 } else { 0.86 });
    let sub_card_border = c_alpha(p.hairline, if p.is_dark() { 0.85 } else { 0.9 });

    let card = tonal_section(ui, p)
        .min_w(0.0)
        .p(22.0)
        .gap(16.0)
        .when(flags.fill_height, |c| c.h_fill().overflow_hidden());
    let (_, card_resp) = card.children_with_response(|ui| {
            // 1. Pinned Header: sync switch + tool title/status/sync summary on left; pending + preview CTA on right
            ui.row()
                .w_fill()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(12.0)
                .children(|ui| {
                    ui.row().min_w(0.0).items_center().gap(14.0).children(|ui| {
                        if is_detected_active {
                            let mut sync_on = mode != AgentOwnershipMode::Private;
                            ui.key(("agent-sync-switch", pid), |ui| {
                                if ui.switch(&mut sync_on, "").changed() {
                                    let mut next = policy.clone();
                                    next.mode = if sync_on {
                                        AgentOwnershipMode::Merge
                                    } else {
                                        AgentOwnershipMode::Private
                                    };
                                    actions.push(AgentUiAction::ApplyPolicy {
                                        plugin_id: pid.to_owned(),
                                        policy: next,
                                    });
                                }
                            });
                        }

                        plugin_icon_badge(
                            ui,
                            p,
                            live.plugin_icon_svg(&row.plugin_id),
                            IconName::Terminal,
                            34.0,
                            18.0,
                        );

                        ui.column().min_w(0.0).gap(3.0).children(|ui| {
                            ui.row()
                                .flex_wrap()
                                .items_center()
                                .gap(8.0)
                                .children(|ui| {
                                    ui.text(&display_name)
                                        .text_size(18.0)
                                        .font_weight(weight(600))
                                        .line_height(24.0)
                                        .text_color(c(p.text_primary));
                                    status_pill(ui, p, pill_status, status_text);
                                });

                            label(ui, type_scale::CAPTION, p.text_secondary, &sync_summary)
                                .truncate();
                        });
                    });

                    if !row.active {
                        ui.row().items_center().gap(8.0).children(|ui| {
                            if ui.button("启用插件").primary().clicked() {
                                actions.push(AgentUiAction::EnablePlugin(pid.to_owned()));
                            }
                        });
                    } else if is_detected_active {
                        let has_pending = flags.has_pending_changes;
                        let preview_disabled = !is_local || !has_pending;
                        let preview_tooltip = if !is_local {
                            "远程工作区不支持写入本机工具配置"
                        } else if !has_pending {
                            "当前本机配置已是最新，暂无待应用变更"
                        } else {
                            "预览将写入本机配置文件的差异并确认应用"
                        };
                        ui.row().items_center().gap(10.0).children(|ui| {
                            if is_local && has_pending && mode != AgentOwnershipMode::Private {
                                ui.row().items_center().gap(5.0).children(|ui| {
                                    dot(ui, p, Status::Warn);
                                    label(ui, type_scale::CAPTION, p.text_secondary, "有待写入变更");
                                });
                            }
                            match mode {
                                AgentOwnershipMode::Private => {
                                    if let Some(snap) = &row.last_snapshot
                                        && is_local
                                        && ui
                                            .button("恢复原配置")
                                            .icon(IconName::Undo)
                                            .primary()
                                            .tooltip("从接管/同步前的备份快照一键还原原有配置")
                                            .clicked()
                                    {
                                        actions.push(AgentUiAction::RollbackSync {
                                            plugin_id: pid.to_owned(),
                                            snapshot: snap.clone(),
                                            close_preview: false,
                                        });
                                    }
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
                                            plugin_id: pid.to_owned(),
                                        });
                                    }
                                }
                                AgentOwnershipMode::Merge => {
                                    if ui
                                        .button("预览变更")
                                        .icon(IconName::Eye)
                                        .primary()
                                        .disabled(preview_disabled)
                                        .tooltip(preview_tooltip)
                                        .clicked()
                                    {
                                        actions.push(AgentUiAction::PlanSync {
                                            plugin_id: pid.to_owned(),
                                            policy: policy.clone(),
                                        });
                                    }
                                }
                                AgentOwnershipMode::FullTakeover => {
                                    if ui
                                        .button("预览变更")
                                        .icon(IconName::Eye)
                                        .danger()
                                        .disabled(preview_disabled)
                                        .tooltip(preview_tooltip)
                                        .clicked()
                                    {
                                        actions.push(AgentUiAction::PlanSync {
                                            plugin_id: pid.to_owned(),
                                            policy: policy.clone(),
                                        });
                                    }
                                }
                            }
                        });
                    }
                });

        // 2. Underline tab strip with icons
        ui.column().w_fill().children(|ui| {
            ui.row()
                .w_fill()
                .flex_wrap()
                .items_end()
                .gap(24.0)
                .children(|ui| {
                for (tab, tab_label) in &tabs {
                    let selected = *tab == active_tab;
                    let fg = if selected {
                        p.accent_text()
                    } else {
                        p.text_secondary
                    };
                    let (_, resp) = ui
                        .column()
                        .gap(9.0)
                        .items_center()
                        .children_with_response(|ui| {
                            ui.row()
                                .px(4.0)
                                .items_center()
                                .gap(6.0)
                                .children(|ui| {
                                    render_plugin_icon(ui, tab.icon_svg(), tab.icon(), 15.0, fg);
                                    label(ui, type_scale::BODY, fg, *tab_label)
                                        .font_weight(weight(if selected { 600 } else { 500 }));
                                });
                            ui.row()
                                .w_fill()
                                .h(2.5)
                                .rounded_full()
                                .when(selected, |r| r.bg(c(p.accent)));
                        });
                    pointer_on_hover(ui, &resp);
                    if resp.clicked() {
                        let next_tab = *tab;
                        with_agents_ui(|s| {
                            s.detail_tab = next_tab;
                        });
                    }
                }
            });
            hairline_h(ui, p);
        });

        // 3. Inactive / undetected notice when applicable
        if !is_detected_active {
            ui.row()
                .w_fill()
                .px(14.0)
                .py(10.0)
                .rounded(8.0)
                .bg(c_alpha(p.surface_container_high(), 0.7))
                .items_center()
                .justify_between()
                .gap(12.0)
                .children(|ui| {
                    label(
                        ui,
                        type_scale::SUB,
                        p.text_secondary,
                        if !row.active {
                            "该 AI 工具接入插件当前处于停用状态，启用后即可参与本机检测与一键同步。"
                        } else {
                            "尚未在本机检测到该工具安装路径；安装对应客户端后，点击顶部刷新图标重新检测。"
                        },
                    )
                    .w_fill();
                });
        }

        // 4. Scrollable tab content (content-hugging cards, zero stretched void)
        let ctx = DetailTabCtx {
            p,
            live,
            row,
            agent_id: &agent_id,
            display_name: &display_name,
            synced,
            is_local,
            sub_card_bg,
            sub_card_border,
        };
        let render_body = |ui: &mut Ui<'_>, actions: &mut Vec<AgentUiAction>| match active_tab {
            AgentDetailTab::Config => {
                render_config_tab(ui, &ctx, &entries, &flags, actions);
            }
            AgentDetailTab::Mcp => {
                render_mcp_tab(ui, &ctx, actions);
            }
            AgentDetailTab::Skills => {
                render_skills_tab(ui, &ctx, actions);
            }
            AgentDetailTab::Rules => {
                render_rules_tab(ui, &ctx, actions);
            }
            AgentDetailTab::History => {
                render_history_tab(ui, &ctx, actions);
            }
        };
        if flags.fill_height {
            scroll_column(ui).min_w(0.0).gap(12.0).children(|ui| {
                render_body(ui, actions);
            });
        } else {
            render_body(ui, actions);
        }
    });
    #[cfg(test)]
    LAST_AGENTS_PROBE.with(|slot| {
        slot.borrow_mut().detail_card_rect = Some(card_resp.rect());
    });
    #[cfg(not(test))]
    let _ = card_resp;
}

fn render_setting_label_col(
    ui: &mut Ui<'_>,
    p: &Palette,
    icon: IconName,
    title: &str,
    description: &str,
) {
    ui.row()
        .w(232.0)
        .min_w(196.0)
        .items_center()
        .gap(12.0)
        .children(|ui| {
            ui.row()
                .size(36.0, 36.0)
                .rounded(10.0)
                .bg(c_alpha(
                    p.primary_container(),
                    if p.is_dark() { 0.52 } else { 0.72 },
                ))
                .center()
                .children(|ui| {
                    ui.icon(icon).size(18.0).text_color(c(p.accent_text()));
                });
            ui.column().min_w(0.0).gap(2.0).children(|ui| {
                label(ui, type_scale::BODY, p.text_primary, title).font_weight(weight(600));
                label(ui, type_scale::CAPTION, p.text_secondary, description);
            });
        });
}

fn render_config_tab(
    ui: &mut Ui<'_>,
    ctx: &DetailTabCtx<'_>,
    entries: &[ModelPickerEntry],
    flags: &AgentDetailViewFlags<'_>,
    actions: &mut Vec<AgentUiAction>,
) {
    let p = ctx.p;
    let live = ctx.live;
    let row = ctx.row;
    let agent_id = ctx.agent_id;
    let display_name = ctx.display_name;
    let sub_card_bg = ctx.sub_card_bg;
    let sub_card_border = ctx.sub_card_border;
    let pid = row.plugin_id.as_str();
    let policy = &row.policy;
    let is_detected_active = row.active && row.detected;
    let hover_bg = state_layer_hover(p, false);

    let pinned_model = policy
        .default_model
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let effective_model_id = pinned_model.or(flags.gateway_default_model);
    let resolved_model = effective_model_id.and_then(|mid| resolve_model_entry(mid, entries));

    let model_pill_text = match (pinned_model, resolved_model, effective_model_id) {
        (Some(_), Some(entry), _) => entry.inline_label(),
        (None, Some(entry), _) => format!("默认 · {}", entry.inline_label()),
        (Some(raw), None, _) => raw.to_string(),
        (None, None, Some(raw)) => format!("默认 · {raw}"),
        (None, None, None) => "选择模型".to_string(),
    };

    let reasoning_efforts: &[String] = resolved_model
        .map(|e| e.reasoning_efforts.as_slice())
        .unwrap_or(&[]);
    let has_both_off_none = reasoning_efforts
        .iter()
        .any(|e| e.eq_ignore_ascii_case("off"))
        && reasoning_efforts
            .iter()
            .any(|e| e.eq_ignore_ascii_case("none"));
    let gateway_effort = live.model_policy.reasoning_effort_for_agent(Some(agent_id));
    let explicit_effort: Option<String> = [policy.reasoning_effort.as_deref(), gateway_effort]
        .into_iter()
        .flatten()
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("default"))
        .find_map(|cur| {
            reasoning_efforts
                .iter()
                .find(|e| e.trim().eq_ignore_ascii_case(cur))
                .map(|m| m.trim().to_string())
        });
    let effective_effort = resolve_effective_agent_effort(
        policy.reasoning_effort.as_deref(),
        gateway_effort,
        reasoning_efforts,
    );

    let explicit_context_cap = live
        .model_policy
        .per_agent_max_context_tokens
        .get(agent_id)
        .copied();
    let global_context_cap = live.model_policy.global_max_context_tokens;

    #[cfg(test)]
    let mut last_row_rect: Option<cpui::Rect> = None;

    let (_, subcard_resp) = ui
        .column()
        .w_fill()
        .min_w(0.0)
        .px(22.0)
        .py(6.0)
        .rounded(12.0)
        .bg(sub_card_bg)
        .border(1.0, sub_card_border)
        .children_with_response(|ui| {
            // Row 1: 默认模型
            ui.row()
                .w_fill()
                .py(18.0)
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(16.0)
                .children(|ui| {
                    render_setting_label_col(
                        ui,
                        p,
                        AgentDetailTab::Config.icon(),
                        "默认模型",
                        "选择启用后使用的基础模型",
                    );

                    let (_, model_resp) = ui
                        .row()
                        .w_fill()
                        .min_w(220.0)
                        .min_h(40.0)
                        .px(14.0)
                        .py(6.0)
                        .rounded(10.0)
                        .bg(c(p.surface_container_high()))
                        .border(1.0, c_alpha(p.hairline, 0.95))
                        .when(!flags.router_blocked, |r| r.hover(|s| s.bg(hover_bg)))
                        .items_center()
                        .justify_between()
                        .gap(10.0)
                        .children_with_response(|ui| {
                            let pill_label = if flags.router_blocked {
                                "请先启用路由核心组件"
                            } else {
                                model_pill_text.as_str()
                            };
                            ui.column().w_fill().min_w(0.0).children(|ui| {
                                label(
                                    ui,
                                    type_scale::BODY,
                                    if flags.router_blocked {
                                        p.text_secondary
                                    } else {
                                        p.text_primary
                                    },
                                    pill_label,
                                )
                                .w_fill()
                                .font_weight(weight(if flags.router_blocked { 400 } else { 500 }));
                            });
                            ui.icon(IconName::ChevronDown).size(14.0).text_color(c(
                                if flags.router_blocked {
                                    p.text_tertiary()
                                } else {
                                    p.text_secondary
                                },
                            ));
                        });
                    if !flags.router_blocked {
                        pointer_on_hover(ui, &model_resp);
                        if model_resp.clicked() {
                            actions.push(AgentUiAction::OpenModelSheet {
                                plugin_id: pid.to_owned(),
                                agent_name: display_name.to_string(),
                                policy: policy.clone(),
                                model_policy: live.model_policy.clone(),
                                gateway_default: flags
                                    .gateway_default_model
                                    .map(ToString::to_string),
                                entries: entries.to_vec(),
                            });
                        }
                    }
                });

            hairline_h(ui, p);

            // Row 2: 思考强度（自适应滑动 bar + 恢复默认）
            ui.row()
                .w_fill()
                .py(18.0)
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(16.0)
                .children(|ui| {
                    render_setting_label_col(
                        ui,
                        p,
                        IconName::Sparkle,
                        "思考强度",
                        "控制模型的思考深度与推理能力",
                    );

                    ui.row()
                        .w_fill()
                        .min_w(220.0)
                        .items_center()
                        .gap(16.0)
                        .children(|ui| {
                            if reasoning_efforts.is_empty() {
                                label(
                                    ui,
                                    type_scale::SUB,
                                    p.text_tertiary(),
                                    "当前模型不支持思考强度调节",
                                )
                                .w_fill();
                            } else if reasoning_efforts.len() == 1 {
                                let single =
                                    effort_display_label(&reasoning_efforts[0], has_both_off_none);
                                mono_chip(ui, p, &single);
                            } else {
                                let max_idx = (reasoning_efforts.len() - 1) as u32;
                                let current_idx = effective_effort
                                    .as_deref()
                                    .and_then(|cur| {
                                        reasoning_efforts
                                            .iter()
                                            .position(|e| e.eq_ignore_ascii_case(cur))
                                    })
                                    .map_or(max_idx, |i| i as u32);
                                let mut slider_idx = current_idx;
                                let mut picked_idx: Option<usize> = None;

                                ui.column().w_fill().min_w(140.0).gap(6.0).children(|ui| {
                                    ui.key(("agent-effort-slider", pid), |ui| {
                                        if ui
                                            .slider(&mut slider_idx, 0..=max_idx)
                                            .step(1)
                                            .w_fill()
                                            .changed()
                                        {
                                            picked_idx = Some(slider_idx as usize);
                                        }
                                    });
                                    ui.row().w_fill().items_center().justify_between().children(
                                        |ui| {
                                            for (idx, level) in reasoning_efforts.iter().enumerate()
                                            {
                                                let is_cur = idx as u32 == current_idx;
                                                let tick_text =
                                                    effort_display_label(level, has_both_off_none);
                                                let (_, tick_resp) =
                                                    ui.row().px(2.0).children_with_response(|ui| {
                                                        label(
                                                            ui,
                                                            type_scale::CAPTION,
                                                            if is_cur {
                                                                p.accent_text()
                                                            } else {
                                                                p.text_secondary
                                                            },
                                                            &tick_text,
                                                        )
                                                        .font_weight(weight(if is_cur {
                                                            600
                                                        } else {
                                                            400
                                                        }));
                                                    });
                                                pointer_on_hover(ui, &tick_resp);
                                                if tick_resp.clicked() && !is_cur {
                                                    picked_idx = Some(idx);
                                                }
                                            }
                                        },
                                    );
                                });

                                ui.column().w(1.0).h(24.0).bg(c(p.hairline));

                                if ui
                                    .button("恢复默认")
                                    .icon(IconName::RotateCcw)
                                    .outline()
                                    .disabled(explicit_effort.is_none())
                                    .tooltip(if explicit_effort.is_some() {
                                        "恢复为模型默认思考强度"
                                    } else {
                                        "当前已使用默认思考强度"
                                    })
                                    .clicked()
                                {
                                    actions.push(AgentUiAction::SaveEffort {
                                        plugin_id: pid.to_owned(),
                                        agent_id: agent_id.to_string(),
                                        current_policy: policy.clone(),
                                        current_model_policy: live.model_policy.clone(),
                                        effort: None,
                                    });
                                }

                                if let Some(next_i) = picked_idx
                                    && let Some(next_level) = reasoning_efforts.get(next_i)
                                {
                                    actions.push(AgentUiAction::SaveEffort {
                                        plugin_id: pid.to_owned(),
                                        agent_id: agent_id.to_string(),
                                        current_policy: policy.clone(),
                                        current_model_policy: live.model_policy.clone(),
                                        effort: Some(next_level.clone()),
                                    });
                                }
                            }
                        });
                });

            hairline_h(ui, p);

            // Row 3: 上下文上限 quick preset pills + link to global defaults
            let (_, row3_resp) = ui
                .row()
                .w_fill()
                .py(18.0)
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(16.0)
                .children_with_response(|ui| {
                    render_setting_label_col(
                        ui,
                        p,
                        IconName::Layers,
                        "上下文上限",
                        "限制单次对话的最大上下文长度",
                    );

                    ui.flow()
                        .w_fill()
                        .min_w(220.0)
                        .items_center()
                        .gap(6.0)
                        .children(|ui| {
                            let is_follow_global = explicit_context_cap.is_none();
                            let follow_label = match global_context_cap {
                                Some(g) => format!("跟随全局 ({})", format_context_tokens(g)),
                                None => "跟随全局 (不限)".to_string(),
                            };
                            if inline_choice_pill(ui, p, &follow_label, is_follow_global, true) {
                                actions.push(AgentUiAction::SaveContextCap {
                                    plugin_id: pid.to_owned(),
                                    display_name: display_name.to_string(),
                                    current_model_policy: live.model_policy.clone(),
                                    cap: None,
                                });
                            }
                            for &(preset_label, tokens) in AGENT_CONTEXT_PRESETS {
                                let selected =
                                    matches_context_preset(explicit_context_cap, Some(tokens));
                                if inline_choice_pill(ui, p, preset_label, selected, true) {
                                    actions.push(AgentUiAction::SaveContextCap {
                                        plugin_id: pid.to_owned(),
                                        display_name: display_name.to_string(),
                                        current_model_policy: live.model_policy.clone(),
                                        cap: Some(tokens),
                                    });
                                }
                            }
                            let (_, jump_resp) = ui
                                .row()
                                .min_h(28.0)
                                .px(8.0)
                                .py(3.0)
                                .rounded(6.0)
                                .hover(|s| s.bg(hover_bg))
                                .items_center()
                                .gap(4.0)
                                .children_with_response(|ui| {
                                    label(ui, type_scale::CAPTION, p.accent_text(), "调整全局")
                                        .font_weight(weight(500));
                                    ui.icon(IconName::ArrowRight)
                                        .size(12.0)
                                        .text_color(c(p.accent_text()));
                                });
                            ui.tooltip(&jump_resp, "前往「AI 工具 → 默认策略」设置全局上下文上限");
                            pointer_on_hover(ui, &jump_resp);
                            if jump_resp.clicked() {
                                actions.push(AgentUiAction::GotoDefaults);
                            }
                        });
                });
            #[cfg(test)]
            {
                LAST_AGENTS_PROBE.with(|slot| {
                    slot.borrow_mut().context_row_rect = Some(row3_resp.rect());
                });
                last_row_rect = Some(row3_resp.rect());
            }
            #[cfg(not(test))]
            let _ = row3_resp;

            // Row 4: Per-tool integration mode & model-sync toggle (parity with 默认接入策略)
            if is_detected_active && policy.mode != AgentOwnershipMode::Private {
                hairline_h(ui, p);
                let mode_idx = usize::from(policy.mode == AgentOwnershipMode::FullTakeover);
                let mut sync_models = policy.sync_models;
                let (_, row4_resp) = ui
                    .row()
                    .w_fill()
                    .py(18.0)
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(16.0)
                    .children_with_response(|ui| {
                        render_setting_label_col(
                            ui,
                            p,
                            IconName::Modules,
                            "接入方式",
                            "覆盖写入方式与模型同步",
                        );

                        ui.row()
                            .w_fill()
                            .min_w(220.0)
                            .flex_wrap()
                            .items_center()
                            .justify_between()
                            .gap(14.0)
                            .children(|ui| {
                                ui.row()
                                    .p(3.0)
                                    .gap(2.0)
                                    .rounded(10.0)
                                    .bg(c(p.surface_container_high()))
                                    .items_center()
                                    .children(|ui| {
                                        for (idx, opt_label) in
                                            ["合并本地", "覆盖本地"].iter().enumerate()
                                        {
                                            let active = idx == mode_idx;
                                            let (_, resp) = ui
                                                .row()
                                                .min_h(30.0)
                                                .px(14.0)
                                                .py(4.0)
                                                .rounded(8.0)
                                                .items_center()
                                                .when(active, |d| {
                                                    d.bg(c(p.primary_container()))
                                                        .border(1.0, c(p.accent))
                                                })
                                                .when(!active, |d| d.hover(|h| h.bg(hover_bg)))
                                                .children_with_response(|ui| {
                                                    label(
                                                        ui,
                                                        type_scale::SUB,
                                                        if active {
                                                            p.accent_text()
                                                        } else {
                                                            p.text_secondary
                                                        },
                                                        *opt_label,
                                                    )
                                                    .font_weight(weight(if active {
                                                        600
                                                    } else {
                                                        500
                                                    }));
                                                });
                                            pointer_on_hover(ui, &resp);
                                            if resp.clicked() && !active {
                                                let mut next = policy.clone();
                                                next.mode = if idx == 1 {
                                                    AgentOwnershipMode::FullTakeover
                                                } else {
                                                    AgentOwnershipMode::Merge
                                                };
                                                actions.push(AgentUiAction::ApplyPolicy {
                                                    plugin_id: pid.to_owned(),
                                                    policy: next,
                                                });
                                            }
                                        }
                                    });

                                ui.key(("agent-sync-models-chk", pid), |ui| {
                                    if ui.checkbox(&mut sync_models, "同步模型配置").changed()
                                    {
                                        let mut next = policy.clone();
                                        next.sync_models = sync_models;
                                        actions.push(AgentUiAction::ApplyPolicy {
                                            plugin_id: pid.to_owned(),
                                            policy: next,
                                        });
                                    }
                                });
                            });
                    });
                #[cfg(test)]
                {
                    last_row_rect = Some(row4_resp.rect());
                }
                #[cfg(not(test))]
                let _ = row4_resp;
            }
        });

    #[cfg(test)]
    LAST_AGENTS_PROBE.with(|slot| {
        let mut probe = slot.borrow_mut();
        probe.config_subcard_rect = Some(subcard_resp.rect());
        probe.last_config_row_rect = last_row_rect;
    });
    #[cfg(not(test))]
    let _ = subcard_resp;
}
