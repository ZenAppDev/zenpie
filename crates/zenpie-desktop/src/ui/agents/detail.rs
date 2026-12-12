//! Right-pane AI Tool detail card following the tabbed workspace design:
//! header (status + sync toggle), underline tabs (`模型配置`, `工具集 (MCP)`, `技能库`,
//! `AGENTS.md`, `变更记录`), default model selector, thinking effort slider, and context cap presets.

use std::collections::BTreeSet;

use cpui::Ui;
use cpui_icons::IconName;

use super::model_picker::{ModelPickerEntry, resolve_model_entry};
use super::row::inline_choice_pill;
use super::{
    AGENT_CONTEXT_PRESETS, AgentUiAction, canonical_agent_id, effort_display_label,
    format_context_tokens, friendly_tool_name, with_agents_ui,
};
use crate::agent_sync::{AgentOwnershipMode, resolve_effective_agent_effort};
use crate::matrix::{
    Capability, MatrixRow, is_agent_enabled_on_assignment, set_agent_on_assignment,
};
use crate::pages::Status;
use crate::session::LiveAgentRow;
use crate::tokens::{Palette, type_scale};
use crate::ui::components::{
    c, c_alpha, dot, hairline_h, label, mono_chip, mono_text, pointer_on_hover, state_layer_hover,
    status_pill, tonal_section, weight,
};
use crate::ui::state::{LiveMatrix, row_key};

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
        match active_tab {
            AgentDetailTab::Config => {
                render_config_tab(
                    ui,
                    p,
                    live,
                    row,
                    &agent_id,
                    &display_name,
                    &entries,
                    &flags,
                    synced,
                    is_local,
                    sub_card_bg,
                    sub_card_border,
                    actions,
                );
            }
            AgentDetailTab::Mcp => {
                render_mcp_tab(
                    ui,
                    p,
                    live,
                    row,
                    &agent_id,
                    sub_card_bg,
                    sub_card_border,
                    actions,
                );
            }
            AgentDetailTab::Skills => {
                render_skills_tab(
                    ui,
                    p,
                    live,
                    row,
                    &agent_id,
                    sub_card_bg,
                    sub_card_border,
                    actions,
                );
            }
            AgentDetailTab::Rules => {
                render_rules_tab(ui, p, row, sub_card_bg, sub_card_border, actions);
            }
            AgentDetailTab::History => {
                render_history_tab(
                    ui,
                    p,
                    row,
                    synced,
                    is_local,
                    sub_card_bg,
                    sub_card_border,
                    actions,
                );
            }
        }
    });
}

#[allow(clippy::too_many_arguments)]
fn render_config_tab(
    ui: &mut Ui<'_>,
    p: &Palette,
    live: &LiveMatrix,
    row: &LiveAgentRow,
    agent_id: &str,
    display_name: &str,
    entries: &[ModelPickerEntry],
    flags: &AgentDetailViewFlags<'_>,
    synced: bool,
    is_local: bool,
    sub_card_bg: cpui::Color,
    sub_card_border: cpui::Color,
    actions: &mut Vec<AgentUiAction>,
) {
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

/// Single ZenPie-managed MCP or Skill item evaluated for a specific AI tool.
#[derive(Debug, Clone)]
pub(super) struct AgentMatrixItem {
    pub(super) row: MatrixRow,
    pub(super) display_name: String,
    pub(super) enabled_for_agent: bool,
    pub(super) globally_enabled: bool,
}

/// Collect all ZenPie-managed MCPs or Skills from `LiveMatrix::rows` (honoring pending `drafts`),
/// annotated with whether each item is currently enabled for `agent_id`.
pub(super) fn all_matrix_items_for_agent(
    live: &LiveMatrix,
    cap: Capability,
    agent_id: &str,
) -> Vec<AgentMatrixItem> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for base in live.rows.iter().filter(|r| r.capability == cap) {
        let eff = live.drafts.get(&row_key(base)).unwrap_or(base);
        let id = eff.assignment.id.clone();
        if !seen.insert(id.clone()) {
            continue;
        }
        let display_name = if !eff.assignment.label.trim().is_empty() {
            eff.assignment.label.trim().to_string()
        } else if cap == Capability::Mcp {
            live.mcp_servers
                .iter()
                .find(|s| s.id == id && !s.label.trim().is_empty())
                .map(|s| s.label.trim().to_string())
                .unwrap_or_else(|| id.clone())
        } else {
            id.clone()
        };
        out.push(AgentMatrixItem {
            row: eff.clone(),
            display_name,
            enabled_for_agent: is_agent_enabled_on_assignment(&eff.assignment, agent_id),
            globally_enabled: eff.assignment.enabled,
        });
    }
    out
}

