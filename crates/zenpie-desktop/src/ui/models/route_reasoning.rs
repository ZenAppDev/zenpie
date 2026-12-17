//! Shared borderless key-value property row helpers (`推理范围`, `上下文长度`, `路由策略`)
//! used by both single-mode route detail (`route_detail.rs`) and new-route composer
//! (`route_composer.rs`) inside `PageId::Routing`.

use cpui::Ui;
use zenpie_api::EFFORT_ORDER;

use super::route_catalog::matches_context_preset;
use super::route_detail::short_strategy_label;
use super::route_schema::RouterUiSchema;
use crate::tokens::{Palette, type_scale};
use crate::ui::agents::{effort_display_label, inline_choice_pill};
use crate::ui::components::{info_pill, label, mono_chip, segmented_control, subtle_pill};
use crate::ui::key_sheet::format_context_tokens;

/// Fixed left label column width for the borderless key-value property rows.
pub(super) const PROPERTY_LABEL_W: f32 = 84.0;

pub(super) const ROUTE_CONTEXT_PRESETS: &[(Option<u64>, &str)] = &[
    (None, "自动"),
    (Some(128_000), "128K"),
    (Some(200_000), "200K"),
    (Some(256_000), "256K"),
    (Some(512_000), "512K"),
    (Some(1_000_000), "1M"),
];

pub(super) fn has_both_off_and_none(efforts: &[String]) -> bool {
    efforts.iter().any(|e| e.eq_ignore_ascii_case("off"))
        && efforts.iter().any(|e| e.eq_ignore_ascii_case("none"))
}

pub(super) enum ReasoningRowAction {
    None,
    SwitchToAuto,
    SwitchToCustomEmpty,
    SetEfforts(Vec<String>),
}

/// Render the borderless `"推理范围"` property row shared by route detail and new-route composer.
pub(super) fn render_reasoning_property_row(
    ui: &mut Ui<'_>,
    p: &Palette,
    auto_efforts: &[String],
    explicit_efforts: &[String],
    is_custom: bool,
    read_only: bool,
    allow_empty_custom: bool,
) -> ReasoningRowAction {
    let mut action = ReasoningRowAction::None;
    ui.row()
        .w_fill()
        .py(10.0)
        .items_center()
        .flex_wrap()
        .gap(12.0)
        .children(|ui| {
            ui.row().w(PROPERTY_LABEL_W).items_center().children(|ui| {
                label(ui, type_scale::SUB, p.text_secondary, "推理范围");
            });
            ui.row()
                .min_w(0.0)
                .items_center()
                .flex_wrap()
                .gap(6.0)
                .children(|ui| {
                    if !read_only {
                        if let Some(tab) =
                            segmented_control(ui, p, &["自动", "自定义"], usize::from(is_custom))
                        {
                            let want_custom = tab == 1;
                            if !want_custom {
                                action = ReasoningRowAction::SwitchToAuto;
                            } else if !is_custom {
                                if !auto_efforts.is_empty() {
                                    action = ReasoningRowAction::SetEfforts(auto_efforts.to_vec());
                                } else {
                                    action = ReasoningRowAction::SwitchToCustomEmpty;
                                }
                            }
                        }
                    } else if is_custom {
                        info_pill(ui, p, "自定义");
                    } else {
                        subtle_pill(ui, p, "自动");
                    }

                    if !is_custom {
                        if auto_efforts.is_empty() {
                            label(ui, type_scale::CAPTION, p.text_tertiary, "—");
                        } else {
                            let has_both = has_both_off_and_none(auto_efforts);
                            for lv in auto_efforts {
                                mono_chip(ui, p, effort_display_label(lv, has_both));
                            }
                        }
                    } else if read_only {
                        let has_both = has_both_off_and_none(explicit_efforts);
                        for lv in explicit_efforts {
                            mono_chip(ui, p, effort_display_label(lv, has_both));
                        }
                    } else {
                        for &level in EFFORT_ORDER {
                            let selected = explicit_efforts
                                .iter()
                                .any(|e| e.eq_ignore_ascii_case(level));
                            let pill_lbl = effort_display_label(level, true);
                            if inline_choice_pill(ui, p, &pill_lbl, selected, false) {
                                let mut next_list = explicit_efforts.to_vec();
                                if selected {
                                    if allow_empty_custom || next_list.len() > 1 {
                                        next_list.retain(|e| !e.eq_ignore_ascii_case(level));
                                        action = ReasoningRowAction::SetEfforts(
                                            zenpie_api::normalize_effort_list(&next_list),
                                        );
                                    }
                                } else {
                                    next_list.push(level.to_string());
                                    action = ReasoningRowAction::SetEfforts(
                                        zenpie_api::normalize_effort_list(&next_list),
                                    );
                                }
                            }
                        }
                    }
                });
        });
    action
}

