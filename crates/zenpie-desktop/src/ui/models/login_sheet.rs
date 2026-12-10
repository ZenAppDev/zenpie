//! `Presence`-animated `460px` OAuth / Device-Code account login modal (`180ms EaseOut`,
//! completely unmounts at `PresencePhase::Absent` for `0.0%` idle CPU/GPU).

use std::time::Duration;

use gpui_kit::base::Disableable;
use gpui_kit::component::IconName;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::*;
use serde_json::Value;
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};
use zenpie_api::ProviderFinishRequest;

use crate::hub::{Request, Response};
use crate::session::Command;
use crate::tokens::{Palette, size, type_scale};
use crate::ui::components::{c, hairline_h, mono, shadow_overlay, text, tonal_section, weight};
use crate::ui::key_sheet::{field_label, send_hub_request, sheet_error_box, sheet_ok_box};
use crate::ui::motion::{ModalSheetSpec, presence_modal_sheet, themed_segmented_tab_bar};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct LoginTargetSpec {
    pub(super) plugin_id: String,
    pub(super) provider_id: String,
    pub(super) provider_name: String,
    pub(super) methods: Vec<String>,
}

struct AuthChallenge {
    auth_id: String,
    verification_uri: Option<String>,
    user_code: Option<String>,
    instructions: Option<String>,
    interval_secs: u64,
}

/// Window-scoped `Presence`-animated `460px` OAuth / Device-Code login overlay view.
pub(super) struct ProviderLoginOverlayView {
    tx: UnboundedSender<Command>,
    palette: Palette,
    is_open: bool,
    target: Option<LoginTargetSpec>,
    pending_auto_start: bool,
    selected_method: usize,
    label_input: Option<Entity<InputState>>,
    manual_input: Option<Entity<InputState>>,
    challenge: Option<AuthChallenge>,
    polling: bool,
    busy: bool,
    status_text: Option<String>,
    error: Option<String>,
    done: Option<String>,
    _task: Option<Task<()>>,
    _poll_task: Option<Task<()>>,
}

