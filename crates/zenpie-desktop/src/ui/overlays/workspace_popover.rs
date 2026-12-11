//! 顶栏 `280px` 工作区切换浮层（本机服务 + 受管远程节点列表 + 一键粘贴配对入口）。

use cpui::{Align, Response, Side, Ui};
use cpui_icons::IconName;

use crate::federation::zone_label;
use crate::pages::Status;
use crate::session::{Command, WorkspaceTarget};
use crate::shell::{PageId, SettingsSection};
use crate::tokens::{size, type_scale};
use crate::ui::ShellView;
use crate::ui::components::{
    bounded_scroll_box, c, dot, hairline_h, info_pill, label, mono_text, pointer_on_hover,
    state_layer_hover, status_pill, weight,
};
use crate::ui::state::compact_host_port;

impl ShellView {
    /// 顶栏 `280px` 工作区切换浮层（锚定于工作区胶囊按钮）。
    pub(in crate::ui) fn workspace_popover_for(&mut self, ui: &mut Ui<'_>, trigger: &Response) {
        let p = *self.palette();
        let hover_bg = state_layer_hover(&p, false);
        let is_local_active = self
            .live
            .as_ref()
            .is_none_or(|l| l.active_workspace.is_local());
        let local_addr = self
            .live
            .as_ref()
            .map(|l| compact_host_port(&l.local_inference_url))
            .unwrap_or_else(|| "127.0.0.1:3625".into());
        let servers = self
            .live
            .as_ref()
            .map(|l| l.workspace_servers.clone())
            .unwrap_or_default();
        let active_target = self
            .live
            .as_ref()
            .map(|l| l.active_workspace.clone())
            .unwrap_or(WorkspaceTarget::Local);

        enum Action {
            SelectScope(WorkspaceTarget),
            OpenRemotePairing(Option<String>),
            RemoveRemote(String),
            ManageServers,
        }
        let mut action: Option<Action> = None;

        ui.popover(trigger)
            .side(Side::Bottom)
            .align(Align::Start)
            .w(size::WORKSPACE_POPOVER_W)
            .children(|ui| {
                ui.column().w_fill().gap(6.0).children(|ui| {
                    ui.row().px(6.0).pt(2.0).children(|ui| {
                        label(ui, type_scale::CAPTION, p.text_tertiary, "切换管理工作区");
                    });

                    // Local workspace row
                    let (_, local_resp) = ui
                        .row()
                        .w_fill()
                        .px(10.0)
                        .py(8.0)
                        .gap(8.0)
                        .rounded(size::COMPACT_TRACK_RADIUS)
                        .items_center()
                        .justify_between()
                        .when(is_local_active, |r| r.bg(c(p.primary_container)))
                        .when(!is_local_active, |r| r.hover(|s| s.bg(hover_bg)))
                        .children_with_response(|ui| {
                            ui.row().w_fill().items_center().gap(8.0).children(|ui| {
                                dot(ui, &p, Status::Ok);
                                ui.column().w_fill().gap(1.0).children(|ui| {
                                    label(
                                        ui,
                                        type_scale::BODY,
                                        if is_local_active {
                                            p.on_primary_container
                                        } else {
                                            p.text_primary
                                        },
                                        "本机",
                                    )
                                    .font_semibold();
                                    mono_text(
                                        ui,
                                        if is_local_active {
                                            p.on_primary_container
                                        } else {
                                            p.text_secondary
                                        },
                                        format_args!("{local_addr} · 运行中"),
                                    )
                                    .truncate();
                                });
                            });
                            if is_local_active {
                                ui.icon(IconName::Check)
                                    .size(13.0)
                                    .text_color(c(p.on_primary_container));
                            }
                        });
                    pointer_on_hover(ui, &local_resp);
                    if local_resp.clicked() {
                        action = Some(Action::SelectScope(WorkspaceTarget::Local));
                        ui.close_popover();
                    }

                    hairline_h(ui, &p);

                    ui.row().px(6.0).pt(2.0).children(|ui| {
                        label(ui, type_scale::CAPTION, p.text_tertiary, "远程服务器");
                    });

                    // Remote server list
                    bounded_scroll_box(ui, 220.0).gap(3.0).children(|ui| {
                        if servers.is_empty() {
                            ui.row().px(8.0).py(6.0).children(|ui| {
                                label(
                                    ui,
                                    type_scale::CAPTION,
                                    p.text_tertiary,
                                    "暂未连接远程服务器（支持云服务器或局域网 Docker）",
                                );
                            });
                        } else {
                            for srv in &servers {
                                let is_sel =
                                    active_target == WorkspaceTarget::Remote(srv.id.clone());
                                let st = match srv.online {
                                    Some(true) => Status::Ok,
                                    Some(false) => Status::Error,
                                    None => Status::Idle,
                                };
                                let meta = match srv.latency_ms {
                                    Some(ms) => format!("{} · {} ms", zone_label(srv.zone), ms),
                                    None => zone_label(srv.zone).to_string(),
                                };
                                let row_hover = state_layer_hover(&p, is_sel);
                                let mut removed = false;

                                let (_, row_resp) = ui
                                    .row()
                                    .w_fill()
                                    .px(10.0)
                                    .py(7.0)
                                    .gap(8.0)
                                    .rounded(size::COMPACT_TRACK_RADIUS)
                                    .items_center()
                                    .justify_between()
                                    .when(is_sel, |r| r.bg(c(p.primary_container)))
                                    .when(!is_sel, |r| r.hover(|s| s.bg(row_hover)))
                                    .children_with_response(|ui| {
                                        ui.row().w_fill().items_center().gap(8.0).children(|ui| {
                                            dot(ui, &p, st);
                                            ui.column().w_fill().gap(1.0).children(|ui| {
                                                label(
                                                    ui,
                                                    type_scale::BODY,
                                                    if is_sel {
                                                        p.on_primary_container
                                                    } else {
                                                        p.text_primary
                                                    },
                                                    &srv.name,
                                                )
                                                .font_weight(weight(if is_sel {
                                                    600
                                                } else {
                                                    500
                                                }))
                                                .truncate();
                                                label(
                                                    ui,
                                                    type_scale::CAPTION,
                                                    if is_sel {
                                                        p.on_primary_container
                                                    } else {
                                                        p.text_secondary
                                                    },
                                                    &meta,
                                                )
                                                .truncate();
                                            });
                                        });

                                        ui.row().items_center().gap(4.0).children(|ui| {
                                            if srv.manageable {
                                                info_pill(ui, &p, "可管理");
                                                let (_, rm_resp) = ui
                                                    .row()
                                                    .size(22.0, 22.0)
                                                    .rounded(size::COMPACT_CONTROL_RADIUS)
                                                    .hover(|s| s.bg(hover_bg))
                                                    .center()
                                                    .children_with_response(|ui| {
                                                        ui.icon(IconName::Close)
                                                            .size(11.5)
                                                            .text_color(c(if is_sel {
                                                                p.on_primary_container
                                                            } else {
                                                                p.text_tertiary
                                                            }));
                                                    });
                                                pointer_on_hover(ui, &rm_resp);
                                                if rm_resp.clicked() {
                                                    removed = true;
                                                }
                                            } else {
                                                status_pill(ui, &p, Status::Idle, "仅调用");
                                            }
                                        });
                                    });
                                pointer_on_hover(ui, &row_resp);
                                if removed {
                                    action = Some(Action::RemoveRemote(srv.id.clone()));
                                } else if row_resp.clicked() {
                                    if srv.manageable {
                                        action = Some(Action::SelectScope(
                                            WorkspaceTarget::Remote(srv.id.clone()),
                                        ));
                                    } else {
                                        action = Some(Action::OpenRemotePairing(Some(
                                            srv.inference_url.clone(),
                                        )));
                                    }
                                    ui.close_popover();
                                }
                            }
                        }
                    });

                    hairline_h(ui, &p);

                    // Paste-pairing trigger
                    let (_, pair_resp) = ui
                        .row()
                        .w_fill()
                        .h(32.0)
                        .px(10.0)
                        .gap(8.0)
                        .rounded(size::COMPACT_TRACK_RADIUS)
                        .hover(|s| s.bg(hover_bg))
                        .items_center()
                        .children_with_response(|ui| {
                            ui.icon(IconName::Plus)
                                .size(14.0)
                                .text_color(c(p.accent_text));
                            label(ui, type_scale::SUB, p.accent_text, "连接远程服务器…")
                                .font_semibold();
                        });
                    pointer_on_hover(ui, &pair_resp);
                    if pair_resp.clicked() {
                        action = Some(Action::OpenRemotePairing(None));
                        ui.close_popover();
                    }

                    // Manage server list link
                    let (_, manage_resp) = ui
                        .row()
                        .w_fill()
                        .h(30.0)
                        .px(10.0)
                        .gap(8.0)
                        .rounded(size::COMPACT_TRACK_RADIUS)
                        .hover(|s| s.bg(hover_bg))
                        .items_center()
                        .children_with_response(|ui| {
                            ui.icon(IconName::Gear)
                                .size(13.5)
                                .text_color(c(p.text_secondary));
                            label(ui, type_scale::SUB, p.text_secondary, "管理服务器列表…");
                        });
                    pointer_on_hover(ui, &manage_resp);
                    if manage_resp.clicked() {
                        action = Some(Action::ManageServers);
                        ui.close_popover();
                    }
                });
            });

        match action {
            Some(Action::SelectScope(target)) => {
                if let Some(live) = &self.live {
                    let _ = live.tx.send(Command::SelectWorkspaceScope(target));
                }
            }
            Some(Action::OpenRemotePairing(prefill)) => {
                self.open_remote_pairing_sheet(prefill);
            }
            Some(Action::RemoveRemote(id)) => {
                if let Some(live) = &self.live {
                    let _ = live.tx.send(Command::RemoveRemoteServer { id });
                }
            }
            Some(Action::ManageServers) => {
                self.goto(PageId::Settings(SettingsSection::Sync));
            }
            None => {}
        }
    }
}
