//! Compact 52px stacked row for a detected AI tool, inline thinking-effort/context strips, and policy mutators.

use cpui::Ui;
use cpui_icons::IconName;
use zenpie_api::ModelPolicyDto;

use super::drawer::render_agent_expanded_details;
use super::model_picker::{ModelPickerEntry, resolve_model_entry};
use super::{
    AGENT_CONTEXT_PRESETS, AgentRowColumns, AgentUiAction, canonical_agent_id,
    effort_display_label, format_context_tokens, friendly_tool_name, with_agents_ui,
};
use crate::agent_sync::{
    AgentOwnershipMode, AgentSyncPolicy, highest_supported_effort, resolve_effective_agent_effort,
};
use crate::pages::Status;
use crate::session::{Command, LiveAgentRow};
use crate::tokens::{Palette, type_scale};
use crate::ui::ShellView;
use crate::ui::components::{
    c, c_alpha, dot, hairline_h, label, pointer_on_hover, state_layer_hover, weight,
};
use crate::ui::state::LiveMatrix;

/// Per-row UI layout and expansion flags passed into [`render_agent_stacked_row`].
pub(super) struct AgentRowViewFlags<'a> {
    pub(super) cols: AgentRowColumns,
    pub(super) gateway_default_model: Option<&'a str>,
    pub(super) is_expanded: bool,
    pub(super) is_effort_open: bool,
    pub(super) is_context_open: bool,
    pub(super) is_resync_hint: bool,
}

