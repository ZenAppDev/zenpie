//! 二维激活矩阵单行渲染：左侧信息区、中间 `28×28` AI 工具勾选单元格与右侧加载/开关/详情控件。

use cpui::Ui;
use cpui_icons::IconName;
use zenpie_decl::LoadMode;

use super::app_grid::{
    AGENT_COL_W, DisplayGridRow, GRID_PAGE_PX, GRID_ROW_CARD_BORDER_PX, GRID_ROW_CARD_PX,
    MCP_LOAD_SWITCH_COL_W, MCP_OPS_COL_W, MCP_TABLE_PX, RIGHT_ACTIONS_W,
};
use super::skill_meta::load_mode_short_label;
use super::{AgentColumnSpec, MatrixSideEffect, MatrixWorkbenchState, WorkbenchProps};
use crate::matrix::{
    MatrixFilter, MatrixRow, PEER_PREFIX, apply_column_bulk_toggle, is_agent_enabled_on_assignment,
    toggle_agent_on_assignment,
};
use crate::tokens::{Palette, size, type_scale};
use crate::ui::components::{
    c, c_alpha, hairline_h, info_pill, label, pointer_on_hover, scroll_column, state_layer_hover,
    status_pill, subtle_pill, tonal_section, weight,
};
use crate::ui::motion::overlay_shadow;

