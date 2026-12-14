//! Dedicated MCP OAuth 2.1 login modal, loopback callback polling, external OAuth host-grant
//! consent UI, and reusable OAuth status/form helpers for the MCP workbench.

use std::sync::mpsc::TryRecvError;
use std::time::Duration;

use cpui::Ui;
use cpui_icons::IconName;
use tokio::sync::mpsc::UnboundedSender;
use zenpie_api::{
    McpOAuthAuthorizeRequest, McpOAuthFinishRequest, McpServerInfo, McpServerOAuthInfo,
};

use crate::hub::{Request, Response};
use crate::pages::Status;
use crate::session::Command;
use crate::tokens::{Palette, type_scale};
use crate::ui::components::{
    c, hairline_h, info_pill, label, mono_chip, mono_text, status_pill, subtle_pill, tonal_section,
    weight,
};
use crate::ui::key_sheet::{PendingHubCall, field_label, open_external_url, sheet_error_box};
use crate::ui::models::login_sheet::callback::{LocalCallbackListener, LocalCallbackTarget};

const MCP_OAUTH_DIALOG_KEY: &str = "mcp-oauth-login-modal";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum InspectorOAuthAction {
    None,
    StartLogin,
    Logout,
}

#[derive(Debug)]
pub(super) enum McpOAuthSheetOutcome {
    KeepOpen,
    Closed,
    OpenEditServer(Box<McpServerInfo>),
    Succeeded { server_id: String, label: String },
}

#[derive(Debug)]
enum PendingCallKind {
    Authorize,
    Finish,
}

#[derive(Debug)]
enum PendingHostGrant {
    Authorize {
        plugin_id: String,
        hosts: Vec<String>,
        stage: Option<String>,
        message: Option<String>,
        req: McpOAuthAuthorizeRequest,
    },
    Finish {
        plugin_id: String,
        hosts: Vec<String>,
        stage: Option<String>,
        message: Option<String>,
        req: McpOAuthFinishRequest,
    },
}

/// Modal state for interactive MCP OAuth 2.1 browser sign-in.
#[derive(Debug)]
pub(super) struct McpOAuthSheetState {
    server: McpServerInfo,
    opened_in_ui: bool,
    pending_start: bool,
    use_ephemeral_port_fallback: bool,
    callback_listener: Option<LocalCallbackListener>,
    last_auth_req: Option<McpOAuthAuthorizeRequest>,
    last_finish_req: Option<McpOAuthFinishRequest>,
    auth_id: Option<String>,
    verification_uri: Option<String>,
    issuer: Option<String>,
    manual_callback: String,
    pending_host_grant: Option<PendingHostGrant>,
    error_kind: Option<String>,
    error_msg: Option<String>,
    status_text: Option<String>,
    pending_call: Option<(PendingCallKind, PendingHubCall)>,
}

impl McpOAuthSheetState {
    pub(super) fn open(server: McpServerInfo) -> Self {
        Self {
            server,
            opened_in_ui: false,
            pending_start: true,
            use_ephemeral_port_fallback: false,
            callback_listener: None,
            last_auth_req: None,
            last_finish_req: None,
            auth_id: None,
            verification_uri: None,
            issuer: None,
            manual_callback: String::new(),
            pending_host_grant: None,
            error_kind: None,
            error_msg: None,
            status_text: None,
            pending_call: None,
        }
    }

    fn start_authorize(&mut self, tx: &UnboundedSender<Command>) {
        self.pending_host_grant = None;
        self.error_kind = None;
        self.error_msg = None;
        self.auth_id = None;
        self.verification_uri = None;
        self.callback_listener = None;
        self.last_finish_req = None;

        let oauth = self.server.oauth.as_ref();
        let static_client = oauth
            .and_then(|o| o.client_id.as_deref())
            .is_some_and(|s| !s.trim().is_empty());
        let port = if self.use_ephemeral_port_fallback {
            0
        } else {
            oauth.and_then(|o| o.callback_port).unwrap_or(0)
        };
        let target = LocalCallbackTarget::for_loopback(static_client, port, "/callback");
        let listener = match LocalCallbackListener::start(&target) {
            Ok(l) => l,
            Err(err) => {
                self.error_kind = Some("port_bind_failed".into());
                self.error_msg = Some(err);
                self.status_text = None;
                return;
            }
        };
        let redirect_uri = listener.redirect_uri.clone();
        self.callback_listener = Some(listener);
        let req = McpOAuthAuthorizeRequest {
            redirect_uri,
            client_id: oauth.and_then(|o| o.client_id.clone()),
            scopes: oauth.and_then(|o| o.custom_scopes.clone()),
        };
        self.last_auth_req = Some(req.clone());
        self.status_text = Some("正在发现 OAuth 2.1 授权端点并准备登录链接…".into());
        self.pending_call = Some((
            PendingCallKind::Authorize,
            PendingHubCall::start(
                tx,
                Request::McpOAuthAuthorize {
                    server_id: self.server.id.clone(),
                    req,
                },
            ),
        ));
    }

