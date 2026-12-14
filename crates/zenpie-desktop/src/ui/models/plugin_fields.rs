//! Inline `zenpie-decl 1.1` `ConfigSchema` field renderer and custom endpoints table for
//! `ProviderPluginTabState` (`连接设置与诊断`).

use cpui::{Container, Ui};
use cpui_icons::IconName;
use serde_json::{Value, json};
use tokio::sync::mpsc::UnboundedSender;
use zenpie_decl::{FieldKind, FieldSpec};

use super::plugin_tab::{PluginTabAction, PluginTabSnapshot, ProviderPluginTabState};
use crate::session::Command;
use crate::tokens::{Palette, size, type_scale};
use crate::ui::components::{
    c, c_alpha, hairline_h, label, mono_text, pointer_on_hover, section_heading, state_layer_hover,
    subtle_pill, weight,
};
use crate::ui::key_sheet::format_protocols_line;

const FORM_LABEL_COL_W: f32 = 176.0;

#[cfg(test)]
std::thread_local! {
    pub(super) static LAST_PROTOCOL_PILLS: std::cell::RefCell<Vec<(String, cpui::Rect)>> = const { std::cell::RefCell::new(Vec::new()) };
}

pub(super) fn soft_card<'u, 'a>(ui: &'u mut Ui<'a>, p: &Palette) -> Container<'u, 'a> {
    let alpha = if p.is_translucent() { 0.72 } else { 1.0 };
    let surface = if p.is_dark() {
        p.surface_container
    } else {
        p.surface_container_low
    };
    ui.column()
        .w_fill()
        .rounded(size::CARD_RADIUS)
        .bg(c_alpha(surface, alpha))
        .border(1.0, c(p.hairline))
}

pub(super) fn card_chip_bg(p: &Palette) -> u32 {
    if p.is_dark() {
        p.surface_container_high
    } else {
        p.canvas
    }
}

pub(super) fn normalize_selectable_protocol(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "openai_responses" | "openai-responses" | "responses" => "openai_responses",
        "anthropic" | "anthropic_messages" | "anthropic-messages" | "messages" => "anthropic",
        "gemini" | "google" | "google_gemini" | "google-gemini" => "gemini",
        _ => "openai",
    }
}

pub(super) fn selectable_provider_protocols(
    protocols: &[String],
) -> Vec<(&'static str, &'static str)> {
    let mut out: Vec<(&'static str, &'static str)> = Vec::new();
    for raw in protocols {
        let item = match raw.trim().to_ascii_lowercase().as_str() {
            "openai" | "openai_chat" | "openai-chat" | "chat" | "chat_completions"
            | "chat.completions" => ("openai", "OpenAI Chat"),
            "openai_responses" | "openai-responses" | "responses" => {
                ("openai_responses", "OpenAI Responses")
            }
            "anthropic" | "anthropic_messages" | "anthropic-messages" | "messages" => {
                ("anthropic", "Anthropic Messages")
            }
            "gemini" | "google" | "google_gemini" | "google-gemini" => ("gemini", "Google Gemini"),
            _ => continue,
        };
        if !out.iter().any(|(k, _)| *k == item.0) {
            out.push(item);
        }
    }
    out
}

