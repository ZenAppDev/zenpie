//! Inline `zenpie-decl 1.1` `ConfigSchema` field renderer and custom endpoints table for
//! `ProviderPluginTabState` (`连接设置与诊断`).

use cpui::Ui;
use cpui_icons::IconName;
use serde_json::{Value, json};
use tokio::sync::mpsc::UnboundedSender;
use zenpie_decl::{FieldKind, FieldSpec};

use super::plugin_tab::{PluginTabAction, PluginTabSnapshot, ProviderPluginTabState};
use crate::session::Command;
use crate::tokens::{Palette, type_scale};
use crate::ui::components::{
    hairline_h, label, mono_text, section_heading, state_layer_hover, subtle_pill, tonal_section,
    weight,
};
use crate::ui::key_sheet::{field_label, format_protocols_line};

pub(super) fn format_field_draft_value(draft: &Value, field: &FieldSpec) -> String {
    let val = draft.get(&field.key).or(field.default.as_ref());
    match (&field.kind, val) {
        (_, None | Some(Value::Null)) => String::new(),
        (FieldKind::StringList, Some(Value::Array(arr))) => arr
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join(", "),
        (FieldKind::JsonObject, Some(v)) => {
            serde_json::to_string_pretty(v).unwrap_or_else(|_| v.to_string())
        }
        (_, Some(Value::String(s))) => s.clone(),
        (_, Some(v)) => v.to_string(),
    }
}

pub(super) fn apply_text_to_draft(draft: &mut Value, key: &str, kind: &FieldKind, raw: &str) {
    if !draft.is_object() {
        *draft = json!({});
    }
    let Some(obj) = draft.as_object_mut() else {
        return;
    };
    let trimmed = raw.trim();
    match kind {
        FieldKind::Integer { .. } => {
            if let Ok(n) = trimmed.parse::<i64>() {
                obj.insert(key.to_string(), json!(n));
            } else if trimmed.is_empty() {
                obj.remove(key);
            }
        }
        FieldKind::Number { .. } => {
            if let Ok(n) = trimmed.parse::<f64>() {
                obj.insert(key.to_string(), json!(n));
            } else if trimmed.is_empty() {
                obj.remove(key);
            }
        }
        FieldKind::StringList => {
            let items: Vec<Value> = raw
                .split([',', '\n'])
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| json!(s))
                .collect();
            obj.insert(key.to_string(), Value::Array(items));
        }
        FieldKind::JsonObject => {
            if let Ok(parsed) = serde_json::from_str::<Value>(trimmed) {
                obj.insert(key.to_string(), parsed);
            }
        }
        _ => {
            obj.insert(key.to_string(), json!(raw));
        }
    }
}

pub(super) fn field_is_visible(draft: &Value, field: &FieldSpec) -> bool {
    let Some(pred) = &field.visible_when else {
        return true;
    };
    draft.get(&pred.field) == Some(&pred.equals)
}

