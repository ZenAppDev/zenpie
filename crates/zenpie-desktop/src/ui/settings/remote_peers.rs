pub mod drawer;

use super::network_zone_text;
use crate::ui::ShellView;
use crate::ui::components::{
    ContainerDynExt, c, dot, empty_state_body, hairline_h, label, mask_account, mono_text,
    padded_page, page_header_bar, scroll_column, segmented_control, status_color, surface_card,
    weight,
};
use crate::ui::settings::remote_peers::drawer::{PeerDrawerRenderCtx, render_peer_sheet};
use cpui::{Container, Ui};
use cpui_icons::IconName;
use desktop_model::federation::{infer_network_zone, looks_like_pairing_uri, parse_connect_input};
use desktop_model::pages::Status;
use desktop_model::session::{
    Command, ConnectRemoteRequest, InstanceConnectionState, UpdateRemoteServerRequest,
    WorkspaceServerSummary, WorkspaceTarget,
};
use desktop_model::tokens::{Palette, size, type_scale};
use std::collections::BTreeSet;
use zenpie_api::{AddPeerRequest, NetworkZone, PeerHealth, PeerInfo};

pub const REMOTE_SERVERS_PAGE_STATE_KEY: &str = "settings-remote-servers-page-state";
const REMOTE_VIEW_TAB_KEY: &str = "settings-remote-servers-view-tab";
const REMOTE_VIEW_LABELS: [&str; 2] = ["服务器列表", "部署与运维"];

pub enum PeerDrawerOpenTarget {
    Create,
    EditWorkspace {
        server: WorkspaceServerSummary,
        peer: Option<PeerInfo>,
    },
    EditPeer(PeerInfo),
}

#[derive(Debug)]
pub struct PeerFormState {
    pub open: bool,
    pub editing_id: Option<String>,
    pub is_workspace_server: bool,
    pub has_peer: bool,
    pub manageable: bool,
    pub confirm_remove: bool,
    pub pairing_input: String,
    pub pairing_hint: Option<String>,
    pub id: String,
    pub name: String,
    pub zone_idx: usize,
    pub env: String,
    pub inference_url: String,
    pub admin_url: String,
    pub admin_key: String,
    pub api_key: String,
    pub proxy: String,
    pub enabled: bool,
    pub allow_insecure_http: bool,
    pub error: Option<String>,
}

impl Default for PeerFormState {
    fn default() -> Self {
        Self {
            open: false,
            editing_id: None,
            is_workspace_server: false,
            has_peer: false,
            manageable: false,
            confirm_remove: false,
            pairing_input: String::new(),
            pairing_hint: None,
            id: String::new(),
            name: String::new(),
            zone_idx: 0,
            env: String::new(),
            inference_url: String::new(),
            admin_url: String::new(),
            admin_key: String::new(),
            api_key: String::new(),
            proxy: String::new(),
            enabled: true,
            allow_insecure_http: false,
            error: None,
        }
    }
}

pub fn zone_to_idx(zone: NetworkZone) -> usize {
    match zone {
        NetworkZone::Local => 1,
        NetworkZone::Intranet => 2,
        _ => 3,
    }
}

fn opt_trimmed(s: &str) -> Option<String> {
    let t = s.trim();
    (!t.is_empty()).then(|| t.to_string())
}

fn push_trailing(out: &mut String, part: &str) {
    if !part.trim().is_empty() {
        out.push_str(" · ");
        out.push_str(part);
    }
}

fn format_caps(counts: Option<(usize, usize)>, latency_ms: Option<u64>) -> String {
    let mut parts = Vec::new();
    if let Some((models, tools)) = counts {
        parts.push(format!("{models} 模型 · {tools} 工具"));
    }
    if let Some(ms) = latency_ms {
        parts.push(format!("{ms} ms"));
    }
    parts.join(" · ")
}

fn row_b<'u, 'a>(ui: &'u mut Ui<'a>, gap: f32) -> Container<'u, 'a> {
    ui.row().w_fill().items_center().justify_between().gap(gap)
}

fn row_m<'u, 'a>(ui: &'u mut Ui<'a>, gap: f32) -> Container<'u, 'a> {
    ui.row().items_center().gap(gap)
}

impl PeerFormState {
    pub fn open_create(&mut self) {
        *self = Self {
            open: true,
            ..Self::default()
        };
    }

