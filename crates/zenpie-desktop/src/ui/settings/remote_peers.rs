//! 设置 -> 远程服务器列表卡片（工作区受管节点切换/断开/测试/移除 + 联邦上游 Peer 增删改查页内浮动抽屉）。

use cpui::{Key, Ui};
use cpui_icons::IconName;
use tokio::sync::mpsc::UnboundedSender;
use zenpie_api::{AddPeerRequest, NetworkZone, PeerHealth, PeerInfo, UpdatePeerRequest};

use super::network_zone_text;
use crate::federation::{infer_network_zone, looks_like_pairing_uri, parse_connect_input};
use crate::pages::Status;
use crate::session::{Command, ConnectRemoteRequest, WorkspaceServerSummary, WorkspaceTarget};
use crate::tokens::{Palette, type_scale};
use crate::ui::ShellView;
use crate::ui::components::{
    c, dot, drawer_header_bar, floating_page_drawer, hairline_h, label, mask_account, mono_chip,
    mono_text, padded_page, page_header_bar, scroll_column, section_heading, subtle_pill,
    tonal_section,
};
use crate::ui::motion::motion_for;

const REMOTE_SERVERS_PAGE_STATE_KEY: &str = "settings-remote-servers-page-state";

#[derive(Debug)]
pub(super) struct PeerFormState {
    pub(super) open: bool,
    pub(super) editing_id: Option<String>,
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

impl PeerFormState {
    pub(super) fn open(&mut self, _ui: &mut Ui<'_>, existing: Option<&PeerInfo>) {
        *self = match existing {
            Some(peer) => {
                let zone_idx = match peer.zone {
                    NetworkZone::Local => 1,
                    NetworkZone::Intranet => 2,
                    _ => 3,
                };
                Self {
                    open: true,
                    editing_id: Some(peer.id.clone()),
                    pairing_input: String::new(),
                    pairing_hint: None,
                    id: peer.id.clone(),
                    name: peer.name.clone(),
                    zone_idx,
                    env: peer.env.clone().unwrap_or_default(),
                    inference_url: peer.inference_url.clone(),
                    admin_url: peer.admin_url.clone().unwrap_or_default(),
                    admin_key: String::new(),
                    api_key: String::new(),
                    proxy: peer.proxy.clone().unwrap_or_default(),
                    enabled: peer.enabled,
                    allow_insecure_http: peer.allow_insecure_http,
                    error: None,
                }
            }
            None => Self {
                open: true,
                ..Self::default()
            },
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
                self.zone_idx = match parsed.zone {
                    NetworkZone::Local => 1,
                    NetworkZone::Intranet => 2,
                    _ => 3,
                };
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
            let req = UpdatePeerRequest {
                name: (!name.is_empty()).then_some(name),
                zone,
                env,
                inference_url: Some(inference_url),
                admin_url,
                api_key: (!api_key_str.is_empty()).then_some(api_key_str),
                proxy,
                enabled: Some(self.enabled),
                allow_insecure_http: Some(self.allow_insecure_http),
            };
            return Ok(Command::UpdatePeer {
                id: existing_id.clone(),
                req,
            });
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
}

impl ShellView {
    /// 渲染「设置 -> 远程服务器」完整页面（受管远程服务器列表 + 运维常用指令 + 联邦上游 Peer 表单抽屉）。
    pub(super) fn live_remote_servers_settings_page(
        &mut self,
        ui: &mut Ui<'_>,
        title: &str,
        subtitle: &str,
    ) {
        let p = self.palette;
        let tx = self.live.as_ref().map(|l| l.tx.clone());
        let reduce_motion = self.reduce_motion();
        let allow_escape = !self.palette_open
            && !self.remote_sheet_open
            && !self.models_ui.key_sheets.has_open_sheet();
        let mut peer_sheet: PeerFormState = ui.local_mut(
            REMOTE_SERVERS_PAGE_STATE_KEY,
            PeerFormState::default,
            std::mem::take,
        );

        ui.column().fill().overflow_hidden().children(|ui| {
            padded_page(ui).gap(16.0).children(|ui| {
                page_header_bar(ui, &p, title, Some(subtitle), |_| {});
                scroll_column(ui).gap(16.0).children(|ui| {
                    self.settings_federation_card(ui, &mut peer_sheet);
                    self.settings_remote_ops_card(ui);
                });
            });

            render_peer_sheet(
                ui,
                &p,
                &mut peer_sheet,
                tx.as_ref(),
                reduce_motion,
                allow_escape,
            );
        });

        ui.local_mut(
            REMOTE_SERVERS_PAGE_STATE_KEY,
            PeerFormState::default,
            |slot| {
                *slot = peer_sheet;
            },
        );
    }

    /// 渲染「远程服务器」列表卡片（支持添加远程节点与逐项管理）。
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

        let mut open_peer_form: Option<Option<PeerInfo>> = None;
        let mut cmd_to_send: Option<Command> = None;

        tonal_section(ui, &p).p(20.0).gap(12.0).children(|ui| {
            section_heading(ui, &p, IconName::Globe, "远程服务器", |ui| {
                if ui
                    .button("添加远程节点")
                    .icon(IconName::Plus)
                    .primary()
                    .clicked()
                {
                    open_peer_form = Some(None);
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
                    let (edit_opt, cmd_opt) = self.render_workspace_server_row(
                        ui,
                        srv,
                        matched_peer,
                        is_active,
                        hide,
                    );
                    if let Some(peer) = edit_opt {
                        open_peer_form = Some(Some(peer));
                    }
                    if let Some(cmd) = cmd_opt {
                        cmd_to_send = Some(cmd);
                    }
                }
                for peer in &peers {
                    if !workspace_servers.iter().any(|s| s.id == peer.id) {
                        let (edit_opt, cmd_opt) = self.render_peer_row(ui, peer, hide);
                        if let Some(pe) = edit_opt {
                            open_peer_form = Some(Some(pe));
                        }
                        if let Some(cmd) = cmd_opt {
                            cmd_to_send = Some(cmd);
                        }
                    }
                }
            }
        });

        if let Some(existing) = open_peer_form {
            peer_sheet.open(ui, existing.as_ref());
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
        hide: bool,
    ) -> (Option<PeerInfo>, Option<Command>) {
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

        let mut edit_peer: Option<PeerInfo> = None;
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
                    if let Some(pe) = matched_peer
                        && ui.button("编辑").ghost().clicked()
                    {
                        edit_peer = Some(pe.clone());
                    }
                    if ui.button("测试").outline().clicked() {
                        cmd = Some(if matched_peer.is_some() {
                            Command::ProbePeer { id: srv.id.clone() }
                        } else {
                            Command::RefreshWorkspaceServers
                        });
                    }
                    if ui.button("移除").danger().clicked() {
                        cmd = Some(Command::RemoveRemoteServer { id: srv.id.clone() });
                    }
                });
            });

