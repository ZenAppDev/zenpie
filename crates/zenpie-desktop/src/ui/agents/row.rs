//! Compact 52px stacked row for a detected AI tool, inline thinking-effort/context strips, and policy mutators.

use gpui_kit::base::Disableable;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::{Icon, IconName};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use zenpie_api::ModelPolicyDto;

use super::model_picker::{ModelPickerEntry, resolve_model_entry};
use super::sheets::{AgentModelSheetInit, open_agent_model_sheet};
use super::{
    AGENT_CONTEXT_PRESETS, AgentRowColumns, TABULAR_NUMS, canonical_agent_id, effort_display_label,
    format_context_tokens, friendly_tool_name, with_agents_ui,
};
use crate::agent_sync::{
    AgentOwnershipMode, AgentSyncPolicy, highest_supported_effort, resolve_effective_agent_effort,
};
use crate::pages::Status;
use crate::session::{Command, LiveAgentRow};
use crate::shell::PageId;
use crate::tokens::type_scale;
use crate::ui::ShellView;
use crate::ui::components::{c, dot, text, weight};
use crate::ui::motion::state_layer_hover;
use crate::ui::state::LiveMatrix;

/// Per-row UI layout and expansion flags passed into [`ShellView::agent_stacked_row`].
pub(super) struct AgentRowViewFlags<'a> {
    pub(super) cols: AgentRowColumns,
    pub(super) gateway_default_model: Option<&'a str>,
    pub(super) is_expanded: bool,
    pub(super) is_effort_open: bool,
    pub(super) is_context_open: bool,
    pub(super) is_resync_hint: bool,
}

impl ShellView {
    /// Compact 52px Google Workspace row for a detected AI tool, with aligned fixed-width model
    /// and thinking-effort columns plus expandable sync mode and dimension settings.
    pub(super) fn agent_stacked_row(
        &self,
        live: &LiveMatrix,
        row: &LiveAgentRow,
        entries: Vec<ModelPickerEntry>,
        flags: AgentRowViewFlags<'_>,
        cx: &mut Context<Self>,
    ) -> Div {
        let p = self.palette();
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

        let tx_model = live.tx.clone();
        let pid_model = pid.clone();
        let name_model = display_name.clone();
        let pol_model = policy.clone();
        let mp_model = live.model_policy.clone();
        let gw_model = flags.gateway_default_model.map(ToString::to_string);
        let entries_sheet = entries.clone();
        let reduce_motion = self.reduce_motion();

        let pid_sel = pid.clone();
        let model_pill = div()
            .id(SharedString::from(format!("agent-pick-model-{pid}")))
            .debug_selector(move || format!("agent-row-model-{pid_sel}"))
            .w(px(cols.model_w))
            .flex_none()
            .h(px(30.))
            .px(px(12.))
            .rounded_full()
            .bg(c(p.surface_container_high()))
            .hover(move |d| d.bg(hover_bg))
            .cursor_pointer()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(6.))
            .child(
                text(type_scale::SUB, p.text_primary, model_pill_text)
                    .flex_1()
                    .min_w_0()
                    .font_weight(weight(500))
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .text_ellipsis(),
            )
            .child(
                div().flex_none().flex().items_center().child(
                    Icon::new(IconName::ChevronDown)
                        .size(px(12.))
                        .text_color(c(p.text_secondary)),
                ),
            )
            .on_click(cx.listener(move |_, _: &ClickEvent, window, cx| {
                open_agent_model_sheet(
                    window,
                    cx,
                    AgentModelSheetInit {
                        tx: tx_model.clone(),
                        plugin_id: pid_model.clone(),
                        agent_name: name_model.clone(),
                        policy: pol_model.clone(),
                        model_policy: mp_model.clone(),
                        gateway_default: gw_model.clone(),
                        entries: entries_sheet.clone(),
                        reduce_motion,
                    },
                );
            }));