    fn submit_finish(&mut self, tx: &UnboundedSender<Command>, callback_url: String) {
        let Some(auth_id) = self.auth_id.clone() else {
            self.error_msg = Some("当前没有进行中的 OAuth 授权会话，请重新发起登录".into());
            return;
        };
        let trimmed = callback_url.trim().to_string();
        if trimmed.is_empty() {
            self.error_msg = Some("请先粘贴完整的浏览器回调链接".into());
            return;
        }
        let req = McpOAuthFinishRequest {
            auth_id,
            callback_url: trimmed,
        };
        self.last_finish_req = Some(req.clone());
        self.error_kind = None;
        self.error_msg = None;
        self.pending_host_grant = None;
        self.status_text = Some("正在向授权服务器换取令牌并加密保存…".into());
        self.pending_call = Some((
            PendingCallKind::Finish,
            PendingHubCall::start(
                tx,
                Request::McpOAuthFinish {
                    server_id: self.server.id.clone(),
                    req,
                },
            ),
        ));
    }

    fn approve_host_grant(&mut self, tx: &UnboundedSender<Command>) {
        let Some(grant) = self.pending_host_grant.take() else {
            return;
        };
        self.error_kind = None;
        self.error_msg = None;
        match grant {
            PendingHostGrant::Authorize {
                plugin_id,
                hosts,
                req,
                ..
            } => {
                self.status_text = Some(format!("正在授权访问 {} 并继续发现…", hosts.join("、")));
                self.pending_call = Some((
                    PendingCallKind::Authorize,
                    PendingHubCall::start(
                        tx,
                        Request::GrantMcpOAuthHostsAndAuthorize {
                            plugin_id,
                            server_id: self.server.id.clone(),
                            hosts,
                            req,
                        },
                    ),
                ));
            }
            PendingHostGrant::Finish {
                plugin_id,
                hosts,
                req,
                ..
            } => {
                self.status_text = Some(format!("正在授权访问 {} 并换取令牌…", hosts.join("、")));
                self.pending_call = Some((
                    PendingCallKind::Finish,
                    PendingHubCall::start(
                        tx,
                        Request::GrantMcpOAuthHostsAndFinish {
                            plugin_id,
                            server_id: self.server.id.clone(),
                            hosts,
                            req,
                        },
                    ),
                ));
            }
        }
    }

