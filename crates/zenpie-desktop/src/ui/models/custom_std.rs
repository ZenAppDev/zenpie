//! Custom endpoint editor (`480px` modal dialog, dynamic `plugin_id`, plugin-supplied
//! quick templates via `list_presets`, and 2-step delete confirmation).

use cpui::{Color, Ui};
use cpui_icons::IconName;
use serde_json::{Value, json};
use tokio::sync::mpsc::UnboundedSender;
use tokio::sync::oneshot;
use zenpie_api::AddPoolKeyRequest;

use super::catalog::canonical_provider_protocol_key;
use crate::hub::{CustomProviderPresetsMeta, ProviderStdInstance, Request};
use crate::plugins::{PluginDrawerRequest, PluginDrawerResponse, PluginHost};
use crate::session::Command;
use crate::tokens::{Palette, size, type_scale};
use crate::ui::components::{c, hairline_h, label, pointer_on_hover, state_layer_hover, weight};
use crate::ui::key_sheet::{PendingHubCall, sheet_error_box};

const CUSTOM_STD_DIALOG_KEY: &str = "provider-custom-std-modal";

const FALLBACK_PROTOCOL_IDS: [&str; 4] = ["openai", "openai_responses", "anthropic", "gemini"];
const FALLBACK_PROTOCOL_LABELS: [&str; 4] = [
    "OpenAI Chat",
    "OpenAI Responses",
    "Anthropic Messages",
    "Google Gemini",
];

fn render_protocol_segment(
    ui: &mut Ui<'_>,
    p: &Palette,
    options: &[&str],
    selected: usize,
) -> Option<usize> {
    let mut picked = None;
    let hover_bg = state_layer_hover(p, false);
    let thumb_spec = p.shadow_thumb_spec()[0];
    let thumb_shadow_color = Color::hex(0x000000).alpha(thumb_spec.alpha);

    ui.row()
        .w_fill()
        .p(size::TRACK_PADDING)
        .gap(4.0)
        .flex_wrap()
        .rounded(size::TRACK_RADIUS)
        .bg(c(p.segment_track))
        .items_center()
        .children(|ui| {
            for (i, opt) in options.iter().enumerate() {
                let active = i == selected;
                let fg = if active {
                    p.text_primary
                } else {
                    p.text_secondary
                };
                let (_, resp) =
                    ui.row()
                        .min_h(30.0)
                        .px(9.0)
                        .py(4.0)
                        .rounded(size::CONTROL_RADIUS)
                        .center()
                        .when(active, |r| {
                            r.bg(c(p.segment_thumb)).shadow(
                                thumb_spec.blur,
                                thumb_spec.offset_y,
                                thumb_shadow_color,
                            )
                        })
                        .when(!active, |r| r.hover(|s| s.bg(hover_bg)))
                        .children_with_response(|ui| {
                            label(ui, type_scale::CAPTION, fg, opt)
                                .font_weight(weight(if active { 600 } else { 500 }));
                        });
                pointer_on_hover(ui, &resp);
                if resp.clicked() && !active {
                    picked = Some(i);
                }
            }
        });

    picked
}

fn render_optional_field_label(
    ui: &mut Ui<'_>,
    p: &Palette,
    title: &str,
    right_hint: Option<&str>,
) {
    ui.row()
        .w_fill()
        .items_center()
        .justify_between()
        .gap(8.0)
        .children(|ui| {
            ui.row().items_center().gap(4.0).children(|ui| {
                label(ui, type_scale::SUB, p.text_primary, title).font_weight(weight(500));
                label(ui, type_scale::CAPTION, p.text_tertiary, "（选填）");
            });
            if let Some(hint) = right_hint {
                label(ui, type_scale::CAPTION, p.text_secondary, hint);
            }
        });
}

fn slugify_ascii_id(input: &str) -> String {
    let mut out = String::new();
    let mut prev_dash = false;
    for ch in input.trim().chars() {
        let lower = ch.to_ascii_lowercase();
        if lower.is_ascii_alphanumeric() {
            out.push(lower);
            prev_dash = false;
        } else if (lower == '-' || lower == '_' || lower.is_whitespace() || lower == '.')
            && !out.is_empty()
            && !prev_dash
        {
            out.push(if lower == '_' { '_' } else { '-' });
            prev_dash = true;
        }
    }
    out.trim_matches(['-', '_']).to_string()
}