pub(super) enum ContextRowAction {
    None,
    SelectPreset(Option<u64>),
    SubmitInput(String),
}

/// Render the borderless `"上下文长度"` property row shared by route detail and new-route composer.
pub(super) fn render_context_property_row(
    ui: &mut Ui<'_>,
    p: &Palette,
    auto_ctx: Option<u64>,
    explicit_ctx: Option<u64>,
    input: &mut String,
    was_focused: &mut bool,
    read_only: bool,
) -> ContextRowAction {
    let mut action = ContextRowAction::None;
    ui.row()
        .w_fill()
        .py(10.0)
        .items_center()
        .flex_wrap()
        .gap(12.0)
        .children(|ui| {
            ui.row().w(PROPERTY_LABEL_W).items_center().children(|ui| {
                label(ui, type_scale::SUB, p.text_secondary, "上下文长度");
            });
            ui.row()
                .min_w(0.0)
                .items_center()
                .flex_wrap()
                .gap(6.0)
                .children(|ui| {
                    if read_only {
                        let display = explicit_ctx
                            .or(auto_ctx)
                            .map(format_context_tokens)
                            .unwrap_or_else(|| "—".into());
                        mono_chip(ui, p, display);
                    } else {
                        for &(preset_val, preset_lbl) in ROUTE_CONTEXT_PRESETS {
                            let active = matches_context_preset(explicit_ctx, preset_val);
                            if inline_choice_pill(ui, p, preset_lbl, active, false)
                                && explicit_ctx != preset_val
                            {
                                *input = preset_val.map(format_context_tokens).unwrap_or_default();
                                action = ContextRowAction::SelectPreset(preset_val);
                            }
                        }
                        let ctx_placeholder = auto_ctx
                            .map(|v| format!("自动 ({})", format_context_tokens(v)))
                            .unwrap_or_else(|| "自定义，如 1M".into());
                        let resp = ui
                            .text_input(input)
                            .placeholder(&ctx_placeholder)
                            .w(124.0)
                            .response();
                        let focused_now = resp.focused();
                        let blurred = *was_focused && !focused_now;
                        *was_focused = focused_now;
                        if resp.submitted() || blurred {
                            action = ContextRowAction::SubmitInput(input.clone());
                        }
                    }
                });
        });
    action
}

/// Render the borderless `"路由策略"` property row shared by route detail and new-route composer.
pub(super) fn render_strategy_property_row(
    ui: &mut Ui<'_>,
    p: &Palette,
    schema: &RouterUiSchema,
    current_strategy: &str,
    read_only: bool,
) -> Option<String> {
    let strategy_opts = schema.strategy_options();
    let strat_values: Vec<String> = if strategy_opts.is_empty() {
        vec!["failover".into(), "round_robin".into(), "random".into()]
    } else {
        strategy_opts.iter().map(|o| o.value.clone()).collect()
    };
    let strat_labels: Vec<String> = if strategy_opts.is_empty() {
        vec!["顺序".into(), "轮询".into(), "随机".into()]
    } else {
        strategy_opts
            .iter()
            .map(|o| short_strategy_label(&o.value, &o.label))
            .collect()
    };
    let strat_refs: Vec<&str> = strat_labels.iter().map(String::as_str).collect();
    let active_strat_idx = strat_values
        .iter()
        .position(|v| v.eq_ignore_ascii_case(current_strategy))
        .unwrap_or(0);

    let mut picked: Option<String> = None;
    ui.row()
        .w_fill()
        .py(10.0)
        .items_center()
        .flex_wrap()
        .gap(12.0)
        .children(|ui| {
            ui.row().w(PROPERTY_LABEL_W).items_center().children(|ui| {
                label(ui, type_scale::SUB, p.text_secondary, "路由策略");
            });
            if read_only {
                info_pill(ui, p, strat_refs[active_strat_idx]);
            } else if let Some(next_idx) = segmented_control(ui, p, &strat_refs, active_strat_idx)
                && let Some(next_val) = strat_values.get(next_idx)
                && !next_val.eq_ignore_ascii_case(current_strategy)
            {
                picked = Some(next_val.clone());
            }
        });
    picked
}
