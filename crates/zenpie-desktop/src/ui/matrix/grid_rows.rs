//! 二维激活矩阵单行渲染：左侧信息区、中间 `28×28` AI 工具勾选单元格与右侧加载/开关/详情控件。

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{Icon, IconName};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use zenpie_decl::LoadMode;

use super::app_grid::{AGENT_COL_W, DisplayGridRow, GRID_ROW_CARD_PX, RIGHT_ACTIONS_W};
use super::{AgentColumnSpec, MatrixWorkbenchView, load_mode_short_label};
use crate::matrix::{
    MatrixRow, PEER_PREFIX, is_agent_enabled_on_assignment, toggle_agent_on_assignment,
};
use crate::tokens::{Palette, size, type_scale};
use crate::ui::components::{c, info_pill, status_pill, subtle_pill, text, weight};
use crate::ui::motion::state_layer_hover;

impl MatrixWorkbenchView {
    pub(super) fn render_single_grid_row(
        &self,
        p: &Palette,
        dr: &DisplayGridRow,
        columns: &[AgentColumnSpec],
        all_col_ids: &[String],
        cx: &mut Context<Self>,
    ) -> Div {
        let is_inspected = self.inspected_entry_id.as_deref() == Some(dr.row_id.as_str());
        let row_hover_bg = state_layer_hover(p, is_inspected);
        let inspect_id_left = dr.row_id.clone();
        let inspect_id_btn = dr.row_id.clone();

        let chip_el = if dr.source_is_accent {
            info_pill(p, dr.source_chip)
        } else {
            subtle_pill(p, dr.source_chip)
        };

        let left_info = div()
            .id(SharedString::from(format!("matrix-row-info-{}", dr.row_id)))
            .debug_selector({
                let rid = dr.row_id.clone();
                move || format!("matrix-left-{rid}")
            })
            .flex_1()
            .min_w(px(220.))
            .cursor_pointer()
            .on_click(cx.listener(move |this, _, _, cx| {
                this.open_inspector(inspect_id_left.clone(), cx);
            }))
            .flex()
            .items_center()
            .gap(px(12.))
            .child(
                div()
                    .size(px(34.))
                    .flex_none()
                    .rounded(px(8.))
                    .bg(c(p.surface_container_high))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        Icon::new(dr.icon.clone())
                            .size(px(16.))
                            .text_color(c(p.text_secondary)),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                text(type_scale::BODY, p.text_primary, dr.title.clone())
                                    .font_weight(weight(600))
                                    .whitespace_nowrap()
                                    .overflow_hidden()
                                    .text_ellipsis(),
                            )
                            .child(chip_el)
                            .child(status_pill(p, dr.health_status, dr.health_label.clone())),
                    )
                    .child(
                        text(type_scale::SUB, p.text_secondary, dr.summary_line.clone())
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .text_ellipsis(),
                    ),
            );

        let mut cells_row = div().flex_none().flex().items_center();
        let row_detached_peer =
            dr.row_id.starts_with(PEER_PREFIX) && dr.title.contains("（已移除）");

        for col in columns {
            let cell_key = (dr.row_id.clone(), col.id.clone());
            let col_hovered = self.hovered_col.as_deref() == Some(col.id.as_str());
            let checked = dr
                .underlying_rows
                .iter()
                .any(|r| is_agent_enabled_on_assignment(&r.assignment, &col.id));
            let busy_dimmed = self
                .in_flight_cells
                .get(&cell_key)
                .is_some_and(|f| f.dim_visible);
            let failed_entry = self.failed_cells.get(&cell_key).cloned();
            let incompatible = if row_detached_peer && !checked {
                Some("该远程服务器已移除，无法新增分配，可在右侧详情中清理".to_string())
            } else {
                col.incompatible_reason.clone()
            };

            let col_id_click = col.id.clone();
            let all_cols_clone = all_col_ids.to_vec();
            let underlying_clone = dr.underlying_rows.clone();
            let key_for_click = cell_key.clone();

            let inner_box = if failed_entry.is_some() {
                div()
                    .size(px(18.))
                    .rounded(px(4.))
                    .bg(c(p.error_soft))
                    .border_1()
                    .border_color(c(p.error))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        Icon::new(IconName::TriangleAlert)
                            .size(px(11.))
                            .text_color(c(p.error)),
                    )
            } else if incompatible.is_some() && !checked {
                div()
                    .size(px(16.))
                    .rounded(px(4.))
                    .border_1()
                    .border_dashed()
                    .border_color(c(p.border_strong))
                    .bg(c(p.surface_container))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(text(type_scale::CAPTION, p.text_tertiary, "—"))
            } else if checked {
                div()
                    .size(px(16.))
                    .rounded(px(4.))
                    .bg(c(p.accent))
                    .border_1()
                    .border_color(c(p.accent))
                    .when(busy_dimmed, |d| d.opacity(0.52))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        Icon::new(IconName::Check)
                            .size(px(11.))
                            .text_color(c(p.on_primary)),
                    )
            } else {
                div()
                    .size(px(16.))
                    .rounded(px(4.))
                    .bg(c(p.canvas))
                    .border_1()
                    .border_color(c(p.border_strong))
                    .when(busy_dimmed, |d| d.opacity(0.52))
            };

            let hit_hover = state_layer_hover(p, false);
            let cell_selector = format!("matrix-cell-{}-{}", dr.row_id, col.id);
            cells_row = cells_row.child(
                div()
                    .w(px(AGENT_COL_W))
                    .py(px(4.))
                    .when(col_hovered, |d| {
                        d.bg(c(p.surface_container_high).opacity(0.45))
                    })
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        div()
                            .id(SharedString::from(cell_selector.clone()))
                            .debug_selector(move || cell_selector.clone())
                            .size(px(28.))
                            .rounded(px(6.))
                            .cursor_pointer()
                            .hover(move |d| d.bg(hit_hover))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(inner_box)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(failed) = &failed_entry {
                                    this.status_hint = Some(format!(
                                        "正在重试同步（上次失败：{}）",
                                        failed.reason
                                    ));
                                    this.dispatch_row_mutation(
                                        Some(key_for_click.clone()),
                                        failed.retry_rows.clone(),
                                        cx,
                                    );
                                    return;
                                }
                                if let Some(reason) = &incompatible
                                    && !checked
                                {
                                    this.status_hint = Some(reason.clone());
                                    cx.notify();
                                    return;
                                }
                                this.status_hint = None;
                                let next_rows: Vec<MatrixRow> = underlying_clone
                                    .iter()
                                    .cloned()
                                    .map(|mut r| {
                                        r.assignment = toggle_agent_on_assignment(
                                            &r.assignment,
                                            &col_id_click,
                                            &all_cols_clone,
                                        );
                                        r
                                    })
                                    .collect();
                                this.dispatch_row_mutation(
                                    Some(key_for_click.clone()),
                                    next_rows,
                                    cx,
                                );
                            })),
                    ),
            );
        }

        let next_mode = if dr.load_mode == LoadMode::Dynamic {
            LoadMode::Static
        } else {
            LoadMode::Dynamic
        };
        let underlying_mode = dr.underlying_rows.clone();
        let underlying_enable = dr.underlying_rows.clone();
        let mode_hover = state_layer_hover(p, false);
        let is_dynamic = dr.load_mode == LoadMode::Dynamic;

        let right_controls = div()
            .debug_selector({
                let rid = dr.row_id.clone();
                move || format!("matrix-right-{rid}")
            })
            .w(px(RIGHT_ACTIONS_W))
            .flex_none()
            .flex()
            .items_center()
            .justify_end()
            .gap(px(8.))
            .child(
                div()
                    .id(SharedString::from(format!("matrix-mode-{}", dr.row_id)))
                    .debug_selector({
                        let rid = dr.row_id.clone();
                        move || format!("matrix-mode-{rid}")
                    })
                    .h(px(24.))
                    .px(px(8.))
                    .rounded(px(size::COMPACT_CONTROL_RADIUS))
                    .cursor_pointer()
                    .bg(if is_dynamic {
                        c(p.info_soft)
                    } else {
                        c(p.surface_container_high)
                    })
                    .hover(move |d| d.bg(mode_hover))
                    .flex()
                    .items_center()
                    .child(
                        text(
                            type_scale::CAPTION,
                            if is_dynamic { p.info } else { p.text_secondary },
                            load_mode_short_label(dr.load_mode),
                        )
                        .font_weight(weight(600)),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let batch: Vec<MatrixRow> = underlying_mode
                            .iter()
                            .cloned()
                            .map(|mut r| {
                                r.assignment.load_mode = next_mode;
                                r
                            })
                            .collect();
                        this.dispatch_row_mutation(None, batch, cx);
                    })),
            )
            .child(
                Switch::new(SharedString::from(format!("matrix-sw-{}", dr.row_id)))
                    .cursor_pointer()
                    .checked(dr.enabled)
                    .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                        let batch: Vec<MatrixRow> = underlying_enable
                            .iter()
                            .cloned()
                            .map(|mut r| {
                                r.assignment.enabled = *checked;
                                r
                            })
                            .collect();
                        this.dispatch_row_mutation(None, batch, cx);
                    })),
            )
            .child(
                div()
                    .debug_selector({
                        let rid = dr.row_id.clone();
                        move || format!("matrix-inspect-btn-{rid}")
                    })
                    .child(
                        Button::new(SharedString::from(format!("matrix-detail-{}", dr.row_id)))
                            .label("详情")
                            .ghost()
                            .compact()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.open_inspector(inspect_id_btn.clone(), cx);
                            })),
                    ),
            );

        div()
            .debug_selector({
                let rid = dr.row_id.clone();
                move || format!("matrix-row-{rid}")
            })
            .w_full()
            .px(px(GRID_ROW_CARD_PX))
            .py(px(10.))
            .rounded(px(size::CARD_RADIUS))
            .bg(if is_inspected {
                c(p.primary_container).opacity(0.55)
            } else {
                c(p.canvas)
            })
            .border_1()
            .border_color(if is_inspected {
                c(p.border_strong)
            } else {
                c(p.hairline)
            })
            .hover(move |d| d.bg(row_hover_bg))
            .flex()
            .items_center()
            .gap(px(12.))
            .child(left_info)
            .when(!columns.is_empty(), |d| d.child(cells_row))
            .child(right_controls)
    }
}
