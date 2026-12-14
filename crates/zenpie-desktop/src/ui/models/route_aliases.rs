//! Inline 2-input `+ 添加别名` model alias table (strictly aligned at `200px` key column)
//! and folded auto-synced routes (`已自动同步的模型路线`) for `RouteEditorState`.

use cpui::Ui;
use cpui_icons::IconName;
use tokio::sync::mpsc::UnboundedSender;
use zenpie_api::RouterRouteDto;

use super::route_editor::{PAGE_SIZE, RouteEditorSnapshot, RouteEditorState};
use crate::session::Command;
use crate::tokens::{Palette, size, type_scale};
use crate::ui::components::{
    c, hairline_h, info_pill, label, mono_text, pointer_on_hover, section_heading,
    state_layer_hover, tonal_section, weight,
};
use crate::ui::key_sheet::sheet_error_box;

/// Strict key column width shared between alias composer input and every saved alias row.
pub(in crate::ui) const ALIAS_KEY_COL_W: f32 = 200.0;
/// Strict right-aligned action column width shared between alias composer and saved rows.
pub(in crate::ui) const ALIAS_ROW_ACTIONS_W: f32 = 132.0;

impl RouteEditorState {
    pub(super) fn render_aliases_section(
        &mut self,
        ui: &mut Ui<'_>,
        p: &Palette,
        tx: &UnboundedSender<Command>,
        snap: &RouteEditorSnapshot,
        (custom_routes, auto_routes): (&[&RouterRouteDto], &[&RouterRouteDto]),
        read_only: bool,
    ) {
        let hover_bg = state_layer_hover(p, false);
        let mut quick_targets: Vec<String> = custom_routes
            .iter()
            .take(5)
            .map(|r| r.name.clone())
            .collect();
        if quick_targets.is_empty() {
            quick_targets.extend(auto_routes.iter().take(4).map(|r| r.name.clone()));
        }

        let is_editing_alias = self.editing_alias_original.is_some();
        let is_validating_alias = self.is_validating_alias();
        let mut save_clicked = false;
        let mut cancel_edit = false;
        let mut fill_target: Option<String> = None;
        let mut edit_row: Option<(String, String)> = None;
        let mut delete_key: Option<String> = None;

        ui.column().w_fill().gap(8.0).children(|ui| {
            section_heading(
                ui,
                p,
                IconName::Terminal,
                format!(
                    "{}（{}）",
                    snap.router_schema.edit_alias_title,
                    snap.router_cfg.aliases.len()
                ),
                |_| {},
            );

            tonal_section(ui, p).children(|ui| {
                if !read_only {
                    // Top inline composer row (`200px` key + arrow + flex target + `132px` actions)
                    ui.column()
                        .w_fill()
                        .p(14.0)
                        .gap(8.0)
                        .bg(c(p.surface_container_low))
                        .children(|ui| {
                            if let Some(err) = &self.alias_error {
                                sheet_error_box(ui, p, err);
                            }

                            ui.row().w_fill().items_center().gap(8.0).children(|ui| {
                                ui.row().w(ALIAS_KEY_COL_W).children(|ui| {
                                    label(
                                        ui,
                                        type_scale::CAPTION,
                                        p.text_secondary,
                                        &snap.router_schema.alias_key_label,
                                    );
                                });
                                label(ui, type_scale::CAPTION, p.text_tertiary, " ");
                                ui.row().w_fill().min_w(180.0).children(|ui| {
                                    label(
                                        ui,
                                        type_scale::CAPTION,
                                        p.text_secondary,
                                        &snap.router_schema.alias_target_label,
                                    );
                                });
                                ui.row().w(ALIAS_ROW_ACTIONS_W);
                            });

                            ui.row().w_fill().items_center().gap(8.0).children(|ui| {
                                ui.row().w(ALIAS_KEY_COL_W).children(|ui| {
                                    let k_resp = ui
                                        .text_input(&mut self.alias_key_text)
                                        .placeholder(&snap.router_schema.alias_key_placeholder)
                                        .w_fill();
                                    if k_resp.submitted() && !is_validating_alias {
                                        save_clicked = true;
                                    }
                                });
                                label(ui, type_scale::BODY, p.text_tertiary, "→");
                                ui.row().w_fill().min_w(180.0).children(|ui| {
                                    let t_resp = ui
                                        .text_input(&mut self.alias_target_text)
                                        .placeholder(&snap.router_schema.alias_target_placeholder)
                                        .w_fill();
                                    if t_resp.submitted() && !is_validating_alias {
                                        save_clicked = true;
                                    }
                                });
                                ui.row()
                                    .min_w(ALIAS_ROW_ACTIONS_W)
                                    .items_center()
                                    .justify_end()
                                    .gap(4.0)
                                    .children(|ui| {
                                        if is_editing_alias
                                            && ui
                                                .button("取消")
                                                .ghost()
                                                .disabled(is_validating_alias)
                                                .clicked()
                                        {
                                            cancel_edit = true;
                                        }
                                        if ui
                                            .button(if is_validating_alias {
                                                "校验中…"
                                            } else if is_editing_alias {
                                                "保存别名"
                                            } else {
                                                "+ 添加别名"
                                            })
                                            .outline()
                                            .disabled(is_validating_alias)
                                            .clicked()
                                        {
                                            save_clicked = true;
                                        }
                                    });
                            });

                            if !quick_targets.is_empty() {
                                ui.row()
                                    .w_fill()
                                    .items_center()
                                    .flex_wrap()
                                    .gap(5.0)
                                    .children(|ui| {
                                        label(
                                            ui,
                                            type_scale::CAPTION,
                                            p.text_tertiary,
                                            "点击填入目标：",
                                        );
                                        for qt in &quick_targets {
                                            let (_, resp) = ui
                                                .row()
                                                .px(8.0)
                                                .py(2.0)
                                                .rounded(size::COMPACT_CONTROL_RADIUS)
                                                .bg(c(p.surface_container_high))
                                                .hover(|h| h.bg(hover_bg))
                                                .children_with_response(|ui| {
                                                    mono_text(ui, p.text_secondary, qt);
                                                });
                                            pointer_on_hover(ui, &resp);
                                            if resp.clicked() {
                                                fill_target = Some(qt.clone());
                                            }
                                        }
                                    });
                            }
                        });
                } else if snap.router_cfg.aliases.is_empty() {
                    ui.row().w_fill().p(14.0).children(|ui| {
                        label(
                            ui,
                            type_scale::SUB,
                            p.text_secondary,
                            "安装并启用智能路由核心组件后可添加模型简称与别名。",
                        );
                    });
                }

                // Saved alias rows strictly matching the `200px` key + `132px` action columns
                for (row_idx, (alias_k, alias_v)) in snap.router_cfg.aliases.iter().enumerate() {
                    if !read_only || row_idx > 0 {
                        hairline_h(ui, p);
                    }
                    ui.key(alias_k, |ui| {
                        ui.row()
                            .w_fill()
                            .px(14.0)
                            .py(10.0)
                            .hover(|h| h.bg(hover_bg))
                            .items_center()
                            .gap(8.0)
                            .children(|ui| {
                                ui.row()
                                    .w(ALIAS_KEY_COL_W)
                                    .overflow_hidden()
                                    .children(|ui| {
                                        mono_text(ui, p.text_primary, alias_k)
                                            .font_weight(weight(600))
                                            .truncate();
                                    });
                                label(ui, type_scale::SUB, p.text_tertiary, "→");
                                ui.row().w_fill().overflow_hidden().children(|ui| {
                                    mono_text(ui, p.accent_text(), alias_v).truncate();
                                });
                                if !read_only {
                                    ui.row()
                                        .min_w(ALIAS_ROW_ACTIONS_W)
                                        .items_center()
                                        .justify_end()
                                        .gap(4.0)
                                        .children(|ui| {
                                            if ui.button("修改").ghost().clicked() {
                                                edit_row = Some((alias_k.clone(), alias_v.clone()));
                                            }
                                            if ui.button("删除").danger().ghost().clicked() {
                                                delete_key = Some(alias_k.clone());
                                            }
                                        });
                                }
                            });
                    });
                }
            });
        });

        if !read_only {
            if cancel_edit {
                self.editing_alias_original = None;
                self.alias_error = None;
                self.alias_key_text.clear();
                self.alias_target_text.clear();
            } else if save_clicked {
                self.save_alias(tx, snap);
            }
            if let Some(qt) = fill_target {
                self.alias_target_text = qt;
            }
            if let Some((k, v)) = edit_row {
                self.editing_alias_original = Some(k.clone());
                self.alias_key_text = k;
                self.alias_target_text = v;
                self.alias_error = None;
            }
            if let Some(k_del) = delete_key {
                let mut next = snap.router_cfg.clone();
                next.aliases.remove(&k_del);
                self.dispatch_save(tx, snap, next);
            }
        }
    }