    pub fn open_workspace_server(
        &mut self,
        srv: &WorkspaceServerSummary,
        matched_peer: Option<&PeerInfo>,
    ) {
        let env = srv
            .env
            .clone()
            .or_else(|| matched_peer.and_then(|p| p.env.clone()))
            .unwrap_or_default();
        let admin_url = srv
            .admin_url
            .clone()
            .or_else(|| matched_peer.and_then(|p| p.admin_url.clone()))
            .unwrap_or_default();
        let allow_insecure_http = matched_peer.map_or_else(
            || srv.inference_url.starts_with("http://") || admin_url.starts_with("http://"),
            |p| p.allow_insecure_http,
        );
        *self = Self {
            open: true,
            editing_id: Some(srv.id.clone()),
            is_workspace_server: true,
            has_peer: matched_peer.is_some(),
            manageable: srv.manageable,
            id: srv.id.clone(),
            name: srv.name.clone(),
            zone_idx: zone_to_idx(srv.zone),
            env,
            inference_url: srv.inference_url.clone(),
            admin_url,
            proxy: matched_peer
                .and_then(|p| p.proxy.clone())
                .unwrap_or_default(),
            enabled: matched_peer.is_some_and(|p| p.enabled),
            allow_insecure_http,
            ..Self::default()
        };
    }

    pub fn open_peer(&mut self, peer: &PeerInfo) {
        *self = Self {
            open: true,
            editing_id: Some(peer.id.clone()),
            has_peer: true,
            id: peer.id.clone(),
            name: peer.name.clone(),
            zone_idx: zone_to_idx(peer.zone),
            env: peer.env.clone().unwrap_or_default(),
            inference_url: peer.inference_url.clone(),
            admin_url: peer.admin_url.clone().unwrap_or_default(),
            proxy: peer.proxy.clone().unwrap_or_default(),
            enabled: peer.enabled,
            allow_insecure_http: peer.allow_insecure_http,
            ..Self::default()
        };
    }

    pub fn apply_pairing_input(&mut self) {
        let raw = self.pairing_input.trim().to_string();
        if raw.is_empty() {
            self.pairing_hint = None;
            return;
        }
        let is_uri =
            looks_like_pairing_uri(&raw) || raw.to_ascii_lowercase().starts_with("zenpie://");
        match parse_connect_input(&raw) {
            Ok(parsed) => {
                if self.editing_id.is_none() && !parsed.id.is_empty() {
                    self.id = parsed.id;
                }
                if !parsed.name.is_empty() {
                    self.name = parsed.name;
                }
                self.inference_url = parsed.inference_url;
                self.admin_url = parsed.admin_url;
                self.zone_idx = zone_to_idx(parsed.zone);
                self.allow_insecure_http = parsed.allow_insecure_http;
                if let Some(k) = parsed.api_key {
                    self.api_key = k;
                }
                if let Some(k) = parsed.admin_key {
                    self.admin_key = k;
                }
                self.error = None;
                let has_key = parsed.from_pairing_uri && raw.contains("key=");
                if has_key {
                    self.pairing_input.clear();
                }
                let hint = if has_key {
                    "已自动识别配对串并填入下方字段（明文密钥已清除）"
                } else if parsed.from_pairing_uri {
                    "已自动识别配对串并填入下方字段"
                } else {
                    "已根据地址自动推导接口地址与网络范围"
                };
                self.pairing_hint = Some(hint.into());
            }
            Err(err) => {
                self.pairing_hint = None;
                if is_uri {
                    if raw.contains("key=") {
                        self.pairing_input.clear();
                    }
                    self.error = Some(err.to_string());
                }
            }
        }
    }

