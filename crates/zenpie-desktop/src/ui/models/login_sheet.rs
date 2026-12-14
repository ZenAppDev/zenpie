//! `460px` OAuth / Device-Code account login modal dialog with event-driven auto-polling
//! (`0.0%` idle CPU when closed or settled).

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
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

const CALLBACK_SUCCESS_HTML: &str = concat!(
    "<!doctype html><html lang=\"zh-CN\"><head><meta charset=\"utf-8\">",
    "<title>ZenPie 登录成功</title>",
    "<style>body{font-family:-apple-system,BlinkMacSystemFont,'Segoe UI',sans-serif;",
    "display:flex;align-items:center;justify-content:center;min-height:100vh;margin:0;",
    "background:#0f172a;color:#f8fafc}.card{padding:28px 36px;border-radius:14px;",
    "background:#1e293b;box-shadow:0 12px 32px rgba(0,0,0,.35);text-align:center}",
    "h1{margin:0 0 8px;font-size:20px}p{margin:0;color:#94a3b8;font-size:14px}</style></head>",
    "<body><div class=\"card\"><h1>登录成功，请返回 ZenPie</h1>",
    "<p>授权回调已自动提交，现在可以关闭此浏览器标签页。</p></div></body></html>"
);

#[derive(Debug, Clone, PartialEq, Eq)]
struct LocalCallbackTarget {
    port: u16,
    path: String,
    origin: String,
}

