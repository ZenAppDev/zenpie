//! Tab 2「快速接入代码」辅助组件与底部双栏卡片：
//! - 示例模型下拉选择器与带行号代码块；
//! - 底部双栏「对话协议兼容矩阵 (4×4)」与「协议兼容策略」。

use cpui::{Align, Side, Ui};
use cpui_icons::IconName;
use zenpie_api::{ProtocolCapabilities, ProtocolConfig};

use super::keys_zones::outlined_card;
use crate::tokens::{Palette, size, type_scale};
use crate::ui::components::{
    bounded_scroll_box, c, c_alpha, hairline_h, label, mono_text, pointer_on_hover,
    state_layer_hover, status_pill, weight,
};
use crate::ui::protocol::{
    MatrixCell, ProtocolAction, ProtocolCatalogMeta, ProtocolEngineState, ProtocolMatrixModel,
    protocol_spec, render_compat_policy_controls,
};

pub(super) struct BottomMatrixPolicyCtx<'a> {
    pub(super) two_col: bool,
    pub(super) state: &'a ProtocolEngineState,
    pub(super) cfg: &'a ProtocolConfig,
    pub(super) matrix: &'a ProtocolMatrixModel,
    pub(super) catalog: Option<&'a ProtocolCatalogMeta>,
    pub(super) caps: Option<&'a ProtocolCapabilities>,
}

pub(super) fn render_bottom_matrix_and_policy(
    ui: &mut Ui<'_>,
    p: &Palette,
    ctx: BottomMatrixPolicyCtx<'_>,
    actions: &mut Vec<ProtocolAction>,
) {
    let mut render_pair = |ui: &mut Ui<'_>| {
        render_compact_protocol_matrix_card(ui, p, ctx.state, ctx.matrix, ctx.catalog, ctx.caps);
        render_compat_policy_card(ui, p, ctx.cfg, ctx.state, ctx.matrix, actions);
    };
    if ctx.two_col {
        ui.row()
            .w_fill()
            .items_stretch()
            .gap(16.0)
            .children(&mut render_pair);
    } else {
        ui.column().w_fill().gap(16.0).children(&mut render_pair);
    }
}

fn render_compat_policy_card(
    ui: &mut Ui<'_>,
    p: &Palette,
    cfg: &ProtocolConfig,
    state: &ProtocolEngineState,
    matrix: &ProtocolMatrixModel,
    actions: &mut Vec<ProtocolAction>,
) {
    let (_, policy_resp) = outlined_card(ui, p)
        .min_w(0.0)
        .p(18.0)
        .gap(10.0)
        .children_with_response(|ui| {
            ui.column().w_fill().gap(2.0).children(|ui| {
                label(ui, type_scale::GROUP, p.text_primary, "协议兼容策略")
                    .font_weight(weight(600));
                label(
                    ui,
                    type_scale::CAPTION,
                    p.text_tertiary,
                    "跨协议转换的兼容性与排查提示",
                );
            });
            hairline_h(ui, p);
            render_compat_policy_controls(ui, p, cfg, state, matrix, actions);
        });
    #[cfg(test)]
    super::gateway::LAST_GATEWAY_PROBE.with(|slot| {
        slot.borrow_mut().policy_card_rect = Some(policy_resp.rect());
    });
    #[cfg(not(test))]
    let _ = policy_resp;
}