/// Resolve the list of enabled ZenPie MCPs or Skills assigned to `agent_id` from authoritative
/// `LiveMatrix::rows` (honoring pending `drafts` overrides and per-tool `Targets` filters).
#[cfg(test)]
pub(super) fn assigned_matrix_items_for_agent(
    live: &LiveMatrix,
    cap: Capability,
    agent_id: &str,
) -> Vec<(String, String)> {
    all_matrix_items_for_agent(live, cap, agent_id)
        .into_iter()
        .filter(|item| item.enabled_for_agent)
        .map(|item| (item.row.assignment.id, item.display_name))
        .collect()
}

pub(super) fn collect_known_agent_columns(live: &LiveMatrix) -> Vec<String> {
    let mut seen = BTreeSet::new();
    let mut cols = Vec::new();
    for ar in live.agent_rows.iter().filter(|r| r.active && r.detected) {
        let norm = canonical_agent_id(&ar.plugin_id);
        if !norm.is_empty() && seen.insert(norm.clone()) {
            cols.push(norm);
        }
    }
    for a in &live.agents {
        let norm = canonical_agent_id(a);
        if !norm.is_empty() && seen.insert(norm.clone()) {
            cols.push(norm);
        }
    }
    cols
}

pub(super) fn is_following_default_matrix(
    explicit_custom: Option<bool>,
    policy_sync_enabled: bool,
    items: &[AgentMatrixItem],
) -> bool {
    if let Some(is_custom) = explicit_custom {
        return !is_custom;
    }
    if !policy_sync_enabled {
        return false;
    }
    !items
        .iter()
        .any(|item| item.globally_enabled && !item.enabled_for_agent)
}

#[allow(clippy::too_many_arguments)]
fn render_mcp_tab(
    ui: &mut Ui<'_>,
    p: &Palette,
    live: &LiveMatrix,
    row: &LiveAgentRow,
    agent_id: &str,
    sub_card_bg: cpui::Color,
    sub_card_border: cpui::Color,
    actions: &mut Vec<AgentUiAction>,
) {
    render_capability_matrix_tab(
        ui,
        p,
        live,
        row,
        agent_id,
        Capability::Mcp,
        sub_card_bg,
        sub_card_border,
        actions,
    );
}

#[allow(clippy::too_many_arguments)]
fn render_skills_tab(
    ui: &mut Ui<'_>,
    p: &Palette,
    live: &LiveMatrix,
    row: &LiveAgentRow,
    agent_id: &str,
    sub_card_bg: cpui::Color,
    sub_card_border: cpui::Color,
    actions: &mut Vec<AgentUiAction>,
) {
    render_capability_matrix_tab(
        ui,
        p,
        live,
        row,
        agent_id,
        Capability::Skills,
        sub_card_bg,
        sub_card_border,
        actions,
    );
}