    pub fn build_command(&self) -> Result<Command, String> {
        let name = self.name.trim().to_string();
        let inference_url = self.inference_url.trim().to_string();
        if inference_url.is_empty() {
            return Err("请填写远程服务器的 AI 接口地址".into());
        }
        let (env, admin_url, admin_key, proxy, api_key) = (
            opt_trimmed(&self.env),
            opt_trimmed(&self.admin_url),
            opt_trimmed(&self.admin_key),
            opt_trimmed(&self.proxy),
            opt_trimmed(&self.api_key),
        );
        let zone = match self.zone_idx {
            1 => Some(NetworkZone::Local),
            2 => Some(NetworkZone::Intranet),
            3 => Some(NetworkZone::External),
            _ => None,
        };
        if let Some(existing_id) = &self.editing_id {
            if self.enabled
                && !self.has_peer
                && !self.manageable
                && api_key.is_none()
                && admin_key.is_none()
            {
                return Err("开启本机调用需填写 AI 调用密钥，或先填写管理密钥自动签发".into());
            }
            return Ok(Command::UpdateRemoteServer(UpdateRemoteServerRequest {
                id: existing_id.clone(),
                name,
                zone,
                env,
                inference_url,
                admin_url,
                admin_key,
                api_key,
                proxy,
                enabled: self.enabled,
                allow_insecure_http: self.allow_insecure_http,
            }));
        }
        let id = self.id.trim().to_string();
        let valid_id = !id.is_empty()
            && id
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_');
        if !valid_id {
            return Err("服务器标识必填，且仅限小写字母、数字、- 与 _".into());
        }
        let display_name = if name.is_empty() { id.clone() } else { name };
        if let Some(admin_key) = admin_key {
            let resolved_admin = admin_url.unwrap_or_else(|| inference_url.clone());
            let resolved_zone = zone.unwrap_or_else(|| infer_network_zone(&resolved_admin));
            return Ok(Command::ConnectRemoteServer(ConnectRemoteRequest {
                id: Some(id),
                name: display_name,
                zone: resolved_zone,
                inference_url,
                admin_url: resolved_admin,
                admin_key,
                api_key,
                allow_local_forwarding: self.enabled,
                allow_insecure_http: self.allow_insecure_http,
                switch_immediately: false,
            }));
        }
        let Some(api_key) = api_key else {
            return Err("请填写该远程服务器的 AI 调用密钥，或填写管理密钥自动签发".into());
        };
        Ok(Command::AddPeer(AddPeerRequest {
            id,
            name: display_name,
            zone,
            env,
            inference_url,
            admin_url,
            api_key,
            proxy,
            extra_roots: Vec::new(),
            allow_insecure_http: self.allow_insecure_http,
            enabled: self.enabled,
        }))
    }

    pub fn build_remove_command(&self) -> Option<Command> {
        let id = self.editing_id.clone()?;
        Some(if self.is_workspace_server {
            Command::RemoveRemoteServer { id }
        } else {
            Command::RemovePeer { id }
        })
    }
}

#[derive(Default)]
struct ServerListActions {
    open: Option<PeerDrawerOpenTarget>,
    commands: Vec<Command>,
    probes: Vec<String>,
    next_tab: Option<usize>,
}

struct RemoteListCtx<'a> {
    local_url: &'a str,
    local_conn: InstanceConnectionState,
    local_version: Option<&'a str>,
    active_workspace: &'a WorkspaceTarget,
    workspace_servers: &'a [WorkspaceServerSummary],
    peers: &'a [PeerInfo],
    probing_servers: &'a BTreeSet<String>,
    hide: bool,
}

struct InstanceRowSpec<'a> {
    icon: IconName,
    active: bool,
    name: &'a str,
    trailing: String,
    status: Status,
    status_text: &'static str,
    url: String,
    caps: String,
    error: Option<&'a str>,
}