pub(super) fn render_model_picker(
    ui: &mut Ui<'_>,
    p: &Palette,
    models: &[String],
    selected_model_id: &mut Option<String>,
) {
    let hover_bg = state_layer_hover(p, false);
    let current_text = selected_model_id
        .as_deref()
        .unwrap_or("默认示例模型")
        .to_string();

    let mut trigger = None;
    ui.row().items_center().gap(6.0).children(|ui| {
        label(ui, type_scale::CAPTION, p.text_secondary, "示例模型：");
        let (_, resp) = ui
            .row()
            .min_w(0.0)
            .max_w(240.0)
            .h(26.0)
            .px(9.0)
            .gap(6.0)
            .rounded(size::COMPACT_CONTROL_RADIUS)
            .bg(c(p.canvas))
            .border(1.0, c(p.hairline))
            .hover(|s| s.bg(hover_bg))
            .items_center()
            .children_with_response(|ui| {
                mono_text(ui, p.text_primary, &current_text).truncate();
                ui.icon(IconName::ChevronDown)
                    .size(12.0)
                    .text_color(c(p.text_secondary));
            });
        pointer_on_hover(ui, &resp);
        trigger = Some(resp);
    });

    if let Some(resp) = &trigger {
        ui.popover(resp)
            .side(Side::Bottom)
            .align(Align::Start)
            .w(240.0)
            .children(|ui| {
                bounded_scroll_box(ui, 220.0).gap(3.0).children(|ui| {
                    if models.is_empty() {
                        ui.row().px(9.0).py(6.0).children(|ui| {
                            label(
                                ui,
                                type_scale::CAPTION,
                                p.text_tertiary,
                                "暂未发现可用模型，将使用示例默认模型",
                            );
                        });
                    } else {
                        for model_id in models {
                            let sel = selected_model_id.as_deref() == Some(model_id.as_str());
                            let (_, item_resp) = ui
                                .row()
                                .w_fill()
                                .px(9.0)
                                .py(6.0)
                                .gap(8.0)
                                .rounded(size::COMPACT_CONTROL_RADIUS)
                                .when(sel, |r| r.bg(c(p.primary_container)))
                                .when(!sel, |r| r.hover(|s| s.bg(hover_bg)))
                                .items_center()
                                .justify_between()
                                .children_with_response(|ui| {
                                    mono_text(
                                        ui,
                                        if sel {
                                            p.on_primary_container
                                        } else {
                                            p.text_primary
                                        },
                                        model_id,
                                    )
                                    .truncate();
                                    if sel {
                                        ui.icon(IconName::Check)
                                            .size(13.0)
                                            .text_color(c(p.on_primary_container));
                                    }
                                });
                            pointer_on_hover(ui, &item_resp);
                            if item_resp.clicked() {
                                *selected_model_id = Some(model_id.clone());
                                ui.close_popover();
                            }
                        }
                    }
                });
            });
    }
}

pub(super) fn render_numbered_code_box(ui: &mut Ui<'_>, p: &Palette, code: &str) {
    let line_count = code.lines().count().max(1);
    let line_nums = (1..=line_count)
        .map(|n| n.to_string())
        .collect::<Vec<_>>()
        .join("\n");

    ui.row()
        .w_fill()
        .p(14.0)
        .gap(14.0)
        .rounded(size::COMPACT_TRACK_RADIUS)
        .bg(c(p.surface_container_low))
        .border(1.0, c(p.hairline))
        .items_start()
        .children(|ui| {
            ui.column().min_w(18.0).items_end().children(|ui| {
                mono_text(ui, p.text_tertiary, &line_nums).tabular_nums(true);
            });
            ui.column().w_fill().min_w(0.0).children(|ui| {
                mono_text(ui, p.text_primary, code).w_fill().selectable();
            });
        });
}

