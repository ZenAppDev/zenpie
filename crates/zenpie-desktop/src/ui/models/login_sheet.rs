//! `460px` OAuth / Device-Code account login modal dialog with event-driven auto-polling
//! (`0.0%` idle CPU when closed or settled).

use std::time::{Duration, Instant};

use cpui::Ui;
use serde_json::Value;
use tokio::sync::mpsc::UnboundedSender;
use zenpie_api::ProviderFinishRequest;

use crate::hub::{Request, Response};
use crate::session::Command;
use crate::tokens::{Palette, type_scale};
use crate::ui::components::{
    hairline_h, label, mono_text, segmented_control, tonal_section, weight,
};
use crate::ui::key_sheet::{
    PendingHubCall, field_label, open_external_url, sheet_error_box, sheet_ok_box,
};

const LOGIN_DIALOG_KEY: &str = "provider-oauth-login-modal";
const MAX_POLL_ATTEMPTS: u32 = 60;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct LoginTargetSpec {
    pub(super) plugin_id: String,
    pub(super) provider_id: String,
    pub(super) provider_name: String,
    pub(super) methods: Vec<String>,
}

#[derive(Debug, Clone)]
struct AuthChallenge {
    auth_id: String,
    verification_uri: Option<String>,
    user_code: Option<String>,
    instructions: Option<String>,
    interval_secs: u64,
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

/// Persistent state for the `460px` OAuth / Device-Code login dialog.
#[derive(Debug)]
pub(super) struct ProviderLoginOverlayState {
    is_open: bool,
    opened_in_ui: bool,
    target: Option<LoginTargetSpec>,
    pending_auto_start: bool,
    selected_method: usize,
    label_text: String,
    manual_text: String,
    challenge: Option<AuthChallenge>,
    polling: bool,
    poll_attempt: u32,
    next_poll_at: Option<Instant>,
    pending_authorize: Option<PendingHubCall>,
    pending_finish: Option<PendingHubCall>,
    pending_poll_finish: Option<PendingHubCall>,
    status_text: Option<String>,
    error: Option<String>,
    done: Option<String>,
}

impl Default for ProviderLoginOverlayState {
    fn default() -> Self {
        Self {
            is_open: false,
            opened_in_ui: false,
            target: None,
            pending_auto_start: false,
            selected_method: 0,
            label_text: "subscription".into(),
            manual_text: String::new(),
            challenge: None,
            polling: false,
            poll_attempt: 0,
            next_poll_at: None,
            pending_authorize: None,
            pending_finish: None,
            pending_poll_finish: None,
            status_text: None,
            error: None,
            done: None,
        }
    }
}

impl ProviderLoginOverlayState {
    pub(super) fn open(&mut self, mut spec: LoginTargetSpec) {
        if spec.methods.is_empty() {
            spec.methods.push("oauth".into());
        }
        self.pending_auto_start = spec.methods.len() == 1;
        self.target = Some(spec);
        self.is_open = true;
        self.opened_in_ui = false;
        self.selected_method = 0;
        self.label_text = "subscription".into();
        self.manual_text.clear();
        self.challenge = None;
        self.polling = false;
        self.poll_attempt = 0;
        self.next_poll_at = None;
        self.pending_authorize = None;
        self.pending_finish = None;
        self.pending_poll_finish = None;
        self.status_text = None;
        self.error = None;
        self.done = None;
    }

    fn close(&mut self, ui: &mut Ui<'_>) {
        ui.close_dialog(LOGIN_DIALOG_KEY);
        self.is_open = false;
        self.opened_in_ui = false;
        self.polling = false;
        self.next_poll_at = None;
        self.pending_authorize = None;
        self.pending_finish = None;
        self.pending_poll_finish = None;
    }

    fn current_method(&self) -> String {
        self.target
            .as_ref()
            .and_then(|t| t.methods.get(self.selected_method))
            .cloned()
            .unwrap_or_else(|| "oauth".into())
    }

    fn start_authorize(&mut self, tx: &UnboundedSender<Command>) {
        let Some(target) = self.target.clone() else {
            return;
        };
        let method = self.current_method();
        self.polling = false;
        self.poll_attempt = 0;
        self.next_poll_at = None;
        self.pending_poll_finish = None;
        self.error = None;
        self.status_text = Some("正在向服务商申请登录授权…".into());
        self.pending_authorize = Some(PendingHubCall::start(
            tx,
            Request::ProviderAuthorize {
                plugin: target.plugin_id,
                provider: target.provider_id,
                method,
            },
        ));
    }

    fn build_finish_request(&self) -> Option<Request> {
        let ch = self.challenge.as_ref()?;
        let target = self.target.as_ref()?;
        let lbl = self.label_text.trim();
        Some(Request::ProviderFinish {
            plugin: target.plugin_id.clone(),
            provider: target.provider_id.clone(),
            req: ProviderFinishRequest {
                auth_id: ch.auth_id.clone(),
                input: self.manual_text.trim().to_string(),
                label: if lbl.is_empty() {
                    "subscription".into()
                } else {
                    lbl.to_string()
                },
            },
        })
    }