#[allow(clippy::too_many_arguments)]
fn render_capability_matrix_tab(
    ui: &mut Ui<'_>,
    p: &Palette,
    live: &LiveMatrix,
    row: &LiveAgentRow,
    agent_id: &str,
    cap: Capability,
    sub_card_bg: cpui::Color,
    sub_card_border: cpui::Color,
    actions: &mut Vec<AgentUiAction>,
) {
    let pid = row.plugin_id.clone();
    let policy = row.policy.clone();
    let is_private = policy.mode == AgentOwnershipMode::Private;
    let items = all_matrix_items_for_agent(live, cap, agent_id);
    let col_agents = collect_known_agent_columns(live);

    let policy_sync_enabled = match cap {
        Capability::Mcp => policy.sync_mcp,
        Capability::Skills => policy.sync_skills,
    };
    let explicit_custom = with_agents_ui(|s| match cap {
        Capability::Mcp => s.custom_mcp_agents.get(&pid).copied(),
        Capability::Skills => s.custom_skills_agents.get(&pid).copied(),
    });
    let mut follow_default =
        is_following_default_matrix(explicit_custom, policy_sync_enabled, &items);

    let (cap_noun, cap_page, private_names, private_heading) = match cap {
        Capability::Mcp => (
            "ZenPie MCPs",
            "MCPs",
            &row.private_state.private_mcp_names,
            "本机已有私有 MCPs",
        ),
        Capability::Skills => (
            "ZenPie 技能",
            "技能库",
            &row.private_state.private_skill_names,
            "本机自有技能",
        ),
    };

    ui.column()
        .w_fill()
        .h_fill()
        .min_w(0.0)
        .p(16.0)
        .gap(12.0)
        .rounded(10.0)
        .bg(sub_card_bg)
        .border(1.0, sub_card_border)
        .children(|ui| {
            // Top bar: 跟随默认 checkbox + right helper/bulk actions
            ui.row()
                .w_fill()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(12.0)
                .children(|ui| {
                    if ui
                        .checkbox(&mut follow_default, "跟随默认")
                        .disabled(is_private)
                        .changed()
                        && !is_private
                    {
                        let next_custom = !follow_default;
                        with_agents_ui(|s| match cap {
                            Capability::Mcp => {
                                s.custom_mcp_agents.insert(pid.clone(), next_custom);
                            }
                            Capability::Skills => {
                                s.custom_skills_agents.insert(pid.clone(), next_custom);
                            }
                        });
                        if follow_default {
                            // Re-enabling follow-default: restore sync toggle + enable all globally active items
                            if !policy_sync_enabled {
                                let mut next = policy.clone();
                                match cap {
                                    Capability::Mcp => next.sync_mcp = true,
                                    Capability::Skills => next.sync_skills = true,
                                }
                                actions.push(AgentUiAction::ApplyPolicy {
                                    plugin_id: pid.clone(),
                                    policy: next,
                                });
                            }
                            let batch: Vec<MatrixRow> = items
                                .iter()
                                .filter(|it| it.globally_enabled && !it.enabled_for_agent)
                                .map(|it| {
                                    let mut updated = it.row.clone();
                                    updated.assignment = set_agent_on_assignment(
                                        &updated.assignment,
                                        agent_id,
                                        &col_agents,
                                        true,
                                    );
                                    updated
                                })
                                .collect();
                            if !batch.is_empty() {
                                actions.push(AgentUiAction::SaveMatrixRows(batch));
                            }
                        }
                    }

                    if follow_default {
                        label(
                            ui,
                            type_scale::CAPTION,
                            p.text_tertiary(),
                            "取消勾选可为当前工具单独选择",
                        );
                    } else if !items.is_empty() && !is_private {
                        ui.row().items_center().gap(6.0).children(|ui| {
                            let all_checked = items.iter().all(|it| it.enabled_for_agent);
                            let none_checked = items.iter().all(|it| !it.enabled_for_agent);
                            if ui.button("全选").ghost().disabled(all_checked).clicked() {
                                if !policy_sync_enabled {
                                    let mut next = policy.clone();
                                    match cap {
                                        Capability::Mcp => next.sync_mcp = true,
                                        Capability::Skills => next.sync_skills = true,
                                    }
                                    actions.push(AgentUiAction::ApplyPolicy {
                                        plugin_id: pid.clone(),
                                        policy: next,
                                    });
                                }
                                let batch: Vec<MatrixRow> = items
                                    .iter()
                                    .filter(|it| !it.enabled_for_agent)
                                    .map(|it| {
                                        let mut updated = it.row.clone();
                                        updated.assignment = set_agent_on_assignment(
                                            &updated.assignment,
                                            agent_id,
                                            &col_agents,
                                            true,
                                        );
                                        updated
                                    })
                                    .collect();
                                if !batch.is_empty() {
                                    actions.push(AgentUiAction::SaveMatrixRows(batch));
                                }
                            }
                            if ui.button("全不选").ghost().disabled(none_checked).clicked() {
                                let batch: Vec<MatrixRow> = items
                                    .iter()
                                    .filter(|it| it.enabled_for_agent)
                                    .map(|it| {
                                        let mut updated = it.row.clone();
                                        updated.assignment = set_agent_on_assignment(
                                            &updated.assignment,
                                            agent_id,
                                            &col_agents,
                                            false,
                                        );
                                        updated
                                    })
                                    .collect();
                                if !batch.is_empty() {
                                    actions.push(AgentUiAction::SaveMatrixRows(batch));
                                }
                            }
                        });
                    }
                });

            hairline_h(ui, p);

            if follow_default {
                let assigned: Vec<&AgentMatrixItem> =
                    items.iter().filter(|it| it.enabled_for_agent).collect();
                label(
                    ui,
                    type_scale::SUB,
                    p.text_secondary,
                    format!("已接入的 {cap_noun}（{}）", assigned.len()),
                );
                if assigned.is_empty() {
                    label(
                        ui,
                        type_scale::SUB,
                        p.text_tertiary(),
                        format!("当前未为该工具启用任何 {cap_noun}，可在「{cap_page}」页勾选分配或取消上方「跟随默认」单独配置。"),
                    );
                } else {
                    ui.flow().w_fill().gap(6.0).children(|ui| {
                        for it in &assigned {
                            mono_chip(ui, p, &it.display_name);
                        }
                    });
                }
            } else {
                let enabled_count = items.iter().filter(|it| it.enabled_for_agent).count();
                label(
                    ui,
                    type_scale::SUB,
                    p.text_secondary,
                    format!("单独配置 {cap_noun}（已选 {enabled_count} / {}）", items.len()),
                );
                if items.is_empty() {
                    label(
                        ui,
                        type_scale::SUB,
                        p.text_tertiary(),
                        format!("尚未在「{cap_page}」中添加任何条目。"),
                    );
                } else {
                    ui.flow().w_fill().gap(10.0).children(|ui| {
                        for it in &items {
                            let mut checked = it.enabled_for_agent;
                            ui.key(("agent-cap-item", pid.as_str(), it.row.assignment.id.as_str()), |ui| {
                                ui.row()
                                    .px(10.0)
                                    .py(6.0)
                                    .rounded(8.0)
                                    .bg(c(if checked {
                                        p.primary_container()
                                    } else {
                                        p.surface_container_high()
                                    }))
                                    .items_center()
                                    .children(|ui| {
                                        if ui
                                            .checkbox(&mut checked, &it.display_name)
                                            .disabled(is_private)
                                            .changed()
                                            && !is_private
                                        {
                                            if checked && !policy_sync_enabled {
                                                let mut next = policy.clone();
                                                match cap {
                                                    Capability::Mcp => next.sync_mcp = true,
                                                    Capability::Skills => next.sync_skills = true,
                                                }
                                                actions.push(AgentUiAction::ApplyPolicy {
                                                    plugin_id: pid.clone(),
                                                    policy: next,
                                                });
                                            }
                                            let mut updated = it.row.clone();
                                            updated.assignment = set_agent_on_assignment(
                                                &updated.assignment,
                                                agent_id,
                                                &col_agents,
                                                checked,
                                            );
                                            actions.push(AgentUiAction::SaveMatrixRows(vec![updated]));
                                        }
                                    });
                            });
                        }
                    });
                }
            }

            if !private_names.is_empty() {
                hairline_h(ui, p);
                label(
                    ui,
                    type_scale::SUB,
                    p.text_secondary,
                    format!("{private_heading}（{}）", private_names.len()),
                );
                ui.flow().w_fill().gap(6.0).children(|ui| {
                    for name in private_names {
                        mono_chip(ui, p, name);
                    }
                });
            }
        });
}

