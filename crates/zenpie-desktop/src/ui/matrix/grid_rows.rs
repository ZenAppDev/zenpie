//! 二维激活矩阵单行渲染：左侧信息区、中间 `28×28` AI 工具勾选单元格与右侧加载/开关/详情控件。

use cpui::Ui;
use cpui_icons::IconName;
use zenpie_decl::LoadMode;

use super::app_grid::{
    AGENT_COL_W, DisplayGridRow, GRID_ROW_CARD_BORDER_PX, GRID_ROW_CARD_PX, RIGHT_ACTIONS_W,
};
use super::skill_meta::load_mode_short_label;
use super::{AgentColumnSpec, MatrixSideEffect, MatrixWorkbenchState};
use crate::matrix::{
    MatrixRow, PEER_PREFIX, is_agent_enabled_on_assignment, toggle_agent_on_assignment,
};
use crate::tokens::{Palette, size, type_scale};
use crate::ui::components::{
    c, c_alpha, info_pill, label, pointer_on_hover, state_layer_hover, status_pill, subtle_pill,
    weight,
};

impl MatrixWorkbenchState {
    /// 渲染单条 2D 分配矩阵行卡片；若用户点击左侧信息区或右侧「详情」按钮，返回 `Some(row_id)`。
    pub(super) fn render_single_grid_row(
        &mut self,
        ui: &mut Ui<'_>,
        p: &Palette,
        dr: &DisplayGridRow,
        columns: &[AgentColumnSpec],
        all_col_ids: &[String],
        effects: &mut Vec<MatrixSideEffect>,
    ) -> Option<String> {
        let is_inspected = self.inspected_entry_id.as_deref() == Some(dr.row_id.as_str());
        let row_hover_bg = state_layer_hover(p, is_inspected);
        let row_detached_peer =
            dr.row_id.starts_with(PEER_PREFIX) && dr.title.contains("（已移除）");
        let mut inspect_clicked = false;

        // CPUI draws border inset without offsetting child coordinates, so pad by `14 + 1 = 15px`
        // to match `GRID_HEADER_PX = 24 + 14 + 1 = 39px` at 0.0px center-to-center delta.
        let card_px = GRID_ROW_CARD_PX + GRID_ROW_CARD_BORDER_PX;

        ui.row()
            .w_fill()
            .px(card_px)
            .py(10.0)
            .rounded(size::CARD_RADIUS)
            .bg(if is_inspected {
                c_alpha(p.primary_container, 0.55)
            } else {
                c(p.canvas)
            })
            .border(
                GRID_ROW_CARD_BORDER_PX,
                c(if is_inspected {
                    p.border_strong
                } else {
                    p.hairline
                }),
            )
            .hover(|s| s.bg(row_hover_bg))
            .items_center()
            .gap(12.0)
            .children(|ui| {
                // Left info area (click to open 480px detail inspector)
                let (_, left_resp) = ui
                    .row()
                    .w_fill()
                    .min_w(220.0)
                    .items_center()
                    .gap(12.0)
                    .children_with_response(|ui| {
                        ui.row()
                            .size(34.0, 34.0)
                            .rounded(8.0)
                            .bg(c(p.surface_container_high))
                            .center()
                            .children(|ui| {
                                ui.icon(dr.icon)
                                    .size(16.0)
                                    .text_color(c(p.text_secondary));
                            });
                        ui.column().w_fill().gap(2.0).children(|ui| {
                            ui.row().w_fill().items_center().gap(8.0).children(|ui| {
                                label(ui, type_scale::BODY, p.text_primary, &dr.title)
                                    .font_weight(weight(600))
                                    .truncate();
                                if dr.source_is_accent {
                                    info_pill(ui, p, dr.source_chip);
                                } else {
                                    subtle_pill(ui, p, dr.source_chip);
                                }
                                status_pill(ui, p, dr.health_status, &dr.health_label);
                            });
                            label(ui, type_scale::SUB, p.text_secondary, &dr.summary_line)
                                .truncate();
                        });
                    });
                pointer_on_hover(ui, &left_resp);
                if left_resp.clicked() {
                    inspect_clicked = true;
                }

                // Middle Agent columns: each `AGENT_COL_W` (`82px`) with centered `28×28` hitbox
                if !columns.is_empty() {
                    ui.row().items_center().children(|ui| {
                        for col in columns {
                            let cell_key = (dr.row_id.clone(), col.id.clone());
                            let col_hovered =
                                self.hovered_col.as_deref() == Some(col.id.as_str());
                            let checked = dr
                                .underlying_rows
                                .iter()
                                .any(|r| is_agent_enabled_on_assignment(&r.assignment, &col.id));
                            let busy_dimmed = self.cell_is_busy_dimmed(&cell_key);
                            let failed_entry = self.failed_cells.get(&cell_key).cloned();
                            let incompatible = if row_detached_peer && !checked {
                                Some(
                                    "该远程服务器已移除，无法新增分配，可在右侧详情中清理"
                                        .to_string(),
                                )
                            } else {
                                col.incompatible_reason.clone()
                            };
                            let hit_hover = state_layer_hover(p, false);

                            ui.row()
                                .w(AGENT_COL_W)
                                .py(4.0)
                                .when(col_hovered, |d| {
                                    d.bg(c_alpha(p.surface_container_high, 0.45))
                                })
                                .items_center()
                                .justify_center()
                                .children(|ui| {
                                    let (_, cell_resp) = ui
                                        .row()
                                        .size(28.0, 28.0)
                                        .rounded(6.0)
                                        .hover(|s| s.bg(hit_hover))
                                        .center()
                                        .children_with_response(|ui| {
                                            if failed_entry.is_some() {
                                                ui.row()
                                                    .size(18.0, 18.0)
                                                    .rounded(4.0)
                                                    .bg(c(p.error_soft))
                                                    .border(1.0, c(p.error))
                                                    .center()
                                                    .children(|ui| {
                                                        ui.icon(IconName::Warning)
                                                            .size(11.0)
                                                            .text_color(c(p.error));
                                                    });
                                            } else if incompatible.is_some() && !checked {
                                                ui.row()
                                                    .size(16.0, 16.0)
                                                    .rounded(4.0)
                                                    .bg(c(p.surface_container))
                                                    .border(1.0, c(p.border_strong))
                                                    .border_dashed()
                                                    .center()
                                                    .children(|ui| {
                                                        label(
                                                            ui,
                                                            type_scale::CAPTION,
                                                            p.text_tertiary,
                                                            "—",
                                                        );
                                                    });
                                            } else if checked {
                                                ui.row()
                                                    .size(16.0, 16.0)
                                                    .rounded(4.0)
                                                    .bg(c(p.accent))
                                                    .border(1.0, c(p.accent))
                                                    .when(busy_dimmed, |d| d.opacity(0.52))
                                                    .center()
                                                    .children(|ui| {
                                                        ui.icon(IconName::Check)
                                                            .size(11.0)
                                                            .text_color(c(p.on_primary));
                                                    });
                                            } else {
                                                ui.row()
                                                    .size(16.0, 16.0)
                                                    .rounded(4.0)
                                                    .bg(c(p.canvas))
                                                    .border(1.0, c(p.border_strong))
                                                    .when(busy_dimmed, |d| d.opacity(0.52));
                                            }
                                        });
                                    #[cfg(test)]
                                    {
                                        let r = cell_resp.rect();
                                        self.test_probes
                                            .cell_centers
                                            .insert(cell_key.clone(), r.x + r.w * 0.5);
                                    }
                                    pointer_on_hover(ui, &cell_resp);
                                    if cell_resp.clicked() {
                                        if let Some(failed) = &failed_entry {
                                            self.status_hint = Some(format!(
                                                "正在重试同步（上次失败：{}）",
                                                failed.reason
                                            ));
                                            effects.push(MatrixSideEffect::MutateRows {
                                                cell_key: Some(cell_key.clone()),
                                                batch: failed.retry_rows.clone(),
                                            });
                                        } else if let Some(reason) = &incompatible
                                            && !checked
                                        {
                                            self.status_hint = Some(reason.clone());
                                        } else {
                                            self.status_hint = None;
                                            let next_rows: Vec<MatrixRow> = dr
                                                .underlying_rows
                                                .iter()
                                                .cloned()
                                                .map(|mut r| {
                                                    r.assignment = toggle_agent_on_assignment(
                                                        &r.assignment,
                                                        &col.id,
                                                        all_col_ids,
                                                    );
                                                    r
                                                })
                                                .collect();
                                            effects.push(MatrixSideEffect::MutateRows {
                                                cell_key: Some(cell_key.clone()),
                                                batch: next_rows,
                                            });
                                        }
                                    }
                                });
                        }
                    });
                }

                // Right `178px` fixed controls: LoadMode pill + Enable switch + Inspector button
                let next_mode = if dr.load_mode == LoadMode::Dynamic {
                    LoadMode::Static
                } else {
                    LoadMode::Dynamic
                };
                let is_dynamic = dr.load_mode == LoadMode::Dynamic;
                let mode_hover = state_layer_hover(p, false);
                let mut enabled_val = dr.enabled;

                ui.row()
                    .w(RIGHT_ACTIONS_W)
                    .items_center()
                    .justify_end()
                    .gap(8.0)
                    .children(|ui| {
                        let (_, mode_resp) = ui
                            .row()
                            .h(24.0)
                            .px(8.0)
                            .rounded(size::COMPACT_CONTROL_RADIUS)
                            .bg(c(if is_dynamic {
                                p.info_soft
                            } else {
                                p.surface_container_high
                            }))
                            .hover(|s| s.bg(mode_hover))
                            .items_center()
                            .children_with_response(|ui| {
                                label(
                                    ui,
                                    type_scale::CAPTION,
                                    if is_dynamic { p.info } else { p.text_secondary },
                                    load_mode_short_label(dr.load_mode),
                                )
                                .font_weight(weight(600));
                            });
                        pointer_on_hover(ui, &mode_resp);
                        if mode_resp.clicked() {
                            let batch: Vec<MatrixRow> = dr
                                .underlying_rows
                                .iter()
                                .cloned()
                                .map(|mut r| {
                                    r.assignment.load_mode = next_mode;
                                    r
                                })
                                .collect();
                            effects.push(MatrixSideEffect::MutateRows {
                                cell_key: None,
                                batch,
                            });
                        }

                        if ui.switch(&mut enabled_val, "").changed() {
                            let batch: Vec<MatrixRow> = dr
                                .underlying_rows
                                .iter()
                                .cloned()
                                .map(|mut r| {
                                    r.assignment.enabled = enabled_val;
                                    r
                                })
                                .collect();
                            effects.push(MatrixSideEffect::MutateRows {
                                cell_key: None,
                                batch,
                            });
                        }

                        if ui.button("详情").ghost().small().clicked() {
                            inspect_clicked = true;
                        }
                    });
            });

        inspect_clicked.then(|| dr.row_id.clone())
    }
}
