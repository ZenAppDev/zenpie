//! 设置 -> 远程服务器列表卡片（工作区受管节点与上游转发节点展示 + 页内详情/编辑/移除抽屉）。

use std::collections::BTreeSet;

use cpui::{Key, Ui};
use cpui_icons::IconName;
use tokio::sync::mpsc::UnboundedSender;
use zenpie_api::{AddPeerRequest, NetworkZone, PeerHealth, PeerInfo};

use super::network_zone_text;
use crate::federation::{infer_network_zone, looks_like_pairing_uri, parse_connect_input};
use crate::pages::Status;
use crate::session::{
    Command, ConnectRemoteRequest, UpdateRemoteServerRequest, WorkspaceServerSummary,
    WorkspaceTarget,
};
use crate::tokens::{Palette, size, type_scale};
use crate::ui::ShellView;
use crate::ui::components::{
    c, c_alpha, dot, drawer_header_bar, floating_page_drawer, hairline_h, label, mask_account,
    mono_chip, mono_text, padded_page, page_header_bar, scroll_column, section_heading,
    subtle_pill, tonal_section, weight,
};
use crate::ui::motion::motion_for;

const REMOTE_SERVERS_PAGE_STATE_KEY: &str = "settings-remote-servers-page-state";

enum PeerDrawerOpenTarget {
    Create,
    EditWorkspace {
        server: WorkspaceServerSummary,
        peer: Option<PeerInfo>,
    },
    EditPeer(PeerInfo),
}

#[derive(Debug)]
pub(super) struct PeerFormState {
    pub(super) open: bool,
    pub(super) editing_id: Option<String>,
    pub(super) is_workspace_server: bool,
    pub(super) has_peer: bool,
    pub(super) manageable: bool,
    pub(super) confirm_remove: bool,
    pub(super) pairing_input: String,
    pub(super) pairing_hint: Option<String>,
    pub(super) id: String,
    pub(super) name: String,
    pub(super) zone_idx: usize,
    pub(super) env: String,
    pub(super) inference_url: String,
    pub(super) admin_url: String,
    pub(super) admin_key: String,
    pub(super) api_key: String,
    pub(super) proxy: String,
    pub(super) enabled: bool,
    pub(super) allow_insecure_http: bool,
    pub(super) error: Option<String>,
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

fn zone_to_idx(zone: NetworkZone) -> usize {
    match zone {
        NetworkZone::Local => 1,
        NetworkZone::Intranet => 2,
        _ => 3,
    }
}

impl PeerFormState {
    pub(super) fn open_create(&mut self) {
        *self = Self {
            open: true,
            ..Self::default()
        };
    }

    pub(super) fn open_workspace_server(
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
            confirm_remove: false,
            pairing_input: String::new(),
            pairing_hint: None,
            id: srv.id.clone(),
            name: srv.name.clone(),
            zone_idx: zone_to_idx(srv.zone),
            env,
            inference_url: srv.inference_url.clone(),
            admin_url,
            admin_key: String::new(),
            api_key: String::new(),
            proxy: matched_peer
                .and_then(|p| p.proxy.clone())
                .unwrap_or_default(),
            enabled: matched_peer.is_some_and(|p| p.enabled),
            allow_insecure_http,
            error: None,
        };
    }

    pub(super) fn open_peer(&mut self, peer: &PeerInfo) {
        *self = Self {
            open: true,
            editing_id: Some(peer.id.clone()),
            is_workspace_server: false,
            has_peer: true,
            manageable: false,
            confirm_remove: false,
            pairing_input: String::new(),
            pairing_hint: None,
            id: peer.id.clone(),
            name: peer.name.clone(),
            zone_idx: zone_to_idx(peer.zone),
            env: peer.env.clone().unwrap_or_default(),
            inference_url: peer.inference_url.clone(),
            admin_url: peer.admin_url.clone().unwrap_or_default(),
            admin_key: String::new(),
            api_key: String::new(),
            proxy: peer.proxy.clone().unwrap_or_default(),
            enabled: peer.enabled,
            allow_insecure_http: peer.allow_insecure_http,
            error: None,
        };
    }

    /// 解析粘贴的配对串（`zenpie://connect?...`，含容器日志框包裹文本）或地址，自动填充下方字段。
    pub(super) fn apply_pairing_input(&mut self) {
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
                if let Some(api_key) = parsed.api_key {
                    self.api_key = api_key;
                }
                if let Some(admin_key) = parsed.admin_key {
                    self.admin_key = admin_key;
                }
                self.error = None;
                if parsed.from_pairing_uri {
                    if raw.contains("key=") {
                        self.pairing_input.clear();
                        self.pairing_hint =
                            Some("已自动识别配对串并填入下方字段（明文密钥已清除）".into());
                    } else {
                        self.pairing_hint = Some("已自动识别配对串并填入下方字段".into());
                    }
                } else {
                    self.pairing_hint = Some("已根据地址自动推导接口地址与网络范围".into());
                }
            }
            Err(err) => {
                if is_uri {
                    if raw.contains("key=") {
                        self.pairing_input.clear();
                    }
                    self.pairing_hint = None;
                    self.error = Some(err.to_string());
                } else {
                    self.pairing_hint = None;
                }
            }
        }
    }

    pub(super) fn build_command(&self) -> Result<Command, String> {
        let name = self.name.trim().to_string();
        let inference_url = self.inference_url.trim().to_string();
        if inference_url.is_empty() {
            return Err("请填写远程服务器的 AI 接口地址".into());
        }
        let env_str = self.env.trim().to_string();
        let env = (!env_str.is_empty()).then_some(env_str);
        let admin_str = self.admin_url.trim().to_string();
        let admin_url = (!admin_str.is_empty()).then_some(admin_str.clone());
        let admin_key_str = self.admin_key.trim().to_string();
        let proxy_str = self.proxy.trim().to_string();
        let proxy = (!proxy_str.is_empty()).then_some(proxy_str);
        let api_key_str = self.api_key.trim().to_string();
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
                && api_key_str.is_empty()
                && admin_key_str.is_empty()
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
                admin_key: (!admin_key_str.is_empty()).then_some(admin_key_str),
                api_key: (!api_key_str.is_empty()).then_some(api_key_str),
                proxy,
                enabled: self.enabled,
                allow_insecure_http: self.allow_insecure_http,
            }));
        }

        let id = self.id.trim().to_string();
        let valid_id = !id.is_empty()
            && id
                .chars()
                .all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '-' || ch == '_');
        if !valid_id {
            return Err("服务器标识必填，且仅限小写字母、数字、- 与 _".into());
        }
        if !admin_key_str.is_empty() {
            let resolved_admin = if admin_str.is_empty() {
                inference_url.clone()
            } else {
                admin_str
            };
            let resolved_zone = zone.unwrap_or_else(|| infer_network_zone(&resolved_admin));
            return Ok(Command::ConnectRemoteServer(ConnectRemoteRequest {
                id: Some(id.clone()),
                name: if name.is_empty() { id } else { name },
                zone: resolved_zone,
                inference_url,
                admin_url: resolved_admin,
                admin_key: admin_key_str,
                api_key: (!api_key_str.is_empty()).then_some(api_key_str),
                allow_local_forwarding: self.enabled,
                allow_insecure_http: self.allow_insecure_http,
                switch_immediately: false,
            }));
        }
        if api_key_str.is_empty() {
            return Err("请填写该远程服务器的 AI 调用密钥，或填写管理密钥自动签发".into());
        }
        Ok(Command::AddPeer(AddPeerRequest {
            id: id.clone(),
            name: if name.is_empty() { id } else { name },
            zone,
            env,
            inference_url,
            admin_url,
            api_key: api_key_str,
            proxy,
            extra_roots: Vec::new(),
            allow_insecure_http: self.allow_insecure_http,
            enabled: self.enabled,
        }))
    }

    pub(super) fn build_remove_command(&self) -> Option<Command> {
        let id = self.editing_id.clone()?;
        if self.is_workspace_server {
            Some(Command::RemoveRemoteServer { id })
        } else {
            Some(Command::RemovePeer { id })
        }
    }
}

