//! Route-level and candidate-level reasoning effort display & editor controls for `路由与转发`.

use cpui::Ui;
use zenpie_api::{EFFORT_ORDER, RouterCandidateDto, RouterRouteDto};

use super::route_catalog::{RouteCatalog, format_efforts_summary};
use super::route_editor::RouteEditorState;
use crate::tokens::{Palette, size, type_scale};
use crate::ui::agents::{effort_display_label, inline_choice_pill};
use crate::ui::components::{
    c, hairline_h, info_pill, label, mono_chip, segmented_control, subtle_pill, weight,
};

fn has_both_off_and_none(efforts: &[String]) -> bool {
    efforts.iter().any(|e| e.eq_ignore_ascii_case("off"))
        && efforts.iter().any(|e| e.eq_ignore_ascii_case("none"))
}

/// Render the effective reasoning effort summary row inside a custom or auto route detail card.
pub(super) fn render_route_detail_reasoning_strip(
    ui: &mut Ui<'_>,
    p: &Palette,
    catalog: &RouteCatalog,
    route: &RouterRouteDto,
    show_when_empty: bool,
) {
    let (eff_efforts, is_custom) = catalog.effective_route_reasoning_efforts(route);
    if !show_when_empty && eff_efforts.is_empty() {
        return;
    }
    let has_both = has_both_off_and_none(&eff_efforts);
    hairline_h(ui, p);
    ui.row()
        .w_fill()
        .items_center()
        .flex_wrap()
        .gap(6.0)
        .children(|ui| {
            label(ui, type_scale::SUB, p.text_secondary, "推理级别范围：");
            if is_custom {
                info_pill(ui, p, "自定义范围");
            } else {
                subtle_pill(ui, p, "自动推导自候选节点");
            }
            if eff_efforts.is_empty() {
                label(
                    ui,
                    type_scale::CAPTION,
                    p.text_tertiary,
                    "当前候选模型暂无推理级别",
                );
            } else {
                for lv in &eff_efforts {
                    mono_chip(ui, p, effort_display_label(lv, has_both));
                }
            }
        });
}

/// Render the compact reasoning effort pill for a candidate node in the stepped chain view.
pub(super) fn render_candidate_reasoning_pill(ui: &mut Ui<'_>, p: &Palette, efforts: &[String]) {
    if !efforts.is_empty() {
        subtle_pill(ui, p, format!("推理：{}", format_efforts_summary(efforts)));
    }
}

/// Render the inline supported reasoning effort chips under a candidate row in the route composer.
pub(super) fn render_composer_candidate_efforts(ui: &mut Ui<'_>, p: &Palette, efforts: &[String]) {
    if efforts.is_empty() {
        return;
    }
    let has_both = has_both_off_and_none(efforts);
    ui.row()
        .w_fill()
        .items_center()
        .flex_wrap()
        .gap(5.0)
        .children(|ui| {
            label(ui, type_scale::CAPTION, p.text_tertiary, "支持推理级别：");
            for lv in efforts {
                mono_chip(ui, p, effort_display_label(lv, has_both));
            }
        });
}

/// Render the route-level `"可用推理级别范围"` editor section inside the inline route composer.
pub(super) fn render_composer_reasoning_section(
    state: &mut RouteEditorState,
    ui: &mut Ui<'_>,
    p: &Palette,
    catalog: &RouteCatalog,
    is_validating: bool,
) {
    let draft_cands: Vec<RouterCandidateDto> = state
        .composer_candidates
        .iter()
        .map(|r| r.dto.clone())
        .collect();
    let auto_efforts = catalog.derive_route_reasoning_efforts(&draft_cands);

    ui.column()
        .w_fill()
        .p(12.0)
        .gap(8.0)
        .rounded(size::COMPACT_TRACK_RADIUS)
        .bg(c(p.surface_container))
        .border(1.0, c(p.hairline))
        .children(|ui| {
            ui.row()
                .w_fill()
                .items_center()
                .justify_between()
                .flex_wrap()
                .gap(8.0)
                .children(|ui| {
                    ui.column().min_w(0.0).gap(2.0).children(|ui| {
                        label(ui, type_scale::SUB, p.text_primary, "可用推理级别范围")
                            .font_weight(weight(600));
                        label(
                            ui,
                            type_scale::CAPTION,
                            p.text_secondary,
                            "控制该路线对外暴露及请求转发时允许的思考强度档位",
                        );
                    });
                    if let Some(tab) = segmented_control(
                        ui,
                        p,
                        &["自动跟随候选模型（默认）", "自定义范围"],
                        usize::from(state.composer_custom_efforts_enabled),
                    ) && !is_validating
                    {
                        let next_custom = tab == 1;
                        if next_custom
                            && !state.composer_custom_efforts_enabled
                            && state.composer_reasoning_efforts.is_empty()
                            && !auto_efforts.is_empty()
                        {
                            state.composer_reasoning_efforts = auto_efforts.clone();
                        }
                        state.composer_custom_efforts_enabled = next_custom;
                    }
                });

            if !state.composer_custom_efforts_enabled {
                ui.row()
                    .w_fill()
                    .items_center()
                    .flex_wrap()
                    .gap(6.0)
                    .children(|ui| {
                        if auto_efforts.is_empty() {
                            label(
                                ui,
                                type_scale::CAPTION,
                                p.text_tertiary,
                                "当前候选模型暂未声明推理级别（若上游支持思考强度，可切换「自定义范围」手动指定）。",
                            );
                        } else {
                            let has_both = has_both_off_and_none(&auto_efforts);
                            label(
                                ui,
                                type_scale::CAPTION,
                                p.text_secondary,
                                "当前候选模型推导范围：",
                            );
                            for lv in &auto_efforts {
                                mono_chip(ui, p, effort_display_label(lv, has_both));
                            }
                        }
                    });
            } else {
                ui.flow().w_fill().gap(6.0).children(|ui| {
                    for &level in EFFORT_ORDER {
                        let selected = state
                            .composer_reasoning_efforts
                            .iter()
                            .any(|e| e.eq_ignore_ascii_case(level));
                        let pill_lbl = effort_display_label(level, true);
                        if inline_choice_pill(ui, p, &pill_lbl, selected, false) && !is_validating {
                            if selected {
                                state
                                    .composer_reasoning_efforts
                                    .retain(|e| !e.eq_ignore_ascii_case(level));
                            } else {
                                state.composer_reasoning_efforts.push(level.to_string());
                                state.composer_reasoning_efforts =
                                    zenpie_api::normalize_effort_list(
                                        &state.composer_reasoning_efforts,
                                    );
                            }
                        }
                    }
                });
                if !auto_efforts.is_empty() {
                    ui.row()
                        .w_fill()
                        .items_center()
                        .justify_between()
                        .flex_wrap()
                        .gap(8.0)
                        .children(|ui| {
                            label(
                                ui,
                                type_scale::CAPTION,
                                p.text_tertiary,
                                format!(
                                    "候选模型默认支持：{}",
                                    format_efforts_summary(&auto_efforts)
                                ),
                            );
                            if state.composer_reasoning_efforts != auto_efforts
                                && ui
                                    .button("填入候选推导")
                                    .ghost()
                                    .disabled(is_validating)
                                    .clicked()
                            {
                                state.composer_reasoning_efforts = auto_efforts.clone();
                            }
                        });
                }
            }
        });
}