/// Compact 52px Google Workspace row for a detected AI tool, with aligned fixed-width model,
/// thinking-effort, context cap, and action columns plus expandable sync settings.
pub(super) fn render_agent_stacked_row(
    ui: &mut Ui<'_>,
    p: &Palette,
    live: &LiveMatrix,
    row: &LiveAgentRow,
    entries: Vec<ModelPickerEntry>,
    flags: AgentRowViewFlags<'_>,
    actions: &mut Vec<AgentUiAction>,
) {
    let hover_bg = state_layer_hover(p, false);
    let pid = row.plugin_id.clone();
    let agent_id = canonical_agent_id(&pid);
    let display_name = friendly_tool_name(&pid, &row.name);
    let policy = row.policy.clone();
    let mode = policy.mode;
    let cols = flags.cols;

    let pinned_model = policy
        .default_model
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let effective_model_id = pinned_model.or(flags.gateway_default_model);
    let resolved_model = effective_model_id.and_then(|mid| resolve_model_entry(mid, &entries));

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
    let gateway_effort = live
        .model_policy
        .reasoning_effort_for_agent(Some(&agent_id));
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
        .get(&agent_id)
        .copied();
    let global_context_cap = live.model_policy.global_max_context_tokens;

    let synced = row.last_snapshot.is_some()
        || row.private_state.has_managed_rules
        || !row.private_state.managed_skill_names.is_empty();
    let status_dot =
        if mode == AgentOwnershipMode::FullTakeover && row.private_state.has_any_private() {
            Status::Warn
        } else if synced {
            Status::Ok
        } else {
            Status::Idle
        };

    let is_local = live.active_workspace.is_local();

    ui.column().w_fill().children(|ui| {
        // Primary 52px stacked row
        ui.row()
            .w_fill()
            .min_h(52.0)
            .px(18.0)
            .py(8.0)
            .items_center()
            .gap(cols.row_gap)
            .children(|ui| {
                // Column 1: fixed-width tool name + status dot
                ui.row()
                    .w(cols.name_w)
                    .items_center()
                    .gap(10.0)
                    .children(|ui| {
                        dot(ui, p, status_dot);
                        label(ui, type_scale::BODY, p.text_primary, &display_name)
                            .w_fill()
                            .font_weight(weight(600))
                            .truncate();
                    });

                // Column 2: fixed-width default model pill
                let (_, model_resp) = ui
                    .row()
                    .w(cols.model_w)
                    .h(30.0)
                    .px(12.0)
                    .rounded_full()
                    .bg(c(p.surface_container_high()))
                    .hover(|s| s.bg(hover_bg))
                    .items_center()
                    .justify_between()
                    .gap(6.0)
                    .children_with_response(|ui| {
                        label(ui, type_scale::SUB, p.text_primary, &model_pill_text)
                            .w_fill()
                            .font_weight(weight(500))
                            .truncate();
                        ui.icon(IconName::ChevronDown)
                            .size(12.0)
                            .text_color(c(p.text_secondary));
                    });
                pointer_on_hover(ui, &model_resp);
                if model_resp.clicked() {
                    actions.push(AgentUiAction::OpenModelSheet {
                        plugin_id: pid.clone(),
                        agent_name: display_name.clone(),
                        policy: policy.clone(),
                        model_policy: live.model_policy.clone(),
                        gateway_default: flags.gateway_default_model.map(ToString::to_string),
                        entries: entries.clone(),
                    });
                }

                // Column 3 (optional): fixed-width thinking effort pill
                if cols.show_effort_col {
                    ui.row().w(cols.effort_w).items_center().children(|ui| {
                        if !reasoning_efforts.is_empty() {
                            let eff_label = match effective_effort.as_deref() {
                                Some(lv) => format!(
                                    "思考强度: {}",
                                    effort_display_label(lv, has_both_off_none)
                                ),
                                None => "思考强度: 默认".to_string(),
                            };
                            let active_eff = flags.is_effort_open || explicit_effort.is_some();
                            let eff_hover = state_layer_hover(p, active_eff);
                            let (_, eff_resp) = ui
                                .row()
                                .w_fill()
                                .h(30.0)
                                .px(10.0)
                                .rounded_full()
                                .bg(c(if active_eff {
                                    p.primary_container()
                                } else {
                                    p.surface_container_high()
                                }))
                                .hover(|s| s.bg(eff_hover))
                                .items_center()
                                .justify_between()
                                .gap(4.0)
                                .children_with_response(|ui| {
                                    label(
                                        ui,
                                        type_scale::SUB,
                                        if active_eff {
                                            p.on_primary_container()
                                        } else {
                                            p.text_primary
                                        },
                                        &eff_label,
                                    )
                                    .w_fill()
                                    .font_weight(weight(500))
                                    .truncate();
                                    ui.icon(IconName::ChevronDown).size(12.0).text_color(c(
                                        if active_eff {
                                            p.on_primary_container()
                                        } else {
                                            p.text_secondary
                                        },
                                    ));
                                });
                            pointer_on_hover(ui, &eff_resp);
                            if eff_resp.clicked() {
                                with_agents_ui(|s| {
                                    s.context_picker_agent = None;
                                    if s.effort_picker_agent.as_deref() == Some(pid.as_str()) {
                                        s.effort_picker_agent = None;
                                    } else {
                                        s.effort_picker_agent = Some(pid.clone());
                                    }
                                });
                            }
                        }
                    });
                }

                // Column 4: fixed-width context cap pill
                let active_ctx = flags.is_context_open || explicit_context_cap.is_some();
                let ctx_hover = state_layer_hover(p, active_ctx);
                let ctx_label = match (explicit_context_cap, global_context_cap) {
                    (Some(cap), _) => format!("上下文: {}", format_context_tokens(cap)),
                    (None, Some(gcap)) => format!("上下文: {}", format_context_tokens(gcap)),
                    (None, None) => "上下文: 默认".to_string(),
                };
                ui.row().w(cols.context_w).items_center().children(|ui| {
                    let (_, ctx_resp) = ui
                        .row()
                        .w_fill()
                        .h(30.0)
                        .px(10.0)
                        .rounded_full()
                        .bg(c(if active_ctx {
                            p.primary_container()
                        } else {
                            p.surface_container_high()
                        }))
                        .hover(|s| s.bg(ctx_hover))
                        .items_center()
                        .justify_between()
                        .gap(5.0)
                        .children_with_response(|ui| {
                            label(
                                ui,
                                type_scale::SUB,
                                if active_ctx {
                                    p.on_primary_container()
                                } else {
                                    p.text_primary
                                },
                                &ctx_label,
                            )
                            .tabular_nums(true)
                            .w_fill()
                            .font_weight(weight(500))
                            .truncate();
                            ui.icon(IconName::ChevronDown).size(12.0).text_color(c(
                                if active_ctx {
                                    p.on_primary_container()
                                } else {
                                    p.text_secondary
                                },
                            ));
                        });
                    pointer_on_hover(ui, &ctx_resp);
                    if ctx_resp.clicked() {
                        with_agents_ui(|s| {
                            s.effort_picker_agent = None;
                            if s.context_picker_agent.as_deref() == Some(pid.as_str()) {
                                s.context_picker_agent = None;
                            } else {
                                s.context_picker_agent = Some(pid.clone());
                            }
                        });
                    }
                });

                ui.spacer();

                // Column 5: fixed-width right action column (sync CTA + settings toggle)
                ui.row()
                    .w(cols.actions_w)
                    .items_center()
                    .justify_end()
                    .gap(8.0)
                    .children(|ui| {
                        match mode {
                            AgentOwnershipMode::Private => {
                                if ui
                                    .button("解除同步")
                                    .outline()
                                    .small()
                                    .disabled(!is_local)
                                    .clicked()
                                {
                                    actions.push(AgentUiAction::PlanUnsync {
                                        plugin_id: pid.clone(),
                                    });
                                }
                            }
                            AgentOwnershipMode::Merge => {
                                if ui
                                    .button(if synced { "预览变更" } else { "一键同步" })
                                    .primary()
                                    .small()
                                    .disabled(!is_local)
                                    .clicked()
                                {
                                    actions.push(AgentUiAction::PlanSync {
                                        plugin_id: pid.clone(),
                                        policy: policy.clone(),
                                    });
                                }
                            }
                            AgentOwnershipMode::FullTakeover => {
                                if ui
                                    .button("预览变更")
                                    .danger()
                                    .small()
                                    .disabled(!is_local)
                                    .clicked()
                                {
                                    actions.push(AgentUiAction::PlanSync {
                                        plugin_id: pid.clone(),
                                        policy: policy.clone(),
                                    });
                                }
                            }
                        }

                        let (_, expand_resp) = ui
                            .row()
                            .size(30.0, 30.0)
                            .rounded_full()
                            .hover(|s| s.bg(hover_bg))
                            .center()
                            .children_with_response(|ui| {
                                ui.icon(if flags.is_expanded {
                                    IconName::ChevronDown
                                } else {
                                    IconName::Settings
                                })
                                .size(14.0)
                                .text_color(c(if flags.is_expanded {
                                    p.primary()
                                } else {
                                    p.text_secondary
                                }));
                            });
                        pointer_on_hover(ui, &expand_resp);
                        if expand_resp.clicked() {
                            with_agents_ui(|s| {
                                if s.expanded_agent.as_deref() == Some(pid.as_str()) {
                                    s.expanded_agent = None;
                                } else {
                                    s.expanded_agent = Some(pid.clone());
                                }
                            });
                        }
                    });
            });

        // Inline thinking-effort picker strip
        if flags.is_effort_open && !reasoning_efforts.is_empty() {
            hairline_h(ui, p);
            let strip_alpha = if p.is_translucent() { 0.65 } else { 0.55 };
            ui.row()
                .w_fill()
                .px(18.0)
                .py(10.0)
                .bg(c_alpha(p.surface_container_high(), strip_alpha))
                .items_center()
                .justify_between()
                .gap(12.0)
                .children(|ui| {
                    ui.row()
                        .w_fill()
                        .flex_wrap()
                        .items_center()
                        .gap(10.0)
                        .children(|ui| {
                            label(ui, type_scale::SUB, p.text_secondary, "选择思考强度");
                            ui.row()
                                .flex_wrap()
                                .items_center()
                                .gap(6.0)
                                .children(|ui| {
                                    let is_default = explicit_effort.is_none();
                                    let default_chip_label =
                                        match highest_supported_effort(&reasoning_efforts) {
                                            Some(top) => format!(
                                                "默认 ({})",
                                                effort_display_label(top, has_both_off_none)
                                            ),
                                            None => "默认".to_string(),
                                        };
                                    if inline_choice_pill(ui, p, &default_chip_label, is_default, false)
                                    {
                                        actions.push(AgentUiAction::SaveEffort {
                                            plugin_id: pid.clone(),
                                            agent_id: agent_id.clone(),
                                            current_policy: policy.clone(),
                                            current_model_policy: live.model_policy.clone(),
                                            effort: None,
                                        });
                                    }

                                    for level in &reasoning_efforts {
                                        let selected = explicit_effort
                                            .as_deref()
                                            .is_some_and(|cur| cur.eq_ignore_ascii_case(level));
                                        let lv_label =
                                            effort_display_label(level, has_both_off_none);
                                        if inline_choice_pill(ui, p, &lv_label, selected, false) {
                                            actions.push(AgentUiAction::SaveEffort {
                                                plugin_id: pid.clone(),
                                                agent_id: agent_id.clone(),
                                                current_policy: policy.clone(),
                                                current_model_policy: live.model_policy.clone(),
                                                effort: Some(level.clone()),
                                            });
                                        }
                                    }
                                });
                        });
                    if ui
                        .button("关闭")
                        .icon(IconName::Close)
                        .icon_only()
                        .tooltip("关闭")
                        .ghost()
                        .small()
                        .clicked()
                    {
                        with_agents_ui(|s| s.effort_picker_agent = None);
                    }
                });
        }

        // Inline context cap picker strip or post-save resync hint strip
        if flags.is_context_open {
            hairline_h(ui, p);
            let strip_alpha = if p.is_translucent() { 0.65 } else { 0.55 };
            ui.row()
                .w_fill()
                .px(18.0)
                .py(10.0)
                .bg(c_alpha(p.surface_container_high(), strip_alpha))
                .items_center()
                .justify_between()
                .gap(12.0)
                .children(|ui| {
                    ui.row()
                        .w_fill()
                        .flex_wrap()
                        .items_center()
                        .gap(10.0)
                        .children(|ui| {
                            label(ui, type_scale::SUB, p.text_secondary, "切换上下文上限");
                            ui.row()
                                .flex_wrap()
                                .items_center()
                                .gap(6.0)
                                .children(|ui| {
                                    let is_follow_global = explicit_context_cap.is_none();
                                    let follow_label = match global_context_cap {
                                        Some(g) => {
                                            format!("跟随全局 ({})", format_context_tokens(g))
                                        }
                                        None => "跟随全局 (不限)".to_string(),
                                    };
                                    if inline_choice_pill(
                                        ui,
                                        p,
                                        &follow_label,
                                        is_follow_global,
                                        true,
                                    ) {
                                        actions.push(AgentUiAction::SaveContextCap {
                                            plugin_id: pid.clone(),
                                            display_name: display_name.clone(),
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
                                                display_name: display_name.clone(),
                                                current_model_policy: live.model_policy.clone(),
                                                cap: Some(tokens),
                                                synced,
                                            });
                                        }
                                    }
                                });
                        });

                    ui.row().items_center().gap(6.0).children(|ui| {
                        if ui.button("全局策略 →").ghost().small().clicked() {
                            with_agents_ui(|s| s.context_picker_agent = None);
                            actions.push(AgentUiAction::GotoRoutingPolicy);
                        }
                        if ui
                            .button("关闭")
                            .icon(IconName::Close)
                            .icon_only()
                            .tooltip("关闭")
                            .ghost()
                            .small()
                            .clicked()
                        {
                            with_agents_ui(|s| s.context_picker_agent = None);
                        }
                    });
                });
        } else if is_local && flags.is_resync_hint && !flags.is_effort_open && synced {
            hairline_h(ui, p);
            ui.row()
                .w_fill()
                .px(18.0)
                .py(8.0)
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
                            "已更新 {display_name} 上下文上限；如外部工具配置文件记录了上下文长度，可点击右侧预览变更。"
                        ),
                    )
                    .w_fill();
                    ui.row().items_center().gap(6.0).children(|ui| {
                        if ui.button("预览变更").outline().small().clicked() {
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
                            .small()
                            .clicked()
                        {
                            with_agents_ui(|s| s.context_resync_hint_agent = None);
                        }
                    });
                });
        }

        if flags.is_expanded {
            render_agent_expanded_details(ui, p, row, actions);
        }
    });
}

