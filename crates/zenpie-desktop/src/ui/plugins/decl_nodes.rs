//! `zenpie-decl 1.1` 只读 `DeclNode`（键值对、表格、进度条、图表、链接）渲染层（CPUI 即时模式）。

use cpui::Ui;
use zenpie_decl::DeclNode;

use super::inspector::PluginInspectorState;
use super::search::record_debug_bounds;
use crate::tokens::{Palette, type_scale};
use crate::ui::ShellView;
use crate::ui::components::{c, hairline_h, label, mask_account, mono_text, tonal_section, weight};

/// 只读 `DeclNode::Table` 最大直接展示行数，超出部分在底部汇总提示。
pub(super) const DECL_TABLE_ROW_LIMIT: usize = 40;
/// 只读表格首列固定宽度，其余列平分剩余宽度并支持两行换行。
const DECL_TABLE_FIRST_COL_W: f32 = 96.0;
/// 只读键值对左列固定宽度。
const DECL_KV_LABEL_COL_W: f32 = 108.0;

/// 只读 `DeclNode::KeyValue` 行：严格约束在 `520px` 抽屉宽度内自动多行折行，绝不横向溢出。
pub(super) fn render_decl_key_value_row(
    shell: &ShellView,
    ui: &mut Ui<'_>,
    p: &Palette,
    key_label: &str,
    value: &str,
) {
    let (_, row_resp) = ui
        .row()
        .w_fill()
        .items_start()
        .gap(12.0)
        .children_with_response(|ui| {
            ui.column().w(DECL_KV_LABEL_COL_W).children(|ui| {
                label(ui, type_scale::SUB, p.text_secondary, key_label);
            });
            let (_, val_resp) = ui.column().w_fill().children_with_response(|ui| {
                label(ui, type_scale::BODY, p.text_primary, value).w_fill();
            });
            record_debug_bounds(shell, "inspector-decl-kv-value", val_resp.rect());
        });
    record_debug_bounds(shell, "inspector-decl-kv-row", row_resp.rect());
}

impl PluginInspectorState {
    pub(super) fn render_decl_nodes_section(
        &mut self,
        shell: &ShellView,
        ui: &mut Ui<'_>,
        decl_nodes: &[DeclNode],
    ) {
        if decl_nodes.is_empty() {
            return;
        }
        let p = self.palette;
        tonal_section(ui, &p).p(14.0).gap(10.0).children(|ui| {
            self.render_decl_nodes_inline(shell, ui, decl_nodes, "decl-node-root");
        });
    }

    pub(super) fn render_decl_nodes_inline(
        &mut self,
        shell: &ShellView,
        ui: &mut Ui<'_>,
        decl_nodes: &[DeclNode],
        key_prefix: &str,
    ) {
        if decl_nodes.is_empty() {
            return;
        }
        let p = self.palette;
        let mut next_pending_link: Option<(String, String)> = None;
        let mut close_link = false;
        let mut copy_link_url: Option<String> = None;

        for (idx, node) in decl_nodes.iter().enumerate() {
            ui.key(format!("{key_prefix}-{idx}"), |ui| {
                if let Some(link) = self.render_decl_node(shell, ui, node) {
                    next_pending_link = Some(link);
                }
            });
        }

        if let Some((lbl, url)) = &self.pending_link {
            ui.column()
                .w_fill()
                .p(10.0)
                .rounded(8.0)
                .bg(c(p.surface_container_high))
                .gap(6.0)
                .children(|ui| {
                    label(
                        ui,
                        type_scale::SUB,
                        p.text_primary,
                        format!("外部链接核对（{lbl}）"),
                    );
                    mono_text(ui, p.text_secondary, url).w_fill();
                    ui.row().w_fill().justify_end().gap(6.0).children(|ui| {
                        if ui.button("关闭").ghost().clicked() {
                            close_link = true;
                        }
                        if ui.button("复制链接").outline().clicked() {
                            copy_link_url = Some(url.clone());
                        }
                    });
                });
        }

        if let Some(link) = next_pending_link {
            self.pending_link = Some(link);
        }
        if close_link {
            self.pending_link = None;
        }
        if let Some(url) = copy_link_url {
            ui.copy_text(&url);
            self.pending_link = None;
            self.notice = Some("已复制外部链接到剪贴板".into());
        }
    }