impl ProviderPluginTabState {
    pub(super) fn render_schema_form_card(
        &mut self,
        ui: &mut Ui<'_>,
        p: &Palette,
        tx: &UnboundedSender<Command>,
        snap: &PluginTabSnapshot,
    ) -> Option<PluginTabAction> {
        let mut action: Option<PluginTabAction> = None;
        let mut has_advanced_fields = false;
        let mut save_clicked = false;
        let saving = self.is_saving();

        tonal_section(ui, p).p(16.0).gap(12.0).children(|ui| {
            if let Some(schema) = snap
                .describe
                .as_ref()
                .and_then(|d| d.config_schema.as_ref())
            {
                if let Some(desc) = &schema.description {
                    label(ui, type_scale::SUB, p.text_secondary, desc);
                }
                for field in &schema.fields {
                    if !field_is_visible(&self.settings_draft, field) {
                        continue;
                    }
                    if field.advanced {
                        has_advanced_fields = true;
                        if !self.show_advanced {
                            continue;
                        }
                    }
                    let lbl = if field.label.trim().is_empty() {
                        field.key.as_str()
                    } else {
                        field.label.as_str()
                    };

                    ui.key(&field.key, |ui| match &field.kind {
                        FieldKind::Bool => {
                            let mut checked = self
                                .settings_draft
                                .get(&field.key)
                                .or(field.default.as_ref())
                                .and_then(Value::as_bool)
                                .unwrap_or(false);
                            ui.row()
                                .w_fill()
                                .items_center()
                                .justify_between()
                                .gap(12.0)
                                .children(|ui| {
                                    ui.column().w_fill().gap(2.0).children(|ui| {
                                        label(ui, type_scale::BODY, p.text_primary, lbl)
                                            .font_weight(weight(500));
                                        if let Some(desc) = &field.description {
                                            label(ui, type_scale::SUB, p.text_secondary, desc);
                                        }
                                    });
                                    if ui.switch(&mut checked, "").changed() {
                                        if !self.settings_draft.is_object() {
                                            self.settings_draft = json!({});
                                        }
                                        if let Some(obj) = self.settings_draft.as_object_mut() {
                                            obj.insert(field.key.clone(), json!(checked));
                                        }
                                    }
                                });
                        }
                        FieldKind::Select { options } => {
                            let current = self
                                .settings_draft
                                .get(&field.key)
                                .or(field.default.as_ref())
                                .and_then(Value::as_str)
                                .unwrap_or_default()
                                .to_string();
                            field_label(ui, p, lbl, field.description.as_deref());
                            ui.flow().w_fill().gap(6.0).children(|ui| {
                                for opt in options {
                                    let active = opt.value == current;
                                    let opt_lbl = if opt.label.trim().is_empty() {
                                        opt.value.as_str()
                                    } else {
                                        opt.label.as_str()
                                    };
                                    let btn = ui.button(opt_lbl).small();
                                    let resp = if active { btn.primary() } else { btn.outline() };
                                    if resp.clicked() {
                                        if !self.settings_draft.is_object() {
                                            self.settings_draft = json!({});
                                        }
                                        if let Some(obj) = self.settings_draft.as_object_mut() {
                                            obj.insert(field.key.clone(), json!(opt.value));
                                        }
                                    }
                                }
                            });
                        }
                        FieldKind::MultiSelect { options } => {
                            let mut cur_set: Vec<String> = self
                                .settings_draft
                                .get(&field.key)
                                .and_then(Value::as_array)
                                .map(|arr| {
                                    arr.iter()
                                        .filter_map(Value::as_str)
                                        .map(str::to_string)
                                        .collect()
                                })
                                .unwrap_or_default();
                            field_label(ui, p, lbl, field.description.as_deref());
                            ui.flow().w_fill().gap(10.0).children(|ui| {
                                for opt in options {
                                    let mut is_on = cur_set.iter().any(|x| x == &opt.value);
                                    let opt_lbl = if opt.label.trim().is_empty() {
                                        opt.value.as_str()
                                    } else {
                                        opt.label.as_str()
                                    };
                                    if ui.checkbox(&mut is_on, opt_lbl).changed() {
                                        if is_on && !cur_set.iter().any(|x| x == &opt.value) {
                                            cur_set.push(opt.value.clone());
                                        } else if !is_on {
                                            cur_set.retain(|x| x != &opt.value);
                                        }
                                        if !self.settings_draft.is_object() {
                                            self.settings_draft = json!({});
                                        }
                                        if let Some(obj) = self.settings_draft.as_object_mut() {
                                            obj.insert(field.key.clone(), json!(cur_set));
                                        }
                                    }
                                }
                            });
                        }
                        FieldKind::Secret { .. } => {
                            ui.row()
                                .w_fill()
                                .items_center()
                                .justify_between()
                                .gap(10.0)
                                .children(|ui| {
                                    field_label(ui, p, lbl, Some("在「密钥与接入」中加密管理"));
                                    if ui.button("管理密钥").outline().small().clicked() {
                                        action = Some(PluginTabAction::GotoKeysTab);
                                    }
                                });
                        }
                        FieldKind::AllowHosts => {}
                        FieldKind::MultilineText | FieldKind::JsonObject => {
                            let buf = self.field_texts.entry(field.key.clone()).or_default();
                            field_label(ui, p, lbl, field.description.as_deref());
                            let resp = ui
                                .textarea(buf)
                                .multiline(3)
                                .placeholder(field.placeholder.as_deref().unwrap_or_default())
                                .w_fill();
                            if resp.changed() {
                                apply_text_to_draft(
                                    &mut self.settings_draft,
                                    &field.key,
                                    &field.kind,
                                    buf,
                                );
                            }
                        }
                        _ => {
                            let buf = self.field_texts.entry(field.key.clone()).or_default();
                            field_label(ui, p, lbl, field.description.as_deref());
                            let resp = ui
                                .text_input(buf)
                                .placeholder(field.placeholder.as_deref().unwrap_or_default())
                                .w_fill();
                            if resp.changed() {
                                apply_text_to_draft(
                                    &mut self.settings_draft,
                                    &field.key,
                                    &field.kind,
                                    buf,
                                );
                            }
                        }
                    });
                }
            }

            field_label(
                ui,
                p,
                "允许访问的域名",
                Some("多个域名或局域网 IP 用逗号分隔"),
            );
            ui.text_input(&mut self.granted_hosts_text)
                .placeholder("允许访问的域名（逗号分隔，例如 api.openai.com, 192.168.1.50）")
                .w_fill();

            ui.row()
                .w_fill()
                .pt(4.0)
                .items_center()
                .justify_between()
                .children(|ui| {
                    if has_advanced_fields {
                        if ui
                            .button(if self.show_advanced {
                                "收起高级参数"
                            } else {
                                "显示高级参数"
                            })
                            .ghost()
                            .small()
                            .clicked()
                        {
                            self.show_advanced = !self.show_advanced;
                        }
                    } else {
                        ui.spacer();
                    }
                    if ui
                        .button(if saving {
                            "保存中…"
                        } else {
                            "保存连接设置"
                        })
                        .primary()
                        .small()
                        .loading(saving)
                        .clicked()
                    {
                        save_clicked = true;
                    }
                });
        });

        if save_clicked {
            self.save_detail(tx, snap);
        }
        action
    }

