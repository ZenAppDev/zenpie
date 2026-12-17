pub use desktop_widgets::ui::settings::remote_peers::*;

#[cfg(test)]
mod tests;

use cpui::Ui;
use cpui_icons::IconName;
use zenpie_api::{PeerHealth, PeerInfo};
use desktop_widgets::ui::settings::remote_peers::drawer::{PeerDrawerRenderCtx, render_peer_sheet};
use super::network_zone_text;
use crate::pages::Status;
use crate::session::{
    Command, WorkspaceServerSummary,
    WorkspaceTarget,
};
use crate::tokens::type_scale;
use crate::ui::ShellView;
use crate::ui::components::{
    dot, hairline_h, label, mask_account, mono_chip, padded_page, page_header_bar, scroll_column,
    section_heading, subtle_pill, tonal_section,
};

impl ShellView {
    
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
