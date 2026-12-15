//! `zenpie-decl 1.1` 只读 `DeclNode`（键值对、表格、进度条、图表、链接）渲染层（CPUI 即时模式）。

use cpui::{Sizing, Ui};
use zenpie_decl::DeclNode;

use super::inspector::PluginInspectorState;
use super::search::{record_debug_bounds, record_debug_bounds_lazy};
use crate::tokens::{Palette, type_scale};
use crate::ui::ShellView;
use crate::ui::components::{c, hairline_h, label, mask_account, mono_text, tonal_section, weight};

/// 只读 `DeclNode::Table` 最大直接展示行数，超出部分在底部汇总提示。
pub(super) const DECL_TABLE_ROW_LIMIT: usize = 40;
/// 只读表格相邻列之间的右内边距间距（逻辑像素）。
const DECL_TABLE_COL_GAP: f32 = 10.0;
/// 只读键值对左列占比（与 `520px` 抽屉内 ~`116px` 视觉宽度一致，且严格约束右列绝不溢出）。
const DECL_KV_LABEL_FRAC: f32 = 0.27;
/// 只读键值对右列占比。
const DECL_KV_VALUE_FRAC: f32 = 1.0 - DECL_KV_LABEL_FRAC;
/// 只读键值对两列之间的右内边距间距。
const DECL_KV_COL_GAP: f32 = 12.0;

fn cell_visual_units(text: &str) -> f32 {
    let mut units = 0.0_f32;
    for ch in text.trim().chars() {
        units += if ch.is_ascii() { 1.0 } else { 1.8 };
    }
    units
}

/// 根据表头与可见行内容计算各列的稳定百分比宽度（总和恒为 `1.0`）。
///
/// 使用 `Sizing::Percent` 而非 `w_fill()`（`Sizing::Grow`）确保超长无空格字符串
/// （如长邮箱/路径/哈希）不会撑大 `min_content` 挤出右侧列，同时保持表头与全部数据行严格垂直对齐。
pub(super) fn compute_table_column_fractions(columns: &[String], rows: &[Vec<String>]) -> Vec<f32> {
    let visible_rows = &rows[..rows.len().min(DECL_TABLE_ROW_LIMIT)];
    let col_count = columns
        .len()
        .max(visible_rows.iter().map(Vec::len).max().unwrap_or(0));
    if col_count == 0 {
        return Vec::new();
    }
    if col_count == 1 {
        return vec![1.0];
    }

    let mut weights = Vec::with_capacity(col_count);
    let mut cell_units = Vec::with_capacity(visible_rows.len());
    for ix in 0..col_count {
        let header_u = columns
            .get(ix)
            .map_or(0.0, |s| cell_visual_units(s))
            .min(28.0);
        cell_units.clear();
        for row in visible_rows {
            if let Some(cell) = row.get(ix) {
                let u = cell_visual_units(cell);
                if u > 0.0 {
                    cell_units.push(u.min(72.0));
                }
            }
        }
        let body_u = if cell_units.is_empty() {
            header_u
        } else {
            cell_units.sort_by(f32::total_cmp);
            let p75_idx = (cell_units.len() * 3 / 4).min(cell_units.len() - 1);
            let p75 = cell_units[p75_idx];
            let max_u = *cell_units.last().unwrap_or(&p75);
            (p75 * 0.65 + max_u * 0.35).min(64.0)
        };
        let eff = header_u.max(body_u).max(5.0);
        weights.push(eff.powf(0.65));
    }

    let total: f32 = weights.iter().sum::<f32>().max(f32::EPSILON);
    let mut fracs: Vec<f32> = weights.into_iter().map(|w| w / total).collect();

    // Clamp every column to a readable floor so short columns (e.g. "类别", "次数") never collapse,
    // redistributing the delta proportionally across wider columns.
    let min_frac = (0.13_f32).min(0.85 / col_count as f32);
    for _ in 0..4 {
        let mut deficit = 0.0_f32;
        let mut slack_sum = 0.0_f32;
        for f in &mut fracs {
            if *f < min_frac {
                deficit += min_frac - *f;
                *f = min_frac;
            } else {
                slack_sum += *f - min_frac;
            }
        }
        if deficit <= 1e-5 || slack_sum <= 1e-5 {
            break;
        }
        for f in &mut fracs {
            if *f > min_frac {
                let take = deficit * ((*f - min_frac) / slack_sum);
                *f = (*f - take).max(min_frac);
            }
        }
    }

    let sum: f32 = fracs.iter().sum::<f32>().max(f32::EPSILON);
    for f in &mut fracs {
        *f /= sum;
    }
    if let Some((last, head)) = fracs.split_last_mut() {
        let head_sum: f32 = head.iter().sum();
        *last = (1.0 - head_sum).max(0.0);
    }
    fracs
}