fn percent_decode_query_value(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < bytes.len() => {
                let hex = |b: u8| -> Option<u8> {
                    match b {
                        b'0'..=b'9' => Some(b - b'0'),
                        b'a'..=b'f' => Some(b - b'a' + 10),
                        b'A'..=b'F' => Some(b - b'A' + 10),
                        _ => None,
                    }
                };
                if let (Some(hi), Some(lo)) = (hex(bytes[i + 1]), hex(bytes[i + 2])) {
                    out.push((hi << 4) | lo);
                    i += 3;
                } else {
                    out.push(b'%');
                    i += 1;
                }
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn parse_localhost_redirect_uri(raw: &str) -> Option<LocalCallbackTarget> {
    let trimmed = raw.trim();
    let rest = trimmed.strip_prefix("http://")?;
    let (authority, path_part) = match rest.find(['/', '?', '#']) {
        Some(idx) => {
            let p = rest[idx..].split(['?', '#']).next().unwrap_or("/");
            (&rest[..idx], if p.is_empty() { "/" } else { p })
        }
        None => (rest, "/"),
    };
    let (host, port_str) = authority.rsplit_once(':')?;
    let host_low = host.to_ascii_lowercase();
    if host_low != "localhost" && host_low != "127.0.0.1" {
        return None;
    }
    let port = port_str.parse::<u16>().ok()?;
    if port == 0 {
        return None;
    }
    Some(LocalCallbackTarget {
        port,
        path: path_part.to_string(),
        origin: format!("http://{host}:{port}"),
    })
}

fn extract_localhost_callback_target(
    val: &Value,
    verification_uri: Option<&str>,
) -> Option<LocalCallbackTarget> {
    if let Some(explicit) = val.get("redirect_uri").and_then(Value::as_str)
        && let Some(target) = parse_localhost_redirect_uri(explicit)
    {
        return Some(target);
    }
    let uri = verification_uri?;
    let (_, query) = uri.split_once('?')?;
    let query = query.split('#').next().unwrap_or(query);
    for pair in query.split('&') {
        if let Some((k, v)) = pair.split_once('=')
            && k.eq_ignore_ascii_case("redirect_uri")
        {
            let decoded = percent_decode_query_value(v);
            if let Some(target) = parse_localhost_redirect_uri(&decoded) {
                return Some(target);
            }
        }
    }
    None
}

const CALLBACK_TIMEOUT: Duration = Duration::from_secs(600);

#[derive(Debug)]
struct LocalCallbackListener {
    port: u16,
    stop: Arc<AtomicBool>,
    rx: Receiver<String>,
}

impl LocalCallbackListener {
    fn start(target: &LocalCallbackTarget) -> Result<Self, String> {
        Self::start_with_timeout(target, CALLBACK_TIMEOUT)
    }

    fn start_with_timeout(target: &LocalCallbackTarget, timeout: Duration) -> Result<Self, String> {
        let bind_addr = SocketAddr::from(([127, 0, 0, 1], target.port));
        let listener = TcpListener::bind(bind_addr).map_err(|e| e.to_string())?;
        let bound_port = listener
            .local_addr()
            .map(|a| a.port())
            .unwrap_or(target.port);
        listener
            .set_nonblocking(true)
            .map_err(|e| format!("配置回调监听失败：{e}"))?;

        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop);
        let (tx, rx) = mpsc::channel();
        let expected_path = target.path.clone();
        let origin = if target.port == 0 {
            format!("http://127.0.0.1:{bound_port}")
        } else {
            target.origin.clone()
        };

        std::thread::Builder::new()
            .name("zenpie-oauth-cb".into())
            .spawn(move || {
                let started = Instant::now();
                while !stop_bg.load(Ordering::Relaxed) && started.elapsed() < timeout {
                    match listener.accept() {
                        Ok((mut stream, _)) => {
                            let _ = stream.set_nonblocking(false);
                            let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                            let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
                            let mut buf = [0u8; 4096];
                            let n = stream.read(&mut buf).unwrap_or(0);
                            if n == 0 {
                                continue;
                            }
                            let req_text = String::from_utf8_lossy(&buf[..n]);
                            let request_target = req_text
                                .lines()
                                .next()
                                .and_then(|line| line.split_whitespace().nth(1))
                                .unwrap_or_default();
                            let req_path = request_target.split('?').next().unwrap_or("");
                            if req_path != expected_path {
                                let _ = stream.write_all(
                                    b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                                );
                                continue;
                            }
                            let body = CALLBACK_SUCCESS_HTML.as_bytes();
                            let header = format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                body.len()
                            );
                            let _ = stream.write_all(header.as_bytes());
                            let _ = stream.write_all(body);
                            let _ = stream.flush();
                            let full_url = format!("{origin}{request_target}");
                            let _ = tx.send(full_url);
                            break;
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                            std::thread::sleep(Duration::from_millis(50));
                        }
                        Err(_) => break,
                    }
                }
            })
            .map_err(|e| e.to_string())?;

        Ok(Self {
            port: bound_port,
            stop,
            rx,
        })
    }

    fn try_recv(&self) -> Result<String, TryRecvError> {
        self.rx.try_recv()
    }
}