fn render_rules_tab(
    ui: &mut Ui<'_>,
    p: &Palette,
    row: &LiveAgentRow,
    sub_card_bg: cpui::Color,
    sub_card_border: cpui::Color,
    actions: &mut Vec<AgentUiAction>,
) {
    let pid = row.plugin_id.clone();
    let policy = row.policy.clone();
    let has_global = row.rules_support.global_path.is_some();
    let mut sync_rules = has_global && policy.sync_rules;
    let is_private = policy.mode == AgentOwnershipMode::Private;

    ui.column()
        .w_fill()
        .h_fill()
        .min_w(0.0)
        .p(16.0)
        .gap(12.0)
        .rounded(10.0)
        .bg(sub_card_bg)
        .border(1.0, sub_card_border)
        .children(|ui| {
            ui.row()
                .w_fill()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(12.0)
                .children(|ui| {
                    let rules_lbl = if has_global {
                        "跟随默认"
                    } else {
                        "此工具仅支持项目级规则文件"
                    };
                    if ui
                        .checkbox(&mut sync_rules, rules_lbl)
                        .disabled(is_private || !has_global)
                        .changed()
                        && !is_private
                        && has_global
                    {
                        let mut next = policy.clone();
                        next.sync_rules = sync_rules;
                        actions.push(AgentUiAction::ApplyPolicy {
                            plugin_id: pid.clone(),
                            policy: next,
                        });
                    }
                });

            hairline_h(ui, p);

            if let Some(gp) = &row.rules_support.global_path {
                ui.row().w_fill().items_center().gap(8.0).children(|ui| {
                    label(ui, type_scale::SUB, p.text_secondary, "全局规则目标路径");
                    mono_text(ui, p.text_primary, gp).w_fill().truncate();
                });
            }
            if let Some(wp) = &row.rules_support.workspace_path {
                ui.row().w_fill().items_center().gap(8.0).children(|ui| {
                    label(ui, type_scale::SUB, p.text_secondary, "项目级规则路径");
                    mono_text(ui, p.text_primary, wp).w_fill().truncate();
                });
            }

            let state_desc = match (
                row.private_state.has_private_rules,
                row.private_state.has_managed_rules,
            ) {
                (true, true) => {
                    "当前规则文件包含本机手写内容与 ZenPie 同步区，合并模式下互不覆盖。"
                }
                (true, false) => "当前规则文件包含本机手写内容，尚未写入 ZenPie 同步区。",
                (false, true) => "当前规则文件已包含 ZenPie 托管规则区。",
                (false, false) => "本机暂未检测到该工具的规则文件，首次同步时自动创建。",
            };
            label(ui, type_scale::SUB, p.text_tertiary(), state_desc);
        });
}