impl ShellView {
    /// 渲染「设置 -> 远程服务器」完整页面（受管远程服务器列表 + 运维常用指令 + 远程服务器详情/编辑抽屉）。
    pub(super) fn live_remote_servers_settings_page(
        &mut self,
        ui: &mut Ui<'_>,
        title: &str,
        subtitle: &str,
    ) {
        let p = self.palette;
        let hide = self.hide_accounts();
        let tx = self.live.as_ref().map(|l| l.tx.clone());
        let workspace_servers = self
            .live
            .as_ref()
            .map(|l| l.workspace_servers.clone())
            .unwrap_or_default();
        let peers = self
            .live
            .as_ref()
            .map(|l| l.peers.clone())
            .unwrap_or_default();
        let active_workspace = self
            .live
            .as_ref()
            .map(|l| l.active_workspace.clone())
            .unwrap_or(WorkspaceTarget::Local);
        let probing_servers = self
            .live
            .as_ref()
            .map(|l| l.probing_servers.clone())
            .unwrap_or_default();
        let reduce_motion = self.reduce_motion();
        let allow_escape = !self.palette_open
            && !self.remote_sheet_open
            && !self.models_ui.key_sheets.has_open_sheet();
        let mut peer_sheet: PeerFormState = ui.local_mut(
            REMOTE_SERVERS_PAGE_STATE_KEY,
            PeerFormState::default,
            std::mem::take,
        );
        let mut started_probe_id: Option<String> = None;

        ui.column().fill().overflow_hidden().children(|ui| {
            padded_page(ui).gap(16.0).children(|ui| {
                page_header_bar(ui, &p, title, Some(subtitle), |_| {});
                scroll_column(ui).gap(16.0).children(|ui| {
                    self.settings_federation_card(ui, &mut peer_sheet);
                    self.settings_remote_ops_card(ui);
                });
            });

            started_probe_id = render_peer_sheet(
                ui,
                &p,
                &mut peer_sheet,
                &workspace_servers,
                &peers,
                &active_workspace,
                &probing_servers,
                hide,
                tx.as_ref(),
                reduce_motion,
                allow_escape,
            );
        });

        if let Some(pid) = started_probe_id
            && let Some(live) = &mut self.live
        {
            live.probing_servers.insert(pid);
        }

        ui.local_mut(
            REMOTE_SERVERS_PAGE_STATE_KEY,
            PeerFormState::default,
            |slot| {
                *slot = peer_sheet;
            },
        );
    }

    /// 渲染「远程服务器」列表卡片（支持添加远程节点与展开详情抽屉编辑/移除）。
    pub(super) fn settings_federation_card(
        &mut self,
        ui: &mut Ui<'_>,
        peer_sheet: &mut PeerFormState,
    ) {
        let p = self.palette;
        let hide = self.hide_accounts();
        let Some(live) = self.live.as_ref() else {
            return;
        };
        let active_workspace = live.active_workspace.clone();
        let workspace_servers = live.workspace_servers.clone();
        let peers = live.peers.clone();
        let probing_servers = live.probing_servers.clone();

        let mut open_target: Option<PeerDrawerOpenTarget> = None;
        let mut cmd_to_send: Option<Command> = None;
        let mut started_probe_id: Option<String> = None;

        tonal_section(ui, &p).p(20.0).gap(12.0).children(|ui| {
            section_heading(ui, &p, IconName::Globe, "远程服务器", |ui| {
                if ui
                    .button("添加远程节点")
                    .icon(IconName::Plus)
                    .primary()
                    .clicked()
                {
                    open_target = Some(PeerDrawerOpenTarget::Create);
                }
            });

            if workspace_servers.is_empty() && peers.is_empty() {
                label(
                    ui,
                    type_scale::SUB,
                    p.text_secondary,
                    "当前仅使用本机服务。点击右上角「添加远程节点」并粘贴配对串或填写服务器地址，即可连接部署在云服务器或局域网 Docker 上的 ZenPie 远程服务器。",
                );
            } else {
                for srv in &workspace_servers {
                    let matched_peer = peers.iter().find(|pr| pr.id == srv.id);
                    let is_active = active_workspace == WorkspaceTarget::Remote(srv.id.clone());
                    let is_probing = probing_servers.contains(&srv.id);
                    let (edit_clicked, cmd_opt) = self.render_workspace_server_row(
                        ui,
                        srv,
                        matched_peer,
                        is_active,
                        is_probing,
                        hide,
                    );
                    if edit_clicked {
                        open_target = Some(PeerDrawerOpenTarget::EditWorkspace {
                            server: srv.clone(),
                            peer: matched_peer.cloned(),
                        });
                    }
                    if let Some(cmd) = cmd_opt {
                        if matches!(
                            &cmd,
                            Command::ProbePeer { .. } | Command::ProbeManagedServer { .. }
                        ) {
                            started_probe_id = Some(srv.id.clone());
                        }
                        cmd_to_send = Some(cmd);
                    }
                }
                for peer in &peers {
                    if !workspace_servers.iter().any(|s| s.id == peer.id) {
                        let is_probing = probing_servers.contains(&peer.id);
                        let (edit_clicked, cmd_opt) =
                            self.render_peer_row(ui, peer, is_probing, hide);
                        if edit_clicked {
                            open_target = Some(PeerDrawerOpenTarget::EditPeer(peer.clone()));
                        }
                        if let Some(cmd) = cmd_opt {
                            if matches!(&cmd, Command::ProbePeer { .. }) {
                                started_probe_id = Some(peer.id.clone());
                            }
                            cmd_to_send = Some(cmd);
                        }
                    }
                }
            }
        });

        match open_target {
            Some(PeerDrawerOpenTarget::Create) => peer_sheet.open_create(),
            Some(PeerDrawerOpenTarget::EditWorkspace { server, peer }) => {
                peer_sheet.open_workspace_server(&server, peer.as_ref());
            }
            Some(PeerDrawerOpenTarget::EditPeer(peer)) => peer_sheet.open_peer(&peer),
            None => {}
        }
        if let Some(pid) = started_probe_id
            && let Some(live) = &mut self.live
        {
            live.probing_servers.insert(pid);
        }
        if let Some(cmd) = cmd_to_send
            && let Some(live) = &self.live
        {
            let _ = live.tx.send(cmd);
        }
    }