impl Drop for LocalCallbackListener {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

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
        "device_code" => "设备码登录".into(),
        "oauth" => "浏览器账号登录".into(),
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
    callback_listener: Option<LocalCallbackListener>,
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
            callback_listener: None,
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
                        let cb_target =
                            extract_localhost_callback_target(&val, verification_uri.as_deref());
                        self.challenge = Some(AuthChallenge {
                            auth_id,
                            verification_uri,
                            user_code,
                            instructions,
                            interval_secs,
                        });
                        if let Some(target) = cb_target {
                            self.polling = false;
                            self.next_poll_at = None;
                            match LocalCallbackListener::start(&target) {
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
                            self.status_text =
                                Some("请在浏览器完成登录授权，完成后这里会自动保存密钥…".into());
                            self.polling = true;
                            self.poll_attempt = 0;
                            self.next_poll_at =
                                Some(Instant::now() + Duration::from_secs(interval_secs));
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

        // 3b. Localhost PKCE callback listener
        if let Some(listener) = self.callback_listener.as_ref() {
            match listener.try_recv() {
                Ok(captured_url) => {
                    self.callback_listener = None;
                    self.manual_text = captured_url;
                    self.status_text = Some("已自动接收浏览器授权回调，正在完成登录…".into());
                    self.finish_now(tx);
                }
                Err(TryRecvError::Empty) => {
                    ui.request_repaint_after(Duration::from_millis(120));
                }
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
                            if ui.button("关闭").ghost().clicked() {
                                close_clicked = true;
                            }
                            if self.challenge.is_none() {
                                if ui.button("开始登录").primary().loading(busy).clicked() {
                                    start_clicked = true;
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

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::TcpStream;

    use serde_json::json;

    use super::*;

    #[test]
    fn extracts_localhost_callback_target_from_explicit_or_query_redirect_uri() {
        let from_query = extract_localhost_callback_target(
            &json!({ "auth_id": "s1" }),
            Some(
                "https://auth.openai.com/oauth/authorize?client_id=abc&redirect_uri=http%3A%2F%2Flocalhost%3A1455%2Fauth%2Fcallback&state=s1",
            ),
        )
        .expect("query redirect_uri");
        assert_eq!(from_query.port, 1455);
        assert_eq!(from_query.path, "/auth/callback");
        assert_eq!(from_query.origin, "http://localhost:1455");

        let from_field = extract_localhost_callback_target(
            &json!({ "redirect_uri": "http://127.0.0.1:8765/cb" }),
            None,
        )
        .expect("explicit redirect_uri");
        assert_eq!(from_field.port, 8765);
        assert_eq!(from_field.path, "/cb");

        assert!(
            extract_localhost_callback_target(
                &json!({ "redirect_uri": "https://example.com/callback" }),
                None,
            )
            .is_none()
        );
    }

    #[test]
    fn localhost_callback_listener_ignores_favicon_and_captures_oauth_code() {
        let target = LocalCallbackTarget {
            port: 0,
            path: "/auth/callback".into(),
            origin: "http://127.0.0.1:0".into(),
        };
        let listener = LocalCallbackListener::start(&target).expect("bind ephemeral port");
        let port = listener.port;
        assert!(port > 0);

        // Non-matching path gets 404 and keeps listener alive
        let mut fav = TcpStream::connect(("127.0.0.1", port)).expect("connect favicon");
        fav.write_all(b"GET /favicon.ico HTTP/1.1\r\nHost: localhost\r\n\r\n")
            .expect("write favicon");
        let mut fav_resp = String::new();
        let _ = fav.read_to_string(&mut fav_resp);
        assert!(fav_resp.starts_with("HTTP/1.1 404"));

        // Real callback returns 200 Chinese success HTML and delivers full URL
        let mut cb = TcpStream::connect(("127.0.0.1", port)).expect("connect callback");
        cb.write_all(
            b"GET /auth/callback?code=code_123&state=st_456 HTTP/1.1\r\nHost: localhost\r\n\r\n",
        )
        .expect("write callback");
        let mut resp = String::new();
        let _ = cb.read_to_string(&mut resp);
        assert!(resp.starts_with("HTTP/1.1 200 OK"));
        assert!(resp.contains("登录成功，请返回 ZenPie"));

        let captured = listener
            .rx
            .recv_timeout(Duration::from_secs(2))
            .expect("captured url");
        assert_eq!(
            captured,
            format!("http://127.0.0.1:{port}/auth/callback?code=code_123&state=st_456")
        );
    }

    #[test]
    fn localhost_callback_listener_expires_and_releases_port() {
        let target = LocalCallbackTarget {
            port: 0,
            path: "/auth/callback".into(),
            origin: "http://127.0.0.1:0".into(),
        };
        let listener =
            LocalCallbackListener::start_with_timeout(&target, Duration::from_millis(80))
                .expect("bind ephemeral port");
        let port = listener.port;
        assert!(port > 0);

        let wait_res = listener.rx.recv_timeout(Duration::from_secs(2));
        assert!(matches!(
            wait_res,
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected)
        ));

        // Once the background listener thread exits on timeout, the port is cleanly released.
        let rebound = TcpListener::bind(("127.0.0.1", port));
        assert!(
            rebound.is_ok(),
            "timed-out callback listener must release port {port}: {rebound:?}"
        );
    }
}
