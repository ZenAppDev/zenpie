use crate::ui::components::ContainerDynExt;
pub use desktop_widgets::ui::settings::remote_peers::*;

use super::network_zone_text;
use crate::pages::Status;
use crate::session::{Command, InstanceConnectionState, WorkspaceServerSummary, WorkspaceTarget};
use crate::tokens::{Palette, size, type_scale};
use crate::ui::ShellView;
use crate::ui::components::{
    c, dot, hairline_h, label, mask_account, mono_text, padded_page, page_header_bar,
    scroll_column, segmented_control, status_color, surface_card, weight,
};
use cpui::Ui;
use cpui_icons::IconName;
use desktop_widgets::ui::settings::remote_peers::drawer::{PeerDrawerRenderCtx, render_peer_sheet};
use std::collections::BTreeSet;
use zenpie_api::{PeerHealth, PeerInfo};

const REMOTE_VIEW_TAB_KEY: &str = "settings-remote-servers-view-tab";
const REMOTE_VIEW_LABELS: [&str; 2] = ["服务器列表", "部署与运维"];

#[derive(Default)]
struct ServerListActions {
    open: Option<PeerDrawerOpenTarget>,
    commands: Vec<Command>,
    probes: Vec<String>,
    next_tab: Option<usize>,
}

impl ServerListActions {
    fn send_probe(&mut self, cmd: Command, id: &str) {
        self.probes.push(id.to_string());
        self.commands.push(cmd);
    }

    fn switch_workspace(&mut self, target: WorkspaceTarget) {
        self.commands.push(Command::SelectWorkspaceScope(target));
    }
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
    status_text: String,
    url: String,
    caps: String,
    error: Option<&'a str>,
}