impl ProviderLoginOverlayView {
    pub(super) fn new(tx: UnboundedSender<Command>, palette: Palette) -> Self {
        Self {
            tx,
            palette,
            is_open: false,
            target: None,
            pending_auto_start: false,
            selected_method: 0,
            label_input: None,
            manual_input: None,
            challenge: None,
            polling: false,
            busy: false,
            status_text: None,
            error: None,
            done: None,
            _task: None,
            _poll_task: None,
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

    pub(super) fn open(&mut self, mut spec: LoginTargetSpec, cx: &mut Context<Self>) {
        if spec.methods.is_empty() {
            spec.methods.push("oauth".into());
        }
        self.pending_auto_start = spec.methods.len() == 1;
        self.target = Some(spec);
        self.is_open = true;
        self.selected_method = 0;
        self.challenge = None;
        self.polling = false;
        self.busy = false;
        self.status_text = None;
        self.error = None;
        self.done = None;
        self._task = None;
        self._poll_task = None;
        cx.notify();
    }

    pub(super) fn close(&mut self, cx: &mut Context<Self>) {
        self.is_open = false;
        self.polling = false;
        self.busy = false;
        self._task = None;
        self._poll_task = None;
        cx.notify();
    }

    fn current_method(&self) -> String {
        self.target
            .as_ref()
            .and_then(|t| t.methods.get(self.selected_method))
            .cloned()
            .unwrap_or_else(|| "oauth".into())
    }

    fn start_authorize(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(target) = self.target.clone() else {
            return;
        };
        let method = self.current_method();
        self.busy = true;
        self.polling = false;
        self._poll_task = None;
        self.error = None;
        self.status_text = Some("正在向服务商申请登录授权…".into());
        let req = Request::ProviderAuthorize {
            plugin: target.plugin_id,
            provider: target.provider_id,
            method,
        };
        self._task = Some(send_hub_request(
            self.tx.clone(),
            req,
            window,
            cx,
            |view, res, window, cx| {
                view.busy = false;
                match res {
                    Ok(Response::ProviderAuthorized(val)) => {
                        let auth_id = val
                            .get("auth_id")
                            .or_else(|| val.get("device_code"))
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_string();
                        if auth_id.is_empty() {
                            view.error = Some(format!("服务商未返回登录会话标识：{val}"));
                            return;
                        }
                        let verification_uri = val
                            .get("verification_uri_complete")
                            .or_else(|| val.get("verification_uri"))
                            .or_else(|| val.get("url"))
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty())
                            .map(str::to_string);
                        let user_code = val
                            .get("user_code")
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty())
                            .map(str::to_string);
                        let instructions = val
                            .get("instructions")
                            .or_else(|| val.get("message"))
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty())
                            .map(str::to_string);
                        let interval_secs = val
                            .get("interval")
                            .and_then(Value::as_u64)
                            .unwrap_or(5)
                            .clamp(2, 15);
                        view.challenge = Some(AuthChallenge {
                            auth_id,
                            verification_uri,
                            user_code,
                            instructions,
                            interval_secs,
                        });
                        view.status_text =
                            Some("请在浏览器完成登录授权，完成后这里会自动保存密钥…".into());
                        view.start_auto_poll(window, cx);
                    }
                    Ok(_) => view.error = Some("登录响应异常，请重试".into()),
                    Err(e) => view.error = Some(e),
                }
            },
        ));
        cx.notify();
    }

    fn start_auto_poll(&mut self, window: &Window, cx: &mut Context<Self>) {
        let (Some(ch), Some(target)) = (&self.challenge, &self.target) else {
            return;
        };
        let auth_id = ch.auth_id.clone();
        let interval = ch.interval_secs;
        let plugin = target.plugin_id.clone();
        let provider = target.provider_id.clone();
        let tx = self.tx.clone();
        self.polling = true;

        self._poll_task = Some(cx.spawn_in(window, async move |this, cx| {
            for attempt in 1..=60u32 {
                cx.background_executor()
                    .timer(Duration::from_secs(interval))
                    .await;
                let params = this.read_with(cx, |view, cx| {
                    if !view.polling || !view.is_open || view.done.is_some() {
                        return None;
                    }
                    let label = view
                        .label_input
                        .as_ref()
                        .map(|i| i.read(cx).value().trim().to_string())
                        .unwrap_or_else(|| "subscription".into());
                    let input = view
                        .manual_input
                        .as_ref()
                        .map(|i| i.read(cx).value().trim().to_string())
                        .unwrap_or_default();
                    Some((label, input))
                });
                let Ok(Some((label, input))) = params else {
                    return;
                };
                let (reply, mut updates) = unbounded_channel();
                if tx
                    .send(Command::Hub {
                        request: Box::new(Request::ProviderFinish {
                            plugin: plugin.clone(),
                            provider: provider.clone(),
                            req: ProviderFinishRequest {
                                auth_id: auth_id.clone(),
                                input,
                                label,
                            },
                        }),
                        reply,
                    })
                    .is_err()
                {
                    return;
                }
                let mut outcome = None;
                while let Some((done, res)) = updates.recv().await {
                    if done {
                        outcome = Some(res);
                        break;
                    }
                }
                let Some(res) = outcome else { return };
                match res {
                    Ok(Response::Added(msg)) => {
                        let _ = this.update_in(cx, |view, _, cx| {
                            view.polling = false;
                            view.done = Some(msg);
                            view.error = None;
                            view.is_open = false;
                            cx.notify();
                        });
                        return;
                    }
                    Ok(_) => return,
                    Err(e) => {
                        let lower = e.to_ascii_lowercase();
                        let still_pending = lower.contains("pending")
                            || lower.contains("refused")
                            || lower.contains("slow_down")
                            || e.contains("等待")
                            || e.contains("尚未完成")
                            || e.contains("授权未完成");
                        let _ = this.update_in(cx, |view, _, cx| {
                            if still_pending {
                                view.status_text = Some(format!(
                                    "等待浏览器确认授权…（第 {attempt} 次检测，每 {interval} 秒自动重试）"
                                ));
                            } else {
                                view.polling = false;
                                view.error = Some(e);
                            }
                            cx.notify();
                        });
                        if !still_pending {
                            return;
                        }
                    }
                }
            }
            let _ = this.update_in(cx, |view, _, cx| {
                view.polling = false;
                view.status_text =
                    Some("自动检测超时，完成网页授权后可点击「立即验证登录」".into());
                cx.notify();
            });
        }));
    }

    fn finish_now(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(ch), Some(target)) = (&self.challenge, &self.target) else {
            return;
        };
        let label = self
            .label_input
            .as_ref()
            .map(|i| i.read(cx).value().trim().to_string())
            .unwrap_or_else(|| "subscription".into());
        let input = self
            .manual_input
            .as_ref()
            .map(|i| i.read(cx).value().trim().to_string())
            .unwrap_or_default();
        self.busy = true;
        self.error = None;
        let req = Request::ProviderFinish {
            plugin: target.plugin_id.clone(),
            provider: target.provider_id.clone(),
            req: ProviderFinishRequest {
                auth_id: ch.auth_id.clone(),
                input,
                label,
            },
        };
        self._task = Some(send_hub_request(
            self.tx.clone(),
            req,
            window,
            cx,
            |view, res, _, cx| {
                view.busy = false;
                match res {
                    Ok(Response::Added(msg)) => {
                        view.polling = false;
                        view.done = Some(msg);
                        view.is_open = false;
                        cx.notify();
                    }
                    Ok(_) => {
                        view.is_open = false;
                        cx.notify();
                    }
                    Err(e) => view.error = Some(e),
                }
            },
        ));
        cx.notify();
    }
}

