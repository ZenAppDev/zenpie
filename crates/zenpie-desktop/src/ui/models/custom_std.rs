//! Custom OpenAI / Claude / Gemini compatible endpoint editor (`480px` modal dialog,
//! dynamic `plugin_id`, quick templates, and 2-step delete confirmation).

use cpui::Ui;
use tokio::sync::mpsc::UnboundedSender;
use zenpie_api::AddPoolKeyRequest;

use crate::hub::{ProviderStdInstance, Request};
use crate::session::Command;
use crate::tokens::{Palette, size, type_scale};
use crate::ui::components::{
    c, hairline_h, label, pointer_on_hover, segmented_control, state_layer_hover, weight,
};
use crate::ui::key_sheet::{PendingHubCall, field_label, sheet_error_box, sheet_info_bar};

const CUSTOM_STD_DIALOG_KEY: &str = "provider-custom-std-modal";

struct StdInstancePreset {
    label: &'static str,
    id: &'static str,
    protocol_idx: usize,
    base_url: &'static str,
}

const STD_PRESETS: [StdInstancePreset; 4] = [
    StdInstancePreset {
        label: "DeepSeek",
        id: "deepseek",
        protocol_idx: 0,
        base_url: "https://api.deepseek.com",
    },
    StdInstancePreset {
        label: "OpenRouter",
        id: "openrouter",
        protocol_idx: 0,
        base_url: "https://openrouter.ai/api",
    },
    StdInstancePreset {
        label: "SiliconFlow",
        id: "siliconflow",
        protocol_idx: 0,
        base_url: "https://api.siliconflow.cn",
    },
    StdInstancePreset {
        label: "Ollama (局域网)",
        id: "ollama-lan",
        protocol_idx: 0,
        base_url: "http://192.168.1.50:11434",
    },
];

const STD_PROTOCOLS: [&str; 3] = ["openai", "anthropic", "gemini"];
const STD_PROTOCOL_LABELS: [&str; 3] = ["OpenAI 兼容", "Claude", "Gemini"];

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

/// Persistent state for the `480px` custom OpenAI/Claude/Gemini endpoint editor dialog.
#[derive(Debug, Default)]
pub(super) struct ProviderStdOverlayState {
    is_open: bool,
    opened_in_ui: bool,
    target_plugin_id: String,
    is_new: bool,
    protocol_idx: usize,
    id_text: String,
    label_text: String,
    base_url_text: String,
    secret_text: String,
    pending_save: Option<PendingHubCall>,
    pending_key_save: Option<PendingHubCall>,
    pending_after_save: Option<PendingAfterSave>,
    pending_delete: Option<PendingHubCall>,
    error: Option<String>,
}

impl ProviderStdOverlayState {
    pub(super) fn open(&mut self, target_plugin_id: String, existing: Option<ProviderStdInstance>) {
        self.target_plugin_id = if target_plugin_id.trim().is_empty() {
            "provider-std".into()
        } else {
            target_plugin_id
        };
        self.is_new = existing.is_none();
        self.protocol_idx = existing
            .as_ref()
            .and_then(|e| STD_PROTOCOLS.iter().position(|p| *p == e.protocol))
            .unwrap_or(0);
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
        self.pending_key_save = None;
        self.pending_after_save = None;
    }