impl ShellView {
    pub(super) fn live_remote_servers_settings_page(&mut self, ui: &mut Ui<'_>) {
        let p = self.palette;
        let hide = self.hide_accounts();
        let Some(live) = self.live.as_ref() else {
            padded_page(ui)
                .max_w(size::SETTINGS_MAX_W)
                .gap(16.0)
                .show(|ui| {
                    page_header_bar(ui, &p, "远程服务器", None, |_| {});
                    label(ui, type_scale::SUB, p.text_secondary, "正在连接本地服务…");
                });
            return;
        };
        let local_url = live.local_inference_url.clone();
        let local_conn = live.local_connection;
        let local_version = live.local_version.clone();
        let tx = live.tx.clone();
        let workspace_servers = live.workspace_servers.clone();
        let peers = live.peers.clone();
        let active_workspace = live.active_workspace.clone();
        let probing_servers = live.probing_servers.clone();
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
                    page_header_bar(
                        ui,
                        &p,
                        "远程服务器",
                        Some("连接云服务器或局域网中的 ZenPie 实例，随时切换工作区并管理远程部署"),
                        |ui| {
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
                        },
                    );

                    ui.row()
                        .w_fill()
                        .items_center()
                        .justify_between()
                        .gap(12.0)
                        .show(|ui| {
                            if let Some(idx) =
                                segmented_control(ui, &p, &REMOTE_VIEW_LABELS, view_tab)
                            {
                                view_tab = idx;
                            }
                            if view_tab == 0 && has_remote {
                                let online_count = workspace_servers
                                    .iter()
                                    .filter(|s| s.online == Some(true))
                                    .count();
                                label(
                                    ui,
                                    type_scale::SUB,
                                    p.text_secondary,
                                    format!(
                                        "共 {} 台远程实例 · {} 台在线",
                                        workspace_servers.len(),
                                        online_count
                                    ),
                                );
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

        let drawer_probe = render_peer_sheet(
            ui,
            &p,
            &mut peer_sheet,
            PeerDrawerRenderCtx {
                workspace_servers: &workspace_servers,
                peers: &peers,
                active_workspace: &active_workspace,
                probing_servers: &probing_servers,
                hide,
                tx: Some(&tx),
                reduce_motion,
                allow_escape,
            },
        );
        if let Some(pid) = drawer_probe {
            actions.probes.push(pid);
        }

        if let Some(next_tab) = actions.next_tab {
            view_tab = next_tab.min(1);
        }
        ui.local_mut(
            REMOTE_VIEW_TAB_KEY,
            || 0usize,
            |slot| {
                *slot = view_tab;
            },
        );
        ui.local_mut(
            REMOTE_SERVERS_PAGE_STATE_KEY,
            PeerFormState::default,
            |slot| {
                *slot = peer_sheet;
            },
        );

        if let Some(live) = self.live.as_mut() {
            for pid in actions.probes {
                live.probing_servers.insert(pid);
            }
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
            ui.row()
                .w_fill()
                .px(20.0)
                .pt(15.0)
                .pb(13.0)
                .items_center()
                .justify_between()
                .gap(12.0)
                .show(|ui| {
                    label(ui, type_scale::GROUP, p.text_primary, "工作区与实例");
                    label(
                        ui,
                        type_scale::CAPTION,
                        p.text_tertiary,
                        "切换后，数据与配置修改将作用于所选服务器",
                    );
                });
            hairline_h(ui, &p);

            self.render_local_row(ui, ctx, actions);

            for srv in ctx.workspace_servers {
                let matched_peer = ctx.peers.iter().find(|pr| pr.id == srv.id);
                hairline_h(ui, &p);
                self.render_workspace_server_row(ui, srv, matched_peer, ctx, actions);
            }
            for peer in ctx.peers {
                if ctx.workspace_servers.iter().any(|s| s.id == peer.id) {
                    continue;
                }
                hairline_h(ui, &p);
                self.render_peer_row(ui, peer, ctx, actions);
            }

            if ctx.workspace_servers.is_empty() && ctx.peers.is_empty() {
                hairline_h(ui, &p);
                ui.column()
                    .w_fill()
                    .px(24.0)
                    .py(28.0)
                    .items_center()
                    .gap(10.0)
                    .show(|ui| {
                        ui.row()
                            .size(44.0, 44.0)
                            .rounded(12.0)
                            .bg(c(p.surface_container_low))
                            .center()
                            .show(|ui| {
                                ui.icon(IconName::Server).size(20.0).text_color(c(p.accent_text));
                            });
                        label(ui, type_scale::GROUP, p.text_primary, "尚未添加远程服务器");
                        label(
                            ui,
                            type_scale::SUB,
                            p.text_secondary,
                            "粘贴配对串或填写服务器地址，即可连接云服务器、NAS 或局域网中的 ZenPie 实例",
                        )
                        .w_fill();
                        ui.row().pt(6.0).items_center().gap(10.0).show(|ui| {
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
                        });
                    });
            }
        });
    }

    fn render_local_row(
        &self,
        ui: &mut Ui<'_>,
        ctx: &RemoteListCtx<'_>,
        actions: &mut ServerListActions,
    ) {
        let p = self.palette;
        let is_active = ctx.active_workspace.is_local();
        let version_suffix = ctx
            .local_version
            .filter(|v| !v.trim().is_empty())
            .map_or_else(String::new, |v| format!("v{v}"));
        let spec = InstanceRowSpec {
            icon: IconName::Monitor,
            active: is_active,
            name: "本机",
            trailing: version_suffix,
            status: ctx.local_conn.status(),
            status_text: ctx.local_conn.label().to_string(),
            url: mask_account(ctx.local_url, ctx.hide),
            caps: String::new(),
            error: None,
        };
        render_instance_row(ui, &p, &spec, |ui| {
            if !is_active && ui.button("切回本机").outline().clicked() {
                actions.switch_workspace(WorkspaceTarget::Local);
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
        let p = self.palette;
        let is_active = ctx.active_workspace == &WorkspaceTarget::Remote(srv.id.clone());
        let is_probing = ctx.probing_servers.contains(&srv.id);
        let (st, status_text) = match srv.online {
            Some(true) => (Status::Ok, "在线"),
            Some(false) => (Status::Error, "离线"),
            None => (Status::Idle, "探测中…"),
        };
        let mut trailing = network_zone_text(srv.zone).to_string();
        if let Some(ver) = &srv.version
            && !ver.trim().is_empty()
        {
            trailing.push_str(&format!(" · v{ver}"));
        }
        if !srv.manageable {
            trailing.push_str(" · 仅调用");
        }
        let caps = join_parts(capability_parts(
            matched_peer.map(|pr| (pr.model_count, pr.mcp_tool_count)),
            srv.latency_ms,
        ));
        let spec = InstanceRowSpec {
            icon: IconName::Server,
            active: is_active,
            name: &srv.name,
            trailing,
            status: st,
            status_text: status_text.into(),
            url: mask_account(&srv.inference_url, ctx.hide),
            caps,
            error: srv.last_error.as_deref().filter(|e| !e.trim().is_empty()),
        };

        let mut edit_clicked = false;
        render_instance_row(ui, &p, &spec, |ui| {
            if is_active {
                if ui.button("切回本机").outline().clicked() {
                    actions.switch_workspace(WorkspaceTarget::Local);
                }
            } else {
                let offline = srv.online == Some(false);
                let label = if offline { "重连" } else { "切换" };
                let switch_btn = ui.button(label).outline();
                let switch_btn = if offline {
                    switch_btn.tooltip("尝试重新连接并切换到该工作区")
                } else {
                    switch_btn
                };
                if switch_btn.clicked() {
                    actions.switch_workspace(WorkspaceTarget::Remote(srv.id.clone()));
                }
            }
            if render_probe_button(ui, is_probing) {
                let cmd = if matched_peer.is_some() {
                    Command::ProbePeer { id: srv.id.clone() }
                } else {
                    Command::ProbeManagedServer { id: srv.id.clone() }
                };
                actions.send_probe(cmd, &srv.id);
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
        let p = self.palette;
        let is_probing = ctx.probing_servers.contains(&peer.id);
        let (st, status_text) = if !peer.enabled {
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
        if let Some(env_tag) = &peer.env
            && !env_tag.trim().is_empty()
        {
            trailing.push_str(&format!(" · {env_tag}"));
        }
        let caps = join_parts(capability_parts(
            (peer.enabled && (peer.model_count > 0 || peer.mcp_tool_count > 0))
                .then_some((peer.model_count, peer.mcp_tool_count)),
            peer.latency_ms,
        ));
        let spec = InstanceRowSpec {
            icon: IconName::Cloud,
            active: false,
            name: &peer.name,
            trailing,
            status: st,
            status_text: status_text.into(),
            url: mask_account(&peer.inference_url, ctx.hide),
            caps,
            error: None,
        };

        let mut edit_clicked = false;
        render_instance_row(ui, &p, &spec, |ui| {
            if render_probe_button(ui, is_probing) {
                actions.send_probe(
                    Command::ProbePeer {
                        id: peer.id.clone(),
                    },
                    &peer.id,
                );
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

fn capability_parts(counts: Option<(usize, usize)>, latency_ms: Option<u64>) -> Vec<String> {
    let mut parts = Vec::new();
    if let Some((models, tools)) = counts {
        parts.push(format!("{models} 模型 · {tools} 工具"));
    }
    if let Some(ms) = latency_ms {
        parts.push(format!("{ms} ms"));
    }
    parts
}

fn join_parts(parts: Vec<String>) -> String {
    parts.join(" · ")
}

fn render_probe_button(ui: &mut Ui<'_>, is_probing: bool) -> bool {
    ui.button(if is_probing { "测试中…" } else { "测试" })
        .icon(IconName::Refresh)
        .ghost()
        .loading(is_probing)
        .clicked()
}

fn render_instance_row(
    ui: &mut Ui<'_>,
    p: &Palette,
    spec: &InstanceRowSpec<'_>,
    right: impl FnOnce(&mut Ui<'_>),
) {
    ui.row()
        .w_fill()
        .px(20.0)
        .py(14.0)
        .items_center()
        .justify_between()
        .gap(16.0)
        .show(|ui| {
            ui.row()
                .w_fill()
                .min_w(0.0)
                .items_center()
                .gap(14.0)
                .show(|ui| {
                    ui.row()
                        .size(38.0, 38.0)
                        .rounded(9.0)
                        .bg(c(p.surface_container_low))
                        .border(1.0, c(p.hairline))
                        .center()
                        .show(|ui| {
                            ui.icon(spec.icon).size(18.0).text_color(c(if spec.active {
                                p.accent_text
                            } else {
                                p.text_secondary
                            }));
                        });
                    ui.column().w_fill().min_w(0.0).gap(4.0).show(|ui| {
                        ui.row()
                            .w_fill()
                            .flex_wrap()
                            .items_center()
                            .gap(10.0)
                            .show(|ui| {
                                label(ui, type_scale::BODY, p.text_primary, spec.name)
                                    .font_weight(weight(600));
                                if spec.active {
                                    ui.row().items_center().gap(4.0).show(|ui| {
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
                        ui.row().flex_wrap().items_center().gap(8.0).show(|ui| {
                            dot(ui, p, spec.status);
                            label(
                                ui,
                                type_scale::CAPTION,
                                status_color(p, spec.status),
                                &spec.status_text,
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
            ui.row().items_center().gap(6.0).show(right);
        });
}