pub(super) fn render_protocol_card(
    ui: &mut Ui<'_>,
    p: &Palette,
    snap: &PluginTabSnapshot,
) -> Option<PluginTabAction> {
    let choices = selectable_provider_protocols(&snap.active_protocols);
    if choices.len() < 2 {
        #[cfg(test)]
        LAST_PROTOCOL_PILLS.with(|slot| slot.borrow_mut().clear());
        return None;
    }

    let current_proto = snap
        .preferred_protocol
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("auto"))
        .map(normalize_selectable_protocol);
    let hover_bg = state_layer_hover(p, false);
    let chip_bg = card_chip_bg(p);
    let mut action: Option<PluginTabAction> = None;
    #[cfg(test)]
    let mut rendered_pills: Vec<(String, cpui::Rect)> = Vec::new();

    soft_card(ui, p).p(20.0).gap(12.0).children(|ui| {
        ui.column().w_fill().gap(4.0).children(|ui| {
            ui.row()
                .w_fill()
                .items_center()
                .justify_between()
                .gap(12.0)
                .children(|ui| {
                    label(ui, type_scale::GROUP, p.text_primary, "使用协议");
                    label(ui, type_scale::CAPTION, p.text_tertiary, "即时生效");
                });
            label(
                ui,
                type_scale::CAPTION,
                p.text_secondary,
                "默认按模型能力自动匹配原生协议，也可手动指定上游调用格式。",
            );
        });

        ui.flow().w_fill().gap(8.0).children(|ui| {
            let mut render_pill =
                |ui: &mut Ui<'_>, title: &str, value: Option<&str>, active: bool| {
                    let (_, resp) = ui
                        .row()
                        .h(32.0)
                        .px(12.0)
                        .gap(6.0)
                        .rounded(size::COMPACT_TRACK_RADIUS)
                        .bg(c(if active { p.primary_container } else { chip_bg }))
                        .border(1.0, c(if active { p.accent } else { p.hairline }))
                        .when(!active, |r| r.hover(|h| h.bg(hover_bg)))
                        .items_center()
                        .children_with_response(|ui| {
                            if active {
                                ui.icon(IconName::Check)
                                    .size(12.0)
                                    .text_color(c(p.accent_text));
                            }
                            label(
                                ui,
                                type_scale::SUB,
                                if active {
                                    p.accent_text
                                } else {
                                    p.text_primary
                                },
                                title,
                            )
                            .font_weight(weight(if active {
                                600
                            } else {
                                500
                            }));
                        });
                    #[cfg(test)]
                    rendered_pills.push((title.to_string(), resp.rect()));
                    pointer_on_hover(ui, &resp);
                    if resp.clicked() && !active {
                        action = Some(PluginTabAction::SetPreferredProtocol {
                            plugin_id: snap.plugin_id.clone(),
                            provider_id: snap.active_provider_id.clone(),
                            protocol: value.map(str::to_string),
                        });
                    }
                };
            render_pill(ui, "自动匹配", None, current_proto.is_none());
            for (wire, title) in &choices {
                let active = current_proto == Some(*wire);
                render_pill(ui, title, Some(wire), active);
            }
        });
    });

    #[cfg(test)]
    LAST_PROTOCOL_PILLS.with(|slot| *slot.borrow_mut() = rendered_pills);
    action
}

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
    fn render_single_schema_field(&mut self, ui: &mut Ui<'_>, p: &Palette, field: &FieldSpec) {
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
                    .gap(16.0)
                    .children(|ui| {
                        ui.column().w_fill().min_w(0.0).gap(3.0).children(|ui| {
                            label(ui, type_scale::BODY, p.text_primary, lbl)
                                .font_weight(weight(500));
                            if let Some(desc) = &field.description {
                                label(ui, type_scale::CAPTION, p.text_secondary, desc);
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
                ui.row().w_fill().items_start().gap(16.0).children(|ui| {
                    ui.column()
                        .w(FORM_LABEL_COL_W)
                        .pt(6.0)
                        .gap(2.0)
                        .children(|ui| {
                            label(ui, type_scale::BODY, p.text_primary, lbl)
                                .font_weight(weight(500));
                        });
                    ui.column().w_fill().min_w(0.0).gap(6.0).children(|ui| {
                        ui.flow().w_fill().gap(6.0).children(|ui| {
                            for opt in options {
                                let active = opt.value == current;
                                let opt_lbl = if opt.label.trim().is_empty() {
                                    opt.value.as_str()
                                } else {
                                    opt.label.as_str()
                                };
                                let btn = ui.button(opt_lbl);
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
                        if let Some(desc) = &field.description {
                            label(ui, type_scale::CAPTION, p.text_secondary, desc);
                        }
                    });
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
                ui.row().w_fill().items_start().gap(16.0).children(|ui| {
                    ui.column()
                        .w(FORM_LABEL_COL_W)
                        .pt(4.0)
                        .gap(2.0)
                        .children(|ui| {
                            label(ui, type_scale::BODY, p.text_primary, lbl)
                                .font_weight(weight(500));
                        });
                    ui.column().w_fill().min_w(0.0).gap(6.0).children(|ui| {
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
                        if let Some(desc) = &field.description {
                            label(ui, type_scale::CAPTION, p.text_secondary, desc);
                        }
                    });
                });
            }
            FieldKind::Secret { .. } | FieldKind::AllowHosts => {}
            FieldKind::MultilineText | FieldKind::JsonObject => {
                let buf = self.field_texts.entry(field.key.clone()).or_default();
                ui.row().w_fill().items_start().gap(16.0).children(|ui| {
                    ui.column().w(FORM_LABEL_COL_W).pt(6.0).children(|ui| {
                        label(ui, type_scale::BODY, p.text_primary, lbl).font_weight(weight(500));
                    });
                    ui.column().w_fill().min_w(0.0).gap(4.0).children(|ui| {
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
                        if let Some(desc) = &field.description {
                            label(ui, type_scale::CAPTION, p.text_secondary, desc);
                        }
                    });
                });
            }
            FieldKind::Integer { .. } | FieldKind::Number { .. } => {
                let buf = self.field_texts.entry(field.key.clone()).or_default();
                ui.row().w_fill().items_center().gap(16.0).children(|ui| {
                    ui.column().w(FORM_LABEL_COL_W).children(|ui| {
                        label(ui, type_scale::BODY, p.text_primary, lbl).font_weight(weight(500));
                    });
                    ui.row()
                        .w_fill()
                        .min_w(0.0)
                        .items_center()
                        .gap(10.0)
                        .children(|ui| {
                            ui.row().w(140.0).children(|ui| {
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
                            });
                            if let Some(desc) = &field.description {
                                label(ui, type_scale::CAPTION, p.text_secondary, desc);
                            }
                        });
                });
            }
            _ => {
                let buf = self.field_texts.entry(field.key.clone()).or_default();
                ui.row().w_fill().items_start().gap(16.0).children(|ui| {
                    ui.column().w(FORM_LABEL_COL_W).pt(7.0).children(|ui| {
                        label(ui, type_scale::BODY, p.text_primary, lbl).font_weight(weight(500));
                    });
                    ui.column().w_fill().min_w(0.0).gap(4.0).children(|ui| {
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
                        if let Some(desc) = &field.description {
                            label(ui, type_scale::CAPTION, p.text_secondary, desc);
                        }
                    });
                });
            }
        });
    }

    pub(super) fn render_schema_form_card(
        &mut self,
        ui: &mut Ui<'_>,
        p: &Palette,
        tx: &UnboundedSender<Command>,
        snap: &PluginTabSnapshot,
    ) {
        let mut save_clicked = false;
        let mut reset_clicked = false;
        let mut remove_host: Option<String> = None;
        let mut add_host_now = false;
        let saving = self.is_saving();

        let schema_fields: Vec<FieldSpec> = snap
            .describe
            .as_ref()
            .and_then(|d| d.config_schema.as_ref())
            .map(|s| s.fields.clone())
            .unwrap_or_default();
        let is_managed_elsewhere =
            |kind: &FieldKind| matches!(kind, FieldKind::AllowHosts | FieldKind::Secret { .. });
        let basic_fields: Vec<&FieldSpec> = schema_fields
            .iter()
            .filter(|f| {
                !f.advanced
                    && !is_managed_elsewhere(&f.kind)
                    && field_is_visible(&self.settings_draft, f)
            })
            .collect();
        let advanced_fields: Vec<&FieldSpec> = schema_fields
            .iter()
            .filter(|f| {
                f.advanced
                    && !is_managed_elsewhere(&f.kind)
                    && field_is_visible(&self.settings_draft, f)
            })
            .collect();

        let granted_hosts: Vec<String> = self
            .granted_hosts_text
            .split([',', '\n', ' '])
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect();

        let chip_bg = card_chip_bg(p);

        soft_card(ui, p).p(20.0).gap(16.0).children(|ui| {
            label(ui, type_scale::GROUP, p.text_primary, "连接参数");

            if !basic_fields.is_empty() {
                ui.column().w_fill().gap(16.0).children(|ui| {
                    for field in &basic_fields {
                        self.render_single_schema_field(ui, p, field);
                    }
                });
                hairline_h(ui, p);
            }

            // Network domain allowlist aligned on the same 2-column rhythm for calm scanability
            ui.row().w_fill().items_start().gap(16.0).children(|ui| {
                ui.column()
                    .w(FORM_LABEL_COL_W)
                    .pt(4.0)
                    .gap(3.0)
                    .children(|ui| {
                        label(ui, type_scale::BODY, p.text_primary, "允许访问的域名")
                            .font_weight(weight(500));
                        label(
                            ui,
                            type_scale::CAPTION,
                            p.text_secondary,
                            "按最小权限原则，仅放行以下域名访问",
                        );
                    });

                ui.flow().w_fill().min_w(0.0).gap(8.0).children(|ui| {
                    for builtin_host in &snap.manifest_allow_hosts {
                        ui.row()
                            .min_h(32.0)
                            .px(10.0)
                            .py(4.0)
                            .gap(6.0)
                            .rounded(size::COMPACT_TRACK_RADIUS)
                            .bg(c(chip_bg))
                            .border(1.0, c(p.hairline))
                            .items_center()
                            .children(|ui| {
                                mono_text(ui, p.text_primary, builtin_host);
                                ui.row()
                                    .px(5.0)
                                    .py(1.0)
                                    .rounded(4.0)
                                    .bg(c(p.surface_container_high))
                                    .items_center()
                                    .children(|ui| {
                                        label(ui, type_scale::CAPTION, p.text_tertiary, "内置");
                                    });
                            });
                    }

                    for host in &granted_hosts {
                        if snap
                            .manifest_allow_hosts
                            .iter()
                            .any(|b| b.eq_ignore_ascii_case(host))
                        {
                            continue;
                        }
                        let host_owned = host.clone();
                        let (_, chip_resp) = ui
                            .row()
                            .min_h(32.0)
                            .px(10.0)
                            .py(4.0)
                            .gap(6.0)
                            .rounded(size::COMPACT_TRACK_RADIUS)
                            .bg(c(p.primary_container))
                            .border(1.0, c(p.accent))
                            .items_center()
                            .children_with_response(|ui| {
                                mono_text(ui, p.accent_text, host);
                                label(ui, type_scale::CAPTION, p.accent_text, "×")
                                    .font_weight(weight(600));
                            });
                        pointer_on_hover(ui, &chip_resp);
                        if chip_resp.clicked() {
                            remove_host = Some(host_owned);
                        }
                    }

                    if self.adding_host {
                        ui.row().items_center().flex_wrap().gap(6.0).children(|ui| {
                            ui.row().w(210.0).children(|ui| {
                                let input = ui
                                    .text_input(&mut self.new_host_input)
                                    .placeholder("例如 api.example.com")
                                    .autofocus()
                                    .w_fill();
                                if input.submitted() {
                                    add_host_now = true;
                                }
                            });
                            if ui.button("添加").primary().clicked() {
                                add_host_now = true;
                            }
                            if ui.button("取消").ghost().clicked() {
                                self.adding_host = false;
                                self.new_host_input.clear();
                            }
                        });
                    } else if ui.button("+ 添加域名").outline().clicked() {
                        self.adding_host = true;
                    }
                });
            });

            // Collapsible advanced fields with subtle count cue
            if !advanced_fields.is_empty() {
                hairline_h(ui, p);
                ui.column().w_fill().gap(14.0).children(|ui| {
                    let (_, adv_resp) =
                        ui.row()
                            .items_center()
                            .gap(6.0)
                            .children_with_response(|ui| {
                                ui.icon(if self.show_advanced {
                                    IconName::ChevronDown
                                } else {
                                    IconName::ChevronRight
                                })
                                .size(14.0)
                                .text_color(c(p.text_secondary));
                                label(ui, type_scale::BODY, p.text_primary, "高级选项")
                                    .font_weight(weight(500));
                                label(
                                    ui,
                                    type_scale::CAPTION,
                                    p.text_tertiary,
                                    format!("{} 项", advanced_fields.len()),
                                );
                            });
                    pointer_on_hover(ui, &adv_resp);
                    if adv_resp.clicked() {
                        self.show_advanced = !self.show_advanced;
                    }

                    if self.show_advanced {
                        for field in &advanced_fields {
                            self.render_single_schema_field(ui, p, field);
                        }
                    }
                });
            }

            // Card footer: Reset + Save
            hairline_h(ui, p);
            ui.row().w_fill().justify_end().gap(8.0).children(|ui| {
                if ui.button("恢复默认").outline().disabled(saving).clicked() {
                    reset_clicked = true;
                }
                if ui
                    .button(if saving {
                        "保存中…"
                    } else {
                        "保存设置"
                    })
                    .primary()
                    .loading(saving)
                    .clicked()
                {
                    save_clicked = true;
                }
            });
        });

        if let Some(host_to_del) = remove_host {
            let next: Vec<String> = granted_hosts
                .into_iter()
                .filter(|h| !h.eq_ignore_ascii_case(&host_to_del))
                .collect();
            self.granted_hosts_text = next.join(", ");
        } else if add_host_now {
            let candidate = self.new_host_input.trim().to_string();
            if !candidate.is_empty() {
                let mut next = granted_hosts;
                for part in candidate.split([',', '\n', ' ']) {
                    let trimmed = part.trim();
                    if !trimmed.is_empty() && !next.iter().any(|h| h.eq_ignore_ascii_case(trimmed))
                    {
                        next.push(trimmed.to_string());
                    }
                }
                self.granted_hosts_text = next.join(", ");
                self.new_host_input.clear();
                self.adding_host = false;
            }
        }

        if reset_clicked {
            self.reset_draft_to_defaults(snap);
        } else if save_clicked {
            self.save_detail(tx, snap);
        }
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
                format!("自定义供应商（{}）", snap.custom_instances.len()),
                |ui| {
                    if ui.button("+ 添加自定义供应商").outline().clicked() {
                        action = Some(PluginTabAction::OpenCustomStd {
                            plugin_id: snap.plugin_id.clone(),
                            existing: None,
                        });
                    }
                },
            );

            if snap.custom_instances.is_empty() {
                soft_card(ui, p).p(16.0).children(|ui| {
                    label(
                        ui,
                        type_scale::SUB,
                        p.text_secondary,
                        "尚未添加自定义供应商。可添加任意兼容 OpenAI Chat、OpenAI Responses、Anthropic Messages 或 Google Gemini 协议的第三方或局域网模型服务。",
                    );
                });
            } else {
                soft_card(ui, p).children(|ui| {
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
                                    ui.column().w_fill().min_w(0.0).gap(2.0).children(|ui| {
                                        ui.row().items_center().flex_wrap().gap(8.0).children(|ui| {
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
                                        if ui.button("编辑").ghost().clicked() {
                                            action = Some(PluginTabAction::OpenCustomStd {
                                                plugin_id: snap.plugin_id.clone(),
                                                existing: Some(inst.clone()),
                                            });
                                        }
                                        if confirming {
                                            if ui.button("确认删除").danger().clicked() {
                                                action = Some(PluginTabAction::ConfirmDeleteStd {
                                                    plugin_id: snap.plugin_id.clone(),
                                                    instance_id: inst.id.clone(),
                                                });
                                            }
                                            if ui.button("取消").ghost().clicked() {
                                                action = Some(PluginTabAction::SetPendingDeleteStd(
                                                    None,
                                                ));
                                            }
                                        } else if ui
                                            .button("删除")
                                            .danger()
                                            .ghost()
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
