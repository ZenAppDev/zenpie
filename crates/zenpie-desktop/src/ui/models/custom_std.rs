//! Custom OpenAI / Claude / Gemini compatible endpoint editor (`Presence`-animated `480px` modal,
//! dynamic `plugin_id` from `#60`, quick templates, and inline 2-step delete confirmation).

use gpui_kit::base::Disableable;
use gpui_kit::component::IconName;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::*;
use tokio::sync::mpsc::UnboundedSender;
use zenpie_api::AddPoolKeyRequest;

use crate::hub::{ProviderStdInstance, Request};
use crate::pages::Status;
use crate::session::Command;
use crate::tokens::{Palette, size, type_scale};
use crate::ui::ShellView;
use crate::ui::components::{c, hairline_h, shadow_overlay, text, weight};
use crate::ui::key_sheet::{field_label, send_hub_request, sheet_error_box, sheet_info_bar};
use crate::ui::motion::{
    ModalSheetSpec, presence_modal_sheet, state_layer_hover, themed_segmented_tab_bar,
};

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
pub(super) fn derive_std_instance_id(raw_id: &str, label: &str, base_url: &str) -> String {
    let explicit = raw_id.trim().to_ascii_lowercase();
    if !explicit.is_empty() {
        return explicit;
    }
    let from_label = slugify_ascii_id(label);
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

pub(super) struct ProviderStdOverlayView {
    shell: WeakEntity<ShellView>,
    tx: UnboundedSender<Command>,
    palette: Palette,
    is_open: bool,
    target_plugin_id: String,
    is_new: bool,
    pending_prefill: Option<Option<ProviderStdInstance>>,
    protocol_idx: usize,
    id_input: Option<Entity<InputState>>,
    label_input: Option<Entity<InputState>>,
    base_url_input: Option<Entity<InputState>>,
    secret_input: Option<Entity<InputState>>,
    _subs: Vec<Subscription>,
    busy: bool,
    error: Option<String>,
    _task: Option<Task<()>>,
}

impl ProviderStdOverlayView {
    pub(super) fn new(
        shell: WeakEntity<ShellView>,
        tx: UnboundedSender<Command>,
        palette: Palette,
    ) -> Self {
        Self {
            shell,
            tx,
            palette,
            is_open: false,
            target_plugin_id: "provider-std".into(),
            is_new: true,
            pending_prefill: None,
            protocol_idx: 0,
            id_input: None,
            label_input: None,
            base_url_input: None,
            secret_input: None,
            _subs: Vec::new(),
            busy: false,
            error: None,
            _task: None,
        }
    }

    pub(super) fn sync(&mut self, tx: UnboundedSender<Command>, palette: Palette) -> bool {
        self.tx = tx;
        if self.palette != palette {
            self.palette = palette;
            true
        } else {
            false
        }
    }

    pub(super) fn open(
        &mut self,
        target_plugin_id: String,
        existing: Option<ProviderStdInstance>,
        cx: &mut Context<Self>,
    ) {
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
        self.pending_prefill = Some(existing);
        self.is_open = true;
        self.busy = false;
        self.error = None;
        self._task = None;
        cx.notify();
    }

    pub(super) fn close(&mut self, cx: &mut Context<Self>) {
        self.is_open = false;
        self.busy = false;
        self._task = None;
        cx.notify();
    }

    fn ensure_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.label_input.is_none() {
            let label = cx.new(|cx| {
                InputState::new(window, cx).placeholder("展示名称，例如 DeepSeek / 公司内网模型")
            });
            let url =
                cx.new(|cx| InputState::new(window, cx).placeholder("https://api.deepseek.com"));
            let id =
                cx.new(|cx| InputState::new(window, cx).placeholder("留空自动根据名称或域名生成"));
            let secret = cx.new(|cx| {
                InputState::new(window, cx)
                    .masked(true)
                    .placeholder("选填：填写后创建完成即自动本地加密保存")
            });
            let s1 = cx.subscribe_in(&label, window, |_, _, ev: &InputEvent, _, cx| {
                if matches!(ev, InputEvent::Change) {
                    cx.notify();
                }
            });
            let s2 = cx.subscribe_in(&url, window, |_, _, ev: &InputEvent, _, cx| {
                if matches!(ev, InputEvent::Change) {
                    cx.notify();
                }
            });
            let s3 = cx.subscribe_in(&id, window, |_, _, ev: &InputEvent, _, cx| {
                if matches!(ev, InputEvent::Change) {
                    cx.notify();
                }
            });
            self.label_input = Some(label);
            self.base_url_input = Some(url);
            self.id_input = Some(id);
            self.secret_input = Some(secret);
            self._subs = vec![s1, s2, s3];
        }

        if let Some(prefill) = self.pending_prefill.take() {
            let (id_val, lbl_val, url_val) = match prefill {
                Some(inst) => (inst.id, inst.label, inst.base_url),
                None => (String::new(), String::new(), String::new()),
            };
            if let Some(i) = &self.id_input {
                i.update(cx, |s, cx| s.set_value(id_val, window, cx));
            }
            if let Some(l) = &self.label_input {
                l.update(cx, |s, cx| s.set_value(lbl_val, window, cx));
                l.focus_handle(cx).focus(window, cx);
            }
            if let Some(u) = &self.base_url_input {
                u.update(cx, |s, cx| s.set_value(url_val, window, cx));
            }
            if let Some(sec) = &self.secret_input {
                sec.update(cx, |s, cx| s.set_value(String::new(), window, cx));
            }
        }
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let raw_id = self
            .id_input
            .as_ref()
            .map(|i| i.read(cx).value().to_string())
            .unwrap_or_default();
        let label = self
            .label_input
            .as_ref()
            .map(|i| i.read(cx).value().trim().to_string())
            .unwrap_or_default();
        let base_url = self
            .base_url_input
            .as_ref()
            .map(|i| i.read(cx).value().trim().to_string())
            .unwrap_or_default();
        let id = derive_std_instance_id(&raw_id, &label, &base_url);
        if id.is_empty() {
            self.error = Some("请填写展示名称、接口地址或英文标识".into());
            cx.notify();
            return;
        }
        let protocol = STD_PROTOCOLS[self.protocol_idx].to_string();
        let init_secret = self
            .is_new
            .then(|| {
                self.secret_input
                    .as_ref()
                    .map(|s| s.read(cx).value().trim().to_string())
            })
            .flatten()
            .filter(|s| !s.is_empty());

        let pool_for_key = id.clone();
        let plugin_for_key = self.target_plugin_id.clone();
        let group_select_key = format!("{}::{id}", self.target_plugin_id);
        let shell_weak = self.shell.clone();
        let tx_key = self.tx.clone();

        self.busy = true;
        self.error = None;
        self._task = Some(send_hub_request(
            self.tx.clone(),
            Request::SaveProviderStdInstance {
                plugin_id: self.target_plugin_id.clone(),
                id,
                label,
                protocol,
                base_url,
            },
            window,
            cx,
            move |view, res, window, cx| match res {
                Ok(_) => {
                    super::select_provider_group(group_select_key, cx);
                    if let Some(shell) = shell_weak.upgrade() {
                        shell.update(cx, |_, cx| cx.notify());
                    }
                    if let Some(secret) = init_secret {
                        view._task = Some(send_hub_request(
                            tx_key,
                            Request::AddPoolKey {
                                plugin: plugin_for_key,
                                pool: pool_for_key,
                                req: AddPoolKeyRequest {
                                    label: "default".into(),
                                    secret,
                                    weight: 1,
                                    priority: 0,
                                },
                            },
                            window,
                            cx,
                            |view, res, _, cx| {
                                view.busy = false;
                                match res {
                                    Ok(_) => view.close(cx),
                                    Err(e) => {
                                        view.error =
                                            Some(format!("接口已保存，但密钥保存失败：{e}"));
                                    }
                                }
                            },
                        ));
                    } else {
                        view.busy = false;
                        view.close(cx);
                    }
                }
                Err(e) => {
                    view.busy = false;
                    view.error = Some(e);
                }
            },
        ));
        cx.notify();
    }
}