    fn poll_async(
        &mut self,
        ui: &mut Ui<'_>,
        tx: &UnboundedSender<Command>,
    ) -> Option<McpOAuthSheetOutcome> {
        if let Some((kind, mut call)) = self.pending_call.take() {
            if let Some(res) = call.poll(ui) {
                match (kind, res) {
                    (PendingCallKind::Authorize, Ok(Response::McpOAuthAuthorized(resp))) => {
                        match resp.status.as_str() {
                            "needs_host_grant" => {
                                self.status_text = None;
                                if let Some(req) = self.last_auth_req.clone() {
                                    self.pending_host_grant = Some(PendingHostGrant::Authorize {
                                        plugin_id: if resp.plugin_id.is_empty() {
                                            self.server.plugin_id.clone()
                                        } else {
                                            resp.plugin_id
                                        },
                                        hosts: resp.hosts,
                                        stage: resp.stage,
                                        message: resp.message,
                                        req,
                                    });
                                }
                            }
                            "error" => {
                                self.callback_listener = None;
                                self.status_text = None;
                                self.error_kind = resp.error_kind;
                                self.error_msg = Some(
                                    resp.message
                                        .unwrap_or_else(|| "OAuth 授权发现失败，请重试".into()),
                                );
                            }
                            "ready" => {
                                self.auth_id = resp.auth_id;
                                self.issuer = resp.issuer;
                                if let Some(uri) = resp.verification_uri {
                                    open_external_url(&uri);
                                    self.verification_uri = Some(uri);
                                }
                                let port_hint = self
                                    .callback_listener
                                    .as_ref()
                                    .map(|l| format!("（监听本机端口 {}）", l.port))
                                    .unwrap_or_default();
                                self.status_text = Some(format!(
                                    "已在浏览器打开授权页，请在浏览器完成登录后自动返回{port_hint}。"
                                ));
                            }
                            other => {
                                self.status_text = None;
                                self.error_msg = Some(format!("收到未知 OAuth 响应状态：{other}"));
                            }
                        }
                    }
                    (PendingCallKind::Finish, Ok(Response::McpOAuthFinished(resp))) => {
                        match resp.status.as_str() {
                            "needs_host_grant" => {
                                self.status_text = None;
                                if let Some(req) = self.last_finish_req.clone() {
                                    self.pending_host_grant = Some(PendingHostGrant::Finish {
                                        plugin_id: if resp.plugin_id.is_empty() {
                                            self.server.plugin_id.clone()
                                        } else {
                                            resp.plugin_id
                                        },
                                        hosts: resp.hosts,
                                        stage: resp.stage,
                                        message: resp.message,
                                        req,
                                    });
                                }
                            }
                            "ok" => {
                                self.callback_listener = None;
                                ui.close_dialog(MCP_OAUTH_DIALOG_KEY);
                                return Some(McpOAuthSheetOutcome::Succeeded {
                                    server_id: self.server.id.clone(),
                                    label: self.server.label.clone(),
                                });
                            }
                            other => {
                                self.auth_id = None;
                                self.verification_uri = None;
                                self.callback_listener = None;
                                self.last_finish_req = None;
                                self.status_text = None;
                                self.error_msg =
                                    Some(resp.message.unwrap_or_else(|| {
                                        format!("OAuth 令牌换取失败（{other}）")
                                    }));
                            }
                        }
                    }
                    (PendingCallKind::Finish, Err(err)) => {
                        self.auth_id = None;
                        self.verification_uri = None;
                        self.callback_listener = None;
                        self.last_finish_req = None;
                        self.status_text = None;
                        self.error_msg = Some(err);
                    }
                    (_, Err(err)) => {
                        self.status_text = None;
                        self.error_msg = Some(err);
                    }
                    _ => {}
                }
            } else {
                self.pending_call = Some((kind, call));
            }
        }

        // Poll loopback listener while awaiting browser redirect (0% idle CPU when closed/settled)
        if self.auth_id.is_some()
            && self.pending_call.is_none()
            && self.pending_host_grant.is_none()
            && let Some(listener) = self.callback_listener.as_ref()
        {
            match listener.try_recv() {
                Ok(cb_url) => {
                    self.callback_listener = None;
                    self.submit_finish(tx, cb_url);
                }
                Err(TryRecvError::Empty) => {
                    ui.request_repaint_after(Duration::from_millis(120));
                }
                Err(TryRecvError::Disconnected) => {
                    self.callback_listener = None;
                    self.status_text =
                        Some("本机回调监听已超时，请粘贴浏览器回调地址或点击重新发起登录。".into());
                }
            }
        }
        None
    }