impl ShellView {
    pub(super) fn live_remote_servers_settings_page(&mut self, ui: &mut Ui<'_>) {
        let p = self.palette;
        let hide = self.hide_accounts();
        let Some(live) = self.live.as_ref() else {
            super::settings_connecting_page(ui, &p, "远程服务器", None, Some(size::SETTINGS_MAX_W));
            return;
        };
        let (local_url, local_conn, local_version) = (
            live.local_inference_url.clone(),
            live.local_connection,
            live.local_version.clone(),
        );
        let (tx, workspace_servers, peers, active_workspace, probing_servers) = (
            live.tx.clone(),
            live.workspace_servers.clone(),
            live.peers.clone(),
            live.active_workspace.clone(),
            live.probing_servers.clone(),
        );
        let reduce_motion = self.reduce_motion();
        let allow_escape = !self.palette_open
            && !self.remote_sheet_open
            && !self.models_ui.key_sheets.has_open_sheet();

        let mut peer_sheet: PeerFormState = ui.local_mut(
            REMOTE_SERVERS_PAGE_STATE_KEY,
            PeerFormState::default,
            std::mem::take,
        );
        let mut view_tab = ui.local(REMOTE_VIEW_TAB_KEY, || 0usize).min(1);
        let has_remote = !workspace_servers.is_empty() || !peers.is_empty();
        let mut actions = ServerListActions::default();

        ui.column().fill().overflow_hidden().show(|ui| {
            padded_page(ui)
                .max_w(size::SETTINGS_MAX_W)
                .gap(16.0)
                .show(|ui| {
                    let sub = "连接云服务器或局域网中的 ZenPie 实例，随时切换工作区并管理远程部署";
                    page_header_bar(ui, &p, "远程服务器", Some(sub), |ui| {
                        if view_tab == 0
                            && has_remote
                            && ui
                                .button("添加远程服务器")
                                .icon(IconName::Plus)
                                .primary()
                                .clicked()
                        {
                            actions.open = Some(PeerDrawerOpenTarget::Create);
                        }
                    });
                    row_b(ui, 12.0).show(|ui| {
                        if let Some(idx) = segmented_control(ui, &p, &REMOTE_VIEW_LABELS, view_tab)
                        {
                            view_tab = idx;
                        }
                        if view_tab == 0 && has_remote {
                            let online = workspace_servers
                                .iter()
                                .filter(|s| s.online == Some(true))
                                .count();
                            let txt = format!(
                                "共 {} 台远程实例 · {online} 台在线",
                                workspace_servers.len()
                            );
                            label(ui, type_scale::SUB, p.text_secondary, txt);
                        }
                    });
                    scroll_column(ui).gap(14.0).show(|ui| {
                        if view_tab == 1 {
                            self.settings_remote_ops_card(ui);
                        } else {
                            let ctx = RemoteListCtx {
                                local_url: &local_url,
                                local_conn,
                                local_version: local_version.as_deref(),
                                active_workspace: &active_workspace,
                                workspace_servers: &workspace_servers,
                                peers: &peers,
                                probing_servers: &probing_servers,
                                hide,
                            };
                            self.render_remote_servers_list(ui, &ctx, &mut actions);
                        }
                    });
                });
        });

        match actions.open.take() {
            Some(PeerDrawerOpenTarget::Create) => peer_sheet.open_create(),
            Some(PeerDrawerOpenTarget::EditWorkspace { server, peer }) => {
                peer_sheet.open_workspace_server(&server, peer.as_ref());
            }
            Some(PeerDrawerOpenTarget::EditPeer(peer)) => peer_sheet.open_peer(&peer),
            None => {}
        }

        let ctx = PeerDrawerRenderCtx {
            workspace_servers: &workspace_servers,
            peers: &peers,
            active_workspace: &active_workspace,
            probing_servers: &probing_servers,
            hide,
            tx: Some(&tx),
            reduce_motion,
            allow_escape,
        };
        if let Some(pid) = render_peer_sheet(ui, &p, &mut peer_sheet, ctx) {
            actions.probes.push(pid);
        }
        if let Some(next_tab) = actions.next_tab {
            view_tab = next_tab.min(1);
        }
        ui.local_mut(REMOTE_VIEW_TAB_KEY, || 0usize, |slot| *slot = view_tab);
        ui.local_mut(REMOTE_SERVERS_PAGE_STATE_KEY, PeerFormState::default, |s| {
            *s = peer_sheet
        });

        if let Some(live) = self.live.as_mut() {
            live.probing_servers.extend(actions.probes);
            for cmd in actions.commands {
                let _ = live.tx.send(cmd);
            }
        }
    }

    fn render_remote_servers_list(
        &self,
        ui: &mut Ui<'_>,
        ctx: &RemoteListCtx<'_>,
        actions: &mut ServerListActions,
    ) {
        let p = self.palette;
        surface_card(ui, &p).gap(0.0).show(|ui| {
            row_b(ui, 12.0).px(20.0).pt(15.0).pb(13.0).show(|ui| {
                label(ui, type_scale::GROUP, p.text_primary, "工作区与实例");
                let hint = "切换后，数据与配置修改将作用于所选服务器";
                label(ui, type_scale::CAPTION, p.text_tertiary, hint);
            });
            hairline_h(ui, &p);

            let is_local = ctx.active_workspace.is_local();
            let local_spec = InstanceRowSpec {
                icon: IconName::Monitor,
                active: is_local,
                name: "本机",
                trailing: ctx
                    .local_version
                    .filter(|v| !v.trim().is_empty())
                    .map_or_else(String::new, |v| format!("v{v}")),
                status: ctx.local_conn.status(),
                status_text: ctx.local_conn.label(),
                url: mask_account(ctx.local_url, ctx.hide),
                caps: String::new(),
                error: None,
            };
            render_instance_row(ui, &p, &local_spec, &mut |ui| {
                if !is_local && ui.button("切回本机").outline().clicked() {
                    actions.commands.push(Command::SelectWorkspaceScope(WorkspaceTarget::Local));
                }
            });

            for srv in ctx.workspace_servers {
                let matched_peer = ctx.peers.iter().find(|pr| pr.id == srv.id);
                hairline_h(ui, &p);
                self.render_workspace_server_row(ui, srv, matched_peer, ctx, actions);
            }
            for peer in ctx
                .peers
                .iter()
                .filter(|pr| !ctx.workspace_servers.iter().any(|s| s.id == pr.id))
            {
                hairline_h(ui, &p);
                self.render_peer_row(ui, peer, ctx, actions);
            }

            if ctx.workspace_servers.is_empty() && ctx.peers.is_empty() {
                hairline_h(ui, &p);
                ui.column().w_fill().px(24.0).py(28.0).show(|ui| {
                    empty_state_body(
                        ui,
                        &p,
                        IconName::Server,
                        "尚未添加远程服务器",
                        "粘贴配对串或填写服务器地址，即可连接云服务器、NAS 或局域网中的 ZenPie 实例",
                        |ui| {
                            if ui
                                .button("添加远程服务器")
                                .icon(IconName::Plus)
                                .primary()
                                .clicked()
                            {
                                actions.open = Some(PeerDrawerOpenTarget::Create);
                            }
                            if ui.button("查看部署指南").outline().clicked() {
                                actions.next_tab = Some(1);
                            }
                        },
                    );
                });
            }
        });
    }