impl Render for ProviderStdOverlayView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.ensure_inputs(window, cx);
        let p = self.palette;

        let overlay = presence_modal_sheet(
            ModalSheetSpec {
                presence_id: "provider-custom-std-modal",
                backdrop_id: "provider-custom-std-backdrop",
                is_open: self.is_open,
                top_pad: 52.0,
                palette: &p,
            },
            window,
            cx,
            |this, _, _, cx| this.close(cx),
            |_, cx| {
                let raw_id = self
                    .id_input
                    .as_ref()
                    .map(|i| i.read(cx).value().to_string())
                    .unwrap_or_default();
                let raw_label = self
                    .label_input
                    .as_ref()
                    .map(|i| i.read(cx).value().to_string())
                    .unwrap_or_default();
                let raw_url = self
                    .base_url_input
                    .as_ref()
                    .map(|i| i.read(cx).value().to_string())
                    .unwrap_or_default();
                let derived_id = derive_std_instance_id(&raw_id, &raw_label, &raw_url);

                let mut card = div()
                    .debug_selector(|| "custom-std-editor-sheet".to_string())
                    .w(px(480.))
                    .rounded(px(size::SHEET_RADIUS))
                    .bg(c(p.elevated))
                    .border_1()
                    .border_color(c(p.hairline))
                    .shadow(shadow_overlay(&p))
                    .p(px(20.))
                    .flex()
                    .flex_col()
                    .gap(px(12.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(text(
                                type_scale::GROUP,
                                p.text_primary,
                                if self.is_new {
                                    "添加自定义接口".to_string()
                                } else {
                                    format!("编辑自定义接口 · {derived_id}")
                                },
                            ))
                            .child(
                                Button::new("custom-std-close-x")
                                    .icon(IconName::Close)
                                    .ghost()
                                    .compact()
                                    .on_click(cx.listener(|this, _, _, cx| this.close(cx))),
                            ),
                    )
                    .child(hairline_h(&p));

                if let Some(err) = &self.error {
                    card = card.child(sheet_error_box(err, cx));
                }

                if self.is_new {
                    let cur_id = raw_id.trim().to_ascii_lowercase();
                    let mut presets = div().flex().flex_wrap().gap(px(6.));
                    for (idx, preset) in STD_PRESETS.iter().enumerate() {
                        let active = cur_id == preset.id;
                        let hover_bg = state_layer_hover(&p, active);
                        presets = presets.child(
                            div()
                                .id(SharedString::from(format!("std-preset-{idx}")))
                                .h(px(28.))
                                .px(px(10.))
                                .rounded(px(size::COMPACT_TRACK_RADIUS))
                                .cursor_pointer()
                                .bg(if active {
                                    c(p.primary_container)
                                } else {
                                    c(p.surface_container_high)
                                })
                                .hover(move |d| d.bg(hover_bg))
                                .flex()
                                .items_center()
                                .child(
                                    text(
                                        type_scale::SUB,
                                        if active {
                                            p.on_primary_container
                                        } else {
                                            p.text_primary
                                        },
                                        preset.label,
                                    )
                                    .font_weight(weight(if active { 600 } else { 500 })),
                                )
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.protocol_idx = preset.protocol_idx;
                                    if let Some(l) = &this.label_input {
                                        l.update(cx, |s, cx| {
                                            s.set_value(preset.label.to_string(), window, cx)
                                        });
                                    }
                                    if let Some(i) = &this.id_input {
                                        i.update(cx, |s, cx| {
                                            s.set_value(preset.id.to_string(), window, cx)
                                        });
                                    }
                                    if let Some(u) = &this.base_url_input {
                                        u.update(cx, |s, cx| {
                                            s.set_value(preset.base_url.to_string(), window, cx)
                                        });
                                    }
                                    cx.notify();
                                })),
                        );
                    }
                    card = card
                        .child(field_label("常用接口模板（点击填充）", None, cx))
                        .child(presets);
                }

                let entity_weak = cx.entity().downgrade();
                let proto_tabs = themed_segmented_tab_bar(
                    "std-proto-tabs",
                    STD_PROTOCOL_LABELS,
                    self.protocol_idx,
                    true,
                    &p,
                    move |&idx, _window, cx| {
                        if let Some(view) = entity_weak.upgrade() {
                            view.update(cx, |this, cx| {
                                this.protocol_idx = idx;
                                cx.notify();
                            });
                        }
                    },
                );

                let id_preview = if derived_id.is_empty() {
                    "填写名称或接口地址后自动生成唯一标识".to_string()
                } else {
                    format!("接口标识：{derived_id}")
                };

                card = card
                    .child(field_label("接口格式", None, cx))
                    .child(proto_tabs);
                if let Some(l) = &self.label_input {
                    card = card
                        .child(field_label("展示名称", None, cx))
                        .child(Input::new(l));
                }
                if let Some(u) = &self.base_url_input {
                    card = card
                        .child(field_label(
                            "接口地址 (Base URL)",
                            Some("保存时自动授权访问该域名"),
                            cx,
                        ))
                        .child(Input::new(u));
                }
                if let Some(i) = &self.id_input {
                    card = card
                        .child(field_label(
                            "自定义标识（选填）",
                            Some("仅支持小写字母、数字、-、_"),
                            cx,
                        ))
                        .child(Input::new(i));
                }
                card = card.child(sheet_info_bar(id_preview, cx));

                if self.is_new
                    && let Some(sec) = &self.secret_input
                {
                    card = card
                        .child(field_label(
                            "初始 API 密钥（选填）",
                            Some("保存接口后自动本地加密保存"),
                            cx,
                        ))
                        .child(Input::new(sec).mask_toggle());
                }

                card.child(
                    div()
                        .pt(px(4.))
                        .flex()
                        .justify_end()
                        .gap(px(8.))
                        .child(
                            Button::new("std-inst-cancel")
                                .label("取消")
                                .ghost()
                                .compact()
                                .disabled(self.busy)
                                .on_click(cx.listener(|this, _, _, cx| this.close(cx))),
                        )
                        .child(
                            Button::new("std-inst-save")
                                .label("保存接口")
                                .primary()
                                .compact()
                                .disabled(self.busy)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.save(window, cx);
                                })),
                        ),
                )
            },
        );

        overlay.unwrap_or_else(|| div().size_0().into_any_element())
    }
}

