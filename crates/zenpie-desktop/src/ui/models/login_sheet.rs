//! `460px` OAuth / Device-Code account login modal dialog with event-driven auto-polling
//! (`0.0%` idle CPU when closed or settled).

use std::collections::BTreeMap;
use std::sync::mpsc::TryRecvError;
use std::time::{Duration, Instant};

use cpui::Ui;
use serde_json::{Value, json};
use tokio::sync::mpsc::UnboundedSender;
use zenpie_api::ProviderFinishRequest;

pub(in crate::ui) mod callback;
mod local_view;

use self::callback::{LocalCallbackListener, extract_localhost_callback_target};
use crate::hub::{Request, Response};
use crate::local_import::{ProbedLocalImport, probe_local_import};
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
    pub(super) method_labels: BTreeMap<String, String>,
}

#[derive(Debug, Clone)]
struct AuthChallenge {
    auth_id: String,
    verification_uri: Option<String>,
    user_code: Option<String>,
    instructions: Option<String>,
    interval_secs: u64,
    local_import: Option<ProbedLocalImport>,
    host_code_verifier: Option<String>,
    redirect_origin: Option<String>,
}

fn login_method_label(method: &str, labels: &BTreeMap<String, String>) -> String {
    if let Some(lbl) = labels
        .get(method)
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
    {
        return lbl.to_string();
    }
    match method {
        "local_import" => "本机客户端导入".into(),
        "device_code" => "设备码登录".into(),
        "oauth" => "浏览器账号登录".into(),
        "team" => "团队版登录".into(),
        other => other.to_string(),
    }
}

#[derive(Debug)]
pub(super) struct PendingProviderHostGrant {
    plugin: String,
    provider: String,
    req: ProviderFinishRequest,
    host: String,
}

/// Persistent state for the `460px` OAuth / Device-Code login dialog.
#[derive(Debug, Default)]
pub(super) struct ProviderLoginOverlayState {
    is_open: bool,
    opened_in_ui: bool,
    target: Option<LoginTargetSpec>,
    pending_auto_start: bool,
    selected_method: usize,
    label_text: String,
    manual_text: String,
    challenge: Option<AuthChallenge>,
    selected_import_source: usize,
    polling: bool,
    poll_attempt: u32,
    next_poll_at: Option<Instant>,
    pending_authorize: Option<PendingHubCall>,
    pending_finish: Option<PendingHubCall>,
    pending_poll_finish: Option<PendingHubCall>,
    pending_host_grant: Option<PendingProviderHostGrant>,
    callback_listener: Option<LocalCallbackListener>,
    status_text: Option<String>,
    error: Option<String>,
    done: Option<String>,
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
        self.label_text.clear();
        self.manual_text.clear();
        self.challenge = None;
        self.selected_import_source = 0;
        self.polling = false;
        self.poll_attempt = 0;
        self.next_poll_at = None;
        self.pending_authorize = None;
        self.pending_finish = None;
        self.pending_poll_finish = None;
        self.pending_host_grant = None;
        self.callback_listener = None;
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
        self.pending_host_grant = None;
        self.callback_listener = None;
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
        self.pending_host_grant = None;
        self.callback_listener = None;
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

    fn build_finish_request(&self, input_override: Option<String>) -> Option<Request> {
        let ch = self.challenge.as_ref()?;
        let target = self.target.as_ref()?;
        let lbl = self.label_text.trim();
        let input = if let Some(verifier) = ch.host_code_verifier.as_deref() {
            let callback_url =
                input_override.unwrap_or_else(|| self.manual_text.trim().to_string());
            json!({
                "callback_url": callback_url,
                "code_verifier": verifier,
                "redirect_origin": ch.redirect_origin.as_deref().unwrap_or(""),
            })
            .to_string()
        } else {
            input_override.unwrap_or_else(|| self.manual_text.trim().to_string())
        };
        Some(Request::ProviderFinish {
            plugin: target.plugin_id.clone(),
            provider: target.provider_id.clone(),
            req: ProviderFinishRequest {
                auth_id: ch.auth_id.clone(),
                input,
                label: lbl.to_string(),
            },
        })
    }

