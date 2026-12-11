//! `zenpie-decl 1.1` `StatusView` 与 `ConfigSchema` 声明式表单渲染及字段校验合并（CPUI 即时模式）。

use std::time::Duration;

use cpui::Ui;
use cpui_icons::IconName;
use zenpie_decl::{ConfigSchema, FieldKind, FieldSpec, StatusTone, StatusView};

use super::decl_merge::{is_field_visible, status_tone_to_status};
use super::inspector::{PluginInspectorState, SAVE_BLOCKED_NOT_LOADED};
use super::modals::SecretKeyModalState;
use super::search::record_debug_bounds;
use crate::pages::Status;
use crate::session::Command;
use crate::tokens::{Palette, size, type_scale};
use crate::ui::ShellView;
use crate::ui::components::{
    c, dot, hairline_h, label, mask_account, mono_text, pointer_on_hover, state_layer_hover,
    tonal_section, weight,
};

/// 底部保存操作栏：`blocked` 非空时在按钮左侧平实说明当前暂不可保存的原因。
pub(super) fn save_row(
    shell: &ShellView,
    ui: &mut Ui<'_>,
    p: &Palette,
    blocked: Option<&'static str>,
    render_button: impl FnOnce(&mut Ui<'_>),
) {
    ui.row()
        .w_fill()
        .pt(4.0)
        .items_center()
        .justify_end()
        .gap(10.0)
        .children(|ui| {
            if let Some(msg) = blocked {
                let (_, b_resp) = ui.column().w_fill().children_with_response(|ui| {
                    label(ui, type_scale::SUB, p.text_secondary, msg).w_fill();
                });
                record_debug_bounds(shell, "inspector-save-blocked", b_resp.rect());
            }
            render_button(ui);
        });
}

impl PluginInspectorState {
    pub(super) fn render_status_view(&self, ui: &mut Ui<'_>, sv: &StatusView) {
        let p = &self.palette;
        let overall = status_tone_to_status(sv.tone);

        tonal_section(ui, p).p(14.0).gap(8.0).children(|ui| {
            if let Some(summary) = sv.summary.as_deref().filter(|s| !s.trim().is_empty()) {
                ui.row().w_fill().items_center().gap(8.0).children(|ui| {
                    dot(ui, p, overall);
                    label(ui, type_scale::BODY, p.text_primary, summary)
                        .font_weight(weight(600))
                        .w_fill();
                });
            }

            for (idx, item) in sv.items.iter().enumerate() {
                if idx > 0 || sv.summary.is_some() {
                    hairline_h(ui, p);
                }
                let st = status_tone_to_status(item.tone);
                let show_dot = !matches!(item.tone, StatusTone::Neutral | StatusTone::Unknown);
                let val_text = mask_account(&item.value, self.hide_accounts);

                ui.row()
                    .w_fill()
                    .pt(if idx > 0 || sv.summary.is_some() {
                        2.0
                    } else {
                        0.0
                    })
                    .items_start()
                    .gap(12.0)
                    .children(|ui| {
                        ui.column().max_w(136.0).children(|ui| {
                            label(ui, type_scale::SUB, p.text_secondary, &item.label);
                        });
                        ui.row().w_fill().items_start().gap(6.0).children(|ui| {
                            if show_dot {
                                ui.row().pt(5.0).children(|ui| dot(ui, p, st));
                            }
                            if item.mono {
                                mono_text(ui, p.text_primary, &val_text).w_fill();
                            } else {
                                label(ui, type_scale::SUB, p.text_primary, &val_text).w_fill();
                            }
                        });
                    });
            }

            for notice in &sv.notices {
                if !notice.trim().is_empty() {
                    label(ui, type_scale::SUB, p.warn, notice);
                }
            }
        });
    }

    pub(super) fn render_schema_form_section(
        &mut self,
        shell: &ShellView,
        ui: &mut Ui<'_>,
        schema: &ConfigSchema,
        clock_offset: Duration,
    ) {
        let p = self.palette;
        let preview_map = self.current_draft_preview_map();
        let mut normal_groups: Vec<(String, Vec<FieldSpec>)> = Vec::new();
        let mut advanced_fields: Vec<FieldSpec> = Vec::new();

        for field in &schema.fields {
            if !is_field_visible(field, &preview_map) {
                continue;
            }
            if field.advanced {
                advanced_fields.push(field.clone());
            } else {
                let gname = field
                    .group
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("配置选项")
                    .to_string();
                if let Some((_, list)) = normal_groups.iter_mut().find(|(g, _)| g == &gname) {
                    list.push(field.clone());
                } else {
                    normal_groups.push((gname, vec![field.clone()]));
                }
            }
        }

        let mut save_clicked = false;
        let blocked = (!self.busy && !self.detail_loaded).then_some(SAVE_BLOCKED_NOT_LOADED);

        tonal_section(ui, &p).p(16.0).gap(14.0).children(|ui| {
            if let Some(title) = schema.title.as_deref().filter(|s| !s.trim().is_empty()) {
                label(ui, type_scale::GROUP, p.text_primary, title);
            }
            if let Some(desc) = schema
                .description
                .as_deref()
                .filter(|s| !s.trim().is_empty())
            {
                label(ui, type_scale::SUB, p.text_secondary, desc);
            }

            for (g_idx, (g_name, fields)) in normal_groups.iter().enumerate() {
                if g_idx > 0 {
                    hairline_h(ui, &p);
                }
                if normal_groups.len() > 1 {
                    label(ui, type_scale::SUB, p.text_secondary, g_name);
                }
                for field in fields {
                    self.render_field(ui, field);
                }
            }

            if !advanced_fields.is_empty() {
                ui.column().w_fill().pt(4.0).gap(10.0).children(|ui| {
                    let (_, adv_resp) =
                        ui.row()
                            .items_center()
                            .gap(6.0)
                            .children_with_response(|ui| {
                                ui.icon(if self.show_advanced_fields {
                                    IconName::ChevronDown
                                } else {
                                    IconName::ChevronRight
                                })
                                .size(13.0)
                                .text_color(c(p.text_secondary));
                                label(
                                    ui,
                                    type_scale::SUB,
                                    p.text_secondary,
                                    format!("更多选项（{}）", advanced_fields.len()),
                                );
                            });
                    pointer_on_hover(ui, &adv_resp);
                    if adv_resp.clicked() {
                        self.show_advanced_fields = !self.show_advanced_fields;
                    }
                    if self.show_advanced_fields {
                        for field in &advanced_fields {
                            self.render_field(ui, field);
                        }
                    }
                });
            }

            save_row(shell, ui, &p, blocked, |ui| {
                if ui
                    .button(if self.busy && self.busy_saving {
                        "保存中…"
                    } else if self.busy {
                        "读取中…"
                    } else {
                        "保存配置"
                    })
                    .primary()
                    .small()
                    .disabled(self.busy || !self.detail_loaded)
                    .clicked()
                {
                    save_clicked = true;
                }
            });
        });

        if save_clicked {
            self.save_schema_form(schema, clock_offset);
        }
    }

    fn render_field(&mut self, ui: &mut Ui<'_>, field: &FieldSpec) {
        let p = self.palette;
        let field_label = if field.label.trim().is_empty() {
            field.key.as_str()
        } else {
            field.label.as_str()
        };
        let label_display = if field.required {
            format!("{field_label} *")
        } else {
            field_label.to_string()
        };
        let desc = field
            .description
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let placeholder = field.placeholder.as_deref().unwrap_or("");

        ui.key(format!("decl-field-{}", field.key), |ui| {
            match &field.kind {
                FieldKind::Bool => {
                    let checked = self.bool_fields.entry(field.key.clone()).or_insert(false);
                    ui.row()
                        .w_fill()
                        .items_center()
                        .justify_between()
                        .gap(12.0)
                        .children(|ui| {
                            ui.column().w_fill().gap(2.0).children(|ui| {
                                label(ui, type_scale::BODY, p.text_primary, &label_display)
                                    .font_weight(weight(500));
                                if let Some(d) = desc {
                                    label(ui, type_scale::SUB, p.text_secondary, d);
                                }
                            });
                            ui.switch(checked, "");
                        });
                }
                FieldKind::Text => {
                    let val = self.text_fields.entry(field.key.clone()).or_default();
                    ui.column().w_fill().gap(6.0).children(|ui| {
                        render_field_header(ui, &p, &label_display, desc);
                        ui.text_input(val).placeholder(placeholder).w_fill();
                    });
                }
                FieldKind::Integer { min, max } => {
                    let range_hint = match (min, max) {
                        (Some(lo), Some(hi)) => Some(format!("范围 {lo} ~ {hi}")),
                        (Some(lo), None) => Some(format!("最小 {lo}")),
                        (None, Some(hi)) => Some(format!("最大 {hi}")),
                        (None, None) => None,
                    };
                    let val = self.text_fields.entry(field.key.clone()).or_default();
                    ui.column().w_fill().gap(6.0).children(|ui| {
                        ui.row()
                            .w_fill()
                            .items_center()
                            .justify_between()
                            .gap(8.0)
                            .children(|ui| {
                                render_field_header(ui, &p, &label_display, desc);
                                if let Some(r) = &range_hint {
                                    label(ui, type_scale::SUB, p.text_tertiary, r);
                                }
                            });
                        ui.text_input(val).placeholder(placeholder).w_fill();
                    });
                }
                FieldKind::Number { min, max } => {
                    let range_hint = match (min, max) {
                        (Some(lo), Some(hi)) => Some(format!("范围 {lo} ~ {hi}")),
                        (Some(lo), None) => Some(format!("最小 {lo}")),
                        (None, Some(hi)) => Some(format!("最大 {hi}")),
                        (None, None) => None,
                    };
                    let val = self.text_fields.entry(field.key.clone()).or_default();
                    ui.column().w_fill().gap(6.0).children(|ui| {
                        ui.row()
                            .w_fill()
                            .items_center()
                            .justify_between()
                            .gap(8.0)
                            .children(|ui| {
                                render_field_header(ui, &p, &label_display, desc);
                                if let Some(r) = &range_hint {
                                    label(ui, type_scale::SUB, p.text_tertiary, r);
                                }
                            });
                        ui.text_input(val).placeholder(placeholder).w_fill();
                    });
                }
                FieldKind::MultilineText | FieldKind::StringList | FieldKind::JsonObject => {
                    let ph =
                        if matches!(field.kind, FieldKind::StringList) && placeholder.is_empty() {
                            "每行填写一项"
                        } else {
                            placeholder
                        };
                    let val = self.multiline_fields.entry(field.key.clone()).or_default();
                    ui.column().w_fill().gap(6.0).children(|ui| {
                        render_field_header(ui, &p, &label_display, desc);
                        let inp = ui.textarea(val).h(96.0).placeholder(ph).w_fill();
                        if matches!(field.kind, FieldKind::JsonObject) {
                            let _ = inp.mono();
                        }
                    });
                }
                FieldKind::Select { options } => {
                    let current = self
                        .select_fields
                        .get(&field.key)
                        .cloned()
                        .unwrap_or_default();
                    let hover_bg = state_layer_hover(&p, false);
                    let mut picked = None;
                    ui.column().w_fill().gap(6.0).children(|ui| {
                        render_field_header(ui, &p, &label_display, desc);
                        ui.flow().w_fill().gap(6.0).children(|ui| {
                            for opt in options {
                                let active = current == opt.value;
                                let opt_label = if opt.label.trim().is_empty() {
                                    opt.value.as_str()
                                } else {
                                    opt.label.as_str()
                                };
                                let (_, resp) =
                                    ui.key(format!("decl-sel-{}-{}", field.key, opt.value), |ui| {
                                        ui.row()
                                            .h(30.0)
                                            .px(12.0)
                                            .rounded(size::COMPACT_TRACK_RADIUS)
                                            .bg(c(if active {
                                                p.primary_container
                                            } else {
                                                p.surface_container_high
                                            }))
                                            .when(!active, |r| r.hover(|s| s.bg(hover_bg)))
                                            .items_center()
                                            .children_with_response(|ui| {
                                                label(
                                                    ui,
                                                    type_scale::SUB,
                                                    if active {
                                                        p.on_primary_container
                                                    } else {
                                                        p.text_primary
                                                    },
                                                    opt_label,
                                                )
                                                .font_weight(weight(if active {
                                                    600
                                                } else {
                                                    400
                                                }));
                                            })
                                    });
                                pointer_on_hover(ui, &resp);
                                if resp.clicked() {
                                    picked = Some(opt.value.clone());
                                }
                            }
                        });
                    });
                    if let Some(val) = picked {
                        self.select_fields.insert(field.key.clone(), val);
                    }
                }
                FieldKind::MultiSelect { options } => {
                    let hover_bg = state_layer_hover(&p, false);
                    let mut toggled = None;
                    ui.column().w_fill().gap(6.0).children(|ui| {
                        render_field_header(ui, &p, &label_display, desc);
                        ui.flow().w_fill().gap(6.0).children(|ui| {
                            let selected_set = self.multi_fields.get(&field.key);
                            for opt in options {
                                let active = selected_set.is_some_and(|s| s.contains(&opt.value));
                                let opt_label = if opt.label.trim().is_empty() {
                                    opt.value.as_str()
                                } else {
                                    opt.label.as_str()
                                };
                                let (_, resp) = ui.key(
                                    format!("decl-msel-{}-{}", field.key, opt.value),
                                    |ui| {
                                        ui.row()
                                            .h(30.0)
                                            .px(11.0)
                                            .rounded(size::COMPACT_TRACK_RADIUS)
                                            .bg(c(if active {
                                                p.primary_container
                                            } else {
                                                p.surface_container_high
                                            }))
                                            .when(!active, |r| r.hover(|s| s.bg(hover_bg)))
                                            .items_center()
                                            .gap(5.0)
                                            .children_with_response(|ui| {
                                                if active {
                                                    ui.icon(IconName::Check)
                                                        .size(12.0)
                                                        .text_color(c(p.on_primary_container));
                                                }
                                                label(
                                                    ui,
                                                    type_scale::SUB,
                                                    if active {
                                                        p.on_primary_container
                                                    } else {
                                                        p.text_primary
                                                    },
                                                    opt_label,
                                                )
                                                .font_weight(weight(if active {
                                                    600
                                                } else {
                                                    400
                                                }));
                                            })
                                    },
                                );
                                pointer_on_hover(ui, &resp);
                                if resp.clicked() {
                                    toggled = Some(opt.value.clone());
                                }
                            }
                        });
                    });
                    if let Some(val) = toggled {
                        let set = self.multi_fields.entry(field.key.clone()).or_default();
                        if set.contains(&val) {
                            set.remove(&val);
                        } else {
                            set.insert(val);
                        }
                    }
                }
                FieldKind::Secret { pool } => {
                    self.render_secret_field(ui, field_label, &label_display, desc, pool);
                }
                FieldKind::AllowHosts => {
                    ui.column().w_fill().gap(6.0).children(|ui| {
                        render_field_header(ui, &p, &label_display, desc);
                        ui.textarea(&mut self.hosts_input)
                            .h(88.0)
                            .placeholder("每行填写一个允许访问的域名，例如：\napi.example.com")
                            .w_fill();
                    });
                }
                FieldKind::Unknown | _ => {
                    ui.column().w_fill().gap(4.0).children(|ui| {
                        render_field_header(ui, &p, &label_display, desc);
                        label(
                            ui,
                            type_scale::SUB,
                            p.text_secondary,
                            "当前版本暂不支持该图形配置项，可在页面底部「原始设置」中修改。",
                        );
                    });
                }
            }
        });
    }

    fn render_secret_field(
        &mut self,
        ui: &mut Ui<'_>,
        plain_label: &str,
        label_display: &str,
        desc: Option<&str>,
        pool: &str,
    ) {
        let p = self.palette;
        let pool_name = if pool.trim().is_empty() {
            "default".to_string()
        } else {
            pool.to_string()
        };
        let keys = self
            .keypools
            .iter()
            .find(|kp| kp.plugin == self.row.id && kp.pool == pool_name)
            .map(|kp| kp.keys.clone())
            .unwrap_or_default();

        let mut open_modal: Option<SecretKeyModalState> = None;
        let mut remove_key_id: Option<u64> = None;

        ui.column()
            .w_fill()
            .p(12.0)
            .rounded(size::CARD_RADIUS)
            .bg(c(p.surface_container_high))
            .gap(8.0)
            .children(|ui| {
                ui.row()
                    .w_fill()
                    .items_center()
                    .justify_between()
                    .gap(8.0)
                    .children(|ui| {
                        render_field_header(ui, &p, label_display, desc);
                        if ui
                            .button("添加密钥")
                            .icon(IconName::Plus)
                            .outline()
                            .small()
                            .clicked()
                        {
                            open_modal = Some(SecretKeyModalState::new_add(
                                self.row.id.clone(),
                                pool_name.clone(),
                                format!("添加密钥 · {plain_label}"),
                            ));
                        }
                    });

                if keys.is_empty() {
                    label(
                        ui,
                        type_scale::SUB,
                        p.text_secondary,
                        "尚未添加密钥（保存后在本地自动加密存储）",
                    );
                } else {
                    for k in &keys {
                        hairline_h(ui, &p);
                        let k_label = mask_account(
                            if k.label.trim().is_empty() {
                                "默认密钥"
                            } else {
                                k.label.as_str()
                            },
                            self.hide_accounts,
                        );
                        let k_st = if k.cooldown_secs.unwrap_or(0) > 0 {
                            Status::Warn
                        } else {
                            Status::Ok
                        };
                        ui.key(format!("decl-secret-{pool_name}-{}", k.id), |ui| {
                            ui.row()
                                .w_fill()
                                .pt(2.0)
                                .items_center()
                                .justify_between()
                                .gap(8.0)
                                .children(|ui| {
                                    ui.row().w_fill().items_center().gap(8.0).children(|ui| {
                                        dot(ui, &p, k_st);
                                        label(ui, type_scale::SUB, p.text_primary, &k_label)
                                            .truncate();
                                        mono_text(ui, p.text_secondary, &k.masked).truncate();
                                    });
                                    ui.row().items_center().gap(4.0).children(|ui| {
                                        if ui.button("修改").ghost().small().clicked() {
                                            open_modal = Some(SecretKeyModalState::new_edit(
                                                self.row.id.clone(),
                                                pool_name.clone(),
                                                k,
                                            ));
                                        }
                                        if ui.button("删除").danger().ghost().small().clicked() {
                                            remove_key_id = Some(k.id);
                                        }
                                    });
                                });
                        });
                    }
                }
            });

        if let Some(modal) = open_modal {
            self.secret_modal = Some(modal);
        }
        if let Some(key_id) = remove_key_id {
            let _ = self.tx.send(Command::RemovePoolKey {
                plugin: self.row.id.clone(),
                pool: pool_name,
                key_id,
            });
        }
    }
}

fn render_field_header(ui: &mut Ui<'_>, p: &Palette, label_display: &str, desc: Option<&str>) {
    ui.column().w_fill().gap(2.0).children(|ui| {
        label(ui, type_scale::BODY, p.text_primary, label_display).font_weight(weight(500));
        if let Some(d) = desc {
            label(ui, type_scale::SUB, p.text_secondary, d);
        }
    });
}
