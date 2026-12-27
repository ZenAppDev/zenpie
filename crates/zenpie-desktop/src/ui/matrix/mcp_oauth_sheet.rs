use crate::ui::components::{
    ContainerDynExt, c, hairline_h, info_pill, label, modal_footer_bar, modal_header_bar,
    modal_window_sized, mono_chip, mono_text, scroll_column, status_pill, subtle_pill,
    tonal_section, weight,
};
use crate::ui::key_sheet::mcp_oauth_fields::render_oauth_secret_input_card;
use crate::ui::key_sheet::{PendingHubCall, field_label, open_external_url, sheet_error_box};
use crate::ui::models::login_sheet::callback::{
    LocalCallbackListener, LocalCallbackTarget, OAuthLoopbackEvent,
};
use cpui::Ui;
use cpui_icons::IconName;
use desktop_model::hub::{Request, Response};
use desktop_model::pages::Status;
use desktop_model::session::SessionClient;
use desktop_model::tokens::{Palette, type_scale};
use zenpie_api::{
    McpOAuthAuthorizeRequest, McpOAuthFinishRequest, McpServerInfo, McpServerOAuthInfo,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InspectorOAuthAction {
    None,
    StartLogin,
    Logout,
}

#[derive(Debug)]
pub enum McpOAuthSheetOutcome {
    KeepOpen,
    Closed,
    OpenEditServer(Box<McpServerInfo>),
    Succeeded { server_id: String, label: String },
}

#[derive(Debug)]
pub enum PendingCallKind {
    Authorize,
    Finish,
}

#[derive(Debug)]
pub enum PendingHostGrant {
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

#[derive(Debug)]
pub struct McpOAuthSheetState {
    pub server: McpServerInfo,
    pub opened_in_ui: bool,
    pub pending_start: bool,
    pub use_ephemeral_port_fallback: bool,
    pub awaiting_loopback_start: bool,
    pub callback_listener: Option<LocalCallbackListener>,
    pub last_auth_req: Option<McpOAuthAuthorizeRequest>,
    pub last_finish_req: Option<McpOAuthFinishRequest>,
    pub auth_id: Option<String>,
    pub verification_uri: Option<String>,
    pub issuer: Option<String>,
    pub manual_callback: String,
    pub pending_host_grant: Option<PendingHostGrant>,
    pub error_kind: Option<String>,
    pub error_msg: Option<String>,
    pub status_text: Option<String>,
    pub pending_call: Option<(PendingCallKind, PendingHubCall)>,
}

impl McpOAuthSheetState {
    pub fn open(server: McpServerInfo) -> Self {
        Self {
            server,
            opened_in_ui: false,
            pending_start: true,
            use_ephemeral_port_fallback: false,
            awaiting_loopback_start: false,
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

    fn clear_error(&mut self) {
        self.pending_host_grant = None;
        self.error_kind = None;
        self.error_msg = None;
    }

    fn reset_finish_state(&mut self) {
        self.auth_id = None;
        self.verification_uri = None;
        self.awaiting_loopback_start = false;
        self.callback_listener = None;
        self.last_finish_req = None;
        self.status_text = None;
    }

    pub fn start_authorize(&mut self, _waker: cpui::Waker, tx: &SessionClient) {
        self.clear_error();
        self.reset_finish_state();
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
        let listener = match LocalCallbackListener::start(tx, &target) {
            Ok(l) => l,
            Err(err) => {
                self.error_kind = Some("port_bind_failed".into());
                self.error_msg = Some(err);
                return;
            }
        };
        self.callback_listener = Some(listener);
        self.awaiting_loopback_start = true;
        self.status_text = Some("正在启动本机回调监听并准备 OAuth 2.1 登录链接…".into());
    }

    pub fn submit_finish(&mut self, tx: &SessionClient, callback_url: String) {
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
        self.clear_error();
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

    pub fn approve_host_grant(&mut self, tx: &SessionClient) {
        let Some(grant) = self.pending_host_grant.take() else {
            return;
        };
        self.error_kind = None;
        self.error_msg = None;
        let server_id = self.server.id.clone();
        let (kind, status, req) = match grant {
            PendingHostGrant::Authorize {
                plugin_id,
                hosts,
                req,
                ..
            } => (
                PendingCallKind::Authorize,
                format!("正在授权访问 {} 并继续发现…", hosts.join("、")),
                Request::GrantMcpOAuthHostsAndAuthorize {
                    plugin_id,
                    server_id,
                    hosts,
                    req,
                },
            ),
            PendingHostGrant::Finish {
                plugin_id,
                hosts,
                req,
                ..
            } => (
                PendingCallKind::Finish,
                format!("正在授权访问 {} 并换取令牌…", hosts.join("、")),
                Request::GrantMcpOAuthHostsAndFinish {
                    plugin_id,
                    server_id,
                    hosts,
                    req,
                },
            ),
        };
        self.status_text = Some(status);
        self.pending_call = Some((kind, PendingHubCall::start(tx, req)));
    }

    pub fn poll_async(
        &mut self,
        ui: &mut Ui<'_>,
        tx: &SessionClient,
    ) -> Option<McpOAuthSheetOutcome> {
        if let Some((kind, mut call)) = self.pending_call.take() {
            if let Some(res) = call.poll(ui) {
                match (kind, res) {
                    (PendingCallKind::Authorize, Ok(Response::McpOAuthAuthorized(resp))) => {
                        match resp.status.as_str() {
                            "needs_host_grant" => {
                                self.status_text = None;
                                if let Some(req) = self.last_auth_req.clone() {
                                    let plugin_id = if resp.plugin_id.is_empty() {
                                        self.server.plugin_id.clone()
                                    } else {
                                        resp.plugin_id
                                    };
                                    self.pending_host_grant = Some(PendingHostGrant::Authorize {
                                        plugin_id,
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
                                    let plugin_id = if resp.plugin_id.is_empty() {
                                        self.server.plugin_id.clone()
                                    } else {
                                        resp.plugin_id
                                    };
                                    self.pending_host_grant = Some(PendingHostGrant::Finish {
                                        plugin_id,
                                        hosts: resp.hosts,
                                        stage: resp.stage,
                                        message: resp.message,
                                        req,
                                    });
                                }
                            }
                            "ok" => {
                                self.callback_listener = None;
                                return Some(McpOAuthSheetOutcome::Succeeded {
                                    server_id: self.server.id.clone(),
                                    label: self.server.label.clone(),
                                });
                            }
                            other => {
                                self.reset_finish_state();
                                self.error_msg =
                                    Some(resp.message.unwrap_or_else(|| {
                                        format!("OAuth 令牌换取失败（{other}）")
                                    }));
                            }
                        }
                    }
                    (PendingCallKind::Finish, Err(err)) => {
                        self.reset_finish_state();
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

        if self.awaiting_loopback_start
            && let Some(ev) = self.callback_listener.as_mut().and_then(|l| l.poll())
        {
            match ev {
                OAuthLoopbackEvent::Started(started) => {
                    self.awaiting_loopback_start = false;
                    let oauth = self.server.oauth.as_ref();
                    let req = McpOAuthAuthorizeRequest {
                        redirect_uri: started.redirect_uri,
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
                OAuthLoopbackEvent::Error(err) => {
                    self.awaiting_loopback_start = false;
                    self.callback_listener = None;
                    self.error_kind = Some("port_bind_failed".into());
                    self.error_msg = Some(err);
                }
                OAuthLoopbackEvent::Timeout => {
                    self.awaiting_loopback_start = false;
                    self.callback_listener = None;
                    self.error_msg = Some("本机回调监听启动超时，请重试。".into());
                }
                OAuthLoopbackEvent::Received { .. } => {}
            }
        }

        if self.auth_id.is_some()
            && self.pending_call.is_none()
            && self.pending_host_grant.is_none()
            && let Some(ev) = self.callback_listener.as_mut().and_then(|l| l.poll())
        {
            match ev {
                OAuthLoopbackEvent::Received { target } => {
                    self.callback_listener = None;
                    self.submit_finish(tx, target);
                }
                OAuthLoopbackEvent::Timeout => {
                    self.callback_listener = None;
                    self.status_text =
                        Some("本机回调监听已超时，请粘贴浏览器回调地址或点击重新发起登录。".into());
                }
                OAuthLoopbackEvent::Error(err) => {
                    self.callback_listener = None;
                    self.error_msg = Some(err);
                }
                OAuthLoopbackEvent::Started(_) => {}
            }
        }
        None
    }

    pub fn render(
        &mut self,
        ui: &mut Ui<'_>,
        p: &Palette,
        tx: &SessionClient,
    ) -> McpOAuthSheetOutcome {
        if self.pending_start {
            self.pending_start = false;
            self.start_authorize(ui.waker(), tx);
        }
        if let Some(done) = self.poll_async(ui, tx) {
            return done;
        }
        self.opened_in_ui = true;

        let busy = self.pending_call.is_some();
        let (
            mut close_now,
            mut retry_now,
            mut retry_ephemeral,
            mut approve_hosts,
            mut submit_manual,
            mut open_edit,
        ) = (false, false, false, false, false, false);
        let title = format!("OAuth 授权登录 · {}", self.server.label);

        let modal = modal_window_sized(ui, p, 520.0, 640.0, 1.0, !busy, |ui| {
            close_now |= modal_header_bar(ui, p, title, None).clicked();
            scroll_column(ui).px(20.0).py(16.0).gap(12.0).show(|ui| {
                mono_text(ui, p.text_secondary, &self.server.url).w_fill().selectable();
                if let Some(st) = &self.status_text {
                    label(ui, type_scale::SUB, p.text_secondary, st).w_fill();
                }

                if let Some(grant) = &self.pending_host_grant {
                    let (hosts, stage, msg) = match grant {
                        PendingHostGrant::Authorize { hosts, stage, message, .. }
                        | PendingHostGrant::Finish { hosts, stage, message, .. } => (hosts, stage.as_deref(), message.as_deref()),
                    };
                    tonal_section(ui, p).p(12.0).gap(8.0).bg(c(p.surface_container_high)).border(1.0, c(p.hairline)).show(|ui| {
                        ui.row().items_center().gap(6.0).show(|ui| {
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
                        ui.row().w_fill().flex_wrap().gap(6.0).show(|ui| {
                            for h in hosts {
                                mono_chip(ui, p, h);
                            }
                        });
                        ui.row().w_fill().justify_end().gap(8.0).show(|ui| {
                            close_now |= ui.button("取消").ghost().disabled(busy).clicked();
                            approve_hosts |= ui.button("信任域名并继续登录").primary().disabled(busy).clicked();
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
                            ui.row().w_fill().flex_wrap().gap(8.0).show(|ui| {
                                open_edit |= ui.button("配置自定义 OAuth App").primary().clicked();
                                retry_now |= ui.button("重试").outline().disabled(busy).clicked();
                            });
                        }
                        Some("firewall_blocked") => {
                            label(
                                ui,
                                type_scale::CAPTION,
                                p.text_secondary,
                                "目标服务的防火墙（如 Cloudflare WAF）或网络代理拦截了登录检查请求。请检查网络代理设置后重试。",
                            )
                            .w_fill();
                            retry_now |= ui.button("重试").primary().disabled(busy).clicked();
                        }
                        Some("no_sign_in") => {
                            label(
                                ui,
                                type_scale::CAPTION,
                                p.text_secondary,
                                "该 MCP 服务未公布 OAuth 2.1 元数据，可能是免密钥服务或需要改用 API Key 请求头。",
                            )
                            .w_fill();
                            open_edit |= ui.button("编辑连接设置").outline().clicked();
                        }
                        Some("port_bind_failed") => {
                            ui.row().w_fill().flex_wrap().gap(8.0).show(|ui| {
                                retry_ephemeral |= ui.button("改用自动临时端口重试").primary().clicked();
                                open_edit |= ui.button("编辑固定端口").outline().clicked();
                            });
                        }
                        _ => {
                            retry_now |= ui.button("重新发起登录").outline().disabled(busy).clicked();
                        }
                    }
                }

                if let Some(uri) = &self.verification_uri {
                    tonal_section(ui, p).p(12.0).gap(8.0).show(|ui| {
                        if let Some(iss) = &self.issuer {
                            ui.row().w_fill().flex_wrap().items_center().gap(6.0).show(|ui| {
                                label(ui, type_scale::CAPTION, p.text_secondary, "认证服务");
                                mono_chip(ui, p, iss);
                            });
                        }
                        ui.row().w_fill().flex_wrap().gap(8.0).show(|ui| {
                            if ui.button("在浏览器中打开").icon(IconName::ExternalLink).primary().disabled(busy).clicked() {
                                open_external_url(uri);
                            }
                            if ui.button("复制授权链接").icon(IconName::Copy).outline().clicked() {
                                ui.copy_text(uri);
                                self.status_text = Some("已复制授权链接到剪贴板".into());
                            }
                        });
                    });
                    ui.column().w_fill().gap(6.0).show(|ui| {
                        field_label(
                            ui,
                            p,
                            "手动粘贴回调链接",
                            Some("若在另一台设备完成登录或浏览器未自动跳回，可将地址栏回调 URL 粘贴到此处"),
                        );
                        let resp = ui.text_input(&mut self.manual_callback)
                            .placeholder("http://127.0.0.1:.../callback?code=...&state=...")
                            .w_fill();
                        submit_manual |= resp.submitted() && !busy;
                    });
                }

            });
            modal_footer_bar(ui, p, |ui| {
                close_now |= ui.button("关闭").ghost().clicked();
                if self.verification_uri.is_some() && self.pending_host_grant.is_none() {
                    submit_manual |= ui
                        .button(if busy {
                            "正在验证…"
                        } else {
                            "提交回调地址"
                        })
                        .primary()
                        .disabled(busy || self.manual_callback.trim().is_empty())
                        .clicked();
                }
            });
        });

        if close_now || modal.should_close() {
            self.callback_listener = None;
            return McpOAuthSheetOutcome::Closed;
        }
        if open_edit {
            self.callback_listener = None;
            return McpOAuthSheetOutcome::OpenEditServer(Box::new(self.server.clone()));
        }
        if approve_hosts {
            self.approve_host_grant(tx);
        } else if retry_ephemeral {
            self.use_ephemeral_port_fallback = true;
            self.start_authorize(ui.waker(), tx);
        } else if retry_now {
            self.start_authorize(ui.waker(), tx);
        } else if submit_manual {
            let cb = self.manual_callback.clone();
            self.submit_finish(tx, cb);
        }
        McpOAuthSheetOutcome::KeepOpen
    }
}

pub fn stage_label(stage: &str) -> &'static str {
    match stage {
        "resource_metadata" => "资源元数据发现",
        "authorization_server_metadata" => "认证服务器发现",
        "registration" => "动态客户端注册",
        "token_endpoint" => "令牌端点交换",
        "redirect" => "重定向跳转",
        _ => "外部 OAuth 域名",
    }
}

pub fn looks_like_oauth_401(msg: Option<&str>) -> bool {
    let Some(raw) = msg else {
        return false;
    };
    let lower = raw.to_ascii_lowercase();
    ["401", "unauthorized", "auth-expired", "mcp_oauth_401"]
        .iter()
        .any(|k| lower.contains(k))
        || raw.contains("未授权")
        || raw.contains("凭据失效")
}

pub fn oauth_status_badge(oauth: &McpServerOAuthInfo, now_secs: u64) -> (Status, &'static str) {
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

pub fn render_inspector_oauth_section(
    ui: &mut Ui<'_>,
    p: &Palette,
    server: &McpServerInfo,
    logout_busy: bool,
) -> InspectorOAuthAction {
    let mut action = InspectorOAuthAction::None;
    let now_secs = desktop_model::util::now_unix_secs();
    hairline_h(ui, p);
    let Some(oauth) = server.oauth.as_ref().filter(|o| o.enabled || o.signed_in) else {
        ui.row()
            .w_fill()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap(8.0)
            .show(|ui| {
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
        return action;
    };
    let (st, badge_label) = oauth_status_badge(oauth, now_secs);
    ui.column().w_fill().gap(8.0).show(|ui| {
        ui.row()
            .w_fill()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap(8.0)
            .show(|ui| {
                ui.row().flex_wrap().items_center().gap(6.0).show(|ui| {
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
                ui.row().flex_wrap().items_center().gap(6.0).show(|ui| {
                    let btn_lbl = if !oauth.signed_in {
                        "OAuth 授权登录"
                    } else {
                        "重新授权"
                    };
                    let btn = ui.button(btn_lbl);
                    let login_clicked = if !oauth.signed_in || oauth.dead {
                        btn.primary().clicked()
                    } else {
                        btn.outline().clicked()
                    };
                    if login_clicked {
                        action = InspectorOAuthAction::StartLogin;
                    }
                    if oauth.signed_in
                        && ui
                            .button("退出登录")
                            .danger()
                            .ghost()
                            .disabled(logout_busy)
                            .clicked()
                    {
                        action = InspectorOAuthAction::Logout;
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
                details.push(format!(
                    "访问令牌约 {} 分钟后到期",
                    (exp - now_secs).div_ceil(60)
                ));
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
    action
}

pub fn render_manual_oauth_secret_input(
    ui: &mut Ui<'_>,
    p: &Palette,
    secret: &mut String,
    busy: bool,
) {
    render_oauth_secret_input_card(
        ui,
        p,
        (
            "自定义 OAuth App Client Secret（选填，仅固定 App 需要）",
            None,
        ),
        secret,
        "使用动态注册可留空；填写后将在本机加密保存",
        busy,
        None,
    );
}