/// Automatically derive a clean lowercase endpoint ID from explicit ID, display name, or URL host.
pub(super) fn derive_std_instance_id(raw_id: &str, label_txt: &str, base_url: &str) -> String {
    let explicit = raw_id.trim().to_ascii_lowercase();
    if !explicit.is_empty() {
        return explicit;
    }
    let from_label = slugify_ascii_id(label_txt);
    if !from_label.is_empty() {
        return from_label;
    }
    let trimmed = base_url.trim();
    let rest = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))
        .unwrap_or(trimmed);
    let host = rest
        .split(['/', '?', '#'])
        .next()
        .unwrap_or_default()
        .rsplit('@')
        .next()
        .unwrap_or_default()
        .split(':')
        .next()
        .unwrap_or_default();
    let host = host.strip_prefix("api.").unwrap_or(host);
    let primary_label = host.split('.').next().unwrap_or_default();
    slugify_ascii_id(primary_label)
}

pub(super) enum CustomStdOutcome {
    SelectGroup(String),
    DeleteFailed(String),
}

#[derive(Debug)]
struct InitialKeyDraft {
    plugin: String,
    pool: String,
    secret: String,
}

#[derive(Debug)]
struct PendingAfterSave {
    group_key: String,
    initial_key: Option<InitialKeyDraft>,
}

#[derive(Debug)]
struct PendingProtocolsPatch {
    plugin_id: String,
    instance_id: String,
    protocols: Vec<String>,
}

/// Persistent state for the `480px` custom endpoint editor dialog.
#[derive(Debug, Default)]
pub(super) struct ProviderStdOverlayState {
    is_open: bool,
    opened_in_ui: bool,
    target_plugin_id: String,
    is_new: bool,
    protocol: String,
    protocols: Vec<String>,
    id_text: String,
    label_text: String,
    base_url_text: String,
    secret_text: String,
    pending_save: Option<PendingHubCall>,
    pending_proto_load: Option<oneshot::Receiver<Result<PluginDrawerResponse, String>>>,
    pending_proto_save: Option<oneshot::Receiver<Result<PluginDrawerResponse, String>>>,
    pending_proto_patch: Option<PendingProtocolsPatch>,
    pending_key_save: Option<PendingHubCall>,
    pending_after_save: Option<PendingAfterSave>,
    pending_delete: Option<PendingHubCall>,
    error: Option<String>,
}

impl ProviderStdOverlayState {
    pub(super) fn is_open(&self) -> bool {
        self.is_open
    }

    pub(super) fn target_plugin_id(&self) -> &str {
        &self.target_plugin_id
    }

    #[cfg(test)]
    pub(super) fn select_template_for_test(&mut self, id: &str, label: &str, base_url: &str) {
        self.id_text = id.to_string();
        self.label_text = label.to_string();
        self.base_url_text = base_url.to_string();
    }

    pub(super) fn open(&mut self, target_plugin_id: String, existing: Option<ProviderStdInstance>) {
        self.open_with_protocols(target_plugin_id, existing, Vec::new());
    }

    pub(super) fn open_with_protocols(
        &mut self,
        target_plugin_id: String,
        existing: Option<ProviderStdInstance>,
        existing_protocols: Vec<String>,
    ) {
        self.target_plugin_id = target_plugin_id.trim().to_string();
        self.is_new = existing.is_none();
        self.protocol = existing
            .as_ref()
            .map(|e| canonical_provider_protocol_key(&e.protocol))
            .filter(|p| !p.is_empty())
            .unwrap_or_else(|| "openai".into());
        let mut protos = Vec::new();
        protos.push(self.protocol.clone());
        for p in existing_protocols {
            let norm = canonical_provider_protocol_key(&p);
            if !norm.is_empty() && !protos.contains(&norm) {
                protos.push(norm);
            }
        }
        self.protocols = protos;
        match existing {
            Some(inst) => {
                self.id_text = inst.id;
                self.label_text = inst.label;
                self.base_url_text = inst.base_url;
            }
            None => {
                self.id_text.clear();
                self.label_text.clear();
                self.base_url_text.clear();
            }
        }
        self.secret_text.clear();
        self.is_open = true;
        self.opened_in_ui = false;
        self.pending_save = None;
        self.pending_proto_load = None;
        self.pending_proto_save = None;
        self.pending_proto_patch = None;
        self.pending_key_save = None;
        self.pending_after_save = None;
        self.error = None;
    }

