pub mod callback;
pub mod local_view;

use self::callback::{
    LocalCallbackListener, OAuthLoopbackEvent, extract_localhost_callback_target,
};
use crate::ui::components::{
    ContainerDynExt, label, modal_footer_bar, modal_header_bar, modal_window_sized, mono_text,
    scroll_column, segmented_control, tonal_section, weight,
};
use crate::ui::key_sheet::{
    PendingHubCall, field_label, open_external_url, sheet_error_box, sheet_ok_box,
};
use cpui::Ui;
use desktop_model::hub::{Request, Response};
use desktop_model::local_import::ProbedLocalImport;
use desktop_model::session::{Command, PendingReply, SessionClient};
use desktop_model::tokens::{Palette, type_scale};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::time::{Duration, Instant};
use zenpie_api::ProviderFinishRequest;

pub const MAX_POLL_ATTEMPTS: u32 = 60;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoginTargetSpec {
    pub plugin_id: String,
    pub provider_id: String,
    pub provider_name: String,
    pub methods: Vec<String>,
    pub method_labels: BTreeMap<String, String>,
}

#[derive(Debug, Clone)]
pub struct AuthChallenge {
    pub auth_id: String,
    pub verification_uri: Option<String>,
    pub user_code: Option<String>,
    pub instructions: Option<String>,
    pub interval_secs: u64,
    pub local_import: Option<ProbedLocalImport>,
    pub host_code_verifier: Option<String>,
    pub redirect_origin: Option<String>,
}

pub fn login_method_label(method: &str, labels: &BTreeMap<String, String>) -> String {
    if let Some(lbl) = labels
        .get(method)
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
    {
        return lbl.to_string();
    }
    match method {
        "local_import" => "本机客户端导入",
        "device_code" => "设备码登录",
        "oauth" => "浏览器账号登录",
        "team" => "团队版登录",
        other => other,
    }
    .into()
}

#[derive(Debug)]
pub struct PendingProviderHostGrant {
    pub plugin: String,
    pub provider: String,
    pub req: ProviderFinishRequest,
    pub host: String,
}

type PendingLocalProbe = (
    String,
    Option<String>,
    u64,
    PendingReply<Result<Option<ProbedLocalImport>, String>>,
);

#[derive(Default)]
pub struct ProviderLoginOverlayState {
    pub is_open: bool,
    pub opened_in_ui: bool,
    pub target: Option<LoginTargetSpec>,
    pub pending_auto_start: bool,
    pub selected_method: usize,
    pub label_text: String,
    pub manual_text: String,
    pub challenge: Option<AuthChallenge>,
    pub selected_import_source: usize,
    pub polling: bool,
    pub poll_attempt: u32,
    pub next_poll_at: Option<Instant>,
    pub pending_authorize: Option<PendingHubCall>,
    pub pending_local_probe: Option<PendingLocalProbe>,
    pub pending_finish: Option<PendingHubCall>,
    pub pending_poll_finish: Option<PendingHubCall>,
    pub pending_host_grant: Option<PendingProviderHostGrant>,
    pub callback_listener: Option<LocalCallbackListener>,
    pub status_text: Option<String>,
    pub error: Option<String>,
    pub done: Option<String>,
}

impl std::fmt::Debug for ProviderLoginOverlayState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProviderLoginOverlayState")
            .field("is_open", &self.is_open)
            .finish_non_exhaustive()
    }
}

fn copy_btn(ui: &mut Ui<'_>, btn: &str, text: &str, status: &mut Option<String>, msg: &str) {
    if ui.button(btn).outline().clicked() {
        ui.copy_text(text);
        *status = Some(msg.into());
    }
}

