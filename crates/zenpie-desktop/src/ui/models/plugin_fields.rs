//! Inline `zenpie-decl 1.1` `ConfigSchema` field renderer and custom endpoints table for
//! `ProviderPluginTabView` (`连接设置与诊断`).

use gpui_kit::base::Disableable;
use gpui_kit::component::IconName;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::Input;
use gpui_kit::component::switch::Switch;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use serde_json::{Value, json};
use zenpie_decl::{FieldKind, FieldSpec};

use super::ProviderDetailTab;
use super::custom_std::delete_custom_std_instance;
use super::plugin_tab::ProviderPluginTabView;
use crate::tokens::{Palette, type_scale};
use crate::ui::components::{c, mono, section_heading, subtle_pill, text, tonal_section, weight};
use crate::ui::key_sheet::{field_label, format_protocols_line};
use crate::ui::motion::state_layer_hover;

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

impl ProviderPluginTabView {
    pub(super) fn render_schema_form_card(&self, p: &Palette, cx: &mut Context<Self>) -> Div {
        let mut form_card = tonal_section(p).p(px(16.)).gap(px(12.));
        let mut has_advanced_fields = false;
        if let Some(schema) = self
            .snap
            .describe
            .as_ref()
            .and_then(|d| d.config_schema.as_ref())
        {
            if let Some(desc) = &schema.description {
                form_card = form_card.child(text(type_scale::SUB, p.text_secondary, desc.clone()));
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
                    field.key.clone()
                } else {
                    field.label.clone()
                };
                match &field.kind {
                    FieldKind::Bool => {
                        let checked = self
                            .settings_draft
                            .get(&field.key)
                            .or(field.default.as_ref())
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                        let fkey = field.key.clone();
                        form_card = form_card.child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(px(12.))
                                .child(
                                    div()
                                        .flex_1()
                                        .flex()
                                        .flex_col()
                                        .gap(px(2.))
                                        .child(
                                            text(type_scale::BODY, p.text_primary, lbl)
                                                .font_weight(weight(500)),
                                        )
                                        .when_some(field.description.as_ref(), |d, desc| {
                                            d.child(text(
                                                type_scale::SUB,
                                                p.text_secondary,
                                                desc.clone(),
                                            ))
                                        }),
                                )
                                .child(
                                    Switch::new(SharedString::from(format!("pt-bool-{fkey}")))
                                        .checked(checked)
                                        .on_click(cx.listener(move |this, v: &bool, _, cx| {
                                            if let Some(obj) = this.settings_draft.as_object_mut() {
                                                obj.insert(fkey.clone(), json!(*v));
                                            }
                                            cx.notify();
                                        })),
                                ),
                        );
                    }
                    FieldKind::Select { options } => {
                        let current = self
                            .settings_draft
                            .get(&field.key)
                            .or(field.default.as_ref())
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_string();
                        let mut pills = div().flex().flex_wrap().gap(px(6.));
                        for (o_idx, opt) in options.iter().enumerate() {
                            let active = opt.value == current;
                            let fkey = field.key.clone();
                            let val = opt.value.clone();
                            let opt_lbl = if opt.label.trim().is_empty() {
                                opt.value.clone()
                            } else {
                                opt.label.clone()
                            };
                            pills =
                                pills.child(
                                    Button::new(SharedString::from(format!(
                                        "pt-sel-{}-{o_idx}",
                                        field.key
                                    )))
                                    .label(opt_lbl)
                                    .when(active, |b| b.primary())
                                    .when(!active, |b| b.outline())
                                    .compact()
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if let Some(obj) = this.settings_draft.as_object_mut() {
                                            obj.insert(fkey.clone(), json!(val.clone()));
                                        }
                                        cx.notify();
                                    })),
                                );
                        }
                        form_card = form_card
                            .child(field_label(lbl, field.description.as_deref(), cx))
                            .child(pills);
                    }
                    FieldKind::MultiSelect { options } => {
                        let cur_set: Vec<String> = self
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
                        let mut checks = div().flex().flex_wrap().gap(px(10.));
                        for (o_idx, opt) in options.iter().enumerate() {
                            let is_on = cur_set.iter().any(|x| x == &opt.value);
                            let fkey = field.key.clone();
                            let val = opt.value.clone();
                            let opt_lbl = if opt.label.trim().is_empty() {
                                opt.value.clone()
                            } else {
                                opt.label.clone()
                            };
                            checks =
                                checks.child(
                                    Checkbox::new(SharedString::from(format!(
                                        "pt-msel-{}-{o_idx}",
                                        field.key
                                    )))
                                    .label(opt_lbl)
                                    .checked(is_on)
                                    .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                                        if let Some(obj) = this.settings_draft.as_object_mut() {
                                            let mut arr: Vec<String> = obj
                                                .get(&fkey)
                                                .and_then(Value::as_array)
                                                .map(|a| {
                                                    a.iter()
                                                        .filter_map(Value::as_str)
                                                        .map(str::to_string)
                                                        .collect()
                                                })
                                                .unwrap_or_default();
                                            if *checked && !arr.iter().any(|x| x == &val) {
                                                arr.push(val.clone());
                                            } else if !*checked {
                                                arr.retain(|x| x != &val);
                                            }
                                            obj.insert(fkey.clone(), json!(arr));
                                        }
                                        cx.notify();
                                    })),
                                );
                        }
                        form_card = form_card
                            .child(field_label(lbl, field.description.as_deref(), cx))
                            .child(checks);
                    }
                    FieldKind::Secret { .. } => {
                        let shell_weak = self.shell.clone();
                        form_card = form_card.child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(px(10.))
                                .child(field_label(lbl, Some("在「密钥与接入」中加密管理"), cx))
                                .child(
                                    Button::new(SharedString::from(format!(
                                        "pt-goto-secret-{}",
                                        field.key
                                    )))
                                    .label("管理密钥")
                                    .outline()
                                    .compact()
                                    .on_click(
                                        move |_, _, cx| {
                                            if let Some(shell) = shell_weak.upgrade() {
                                                shell.update(cx, |this, cx| {
                                                    this.models_ui.borrow_mut().provider_tab =
                                                        ProviderDetailTab::Keys;
                                                    cx.notify();
                                                });
                                            }
                                        },
                                    ),
                                ),
                        );
                    }
                    FieldKind::AllowHosts => {}
                    _ => {
                        if let Some(inp) = self.field_inputs.get(&field.key) {
                            form_card = form_card
                                .child(field_label(lbl, field.description.as_deref(), cx))
                                .child(Input::new(inp));
                        }
                    }
                }
            }
        }

        if let Some(h_in) = &self.granted_hosts_input {
            form_card = form_card
                .child(field_label(
                    "允许访问的域名",
                    Some("多个域名或局域网 IP 用逗号分隔"),
                    cx,
                ))
                .child(Input::new(h_in));
        }

        form_card.child(
            div()
                .pt(px(4.))
                .flex()
                .items_center()
                .justify_between()
                .child(if has_advanced_fields {
                    Button::new("pt-toggle-advanced")
                        .label(if self.show_advanced {
                            "收起高级参数"
                        } else {
                            "显示高级参数"
                        })
                        .ghost()
                        .compact()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.show_advanced = !this.show_advanced;
                            cx.notify();
                        }))
                        .into_any_element()
                } else {
                    div().into_any_element()
                })
                .child(
                    Button::new("pt-save-detail")
                        .label(if self.saving {
                            "保存中…"
                        } else {
                            "保存连接设置"
                        })
                        .primary()
                        .compact()
                        .disabled(self.saving)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.save_detail(window, cx);
                        })),
                ),
        )
    }

    pub(super) fn render_custom_instances_section(&self, p: &Palette, cx: &App) -> Div {
        let hover_bg = state_layer_hover(p, false);
        let pid_add = self.snap.plugin_id.clone();
        let shell_add = self.shell.clone();
        let mut custom_box = tonal_section(p).overflow_hidden();
        if self.snap.custom_instances.is_empty() {
            custom_box = custom_box.p(px(14.)).child(text(
                type_scale::SUB,
                p.text_secondary,
                "尚未添加自定义接口。可添加任意兼容 OpenAI、Claude 或 Gemini 格式的第三方或局域网模型服务。",
            ));
        } else {
            for (idx, inst) in self.snap.custom_instances.iter().enumerate() {
                let inst_edit = inst.clone();
                let pid_edit = self.snap.plugin_id.clone();
                let pid_del = self.snap.plugin_id.clone();
                let id_del = inst.id.clone();
                let id_confirm = inst.id.clone();
                let shell_edit = self.shell.clone();
                let shell_del = self.shell.clone();
                let shell_confirm = self.shell.clone();
                let shell_cancel = self.shell.clone();
                let confirming = self.snap.pending_delete_std.as_deref() == Some(inst.id.as_str());

                custom_box =
                    custom_box.child(
                        div()
                            .px(px(14.))
                            .py(px(10.))
                            .when(idx > 0, |d| d.border_t_1().border_color(c(p.hairline)))
                            .hover(move |d| d.bg(hover_bg))
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(10.))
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
                                                text(
                                                    type_scale::BODY,
                                                    p.text_primary,
                                                    inst.label.clone(),
                                                )
                                                .font_weight(weight(600)),
                                            )
                                            .child(subtle_pill(
                                                p,
                                                format_protocols_line(std::slice::from_ref(
                                                    &inst.protocol,
                                                )),
                                            )),
                                    )
                                    .child(mono(p.text_secondary, inst.base_url.clone(), cx)),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.))
                                    .child(
                                        Button::new(SharedString::from(format!(
                                            "pt-std-edit-{idx}"
                                        )))
                                        .label("编辑")
                                        .ghost()
                                        .compact()
                                        .on_click(
                                            move |_, _, cx| {
                                                if let Some(shell) = shell_edit.upgrade() {
                                                    shell.update(cx, |this, cx| {
                                                        this.open_custom_std_modal(
                                                            pid_edit.clone(),
                                                            Some(inst_edit.clone()),
                                                            cx,
                                                        );
                                                    });
                                                }
                                            },
                                        ),
                                    )
                                    .when(!confirming, |d| {
                                        d.child(
                                            Button::new(SharedString::from(format!(
                                                "pt-std-del-{idx}"
                                            )))
                                            .label("删除")
                                            .danger()
                                            .ghost()
                                            .compact()
                                            .on_click(move |_, _, cx| {
                                                if let Some(shell) = shell_del.upgrade() {
                                                    shell.update(cx, |this, cx| {
                                                        this.models_ui
                                                            .borrow_mut()
                                                            .pending_delete_std_instance =
                                                            Some(id_del.clone());
                                                        cx.notify();
                                                    });
                                                }
                                            }),
                                        )
                                    })
                                    .when(confirming, |d| {
                                        d.child(
                                            Button::new(SharedString::from(format!(
                                                "pt-std-del-confirm-{idx}"
                                            )))
                                            .label("确认删除")
                                            .danger()
                                            .compact()
                                            .on_click(move |_, _, cx| {
                                                if let Some(shell) = shell_confirm.upgrade() {
                                                    shell.update(cx, |this, cx| {
                                                        delete_custom_std_instance(
                                                            this,
                                                            pid_del.clone(),
                                                            id_confirm.clone(),
                                                            cx,
                                                        );
                                                    });
                                                }
                                            }),
                                        )
                                        .child(
                                            Button::new(SharedString::from(format!(
                                                "pt-std-del-cancel-{idx}"
                                            )))
                                            .label("取消")
                                            .ghost()
                                            .compact()
                                            .on_click(move |_, _, cx| {
                                                if let Some(shell) = shell_cancel.upgrade() {
                                                    shell.update(cx, |this, cx| {
                                                        this.models_ui
                                                            .borrow_mut()
                                                            .pending_delete_std_instance = None;
                                                        cx.notify();
                                                    });
                                                }
                                            }),
                                        )
                                    }),
                            ),
                    );
            }
        }

        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(section_heading(
                p,
                IconName::Globe,
                format!("自定义接口（{}）", self.snap.custom_instances.len()),
                Some(
                    Button::new("pt-std-add")
                        .label("+ 添加自定义接口")
                        .outline()
                        .compact()
                        .on_click(move |_, _, cx| {
                            if let Some(shell) = shell_add.upgrade() {
                                shell.update(cx, |this, cx| {
                                    this.open_custom_std_modal(pid_add.clone(), None, cx);
                                });
                            }
                        })
                        .into_any_element(),
                ),
            ))
            .child(custom_box)
    }
}