    fn finish_now(&mut self, tx: &UnboundedSender<Command>) {
        let Some(req) = self.build_finish_request() else {
            return;
        };
        self.error = None;
        self.pending_finish = Some(PendingHubCall::start(tx, req));
    }

    fn poll_async(&mut self, ui: &mut Ui<'_>, tx: &UnboundedSender<Command>) -> Option<String> {
        // 1. Authorize response
        if let Some(call) = self.pending_authorize.as_mut()
            && let Some(res) = call.poll(ui)
        {
            self.pending_authorize = None;
            match res {
                Ok(Response::ProviderAuthorized(val)) => {
                    let auth_id = val
                        .get("auth_id")
                        .or_else(|| val.get("device_code"))
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string();
                    if auth_id.is_empty() {
                        self.error = Some(format!("服务商未返回登录会话标识：{val}"));
                    } else {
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
                        self.challenge = Some(AuthChallenge {
                            auth_id,
                            verification_uri,
                            user_code,
                            instructions,
                            interval_secs,
                        });
                        self.status_text =
                            Some("请在浏览器完成登录授权，完成后这里会自动保存密钥…".into());
                        self.polling = true;
                        self.poll_attempt = 0;
                        self.next_poll_at =
                            Some(Instant::now() + Duration::from_secs(interval_secs));
                    }
                }
                Ok(_) => self.error = Some("登录响应异常，请重试".into()),
                Err(e) => self.error = Some(e),
            }
        }

        // 2. Manual finish response
        if let Some(call) = self.pending_finish.as_mut()
            && let Some(res) = call.poll(ui)
        {
            self.pending_finish = None;
            match res {
                Ok(Response::Added(msg)) => {
                    self.done = Some(msg.clone());
                    self.close(ui);
                    return Some(msg);
                }
                Ok(_) => {
                    self.close(ui);
                    return Some("账号登录已完成".into());
                }
                Err(e) => self.error = Some(e),
            }
        }

        // 3. Auto-poll finish response
        if let Some(call) = self.pending_poll_finish.as_mut()
            && let Some(res) = call.poll(ui)
        {
            self.pending_poll_finish = None;
            match res {
                Ok(Response::Added(msg)) => {
                    self.done = Some(msg.clone());
                    self.close(ui);
                    return Some(msg);
                }
                Ok(_) => {
                    self.close(ui);
                    return Some("账号登录已完成".into());
                }
                Err(e) => {
                    let lower = e.to_ascii_lowercase();
                    let still_pending = lower.contains("pending")
                        || lower.contains("refused")
                        || lower.contains("slow_down")
                        || e.contains("等待")
                        || e.contains("尚未完成")
                        || e.contains("授权未完成");
                    if still_pending && self.poll_attempt < MAX_POLL_ATTEMPTS {
                        let interval = self.challenge.as_ref().map_or(5, |c| c.interval_secs);
                        self.status_text = Some(format!(
                            "等待浏览器确认授权…（第 {} 次检测，每 {interval} 秒自动重试）",
                            self.poll_attempt
                        ));
                        self.next_poll_at = Some(Instant::now() + Duration::from_secs(interval));
                    } else if still_pending {
                        self.polling = false;
                        self.next_poll_at = None;
                        self.status_text =
                            Some("自动检测超时，完成网页授权后可点击「立即验证登录」".into());
                    } else {
                        self.polling = false;
                        self.next_poll_at = None;
                        self.error = Some(e);
                    }
                }
            }
        }

        // 4. Schedule next auto-poll tick
        if self.polling
            && self.is_open
            && self.done.is_none()
            && self.pending_poll_finish.is_none()
            && self.pending_finish.is_none()
            && let Some(deadline) = self.next_poll_at
        {
            let now = Instant::now();
            if now >= deadline {
                self.next_poll_at = None;
                self.poll_attempt += 1;
                if let Some(req) = self.build_finish_request() {
                    self.pending_poll_finish = Some(PendingHubCall::start(tx, req));
                }
            } else {
                ui.request_repaint_after(deadline.saturating_duration_since(now));
            }
        }

        None
    }