    pub(super) fn render(
        &mut self,
        ui: &mut Ui<'_>,
        p: &Palette,
        tx: &UnboundedSender<Command>,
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
                    if let Some(after) = self.pending_after_save.take() {
                        outcome = Some(CustomStdOutcome::SelectGroup(after.group_key));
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
                        } else {
                            self.close(ui);
                            return outcome;
                        }
                    } else {
                        self.close(ui);
                        return outcome;
                    }
                }
                Err(e) => {
                    self.pending_after_save = None;
                    self.error = Some(e);
                }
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
        let busy = self.pending_save.is_some() || self.pending_key_save.is_some();
        let dialog_title = if self.is_new {
            "添加自定义接口".to_string()
        } else {
            format!("编辑自定义接口 · {derived_id}")
        };
        let id_preview = if derived_id.is_empty() {
            "填写名称或接口地址后自动生成唯一标识".to_string()
        } else {
            format!("接口标识：{derived_id}")
        };

        let mut close_clicked = false;
        let mut save_clicked = false;
        let mut picked_preset: Option<usize> = None;

        ui.dialog(CUSTOM_STD_DIALOG_KEY)
            .title(dialog_title)
            .children(|ui| {
                ui.column().w(480.0).gap(12.0).children(|ui| {
                    hairline_h(ui, p);

                    if let Some(err) = &self.error {
                        sheet_error_box(ui, p, err);
                    }

                    if self.is_new {
                        let cur_id = self.id_text.trim().to_ascii_lowercase();
                        field_label(ui, p, "常用接口模板（点击填充）", None);
                        ui.flow().w_fill().gap(6.0).children(|ui| {
                            for (idx, preset) in STD_PRESETS.iter().enumerate() {
                                let active = cur_id == preset.id;
                                let hover_bg = state_layer_hover(p, active);
                                let (_, resp) = ui
                                    .row()
                                    .h(28.0)
                                    .px(10.0)
                                    .rounded(size::COMPACT_TRACK_RADIUS)
                                    .bg(c(if active {
                                        p.primary_container
                                    } else {
                                        p.surface_container_high
                                    }))
                                    .hover(|h| h.bg(hover_bg))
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
                                            preset.label,
                                        )
                                        .font_weight(weight(if active { 600 } else { 500 }));
                                    });
                                pointer_on_hover(ui, &resp);
                                if resp.clicked() {
                                    picked_preset = Some(idx);
                                }
                            }
                        });
                    }

                    field_label(ui, p, "接口格式", None);
                    if let Some(idx) =
                        segmented_control(ui, p, &STD_PROTOCOL_LABELS, self.protocol_idx)
                    {
                        self.protocol_idx = idx;
                    }

                    field_label(ui, p, "展示名称", None);
                    ui.text_input(&mut self.label_text)
                        .placeholder("展示名称，例如 DeepSeek / 公司内网模型")
                        .autofocus()
                        .w_fill();

                    field_label(
                        ui,
                        p,
                        "接口地址 (Base URL)",
                        Some("保存时自动授权访问该域名"),
                    );
                    ui.text_input(&mut self.base_url_text)
                        .placeholder("https://api.deepseek.com")
                        .w_fill();

                    field_label(
                        ui,
                        p,
                        "自定义标识（选填）",
                        Some("仅支持小写字母、数字、-、_"),
                    );
                    ui.text_input(&mut self.id_text)
                        .placeholder("留空自动根据名称或域名生成")
                        .w_fill();

                    sheet_info_bar(ui, p, &id_preview);

                    if self.is_new {
                        field_label(
                            ui,
                            p,
                            "初始 API 密钥（选填）",
                            Some("保存接口后自动本地加密保存"),
                        );
                        ui.text_input(&mut self.secret_text)
                            .password()
                            .revealable()
                            .placeholder("选填：填写后创建完成即自动本地加密保存")
                            .w_fill();
                    }

                    ui.row()
                        .w_fill()
                        .pt(4.0)
                        .justify_end()
                        .gap(8.0)
                        .children(|ui| {
                            if ui.button("取消").ghost().small().disabled(busy).clicked() {
                                close_clicked = true;
                            }
                            if ui
                                .button("保存接口")
                                .primary()
                                .small()
                                .loading(busy)
                                .clicked()
                            {
                                save_clicked = true;
                            }
                        });
                });
            });

        if let Some(idx) = picked_preset
            && let Some(preset) = STD_PRESETS.get(idx)
        {
            self.protocol_idx = preset.protocol_idx;
            self.label_text = preset.label.to_string();
            self.id_text = preset.id.to_string();
            self.base_url_text = preset.base_url.to_string();
        }

        if save_clicked {
            let lbl = self.label_text.trim().to_string();
            let base_url = self.base_url_text.trim().to_string();
            let id = derive_std_instance_id(&self.id_text, &lbl, &base_url);
            if id.is_empty() {
                self.error = Some("请填写展示名称、接口地址或英文标识".into());
            } else {
                let protocol = STD_PROTOCOLS[self.protocol_idx].to_string();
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