impl MatrixWorkbenchState {
    #[expect(
        clippy::too_many_arguments,
        reason = "MCP unified table forwards precomputed rows and deferred parent actions"
    )]
    pub(super) fn render_mcp_unified_table(
        &mut self,
        ui: &mut Ui<'_>,
        p: &Palette,
        props: &WorkbenchProps,
        filtered_rows: &[DisplayGridRow],
        filtered_underlying: &[MatrixRow],
        all_col_ids: &[String],
        filter: MatrixFilter,
        effects: &mut Vec<MatrixSideEffect>,
        inspect_entry_id: &mut Option<String>,
        switch_to_directory: &mut bool,
    ) {
        let mut next_hovered_col: Option<String> = None;
        let mut toggled_bulk_col: Option<String> = None;

        scroll_column(ui)
            .px(GRID_PAGE_PX)
            .pt(4.0)
            .gap(12.0)
            .children(|ui| {
                self.render_bulk_action_bar(
                    ui,
                    p,
                    &props.agent_columns,
                    filtered_rows,
                    filtered_underlying,
                    all_col_ids,
                    false,
                    effects,
                );

                // Unified rounded bordered table card (header + rows inside one clean frame).
                // Note: never call `.overflow_hidden()` on an auto-height column in CPUI, or CPUI
                // collapses its layout-axis height to padding (`0px`). Use `p(1.0)` + `rounded_t`/`rounded_b`
                // so the header & last row fit cleanly inside the 1px border.
                let inner_r = (size::CARD_RADIUS - 1.0).max(0.0);
                let (_, card_resp) = ui
                    .column()
                    .w_fill()
                    .p(1.0)
                    .rounded(size::CARD_RADIUS)
                    .bg(c(p.canvas))
                    .border(1.0, c(p.hairline))
                    .children_with_response(|ui| {
                        ui.row()
                            .w_fill()
                            .px(MCP_TABLE_PX)
                            .py(12.0)
                            .rounded_t(inner_r)
                            .bg(c(p.surface_container_low))
                            .items_center()
                            .gap(12.0)
                            .children(|ui| {
                                ui.row().w_fill().min_w(220.0).children(|ui| {
                                    label(
                                        ui,
                                        type_scale::SUB,
                                        p.text_secondary,
                                        "服务名称与接口地址",
                                    )
                                    .font_weight(weight(500));
                                });

                                self.render_agent_column_headers(
                                    ui,
                                    p,
                                    &props.agent_columns,
                                    filtered_rows,
                                    &mut next_hovered_col,
                                    &mut toggled_bulk_col,
                                );

                                ui.row()
                                    .w(MCP_LOAD_SWITCH_COL_W)
                                    .items_center()
                                    .justify_center()
                                    .children(|ui| {
                                        label(
                                            ui,
                                            type_scale::SUB,
                                            p.text_secondary,
                                            "加载 · 开关",
                                        )
                                        .font_weight(weight(500));
                                    });

                                ui.row()
                                    .w(MCP_OPS_COL_W)
                                    .items_center()
                                    .justify_center()
                                    .children(|ui| {
                                        label(ui, type_scale::SUB, p.text_secondary, "操作")
                                            .font_weight(weight(500));
                                    });
                            });
                        hairline_h(ui, p);

                        if filtered_rows.is_empty() {
                            ui.column()
                                .w_fill()
                                .px(MCP_TABLE_PX)
                                .py(28.0)
                                .rounded_b(inner_r)
                                .items_center()
                                .children(|ui| {
                                    label(
                                        ui,
                                        type_scale::SUB,
                                        p.text_secondary,
                                        "当前筛选条件下没有匹配项，可切换上方筛选胶囊或清空搜索词。",
                                    );
                                });
                        } else {
                            let last_idx = filtered_rows.len().saturating_sub(1);
                            for (idx, dr) in filtered_rows.iter().enumerate() {
                                #[cfg(test)]
                                self.test_probes.row_ids_rendered.push(dr.row_id.clone());

                                if idx > 0 {
                                    hairline_h(ui, p);
                                }
                                let is_last = idx == last_idx;
                                ui.key(("matrix-row", dr.row_id.as_str()), |ui| {
                                    if let Some(id) = self.render_mcp_table_row(
                                        ui,
                                        p,
                                        dr,
                                        &props.agent_columns,
                                        all_col_ids,
                                        is_last.then_some(inner_r),
                                        effects,
                                    ) {
                                        *inspect_entry_id = Some(id);
                                    }
                                });
                            }
                        }
                    });
                #[cfg(test)]
                {
                    self.test_probes.mcp_table_card_height = card_resp.rect().h;
                }
                #[cfg(not(test))]
                let _ = card_resp;

                if props.mcp_servers.is_empty() && filter == MatrixFilter::All {
                    tonal_section(ui, p)
                        .p(16.0)
                        .border(1.0, c(p.hairline))
                        .children(|ui| {
                            ui.row()
                                .w_fill()
                                .items_center()
                                .justify_between()
                                .gap(12.0)
                                .children(|ui| {
                                    ui.column().w_fill().gap(2.0).children(|ui| {
                                        label(
                                            ui,
                                            type_scale::BODY,
                                            p.text_primary,
                                            "还没有添加外部 MCPs",
                                        )
                                        .font_weight(weight(600));
                                        label(
                                            ui,
                                            type_scale::SUB,
                                            p.text_secondary,
                                            "可在「MCP市场」一键接入 GitHub、Context7、Supabase、Figma 等 20+ 精选官方服务，或点击「手动添加」导入配置。",
                                        );
                                    });
                                    if ui.button("去市场浏览").primary().clicked() {
                                        *switch_to_directory = true;
                                    }
                                });
                        });
                }
            });

        self.apply_header_col_interaction(next_hovered_col, toggled_bulk_col);
    }

    pub(super) fn apply_header_col_interaction(
        &mut self,
        next_hovered_col: Option<String>,
        toggled_bulk_col: Option<String>,
    ) {
        self.hovered_col = next_hovered_col;
        if let Some(col_id) = toggled_bulk_col {
            if self.bulk_popover_col.as_deref() == Some(col_id.as_str()) {
                self.bulk_popover_col = None;
            } else {
                self.bulk_popover_col = Some(col_id);
            }
        }
    }

    pub(super) fn render_agent_column_headers(
        &mut self,
        ui: &mut Ui<'_>,
        p: &Palette,
        columns: &[AgentColumnSpec],
        filtered_rows: &[DisplayGridRow],
        next_hovered_col: &mut Option<String>,
        toggled_bulk_col: &mut Option<String>,
    ) {
        if columns.is_empty() {
            ui.row().px(12.0).children(|ui| {
                label(
                    ui,
                    type_scale::SUB,
                    p.text_tertiary,
                    "本机暂未检测到 AI 工具（默认全局可用）",
                );
            });
            return;
        }
        ui.row().items_center().children(|ui| {
            for col in columns {
                let is_hovered = self.hovered_col.as_deref() == Some(col.id.as_str());
                let is_popover_open = self.bulk_popover_col.as_deref() == Some(col.id.as_str());
                let enabled_in_col = filtered_rows
                    .iter()
                    .filter(|dr| {
                        dr.underlying_rows
                            .iter()
                            .any(|r| is_agent_enabled_on_assignment(&r.assignment, &col.id))
                    })
                    .count();
                let total_in_col = filtered_rows.len();
                let hover_bg = state_layer_hover(p, is_popover_open);

                let (_, hdr_resp) = ui
                    .column()
                    .w(AGENT_COL_W)
                    .py(4.0)
                    .px(4.0)
                    .rounded(size::COMPACT_CONTROL_RADIUS)
                    .when(is_hovered || is_popover_open, |d| {
                        d.bg(c(p.surface_container_high))
                    })
                    .hover(|s| s.bg(hover_bg))
                    .items_center()
                    .gap(2.0)
                    .children_with_response(|ui| {
                        label(
                            ui,
                            type_scale::SUB,
                            if col.stale_uninstalled {
                                p.warn
                            } else {
                                p.text_primary
                            },
                            &col.short_label,
                        )
                        .font_weight(weight(600))
                        .truncate();
                        label(
                            ui,
                            type_scale::CAPTION,
                            p.text_tertiary,
                            format!("{enabled_in_col}/{total_in_col}"),
                        );
                    });
                #[cfg(test)]
                {
                    let r = hdr_resp.rect();
                    self.test_probes
                        .header_col_centers
                        .insert(col.id.clone(), r.x + r.w * 0.5);
                }
                pointer_on_hover(ui, &hdr_resp);
                if hdr_resp.hovered() {
                    *next_hovered_col = Some(col.id.clone());
                }
                if hdr_resp.clicked() {
                    *toggled_bulk_col = Some(col.id.clone());
                }
            }
        });
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "Bulk action bar needs columns, filtered rows, and side-effect collector"
    )]
    pub(super) fn render_bulk_action_bar(
        &mut self,
        ui: &mut Ui<'_>,
        p: &Palette,
        columns: &[AgentColumnSpec],
        filtered_rows: &[DisplayGridRow],
        filtered_underlying: &[MatrixRow],
        all_col_ids: &[String],
        with_outer_margin: bool,
        effects: &mut Vec<MatrixSideEffect>,
    ) {
        if let Some(active_col_id) = self.bulk_popover_col.clone()
            && let Some(col_spec) = columns.iter().find(|c| c.id == active_col_id)
        {
            let col_label = col_spec.label.clone();
            let (blur, oy, col) = overlay_shadow(p);
            ui.row()
                .w_fill()
                .when(with_outer_margin, |r| r.mx(GRID_PAGE_PX).mt(8.0))
                .px(14.0)
                .py(8.0)
                .rounded(size::COMPACT_TRACK_RADIUS)
                .bg(c(p.elevated))
                .border(1.0, c(p.border_strong))
                .shadow(blur, oy, col)
                .items_center()
                .justify_between()
                .gap(12.0)
                .children(|ui| {
                    label(
                        ui,
                        type_scale::SUB,
                        p.text_primary,
                        format!(
                            "批量分配「{col_label}」（作用于当前筛选的 {} 项）",
                            filtered_rows.len()
                        ),
                    );
                    ui.row().items_center().gap(8.0).children(|ui| {
                        if ui.button("全部开启").primary().clicked() {
                            let batch = apply_column_bulk_toggle(
                                filtered_underlying,
                                &active_col_id,
                                all_col_ids,
                                true,
                            );
                            self.bulk_popover_col = None;
                            effects.push(MatrixSideEffect::MutateRows {
                                cell_key: None,
                                batch,
                            });
                        }
                        if ui.button("全部关闭").outline().clicked() {
                            let batch = apply_column_bulk_toggle(
                                filtered_underlying,
                                &active_col_id,
                                all_col_ids,
                                false,
                            );
                            self.bulk_popover_col = None;
                            effects.push(MatrixSideEffect::MutateRows {
                                cell_key: None,
                                batch,
                            });
                        }
                        if ui.button("收起").ghost().clicked() {
                            self.bulk_popover_col = None;
                        }
                    });
                });
        }
    }

    /// 渲染 MCPs 统一圆角表格内的单条数据行（左信息区 + 中间工具勾选列 + 「加载 · 开关」列 + 「操作」`···` 列）。
    #[expect(
        clippy::too_many_arguments,
        reason = "Unified table row accepts optional bottom corner radius for last row"
    )]
    pub(super) fn render_mcp_table_row(
        &mut self,
        ui: &mut Ui<'_>,
        p: &Palette,
        dr: &DisplayGridRow,
        columns: &[AgentColumnSpec],
        all_col_ids: &[String],
        bottom_radius: Option<f32>,
        effects: &mut Vec<MatrixSideEffect>,
    ) -> Option<String> {
        let is_inspected = self.inspected_entry_id.as_deref() == Some(dr.row_id.as_str());
        let row_hover_bg = state_layer_hover(p, is_inspected);
        let row_detached_peer =
            dr.row_id.starts_with(PEER_PREFIX) && dr.title.contains("（已移除）");
        let mut inspect_clicked = false;

        ui.row()
            .w_fill()
            .px(MCP_TABLE_PX)
            .py(14.0)
            .when_some(bottom_radius, |r, rad| r.rounded_b(rad))
            .bg(if is_inspected {
                c_alpha(p.primary_container, 0.45)
            } else {
                c(p.canvas)
            })
            .hover(|s| s.bg(row_hover_bg))
            .items_center()
            .gap(12.0)
            .children(|ui| {
                // Left info area (click to open detail inspector)
                let (_, left_resp) = ui
                    .row()
                    .w_fill()
                    .min_w(220.0)
                    .items_center()
                    .gap(12.0)
                    .children_with_response(|ui| {
                        ui.row()
                            .size(36.0, 36.0)
                            .rounded(10.0)
                            .bg(c(p.surface_container))
                            .center()
                            .children(|ui| {
                                ui.icon(dr.icon).size(18.0).text_color(c(p.text_primary));
                            });
                        ui.column().w_fill().gap(3.0).children(|ui| {
                            ui.row().w_fill().items_center().gap(8.0).children(|ui| {
                                label(ui, type_scale::BODY, p.text_primary, &dr.title)
                                    .font_weight(weight(600))
                                    .truncate();
                                if dr.source_is_accent {
                                    info_pill(ui, p, &dr.source_chip);
                                } else {
                                    subtle_pill(ui, p, &dr.source_chip);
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

                // Middle Agent columns
                self.render_agent_cells(
                    ui,
                    p,
                    dr,
                    columns,
                    all_col_ids,
                    row_detached_peer,
                    effects,
                );

                // 「加载 · 开关」column (centered)
                ui.row()
                    .w(MCP_LOAD_SWITCH_COL_W)
                    .items_center()
                    .justify_center()
                    .gap(10.0)
                    .children(|ui| {
                        self.render_load_and_switch_controls(ui, p, dr, effects);
                    });

                // 「操作」column (centered `···` icon button)
                ui.row()
                    .w(MCP_OPS_COL_W)
                    .items_center()
                    .justify_center()
                    .children(|ui| {
                        if ui
                            .button("更多操作")
                            .icon(IconName::More)
                            .ghost()
                            .icon_only()
                            .tooltip("查看详情与操作")
                            .clicked()
                        {
                            inspect_clicked = true;
                        }
                    });
            });

        inspect_clicked.then(|| dr.row_id.clone())
    }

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
                                ui.icon(dr.icon).size(16.0).text_color(c(p.text_secondary));
                            });
                        ui.column().w_fill().gap(2.0).children(|ui| {
                            ui.row().w_fill().items_center().gap(8.0).children(|ui| {
                                label(ui, type_scale::BODY, p.text_primary, &dr.title)
                                    .font_weight(weight(600))
                                    .truncate();
                                if dr.source_is_accent {
                                    info_pill(ui, p, &dr.source_chip);
                                } else {
                                    subtle_pill(ui, p, &dr.source_chip);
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
                self.render_agent_cells(
                    ui,
                    p,
                    dr,
                    columns,
                    all_col_ids,
                    row_detached_peer,
                    effects,
                );

                // Right `178px` fixed controls: LoadMode pill + Enable switch + Inspector button
                ui.row()
                    .w(RIGHT_ACTIONS_W)
                    .items_center()
                    .justify_end()
                    .gap(8.0)
                    .children(|ui| {
                        self.render_load_and_switch_controls(ui, p, dr, effects);
                        if ui.button("详情").ghost().clicked() {
                            inspect_clicked = true;
                        }
                    });
            });

        inspect_clicked.then(|| dr.row_id.clone())
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "Shared agent cell matrix row renderer forwards row metadata and effects"
    )]
    fn render_agent_cells(
        &mut self,
        ui: &mut Ui<'_>,
        p: &Palette,
        dr: &DisplayGridRow,
        columns: &[AgentColumnSpec],
        all_col_ids: &[String],
        row_detached_peer: bool,
        effects: &mut Vec<MatrixSideEffect>,
    ) {
        if columns.is_empty() {
            return;
        }
        ui.row().items_center().children(|ui| {
            for col in columns {
                let cell_key = (dr.row_id.clone(), col.id.clone());
                let col_hovered = self.hovered_col.as_deref() == Some(col.id.as_str());
                let checked = dr
                    .underlying_rows
                    .iter()
                    .any(|r| is_agent_enabled_on_assignment(&r.assignment, &col.id));
                let busy_dimmed = self.cell_is_busy_dimmed(&cell_key);
                let failed_entry = self.failed_cells.get(&cell_key).cloned();
                let incompatible = if row_detached_peer && !checked {
                    Some("该远程服务器已移除，无法新增分配，可在右侧详情中清理".to_string())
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
                                            label(ui, type_scale::CAPTION, p.text_tertiary, "—");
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
                                self.status_hint =
                                    Some(format!("正在重试同步（上次失败：{}）", failed.reason));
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

    fn render_load_and_switch_controls(
        &self,
        ui: &mut Ui<'_>,
        p: &Palette,
        dr: &DisplayGridRow,
        effects: &mut Vec<MatrixSideEffect>,
    ) {
        let next_mode = if dr.load_mode == LoadMode::Dynamic {
            LoadMode::Static
        } else {
            LoadMode::Dynamic
        };
        let is_dynamic = dr.load_mode == LoadMode::Dynamic;
        let mode_hover = state_layer_hover(p, false);
        let mut enabled_val = dr.enabled;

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
    }
}
