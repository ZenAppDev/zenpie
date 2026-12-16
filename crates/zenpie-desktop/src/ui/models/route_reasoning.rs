//! New-route composer reasoning effort & context-window helper controls for `路由与转发`.

use cpui::Ui;
use zenpie_api::{EFFORT_ORDER, RouterCandidateDto};

use super::route_catalog::{RouteCatalog, format_efforts_compact};
use super::route_editor::RouteEditorState;
use crate::tokens::{Palette, size, type_scale};
use crate::ui::agents::{effort_display_label, inline_choice_pill};
use crate::ui::components::{c, label, mono_chip, segmented_control, subtle_pill, weight};
use crate::ui::key_sheet::format_context_tokens;

fn has_both_off_and_none(efforts: &[String]) -> bool {
    efforts.iter().any(|e| e.eq_ignore_ascii_case("off"))
        && efforts.iter().any(|e| e.eq_ignore_ascii_case("none"))
}

/// Render compact context window and reasoning effort pills under a candidate row in the new-route composer.
pub(super) fn render_composer_candidate_efforts(
    ui: &mut Ui<'_>,
    p: &Palette,
    context_window: Option<u64>,
    efforts: &[String],
) {
    if context_window.is_none() && efforts.is_empty() {
        return;
    }
    ui.row()
        .w_fill()
        .items_center()
        .flex_wrap()
        .gap(5.0)
        .children(|ui| {
            if let Some(ctx) = context_window {
                subtle_pill(ui, p, format_context_tokens(ctx));
            }
            if !efforts.is_empty() {
                subtle_pill(ui, p, format_efforts_compact(efforts));
            }
        });
}

/// Render the route-level `"推理范围"` editor section inside the new-route composer.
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
                    label(ui, type_scale::SUB, p.text_primary, "推理范围").font_weight(weight(600));
                    if let Some(tab) = segmented_control(
                        ui,
                        p,
                        &["自动", "自定义"],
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
                            label(ui, type_scale::CAPTION, p.text_tertiary, "—");
                        } else {
                            let has_both = has_both_off_and_none(&auto_efforts);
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
            }
        });
}
