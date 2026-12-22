use crate::ui::components::ContainerDynExt;
use cpui::{Sizing, Ui};
use zenpie_decl::DeclNode;

use super::inspector::PluginInspectorState;
use crate::tokens::{Palette, type_scale};
use crate::ui::components::{c, hairline_h, label, mask_account, mono_text, tonal_section, weight};

pub(super) const DECL_TABLE_ROW_LIMIT: usize = 40;

const DECL_TABLE_COL_GAP: f32 = 10.0;

const DECL_KV_LABEL_FRAC: f32 = 0.27;

const DECL_KV_VALUE_FRAC: f32 = 1.0 - DECL_KV_LABEL_FRAC;

const DECL_KV_COL_GAP: f32 = 12.0;

fn cell_visual_units(text: &str) -> f32 {
    let mut units = 0.0_f32;
    for ch in text.trim().chars() {
        units += if ch.is_ascii() { 1.0 } else { 1.8 };
    }
    units
}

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

pub(super) fn render_decl_key_value_row(
    ui: &mut Ui<'_>,
    p: &Palette,
    key_label: &str,
    value: &str,
) {
    ui.row().w_fill().items_start().show(|ui| {
        ui.column()
            .w(Sizing::Percent(DECL_KV_LABEL_FRAC))
            .min_w(0.0)
            .pr(DECL_KV_COL_GAP)
            .show(|ui| {
                label(ui, type_scale::SUB, p.text_secondary, key_label).w_fill();
            });
        ui.column()
            .w(Sizing::Percent(DECL_KV_VALUE_FRAC))
            .min_w(0.0)
            .show(|ui| {
                label(ui, type_scale::BODY, p.text_primary, value)
                    .w_fill()
                    .selectable();
            });
    });
}

impl PluginInspectorState {
    pub(super) fn render_decl_nodes_section(&mut self, ui: &mut Ui<'_>, decl_nodes: &[DeclNode]) {
        if decl_nodes.is_empty() {
            return;
        }
        let p = self.palette;
        tonal_section(ui, &p).p(14.0).gap(10.0).show(|ui| {
            self.render_decl_nodes_inline(ui, decl_nodes, "decl-node-root");
        });
    }