    fn render_workspace_server_row(
        &self,
        ui: &mut Ui<'_>,
        srv: &WorkspaceServerSummary,
        matched_peer: Option<&PeerInfo>,
        is_active: bool,
        is_probing: bool,
        hide: bool,
    ) -> (bool, Option<Command>) {
        let p = self.palette;
        let st = match srv.online {
            Some(true) => Status::Ok,
            Some(false) => Status::Error,
            None => Status::Idle,
        };
        let mut meta_parts = vec![mask_account(&srv.inference_url, hide)];
        if let Some(peer) = matched_peer
            && (peer.model_count > 0 || peer.mcp_tool_count > 0)
        {
            meta_parts.push(format!(
                "{} 模型 · {} 工具",
                peer.model_count, peer.mcp_tool_count
            ));
        }
        if let Some(ms) = srv.latency_ms {
            meta_parts.push(format!("{ms} ms"));
        }
        if let Some(ver) = &srv.version
            && !ver.trim().is_empty()
        {
            meta_parts.push(format!("v{ver}"));
        }
        if let Some(err) = &srv.last_error
            && !err.trim().is_empty()
        {
            meta_parts.push(err.clone());
        }

        let mut edit_clicked = false;
        let mut cmd: Option<Command> = None;

        hairline_h(ui, &p);
        ui.row()
            .w_fill()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap(16.0)
            .children(|ui| {
                ui.column().w_fill().min_w(220.0).gap(3.0).children(|ui| {
                    ui.row().flex_wrap().items_center().gap(8.0).children(|ui| {
                        dot(ui, &p, st);
                        label(
                            ui,
                            type_scale::BODY,
                            p.text_primary,
                            format!("{}（{}）", srv.name, network_zone_text(srv.zone)),
                        );
                        mono_chip(ui, &p, &srv.id);
                        subtle_pill(
                            ui,
                            &p,
                            if srv.manageable {
                                "可管理"
                            } else {
                                "仅调用"
                            },
                        );
                        if is_active {
                            subtle_pill(ui, &p, "当前工作区");
                        }
                    });
                    label(
                        ui,
                        type_scale::SUB,
                        p.text_secondary,
                        meta_parts.join(" · "),
                    )
                    .w_fill();
                });

                ui.row().flex_wrap().items_center().gap(6.0).children(|ui| {
                    if is_active && ui.button("切回本机").outline().clicked() {
                        cmd = Some(Command::SelectWorkspaceScope(WorkspaceTarget::Local));
                    }
                    if ui
                        .button(if is_probing { "测试中…" } else { "测试" })
                        .outline()
                        .loading(is_probing)
                        .clicked()
                    {
                        cmd = Some(if matched_peer.is_some() {
                            Command::ProbePeer { id: srv.id.clone() }
                        } else {
                            Command::ProbeManagedServer { id: srv.id.clone() }
                        });
                    }
                    if ui.button("编辑").outline().clicked() {
                        edit_clicked = true;
                    }
                });
            });

        (edit_clicked, cmd)
    }

    fn render_peer_row(
        &self,
        ui: &mut Ui<'_>,
        peer: &PeerInfo,
        is_probing: bool,
        hide: bool,
    ) -> (bool, Option<Command>) {
        let p = self.palette;
        let st = if !peer.enabled {
            Status::Idle
        } else {
            match peer.health {
                PeerHealth::Online => Status::Ok,
                PeerHealth::Degraded => Status::Warn,
                _ => Status::Error,
            }
        };

        let mut meta_parts = vec![mask_account(&peer.inference_url, hide)];
        if let Some(env_tag) = &peer.env
            && !env_tag.trim().is_empty()
        {
            meta_parts.push(env_tag.clone());
        }
        if !peer.enabled {
            meta_parts.push("已停用".into());
        } else if peer.model_count > 0 || peer.mcp_tool_count > 0 {
            meta_parts.push(format!(
                "{} 模型 · {} 工具",
                peer.model_count, peer.mcp_tool_count
            ));
        }
        if let Some(ms) = peer.latency_ms {
            meta_parts.push(format!("{ms} ms"));
        }

        let mut edit_clicked = false;
        let mut cmd: Option<Command> = None;

        hairline_h(ui, &p);
        ui.row()
            .w_fill()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap(16.0)
            .children(|ui| {
                ui.column().w_fill().min_w(220.0).gap(3.0).children(|ui| {
                    ui.row().flex_wrap().items_center().gap(8.0).children(|ui| {
                        dot(ui, &p, st);
                        label(
                            ui,
                            type_scale::BODY,
                            p.text_primary,
                            format!("{}（{}）", peer.name, network_zone_text(peer.zone)),
                        );
                        mono_chip(ui, &p, &peer.id);
                    });
                    label(
                        ui,
                        type_scale::SUB,
                        p.text_secondary,
                        meta_parts.join(" · "),
                    )
                    .w_fill();
                });

                ui.row().flex_wrap().items_center().gap(6.0).children(|ui| {
                    if ui
                        .button(if is_probing {
                            "测试中…"
                        } else {
                            "测试连接"
                        })
                        .outline()
                        .loading(is_probing)
                        .clicked()
                    {
                        cmd = Some(Command::ProbePeer {
                            id: peer.id.clone(),
                        });
                    }
                    if ui.button("编辑").outline().clicked() {
                        edit_clicked = true;
                    }
                });
            });

        (edit_clicked, cmd)
    }
}

