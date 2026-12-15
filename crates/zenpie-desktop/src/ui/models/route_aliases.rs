//! Route-scoped alias chips (associated directly under the selected route in the Master-Detail
//! detail pane) plus the standalone `200px`-aligned model alias table for unassociated aliases.

use cpui::Ui;
use cpui_icons::IconName;
use tokio::sync::mpsc::UnboundedSender;
use zenpie_api::RouterRouteDto;

use super::route_editor::{RouteEditorSnapshot, RouteEditorState};
use crate::tokens::{Palette, size, type_scale};
use crate::ui::components::{
    c, hairline_h, label, mono_text, pointer_on_hover, section_heading, state_layer_hover,
    tonal_section, weight,
};
use crate::ui::key_sheet::sheet_error_box;

/// Strict key column width shared between alias composer input and every saved alias row.
pub(in crate::ui) const ALIAS_KEY_COL_W: f32 = 200.0;
/// Strict right-aligned action column width shared between alias composer and saved rows.
pub(in crate::ui) const ALIAS_ROW_ACTIONS_W: f32 = 132.0;

impl RouteEditorState {
    /// Render aliases directly scoped to `route_name` inside the Master-Detail right canvas.
    pub(super) fn render_route_scoped_aliases(
        &mut self,
        ui: &mut Ui<'_>,
        p: &Palette,
        tx: &UnboundedSender<crate::session::Command>,
        snap: &RouteEditorSnapshot,
        route_name: &str,
        read_only: bool,
    ) {
        let is_validating_alias = self.is_validating_alias();
        let scoped: Vec<String> = snap
            .router_cfg
            .aliases
            .iter()
            .filter(|(_, target)| target.as_str() == route_name)
            .map(|(k, _)| k.clone())
            .collect();

        let mut delete_key: Option<String> = None;
        let mut add_submit = false;
        let mut cancel_add = false;

        ui.column().w_fill().gap(8.0).children(|ui| {
            section_heading(
                ui,
                p,
                IconName::Terminal,
                format!("快捷别名（指向此线路 · {}）", scoped.len()),
                |ui| {
                    if !read_only
                        && !self.route_alias_add_open
                        && ui.button("+ 添加别名").outline().clicked()
                    {
                        self.route_alias_add_open = true;
                        self.alias_error = None;
                    }
                },
            );

            tonal_section(ui, p).p(14.0).gap(10.0).children(|ui| {
                label(
                    ui,
                    type_scale::SUB,
                    p.text_secondary,
                    format!("在 AI 工具中填写以下任意短名，将自动路由到 {route_name}。"),
                );

                if scoped.is_empty() && !self.route_alias_add_open {
                    label(
                        ui,
                        type_scale::CAPTION,
                        p.text_tertiary,
                        "暂未为此线路设置简称别名，点击右上角「+ 添加别名」即可快速绑定。",
                    );
                } else if !scoped.is_empty() {
                    ui.flow().w_fill().gap(8.0).children(|ui| {
                        for alias_k in &scoped {
                            ui.key(alias_k, |ui| {
                                ui.row()
                                    .px(10.0)
                                    .py(5.0)
                                    .gap(6.0)
                                    .rounded(size::COMPACT_CONTROL_RADIUS)
                                    .bg(c(p.surface_container_high))
                                    .items_center()
                                    .children(|ui| {
                                        mono_text(ui, p.text_primary, alias_k)
                                            .font_weight(weight(600));
                                        if !read_only
                                            && ui
                                                .button("移除别名")
                                                .icon(IconName::Close)
                                                .icon_only()
                                                .tooltip("删除此别名")
                                                .ghost()
                                                .clicked()
                                        {
                                            delete_key = Some(alias_k.clone());
                                        }
                                    });
                            });
                        }
                    });
                }

                if !read_only && self.route_alias_add_open {
                    hairline_h(ui, p);
                    if let Some(err) = &self.alias_error {
                        sheet_error_box(ui, p, err);
                    }
                    ui.row()
                        .w_fill()
                        .items_center()
                        .flex_wrap()
                        .gap(8.0)
                        .children(|ui| {
                            ui.row().w_fill().min_w(180.0).children(|ui| {
                                let resp = ui
                                    .text_input(&mut self.route_alias_input)
                                    .placeholder(&snap.router_schema.alias_key_placeholder)
                                    .w_fill();
                                if resp.submitted() && !is_validating_alias {
                                    add_submit = true;
                                }
                            });
                            label(ui, type_scale::SUB, p.text_tertiary, "→");
                            mono_text(ui, p.accent_text(), route_name).font_weight(weight(600));
                            ui.row().items_center().gap(4.0).children(|ui| {
                                if ui
                                    .button("取消")
                                    .ghost()
                                    .disabled(is_validating_alias)
                                    .clicked()
                                {
                                    cancel_add = true;
                                }
                                if ui
                                    .button(if is_validating_alias {
                                        "校验中…"
                                    } else {
                                        "添加"
                                    })
                                    .primary()
                                    .disabled(is_validating_alias)
                                    .clicked()
                                {
                                    add_submit = true;
                                }
                            });
                        });
                }
            });
        });

        if !read_only {
            if cancel_add {
                self.route_alias_add_open = false;
                self.route_alias_input.clear();
                self.alias_error = None;
            } else if add_submit {
                self.editing_alias_original = None;
                self.alias_key_text = self.route_alias_input.trim().to_string();
                self.alias_target_text = route_name.to_string();
                self.save_alias(tx, snap);
                if self.alias_error.is_none() {
                    self.route_alias_input.clear();
                    self.route_alias_add_open = false;
                }
            }
            if let Some(k_del) = delete_key {
                let mut next = snap.router_cfg.clone();
                next.aliases.remove(&k_del);
                self.dispatch_save(tx, snap, next);
            }
        }
    }

    pub(super) fn render_aliases_section(
        &mut self,
        ui: &mut Ui<'_>,
        p: &Palette,
        tx: &UnboundedSender<crate::session::Command>,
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
}