    pub(super) fn render(
        &mut self,
        ui: &mut Ui<'_>,
        p: &Palette,
        tx: &UnboundedSender<Command>,
    ) -> McpOAuthSheetOutcome {
        if self.pending_start {
            self.pending_start = false;
            self.start_authorize(tx);
        }
        if let Some(done) = self.poll_async(ui, tx) {
            return done;
        }
        if !self.opened_in_ui {
            ui.open_dialog(MCP_OAUTH_DIALOG_KEY);
            self.opened_in_ui = true;
        }

        let busy = self.pending_call.is_some();
        let mut close_now = false;
        let mut retry_now = false;
        let mut retry_ephemeral = false;
        let mut approve_hosts = false;
        let mut submit_manual = false;
        let mut open_edit = false;
        let title = format!("OAuth 授权登录 · {}", self.server.label);

        ui.dialog(MCP_OAUTH_DIALOG_KEY).title(title).children(|ui| {
            ui.column().w(480.0).gap(12.0).children(|ui| {
                hairline_h(ui, p);
                mono_text(ui, p.text_secondary, &self.server.url)
                    .w_fill()
                    .selectable();

                if let Some(st) = &self.status_text {
                    label(ui, type_scale::SUB, p.text_secondary, st).w_fill();
                }

                if let Some(grant) = &self.pending_host_grant {
                    let (hosts, stage, msg) = match grant {
                        PendingHostGrant::Authorize {
                            hosts,
                            stage,
                            message,
                            ..
                        }
                        | PendingHostGrant::Finish {
                            hosts,
                            stage,
                            message,
                            ..
                        } => (hosts, stage.as_deref(), message.as_deref()),
                    };
                    tonal_section(ui, p)
                        .p(12.0)
                        .gap(8.0)
                        .bg(c(p.surface_container_high))
                        .border(1.0, c(p.hairline))
                        .children(|ui| {
                            ui.row().items_center().gap(6.0).children(|ui| {
                                status_pill(ui, p, Status::Warn, "需要域名访问授权");
                                if let Some(stg) = stage {
                                    subtle_pill(ui, p, stage_label(stg));
                                }
                            });
                            label(
                                ui,
                                type_scale::SUB,
                                p.text_primary,
                                msg.unwrap_or("该 MCP 服务将 OAuth 认证托管在外部域名，需要你的明确许可后才会发起网络请求："),
                            )
                            .w_fill();
                            ui.row().w_fill().flex_wrap().gap(6.0).children(|ui| {
                                for h in hosts {
                                    mono_chip(ui, p, h);
                                }
                            });
                            ui.row().w_fill().justify_end().gap(8.0).children(|ui| {
                                if ui.button("取消").ghost().disabled(busy).clicked() {
                                    close_now = true;
                                }
                                if ui
                                    .button("信任域名并继续登录")
                                    .primary()
                                    .disabled(busy)
                                    .clicked()
                                {
                                    approve_hosts = true;
                                }
                            });
                        });
                }

                if let Some(err) = &self.error_msg {
                    sheet_error_box(ui, p, err);
                    match self.error_kind.as_deref() {
                        Some("no_registration" | "client_refused") => {
                            label(
                                ui,
                                type_scale::CAPTION,
                                p.text_secondary,
                                "该服务端未开放动态客户端注册（或仅允许白名单客户端）。请在「编辑连接」中填写你自己的 OAuth App（Client ID / Client Secret / 固定回调端口）后再登录。",
                            )
                            .w_fill();
                            ui.row().w_fill().flex_wrap().gap(8.0).children(|ui| {
                                if ui.button("配置自定义 OAuth App").primary().clicked() {
                                    open_edit = true;
                                }
                                if ui.button("重试").outline().disabled(busy).clicked() {
                                    retry_now = true;
                                }
                            });
                        }
                        Some("firewall_blocked") => {
                            label(
                                ui,
                                type_scale::CAPTION,
                                p.text_secondary,
                                "上游防火墙（如 Cloudflare WAF）或代理拦截了 OAuth 发现请求。请检查网络代理配置后重试。",
                            )
                            .w_fill();
                            if ui.button("重试").primary().disabled(busy).clicked() {
                                retry_now = true;
                            }
                        }
                        Some("no_sign_in") => {
                            label(
                                ui,
                                type_scale::CAPTION,
                                p.text_secondary,
                                "该 MCP 服务未公布 OAuth 2.1 元数据，可能是免密钥服务或需要改用 API Key 请求头。",
                            )
                            .w_fill();
                            if ui.button("编辑连接设置").outline().clicked() {
                                open_edit = true;
                            }
                        }
                        Some("port_bind_failed") => {
                            ui.row().w_fill().flex_wrap().gap(8.0).children(|ui| {
                                if ui.button("改用自动临时端口重试").primary().clicked() {
                                    retry_ephemeral = true;
                                }
                                if ui.button("编辑固定端口").outline().clicked() {
                                    open_edit = true;
                                }
                            });
                        }
                        _ => {
                            if ui.button("重新发起登录").outline().disabled(busy).clicked() {
                                retry_now = true;
                            }
                        }
                    }
                }

                if let Some(uri) = &self.verification_uri {
                    tonal_section(ui, p).p(12.0).gap(8.0).children(|ui| {
                        if let Some(iss) = &self.issuer {
                            ui.row().w_fill().flex_wrap().items_center().gap(6.0).children(|ui| {
                                label(ui, type_scale::CAPTION, p.text_secondary, "认证服务");
                                mono_chip(ui, p, iss);
                            });
                        }
                        ui.row().w_fill().flex_wrap().gap(8.0).children(|ui| {
                            if ui
                                .button("在浏览器中打开")
                                .icon(IconName::ExternalLink)
                                .primary()
                                .disabled(busy)
                                .clicked()
                            {
                                open_external_url(uri);
                            }
                            if ui
                                .button("复制授权链接")
                                .icon(IconName::Copy)
                                .outline()
                                .clicked()
                            {
                                ui.copy_text(uri);
                                self.status_text = Some("已复制授权链接到剪贴板".into());
                            }
                        });
                    });

                    ui.column().w_fill().gap(6.0).children(|ui| {
                        field_label(
                            ui,
                            p,
                            "手动粘贴回调链接（兜底）",
                            Some("若在另一台设备完成登录或浏览器未自动跳回，可将地址栏回调 URL 粘贴到此处"),
                        );
                        let resp = ui
                            .text_input(&mut self.manual_callback)
                            .placeholder("http://127.0.0.1:.../callback?code=...&state=...")
                            .w_fill();
                        if resp.submitted() && !busy {
                            submit_manual = true;
                        }
                    });
                }

                hairline_h(ui, p);
                ui.row()
                    .w_fill()
                    .justify_end()
                    .gap(8.0)
                    .children(|ui| {
                        if ui.button("关闭").ghost().clicked() {
                            close_now = true;
                        }
                        if self.verification_uri.is_some()
                            && self.pending_host_grant.is_none()
                            && ui
                                .button(if busy { "正在验证…" } else { "提交回调地址" })
                                .primary()
                                .disabled(busy || self.manual_callback.trim().is_empty())
                                .clicked()
                        {
                            submit_manual = true;
                        }
                    });
            });
        });

        if close_now {
            self.callback_listener = None;
            ui.close_dialog(MCP_OAUTH_DIALOG_KEY);
            return McpOAuthSheetOutcome::Closed;
        }
        if open_edit {
            self.callback_listener = None;
            ui.close_dialog(MCP_OAUTH_DIALOG_KEY);
            return McpOAuthSheetOutcome::OpenEditServer(Box::new(self.server.clone()));
        }
        if approve_hosts {
            self.approve_host_grant(tx);
        } else if retry_ephemeral {
            self.use_ephemeral_port_fallback = true;
            self.start_authorize(tx);
        } else if retry_now {
            self.start_authorize(tx);
        } else if submit_manual {
            let cb = self.manual_callback.clone();
            self.submit_finish(tx, cb);
        }
        McpOAuthSheetOutcome::KeepOpen
    }
}

