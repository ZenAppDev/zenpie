//! 设置 -> 远程服务器列表卡片（工作区受管节点切换/断开/测试/移除 + 联邦上游 Peer 增删改查页内浮动抽屉）。

use cpui::{Key, Ui};
use cpui_icons::IconName;
use tokio::sync::mpsc::UnboundedSender;
use zenpie_api::{AddPeerRequest, NetworkZone, PeerHealth, PeerInfo, UpdatePeerRequest};

use super::network_zone_text;
use crate::pages::Status;
use crate::session::{Command, WorkspaceServerSummary, WorkspaceTarget};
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
    pub(super) id: String,
    pub(super) name: String,
    pub(super) zone_idx: usize,
    pub(super) env: String,
    pub(super) inference_url: String,
    pub(super) admin_url: String,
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
            id: String::new(),
            name: String::new(),
            zone_idx: 0,
            env: String::new(),
            inference_url: String::new(),
            admin_url: String::new(),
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
                    id: peer.id.clone(),
                    name: peer.name.clone(),
                    zone_idx,
                    env: peer.env.clone().unwrap_or_default(),
                    inference_url: peer.inference_url.clone(),
                    admin_url: peer.admin_url.clone().unwrap_or_default(),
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

    fn build_command(&self) -> Result<Command, String> {
        let name = self.name.trim().to_string();
        let inference_url = self.inference_url.trim().to_string();
        if inference_url.is_empty() {
            return Err("请填写远程服务器的 AI 接口地址".into());
        }
        let env_str = self.env.trim().to_string();
        let env = (!env_str.is_empty()).then_some(env_str);
        let admin_str = self.admin_url.trim().to_string();
        let admin_url = (!admin_str.is_empty()).then_some(admin_str);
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
        if api_key_str.is_empty() {
            return Err("请填写该远程服务器的 AI 调用密钥".into());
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

    /// 渲染「远程服务器」列表卡片（支持一键粘贴配对、连接远程、手动添加上游与逐项管理）。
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
        let (instance_id_val, local_zone_val) = live
            .overview
            .as_ref()
            .map(|o| {
                let iid = if o.status.instance_id.is_empty() {
                    "—".to_string()
                } else {
                    mask_account(&o.status.instance_id, hide)
                };
                (iid, network_zone_text(o.status.zone).to_string())
            })
            .unwrap_or_else(|| ("—".into(), "本机".into()));
        let active_workspace = live.active_workspace.clone();
        let workspace_servers = live.workspace_servers.clone();
        let peers = live.peers.clone();

        let mut paste_connect = false;
        let mut open_remote_add = false;
        let mut open_peer_form: Option<Option<PeerInfo>> = None;
        let mut cmd_to_send: Option<Command> = None;

        tonal_section(ui, &p).p(20.0).gap(12.0).children(|ui| {
            section_heading(ui, &p, IconName::Globe, "远程服务器", |ui| {
                ui.row()
                    .flex_wrap()
                    .justify_end()
                    .items_center()
                    .gap(8.0)
                    .children(|ui| {
                        mono_chip(ui, &p, format!("{instance_id_val} · {local_zone_val}"));
                        if ui
                            .button("粘贴配对串连接")
                            .icon(IconName::Copy)
                            .primary()
                            .clicked()
                        {
                            paste_connect = true;
                        }
                        if ui
                            .button("连接远程服务器")
                            .icon(IconName::Plus)
                            .outline()
                            .clicked()
                        {
                            open_remote_add = true;
                        }
                        if ui.button("手动添加转发节点").ghost().clicked() {
                            open_peer_form = Some(None);
                        }
                    });
            });

            if workspace_servers.is_empty() && peers.is_empty() {
                label(
                    ui,
                    type_scale::SUB,
                    p.text_secondary,
                    "当前仅使用本机服务。连接部署在云服务器或局域网 Docker 上的 ZenPie 远程服务器后，可直接使用服务器上的模型与工具，也可粘贴服务器启动时输出的一键配对串快速连接。",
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

        if paste_connect {
            let clip = ui.clipboard_text();
            self.open_remote_pairing_sheet(clip);
        } else if open_remote_add {
            self.open_remote_pairing_sheet(None);
        }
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
                    if is_active {
                        if ui.button("切回本机").outline().clicked() {
                            cmd = Some(Command::SelectWorkspaceScope(WorkspaceTarget::Local));
                        }
                    } else if srv.manageable && ui.button("切换并管理").primary().clicked() {
                        cmd = Some(Command::SelectWorkspaceScope(WorkspaceTarget::Remote(
                            srv.id.clone(),
                        )));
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
        "编辑远程服务器"
    } else {
        "连接远程服务器"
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
                                .autofocus()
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
