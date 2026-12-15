//! Reusable protocol compatibility UI primitives shared by `ui/settings/gateway_quickstart.rs`:
//! - `1×N` target provider mapping chips (`原协议直连` / `流式互转`)
//! - Compatibility policy controls (`尽量兼容` / `严格校验` & `X-ZenPie-Translation-Warnings`).

use cpui::Ui;
use cpui_icons::IconName;
use zenpie_api::{ProtocolConfig, ProtocolLossyMode, protocol_headers};

use super::matrix_view::ProtocolAction;
use super::{MatrixCell, ProtocolEngineState, ProtocolMatrixModel};
use crate::tokens::{Palette, size, type_scale};
use crate::ui::components::{
    c, c_alpha, hairline_h, label, segmented_control, subtle_pill, weight,
};

pub(in crate::ui) fn render_target_mapping_chip(
    ui: &mut Ui<'_>,
    p: &Palette,
    target_label: &str,
    cell: MatrixCell,
) {
    let (icon, fg, bg, mode_text) = match cell {
        MatrixCell::Passthrough => (
            IconName::Check,
            p.text_primary,
            c(p.surface_container_high),
            "原生直连",
        ),
        MatrixCell::TranslateStreaming => (IconName::Check, p.ok, c(p.ok_soft), "流式互转"),
        MatrixCell::TranslateSyncOnly => (IconName::Warning, p.warn, c(p.warn_soft), "非流式转换"),
        MatrixCell::Unsupported => (
            IconName::Close,
            p.text_tertiary,
            c_alpha(p.surface_container_high, 0.55),
            "暂不支持",
        ),
    };
    ui.row()
        .px(10.0)
        .py(5.0)
        .gap(5.0)
        .rounded(size::COMPACT_TRACK_RADIUS)
        .bg(bg)
        .items_center()
        .children(|ui| {
            ui.icon(icon).size(12.0).text_color(c(fg));
            label(ui, type_scale::CAPTION, fg, target_label).font_weight(weight(600));
            label(ui, type_scale::CAPTION, fg, format!("· {mode_text}"));
        });
}

/// Render the two-row compatibility policy controls (`尽量兼容`/`严格校验` + warning header toggle)
/// inside the caller's card container.
pub(in crate::ui) fn render_compat_policy_controls(
    ui: &mut Ui<'_>,
    p: &Palette,
    cfg: &ProtocolConfig,
    state: &ProtocolEngineState,
    matrix: &ProtocolMatrixModel,
    actions: &mut Vec<ProtocolAction>,
) {
    let is_strict = cfg.lossy_mode == ProtocolLossyMode::Strict;
    let strict_supported = !state.is_active() || matrix.supports_strict;
    let mut expose_warn = cfg.expose_warning_header;

    ui.column().w_fill().gap(12.0).children(|ui| {
        ui.row()
            .w_fill()
            .items_center()
            .justify_between()
            .flex_wrap()
            .gap(10.0)
            .children(|ui| {
                ui.column().w_fill().min_w(160.0).gap(2.0).children(|ui| {
                    label(ui, type_scale::SUB, p.text_primary, "参数不兼容时的处理")
                        .font_weight(weight(600));
                    label(
                        ui,
                        type_scale::CAPTION,
                        p.text_secondary,
                        "尽量兼容会忽略目标协议不支持的专属参数；严格校验则直接返回 400。",
                    )
                    .w_fill();
                });
                if strict_supported {
                    if let Some(idx) =
                        segmented_control(ui, p, &["尽量兼容", "严格校验"], usize::from(is_strict))
                    {
                        actions.push(ProtocolAction::SaveProtocol(ProtocolConfig {
                            lossy_mode: if idx == 1 {
                                ProtocolLossyMode::Strict
                            } else {
                                ProtocolLossyMode::BestEffort
                            },
                            ..cfg.clone()
                        }));
                    }
                } else {
                    subtle_pill(ui, p, "当前组件仅支持尽量兼容");
                }
            });

        hairline_h(ui, p);

        ui.row()
            .w_fill()
            .items_center()
            .justify_between()
            .gap(10.0)
            .children(|ui| {
                ui.column().w_fill().min_w(0.0).gap(2.0).children(|ui| {
                    label(ui, type_scale::SUB, p.text_primary, "在响应头附带转换提示")
                        .font_weight(weight(600));
                    label(
                        ui,
                        type_scale::CAPTION,
                        p.text_secondary,
                        format!(
                            "当部分参数不兼容而自动省略或转换时，在响应头附加 {} 方便排查。",
                            protocol_headers::TRANSLATION_WARNINGS
                        ),
                    )
                    .w_fill();
                });
                if ui.switch(&mut expose_warn, "").changed() {
                    actions.push(ProtocolAction::SaveProtocol(ProtocolConfig {
                        expose_warning_header: expose_warn,
                        ..cfg.clone()
                    }));
                }
            });
    });
}