fn stage_label(stage: &str) -> &'static str {
    match stage {
        "resource_metadata" => "资源元数据发现",
        "authorization_server_metadata" => "认证服务器发现",
        "registration" => "动态客户端注册",
        "token_endpoint" => "令牌端点交换",
        "redirect" => "重定向跳转",
        _ => "外部 OAuth 域名",
    }
}

/// Detects whether an HTTP MCP `test_server` error message looks like HTTP 401 / auth required.
pub(super) fn looks_like_oauth_401(msg: Option<&str>) -> bool {
    let Some(raw) = msg else {
        return false;
    };
    let lower = raw.to_ascii_lowercase();
    lower.contains("401")
        || lower.contains("unauthorized")
        || lower.contains("auth-expired")
        || lower.contains("mcp_oauth_401")
        || raw.contains("未授权")
        || raw.contains("凭据失效")
}

/// Formats human-readable OAuth status pill `(Status, label)` for inspector & test helpers.
pub(super) fn oauth_status_badge(
    oauth: &McpServerOAuthInfo,
    now_secs: u64,
) -> (Status, &'static str) {
    if oauth.dead || oauth.keys.iter().any(|k| k.health == "invalid") {
        (Status::Error, "OAuth 已过期")
    } else if !oauth.signed_in {
        (Status::Warn, "OAuth 待登录")
    } else if oauth.retry_at.is_some_and(|r| r > now_secs) {
        (Status::Warn, "续期冷却中")
    } else {
        (Status::Ok, "OAuth 已授权")
    }
}