    pub(super) fn render_auto_routes_disclosure(
        &mut self,
        ui: &mut Ui<'_>,
        p: &Palette,
        tx: &UnboundedSender<Command>,
        snap: &RouteEditorSnapshot,
        auto_routes: Vec<&RouterRouteDto>,
        read_only: bool,
    ) {
        let hover_bg = state_layer_hover(p, false);
        let mut set_default: Option<String> = None;
        let mut promote_route: Option<RouterRouteDto> = None;

        tonal_section(ui, p).children(|ui| {
            let (_, header_resp) = ui
                .row()
                .w_fill()
                .px(16.0)
                .py(12.0)
                .hover(|h| h.bg(hover_bg))
                .items_center()
                .justify_between()
                .children_with_response(|ui| {
                    ui.row().items_center().gap(8.0).children(|ui| {
                        ui.icon(if self.show_auto_routes {
                            IconName::ChevronDown
                        } else {
                            IconName::ChevronRight
                        })
                        .size(14.0)
                        .text_color(c(p.text_secondary));
                        label(
                            ui,
                            type_scale::BODY,
                            p.text_primary,
                            format!("已自动同步的模型路线（{}）", auto_routes.len()),
                        )
                        .font_weight(weight(600));
                    });
                    label(
                        ui,
                        type_scale::SUB,
                        p.accent_text(),
                        if self.show_auto_routes {
                            "收起"
                        } else {
                            "展开查看"
                        },
                    );
                });
            pointer_on_hover(ui, &header_resp);
            if header_resp.clicked() {
                self.show_auto_routes = !self.show_auto_routes;
            }

            if self.show_auto_routes {
                hairline_h(ui, p);
                ui.column().w_fill().p(14.0).gap(10.0).children(|ui| {
                    let search_resp = ui
                        .text_input(&mut self.auto_query)
                        .placeholder("搜索已自动同步的模型或供应商…")
                        .icon(IconName::Search)
                        .clearable()
                        .w_fill();
                    if search_resp.changed() {
                        self.auto_page = 0;
                    }

                    let q = self.auto_query.trim().to_ascii_lowercase();
                    let filtered: Vec<&RouterRouteDto> = auto_routes
                        .iter()
                        .copied()
                        .filter(|r| {
                            q.is_empty()
                                || r.name.to_ascii_lowercase().contains(&q)
                                || r.candidates
                                    .iter()
                                    .any(|cand| cand.model.to_ascii_lowercase().contains(&q))
                        })
                        .collect();
                    let total_auto = filtered.len();
                    let total_pages = total_auto.div_ceil(PAGE_SIZE).max(1);
                    let cur_page = self.auto_page.min(total_pages - 1);
                    let slice = &filtered
                        [cur_page * PAGE_SIZE..((cur_page + 1) * PAGE_SIZE).min(total_auto)];

                    for route in slice.iter().copied() {
                        let is_def =
                            snap.router_cfg.default_route.as_deref() == Some(route.name.as_str());
                        ui.key(&route.name, |ui| {
                            ui.row()
                                .w_fill()
                                .px(10.0)
                                .py(8.0)
                                .rounded(size::COMPACT_TRACK_RADIUS)
                                .bg(c(p.surface_container_high))
                                .items_center()
                                .justify_between()
                                .gap(10.0)
                                .children(|ui| {
                                    ui.column().w_fill().gap(4.0).children(|ui| {
                                        ui.row().items_center().gap(6.0).children(|ui| {
                                            mono_text(ui, p.text_primary, &route.name);
                                            if is_def {
                                                info_pill(ui, p, "默认");
                                            }
                                        });
                                        Self::render_candidate_chain(ui, snap, route, p);
                                    });
                                    if !read_only {
                                        ui.row().items_center().justify_end().gap(4.0).children(
                                            |ui| {
                                                if !is_def
                                                    && ui.button("设为默认").ghost().clicked()
                                                {
                                                    set_default = Some(route.name.clone());
                                                }
                                                if ui.button("转为备用路线").outline().clicked()
                                                {
                                                    promote_route = Some(route.clone());
                                                }
                                            },
                                        );
                                    }
                                });
                        });
                    }

                    if total_pages > 1 {
                        let prev = cur_page.saturating_sub(1);
                        let next_p = (cur_page + 1).min(total_pages - 1);
                        ui.row()
                            .w_fill()
                            .items_center()
                            .justify_between()
                            .children(|ui| {
                                label(
                                    ui,
                                    type_scale::CAPTION,
                                    p.text_tertiary,
                                    format!(
                                        "第 {} / {total_pages} 页（共 {total_auto} 条）",
                                        cur_page + 1
                                    ),
                                );
                                ui.row().gap(4.0).children(|ui| {
                                    if ui
                                        .button("上一页")
                                        .ghost()
                                        .disabled(cur_page == 0)
                                        .clicked()
                                    {
                                        self.auto_page = prev;
                                    }
                                    if ui
                                        .button("下一页")
                                        .ghost()
                                        .disabled(cur_page + 1 >= total_pages)
                                        .clicked()
                                    {
                                        self.auto_page = next_p;
                                    }
                                });
                            });
                    }
                });
            }
        });

        if !read_only {
            if let Some(name) = set_default {
                let mut next = snap.router_cfg.clone();
                next.default_route = Some(name);
                self.dispatch_save(tx, snap, next);
            }
            if let Some(route) = promote_route {
                self.open_edit_composer(snap, route, true);
            }
        }
    }
}