fn json_str(val: &Value, keys: &[&str]) -> Option<String> {
    keys.iter()
        .find_map(|k| val.get(*k).and_then(Value::as_str))
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

impl ProviderLoginOverlayState {
    fn clear_async(&mut self) {
        self.polling = false;
        self.poll_attempt = 0;
        self.next_poll_at = None;
        self.pending_authorize = None;
        self.pending_local_probe = None;
        self.pending_finish = None;
        self.pending_poll_finish = None;
        self.pending_host_grant = None;
        self.callback_listener = None;
    }

    pub fn open(&mut self, mut spec: LoginTargetSpec) {
        if spec.methods.is_empty() {
            spec.methods.push("oauth".into());
        }
        *self = Self {
            is_open: true,
            pending_auto_start: spec.methods.len() == 1,
            target: Some(spec),
            ..Default::default()
        };
    }

    pub fn close(&mut self, _ui: &mut Ui<'_>) {
        self.is_open = false;
        self.opened_in_ui = false;
        self.clear_async();
    }

    pub fn current_method(&self) -> String {
        self.target
            .as_ref()
            .and_then(|t| t.methods.get(self.selected_method))
            .cloned()
            .unwrap_or_else(|| "oauth".into())
    }

    pub fn start_authorize(&mut self, tx: &SessionClient) {
        let Some(target) = self.target.clone() else {
            return;
        };
        let method = self.current_method();
        self.clear_async();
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

    pub fn build_finish_request(&self, input_override: Option<String>) -> Option<Request> {
        let ch = self.challenge.as_ref()?;
        let target = self.target.as_ref()?;
        let raw = input_override.unwrap_or_else(|| self.manual_text.trim().to_string());
        let input = if let Some(verifier) = ch.host_code_verifier.as_deref() {
            json!({
                "callback_url": raw,
                "code_verifier": verifier,
                "redirect_origin": ch.redirect_origin.as_deref().unwrap_or(""),
            })
            .to_string()
        } else {
            raw
        };
        Some(Request::ProviderFinish {
            plugin: target.plugin_id.clone(),
            provider: target.provider_id.clone(),
            req: ProviderFinishRequest {
                auth_id: ch.auth_id.clone(),
                input,
                label: self.label_text.trim().to_string(),
            },
        })
    }

    pub fn finish_with_input(&mut self, tx: &SessionClient, input_override: Option<String>) {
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
        if let Some(req) = self.build_finish_request(input_override) {
            self.error = None;
            self.pending_finish = Some(PendingHubCall::start(tx, req));
        }
    }

    pub fn finish_now(&mut self, tx: &SessionClient) {
        self.finish_with_input(tx, None);
    }

    fn handle_authorized(&mut self, tx: &SessionClient, val: Value) {
        let Some(auth_id) = json_str(&val, &["auth_id", "device_code"]) else {
            self.error = Some(format!("服务商未返回登录会话标识：{val}"));
            return;
        };
        let verification_uri = json_str(
            &val,
            &["verification_uri_complete", "verification_uri", "url"],
        );
        let user_code = json_str(&val, &["user_code"]);
        let instructions = json_str(&val, &["instructions", "message"]);
        let interval_secs = val
            .get("interval")
            .and_then(Value::as_u64)
            .unwrap_or(5)
            .clamp(2, 15);
        if val.get("local_import").is_some_and(|v| !v.is_null()) {
            self.clear_async();
            self.status_text = Some("正在检测本机客户端登录凭据…".into());
            let probe = tx.request(|reply| Command::ProbeLocalImport {
                authorize_response: val,
                reply,
            });
            self.pending_local_probe = Some((auth_id, instructions, interval_secs, probe));
            return;
        }
        let cb = extract_localhost_callback_target(&val, verification_uri.as_deref());
        let redirect_origin = cb.as_ref().map(|t| t.origin.clone());
        self.challenge = Some(AuthChallenge {
            auth_id,
            verification_uri,
            user_code,
            instructions,
            interval_secs,
            local_import: None,
            host_code_verifier: json_str(&val, &["host_code_verifier"]),
            redirect_origin,
        });
        if let Some(target) = cb {
            self.polling = false;
            self.next_poll_at = None;
            match LocalCallbackListener::start(tx, &target) {
                Ok(listener) => {
                    self.status_text =
                        Some("正在启动本机自动回调监听，请在浏览器完成登录授权…".into());
                    self.callback_listener = Some(listener);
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
            self.status_text = Some("请在浏览器完成登录授权，完成后这里会自动保存密钥…".into());
            self.polling = true;
            self.poll_attempt = 0;
            self.next_poll_at = Some(Instant::now() + Duration::from_secs(interval_secs));
        }
    }

    fn finish_ok(&mut self, ui: &mut Ui<'_>, msg: Option<String>) -> String {
        if let Some(m) = &msg {
            self.done = Some(m.clone());
        }
        self.close(ui);
        msg.unwrap_or_else(|| "账号登录已完成".into())
    }

    pub fn poll_async(&mut self, ui: &mut Ui<'_>, tx: &SessionClient) -> Option<String> {
        if let Some(res) = self.pending_authorize.as_mut().and_then(|c| c.poll(ui)) {
            self.pending_authorize = None;
            match res {
                Ok(Response::ProviderAuthorized(val)) => self.handle_authorized(tx, val),
                Ok(_) => self.error = Some("登录响应异常，请重试".into()),
                Err(e) => self.error = Some(e),
            }
        }
        if let Some((_, _, _, ref probe)) = self.pending_local_probe
            && let Some(outcome) = probe.poll()
        {
            let (auth_id, instructions, interval_secs, _) = self.pending_local_probe.take()?;
            match outcome {
                Ok(Ok(Some(local))) => {
                    self.selected_import_source = local.first_detected_index().unwrap_or(0);
                    let cnt = local.sources.iter().filter(|s| s.is_detected()).count();
                    self.status_text = Some(if cnt > 0 {
                        format!("已检测到 {cnt} 个本机客户端凭据来源，请核对路径并确认导入")
                    } else {
                        "未在本机默认路径检测到已登录客户端，请先在对应客户端登录，或在下方粘贴凭据 JSON"
                            .into()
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
                }
                Ok(Ok(None)) => {
                    self.error = Some("插件未返回本机导入信息".into());
                    self.status_text = None;
                }
                Ok(Err(e)) => {
                    self.challenge = None;
                    self.error = Some(e);
                    self.status_text = None;
                }
                Err(()) => {
                    self.error = Some("检测本机导入失败，服务连接已断开".into());
                    self.status_text = None;
                }
            }
        }
        if let Some(res) = self.pending_finish.as_mut().and_then(|c| c.poll(ui)) {
            self.pending_finish = None;
            match res {
                Ok(Response::Added(msg)) => return Some(self.finish_ok(ui, Some(msg))),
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
                Ok(_) => return Some(self.finish_ok(ui, None)),
                Err(e) => self.error = Some(e),
            }
        }
        if let Some(res) = self.pending_poll_finish.as_mut().and_then(|c| c.poll(ui)) {
            self.pending_poll_finish = None;
            match res {
                Ok(Response::Added(msg)) => return Some(self.finish_ok(ui, Some(msg))),
                Ok(_) => return Some(self.finish_ok(ui, None)),
                Err(e) => {
                    let lower = e.to_ascii_lowercase();
                    let pending = ["pending", "refused", "slow_down"]
                        .iter()
                        .any(|k| lower.contains(k))
                        || ["等待", "尚未完成", "授权未完成"]
                            .iter()
                            .any(|k| e.contains(k));
                    if pending && self.poll_attempt < MAX_POLL_ATTEMPTS {
                        let interval = self.challenge.as_ref().map_or(5, |c| c.interval_secs);
                        self.status_text = Some(format!(
                            "等待浏览器确认授权…（第 {} 次检测，每 {interval} 秒自动重试）",
                            self.poll_attempt
                        ));
                        self.next_poll_at = Some(Instant::now() + Duration::from_secs(interval));
                    } else if pending {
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
        if let Some(ev) = self.callback_listener.as_mut().and_then(|l| l.poll()) {
            match ev {
                OAuthLoopbackEvent::Started(started) => {
                    self.status_text = Some(format!(
                        "已在本机端口 {} 启动自动回调监听，请在浏览器完成登录授权…",
                        started.bound_port
                    ));
                }
                OAuthLoopbackEvent::Received { target } => {
                    self.callback_listener = None;
                    self.manual_text = target;
                    self.status_text = Some("已自动接收浏览器授权回调，正在完成登录…".into());
                    self.finish_now(tx);
                }
                OAuthLoopbackEvent::Timeout => {
                    self.callback_listener = None;
                    self.status_text = Some("本地授权回调等待已超时，请点击重新发起授权".into());
                }
                OAuthLoopbackEvent::Error(err) => {
                    self.callback_listener = None;
                    self.status_text = Some(format!(
                        "自动回调监听失败（{err}），完成网页登录后请复制地址栏回调链接粘贴到下方"
                    ));
                }
            }
        }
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

    pub fn render(&mut self, ui: &mut Ui<'_>, p: &Palette, tx: &SessionClient) -> Option<String> {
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
        self.opened_in_ui = true;

        let title = self
            .target
            .as_ref()
            .map_or_else(|| "账号登录".into(), |t| t.provider_name.clone());
        let methods = self
            .target
            .as_ref()
            .map(|t| t.methods.clone())
            .unwrap_or_default();
        let busy = self.pending_authorize.is_some() || self.pending_finish.is_some();
        let (mut close_clicked, mut start_clicked, mut finish_clicked, mut local_confirm) =
            (false, false, false, false);
        let mut switched = None;

        let modal = modal_window_sized(ui, p, 520.0, 640.0, 1.0, !busy, |ui| {
            close_clicked |= modal_header_bar(ui, p, format!("账号登录 · {title}"), None).clicked();
            scroll_column(ui).px(20.0).py(16.0).gap(12.0).show(|ui| {
                if methods.len() > 1 {
                    let map = self.target.as_ref().map(|t| &t.method_labels);
                    let empty = BTreeMap::new();
                    let labels: Vec<String> = methods.iter().map(|m| login_method_label(m, map.unwrap_or(&empty))).collect();
                    field_label(ui, p, "选择登录方式", None);
                    switched = segmented_control(ui, p, &labels, self.selected_method);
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
                            tonal_section(ui, p).p(12.0).show(|ui| {
                                ui.row().w_fill().items_center().justify_between().gap(10.0).show(|ui| {
                                    ui.column().gap(2.0).show(|ui| {
                                        label(ui, type_scale::CAPTION, p.text_secondary, "一次性设备验证码");
                                        mono_text(ui, p.text_primary, code).font_weight(weight(700)).selectable();
                                    });
                                    copy_btn(ui, "复制验证码", code, &mut self.status_text, "已复制验证码到剪贴板");
                                });
                            });
                        }
                        if let Some(uri) = &ch.verification_uri {
                            tonal_section(ui, p).p(12.0).gap(8.0).show(|ui| {
                                label(ui, type_scale::CAPTION, p.text_secondary, "授权登录页面地址");
                                mono_text(ui, p.text_primary, uri).selectable();
                                ui.row().gap(8.0).show(|ui| {
                                    if ui.button("在浏览器打开登录页").primary().clicked() {
                                        open_external_url(uri);
                                    }
                                    copy_btn(ui, "复制链接", uri, &mut self.status_text, "已复制登录链接");
                                });
                            });
                        }
                        if let Some(inst) = &ch.instructions {
                            label(ui, type_scale::SUB, p.text_secondary, inst);
                        }
                        field_label(ui, p, "账号备注", Some("留空自动使用账号邮箱"));
                        ui.text_input(&mut self.label_text).placeholder("账号备注（留空自动使用账号邮箱）").w_fill();
                        field_label(ui, p, "回填授权码（选填）", Some("仅网页要求手动粘贴时填写"));
                        ui.text_input(&mut self.manual_text).placeholder("仅当网页要求粘贴授权码时填写").w_fill();
                    }
                }
                if let Some(grant) = &self.pending_host_grant {
                    label(ui, type_scale::SUB, p.text_secondary, format!("将授权此插件访问企业身份提供商域名：{}", grant.host));
                    label(ui, type_scale::CAPTION, p.text_tertiary, "该域名会加入此插件的运行时主机白名单，用于以后自动刷新 External IdP 令牌。");
                }

            });
            let local_mode = self
                .challenge
                .as_ref()
                .and_then(|c| c.local_import.as_ref());
            let has_paste = !self.manual_text.trim().is_empty();
            let source_ready = local_mode.is_some_and(|l| {
                l.sources
                    .get(self.selected_import_source)
                    .is_some_and(|s| s.is_detected())
            });
            modal_footer_bar(ui, p, |ui| {
                if ui.button("关闭").ghost().clicked() {
                    close_clicked = true;
                }
                if self.challenge.is_none() {
                    if ui.button("开始登录").primary().loading(busy).clicked() {
                        start_clicked = true;
                    }
                } else if local_mode.is_some() {
                    if ui.button("重新检测").outline().disabled(busy).clicked() {
                        start_clicked = true;
                    }
                    let btn = if self.pending_host_grant.is_some() {
                        "授权该域名并继续导入"
                    } else if has_paste {
                        "导入粘贴内容"
                    } else {
                        "确认读取并导入"
                    };
                    let enabled = self.pending_host_grant.is_some() || has_paste || source_ready;
                    if ui
                        .button(btn)
                        .primary()
                        .disabled(busy || !enabled)
                        .loading(busy)
                        .clicked()
                    {
                        if self.pending_host_grant.is_some() || has_paste {
                            finish_clicked = true;
                        } else {
                            local_confirm = true;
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
                    if ui.button("立即验证登录").primary().loading(busy).clicked() {
                        finish_clicked = true;
                    }
                }
            });
        });

        if let Some(idx) = switched {
            self.selected_method = idx;
            self.challenge = None;
            self.manual_text.clear();
            self.selected_import_source = 0;
            self.start_authorize(tx);
        }
        if start_clicked {
            self.start_authorize(tx);
        }
        if local_confirm {
            self.finish_with_input(tx, None);
        }
        if finish_clicked {
            self.finish_now(tx);
        }
        if close_clicked || modal.should_close() {
            self.close(ui);
        }
        None
    }
}