fn login_method_label(method: &str) -> String {
    match method {
        "device_code" => "设备码登录".into(),
        "oauth" => "浏览器账号登录".into(),
        "bigmodel" => "智谱 BigModel 账号".into(),
        "zai" | "zai_cn" => "Z.ai 账号登录".into(),
        "opendesign" => "Open Design 网页登录".into(),
        "team" => "团队版登录".into(),
        other => other.to_string(),
    }
}

impl Render for ProviderLoginOverlayView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.label_input.is_none() {
            self.label_input = Some(cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder("账号备注（例如：个人订阅 / 团队账号）")
                    .default_value("subscription")
            }));
        }
        if self.manual_input.is_none() {
            self.manual_input =
                Some(cx.new(|cx| {
                    InputState::new(window, cx).placeholder("仅当网页要求粘贴授权码时填写")
                }));
        }
        if self.is_open && self.pending_auto_start {
            self.pending_auto_start = false;
            self.start_authorize(window, cx);
        }

        let p = self.palette;
        let overlay = presence_modal_sheet(
            ModalSheetSpec {
                presence_id: "provider-oauth-login-modal",
                backdrop_id: "provider-oauth-login-backdrop",
                is_open: self.is_open,
                top_pad: 56.0,
                palette: &p,
            },
            window,
            cx,
            |this, _, _, cx| this.close(cx),
            |_, cx| {
                let provider_title = self
                    .target
                    .as_ref()
                    .map(|t| t.provider_name.clone())
                    .unwrap_or_else(|| "账号登录".into());
                let methods = self
                    .target
                    .as_ref()
                    .map(|t| t.methods.clone())
                    .unwrap_or_default();

                let mut body = div()
                    .debug_selector(|| "provider-login-sheet".to_string())
                    .w(px(460.))
                    .rounded(px(size::SHEET_RADIUS))
                    .bg(c(p.elevated))
                    .border_1()
                    .border_color(c(p.hairline))
                    .shadow(shadow_overlay(&p))
                    .p(px(20.))
                    .flex()
                    .flex_col()
                    .gap(px(12.));

                body = body
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(text(
                                type_scale::GROUP,
                                p.text_primary,
                                format!("账号登录 · {provider_title}"),
                            ))
                            .child(
                                Button::new("login-modal-close-x")
                                    .icon(IconName::Close)
                                    .ghost()
                                    .compact()
                                    .on_click(cx.listener(|this, _, _, cx| this.close(cx))),
                            ),
                    )
                    .child(hairline_h(&p));

                if methods.len() > 1 {
                    let labels: Vec<String> =
                        methods.iter().map(|m| login_method_label(m)).collect();
                    let entity_weak = cx.entity().downgrade();
                    let tabs = themed_segmented_tab_bar(
                        "login-method-tabs",
                        labels,
                        self.selected_method,
                        true,
                        &p,
                        move |&idx, window, cx| {
                            if let Some(view) = entity_weak.upgrade() {
                                view.update(cx, |this, cx| {
                                    this.selected_method = idx;
                                    this.challenge = None;
                                    this.start_authorize(window, cx);
                                });
                            }
                        },
                    );
                    body = body
                        .child(field_label("选择登录方式", None, cx))
                        .child(tabs);
                }

                if let Some(err) = &self.error {
                    body = body.child(sheet_error_box(err, cx));
                }
                if let Some(ok) = &self.done {
                    body = body.child(sheet_ok_box(ok, cx));
                }
                if let Some(st) = &self.status_text {
                    body = body.child(text(type_scale::SUB, p.text_secondary, st.clone()));
                }

                if let Some(ch) = &self.challenge {
                    if let Some(code) = &ch.user_code {
                        let code_copy = code.clone();
                        body = body.child(
                            tonal_section(&p).p(px(12.)).child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(10.))
                                    .child(
                                        div()
                                            .flex()
                                            .flex_col()
                                            .gap(px(2.))
                                            .child(text(
                                                type_scale::CAPTION,
                                                p.text_secondary,
                                                "一次性设备验证码",
                                            ))
                                            .child(
                                                mono(p.text_primary, code.clone(), cx)
                                                    .font_weight(weight(700)),
                                            ),
                                    )
                                    .child(
                                        Button::new("login-copy-code")
                                            .label("复制验证码")
                                            .outline()
                                            .compact()
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                cx.write_to_clipboard(ClipboardItem::new_string(
                                                    code_copy.clone(),
                                                ));
                                                this.status_text =
                                                    Some("已复制验证码到剪贴板".into());
                                                cx.notify();
                                            })),
                                    ),
                            ),
                        );
                    }
                    if let Some(uri) = &ch.verification_uri {
                        let uri_open = uri.clone();
                        let uri_copy = uri.clone();
                        body = body.child(
                            tonal_section(&p)
                                .p(px(12.))
                                .gap(px(8.))
                                .child(text(
                                    type_scale::CAPTION,
                                    p.text_secondary,
                                    "授权登录页面地址",
                                ))
                                .child(mono(p.text_primary, uri.clone(), cx))
                                .child(
                                    div()
                                        .flex()
                                        .gap(px(8.))
                                        .child(
                                            Button::new("login-open-browser")
                                                .label("在浏览器打开登录页")
                                                .primary()
                                                .compact()
                                                .on_click(move |_, _, cx| {
                                                    cx.open_url(&uri_open);
                                                }),
                                        )
                                        .child(
                                            Button::new("login-copy-url")
                                                .label("复制链接")
                                                .outline()
                                                .compact()
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    cx.write_to_clipboard(
                                                        ClipboardItem::new_string(uri_copy.clone()),
                                                    );
                                                    this.status_text =
                                                        Some("已复制登录链接".into());
                                                    cx.notify();
                                                })),
                                        ),
                                ),
                        );
                    }
                    if let Some(inst) = &ch.instructions {
                        body = body.child(text(type_scale::SUB, p.text_secondary, inst.clone()));
                    }
                    if let Some(lbl_in) = &self.label_input {
                        body = body
                            .child(field_label("账号备注", Some("便于区分多个账号"), cx))
                            .child(Input::new(lbl_in));
                    }
                    if let Some(man_in) = &self.manual_input {
                        body = body
                            .child(field_label(
                                "回填授权码（选填）",
                                Some("仅网页要求手动粘贴时填写"),
                                cx,
                            ))
                            .child(Input::new(man_in));
                    }
                }

                let mut footer = div().pt(px(4.)).flex().justify_end().gap(px(8.)).child(
                    Button::new("login-cancel")
                        .label("关闭")
                        .ghost()
                        .compact()
                        .on_click(cx.listener(|this, _, _, cx| this.close(cx))),
                );
                if self.challenge.is_none() {
                    footer = footer.child(
                        Button::new("login-start")
                            .label("开始登录")
                            .primary()
                            .compact()
                            .disabled(self.busy)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.start_authorize(window, cx);
                            })),
                    );
                } else {
                    footer = footer
                        .child(
                            Button::new("login-restart")
                                .label("重新获取验证码")
                                .outline()
                                .compact()
                                .disabled(self.busy)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.start_authorize(window, cx);
                                })),
                        )
                        .child(
                            Button::new("login-finish-now")
                                .label("立即验证登录")
                                .primary()
                                .compact()
                                .disabled(self.busy)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.finish_now(window, cx);
                                })),
                        );
                }

                body.child(footer)
            },
        );

        overlay.unwrap_or_else(|| div().size_0().into_any_element())
    }
}