        (edit_peer, cmd)
    }

    fn render_peer_row(
        &self,
        ui: &mut Ui<'_>,
        peer: &PeerInfo,
        hide: bool,
    ) -> (Option<PeerInfo>, Option<Command>) {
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

        let mut edit_peer: Option<PeerInfo> = None;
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
                    if ui.button("编辑").ghost().clicked() {
                        edit_peer = Some(peer.clone());
                    }
                    if ui.button("测试连接").outline().clicked() {
                        cmd = Some(Command::ProbePeer {
                            id: peer.id.clone(),
                        });
                    }
                    if ui.button("移除").danger().clicked() {
                        cmd = Some(Command::RemovePeer {
                            id: peer.id.clone(),
                        });
                    }
                });
            });

        (edit_peer, cmd)
    }
}

pub(super) fn render_peer_sheet(
    ui: &mut Ui<'_>,
    p: &Palette,
    state: &mut PeerFormState,
    tx: Option<&UnboundedSender<Command>>,
    reduce_motion: bool,
    allow_escape: bool,
) {
    let progress = ui.animate_with(
        "settings-peer-form-drawer",
        if state.open { 1.0 } else { 0.0 },
        motion_for(reduce_motion, 0.18),
    );
    if !state.open || progress <= 0.0 {
        return;
    }

    let is_edit = state.editing_id.is_some();
    let title = if is_edit {
        "编辑远程节点"
    } else {
        "添加远程节点"
    };
    let zone_opts: &[(usize, &str)] = if is_edit {
        &[(1, "本机"), (2, "局域网"), (3, "公网")]
    } else {
        &[(0, "自动识别"), (1, "本机"), (2, "局域网"), (3, "公网")]
    };

    let slide_offset = 24.0 * (1.0 - progress);
    let mut close_now = false;
    let mut submit_cmd: Option<Command> = None;

    let drawer = floating_page_drawer(ui, p, slide_offset, progress, |ui| {
        if drawer_header_bar(ui, p, title, None).clicked() {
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

                if !is_edit {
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
                            "留空保持原 AI 调用密钥不变"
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

                if !is_edit {
                    ui.column().w_fill().gap(4.0).children(|ui| {
                        label(ui, type_scale::SUB, p.text_primary, "管理密钥（选填）");
                        ui.text_input(&mut state.admin_key)
                            .password()
                            .revealable()
                            .placeholder("选填：zpa_... 管理密钥，填写后可切换管理该远程服务器")
                            .w_fill();
                    });
                }

                ui.flow().w_fill().gap(16.0).children(|ui| {
                    ui.checkbox(&mut state.enabled, "启用该远程服务器");
                    ui.checkbox(&mut state.allow_insecure_http, "允许局域网 HTTP 连接");
                });
            });

        hairline_h(ui, p);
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
                if ui
                    .button(if is_edit {
                        "保存修改"
                    } else {
                        "保存并连接"
                    })
                    .primary()
                    .clicked()
                {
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
    }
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
}