#[allow(clippy::too_many_arguments)]
fn render_server_info_summary(
    ui: &mut Ui<'_>,
    p: &Palette,
    id: &str,
    srv: Option<&WorkspaceServerSummary>,
    peer: Option<&PeerInfo>,
    active_workspace: &WorkspaceTarget,
    is_probing: bool,
    hide: bool,
) -> Option<Command> {
    let is_active = *active_workspace == WorkspaceTarget::Remote(id.to_string());
    let manageable = srv.is_some_and(|s| s.manageable);
    let has_peer = peer.is_some();

    let (status_kind, status_text) = if let Some(pr) = peer
        && !pr.enabled
    {
        (Status::Idle, "已停用")
    } else if let Some(s) = srv {
        match s.online {
            Some(true) => (Status::Ok, "在线"),
            Some(false) => (Status::Error, "离线"),
            None => (Status::Idle, "未探测"),
        }
    } else if let Some(pr) = peer {
        match pr.health {
            PeerHealth::Online => (Status::Ok, "在线"),
            PeerHealth::Degraded => (Status::Warn, "已降级"),
            PeerHealth::Unreachable => (Status::Error, "离线"),
            _ => (Status::Idle, "未探测"),
        }
    } else {
        (Status::Idle, "未探测")
    };

    let mode_desc = match (manageable, peer.map(|pr| pr.enabled)) {
        (true, Some(true)) => "工作区管理 · 已允许本机调用模型",
        (true, _) => "工作区管理（未开启本机调用模型）",
        (false, Some(true)) => "仅本机调用模型",
        (false, Some(false)) => "本机调用模型（已停用）",
        (false, None) => "仅记录连接信息",
    };

    let version = srv
        .and_then(|s| s.version.as_deref())
        .map(str::trim)
        .filter(|v| !v.is_empty());
    let latency_ms = srv
        .and_then(|s| s.latency_ms)
        .or_else(|| peer.and_then(|pr| pr.latency_ms));
    let instance_id = peer
        .and_then(|pr| pr.instance_id.as_deref())
        .map(str::trim)
        .filter(|v| !v.is_empty());
    let last_error = srv
        .and_then(|s| s.last_error.as_deref())
        .or_else(|| peer.and_then(|pr| pr.last_error.as_deref()))
        .map(str::trim)
        .filter(|v| !v.is_empty());
    let current_inf = srv
        .map(|s| s.inference_url.as_str())
        .or_else(|| peer.map(|pr| pr.inference_url.as_str()));

    let mut quick_cmd: Option<Command> = None;

    ui.column()
        .w_fill()
        .p(12.0)
        .gap(8.0)
        .rounded(size::CARD_RADIUS)
        .bg(c(p.surface_container))
        .border(1.0, c(p.hairline))
        .children(|ui| {
            ui.row()
                .w_fill()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(8.0)
                .children(|ui| {
                    ui.row().flex_wrap().items_center().gap(6.0).children(|ui| {
                        dot(ui, p, status_kind);
                        label(ui, type_scale::BODY, p.text_primary, status_text)
                            .font_weight(weight(600));
                        subtle_pill(ui, p, if manageable { "可管理" } else { "仅调用" });
                        if is_active {
                            subtle_pill(ui, p, "当前工作区");
                        }
                    });
                    ui.row().flex_wrap().items_center().gap(6.0).children(|ui| {
                        if is_active && ui.button("切回本机").outline().clicked() {
                            quick_cmd = Some(Command::SelectWorkspaceScope(WorkspaceTarget::Local));
                        }
                        if ui
                            .button(if is_probing {
                                "测试中…"
                            } else {
                                "测试连接"
                            })
                            .outline()
                            .loading(is_probing)
                            .clicked()
                        {
                            quick_cmd = Some(if has_peer {
                                Command::ProbePeer { id: id.to_string() }
                            } else {
                                Command::ProbeManagedServer { id: id.to_string() }
                            });
                        }
                    });
                });

            ui.row().flex_wrap().items_center().gap(6.0).children(|ui| {
                subtle_pill(ui, p, mode_desc);
                if let Some(ver) = version {
                    mono_chip(ui, p, format!("v{ver}"));
                }
                if let Some(ms) = latency_ms {
                    mono_chip(ui, p, format!("{ms} ms"));
                }
                if let Some(pr) = peer
                    && (pr.model_count > 0 || pr.mcp_tool_count > 0)
                {
                    subtle_pill(
                        ui,
                        p,
                        format!("{} 模型 · {} 工具", pr.model_count, pr.mcp_tool_count),
                    );
                }
            });

            if let Some(inst) = instance_id {
                ui.row().flex_wrap().items_center().gap(6.0).children(|ui| {
                    label(ui, type_scale::CAPTION, p.text_secondary, "实例标识");
                    mono_chip(ui, p, inst);
                });
            }

            if let Some(url) = current_inf
                && !url.trim().is_empty()
            {
                ui.row().flex_wrap().items_center().gap(6.0).children(|ui| {
                    label(ui, type_scale::CAPTION, p.text_secondary, "当前连接地址");
                    mono_text(ui, p.text_secondary, mask_account(url, hide));
                });
            }

            if let Some(err) = last_error {
                ui.row()
                    .w_fill()
                    .px(10.0)
                    .py(7.0)
                    .rounded(size::COMPACT_TRACK_RADIUS)
                    .bg(c(p.error_soft))
                    .border(1.0, c_alpha(p.error, 0.28))
                    .children(|ui| {
                        label(ui, type_scale::CAPTION, p.error, err).w_fill();
                    });
            }
        });

    quick_cmd
}