    fn render_workspace_server_row(
        &self,
        ui: &mut Ui<'_>,
        srv: &WorkspaceServerSummary,
        matched_peer: Option<&PeerInfo>,
        ctx: &RemoteListCtx<'_>,
        actions: &mut ServerListActions,
    ) {
        let is_active = ctx.active_workspace == &WorkspaceTarget::Remote(srv.id.clone());
        let is_probing = ctx.probing_servers.contains(&srv.id);
        let (status, status_text) = match srv.online {
            Some(true) => (Status::Ok, "在线"),
            Some(false) => (Status::Error, "离线"),
            None => (Status::Idle, "探测中…"),
        };
        let mut trailing = network_zone_text(srv.zone).to_string();
        if let Some(ver) = srv.version.as_deref().filter(|v| !v.trim().is_empty()) {
            push_trailing(&mut trailing, &format!("v{ver}"));
        }
        if !srv.manageable {
            push_trailing(&mut trailing, "仅调用");
        }
        let spec = InstanceRowSpec {
            icon: IconName::Server,
            active: is_active,
            name: &srv.name,
            trailing,
            status,
            status_text,
            url: mask_account(&srv.inference_url, ctx.hide),
            caps: format_caps(
                matched_peer.map(|pr| (pr.model_count, pr.mcp_tool_count)),
                srv.latency_ms,
            ),
            error: srv.last_error.as_deref().filter(|e| !e.trim().is_empty()),
        };
        let mut edit_clicked = false;
        render_instance_row(ui, &self.palette, &spec, &mut |ui| {
            if is_active {
                if ui.button("切回本机").outline().clicked() {
                    actions
                        .commands
                        .push(Command::SelectWorkspaceScope(WorkspaceTarget::Local));
                }
            } else {
                let offline = srv.online == Some(false);
                let btn = ui.button(if offline { "重连" } else { "切换" }).outline();
                let btn = if offline {
                    btn.tooltip("尝试重新连接并切换到该工作区")
                } else {
                    btn
                };
                if btn.clicked() {
                    let target = WorkspaceTarget::Remote(srv.id.clone());
                    actions.commands.push(Command::SelectWorkspaceScope(target));
                }
            }
            if render_probe_button(ui, is_probing) {
                let cmd = if matched_peer.is_some() {
                    Command::ProbePeer { id: srv.id.clone() }
                } else {
                    Command::ProbeManagedServer { id: srv.id.clone() }
                };
                actions.probes.push(srv.id.clone());
                actions.commands.push(cmd);
            }
            if ui.button("编辑").ghost().clicked() {
                edit_clicked = true;
            }
        });
        if edit_clicked {
            actions.open = Some(PeerDrawerOpenTarget::EditWorkspace {
                server: srv.clone(),
                peer: matched_peer.cloned(),
            });
        }
    }

