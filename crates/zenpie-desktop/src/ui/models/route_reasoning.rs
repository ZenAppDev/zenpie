use super::route_catalog::matches_context_preset;
use super::route_detail::short_strategy_label;
use super::route_schema::RouterUiSchema;
use crate::tokens::{Palette, size, type_scale};
use crate::ui::agents::{effort_display_label, inline_choice_pill};
use crate::ui::components::ContainerDynExt;
use crate::ui::components::{
    c, info_pill, label, mono_chip, mono_text, segmented_control, subtle_pill, weight,
};
use crate::ui::key_sheet::format_context_tokens;
use cpui::Ui;
use cpui_icons::IconName;
use zenpie_api::{EFFORT_ORDER, RouterCandidateDto, RouterConfigDto};

pub const PROPERTY_LABEL_W: f32 = 84.0;

pub const ROUTE_CONTEXT_PRESETS: &[(Option<u64>, &str)] = &[
    (None, "自动"),
    (Some(128_000), "128K"),
    (Some(200_000), "200K"),
    (Some(256_000), "256K"),
    (Some(512_000), "512K"),
    (Some(1_000_000), "1M"),
];

pub fn is_peer_candidate(cand: &RouterCandidateDto) -> bool {
    cand.target.as_deref() == Some("peer")
        || cand
            .peer_id
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty())
}

pub fn set_candidate_protocols(cand: &mut RouterCandidateDto, protos: Vec<String>) {
    cand.protocol = (protos.len() == 1).then(|| protos[0].clone());
    cand.protocols = if protos.len() > 1 { protos } else { Vec::new() };
}

pub fn is_empty_router_config(cfg: &RouterConfigDto) -> bool {
    cfg.routes.is_empty()
        && cfg.aliases.is_empty()
        && cfg.default_route.is_none()
        && cfg.disabled_direct_models.is_empty()
        && !cfg.auto_group_models
}

pub fn rewrite_route_references(cfg: &mut RouterConfigDto, from: &str, to: &str) {
    if cfg.default_route.as_deref() == Some(from) {
        cfg.default_route = Some(to.to_string());
    }
    if from != to {
        for target in cfg.aliases.values_mut() {
            if target == from {
                *target = to.to_string();
            }
        }
    }
}

pub fn track_focus_blur(focused_now: bool, was_focused: &mut bool) -> bool {
    let blurred = *was_focused && !focused_now;
    *was_focused = focused_now;
    blurred
}

pub fn property_row(ui: &mut Ui<'_>, p: &Palette, lbl: &str, body: impl FnOnce(&mut Ui<'_>)) {
    ui.row()
        .w_fill()
        .py(10.0)
        .items_center()
        .flex_wrap()
        .gap(12.0)
        .show(|ui| {
            ui.row().w(PROPERTY_LABEL_W).items_center().show(|ui| {
                label(ui, type_scale::SUB, p.text_secondary, lbl);
            });
            body(ui);
        });
}

pub fn alias_chip(ui: &mut Ui<'_>, p: &Palette, text: &str, removable: bool) -> bool {
    let mut remove = false;
    ui.row()
        .px(9.0)
        .py(4.0)
        .gap(5.0)
        .rounded(size::COMPACT_CONTROL_RADIUS)
        .bg(c(p.surface_container_high))
        .items_center()
        .show(|ui| {
            mono_text(ui, p.text_primary, text).font_weight(weight(600));
            if removable
                && ui
                    .button("移除别名")
                    .icon(IconName::Close)
                    .icon_only()
                    .tooltip("删除此别名")
                    .ghost()
                    .clicked()
            {
                remove = true;
            }
        });
    remove
}

pub fn route_copy_btn(ui: &mut Ui<'_>, copied: bool, tip: &str) -> bool {
    ui.button(tip)
        .icon(if copied {
            IconName::Check
        } else {
            IconName::Copy
        })
        .icon_only()
        .tooltip(if copied { "已复制" } else { tip })
        .ghost()
        .clicked()
}

pub fn default_route_btn(ui: &mut Ui<'_>, is_def: bool) -> bool {
    let lbl = if is_def { "★ 默认" } else { "设为默认" };
    let btn = if is_def {
        ui.button(lbl).outline()
    } else {
        ui.button(lbl).ghost()
    };
    btn.clicked()
}