#[allow(clippy::too_many_arguments)]
pub(super) fn render_peer_sheet(
    ui: &mut Ui<'_>,
    p: &Palette,
    state: &mut PeerFormState,
    workspace_servers: &[WorkspaceServerSummary],
    peers: &[PeerInfo],
    active_workspace: &WorkspaceTarget,
    probing_servers: &BTreeSet<String>,
    hide: bool,
    tx: Option<&UnboundedSender<Command>>,
    reduce_motion: bool,
    allow_escape: bool,
) -> Option<String> {
    let progress = ui.animate_with(
        "settings-peer-form-drawer",
        if state.open { 1.0 } else { 0.0 },
        motion_for(reduce_motion, 0.18),
    );
    if !state.open || progress <= 0.0 {
        return None;
    }

    let is_edit = state.editing_id.is_some();
    let title = if is_edit {
        "编辑远程服务器"
    } else {
        "添加远程节点"
    };
    let live_srv = state
        .editing_id
        .as_deref()
        .and_then(|id| workspace_servers.iter().find(|s| s.id == id));
    let live_peer = state
        .editing_id
        .as_deref()
        .and_then(|id| peers.iter().find(|pr| pr.id == id));
    let subtitle_buf = state.editing_id.as_ref().map(|id| {
        let display_name = state.name.trim();
        if display_name.is_empty() || display_name == id {
            id.clone()
        } else {
            format!("{display_name} · {id}")
        }
    });
    let zone_opts: &[(usize, &str)] = if is_edit {
        &[(1, "本机"), (2, "局域网"), (3, "公网")]
    } else {
        &[(0, "自动识别"), (1, "本机"), (2, "局域网"), (3, "公网")]
    };
    let manageable_now = live_srv.map_or(state.manageable, |s| s.manageable);
    let has_peer_now = live_peer.is_some() || state.has_peer;

    let slide_offset = 24.0 * (1.0 - progress);
    let mut close_now = false;
    let mut submit_cmd: Option<Command> = None;
    let mut started_probe_id: Option<String> = None;

    let drawer = floating_page_drawer(ui, p, slide_offset, progress, |ui| {
        if drawer_header_bar(ui, p, title, subtitle_buf.as_deref()).clicked() {
            close_now = true;
        }
        scroll_column(ui)
            .px(20.0)
            .py(16.0)
            .gap(12.0)
            .children(|ui| {
                if let Some(err) = &state.error {
                    label(ui, type_scale::SUB, p.error, err).w_fill();
                }

                if let Some(eid) = state.editing_id.as_deref() {
                    let is_probing = probing_servers.contains(eid);
                    if let Some(cmd) = render_server_info_summary(
                        ui,
                        p,
                        eid,
                        live_srv,
                        live_peer,
                        active_workspace,
                        is_probing,
                        hide,
                    ) {
                        if matches!(
                            &cmd,
                            Command::ProbePeer { .. } | Command::ProbeManagedServer { .. }
                        ) {
                            started_probe_id = Some(eid.to_string());
                        }
                        submit_cmd = Some(cmd);
                    }
                    hairline_h(ui, p);
                } else {
                    ui.column().w_fill().gap(4.0).children(|ui| {
                        label(ui, type_scale::SUB, p.text_primary, "连接配对串");
                        let pairing_resp = ui
                            .textarea(&mut state.pairing_input)
                            .multiline(3)
                            .mono()
                            .autofocus()
                            .placeholder(
                                "粘贴 zenpie://connect?url=...&key=... 配对串或服务器地址，将自动识别并填入下方字段",
                            )
                            .w_fill()
                            .response();
                        if pairing_resp.changed() {
                            state.apply_pairing_input();
                        }
                        if let Some(hint) = &state.pairing_hint {
                            label(ui, type_scale::CAPTION, p.ok, hint).w_fill();
                        }
                    });
                    hairline_h(ui, p);
                }

                ui.row().w_fill().gap(10.0).children(|ui| {
                    ui.column().w_fill().min_w(0.0).gap(4.0).children(|ui| {
                        label(ui, type_scale::SUB, p.text_primary, "服务器标识");
                        if let Some(eid) = &state.editing_id {
                            ui.row()
                                .w_fill()
                                .px(10.0)
                                .py(7.0)
                                .rounded(6.0)
                                .bg(c(p.surface_container_high))
                                .children(|ui| {
                                    mono_text(ui, p.text_secondary, eid);
                                });
                        } else {
                            ui.text_input(&mut state.id)
                                .placeholder("小写字母、数字或连字符，如 office-gpu")
                                .w_fill();
                        }
                    });
                    ui.column().w_fill().min_w(0.0).gap(4.0).children(|ui| {
                        label(ui, type_scale::SUB, p.text_primary, "显示名称");
                        let mut input = ui
                            .text_input(&mut state.name)
                            .placeholder("显示名称，如 公司服务器")
                            .w_fill();
                        if is_edit {
                            input = input.autofocus();
                        }
                        drop(input);
                    });
                });

                ui.column().w_fill().gap(4.0).children(|ui| {
                    label(ui, type_scale::SUB, p.text_primary, "AI 接口地址");
                    ui.text_input(&mut state.inference_url)
                        .placeholder("https://zp.example.com 或 http://10.0.0.5:3625")
                        .mono()
                        .w_fill();
                });

                ui.column().w_fill().gap(4.0).children(|ui| {
                    label(ui, type_scale::SUB, p.text_primary, "AI 调用密钥");
                    ui.text_input(&mut state.api_key)
                        .password()
                        .revealable()
                        .placeholder(if is_edit {
                            if has_peer_now {
                                "留空保持原 AI 调用密钥不变"
                            } else if state.enabled && (manageable_now || !state.admin_key.trim().is_empty()) {
                                "选填：留空时将通过管理接口自动签发本机调用密钥"
                            } else if state.enabled {
                                "必填：请填写该远程服务器的 AI 调用密钥以启用本机调用"
                            } else {
                                "选填：勾选下方「允许本机直接调用」后生效，可留空自动签发"
                            }
                        } else if !state.admin_key.trim().is_empty() {
                            "选填：已填写管理密钥，留空时将自动签发调用密钥"
                        } else {
                            "必填：该远程服务器的 AI 调用密钥（自动加密保存）"
                        })
                        .w_fill();
                });

                ui.column().w_fill().gap(6.0).children(|ui| {
                    label(ui, type_scale::SUB, p.text_primary, "所属网络范围");
                    ui.row().flex_wrap().gap(6.0).items_center().children(|ui| {
                        for &(idx, lbl) in zone_opts {
                            let active = state.zone_idx == idx;
                            let btn = ui.button(lbl);
                            let clicked = if active {
                                btn.primary().clicked()
                            } else {
                                btn.outline().clicked()
                            };
                            if clicked {
                                state.zone_idx = idx;
                            }
                        }
                    });
                });

                ui.row().w_fill().gap(10.0).children(|ui| {
                    ui.column().w_fill().min_w(0.0).gap(4.0).children(|ui| {
                        label(ui, type_scale::SUB, p.text_primary, "环境备注（选填）");
                        ui.text_input(&mut state.env)
                            .placeholder("选填：环境备注，如 公司 / 家里 / 云服务器")
                            .w_fill();
                    });
                    ui.column().w_fill().min_w(0.0).gap(4.0).children(|ui| {
                        label(ui, type_scale::SUB, p.text_primary, "独立代理（选填）");
                        ui.text_input(&mut state.proxy)
                            .placeholder("留空跟随全局代理，或填写 direct / http://127.0.0.1:7897")
                            .mono()
                            .w_fill();
                    });
                });

                ui.column().w_fill().gap(4.0).children(|ui| {
                    label(ui, type_scale::SUB, p.text_primary, "管理接口地址（选填）");
                    ui.text_input(&mut state.admin_url)
                        .placeholder("选填：远程服务器管理接口地址，如 http://10.0.0.5:3626")
                        .mono()
                        .w_fill();
                });

                ui.column().w_fill().gap(4.0).children(|ui| {
                    label(ui, type_scale::SUB, p.text_primary, "管理密钥（选填）");
                    ui.text_input(&mut state.admin_key)
                        .password()
                        .revealable()
                        .placeholder(if is_edit && manageable_now {
                            "留空保持原管理密钥不变（输入新密钥将覆盖更新）"
                        } else {
                            "选填：zpa_... 管理密钥，填写后可切换管理该远程服务器"
                        })
                        .w_fill();
                });

                ui.flow().w_fill().gap(16.0).children(|ui| {
                    ui.checkbox(
                        &mut state.enabled,
                        "允许本机直接调用这台服务器的 AI 模型",
                    );
                    ui.checkbox(&mut state.allow_insecure_http, "允许局域网 HTTP 连接");
                });
            });

        hairline_h(ui, p);
        if is_edit {
            ui.row()
                .w_fill()
                .px(20.0)
                .py(12.0)
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(8.0)
                .children(|ui| {
                    ui.row().items_center().gap(6.0).children(|ui| {
                        if state.confirm_remove {
                            if ui.button("确认移除").danger().clicked() {
                                submit_cmd = state.build_remove_command();
                                close_now = true;
                            }
                            if ui.button("取消移除").ghost().clicked() {
                                state.confirm_remove = false;
                            }
                        } else if ui.button("移除").danger().ghost().clicked() {
                            state.confirm_remove = true;
                        }
                    });
                    ui.row().items_center().gap(8.0).children(|ui| {
                        if ui.button("取消").ghost().clicked() {
                            close_now = true;
                        }
                        if ui.button("保存修改").primary().clicked() {
                            match state.build_command() {
                                Ok(cmd) => {
                                    submit_cmd = Some(cmd);
                                    close_now = true;
                                }
                                Err(err) => {
                                    state.error = Some(err);
                                }
                            }
                        }
                    });
                });
        } else {
            ui.row()
                .w_fill()
                .px(20.0)
                .py(12.0)
                .justify_end()
                .gap(8.0)
                .children(|ui| {
                    if ui.button("取消").ghost().clicked() {
                        close_now = true;
                    }
                    if ui.button("保存并连接").primary().clicked() {
                        match state.build_command() {
                            Ok(cmd) => {
                                submit_cmd = Some(cmd);
                                close_now = true;
                            }
                            Err(err) => {
                                state.error = Some(err);
                            }
                        }
                    }
                });
        }
    });

    if drawer.outside_clicked || (allow_escape && ui.take_key(Key::Escape)) {
        close_now = true;
    }
    if let Some(cmd) = submit_cmd
        && let Some(sender) = tx
    {
        let _ = sender.send(cmd);
    }
    if close_now {
        state.open = false;
        state.error = None;
        state.confirm_remove = false;
    }
    started_probe_id
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn peer_form_pairing_uri_populates_fields_scrubs_secret_and_builds_connect_command() {
        let mut form = PeerFormState {
            open: true,
            pairing_input: "│ 配对串: `zenpie://connect?url=http%3A%2F%2F192.168.1.50%3A3626&key=zpa_admin1234&api_key=zpk_call5678&name=HomeNAS` │"
                .into(),
            ..PeerFormState::default()
        };
        form.apply_pairing_input();

        assert!(
            form.pairing_input.is_empty(),
            "plaintext secret must be scrubbed from pairing textarea"
        );
        assert!(form.pairing_hint.is_some());
        assert!(form.error.is_none());
        assert_eq!(form.id, "homenas");
        assert_eq!(form.name, "HomeNAS");
        assert_eq!(form.admin_url, "http://192.168.1.50:3626");
        assert_eq!(form.inference_url, "http://192.168.1.50:3625");
        assert_eq!(form.admin_key, "zpa_admin1234");
        assert_eq!(form.api_key, "zpk_call5678");
        assert_eq!(form.zone_idx, 2); // Intranet
        assert!(form.allow_insecure_http);

        let cmd = form.build_command().expect("valid connect command");
        assert!(matches!(
            cmd,
            Command::ConnectRemoteServer(req)
                if req.id.as_deref() == Some("homenas")
                    && req.name == "HomeNAS"
                    && req.admin_key == "zpa_admin1234"
                    && req.api_key.as_deref() == Some("zpk_call5678")
                    && req.zone == NetworkZone::Intranet
        ));
    }

    #[test]
    fn peer_form_pairing_uri_with_only_api_key_builds_add_peer_command() {
        let mut form = PeerFormState {
            open: true,
            pairing_input:
                "zenpie://connect?url=https://ai.example.com&key=zpk_only9999&id=cloud-hk".into(),
            ..PeerFormState::default()
        };
        form.apply_pairing_input();

        assert!(form.pairing_input.is_empty());
        assert_eq!(form.id, "cloud-hk");
        assert_eq!(form.inference_url, "https://ai.example.com");
        assert_eq!(form.admin_url, "https://ai.example.com");
        assert_eq!(form.api_key, "zpk_only9999");
        assert!(form.admin_key.is_empty());
        assert_eq!(form.zone_idx, 3); // External
        assert!(!form.allow_insecure_http);

        let cmd = form.build_command().expect("valid add peer command");
        assert!(matches!(
            cmd,
            Command::AddPeer(req)
                if req.id == "cloud-hk"
                    && req.api_key == "zpk_only9999"
                    && req.zone == Some(NetworkZone::External)
        ));
    }

    #[test]
    fn peer_form_pairing_uri_with_admin_key_only_does_not_require_manual_api_key() {
        let mut form = PeerFormState {
            open: true,
            pairing_input: "zenpie://connect?url=http://10.0.0.88:3626&key=zpa_bootonly".into(),
            ..PeerFormState::default()
        };
        form.apply_pairing_input();

        assert_eq!(form.admin_key, "zpa_bootonly");
        assert!(form.api_key.is_empty());
        let cmd = form
            .build_command()
            .expect("admin key suffices for connect");
        assert!(matches!(
            cmd,
            Command::ConnectRemoteServer(req)
                if req.admin_key == "zpa_bootonly" && req.api_key.is_none()
        ));
    }

    #[test]
    fn remote_servers_row_shows_edit_without_remove_and_drawer_expands_info_with_remove() {
        use cpui::{Context, Offscreen, Rect, Theme};

        use crate::shell::{PageId, SettingsSection};
        use crate::tokens::ThemeMode;
        use crate::ui::state::LiveMatrix;

        fn collect_texts(ctx: &Context) -> Vec<String> {
            ctx.accessibility()
                .nodes
                .iter()
                .filter_map(|(_, n)| n.label().or_else(|| n.value()).map(str::to_string))
                .collect()
        }

        fn find_all_bounds(ctx: &Context, needle: &str) -> Vec<Rect> {
            let mut out: Vec<Rect> = ctx
                .accessibility()
                .nodes
                .iter()
                .filter_map(|(_, n)| {
                    let text = n.label().or_else(|| n.value())?;
                    if text == needle {
                        let b = n.bounds()?;
                        Some(Rect::new(
                            b.x0 as f32,
                            b.y0 as f32,
                            (b.x1 - b.x0) as f32,
                            (b.y1 - b.y0) as f32,
                        ))
                    } else {
                        None
                    }
                })
                .collect();
            out.sort_by(|a, b| a.y.total_cmp(&b.y).then_with(|| a.x.total_cmp(&b.x)));
            out
        }

        fn click_rect(ctx: &mut Context, off: &mut Offscreen, app: &mut ShellView, rect: Rect) {
            let cx = rect.x + rect.w * 0.5;
            let cy = rect.y + rect.h * 0.5;
            ctx.input.pointer = Some((cx, cy));
            ctx.input.pressed = true;
            ctx.input.down = true;
            ctx.frame(off, app);
            ctx.input.pressed = false;
            ctx.input.released = true;
            ctx.input.down = false;
            ctx.frame(off, app);
            ctx.input.released = false;
            ctx.frame(off, app);
        }

        let (mut live, mut rx) = LiveMatrix::new_for_test();
        live.workspace_servers = vec![WorkspaceServerSummary {
            id: "nas-01".into(),
            name: "家里 NAS".into(),
            zone: NetworkZone::Intranet,
            env: Some("家庭".into()),
            inference_url: "http://192.168.1.50:3625".into(),
            admin_url: Some("http://192.168.1.50:3626".into()),
            manageable: true,
            online: Some(true),
            latency_ms: Some(12),
            version: Some("0.0.2".into()),
            last_error: Some("测试告警信息".into()),
        }];
        live.peers = vec![PeerInfo {
            id: "cloud-hk".into(),
            name: "香港云服务器".into(),
            instance_id: Some("inst_hk_01".into()),
            zone: NetworkZone::External,
            env: Some("云端".into()),
            inference_url: "https://zp.example.com".into(),
            admin_url: None,
            proxy: None,
            enabled: true,
            allow_insecure_http: false,
            health: PeerHealth::Online,
            latency_ms: Some(45),
            model_count: 14,
            mcp_tool_count: 6,
            ..Default::default()
        }];

        let mut app = ShellView::new(
            PageId::Settings(SettingsSection::RemoteServers),
            ThemeMode::Light,
            false,
        );
        app.reduce_motion = true;
        app.live = Some(live);

        let mut off = Offscreen::new(1280.0, 960.0, 1.0).expect("offscreen");
        let mut ctx = Context::new(Theme::light());
        ctx.frame(&mut off, &mut app);
        ctx.frame(&mut off, &mut app);

        let initial_texts = collect_texts(&ctx);
        assert!(
            !initial_texts.iter().any(|t| t == "移除"),
            "Remove button must NOT appear directly on remote server rows: {initial_texts:?}"
        );
        let edit_buttons = find_all_bounds(&ctx, "编辑");
        assert_eq!(
            edit_buttons.len(),
            2,
            "Both workspace server (without peer) and peer-only row must have an Edit button"
        );

        // Click "测试" on `nas-01` row -> immediately shows "测试中…" loading state and sends ProbeManagedServer.
        let row_test_rect = *find_all_bounds(&ctx, "测试")
            .first()
            .expect("测试 button on workspace server row");
        click_rect(&mut ctx, &mut off, &mut app, row_test_rect);
        let row_probe_cmd = rx.try_recv().expect("row ProbeManagedServer command");
        assert!(matches!(
            row_probe_cmd,
            Command::ProbeManagedServer { id } if id == "nas-01"
        ));
        assert!(
            collect_texts(&ctx).iter().any(|t| t == "测试中…"),
            "row test button must show loading state immediately after click"
        );
        app.apply_session_update(crate::session::Update::RemoteServerProbing {
            id: "nas-01".into(),
            testing: false,
        });
        ctx.frame(&mut off, &mut app);
        assert!(
            !collect_texts(&ctx).iter().any(|t| t == "测试中…"),
            "row loading state must clear once RemoteServerProbing(false) arrives"
        );

        // 1. Open drawer for workspace server `nas-01` (which has no matching PeerInfo).
        let edit_buttons = find_all_bounds(&ctx, "编辑");
        click_rect(&mut ctx, &mut off, &mut app, edit_buttons[0]);
        let drawer_texts = collect_texts(&ctx);
        assert!(drawer_texts.iter().any(|t| t == "编辑远程服务器"));
        assert!(
            drawer_texts
                .iter()
                .any(|t| t.contains("工作区管理（未开启本机调用模型）"))
        );
        assert!(drawer_texts.iter().any(|t| t == "v0.0.2"));
        assert!(drawer_texts.iter().any(|t| t == "12 ms"));
        assert!(drawer_texts.iter().any(|t| t == "测试告警信息"));
        assert!(drawer_texts.iter().any(|t| t == "管理密钥（选填）"));
        assert!(
            drawer_texts
                .iter()
                .any(|t| t == "允许本机直接调用这台服务器的 AI 模型")
        );
        assert!(drawer_texts.iter().any(|t| t == "移除"));
        assert!(drawer_texts.iter().any(|t| t == "保存修改"));

        // Click "测试连接" in drawer (topmost inside right-hand drawer) -> immediately switches to "测试中…".
        let test_rect = *find_all_bounds(&ctx, "测试连接")
            .first()
            .expect("测试连接 button in drawer");
        click_rect(&mut ctx, &mut off, &mut app, test_rect);
        let probe_cmd = rx.try_recv().expect("drawer ProbeManagedServer command");
        assert!(matches!(
            probe_cmd,
            Command::ProbeManagedServer { id } if id == "nas-01"
        ));
        assert!(
            collect_texts(&ctx).iter().any(|t| t == "测试中…"),
            "drawer test connection button must show loading state immediately after click"
        );
        app.apply_session_update(crate::session::Update::RemoteServerProbing {
            id: "nas-01".into(),
            testing: false,
        });
        ctx.frame(&mut off, &mut app);
        assert!(
            !collect_texts(&ctx).iter().any(|t| t == "测试中…"),
            "drawer loading state must clear once RemoteServerProbing(false) arrives"
        );

        // Toggle ON "允许本机直接调用这台服务器的 AI 模型" and save -> UpdateRemoteServer with enabled = true.
        let allow_rect = *find_all_bounds(&ctx, "允许本机直接调用这台服务器的 AI 模型")
            .last()
            .expect("允许本机直接调用这台服务器的 AI 模型 checkbox");
        click_rect(&mut ctx, &mut off, &mut app, allow_rect);

        // Save sends Command::UpdateRemoteServer and closes drawer.
        let save_rect = *find_all_bounds(&ctx, "保存修改")
            .last()
            .expect("保存修改 button");
        click_rect(&mut ctx, &mut off, &mut app, save_rect);
        let saved_cmd = rx.try_recv().expect("UpdateRemoteServer command");
        assert!(matches!(
            saved_cmd,
            Command::UpdateRemoteServer(req)
                if req.id == "nas-01"
                    && req.name == "家里 NAS"
                    && req.env.as_deref() == Some("家庭")
                    && req.admin_url.as_deref() == Some("http://192.168.1.50:3626")
                    && req.admin_key.is_none()
                    && req.enabled
        ));
        assert!(
            !collect_texts(&ctx).iter().any(|t| t == "编辑远程服务器"),
            "drawer should close after saving"
        );

        // 2. Re-open `nas-01` drawer (still no peer in test fixture), click 移除 -> 确认移除 to send RemoveRemoteServer.
        let edit_buttons = find_all_bounds(&ctx, "编辑");
        click_rect(&mut ctx, &mut off, &mut app, edit_buttons[0]);
        let remove_rect = *find_all_bounds(&ctx, "移除")
            .last()
            .expect("移除 button in drawer");
        click_rect(&mut ctx, &mut off, &mut app, remove_rect);
        let confirm_rect = *find_all_bounds(&ctx, "确认移除")
            .last()
            .expect("确认移除 button in drawer");
        click_rect(&mut ctx, &mut off, &mut app, confirm_rect);
        let remove_cmd = rx.try_recv().expect("RemoveRemoteServer command");
        assert!(matches!(
            remove_cmd,
            Command::RemoveRemoteServer { id } if id == "nas-01"
        ));
        assert!(!collect_texts(&ctx).iter().any(|t| t == "编辑远程服务器"));

        // 3. Open peer-only server `cloud-hk` drawer, check expanded peer details, and remove.
        let edit_buttons = find_all_bounds(&ctx, "编辑");
        click_rect(&mut ctx, &mut off, &mut app, edit_buttons[1]);
        let peer_drawer_texts = collect_texts(&ctx);
        assert!(peer_drawer_texts.iter().any(|t| t == "编辑远程服务器"));
        assert!(peer_drawer_texts.iter().any(|t| t == "仅本机调用模型"));
        assert!(peer_drawer_texts.iter().any(|t| t == "14 模型 · 6 工具"));
        assert!(peer_drawer_texts.iter().any(|t| t == "inst_hk_01"));
        assert!(
            peer_drawer_texts
                .iter()
                .any(|t| t == "允许本机直接调用这台服务器的 AI 模型")
        );
        assert!(peer_drawer_texts.iter().any(|t| t == "移除"));

        let remove_rect = *find_all_bounds(&ctx, "移除")
            .last()
            .expect("移除 button in peer drawer");
        click_rect(&mut ctx, &mut off, &mut app, remove_rect);
        let confirm_rect = *find_all_bounds(&ctx, "确认移除")
            .last()
            .expect("确认移除 button in peer drawer");
        click_rect(&mut ctx, &mut off, &mut app, confirm_rect);
        let remove_peer_cmd = rx.try_recv().expect("RemovePeer command");
        assert!(matches!(
            remove_peer_cmd,
            Command::RemovePeer { id } if id == "cloud-hk"
        ));
    }
}