    fn render_peer_row(
        &self,
        ui: &mut Ui<'_>,
        peer: &PeerInfo,
        ctx: &RemoteListCtx<'_>,
        actions: &mut ServerListActions,
    ) {
        let is_probing = ctx.probing_servers.contains(&peer.id);
        let (status, status_text) = if !peer.enabled {
            (Status::Idle, "已停用")
        } else {
            match peer.health {
                PeerHealth::Online => (Status::Ok, "在线"),
                PeerHealth::Degraded => (Status::Warn, "响应较慢"),
                PeerHealth::Probing => (Status::Idle, "探测中…"),
                _ => (Status::Error, "离线"),
            }
        };
        let mut trailing = network_zone_text(peer.zone).to_string();
        if let Some(env_tag) = peer.env.as_deref() {
            push_trailing(&mut trailing, env_tag);
        }
        let counts = (peer.enabled && (peer.model_count > 0 || peer.mcp_tool_count > 0))
            .then_some((peer.model_count, peer.mcp_tool_count));
        let spec = InstanceRowSpec {
            icon: IconName::Cloud,
            active: false,
            name: &peer.name,
            trailing,
            status,
            status_text,
            url: mask_account(&peer.inference_url, ctx.hide),
            caps: format_caps(counts, peer.latency_ms),
            error: None,
        };
        let mut edit_clicked = false;
        render_instance_row(ui, &self.palette, &spec, &mut |ui| {
            if render_probe_button(ui, is_probing) {
                actions.probes.push(peer.id.clone());
                actions.commands.push(Command::ProbePeer {
                    id: peer.id.clone(),
                });
            }
            if ui.button("编辑").ghost().clicked() {
                edit_clicked = true;
            }
        });
        if edit_clicked {
            actions.open = Some(PeerDrawerOpenTarget::EditPeer(peer.clone()));
        }
    }
}

#[inline(never)]
fn render_icon_box(
    ui: &mut Ui<'_>,
    p: &Palette,
    icon: IconName,
    dims: (f32, f32, f32),
    fg: u32,
    bordered: bool,
) {
    let (box_size, icon_size, radius) = dims;
    let base = ui
        .row()
        .size(box_size, box_size)
        .rounded(radius)
        .bg(c(p.surface_container_low));
    let boxed = if bordered {
        base.border(1.0, c(p.hairline))
    } else {
        base
    };
    boxed.center().show(|ui| {
        ui.icon(icon).size(icon_size).text_color(c(fg));
    });
}

fn render_probe_button(ui: &mut Ui<'_>, is_probing: bool) -> bool {
    let lbl = if is_probing { "测试中…" } else { "测试" };
    ui.button(lbl)
        .icon(IconName::Refresh)
        .ghost()
        .loading(is_probing)
        .clicked()
}

#[inline(never)]
fn render_instance_row(
    ui: &mut Ui<'_>,
    p: &Palette,
    spec: &InstanceRowSpec<'_>,
    right: &mut dyn FnMut(&mut Ui<'_>),
) {
    row_b(ui, 16.0).px(20.0).py(14.0).show(|ui| {
        row_m(ui, 14.0).w_fill().min_w(0.0).show(|ui| {
            let fg = if spec.active {
                p.accent_text
            } else {
                p.text_secondary
            };
            render_icon_box(ui, p, spec.icon, (38.0, 18.0, 9.0), fg, true);
            ui.column().w_fill().min_w(0.0).gap(4.0).show(|ui| {
                row_m(ui, 10.0).w_fill().flex_wrap().show(|ui| {
                    label(ui, type_scale::BODY, p.text_primary, spec.name).font_weight(weight(600));
                    if spec.active {
                        row_m(ui, 4.0).show(|ui| {
                            ui.icon(IconName::Check)
                                .size(12.0)
                                .text_color(c(p.accent_text));
                            label(ui, type_scale::CAPTION, p.accent_text, "当前工作区")
                                .font_weight(weight(600));
                        });
                    }
                    if !spec.trailing.is_empty() {
                        label(ui, type_scale::CAPTION, p.text_tertiary, &spec.trailing)
                            .tabular_nums(true);
                    }
                });
                row_m(ui, 8.0).flex_wrap().show(|ui| {
                    dot(ui, p, spec.status);
                    label(
                        ui,
                        type_scale::CAPTION,
                        status_color(p, spec.status),
                        spec.status_text,
                    );
                    mono_text(ui, p.text_secondary, &spec.url).truncate();
                    if !spec.caps.is_empty() {
                        label(ui, type_scale::CAPTION, p.text_tertiary, &spec.caps)
                            .tabular_nums(true);
                    }
                });
                if let Some(err) = spec.error {
                    label(ui, type_scale::CAPTION, p.error, err).w_fill();
                }
            });
        });
        row_m(ui, 6.0).show(|ui| right(ui));
    });
}