    pub(super) fn start_delete(
        &mut self,
        tx: &UnboundedSender<Command>,
        plugin_id: String,
        instance_id: String,
    ) {
        self.pending_delete = Some(PendingHubCall::start(
            tx,
            Request::DeleteProviderStdInstance {
                plugin_id,
                id: instance_id,
            },
        ));
    }

    fn close(&mut self, ui: &mut Ui<'_>) {
        ui.close_dialog(CUSTOM_STD_DIALOG_KEY);
        self.is_open = false;
        self.opened_in_ui = false;
        self.pending_save = None;
        self.pending_proto_load = None;
        self.pending_proto_save = None;
        self.pending_proto_patch = None;
        self.pending_key_save = None;
        self.pending_after_save = None;
    }

    fn finish_after_instance_saved(
        &mut self,
        ui: &mut Ui<'_>,
        tx: &UnboundedSender<Command>,
        outcome: &mut Option<CustomStdOutcome>,
    ) -> bool {
        if let Some(after) = self.pending_after_save.take() {
            *outcome = Some(CustomStdOutcome::SelectGroup(after.group_key));
            if let Some(key) = after.initial_key {
                self.pending_key_save = Some(PendingHubCall::start(
                    tx,
                    Request::AddPoolKey {
                        plugin: key.plugin,
                        pool: key.pool,
                        req: AddPoolKeyRequest {
                            label: "default".into(),
                            secret: key.secret,
                            weight: 1,
                            priority: 0,
                        },
                    },
                ));
                return false;
            }
        }
        self.close(ui);
        true
    }

