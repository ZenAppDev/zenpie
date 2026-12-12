//! Right-pane AI Tool detail card following the tabbed workspace design:
//! header (status + sync toggle), underline tabs (`模型配置`, `MCPs`, `技能库`,
//! `AGENTS.md`, `变更记录`), default model selector, thinking effort slider, and context cap presets.

use cpui::Ui;
use cpui_icons::IconName;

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
    c, c_alpha, dot, hairline_h, label, mono_chip, pointer_on_hover, state_layer_hover,
    status_pill, tonal_section, weight,
};
use crate::ui::state::LiveMatrix;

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
    pub(super) is_resync_hint: bool,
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
    let pid = row.plugin_id.clone();
    let agent_id = canonical_agent_id(&pid);
    let display_name = friendly_tool_name(&pid, &row.name);
    let policy = row.policy.clone();
    let mode = policy.mode;
    let is_local = live.active_workspace.is_local();
    let is_detected_active = row.active && row.detected;

    let synced = row.last_snapshot.is_some()
        || row.private_state.has_managed_rules
        || !row.private_state.managed_skill_names.is_empty();

    let (status_dot, pill_status, status_text) = if !row.active {
        (Status::Idle, Status::Idle, "已停用")
    } else if !row.detected {
        (Status::Idle, Status::Idle, "本机未安装")
    } else if mode == AgentOwnershipMode::FullTakeover && row.private_state.has_any_private() {
        (Status::Warn, Status::Warn, "覆盖本地")
    } else if mode == AgentOwnershipMode::Private {
        (Status::Idle, Status::Idle, "不接管")
    } else if synced {
        (Status::Ok, Status::Ok, "已启用")
    } else {
        (Status::Ok, Status::Ok, "已检测到")
    };

    let tabs = AgentDetailTab::visible_tabs(flags.mcp_enabled, flags.skills_enabled);
    let active_tab = if tabs.iter().any(|(t, _)| *t == flags.active_tab) {
        flags.active_tab
    } else {
        AgentDetailTab::Config
    };

    let sub_card_bg = c_alpha(p.canvas, if p.is_dark() { 0.48 } else { 0.86 });
    let sub_card_border = c_alpha(p.hairline, if p.is_dark() { 0.85 } else { 0.9 });

    tonal_section(ui, p)
        .h_fill()
        .min_w(0.0)
        .p(20.0)
        .gap(14.0)
        .children(|ui| {
            // 1. Header: status dot + tool name + status pill on left; sync switch / enable button on right
            ui.row()
                .w_fill()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(12.0)
                .children(|ui| {
                ui.row().items_center().gap(10.0).children(|ui| {
                    dot(ui, p, status_dot);
                    ui.text(&display_name)
                        .text_size(16.0)
                        .font_weight(weight(600))
                        .line_height(22.0)
                        .text_color(c(p.text_primary))
                        .truncate();
                    status_pill(ui, p, pill_status, status_text);
                });

                ui.row().items_center().gap(10.0).children(|ui| {
                    if !row.active {
                        if ui.button("启用插件").primary().clicked() {
                            actions.push(AgentUiAction::EnablePlugin(pid.clone()));
                        }
                    } else if is_detected_active {
                        let mut sync_on = mode != AgentOwnershipMode::Private;
                        label(ui, type_scale::SUB, p.text_secondary, "启用");
                        if ui.switch(&mut sync_on, "").changed() {
                            let mut next = policy.clone();
                            next.mode = if sync_on {
                                AgentOwnershipMode::Merge
                            } else {
                                AgentOwnershipMode::Private
                            };
                            actions.push(AgentUiAction::ApplyPolicy {
                                plugin_id: pid.clone(),
                                policy: next,
                            });
                        }
                    }
                });
            });

        // 2. Underline tab strip
        ui.column().w_fill().children(|ui| {
            ui.row()
                .w_fill()
                .flex_wrap()
                .items_end()
                .gap(18.0)
                .children(|ui| {
                for (tab, tab_label) in &tabs {
                    let selected = *tab == active_tab;
                    let (_, resp) = ui
                        .column()
                        .gap(8.0)
                        .items_center()
                        .children_with_response(|ui| {
                            label(
                                ui,
                                type_scale::SUB,
                                if selected {
                                    p.accent_text()
                                } else {
                                    p.text_secondary
                                },
                                *tab_label,
                            )
                            .font_weight(weight(if selected { 600 } else { 500 }));
                            ui.row()
                                .w_fill()
                                .h(2.0)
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

        // 4. Tab content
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
        match active_tab {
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
        }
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
    let synced = ctx.synced;
    let is_local = ctx.is_local;
    let sub_card_bg = ctx.sub_card_bg;
    let sub_card_border = ctx.sub_card_border;
    let pid = row.plugin_id.clone();
    let policy = row.policy.clone();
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

    let reasoning_efforts: Vec<String> = resolved_model
        .map(|e| e.reasoning_efforts.clone())
        .unwrap_or_default();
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
        &reasoning_efforts,
    );

    let explicit_context_cap = live
        .model_policy
        .per_agent_max_context_tokens
        .get(agent_id)
        .copied();
    let global_context_cap = live.model_policy.global_max_context_tokens;

    ui.column()
        .w_fill()
        .h_fill()
        .min_w(0.0)
        .p(16.0)
        .gap(16.0)
        .rounded(10.0)
        .bg(sub_card_bg)
        .border(1.0, sub_card_border)
        .children(|ui| {
            // Row 1: 默认模型
            ui.row()
                .w_fill()
                .items_center()
                .gap(12.0)
                .children(|ui| {
                    label(ui, type_scale::SUB, p.text_secondary, "默认模型").w(72.0);
                    let (_, model_resp) = ui
                        .row()
                        .w_fill()
                        .min_w(140.0)
                        .max_w(360.0)
                        .h(32.0)
                        .px(12.0)
                        .rounded_full()
                        .bg(c(p.surface_container_high()))
                        .when(!flags.router_blocked, |r| r.hover(|s| s.bg(hover_bg)))
                        .items_center()
                        .justify_between()
                        .gap(8.0)
                        .children_with_response(|ui| {
                            let pill_label = if flags.router_blocked {
                                "请先启用路由核心组件"
                            } else {
                                model_pill_text.as_str()
                            };
                            label(
                                ui,
                                type_scale::SUB,
                                if flags.router_blocked {
                                    p.text_tertiary()
                                } else {
                                    p.text_primary
                                },
                                pill_label,
                            )
                            .font_weight(weight(500))
                            .truncate();
                            ui.icon(IconName::ChevronDown)
                                .size(12.0)
                                .text_color(c(if flags.router_blocked {
                                    p.text_tertiary()
                                } else {
                                    p.text_secondary
                                }));
                        });
                    if !flags.router_blocked {
                        pointer_on_hover(ui, &model_resp);
                        if model_resp.clicked() {
                            actions.push(AgentUiAction::OpenModelSheet {
                                plugin_id: pid.clone(),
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

            // Row 2: 思考强度（自适应滑动 bar）
            ui.row()
                .w_fill()
                .items_center()
                .gap(12.0)
                .children(|ui| {
                    label(ui, type_scale::SUB, p.text_secondary, "思考强度").w(72.0);

                    if reasoning_efforts.is_empty() {
                        label(
                            ui,
                            type_scale::SUB,
                            p.text_tertiary(),
                            "当前模型不支持思考强度调节",
                        )
                        .w_fill();
                    } else if reasoning_efforts.len() == 1 {
                        let single = effort_display_label(&reasoning_efforts[0], has_both_off_none);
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

                        ui.column()
                            .w_fill()
                            .min_w(120.0)
                            .max_w(360.0)
                            .gap(4.0)
                            .children(|ui| {
                                ui.key(("agent-effort-slider", pid.as_str()), |ui| {
                                    if ui
                                        .slider(&mut slider_idx, 0..=max_idx)
                                        .step(1)
                                        .w_fill()
                                        .changed()
                                    {
                                        picked_idx = Some(slider_idx as usize);
                                    }
                                });
                                ui.row()
                                    .w_fill()
                                    .items_center()
                                    .justify_between()
                                    .children(|ui| {
                                        for (idx, level) in reasoning_efforts.iter().enumerate() {
                                            let is_cur = idx as u32 == current_idx;
                                            let tick_text =
                                                effort_display_label(level, has_both_off_none);
                                            let (_, tick_resp) = ui
                                                .row()
                                                .px(2.0)
                                                .children_with_response(|ui| {
                                                    label(
                                                        ui,
                                                        type_scale::CAPTION,
                                                        if is_cur {
                                                            p.accent_text()
                                                        } else {
                                                            p.text_tertiary()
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
                                    });
                            });

                        if explicit_effort.is_some() {
                            if ui.button("恢复默认").ghost().clicked() {
                                actions.push(AgentUiAction::SaveEffort {
                                    plugin_id: pid.clone(),
                                    agent_id: agent_id.to_string(),
                                    current_policy: policy.clone(),
                                    current_model_policy: live.model_policy.clone(),
                                    effort: None,
                                });
                            }
                        } else {
                            let cur_label = reasoning_efforts
                                .get(current_idx as usize)
                                .map(|lv| effort_display_label(lv, has_both_off_none))
                                .unwrap_or_else(|| "默认".to_string());
                            let badge_label = format!("默认 · {cur_label}");
                            ui.row()
                                .h(26.0)
                                .px(10.0)
                                .rounded_full()
                                .bg(c(p.surface_container_high()))
                                .items_center()
                                .children(|ui| {
                                    label(ui, type_scale::CAPTION, p.text_secondary, &badge_label)
                                        .font_weight(weight(500));
                                });
                        }

                        if let Some(next_i) = picked_idx
                            && let Some(next_level) = reasoning_efforts.get(next_i)
                        {
                            actions.push(AgentUiAction::SaveEffort {
                                plugin_id: pid.clone(),
                                agent_id: agent_id.to_string(),
                                current_policy: policy.clone(),
                                current_model_policy: live.model_policy.clone(),
                                effort: Some(next_level.clone()),
                            });
                        }
                    }
                });

            hairline_h(ui, p);

            // Row 3: 上下文上限 quick preset pills (wraps cleanly beside label)
            ui.row()
                .w_fill()
                .items_start()
                .gap(12.0)
                .children(|ui| {
                    label(ui, type_scale::SUB, p.text_secondary, "上下文上限")
                        .w(72.0)
                        .mt(5.0);
                    ui.flow().w_fill().gap(8.0).children(|ui| {
                        let is_follow_global = explicit_context_cap.is_none();
                        let follow_label = match global_context_cap {
                            Some(g) => format!("跟随全局 ({})", format_context_tokens(g)),
                            None => "跟随全局 (不限)".to_string(),
                        };
                        if inline_choice_pill(ui, p, &follow_label, is_follow_global, true) {
                            actions.push(AgentUiAction::SaveContextCap {
                                plugin_id: pid.clone(),
                                display_name: display_name.to_string(),
                                current_model_policy: live.model_policy.clone(),
                                cap: None,
                                synced,
                            });
                        }
                        for &(preset_label, tokens) in AGENT_CONTEXT_PRESETS {
                            let selected = explicit_context_cap == Some(tokens);
                            if inline_choice_pill(ui, p, preset_label, selected, true) {
                                actions.push(AgentUiAction::SaveContextCap {
                                    plugin_id: pid.clone(),
                                    display_name: display_name.to_string(),
                                    current_model_policy: live.model_policy.clone(),
                                    cap: Some(tokens),
                                    synced,
                                });
                            }
                        }
                    });
                });

            // Optional post-save context resync hint
            if is_local && flags.is_resync_hint && synced {
                ui.row()
                    .w_fill()
                    .px(12.0)
                    .py(8.0)
                    .rounded(8.0)
                    .bg(c_alpha(
                        p.primary_container(),
                        if p.is_dark() { 0.25 } else { 0.45 },
                    ))
                    .items_center()
                    .justify_between()
                    .gap(10.0)
                    .children(|ui| {
                        label(
                            ui,
                            type_scale::SUB,
                            p.on_primary_container(),
                            format!(
                                "已更新 {display_name} 上下文上限；如外部工具配置文件记录了上下文长度，可点击「预览变更」。"
                            ),
                        )
                        .w_fill();
                        ui.row().items_center().gap(6.0).children(|ui| {
                            if ui.button("预览变更").outline().clicked() {
                                with_agents_ui(|s| s.context_resync_hint_agent = None);
                                actions.push(AgentUiAction::PlanSync {
                                    plugin_id: pid.clone(),
                                    policy: policy.clone(),
                                });
                            }
                            if ui
                                .button("关闭")
                                .icon(IconName::Close)
                                .icon_only()
                                .tooltip("关闭提示")
                                .ghost()
                                .clicked()
                            {
                                with_agents_ui(|s| s.context_resync_hint_agent = None);
                            }
                        });
                    });
            }
        });
}