fn render_compact_protocol_matrix_card(
    ui: &mut Ui<'_>,
    p: &Palette,
    state: &ProtocolEngineState,
    matrix: &ProtocolMatrixModel,
    catalog: Option<&ProtocolCatalogMeta>,
    caps: Option<&ProtocolCapabilities>,
) {
    let (_, matrix_resp) = outlined_card(ui, p)
        .min_w(0.0)
        .p(18.0)
        .gap(10.0)
        .children_with_response(|ui| {
            ui.row()
                .w_fill()
                .flex_wrap()
                .items_center()
                .gap(8.0)
                .children(|ui| {
                    label(
                        ui,
                        type_scale::GROUP,
                        p.text_primary,
                        "对话协议兼容矩阵 (4×4)",
                    )
                    .font_weight(weight(600));
                    status_pill(ui, p, state.status(), state.pill_label());
                });

            if matrix.protocols.is_empty() {
                hairline_h(ui, p);
                label(
                    ui,
                    type_scale::SUB,
                    p.text_secondary,
                    "当前仅支持同协议直接转发；在插件市场启用接口协议转换组件后即可解锁全向互转。",
                )
                .w_fill();
                return;
            }

            // 紧凑 4×4 表格
            ui.column()
                .w_fill()
                .rounded(size::COMPACT_TRACK_RADIUS)
                .border(1.0, c(p.hairline))
                .children(|ui| {
                    ui.row().w_fill().px(1.0).pt(1.0).children(|ui| {
                        ui.row()
                            .w_fill()
                            .px(9.0)
                            .py(6.0)
                            .bg(c(p.surface_container_low))
                            .items_center()
                            .gap(6.0)
                            .children(|ui| {
                                ui.row().w(84.0).min_w(0.0).children(|ui| {
                                    label(
                                        ui,
                                        type_scale::CAPTION,
                                        p.text_tertiary,
                                        "请求 \\ 供应商",
                                    );
                                });
                                for to in &matrix.protocols {
                                    let spec = protocol_spec(to, catalog, caps);
                                    let short = compact_matrix_col_label(&spec.short_label);
                                    ui.row().w_fill().min_w(0.0).center().children(|ui| {
                                        label(ui, type_scale::CAPTION, p.text_primary, short)
                                            .font_weight(weight(600))
                                            .truncate();
                                    });
                                }
                            });
                    });

                    for from in &matrix.protocols {
                        let from_spec = protocol_spec(from, catalog, caps);
                        let row_short = compact_matrix_col_label(&from_spec.short_label);
                        hairline_h(ui, p);
                        ui.row()
                            .w_fill()
                            .px(10.0)
                            .py(6.0)
                            .items_center()
                            .gap(6.0)
                            .children(|ui| {
                                ui.row().w(84.0).min_w(0.0).children(|ui| {
                                    label(ui, type_scale::CAPTION, p.text_primary, row_short)
                                        .font_weight(weight(500))
                                        .truncate();
                                });
                                for to in &matrix.protocols {
                                    let cell = matrix.cell(from, to);
                                    ui.row().w_fill().min_w(0.0).center().children(|ui| {
                                        render_compact_matrix_badge(ui, p, cell);
                                    });
                                }
                            });
                    }
                });

            let note = catalog
                .map(|c| c.matrix_note.trim())
                .filter(|s| !s.is_empty())
                .unwrap_or("协议相同时优先直接转发，协议不同时自动互转请求与流式响应。");
            label(ui, type_scale::CAPTION, p.text_tertiary, note).w_fill();
        });
    #[cfg(test)]
    super::gateway::LAST_GATEWAY_PROBE.with(|slot| {
        slot.borrow_mut().matrix_card_rect = Some(matrix_resp.rect());
    });
    #[cfg(not(test))]
    let _ = matrix_resp;
}

fn compact_matrix_col_label(raw: &str) -> &str {
    raw.strip_prefix("OpenAI ")
        .or_else(|| raw.strip_prefix("Google "))
        .unwrap_or(raw)
}

fn render_compact_matrix_badge(ui: &mut Ui<'_>, p: &Palette, cell: MatrixCell) {
    let (fg, bg) = match cell {
        MatrixCell::Passthrough => (p.text_secondary, c(p.surface_container_high)),
        MatrixCell::TranslateStreaming => (p.ok, c(p.ok_soft)),
        MatrixCell::TranslateSyncOnly => (p.warn, c(p.warn_soft)),
        MatrixCell::Unsupported => (p.text_tertiary, c_alpha(p.surface_container_high, 0.5)),
    };
    ui.row()
        .px(7.0)
        .py(2.0)
        .rounded(size::COMPACT_CONTROL_RADIUS)
        .bg(bg)
        .center()
        .children(|ui| {
            ui.text(cell.label())
                .text_size(11.0)
                .font_weight(weight(500))
                .line_height(14.0)
                .text_color(c(fg))
                .truncate();
        });
}