fn inline_choice_pill(
    ui: &mut Ui<'_>,
    p: &Palette,
    text: &str,
    selected: bool,
    tabular: bool,
) -> bool {
    let hover = state_layer_hover(p, selected);
    let (_, resp) = ui
        .row()
        .h(28.0)
        .px(12.0)
        .rounded_full()
        .bg(c(if selected {
            p.primary_container()
        } else {
            p.surface_container_high()
        }))
        .hover(|s| s.bg(hover))
        .items_center()
        .children_with_response(|ui| {
            let txt = label(
                ui,
                type_scale::SUB,
                if selected {
                    p.on_primary_container()
                } else {
                    p.text_primary
                },
                text,
            )
            .font_weight(weight(if selected { 600 } else { 500 }));
            if tabular {
                let _ = txt.tabular_nums(true);
            }
        });
    pointer_on_hover(ui, &resp);
    resp.clicked()
}

impl ShellView {
    pub(super) fn save_agent_context_cap(
        &mut self,
        plugin_id: &str,
        display_name: &str,
        current_model_policy: &ModelPolicyDto,
        cap: Option<u64>,
        synced: bool,
    ) {
        let agent_id = canonical_agent_id(plugin_id);
        let mut next_mp = current_model_policy.clone();
        match cap {
            Some(tokens) => {
                next_mp
                    .per_agent_max_context_tokens
                    .insert(agent_id, tokens);
            }
            None => {
                next_mp.per_agent_max_context_tokens.remove(&agent_id);
            }
        }
        if let Some(live) = &mut self.live {
            live.model_policy = next_mp.clone();
            let _ = live.tx.send(Command::SaveModelPolicy(next_mp));
            let cap_label = cap
                .map(format_context_tokens)
                .unwrap_or_else(|| "跟随全局".to_string());
            let msg = format!("已将 {display_name} 上下文上限设为 {cap_label}");
            live.message = Some(msg.clone());
            self.push_toast(msg, false);
        }
        with_agents_ui(|s| {
            s.context_resync_hint_agent = synced.then(|| plugin_id.to_string());
        });
    }