pub fn has_both_off_and_none(efforts: &[String]) -> bool {
    efforts.iter().any(|e| e.eq_ignore_ascii_case("off"))
        && efforts.iter().any(|e| e.eq_ignore_ascii_case("none"))
}

pub enum ReasoningRowAction {
    None,
    SwitchToAuto,
    SwitchToCustomEmpty,
    SetEfforts(Vec<String>),
}

pub fn render_reasoning_property_row(
    ui: &mut Ui<'_>,
    p: &Palette,
    auto_efforts: &[String],
    explicit_efforts: &[String],
    is_custom: bool,
    read_only: bool,
    allow_empty_custom: bool,
) -> ReasoningRowAction {
    let mut action = ReasoningRowAction::None;
    property_row(ui, p, "推理范围", |ui| {
        ui.row()
            .min_w(0.0)
            .items_center()
            .flex_wrap()
            .gap(6.0)
            .show(|ui| {
                if !read_only {
                    if let Some(tab) =
                        segmented_control(ui, p, &["自动", "自定义"], usize::from(is_custom))
                    {
                        if tab == 0 {
                            action = ReasoningRowAction::SwitchToAuto;
                        } else if !is_custom {
                            action = if !auto_efforts.is_empty() {
                                ReasoningRowAction::SetEfforts(auto_efforts.to_vec())
                            } else {
                                ReasoningRowAction::SwitchToCustomEmpty
                            };
                        }
                    }
                } else if is_custom {
                    info_pill(ui, p, "自定义");
                } else {
                    subtle_pill(ui, p, "自动");
                }

                if !is_custom || read_only {
                    let shown = if is_custom {
                        explicit_efforts
                    } else {
                        auto_efforts
                    };
                    if shown.is_empty() {
                        label(ui, type_scale::CAPTION, p.text_tertiary, "—");
                    } else {
                        let has_both = has_both_off_and_none(shown);
                        for lv in shown {
                            mono_chip(ui, p, effort_display_label(lv, has_both));
                        }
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

pub enum ContextRowAction {
    None,
    SelectPreset(Option<u64>),
    SubmitInput(String),
}

pub fn render_context_property_row(
    ui: &mut Ui<'_>,
    p: &Palette,
    auto_ctx: Option<u64>,
    explicit_ctx: Option<u64>,
    input: &mut String,
    was_focused: &mut bool,
    read_only: bool,
) -> ContextRowAction {
    let mut action = ContextRowAction::None;
    property_row(ui, p, "上下文长度", |ui| {
        ui.row()
            .min_w(0.0)
            .items_center()
            .flex_wrap()
            .gap(6.0)
            .show(|ui| {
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
                    let blurred = track_focus_blur(resp.focused(), was_focused);
                    if resp.submitted() || blurred {
                        action = ContextRowAction::SubmitInput(input.clone());
                    }
                }
            });
    });
    action
}

pub fn render_strategy_property_row(
    ui: &mut Ui<'_>,
    p: &Palette,
    schema: &RouterUiSchema,
    current_strategy: &str,
    read_only: bool,
) -> Option<String> {
    let strategy_opts = schema.strategy_options();
    let (strat_values, strat_labels): (Vec<String>, Vec<String>) = if strategy_opts.is_empty() {
        (
            vec!["failover".into(), "round_robin".into(), "random".into()],
            vec!["顺序".into(), "轮询".into(), "随机".into()],
        )
    } else {
        (
            strategy_opts.iter().map(|o| o.value.clone()).collect(),
            strategy_opts
                .iter()
                .map(|o| short_strategy_label(&o.value, &o.label))
                .collect(),
        )
    };
    let strat_refs: Vec<&str> = strat_labels.iter().map(String::as_str).collect();
    let active_idx = strat_values
        .iter()
        .position(|v| v.eq_ignore_ascii_case(current_strategy))
        .unwrap_or(0);
    let mut picked = None;
    property_row(ui, p, "路由策略", |ui| {
        if read_only {
            info_pill(ui, p, strat_refs[active_idx]);
        } else if let Some(next_idx) = segmented_control(ui, p, &strat_refs, active_idx)
            && let Some(next_val) = strat_values.get(next_idx)
            && !next_val.eq_ignore_ascii_case(current_strategy)
        {
            picked = Some(next_val.clone());
        }
    });
    picked
}