        let effort_pill = (!reasoning_efforts.is_empty()).then(|| {
            let pid_eff = pid.clone();
            let eff_label = match effective_effort.as_deref() {
                Some(lv) => format!("思考强度: {}", effort_display_label(lv, has_both_off_none)),
                None => "思考强度: 默认".to_string(),
            };
            let active_eff = flags.is_effort_open || explicit_effort.is_some();
            div()
                .id(SharedString::from(format!("agent-effort-pill-{pid}")))
                .w_full()
                .h(px(30.))
                .px(px(10.))
                .rounded_full()
                .bg(if active_eff {
                    c(p.primary_container())
                } else {
                    c(p.surface_container_high())
                })
                .hover(move |d| d.bg(state_layer_hover(p, active_eff)))
                .cursor_pointer()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(4.))
                .child(
                    text(
                        type_scale::SUB,
                        if active_eff {
                            p.on_primary_container()
                        } else {
                            p.text_primary
                        },
                        eff_label,
                    )
                    .flex_1()
                    .min_w_0()
                    .font_weight(weight(500))
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .text_ellipsis(),
                )
                .child(
                    div().flex_none().flex().items_center().child(
                        Icon::new(IconName::ChevronDown).size(px(12.)).text_color(c(
                            if active_eff {
                                p.on_primary_container()
                            } else {
                                p.text_secondary
                            },
                        )),
                    ),
                )
                .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| {
                    with_agents_ui(|s| {
                        s.context_picker_agent = None;
                        if s.effort_picker_agent.as_deref() == Some(pid_eff.as_str()) {
                            s.effort_picker_agent = None;
                        } else {
                            s.effort_picker_agent = Some(pid_eff.clone());
                        }
                    });
                    cx.notify();
                }))
        });

        let effort_col = cols.show_effort_col.then(|| {
            let mut slot = div().w(px(cols.effort_w)).flex_none().flex().items_center();
            if let Some(pill) = effort_pill {
                slot = slot.child(pill);
            }
            slot
        });

        let pid_ctx = pid.clone();
        let active_ctx = flags.is_context_open || explicit_context_cap.is_some();
        let ctx_label = match (explicit_context_cap, global_context_cap) {
            (Some(cap), _) => format!("上下文: {}", format_context_tokens(cap)),
            (None, Some(gcap)) => format!("上下文: {}", format_context_tokens(gcap)),
            (None, None) => "上下文: 默认".to_string(),
        };
        let pid_ctx_sel = pid.clone();
        let context_col = div()
            .debug_selector(move || format!("agent-row-context-{pid_ctx_sel}"))
            .w(px(cols.context_w))
            .flex_none()
            .flex()
            .items_center()
            .child(
                div()
                    .id(SharedString::from(format!("agent-context-pill-{pid}")))
                    .w_full()
                    .h(px(30.))
                    .px(px(10.))
                    .rounded_full()
                    .bg(if active_ctx {
                        c(p.primary_container())
                    } else {
                        c(p.surface_container_high())
                    })
                    .hover(move |d| d.bg(state_layer_hover(p, active_ctx)))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(5.))
                    .child(
                        text(
                            type_scale::SUB,
                            if active_ctx {
                                p.on_primary_container()
                            } else {
                                p.text_primary
                            },
                            ctx_label,
                        )
                        .font_features(TABULAR_NUMS.clone())
                        .flex_1()
                        .min_w_0()
                        .font_weight(weight(500))
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .text_ellipsis(),
                    )
                    .child(div().flex_none().flex().items_center().child(
                        Icon::new(IconName::ChevronDown).size(px(12.)).text_color(c(
                            if active_ctx {
                                p.on_primary_container()
                            } else {
                                p.text_secondary
                            },
                        )),
                    ))
                    .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| {
                        with_agents_ui(|s| {
                            s.effort_picker_agent = None;
                            if s.context_picker_agent.as_deref() == Some(pid_ctx.as_str()) {
                                s.context_picker_agent = None;
                            } else {
                                s.context_picker_agent = Some(pid_ctx.clone());
                            }
                        });
                        cx.notify();
                    })),
            );

        let is_local = live.active_workspace.is_local();
        let pid_plan = pid.clone();
        let pol_plan = policy.clone();
        let sync_btn = match mode {
            AgentOwnershipMode::Private => {
                Button::new(SharedString::from(format!("agent-unsync-{pid}")))
                    .label("解除同步")
                    .outline()
                    .compact()
                    .disabled(!is_local)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(live) = &mut this.live {
                            let _ = live.tx.send(Command::PlanAgentUnsync {
                                plugin_id: pid_plan.clone(),
                            });
                            live.message = Some("正在生成解除同步预览…".into());
                        }
                        cx.notify();
                    }))
            }
            AgentOwnershipMode::Merge => {
                Button::new(SharedString::from(format!("agent-sync-{pid}")))
                    .label(if synced {
                        "预览变更"
                    } else {
                        "一键同步"
                    })
                    .primary()
                    .compact()
                    .disabled(!is_local)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(live) = &mut this.live {
                            let _ = live.tx.send(Command::PlanAgentSync {
                                plugin_id: pid_plan.clone(),
                                policy: pol_plan.clone(),
                            });
                            live.message = Some("正在生成变更预览…".into());
                        }
                        cx.notify();
                    }))
            }
            AgentOwnershipMode::FullTakeover => {
                Button::new(SharedString::from(format!("agent-sync-{pid}")))
                    .label("预览变更")
                    .danger()
                    .outline()
                    .compact()
                    .disabled(!is_local)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(live) = &mut this.live {
                            let _ = live.tx.send(Command::PlanAgentSync {
                                plugin_id: pid_plan.clone(),
                                policy: pol_plan.clone(),
                            });
                            live.message = Some("正在生成变更预览…".into());
                        }
                        cx.notify();
                    }))
            }
        };

        let pid_expand = pid.clone();
        let expand_btn = div()
            .id(SharedString::from(format!("agent-expand-{pid}")))
            .size(px(30.))
            .rounded_full()
            .cursor_pointer()
            .hover(move |d| d.bg(hover_bg))
            .flex()
            .items_center()
            .justify_center()
            .child(
                Icon::new(if flags.is_expanded {
                    IconName::ChevronDown
                } else {
                    IconName::Settings2
                })
                .size(px(14.))
                .text_color(c(if flags.is_expanded {
                    p.primary()
                } else {
                    p.text_secondary
                })),
            )
            .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| {
                with_agents_ui(|s| {
                    if s.expanded_agent.as_deref() == Some(pid_expand.as_str()) {
                        s.expanded_agent = None;
                    } else {
                        s.expanded_agent = Some(pid_expand.clone());
                    }
                });
                cx.notify();
            }));

        let pid_name_sel = pid.clone();
        let pid_actions_sel = pid.clone();
        let top_row = div()
            .min_h(px(52.))
            .px(px(18.))
            .py(px(8.))
            .flex()
            .items_center()
            .gap(px(cols.row_gap))
            .child(
                div()
                    .debug_selector(move || format!("agent-row-name-{pid_name_sel}"))
                    .w(px(cols.name_w))
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(dot(p, status_dot))
                    .child(
                        text(type_scale::BODY, p.text_primary, display_name.clone())
                            .flex_1()
                            .min_w_0()
                            .font_weight(weight(600))
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .text_ellipsis(),
                    ),
            )
            .child(model_pill)
            .when_some(effort_col, |d, col| d.child(col))
            .child(context_col)
            .child(div().flex_1().min_w_0())
            .child(
                div()
                    .debug_selector(move || format!("agent-row-actions-{pid_actions_sel}"))
                    .w(px(cols.actions_w))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap(px(8.))
                    .child(div().flex_1().flex().justify_end().child(sync_btn))
                    .child(expand_btn.flex_none()),
            );

        let mut container = div().flex().flex_col().child(top_row);

        if flags.is_effort_open && !reasoning_efforts.is_empty() {
            let mut choices = div().flex().flex_wrap().items_center().gap(px(6.));
            let is_default = explicit_effort.is_none();
            let default_chip_label = match highest_supported_effort(&reasoning_efforts) {
                Some(top) => format!("默认 ({})", effort_display_label(top, has_both_off_none)),
                None => "默认".to_string(),
            };
            let pid_def = pid.clone();
            let aid_def = agent_id.clone();
            let pol_def = policy.clone();
            let mp_def = live.model_policy.clone();

            choices = choices.child(
                div()
                    .id(SharedString::from(format!("agent-eff-opt-{pid}-default")))
                    .h(px(28.))
                    .px(px(12.))
                    .rounded_full()
                    .cursor_pointer()
                    .bg(if is_default {
                        c(p.primary_container())
                    } else {
                        c(p.surface_container_high())
                    })
                    .hover(move |d| d.bg(state_layer_hover(p, is_default)))
                    .flex()
                    .items_center()
                    .child(
                        text(
                            type_scale::SUB,
                            if is_default {
                                p.on_primary_container()
                            } else {
                                p.text_primary
                            },
                            default_chip_label,
                        )
                        .font_weight(weight(if is_default { 600 } else { 500 }))
                        .whitespace_nowrap(),
                    )
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.save_agent_reasoning_effort(
                            &pid_def, &aid_def, &pol_def, &mp_def, None, cx,
                        );
                        with_agents_ui(|s| s.effort_picker_agent = None);
                    })),
            );

            for (idx, level) in reasoning_efforts.iter().enumerate() {
                let selected = explicit_effort
                    .as_deref()
                    .is_some_and(|cur| cur.eq_ignore_ascii_case(level));
                let pid_lv = pid.clone();
                let aid_lv = agent_id.clone();
                let pol_lv = policy.clone();
                let mp_lv = live.model_policy.clone();
                let lv_val = level.clone();
                let lv_label = effort_display_label(level, has_both_off_none);

                choices = choices.child(
                    div()
                        .id(SharedString::from(format!("agent-eff-opt-{pid}-{idx}")))
                        .h(px(28.))
                        .px(px(12.))
                        .rounded_full()
                        .cursor_pointer()
                        .bg(if selected {
                            c(p.primary_container())
                        } else {
                            c(p.surface_container_high())
                        })
                        .hover(move |d| d.bg(state_layer_hover(p, selected)))
                        .flex()
                        .items_center()
                        .child(
                            text(
                                type_scale::SUB,
                                if selected {
                                    p.on_primary_container()
                                } else {
                                    p.text_primary
                                },
                                lv_label,
                            )
                            .font_weight(weight(if selected { 600 } else { 500 }))
                            .whitespace_nowrap(),
                        )
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.save_agent_reasoning_effort(
                                &pid_lv,
                                &aid_lv,
                                &pol_lv,
                                &mp_lv,
                                Some(lv_val.clone()),
                                cx,
                            );
                            with_agents_ui(|s| s.effort_picker_agent = None);
                        })),
                );
            }

            container = container.child(
                div()
                    .px(px(18.))
                    .py(px(10.))
                    .bg(
                        c(p.surface_container_high()).opacity(if p.is_translucent() {
                            0.65
                        } else {
                            0.55
                        }),
                    )
                    .border_t_1()
                    .border_color(c(p.outline_variant()))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap(px(10.))
                            .child(text(type_scale::SUB, p.text_secondary, "选择思考强度"))
                            .child(choices),
                    )
                    .child(
                        Button::new(SharedString::from(format!("agent-eff-close-{pid}")))
                            .icon(IconName::Close)
                            .ghost()
                            .compact()
                            .on_click(cx.listener(|_, _, _, cx| {
                                with_agents_ui(|s| s.effort_picker_agent = None);
                                cx.notify();
                            })),
                    ),
            );
        }

        if flags.is_context_open {
            let mut choices = div().flex().flex_wrap().items_center().gap(px(6.));
            let is_follow_global = explicit_context_cap.is_none();
            let follow_label = match global_context_cap {
                Some(g) => format!("跟随全局 ({})", format_context_tokens(g)),
                None => "跟随全局 (不限)".to_string(),
            };
            let pid_def = pid.clone();
            let name_def = display_name.clone();
            let mp_def = live.model_policy.clone();

            choices = choices.child(
                div()
                    .id(SharedString::from(format!("agent-ctx-opt-{pid}-default")))
                    .h(px(28.))
                    .px(px(12.))
                    .rounded_full()
                    .cursor_pointer()
                    .bg(if is_follow_global {
                        c(p.primary_container())
                    } else {
                        c(p.surface_container_high())
                    })
                    .hover(move |d| d.bg(state_layer_hover(p, is_follow_global)))
                    .flex()
                    .items_center()
                    .child(
                        text(
                            type_scale::SUB,
                            if is_follow_global {
                                p.on_primary_container()
                            } else {
                                p.text_primary
                            },
                            follow_label,
                        )
                        .font_features(TABULAR_NUMS.clone())
                        .font_weight(weight(if is_follow_global { 600 } else { 500 }))
                        .whitespace_nowrap(),
                    )
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.save_agent_context_cap(&pid_def, &name_def, &mp_def, None, synced, cx);
                        with_agents_ui(|s| s.context_picker_agent = None);
                    })),
            );

            for (idx, &(preset_label, tokens)) in AGENT_CONTEXT_PRESETS.iter().enumerate() {
                let selected = explicit_context_cap == Some(tokens);
                let pid_p = pid.clone();
                let name_p = display_name.clone();
                let mp_p = live.model_policy.clone();

                choices = choices.child(
                    div()
                        .id(SharedString::from(format!("agent-ctx-opt-{pid}-{idx}")))
                        .h(px(28.))
                        .px(px(12.))
                        .rounded_full()
                        .cursor_pointer()
                        .bg(if selected {
                            c(p.primary_container())
                        } else {
                            c(p.surface_container_high())
                        })
                        .hover(move |d| d.bg(state_layer_hover(p, selected)))
                        .flex()
                        .items_center()
                        .child(
                            text(
                                type_scale::SUB,
                                if selected {
                                    p.on_primary_container()
                                } else {
                                    p.text_primary
                                },
                                preset_label,
                            )
                            .font_features(TABULAR_NUMS.clone())
                            .font_weight(weight(if selected { 600 } else { 500 }))
                            .whitespace_nowrap(),
                        )
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.save_agent_context_cap(
                                &pid_p,
                                &name_p,
                                &mp_p,
                                Some(tokens),
                                synced,
                                cx,
                            );
                            with_agents_ui(|s| s.context_picker_agent = None);
                        })),
                );
            }

            container = container.child(
                div()
                    .px(px(18.))
                    .py(px(10.))
                    .bg(
                        c(p.surface_container_high()).opacity(if p.is_translucent() {
                            0.65
                        } else {
                            0.55
                        }),
                    )
                    .border_t_1()
                    .border_color(c(p.outline_variant()))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap(px(10.))
                            .child(text(type_scale::SUB, p.text_secondary, "切换上下文上限"))
                            .child(choices),
                    )
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child(
                                Button::new(SharedString::from(format!(
                                    "agent-ctx-global-policy-{pid}"
                                )))
                                .label("全局策略 →")
                                .ghost()
                                .compact()
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        with_agents_ui(|s| s.context_picker_agent = None);
                                        crate::ui::models::select_routing_section(
                                            crate::ui::models::RoutingSection::ModelPolicy,
                                            cx,
                                        );
                                        this.goto(PageId::Routing);
                                        cx.notify();
                                    },
                                )),
                            )
                            .child(
                                Button::new(SharedString::from(format!("agent-ctx-close-{pid}")))
                                    .icon(IconName::Close)
                                    .ghost()
                                    .compact()
                                    .on_click(cx.listener(|_, _, _, cx| {
                                        with_agents_ui(|s| s.context_picker_agent = None);
                                        cx.notify();
                                    })),
                            ),
                    ),
            );
        } else if is_local && flags.is_resync_hint && !flags.is_effort_open && synced {
            let pid_resync = pid.clone();
            let pol_resync = policy.clone();
            container = container.child(
                div()
                    .px(px(18.))
                    .py(px(8.))
                    .bg(c(p.primary_container()).opacity(if p.is_dark() { 0.25 } else { 0.45 }))
                    .border_t_1()
                    .border_color(c(p.outline_variant()))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(10.))
                    .child(text(
                        type_scale::SUB,
                        p.on_primary_container(),
                        format!(
                            "已更新 {display_name} 上下文上限；如外部工具配置文件记录了上下文长度，可点击右侧预览变更。"
                        ),
                    ))
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child(
                                Button::new(SharedString::from(format!(
                                    "agent-ctx-resync-{pid}"
                                )))
                                .label("预览变更")
                                .outline()
                                .compact()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    with_agents_ui(|s| s.context_resync_hint_agent = None);
                                    if let Some(live) = &mut this.live {
                                        let _ = live.tx.send(Command::PlanAgentSync {
                                            plugin_id: pid_resync.clone(),
                                            policy: pol_resync.clone(),
                                        });
                                        live.message = Some("正在生成变更预览…".into());
                                    }
                                    cx.notify();
                                })),
                            )
                            .child(
                                Button::new(SharedString::from(format!(
                                    "agent-ctx-resync-dismiss-{pid}"
                                )))
                                .icon(IconName::Close)
                                .ghost()
                                .compact()
                                .on_click(cx.listener(|_, _, _, cx| {
                                    with_agents_ui(|s| s.context_resync_hint_agent = None);
                                    cx.notify();
                                })),
                            ),
                    ),
            );
        }

        if flags.is_expanded {
            container = container.child(self.agent_expanded_details(row, cx));
        }

        container
    }

    fn save_agent_context_cap(
        &mut self,
        plugin_id: &str,
        display_name: &str,
        current_model_policy: &ModelPolicyDto,
        cap: Option<u64>,
        synced: bool,
        cx: &mut Context<Self>,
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
            let label = cap
                .map(format_context_tokens)
                .unwrap_or_else(|| "跟随全局".to_string());
            live.message = Some(format!("已将 {display_name} 上下文上限设为 {label}"));
        }
        with_agents_ui(|s| {
            s.context_resync_hint_agent = synced.then(|| plugin_id.to_string());
        });
        cx.notify();
    }

    pub(super) fn apply_agent_policy(
        &mut self,
        plugin_id: &str,
        policy: AgentSyncPolicy,
        cx: &mut Context<Self>,
    ) {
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
        cx.notify();
    }

    fn save_agent_reasoning_effort(
        &mut self,
        plugin_id: &str,
        agent_id: &str,
        current_policy: &AgentSyncPolicy,
        current_model_policy: &ModelPolicyDto,
        effort: Option<String>,
        cx: &mut Context<Self>,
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
            let _ = live.tx.send(Command::SaveModelPolicy(next_mp));
            let _ = live.tx.send(Command::SaveAgentSyncPolicy {
                plugin_id: plugin_id.to_string(),
                policy: next_agent_pol,
            });
        }
        cx.notify();
    }
}
