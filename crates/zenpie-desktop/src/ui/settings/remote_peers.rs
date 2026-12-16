//! 设置 -> 远程服务器列表卡片（工作区受管节点与上游转发节点展示 + 页内详情/编辑/移除抽屉）。

mod drawer;
#[cfg(test)]
mod tests;

use cpui::Ui;
use cpui_icons::IconName;
use zenpie_api::{AddPeerRequest, NetworkZone, PeerHealth, PeerInfo};

use self::drawer::{PeerDrawerRenderCtx, render_peer_sheet};
use super::network_zone_text;
use crate::federation::{infer_network_zone, looks_like_pairing_uri, parse_connect_input};
use crate::pages::Status;
use crate::session::{
    Command, ConnectRemoteRequest, UpdateRemoteServerRequest, WorkspaceServerSummary,
    WorkspaceTarget,
};
use crate::tokens::type_scale;
use crate::ui::ShellView;
use crate::ui::components::{
    dot, hairline_h, label, mask_account, mono_chip, padded_page, page_header_bar, scroll_column,
    section_heading, subtle_pill, tonal_section,
};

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
                PeerDrawerRenderCtx {
                    workspace_servers: &workspace_servers,
                    peers: &peers,
                    active_workspace: &active_workspace,
                    probing_servers: &probing_servers,
                    hide,
                    tx: tx.as_ref(),
                    reduce_motion,
                    allow_escape,
                },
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
        if srv.online.is_none() && !matched_peer.is_some_and(|p| !p.enabled) {
            meta_parts.push("探测中…".into());
        }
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
                PeerHealth::Probing => Status::Idle,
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
        } else if peer.health == PeerHealth::Probing {
            meta_parts.push("探测中…".into());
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