    fn render_decl_node(
        &self,
        shell: &ShellView,
        ui: &mut Ui<'_>,
        node: &DeclNode,
    ) -> Option<(String, String)> {
        let p = &self.palette;
        let mut opened_link = None;

        match node {
            DeclNode::Section { title, children } => {
                tonal_section(ui, p).p(14.0).gap(8.0).children(|ui| {
                    label(ui, type_scale::GROUP, p.text_primary, title);
                    for (idx, ch) in children.iter().enumerate() {
                        ui.key(format!("decl-sec-ch-{idx}"), |ui| {
                            if let Some(link) = self.render_decl_node(shell, ui, ch) {
                                opened_link = Some(link);
                            }
                        });
                    }
                });
            }
            DeclNode::KeyValue { label: k, value } => {
                let masked = mask_account(value, self.hide_accounts);
                render_decl_key_value_row(shell, ui, p, k, &masked);
            }
            DeclNode::Table { columns, rows } => {
                ui.column()
                    .w_fill()
                    .rounded(8.0)
                    .bg(c(p.surface_container_high))
                    .children(|ui| {
                        ui.row()
                            .w_fill()
                            .px(10.0)
                            .py(7.0)
                            .gap(10.0)
                            .items_start()
                            .children(|ui| {
                                for (ix, col) in columns.iter().enumerate() {
                                    if ix == 0 {
                                        ui.column().w(DECL_TABLE_FIRST_COL_W).children(|ui| {
                                            label(ui, type_scale::SUB, p.text_secondary, col)
                                                .font_weight(weight(600))
                                                .line_clamp(2);
                                        });
                                    } else {
                                        ui.column().w_fill().children(|ui| {
                                            label(ui, type_scale::SUB, p.text_secondary, col)
                                                .font_weight(weight(600))
                                                .line_clamp(2);
                                        });
                                    }
                                }
                            });
                        hairline_h(ui, p);

                        for (r_idx, row) in rows.iter().take(DECL_TABLE_ROW_LIMIT).enumerate() {
                            if r_idx > 0 {
                                hairline_h(ui, p);
                            }
                            let (_, row_resp) = ui.key(format!("decl-tbl-r-{r_idx}"), |ui| {
                                ui.row()
                                    .w_fill()
                                    .px(10.0)
                                    .py(6.0)
                                    .gap(10.0)
                                    .items_start()
                                    .children_with_response(|ui| {
                                        for (ix, value) in row.iter().enumerate() {
                                            if ix == 0 {
                                                ui.column().w(DECL_TABLE_FIRST_COL_W).children(
                                                    |ui| {
                                                        label(
                                                            ui,
                                                            type_scale::SUB,
                                                            p.text_primary,
                                                            value,
                                                        )
                                                        .line_clamp(2);
                                                    },
                                                );
                                            } else {
                                                ui.column().w_fill().children(|ui| {
                                                    label(
                                                        ui,
                                                        type_scale::SUB,
                                                        p.text_primary,
                                                        value,
                                                    )
                                                    .line_clamp(2);
                                                });
                                            }
                                        }
                                    })
                            });
                            record_debug_bounds(
                                shell,
                                format!("inspector-table-row-{r_idx}"),
                                row_resp.rect(),
                            );
                        }

                        let hidden = rows.len().saturating_sub(DECL_TABLE_ROW_LIMIT);
                        if hidden > 0 {
                            hairline_h(ui, p);
                            let (_, more_resp) = ui
                                .row()
                                .w_fill()
                                .px(10.0)
                                .py(6.0)
                                .children_with_response(|ui| {
                                    label(
                                        ui,
                                        type_scale::SUB,
                                        p.text_secondary,
                                        format!("还有 {hidden} 行未显示"),
                                    );
                                });
                            record_debug_bounds(shell, "inspector-table-more", more_resp.rect());
                        }
                    });
            }
            DeclNode::Meter {
                label: m_label,
                value,
            } => {
                let ratio = value.clamp(0.0, 1.0) as f32;
                let pct = (ratio * 100.0).round() as u32;
                let fill_w = (220.0_f32 * ratio).round();
                let bar_color = if ratio >= 0.95 {
                    p.error
                } else if ratio >= 0.80 {
                    p.warn
                } else {
                    p.accent
                };
                ui.column().w_fill().gap(5.0).children(|ui| {
                    ui.row()
                        .w_fill()
                        .items_center()
                        .justify_between()
                        .gap(8.0)
                        .children(|ui| {
                            label(ui, type_scale::SUB, p.text_secondary, m_label).w_fill();
                            label(ui, type_scale::SUB, p.text_primary, format!("{pct}%"));
                        });
                    ui.row()
                        .w(220.0)
                        .h(7.0)
                        .rounded_full()
                        .bg(c(p.surface_container_high))
                        .overflow_hidden()
                        .children(|ui| {
                            if fill_w > 0.0 {
                                ui.row().w(fill_w).h_fill().rounded_full().bg(c(bar_color));
                            }
                        });
                });
            }
            DeclNode::Chart { title, points } => {
                let max = points.iter().copied().fold(f64::MIN, f64::max).max(1.0);
                ui.column().w_fill().gap(6.0).children(|ui| {
                    label(ui, type_scale::SUB, p.text_secondary, title);
                    ui.row()
                        .w_fill()
                        .h(72.0)
                        .items_end()
                        .gap(4.0)
                        .children(|ui| {
                            for v in points.iter().take(48) {
                                let h = ((*v / max).clamp(0.05, 1.0) * 64.0) as f32;
                                ui.column().w_fill().h(h).rounded_t(3.0).bg(c(p.accent));
                            }
                        });
                });
            }
            DeclNode::Form { children } => {
                ui.column().w_fill().gap(8.0).children(|ui| {
                    for (idx, ch) in children.iter().enumerate() {
                        ui.key(format!("decl-form-ch-{idx}"), |ui| {
                            if let Some(link) = self.render_decl_node(shell, ui, ch) {
                                opened_link = Some(link);
                            }
                        });
                    }
                });
            }
            DeclNode::Link {
                label: l_label,
                url,
            } => {
                ui.row()
                    .w_fill()
                    .items_center()
                    .justify_between()
                    .gap(10.0)
                    .children(|ui| {
                        label(ui, type_scale::SUB, p.text_primary, l_label).w_fill();
                        if ui.button("查看链接").ghost().clicked() {
                            opened_link = Some((l_label.clone(), url.clone()));
                        }
                    });
            }
            DeclNode::Unknown | _ => {
                ui.column()
                    .w_fill()
                    .px(12.0)
                    .py(8.0)
                    .rounded(8.0)
                    .bg(c(p.surface_container_high))
                    .children(|ui| {
                        label(
                            ui,
                            type_scale::SUB,
                            p.text_secondary,
                            "此区域需更新桌面端后显示",
                        );
                    });
            }
        }
        opened_link
    }
}

#[cfg(test)]
mod tests {
    use super::{DECL_KV_LABEL_COL_W, DECL_TABLE_FIRST_COL_W, DECL_TABLE_ROW_LIMIT};

    #[core::prelude::v1::test]
    fn decl_table_and_kv_layout_constants_match_spec() {
        assert_eq!(DECL_TABLE_ROW_LIMIT, 40);
        assert_eq!(DECL_TABLE_FIRST_COL_W, 96.0);
        assert_eq!(DECL_KV_LABEL_COL_W, 108.0);
    }
}