/// Renders the OAuth 2.1 authorization section inside the MCP server inspector card.
pub(super) fn render_inspector_oauth_section(
    ui: &mut Ui<'_>,
    p: &Palette,
    server: &McpServerInfo,
    logout_busy: bool,
) -> InspectorOAuthAction {
    let mut action = InspectorOAuthAction::None;
    let now_secs = zenpie_x::now_unix_secs();

    hairline_h(ui, p);
    match server.oauth.as_ref().filter(|o| o.enabled || o.signed_in) {
        Some(oauth) => {
            let (st, badge_label) = oauth_status_badge(oauth, now_secs);
            ui.column().w_fill().gap(8.0).children(|ui| {
                ui.row()
                    .w_fill()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(8.0)
                    .children(|ui| {
                        ui.row().flex_wrap().items_center().gap(6.0).children(|ui| {
                            label(ui, type_scale::BODY, p.text_primary, "OAuth 2.1 授权")
                                .font_weight(weight(600));
                            status_pill(ui, p, st, badge_label);
                            if oauth.has_refresh_token && oauth.signed_in && !oauth.dead {
                                info_pill(ui, p, "自动续期");
                            }
                            if oauth.client_id.is_some() {
                                subtle_pill(ui, p, "自定义 App");
                            }
                        });
                        ui.row().flex_wrap().items_center().gap(6.0).children(|ui| {
                            if !oauth.signed_in {
                                if ui.button("OAuth 授权登录").primary().clicked() {
                                    action = InspectorOAuthAction::StartLogin;
                                }
                            } else if oauth.dead {
                                if ui.button("重新授权").primary().clicked() {
                                    action = InspectorOAuthAction::StartLogin;
                                }
                                if ui
                                    .button("退出登录")
                                    .danger()
                                    .ghost()
                                    .disabled(logout_busy)
                                    .clicked()
                                {
                                    action = InspectorOAuthAction::Logout;
                                }
                            } else {
                                if ui.button("重新授权").outline().clicked() {
                                    action = InspectorOAuthAction::StartLogin;
                                }
                                if ui
                                    .button("退出登录")
                                    .danger()
                                    .ghost()
                                    .disabled(logout_busy)
                                    .clicked()
                                {
                                    action = InspectorOAuthAction::Logout;
                                }
                            }
                        });
                    });

                let mut details = Vec::new();
                if let Some(iss) = oauth.issuer.as_deref() {
                    details.push(format!("认证域：{iss}"));
                }
                if let Some(exp) = oauth.expires_at
                    && oauth.signed_in
                {
                    if exp > now_secs {
                        let mins = (exp - now_secs).div_ceil(60);
                        details.push(format!("访问令牌约 {mins} 分钟后到期"));
                    } else if oauth.has_refresh_token && !oauth.dead {
                        details.push("访问令牌已到期，将在下次调用时自动无感续期".into());
                    } else {
                        details.push("访问令牌已过期，请点击「重新授权」".into());
                    }
                }
                if let Some(retry) = oauth.retry_at
                    && retry > now_secs
                {
                    details.push(format!("刷新冷却中（约 {} 秒后重试）", retry - now_secs));
                }
                if !details.is_empty() {
                    label(
                        ui,
                        type_scale::CAPTION,
                        p.text_secondary,
                        details.join(" · "),
                    )
                    .w_fill();
                }
            });
        }
        None => {
            ui.row()
                .w_fill()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(8.0)
                .children(|ui| {
                    label(
                        ui,
                        type_scale::SUB,
                        p.text_secondary,
                        "支持 OAuth 2.1 的远程服务可直接通过浏览器授权登录",
                    );
                    if ui.button("OAuth 授权登录").outline().clicked() {
                        action = InspectorOAuthAction::StartLogin;
                    }
                });
        }
    }
    action
}

/// Renders the optional masked `client_secret` input in manual-add OAuth mode (keeps `paste_import.rs` compact).
pub(super) fn render_manual_oauth_secret_input(
    ui: &mut Ui<'_>,
    p: &Palette,
    secret: &mut String,
    busy: bool,
) {
    tonal_section(ui, p).p(10.0).gap(6.0).children(|ui| {
        label(
            ui,
            type_scale::SUB,
            p.text_primary,
            "自定义 OAuth App Client Secret（选填，仅固定 App 需要）",
        );
        ui.text_input(secret)
            .password()
            .revealable()
            .disabled(busy)
            .placeholder("使用动态注册可留空；填写后将在本机加密保存")
            .w_fill();
    });
}

#[cfg(test)]
#[path = "mcp_oauth_sheet_tests.rs"]
mod tests;