    pub(super) fn render(
        &mut self,
        ui: &mut Ui<'_>,
        p: &Palette,
        tx: &UnboundedSender<Command>,
        presets: Option<&CustomProviderPresetsMeta>,
    ) -> Option<CustomStdOutcome> {
        let mut outcome = None;

        // Poll background delete even when dialog is closed
        if let Some(call) = self.pending_delete.as_mut()
            && let Some(res) = call.poll(ui)
        {
            self.pending_delete = None;
            if let Err(err) = res {
                outcome = Some(CustomStdOutcome::DeleteFailed(format!(
                    "删除自定义接口失败：{err}"
                )));
            }
        }

        if !self.is_open {
            return outcome;
        }

        if let Some(call) = self.pending_save.as_mut()
            && let Some(res) = call.poll(ui)
        {
            self.pending_save = None;
            match res {
                Ok(_) => {
                    if let Some(patch) = self.pending_proto_patch.as_ref() {
                        let (reply, rx) = oneshot::channel();
                        if tx
                            .send(Command::PluginAction {
                                request: Box::new(PluginDrawerRequest::LoadDetail {
                                    id: patch.plugin_id.clone(),
                                    host: PluginHost::Gateway,
                                    module: "default".into(),
                                }),
                                reply,
                            })
                            .is_ok()
                        {
                            self.pending_proto_load = Some(rx);
                        } else {
                            self.pending_proto_patch = None;
                            if self.finish_after_instance_saved(ui, tx, &mut outcome) {
                                return outcome;
                            }
                        }
                    } else if self.finish_after_instance_saved(ui, tx, &mut outcome) {
                        return outcome;
                    }
                }
                Err(e) => {
                    self.pending_proto_patch = None;
                    self.pending_after_save = None;
                    self.error = Some(e);
                }
            }
        }

        if let Some(rx) = self.pending_proto_load.as_mut() {
            match rx.try_recv() {
                Ok(Ok(PluginDrawerResponse::Detail(mut detail))) => {
                    self.pending_proto_load = None;
                    if let Some(patch) = self.pending_proto_patch.take() {
                        if !detail.settings.is_object() {
                            detail.settings = json!({});
                        }
                        if let Some(entry) = detail
                            .settings
                            .get_mut("instances")
                            .and_then(Value::as_object_mut)
                            .and_then(|m| m.get_mut(&patch.instance_id))
                            .and_then(Value::as_object_mut)
                        {
                            entry.insert("protocols".into(), json!(patch.protocols));
                        }
                        let (reply, save_rx) = oneshot::channel();
                        if tx
                            .send(Command::PluginAction {
                                request: Box::new(PluginDrawerRequest::SaveDetail {
                                    id: patch.plugin_id,
                                    host: PluginHost::Gateway,
                                    module: "default".into(),
                                    granted_hosts: None,
                                    settings: detail.settings,
                                }),
                                reply,
                            })
                            .is_ok()
                        {
                            self.pending_proto_save = Some(save_rx);
                        } else if self.finish_after_instance_saved(ui, tx, &mut outcome) {
                            return outcome;
                        }
                    }
                }
                Ok(Err(e)) => {
                    self.pending_proto_load = None;
                    self.pending_proto_patch = None;
                    self.error = Some(format!("读取协议设置失败：{e}"));
                }
                Ok(_) | Err(oneshot::error::TryRecvError::Closed) => {
                    self.pending_proto_load = None;
                    self.pending_proto_patch = None;
                    if self.finish_after_instance_saved(ui, tx, &mut outcome) {
                        return outcome;
                    }
                }
                Err(oneshot::error::TryRecvError::Empty) => {}
            }
        }

        if let Some(rx) = self.pending_proto_save.as_mut() {
            match rx.try_recv() {
                Ok(Err(e)) => {
                    self.pending_proto_save = None;
                    self.error = Some(format!("保存协议设置失败：{e}"));
                }
                Ok(_) | Err(oneshot::error::TryRecvError::Closed) => {
                    self.pending_proto_save = None;
                    if self.finish_after_instance_saved(ui, tx, &mut outcome) {
                        return outcome;
                    }
                }
                Err(oneshot::error::TryRecvError::Empty) => {}
            }
        }

        if let Some(call) = self.pending_key_save.as_mut()
            && let Some(res) = call.poll(ui)
        {
            self.pending_key_save = None;
            match res {
                Ok(_) => {
                    self.close(ui);
                    return outcome;
                }
                Err(e) => {
                    self.error = Some(format!("接口已保存，但密钥保存失败：{e}"));
                }
            }
        }

        if !self.opened_in_ui {
            ui.open_dialog(CUSTOM_STD_DIALOG_KEY);
            self.opened_in_ui = true;
        }

        let derived_id =
            derive_std_instance_id(&self.id_text, &self.label_text, &self.base_url_text);
        let busy = self.pending_save.is_some()
            || self.pending_proto_load.is_some()
            || self.pending_proto_save.is_some()
            || self.pending_key_save.is_some();
        let dialog_title = if self.is_new {
            "添加自定义供应商".to_string()
        } else {
            format!("编辑自定义供应商 · {derived_id}")
        };
        let id_helper = if self.id_text.trim().is_empty() && !derived_id.is_empty() {
            format!("仅支持小写字母、数字、-、_ · 将自动生成标识：{derived_id}")
        } else {
            "仅支持小写字母、数字、-、_".to_string()
        };

        let templates = presets.map(|m| m.templates.as_slice()).unwrap_or(&[]);
        let (proto_ids, proto_labels): (Vec<&str>, Vec<&str>) = presets
            .filter(|m| !m.protocols.is_empty())
            .map(|m| {
                (
                    m.protocols.iter().map(|p| p.id.as_str()).collect(),
                    m.protocols
                        .iter()
                        .map(|p| {
                            crate::ui::protocol::canonical_chat_protocol_label(&p.id)
                                .unwrap_or(p.label.as_str())
                        })
                        .collect(),
                )
            })
            .unwrap_or_else(|| {
                (
                    FALLBACK_PROTOCOL_IDS.to_vec(),
                    FALLBACK_PROTOCOL_LABELS.to_vec(),
                )
            });
        let protocol_idx = proto_ids
            .iter()
            .position(|id| *id == self.protocol.as_str())
            .unwrap_or(0);

        let mut close_clicked = false;
        let mut save_clicked = false;
        let mut picked_preset: Option<usize> = None;

        ui.dialog(CUSTOM_STD_DIALOG_KEY)
            .title(dialog_title)
            .children(|ui| {
                ui.column().w_fill().gap(16.0).children(|ui| {
                    hairline_h(ui, p);

                    if let Some(err) = &self.error {
                        sheet_error_box(ui, p, err);
                    }

                    if self.is_new && !templates.is_empty() {
                        let cur_id = self.id_text.trim().to_ascii_lowercase();
                        ui.column().w_fill().gap(6.0).children(|ui| {
                            label(ui, type_scale::SUB, p.text_primary, "常用供应商模版")
                                .font_weight(weight(600));
                            if let Some(idx) = ui
                                .rich_text(|t| {
                                    for (idx, preset) in templates.iter().enumerate() {
                                        if idx > 0 {
                                            t.text("  ·  ").text_color(c(p.text_tertiary));
                                        }
                                        let active = cur_id == preset.id;
                                        if active {
                                            t.text("✓ ")
                                                .text_color(c(p.accent_text))
                                                .font_weight(weight(600));
                                        }
                                        t.link(&preset.label, idx)
                                            .text_color(c(p.accent_text))
                                            .font_weight(weight(if active { 600 } else { 400 }));
                                    }
                                })
                                .text_size(type_scale::SUB.0)
                                .line_height(type_scale::SUB.2 + 4.0)
                                .w_fill()
                                .clicked_key()
                            {
                                picked_preset = Some(idx);
                            }
                        });
                    }

                    ui.column().w_fill().gap(8.0).children(|ui| {
                        label(ui, type_scale::SUB, p.text_primary, "默认接口协议")
                            .font_weight(weight(600));
                        if let Some(idx) =
                            render_protocol_segment(ui, p, &proto_labels, protocol_idx)
                            && let Some(next_proto) = proto_ids.get(idx)
                        {
                            let next_norm = canonical_provider_protocol_key(next_proto);
                            let was_single = self.protocols.len() <= 1;
                            self.protocol = next_norm.clone();
                            if was_single {
                                self.protocols = vec![next_norm];
                            } else {
                                self.protocols.retain(|x| x != &next_norm);
                                self.protocols.insert(0, next_norm);
                            }
                        }

                        ui.row()
                            .w_fill()
                            .pt(2.0)
                            .items_center()
                            .flex_wrap()
                            .gap(6.0)
                            .children(|ui| {
                                label(
                                    ui,
                                    type_scale::CAPTION,
                                    p.text_secondary,
                                    "同时兼容协议（中转服务可多选）：",
                                );
                                let hover_bg = state_layer_hover(p, false);
                                for (p_id, p_lbl) in proto_ids.iter().zip(proto_labels.iter()) {
                                    let norm = canonical_provider_protocol_key(p_id);
                                    let is_primary =
                                        norm == canonical_provider_protocol_key(&self.protocol);
                                    let active = is_primary
                                        || self
                                            .protocols
                                            .iter()
                                            .any(|x| canonical_provider_protocol_key(x) == norm);
                                    let (_, pill_resp) = ui
                                        .row()
                                        .h(24.0)
                                        .px(8.0)
                                        .rounded(size::COMPACT_CONTROL_RADIUS)
                                        .bg(c(if active {
                                            p.primary_container
                                        } else {
                                            p.surface_container
                                        }))
                                        .border(1.0, c(if active { p.accent } else { p.hairline }))
                                        .when(!is_primary, |r| r.hover(|h| h.bg(hover_bg)))
                                        .items_center()
                                        .gap(4.0)
                                        .children_with_response(|ui| {
                                            if active {
                                                ui.icon(IconName::Check)
                                                    .size(11.0)
                                                    .text_color(c(p.accent_text));
                                            }
                                            label(
                                                ui,
                                                type_scale::CAPTION,
                                                if active {
                                                    p.accent_text
                                                } else {
                                                    p.text_secondary
                                                },
                                                *p_lbl,
                                            )
                                            .font_weight(weight(if active { 600 } else { 500 }));
                                        });
                                    if !is_primary {
                                        pointer_on_hover(ui, &pill_resp);
                                        if pill_resp.clicked() {
                                            if active {
                                                self.protocols.retain(|x| {
                                                    canonical_provider_protocol_key(x) != norm
                                                });
                                            } else {
                                                self.protocols.push(norm);
                                            }
                                        }
                                    }
                                }
                            });
                    });

                    ui.column().w_fill().gap(14.0).children(|ui| {
                        label(ui, type_scale::GROUP, p.text_primary, "基本信息");

                        ui.column().w_fill().gap(6.0).children(|ui| {
                            label(ui, type_scale::SUB, p.text_primary, "供应商名称")
                                .font_weight(weight(500));
                            ui.text_input(&mut self.label_text)
                                .placeholder("供应商名称，例如 自定义模型网关 / 公司内网模型")
                                .autofocus()
                                .w_fill();
                        });

                        ui.column().w_fill().gap(6.0).children(|ui| {
                            render_optional_field_label(ui, p, "供应商标识", None);
                            ui.text_input(&mut self.id_text)
                                .placeholder("留空自动根据名称或域名生成")
                                .w_fill();
                            label(ui, type_scale::CAPTION, p.text_tertiary, &id_helper);
                        });

                        ui.column().w_fill().gap(6.0).children(|ui| {
                            ui.row()
                                .w_fill()
                                .items_center()
                                .justify_between()
                                .gap(8.0)
                                .children(|ui| {
                                    label(
                                        ui,
                                        type_scale::SUB,
                                        p.text_primary,
                                        "接口地址 (Base URL)",
                                    )
                                    .font_weight(weight(500));
                                    ui.row().items_center().gap(4.0).children(|ui| {
                                        ui.icon(IconName::Info)
                                            .size(13.0)
                                            .text_color(c(p.text_secondary));
                                        label(
                                            ui,
                                            type_scale::CAPTION,
                                            p.text_secondary,
                                            "自动授权域名访问",
                                        );
                                    });
                                });
                            ui.text_input(&mut self.base_url_text)
                                .placeholder(
                                    "https://api.example.com/v1 或 http://192.168.1.50:8000/v1",
                                )
                                .w_fill();
                        });

                        if self.is_new {
                            ui.column().w_fill().gap(6.0).children(|ui| {
                                render_optional_field_label(ui, p, "API密钥", Some("本地加密保存"));
                                ui.text_input(&mut self.secret_text)
                                    .password()
                                    .revealable()
                                    .placeholder("选填：填写后自动本地加密保存")
                                    .w_fill();
                            });
                        }
                    });

                    ui.column().w_fill().gap(14.0).children(|ui| {
                        hairline_h(ui, p);
                        ui.row().w_fill().justify_end().gap(10.0).children(|ui| {
                            if ui.button("取消").outline().disabled(busy).clicked() {
                                close_clicked = true;
                            }
                            if ui.button("保存接口").primary().loading(busy).clicked() {
                                save_clicked = true;
                            }
                        });
                    });
                });
            });

        if let Some(idx) = picked_preset
            && let Some(preset) = templates.get(idx)
        {
            let primary = canonical_provider_protocol_key(&preset.kind);
            self.protocol = primary.clone();
            let mut protos = vec![primary];
            for p in &preset.protocols {
                let norm = canonical_provider_protocol_key(p);
                if !norm.is_empty() && !protos.contains(&norm) {
                    protos.push(norm);
                }
            }
            self.protocols = protos;
            self.label_text = preset.label.clone();
            self.id_text = preset.id.clone();
            self.base_url_text = preset.base_url.clone();
        }

        if save_clicked {
            let lbl = self.label_text.trim().to_string();
            let base_url = self.base_url_text.trim().to_string();
            let id = derive_std_instance_id(&self.id_text, &lbl, &base_url);
            if id.is_empty() {
                self.error = Some("请填写供应商名称、接口地址或供应商标识".into());
            } else {
                let protocol = proto_ids
                    .get(protocol_idx)
                    .copied()
                    .map(canonical_provider_protocol_key)
                    .unwrap_or_else(|| "openai".into());
                let mut ordered_protocols = vec![protocol.clone()];
                for p in &self.protocols {
                    let norm = canonical_provider_protocol_key(p);
                    if !norm.is_empty() && !ordered_protocols.contains(&norm) {
                        ordered_protocols.push(norm);
                    }
                }
                let initial_key = self
                    .is_new
                    .then(|| self.secret_text.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .map(|secret| InitialKeyDraft {
                        plugin: self.target_plugin_id.clone(),
                        pool: id.clone(),
                        secret,
                    });
                let group_key = format!("{}::{id}", self.target_plugin_id);
                self.error = None;
                self.pending_proto_patch =
                    (ordered_protocols.len() > 1).then(|| PendingProtocolsPatch {
                        plugin_id: self.target_plugin_id.clone(),
                        instance_id: id.clone(),
                        protocols: ordered_protocols,
                    });
                self.pending_after_save = Some(PendingAfterSave {
                    group_key,
                    initial_key,
                });
                self.pending_save = Some(PendingHubCall::start(
                    tx,
                    Request::SaveProviderStdInstance {
                        plugin_id: self.target_plugin_id.clone(),
                        id,
                        label: lbl,
                        protocol,
                        base_url,
                    },
                ));
            }
        }

        if close_clicked || ui.dialog_dismissed(CUSTOM_STD_DIALOG_KEY) {
            self.close(ui);
        }

        outcome
    }
}