/// Dispatch dynamic-`plugin_id` 2-step delete confirmation for a custom endpoint (`#60`).
pub(super) fn delete_custom_std_instance(
    shell: &mut ShellView,
    plugin_id: String,
    instance_id: String,
    cx: &mut Context<ShellView>,
) {
    shell.models_ui.borrow_mut().pending_delete_std_instance = None;
    let Some(tx_del) = shell.live.as_ref().map(|l| l.tx.clone()) else {
        return;
    };
    let (reply, mut rx) = tokio::sync::mpsc::unbounded_channel();
    if tx_del
        .send(Command::Hub {
            request: Box::new(Request::DeleteProviderStdInstance {
                plugin_id,
                id: instance_id,
            }),
            reply,
        })
        .is_err()
    {
        if let Some(live) = &mut shell.live {
            live.status = Status::Error;
            live.message = Some("删除自定义接口失败：本地服务连接已关闭".into());
        }
        cx.notify();
        return;
    }
    cx.spawn(async move |this, cx| {
        while let Some((done, res)) = rx.recv().await {
            if let Err(err) = res {
                let _ = this.update(cx, |this, cx| {
                    if let Some(live) = &mut this.live {
                        live.status = Status::Error;
                        live.message = Some(format!("删除自定义接口失败：{err}"));
                    }
                    cx.notify();
                });
            }
            if done {
                break;
            }
        }
    })
    .detach();
    cx.notify();
}