/// 只读 `DeclNode::KeyValue` 行：严格约束在 `520px` 抽屉宽度内自动多行折行（含超长无空格串），绝不横向溢出。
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
        .children_with_response(|ui| {
            ui.column()
                .w(Sizing::Percent(DECL_KV_LABEL_FRAC))
                .min_w(0.0)
                .pr(DECL_KV_COL_GAP)
                .children(|ui| {
                    label(ui, type_scale::SUB, p.text_secondary, key_label).w_fill();
                });
            let (_, val_resp) = ui
                .column()
                .w(Sizing::Percent(DECL_KV_VALUE_FRAC))
                .min_w(0.0)
                .children_with_response(|ui| {
                    label(ui, type_scale::BODY, p.text_primary, value)
                        .w_fill()
                        .selectable();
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
                let col_fracs = compute_table_column_fractions(columns, rows);
                let col_count = col_fracs.len();
                ui.column()
                    .w_fill()
                    .rounded(8.0)
                    .bg(c(p.surface_container_high))
                    .children(|ui| {
                        let (_, hdr_resp) = ui
                            .row()
                            .w_fill()
                            .px(10.0)
                            .py(7.0)
                            .items_start()
                            .children_with_response(|ui| {
                                for (ix, &frac) in col_fracs.iter().enumerate() {
                                    let col_title = columns.get(ix).map_or("", String::as_str);
                                    let pad_r = if ix + 1 < col_count {
                                        DECL_TABLE_COL_GAP
                                    } else {
                                        0.0
                                    };
                                    let (_, cell_resp) = ui
                                        .column()
                                        .w(Sizing::Percent(frac))
                                        .min_w(0.0)
                                        .pr(pad_r)
                                        .children_with_response(|ui| {
                                            label(ui, type_scale::SUB, p.text_secondary, col_title)
                                                .font_weight(weight(600))
                                                .w_fill();
                                        });
                                    record_debug_bounds_lazy(
                                        shell,
                                        || format!("inspector-table-hdr-c-{ix}"),
                                        cell_resp.rect(),
                                    );
                                }
                            });
                        record_debug_bounds(shell, "inspector-table-hdr", hdr_resp.rect());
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
                                    .items_start()
                                    .children_with_response(|ui| {
                                        for (ix, &frac) in col_fracs.iter().enumerate() {
                                            let value = row.get(ix).map_or("", String::as_str);
                                            let pad_r = if ix + 1 < col_count {
                                                DECL_TABLE_COL_GAP
                                            } else {
                                                0.0
                                            };
                                            let (_, cell_resp) = ui
                                                .column()
                                                .w(Sizing::Percent(frac))
                                                .min_w(0.0)
                                                .pr(pad_r)
                                                .children_with_response(|ui| {
                                                    label(
                                                        ui,
                                                        type_scale::SUB,
                                                        p.text_primary,
                                                        value,
                                                    )
                                                    .w_fill()
                                                    .selectable();
                                                });
                                            record_debug_bounds_lazy(
                                                shell,
                                                || format!("inspector-table-r{r_idx}-c{ix}"),
                                                cell_resp.rect(),
                                            );
                                        }
                                    })
                            });
                            record_debug_bounds_lazy(
                                shell,
                                || format!("inspector-table-row-{r_idx}"),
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
                    ui.row().w_fill().items_center().children(|ui| {
                        ui.column()
                            .w(Sizing::Percent(0.84))
                            .min_w(0.0)
                            .pr(8.0)
                            .children(|ui| {
                                label(ui, type_scale::SUB, p.text_secondary, m_label).w_fill();
                            });
                        ui.column()
                            .w(Sizing::Percent(0.16))
                            .min_w(0.0)
                            .items_end()
                            .children(|ui| {
                                label(ui, type_scale::SUB, p.text_primary, format!("{pct}%"));
                            });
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
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(10.0)
                    .children(|ui| {
                        ui.column().w_fill().min_w(0.0).children(|ui| {
                            label(ui, type_scale::SUB, p.text_primary, l_label).w_fill();
                        });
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
    use cpui::{App, Context, Offscreen, Rect, Theme};
    use tokio::sync::mpsc::unbounded_channel;
    use zenpie_decl::DeclNode;

    use super::{
        DECL_KV_LABEL_FRAC, DECL_KV_VALUE_FRAC, DECL_TABLE_ROW_LIMIT, PluginInspectorState,
        compute_table_column_fractions,
    };
    use crate::plugins::{InstalledPluginRow, PluginHost};
    use crate::shell::PageId;
    use crate::tokens::{DARK, LIGHT, MAX_TEXT_SCALE, ThemeMode};
    use crate::ui::ShellView;
    use crate::ui::theme_sync::apply_theme_to_ui;

    #[core::prelude::v1::test]
    fn decl_table_and_kv_layout_constants_match_spec() {
        assert_eq!(DECL_TABLE_ROW_LIMIT, 40);
        assert!((DECL_KV_LABEL_FRAC + DECL_KV_VALUE_FRAC - 1.0).abs() < 1e-6);
        let fracs = compute_table_column_fractions(
            &[
                "类别".into(),
                "原始内容 → 脱敏替换值".into(),
                "次数".into(),
                "最近时间".into(),
            ],
            &[vec![
                "邮箱".into(),
                "22653841+MCapricorns@users.noreply.github.com → {{EMAIL_s7t613xo}}".into(),
                "56".into(),
                "2026-12-15 00:55:35 UTC".into(),
            ]],
        );
        assert_eq!(fracs.len(), 4);
        assert!((fracs.iter().sum::<f32>() - 1.0).abs() < 1e-5);
        assert!(fracs[1] > fracs[0] && fracs[1] > fracs[2] && fracs[1] > fracs[3]);
    }

    struct DeclNodeScaleHarness {
        shell: ShellView,
        inspector: PluginInspectorState,
        short_table: DeclNode,
        long_table: DeclNode,
        long_kv: DeclNode,
        short_rect: Option<Rect>,
        long_rect: Option<Rect>,
        kv_rect: Option<Rect>,
    }

    impl App for DeclNodeScaleHarness {
        fn ui(&mut self, ui: &mut cpui::Ui<'_>) {
            apply_theme_to_ui(
                ui,
                self.shell.theme_preset,
                self.shell.appearance_mode,
                self.shell.accent,
                MAX_TEXT_SCALE,
                true,
            );
            // 520px inspector drawer minus 24px horizontal padding on each side = 472px content width.
            ui.column().w(472.0).gap(12.0).children(|ui| {
                let (_, s_resp) = ui.column().w_fill().children_with_response(|ui| {
                    let _ = self
                        .inspector
                        .render_decl_node(&self.shell, ui, &self.short_table);
                });
                self.short_rect = Some(s_resp.rect());

                let (_, l_resp) = ui.column().w_fill().children_with_response(|ui| {
                    let _ = self
                        .inspector
                        .render_decl_node(&self.shell, ui, &self.long_table);
                });
                self.long_rect = Some(l_resp.rect());

                let (_, k_resp) = ui.column().w_fill().children_with_response(|ui| {
                    let _ = self
                        .inspector
                        .render_decl_node(&self.shell, ui, &self.long_kv);
                });
                self.kv_rect = Some(k_resp.rect());
            });
        }
    }

    #[core::prelude::v1::test]
    fn decl_table_and_kv_wrap_cleanly_without_overflow_at_max_text_scale() {
        let (tx, _rx) = unbounded_channel();
        let row = InstalledPluginRow {
            id: "middleware-redact".into(),
            name: "隐私脱敏".into(),
            version: "0.0.7".into(),
            kind: "wasm".into(),
            host: PluginHost::Gateway,
            slots: vec!["middleware".into()],
            enabled: true,
            active: true,
            can_rollback: false,
            pinned: false,
            state_label: "运行中".into(),
            source: "official".into(),
            update: None,
            pending_reasons: Vec::new(),
            sha256: None,
            capabilities: serde_json::Value::Null,
        };
        let mut shell = ShellView::new(PageId::Plugins, ThemeMode::Light, false);
        shell.text_scale = MAX_TEXT_SCALE;

        let mut harness = DeclNodeScaleHarness {
            shell,
            inspector: PluginInspectorState::new(LIGHT, false, tx, row, "隐私脱敏详情".into()),
            short_table: DeclNode::Table {
                columns: vec![
                    "类别".into(),
                    "原始内容 → 脱敏替换值".into(),
                    "次数".into(),
                    "最近时间".into(),
                ],
                rows: vec![vec![
                    "路径".into(),
                    "a → b".into(),
                    "1".into(),
                    "刚刚".into(),
                ]],
            },
            long_table: DeclNode::Table {
                columns: vec![
                    "类别".into(),
                    "原始内容 → 脱敏替换值".into(),
                    "次数".into(),
                    "最近时间".into(),
                ],
                rows: vec![vec![
                    "用户目录与环境变量脱敏".into(),
                    "C:\\Users\\administrator\\AppData\\Local\\zenpie → C:\\Users\\xadfashk\\AppData\\Local\\zenpie（跨轮次自动还原）".into(),
                    "128".into(),
                    "2026-12-14 16:45:00".into(),
                ]],
            },
            long_kv: DeclNode::KeyValue {
                label: "全局规则同步路径".into(),
                value: "C:\\Users\\administrator\\.config\\zenpie\\global-rules\\AGENTS.md".into(),
            },
            short_rect: None,
            long_rect: None,
            kv_rect: None,
        };

        let mut off = Offscreen::new(520.0, 720.0, 1.0).expect("offscreen");
        let mut ctx = Context::new(Theme::light());
        ctx.frame(&mut off, &mut harness);
        ctx.frame(&mut off, &mut harness);

        let short_rect = harness.short_rect.expect("short table rect");
        let long_rect = harness.long_rect.expect("long table rect");
        let kv_rect = harness.kv_rect.expect("kv rect");

        assert!(
            short_rect.w <= 472.5 && long_rect.w <= 472.5 && kv_rect.w <= 472.5,
            "DeclNode table and key-value must stay strictly within 472px drawer body at 1.25 scale (short={short_rect:?}, long={long_rect:?}, kv={kv_rect:?})"
        );
        assert!(
            long_rect.h > short_rect.h + 18.0,
            "Multi-line replacement pair must wrap vertically without 2-line clamp truncation (short_h={}, long_h={})",
            short_rect.h,
            long_rect.h
        );
    }

    #[core::prelude::v1::test]
    fn decl_table_unbroken_long_token_never_overflows_or_misaligns_columns() {
        let (tx, _rx) = unbounded_channel();
        let row = InstalledPluginRow {
            id: "middleware-redact".into(),
            name: "隐私脱敏".into(),
            version: "0.0.7".into(),
            kind: "wasm".into(),
            host: PluginHost::Gateway,
            slots: vec!["middleware".into()],
            enabled: true,
            active: true,
            can_rollback: false,
            pinned: false,
            state_label: "运行中".into(),
            source: "official".into(),
            update: None,
            pending_reasons: Vec::new(),
            sha256: None,
            capabilities: serde_json::Value::Null,
        };
        let shell = ShellView::new(PageId::Plugins, ThemeMode::Dark, false);
        super::super::search::clear_debug_bounds(&shell);

        let redact_section = DeclNode::Section {
            title: "最近脱敏替换明细".into(),
            children: vec![DeclNode::Table {
                columns: vec![
                    "类别".into(),
                    "原始内容 → 脱敏替换值".into(),
                    "次数".into(),
                    "最近时间".into(),
                ],
                rows: vec![
                    vec![
                        "用户名".into(),
                        r"C:\Users\szw → C:\Users\xltjyi".into(),
                        "47317".into(),
                        "2026-12-15 00:55:35 UTC".into(),
                    ],
                    vec![
                        "IP".into(),
                        "14.44.17.14 → {{IP_0wu987rz}}".into(),
                        "197".into(),
                        "2026-12-15 00:55:35 UTC".into(),
                    ],
                    vec![
                        "邮箱".into(),
                        "thisbelove@me.com → {{EMAIL_gwz9fx7p}}".into(),
                        "6653".into(),
                        "2026-12-15 00:55:35 UTC".into(),
                    ],
                    vec![
                        "邮箱".into(),
                        "22653841+MCapricorns@users.noreply.github.com → {{EMAIL_s7t613xo}}".into(),
                        "56".into(),
                        "2026-12-15 00:55:35 UTC".into(),
                    ],
                    vec![
                        "密钥".into(),
                        "sk-proj-abcdefghijklmnopqrstuvwxyz0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ → {{SECRET_99x8a}}".into(),
                        "12".into(),
                        "2026-12-15 00:55:35 UTC".into(),
                    ],
                ],
            }],
        };

        struct TableHarness {
            shell: ShellView,
            inspector: PluginInspectorState,
            node: DeclNode,
            container_rect: Option<Rect>,
        }

        impl App for TableHarness {
            fn ui(&mut self, ui: &mut cpui::Ui<'_>) {
                apply_theme_to_ui(
                    ui,
                    self.shell.theme_preset,
                    self.shell.appearance_mode,
                    self.shell.accent,
                    1.0,
                    true,
                );
                let p = DARK;
                ui.column()
                    .fill()
                    .bg(crate::ui::components::c(p.canvas))
                    .p(20.0)
                    .children(|ui| {
                        // 520px inspector drawer minus 20px padding each side = 480px.
                        let (_, resp) = ui.column().w(480.0).children_with_response(|ui| {
                            let _ = self.inspector.render_decl_node(&self.shell, ui, &self.node);
                        });
                        self.container_rect = Some(resp.rect());
                    });
            }
        }

        let mut harness = TableHarness {
            shell,
            inspector: PluginInspectorState::new(DARK, false, tx, row, "隐私脱敏详情".into()),
            node: redact_section,
            container_rect: None,
        };

        let fonts = crate::ui::build_font_set(None, None);
        let mut off = Offscreen::with_fonts(520.0, 560.0, 2.0, &fonts).expect("offscreen");
        let mut ctx = Context::new(Theme::dark());
        ctx.set_locale(cpui::Locale::zh_cn());
        ctx.frame(&mut off, &mut harness);
        ctx.frame(&mut off, &mut harness);

        if let Some(dump_dir) = std::env::var_os("ZENPIE_DUMP_DECL_TABLE_DIR") {
            let snap = off.snapshot();
            let mut rgba = Vec::with_capacity(snap.pixels.len() * 4);
            for &px in &snap.pixels {
                rgba.extend_from_slice(&[(px >> 16) as u8, (px >> 8) as u8, px as u8, 0xFF]);
            }
            let bmp = cpui::Bitmap::from_rgba(snap.width, snap.height, rgba).expect("bitmap");
            let png = cpui::ClipboardImage::from_bitmap(&bmp)
                .expect("png encode")
                .into_png();
            let out_dir = std::path::PathBuf::from(dump_dir);
            std::fs::create_dir_all(&out_dir).expect("create dump dir");
            std::fs::write(out_dir.join("decl_table_fixed.png"), png).expect("write png");
        }

        let container = harness.container_rect.expect("container rect");
        let bounds = super::super::search::read_plugins_ui(
            &harness.shell,
            std::collections::BTreeMap::new(),
            |st| st.debug_bounds.clone(),
        );
        let hdr = *bounds.get("inspector-table-hdr").expect("header rect");
        assert!(
            hdr.h > 10.0,
            "table header must have positive rendered height: hdr={hdr:?}"
        );
        assert!(
            hdr.right() <= container.right() + 0.5,
            "table header must stay within container: hdr={hdr:?}, container={container:?}"
        );

        let hdr_cols: Vec<Rect> = (0..4)
            .map(|c_idx| {
                *bounds
                    .get(&format!("inspector-table-hdr-c-{c_idx}"))
                    .expect("header col rect")
            })
            .collect();

        for r_idx in 0..5 {
            let row_rect = *bounds
                .get(&format!("inspector-table-row-{r_idx}"))
                .expect("row rect");
            assert!(
                row_rect.h > 10.0,
                "row {r_idx} must have positive rendered height: row={row_rect:?}"
            );
            assert!(
                row_rect.right() <= container.right() + 0.5,
                "row {r_idx} overflowed container: row={row_rect:?}, container={container:?}"
            );
            for (c_idx, hdr_col) in hdr_cols.iter().enumerate() {
                let cell = *bounds
                    .get(&format!("inspector-table-r{r_idx}-c{c_idx}"))
                    .expect("cell rect");
                assert!(
                    cell.h > 10.0,
                    "row {r_idx} col {c_idx} must have positive height: cell={cell:?}"
                );
                assert!(
                    cell.right() <= row_rect.right() + 0.5,
                    "row {r_idx} col {c_idx} overflowed row: cell={cell:?}, row={row_rect:?}"
                );
                assert!(
                    (cell.x - hdr_col.x).abs() <= 0.5 && (cell.w - hdr_col.w).abs() <= 0.5,
                    "row {r_idx} col {c_idx} misaligned with header: cell={cell:?}, hdr={hdr_col:?}"
                );
            }
        }
        let email_row = *bounds.get("inspector-table-row-3").expect("email row");
        assert!(
            email_row.h > hdr.h + 12.0,
            "long unbroken GitHub noreply email must wrap onto multiple lines inside col 2: email_row={email_row:?}, hdr={hdr:?}"
        );
    }
}