    pub(super) fn render_decl_nodes_inline(
        &mut self,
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
                if let Some(link) = self.render_decl_node(ui, node) {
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
                .show(|ui| {
                    label(
                        ui,
                        type_scale::SUB,
                        p.text_primary,
                        format!("外部链接核对（{lbl}）"),
                    );
                    mono_text(ui, p.text_secondary, url).w_fill();
                    ui.row().w_fill().justify_end().gap(6.0).show(|ui| {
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

    fn render_decl_node(&self, ui: &mut Ui<'_>, node: &DeclNode) -> Option<(String, String)> {
        let p = &self.palette;
        let mut opened_link = None;

        match node {
            DeclNode::Section { title, children } => {
                tonal_section(ui, p).p(14.0).gap(8.0).show(|ui| {
                    label(ui, type_scale::GROUP, p.text_primary, title);
                    for (idx, ch) in children.iter().enumerate() {
                        ui.key(format!("decl-sec-ch-{idx}"), |ui| {
                            if let Some(link) = self.render_decl_node(ui, ch) {
                                opened_link = Some(link);
                            }
                        });
                    }
                });
            }
            DeclNode::KeyValue { label: k, value } => {
                let masked = mask_account(value, self.hide_accounts);
                render_decl_key_value_row(ui, p, k, &masked);
            }
            DeclNode::Table { columns, rows } => {
                let col_fracs = compute_table_column_fractions(columns, rows);
                let col_count = col_fracs.len();
                ui.column()
                    .w_fill()
                    .rounded(8.0)
                    .bg(c(p.surface_container_high))
                    .show(|ui| {
                        ui.row().w_fill().px(10.0).py(7.0).items_start().show(|ui| {
                            for (ix, &frac) in col_fracs.iter().enumerate() {
                                let col_title = columns.get(ix).map_or("", String::as_str);
                                let pad_r = if ix + 1 < col_count {
                                    DECL_TABLE_COL_GAP
                                } else {
                                    0.0
                                };
                                ui.column()
                                    .w(Sizing::Percent(frac))
                                    .min_w(0.0)
                                    .pr(pad_r)
                                    .show(|ui| {
                                        label(ui, type_scale::SUB, p.text_secondary, col_title)
                                            .font_weight(weight(600))
                                            .w_fill();
                                    });
                            }
                        });
                        hairline_h(ui, p);

                        for (r_idx, row) in rows.iter().take(DECL_TABLE_ROW_LIMIT).enumerate() {
                            if r_idx > 0 {
                                hairline_h(ui, p);
                            }
                            ui.key(format!("decl-tbl-r-{r_idx}"), |ui| {
                                ui.row().w_fill().px(10.0).py(6.0).items_start().show(|ui| {
                                    for (ix, &frac) in col_fracs.iter().enumerate() {
                                        let value = row.get(ix).map_or("", String::as_str);
                                        let pad_r = if ix + 1 < col_count {
                                            DECL_TABLE_COL_GAP
                                        } else {
                                            0.0
                                        };
                                        ui.column()
                                            .w(Sizing::Percent(frac))
                                            .min_w(0.0)
                                            .pr(pad_r)
                                            .show(|ui| {
                                                label(ui, type_scale::SUB, p.text_primary, value)
                                                    .w_fill()
                                                    .selectable();
                                            });
                                    }
                                });
                            });
                        }

                        let hidden = rows.len().saturating_sub(DECL_TABLE_ROW_LIMIT);
                        if hidden > 0 {
                            hairline_h(ui, p);
                            ui.row().w_fill().px(10.0).py(6.0).show(|ui| {
                                label(
                                    ui,
                                    type_scale::SUB,
                                    p.text_secondary,
                                    format!("还有 {hidden} 行未显示"),
                                );
                            });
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
                ui.column().w_fill().gap(5.0).show(|ui| {
                    ui.row().w_fill().items_center().show(|ui| {
                        ui.column()
                            .w(Sizing::Percent(0.84))
                            .min_w(0.0)
                            .pr(8.0)
                            .show(|ui| {
                                label(ui, type_scale::SUB, p.text_secondary, m_label).w_fill();
                            });
                        ui.column()
                            .w(Sizing::Percent(0.16))
                            .min_w(0.0)
                            .items_end()
                            .show(|ui| {
                                label(ui, type_scale::SUB, p.text_primary, format!("{pct}%"));
                            });
                    });
                    ui.row()
                        .w(220.0)
                        .h(7.0)
                        .rounded_full()
                        .bg(c(p.surface_container_high))
                        .overflow_hidden()
                        .show(|ui| {
                            if fill_w > 0.0 {
                                ui.row().w(fill_w).h_fill().rounded_full().bg(c(bar_color));
                            }
                        });
                });
            }
            DeclNode::Chart { title, points } => {
                let max = points.iter().copied().fold(f64::MIN, f64::max).max(1.0);
                ui.column().w_fill().gap(6.0).show(|ui| {
                    label(ui, type_scale::SUB, p.text_secondary, title);
                    ui.row().w_fill().h(72.0).items_end().gap(4.0).show(|ui| {
                        for v in points.iter().take(48) {
                            let h = ((*v / max).clamp(0.05, 1.0) * 64.0) as f32;
                            ui.column().w_fill().h(h).rounded_t(3.0).bg(c(p.accent));
                        }
                    });
                });
            }
            DeclNode::Form { children } => {
                ui.column().w_fill().gap(8.0).show(|ui| {
                    for (idx, ch) in children.iter().enumerate() {
                        ui.key(format!("decl-form-ch-{idx}"), |ui| {
                            if let Some(link) = self.render_decl_node(ui, ch) {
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
                    .show(|ui| {
                        ui.column().w_fill().min_w(0.0).show(|ui| {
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
                    .show(|ui| {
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
    use crate::tokens::{LIGHT, MAX_TEXT_SCALE, ThemeMode};
    use crate::ui::ShellView;
    use crate::ui::components::ContainerDynExt;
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

            ui.column().w(472.0).gap(12.0).show(|ui| {
                let (_, s_resp) = ui.column().w_fill().show_with_response(|ui| {
                    let _ = self.inspector.render_decl_node(ui, &self.short_table);
                });
                self.short_rect = Some(s_resp.rect());

                let (_, l_resp) = ui.column().w_fill().show_with_response(|ui| {
                    let _ = self.inspector.render_decl_node(ui, &self.long_table);
                });
                self.long_rect = Some(l_resp.rect());

                let (_, k_resp) = ui.column().w_fill().show_with_response(|ui| {
                    let _ = self.inspector.render_decl_node(ui, &self.long_kv);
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
}