#[allow(clippy::too_many_arguments)]
fn render_history_tab(
    ui: &mut Ui<'_>,
    p: &Palette,
    row: &LiveAgentRow,
    synced: bool,
    is_local: bool,
    sub_card_bg: cpui::Color,
    sub_card_border: cpui::Color,
    actions: &mut Vec<AgentUiAction>,
) {
    let pid = row.plugin_id.clone();

    ui.column()
        .w_fill()
        .h_fill()
        .min_w(0.0)
        .p(16.0)
        .gap(12.0)
        .rounded(10.0)
        .bg(sub_card_bg)
        .border(1.0, sub_card_border)
        .children(|ui| {
            ui.row()
                .w_fill()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(12.0)
                .children(|ui| {
                    ui.column().w_fill().min_w(0.0).gap(2.0).children(|ui| {
                        label(ui, type_scale::BODY, p.text_primary, "最近同步备份")
                            .font_weight(weight(600));
                        if let Some(snap) = &row.last_snapshot {
                            mono_text(ui, p.text_secondary, snap).truncate();
                        } else {
                            label(
                                ui,
                                type_scale::SUB,
                                p.text_tertiary(),
                                "尚无备份快照；每次写入同步前都会自动创建可还原备份。",
                            );
                        }
                    });

                    if let Some(snap) = &row.last_snapshot
                        && ui
                            .button("还原变更")
                            .icon(IconName::Undo)
                            .outline()
                            .disabled(!is_local)
                            .clicked()
                    {
                        actions.push(AgentUiAction::RollbackSync {
                            plugin_id: pid.clone(),
                            snapshot: snap.clone(),
                            close_preview: false,
                        });
                    }
                });

            hairline_h(ui, p);

            ui.column().w_fill().gap(6.0).children(|ui| {
                ui.row().w_fill().items_center().gap(10.0).children(|ui| {
                    label(ui, type_scale::SUB, p.text_secondary, "插件标识");
                    mono_text(
                        ui,
                        p.text_primary,
                        format!("{} · v{}", row.plugin_id, row.version),
                    );
                });
                if let Some(bin) = &row.binary_path {
                    ui.row().w_fill().items_center().gap(10.0).children(|ui| {
                        label(ui, type_scale::SUB, p.text_secondary, "检测路径");
                        mono_text(ui, p.text_primary, bin).w_fill().truncate();
                    });
                }
                ui.row().w_fill().items_center().gap(10.0).children(|ui| {
                    label(ui, type_scale::SUB, p.text_secondary, "同步状态");
                    label(
                        ui,
                        type_scale::SUB,
                        p.text_primary,
                        if synced {
                            "已同步到本机配置"
                        } else {
                            "尚未执行同步"
                        },
                    );
                });
                if row.plugin_id == "agent-zed" {
                    label(
                        ui,
                        type_scale::SUB,
                        p.text_tertiary(),
                        "API Key 保存在 .zenpie/data/desktop-agent-keys.json（0600 文件）。",
                    );
                }
            });
        });
}