    pub(super) fn render(
        &mut self,
        ui: &mut Ui<'_>,
        p: &Palette,
        tx: &UnboundedSender<Command>,
    ) -> Option<String> {
        if !self.is_open {
            return None;
        }
        if self.pending_auto_start {
            self.pending_auto_start = false;
            self.start_authorize(tx);
        }
        if let Some(done_msg) = self.poll_async(ui, tx) {
            return Some(done_msg);
        }

        if !self.opened_in_ui {
            ui.open_dialog(LOGIN_DIALOG_KEY);
            self.opened_in_ui = true;
        }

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
        let busy = self.pending_authorize.is_some() || self.pending_finish.is_some();

        let mut close_clicked = false;
        let mut start_clicked = false;
        let mut finish_clicked = false;
        let mut switched_method: Option<usize> = None;

        ui.dialog(LOGIN_DIALOG_KEY)
            .title(format!("账号登录 · {provider_title}"))
            .children(|ui| {
                ui.column().w(460.0).gap(12.0).children(|ui| {
                    hairline_h(ui, p);

                    if methods.len() > 1 {
                        let labels: Vec<String> =
                            methods.iter().map(|m| login_method_label(m)).collect();
                        field_label(ui, p, "选择登录方式", None);
                        if let Some(idx) = segmented_control(ui, p, &labels, self.selected_method) {
                            switched_method = Some(idx);
                        }
                    }

                    if let Some(err) = &self.error {
                        sheet_error_box(ui, p, err);
                    }
                    if let Some(ok) = &self.done {
                        sheet_ok_box(ui, p, ok);
                    }
                    if let Some(st) = &self.status_text {
                        label(ui, type_scale::SUB, p.text_secondary, st);
                    }

                    if let Some(ch) = self.challenge.clone() {
                        if let Some(code) = &ch.user_code {
                            tonal_section(ui, p).p(12.0).children(|ui| {
                                ui.row()
                                    .w_fill()
                                    .items_center()
                                    .justify_between()
                                    .gap(10.0)
                                    .children(|ui| {
                                        ui.column().gap(2.0).children(|ui| {
                                            label(
                                                ui,
                                                type_scale::CAPTION,
                                                p.text_secondary,
                                                "一次性设备验证码",
                                            );
                                            mono_text(ui, p.text_primary, code)
                                                .font_weight(weight(700))
                                                .selectable();
                                        });
                                        if ui.button("复制验证码").outline().small().clicked()
                                        {
                                            ui.copy_text(code);
                                            self.status_text = Some("已复制验证码到剪贴板".into());
                                        }
                                    });
                            });
                        }

                        if let Some(uri) = &ch.verification_uri {
                            tonal_section(ui, p).p(12.0).gap(8.0).children(|ui| {
                                label(
                                    ui,
                                    type_scale::CAPTION,
                                    p.text_secondary,
                                    "授权登录页面地址",
                                );
                                mono_text(ui, p.text_primary, uri).selectable();
                                ui.row().gap(8.0).children(|ui| {
                                    if ui.button("在浏览器打开登录页").primary().small().clicked()
                                    {
                                        open_external_url(uri);
                                    }
                                    if ui.button("复制链接").outline().small().clicked() {
                                        ui.copy_text(uri);
                                        self.status_text = Some("已复制登录链接".into());
                                    }
                                });
                            });
                        }

                        if let Some(inst) = &ch.instructions {
                            label(ui, type_scale::SUB, p.text_secondary, inst);
                        }

                        field_label(ui, p, "账号备注", Some("便于区分多个账号"));
                        ui.text_input(&mut self.label_text)
                            .placeholder("账号备注（例如：个人订阅 / 团队账号）")
                            .w_fill();

                        field_label(
                            ui,
                            p,
                            "回填授权码（选填）",
                            Some("仅网页要求手动粘贴时填写"),
                        );
                        ui.text_input(&mut self.manual_text)
                            .placeholder("仅当网页要求粘贴授权码时填写")
                            .w_fill();
                    }

                    ui.row()
                        .w_fill()
                        .pt(4.0)
                        .justify_end()
                        .gap(8.0)
                        .children(|ui| {
                            if ui.button("关闭").ghost().small().clicked() {
                                close_clicked = true;
                            }
                            if self.challenge.is_none() {
                                if ui
                                    .button("开始登录")
                                    .primary()
                                    .small()
                                    .loading(busy)
                                    .clicked()
                                {
                                    start_clicked = true;
                                }
                            } else {
                                if ui
                                    .button("重新获取验证码")
                                    .outline()
                                    .small()
                                    .disabled(busy)
                                    .clicked()
                                {
                                    start_clicked = true;
                                }
                                if ui
                                    .button("立即验证登录")
                                    .primary()
                                    .small()
                                    .loading(busy)
                                    .clicked()
                                {
                                    finish_clicked = true;
                                }
                            }
                        });
                });
            });

        if let Some(idx) = switched_method {
            self.selected_method = idx;
            self.challenge = None;
            self.start_authorize(tx);
        }
        if start_clicked {
            self.start_authorize(tx);
        }
        if finish_clicked {
            self.finish_now(tx);
        }
        if close_clicked || ui.dialog_dismissed(LOGIN_DIALOG_KEY) {
            self.close(ui);
        }
        None
    }
}