    pub(super) fn apply_agent_policy(&mut self, plugin_id: &str, policy: AgentSyncPolicy) {
        if let Some(live) = &mut self.live {
            if let Some(row) = live
                .agent_rows
                .iter_mut()
                .find(|r| r.plugin_id == plugin_id)
            {
                row.policy = policy.clone();
            }
            let _ = live.tx.send(Command::SaveAgentSyncPolicy {
                plugin_id: plugin_id.to_string(),
                policy,
            });
        }
    }

    pub(super) fn save_agent_reasoning_effort(
        &mut self,
        plugin_id: &str,
        agent_id: &str,
        current_policy: &AgentSyncPolicy,
        current_model_policy: &ModelPolicyDto,
        effort: Option<String>,
    ) {
        let mut next_mp = current_model_policy.clone();
        match effort.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(val) => {
                next_mp
                    .per_agent_reasoning_effort
                    .insert(agent_id.to_string(), val.to_string());
            }
            None => {
                next_mp.per_agent_reasoning_effort.remove(agent_id);
            }
        }
        let mut next_agent_pol = current_policy.clone();
        next_agent_pol.reasoning_effort = effort
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());

        if let Some(live) = &mut self.live {
            live.model_policy = next_mp.clone();
            if let Some(row) = live
                .agent_rows
                .iter_mut()
                .find(|r| r.plugin_id == plugin_id)
            {
                row.policy = next_agent_pol.clone();
            }
            let _ = live.tx.send(Command::SaveAgentSyncPolicy {
                plugin_id: plugin_id.to_string(),
                policy: next_agent_pol,
            });
            let _ = live.tx.send(Command::SaveModelPolicy(next_mp));
        }
    }
}