    pub(super) fn render_custom_instances_section(
        &self,
        ui: &mut Ui<'_>,
        p: &Palette,
        snap: &PluginTabSnapshot,
    ) -> Option<PluginTabAction> {
        let hover_bg = state_layer_hover(p, false);
        let mut action: Option<PluginTabAction> = None;

        ui.column().w_fill().gap(8.0).children(|ui| {
            section_heading(
                ui,
                p,
                IconName::Globe,
                format!("自定义接口（{}）", snap.custom_instances.len()),
                |ui| {
                    if ui.button("+ 添加自定义接口").outline().small().clicked() {
                        action = Some(PluginTabAction::OpenCustomStd {
                            plugin_id: snap.plugin_id.clone(),
                            existing: None,
                        });
                    }
                },
            );

            if snap.custom_instances.is_empty() {
                tonal_section(ui, p).p(14.0).children(|ui| {
                    label(
                        ui,
                        type_scale::SUB,
                        p.text_secondary,
                        "尚未添加自定义接口。可添加任意兼容 OpenAI、Claude 或 Gemini 格式的第三方或局域网模型服务。",
                    );
                });
            } else {
                tonal_section(ui, p).overflow_hidden().children(|ui| {
                    for (idx, inst) in snap.custom_instances.iter().enumerate() {
                        if idx > 0 {
                            hairline_h(ui, p);
                        }
                        let confirming =
                            snap.pending_delete_std.as_deref() == Some(inst.id.as_str());
                        ui.key(&inst.id, |ui| {
                            ui.row()
                                .w_fill()
                                .px(14.0)
                                .py(10.0)
                                .hover(|h| h.bg(hover_bg))
                                .items_center()
                                .justify_between()
                                .gap(10.0)
                                .children(|ui| {
                                    ui.column().w_fill().gap(2.0).children(|ui| {
                                        ui.row().items_center().gap(8.0).children(|ui| {
                                            label(
                                                ui,
                                                type_scale::BODY,
                                                p.text_primary,
                                                &inst.label,
                                            )
                                            .font_weight(weight(600));
                                            subtle_pill(
                                                ui,
                                                p,
                                                format_protocols_line(std::slice::from_ref(
                                                    &inst.protocol,
                                                )),
                                            );
                                        });
                                        mono_text(ui, p.text_secondary, &inst.base_url).truncate();
                                    });

                                    ui.row().items_center().gap(6.0).children(|ui| {
                                        if ui.button("编辑").ghost().small().clicked() {
                                            action = Some(PluginTabAction::OpenCustomStd {
                                                plugin_id: snap.plugin_id.clone(),
                                                existing: Some(inst.clone()),
                                            });
                                        }
                                        if confirming {
                                            if ui.button("确认删除").danger().small().clicked() {
                                                action = Some(PluginTabAction::ConfirmDeleteStd {
                                                    plugin_id: snap.plugin_id.clone(),
                                                    instance_id: inst.id.clone(),
                                                });
                                            }
                                            if ui.button("取消").ghost().small().clicked() {
                                                action = Some(PluginTabAction::SetPendingDeleteStd(
                                                    None,
                                                ));
                                            }
                                        } else if ui
                                            .button("删除")
                                            .danger()
                                            .ghost()
                                            .small()
                                            .clicked()
                                        {
                                            action = Some(PluginTabAction::SetPendingDeleteStd(
                                                Some(inst.id.clone()),
                                            ));
                                        }
                                    });
                                });
                        });
                    }
                });
            }
        });

        action
    }
}