    fn finish_with_input(&mut self, tx: &UnboundedSender<Command>, input_override: Option<String>) {
        if let Some(grant) = self.pending_host_grant.take() {
            self.error = None;
            self.status_text = Some(format!("正在授权 {} 并完成导入…", grant.host));
            self.pending_finish = Some(PendingHubCall::start(
                tx,
                Request::GrantProviderHostAndFinish {
                    plugin: grant.plugin,
                    provider: grant.provider,
                    req: grant.req,
                    host: grant.host,
                },
            ));
            return;
        }
        if input_override.is_none()
            && self.manual_text.trim().is_empty()
            && let Some(ch) = &self.challenge
            && let Some(local) = &ch.local_import
            && let Some(source) = local.sources.get(self.selected_import_source).cloned()
            && let Some(target) = &self.target
        {
            self.error = None;
            self.status_text = Some("正在后台读取所选本机凭据…".into());
            let req = ProviderFinishRequest {
                auth_id: ch.auth_id.clone(),
                input: String::new(),
                label: self.label_text.trim().to_string(),
            };
            self.pending_finish = Some(PendingHubCall::start(
                tx,
                Request::ProviderFinishLocalImport {
                    plugin: target.plugin_id.clone(),
                    provider: target.provider_id.clone(),
                    req,
                    source,
                },
            ));
            return;
        }
        let Some(req) = self.build_finish_request(input_override) else {
            return;
        };
        self.error = None;
        self.pending_finish = Some(PendingHubCall::start(tx, req));
    }

    fn finish_now(&mut self, tx: &UnboundedSender<Command>) {
        self.finish_with_input(tx, None);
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
                        let host_code_verifier = val
                            .get("host_code_verifier")
                            .and_then(Value::as_str)
                            .map(str::to_string);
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
                        let probed_local = match probe_local_import(&val) {
                            Ok(p) => p,
                            Err(e) => {
                                self.challenge = None;
                                self.error = Some(e);
                                self.status_text = None;
                                return None;
                            }
                        };
                        if let Some(local) = probed_local {
                            self.polling = false;
                            self.next_poll_at = None;
                            self.callback_listener = None;
                            self.selected_import_source = local.first_detected_index().unwrap_or(0);
                            let detected_cnt =
                                local.sources.iter().filter(|s| s.is_detected()).count();
                            self.status_text = Some(if detected_cnt > 0 {
                                format!(
                                    "已检测到 {detected_cnt} 个本机客户端凭据来源，请核对路径并确认导入"
                                )
                            } else {
                                "未在本机默认路径检测到已登录客户端，请先在对应客户端登录，或在下方粘贴凭据 JSON".into()
                            });
                            self.challenge = Some(AuthChallenge {
                                auth_id,
                                verification_uri: None,
                                user_code: None,
                                instructions,
                                interval_secs,
                                local_import: Some(local),
                                host_code_verifier: None,
                                redirect_origin: None,
                            });
                        } else {
                            let cb_target = extract_localhost_callback_target(
                                &val,
                                verification_uri.as_deref(),
                            );
                            let redirect_origin =
                                cb_target.as_ref().map(|target| target.origin.clone());
                            self.challenge = Some(AuthChallenge {
                                auth_id,
                                verification_uri,
                                user_code,
                                instructions,
                                interval_secs,
                                local_import: None,
                                host_code_verifier,
                                redirect_origin,
                            });
                            if let Some(target) = cb_target {
                                self.polling = false;
                                self.next_poll_at = None;
                                match LocalCallbackListener::start_with_waker(
                                    &target,
                                    Some(ui.waker()),
                                ) {
                                    Ok(listener) => {
                                        let port = listener.port;
                                        self.callback_listener = Some(listener);
                                        self.status_text = Some(format!(
                                            "已在本机端口 {port} 启动自动回调监听，请在浏览器完成登录授权…"
                                        ));
                                    }
                                    Err(_) => {
                                        self.callback_listener = None;
                                        self.status_text = Some(format!(
                                            "本机回调端口 {} 被占用，完成网页登录后请复制地址栏回调链接粘贴到下方",
                                            target.port
                                        ));
                                    }
                                }
                            } else {
                                self.callback_listener = None;
                                self.status_text = Some(
                                    "请在浏览器完成登录授权，完成后这里会自动保存密钥…".into(),
                                );
                                self.polling = true;
                                self.poll_attempt = 0;
                                self.next_poll_at =
                                    Some(Instant::now() + Duration::from_secs(interval_secs));
                            }
                        }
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
                Ok(Response::ProviderHostGrantRequired {
                    plugin,
                    provider,
                    req,
                    host,
                }) => {
                    self.status_text = Some(format!(
                        "企业 External IdP 需要联网刷新令牌。请确认只允许 Kiro 插件访问 {host}，随后继续导入。"
                    ));
                    self.error = None;
                    self.pending_host_grant = Some(PendingProviderHostGrant {
                        plugin,
                        provider,
                        req,
                        host,
                    });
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

        // 3b. Localhost PKCE callback listener (event-driven via `cpui::Waker`, zero UI polling)
        if let Some(listener) = self.callback_listener.as_ref() {
            match listener.try_recv() {
                Ok(captured_url) => {
                    self.callback_listener = None;
                    self.manual_text = captured_url;
                    self.status_text = Some("已自动接收浏览器授权回调，正在完成登录…".into());
                    self.finish_now(tx);
                }
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => {
                    self.callback_listener = None;
                    self.status_text = Some("本地授权回调等待已超时，请点击重新发起授权".into());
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
                if let Some(req) = self.build_finish_request(None) {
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
        let mut local_import_confirm = false;
        let mut switched_method: Option<usize> = None;
        ui.dialog(LOGIN_DIALOG_KEY)
            .title(format!("账号登录 · {provider_title}"))
            .children(|ui| {
                ui.column().w(460.0).gap(12.0).children(|ui| {
                    hairline_h(ui, p);

                    if methods.len() > 1 {
                        let method_labels = self.target.as_ref().map(|t| &t.method_labels);
                        let labels: Vec<String> = methods
                            .iter()
                            .map(|m| {
                                method_labels.map_or_else(
                                    || login_method_label(m, &BTreeMap::new()),
                                    |map| login_method_label(m, map),
                                )
                            })
                            .collect();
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
                        if let Some(local) = &ch.local_import {
                            local_view::render_local_import_section(
                                ui,
                                p,
                                ch.instructions.as_deref(),
                                local,
                                local_view::LocalImportViewMut {
                                    selected_source: &mut self.selected_import_source,
                                    label_text: &mut self.label_text,
                                    manual_text: &mut self.manual_text,
                                    error: &mut self.error,
                                },
                            );
                        } else {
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
                                            if ui.button("复制验证码").outline().clicked() {
                                                ui.copy_text(code);
                                                self.status_text =
                                                    Some("已复制验证码到剪贴板".into());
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
                                        if ui.button("在浏览器打开登录页").primary().clicked()
                                        {
                                            open_external_url(uri);
                                        }
                                        if ui.button("复制链接").outline().clicked() {
                                            ui.copy_text(uri);
                                            self.status_text = Some("已复制登录链接".into());
                                        }
                                    });
                                });
                            }

                            if let Some(inst) = &ch.instructions {
                                label(ui, type_scale::SUB, p.text_secondary, inst);
                            }

                            field_label(ui, p, "账号备注", Some("留空自动使用账号邮箱"));
                            ui.text_input(&mut self.label_text)
                                .placeholder("账号备注（留空自动使用账号邮箱）")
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
                    }

                    if let Some(grant) = &self.pending_host_grant {
                        label(
                            ui,
                            type_scale::SUB,
                            p.text_secondary,
                            format!("将授权此插件访问企业身份提供商域名：{}", grant.host),
                        );
                        label(
                            ui,
                            type_scale::CAPTION,
                            p.text_tertiary,
                            "该域名会加入此插件的运行时主机白名单，用于以后自动刷新 External IdP 令牌。",
                        );
                    }

                    let local_mode = self
                        .challenge
                        .as_ref()
                        .and_then(|c| c.local_import.as_ref());
                    let has_manual_paste = !self.manual_text.trim().is_empty();
                    let selected_source_ready = local_mode.is_some_and(|l| {
                        l.sources
                            .get(self.selected_import_source)
                            .is_some_and(|s| s.is_detected())
                    });

                    ui.row()
                        .w_fill()
                        .pt(4.0)
                        .justify_end()
                        .gap(8.0)
                        .children(|ui| {
                            if ui.button("关闭").ghost().clicked() {
                                close_clicked = true;
                            }
                            if self.challenge.is_none() {
                                if ui.button("开始登录").primary().loading(busy).clicked() {
                                    start_clicked = true;
                                }
                            } else if local_mode.is_some() {
                                if ui
                                    .button("重新检测")
                                    .outline()
                                    .disabled(busy)
                                    .clicked()
                                {
                                    start_clicked = true;
                                }
                                let btn_label = if self.pending_host_grant.is_some() {
                                    "授权该域名并继续导入"
                                } else if has_manual_paste {
                                    "导入粘贴内容"
                                } else {
                                    "确认读取并导入"
                                };
                                let can_submit = self.pending_host_grant.is_some()
                                    || has_manual_paste
                                    || selected_source_ready;
                                if ui
                                    .button(btn_label)
                                    .primary()
                                    .disabled(busy || !can_submit)
                                    .loading(busy)
                                    .clicked()
                                {
                                    if self.pending_host_grant.is_some() || has_manual_paste {
                                        finish_clicked = true;
                                    } else {
                                        local_import_confirm = true;
                                    }
                                }
                            } else {
                                if ui
                                    .button("重新获取验证码")
                                    .outline()
                                    .disabled(busy)
                                    .clicked()
                                {
                                    start_clicked = true;
                                }
                                if ui.button("立即验证登录").primary().loading(busy).clicked()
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
            self.manual_text.clear();
            self.selected_import_source = 0;
            self.start_authorize(tx);
        }
        if start_clicked {
            self.start_authorize(tx);
        }
        if local_import_confirm {
            self.finish_with_input(tx, None);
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

#[cfg(test)]
mod tests;
