use crate::ui::components::ContainerDynExt;
use cpui::{Align, CursorIcon, Response, Side, Ui};
use cpui_icons::IconName;

use crate::ui::ShellView;
use crate::ui::components::{
    bounded_scroll_box, c, c_alpha, dot, hairline_h, info_pill, label, leading_slot, mono_text,
    pointer_on_hover, state_layer_hover, status_pill, weight,
};
use crate::ui::state::compact_host_port;
use desktop_model::federation::zone_label;
use desktop_model::pages::Status;
use desktop_model::session::{Command, InstanceConnectionState, WorkspaceTarget};
use desktop_model::shell::{PageId, SettingsSection};
use desktop_model::tokens::{Palette, size, type_scale};

fn popover_action_row(
    ui: &mut Ui<'_>,
    p: &Palette,
    icon: IconName,
    text: &str,
    accent: bool,
    disabled: bool,
) -> bool {
    let hover_bg = state_layer_hover(p, false);
    let fg = if disabled {
        p.text_tertiary
    } else if accent {
        p.accent_text
    } else {
        p.text_secondary
    };
    let (_, resp) = ui
        .row()
        .w_fill()
        .h(32.0)
        .px(10.0)
        .gap(8.0)
        .rounded(size::TRACK_RADIUS)
        .when(disabled, |r| r.opacity(0.58))
        .when(!disabled, |r| r.hover(|s| s.bg(hover_bg)))
        .items_center()
        .justify_between()
        .show_with_response(|ui| {
            ui.row()
                .w_fill()
                .min_w(0.0)
                .items_center()
                .gap(8.0)
                .show(|ui| {
                    leading_slot(ui, 16.0, |ui| {
                        ui.icon(icon).size(14.0).text_color(c(fg));
                    });
                    label(ui, type_scale::SUB, fg, text)
                        .font_weight(weight(if accent { 600 } else { 500 }))
                        .truncate();
                });
            if disabled {
                ui.icon(IconName::Lock)
                    .size(12.0)
                    .text_color(c(p.text_secondary));
            }
        });
    if disabled {
        ui.tooltip(&resp, "仅限本地实例");
        if resp.hovered() {
            ui.set_cursor(CursorIcon::NotAllowed);
        }
        false
    } else {
        pointer_on_hover(ui, &resp);
        if resp.clicked() {
            ui.close_popover();
            true
        } else {
            false
        }
    }
}

pub(super) fn format_instance_version(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        None
    } else if trimmed.starts_with(['v', 'V']) {
        Some(trimmed.to_string())
    } else {
        Some(format!("v{trimmed}"))
    }
}

pub(super) fn format_remote_server_meta(
    version: Option<&str>,
    zone: zenpie_api::NetworkZone,
    latency_ms: Option<u64>,
) -> String {
    let mut parts: Vec<String> = Vec::with_capacity(3);
    if let Some(ver) = version.and_then(format_instance_version) {
        parts.push(ver);
    }
    parts.push(zone_label(zone).to_string());
    if let Some(ms) = latency_ms {
        parts.push(format!("{ms} ms"));
    }
    parts.join(" · ")
}

impl ShellView {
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
        let local_conn = self
            .live
            .as_ref()
            .map_or(InstanceConnectionState::Running, |l| l.local_connection);
        let local_version = match &self.live {
            Some(live) => live
                .local_version
                .as_deref()
                .or_else(|| {
                    is_local_active
                        .then_some(live.overview.as_ref())
                        .flatten()
                        .map(|ov| ov.status.version.as_str())
                })
                .and_then(format_instance_version),
            None => format_instance_version(env!("CARGO_PKG_VERSION")),
        };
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
            ManageServers,
        }
        let mut action: Option<Action> = None;

        ui.popover(trigger)
            .side(Side::Bottom)
            .align(Align::Start)
            .w(size::WORKSPACE_POPOVER_W)
            .children(|ui| {
                ui.column().w_fill().gap(6.0).show(|ui| {
                    ui.row().px(10.0).pt(2.0).show(|ui| {
                        label(ui, type_scale::CAPTION, p.text_tertiary, "切换管理工作区");
                    });

                    let (_, local_resp) = ui
                        .row()
                        .w_fill()
                        .px(10.0)
                        .py(8.0)
                        .gap(8.0)
                        .rounded(size::TRACK_RADIUS)
                        .items_center()
                        .justify_between()
                        .when(is_local_active, |r| r.bg(c(p.primary_container)))
                        .when(!is_local_active, |r| r.hover(|s| s.bg(hover_bg)))
                        .show_with_response(|ui| {
                            ui.row()
                                .w_fill()
                                .min_w(0.0)
                                .items_center()
                                .gap(8.0)
                                .show(|ui| {
                                    leading_slot(ui, 16.0, |ui| dot(ui, &p, local_conn.status()));
                                    ui.column().w_fill().min_w(0.0).gap(2.0).show(|ui| {
                                        ui.row().items_center().gap(6.0).show(|ui| {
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
                                            if let Some(ver) = &local_version {
                                                ui.row()
                                                    .px(6.0)
                                                    .py(1.0)
                                                    .rounded(size::COMPACT_CONTROL_RADIUS)
                                                    .bg(if is_local_active {
                                                        c_alpha(
                                                            p.on_primary_container,
                                                            if p.is_dark() { 0.16 } else { 0.10 },
                                                        )
                                                    } else {
                                                        c(p.surface_container_high)
                                                    })
                                                    .items_center()
                                                    .show(|ui| {
                                                        mono_text(
                                                            ui,
                                                            if is_local_active {
                                                                p.on_primary_container
                                                            } else {
                                                                p.text_secondary
                                                            },
                                                            ver,
                                                        );
                                                    });
                                            }
                                        });
                                        mono_text(
                                            ui,
                                            if is_local_active {
                                                p.on_primary_container
                                            } else {
                                                p.text_secondary
                                            },
                                            format_args!("{local_addr} · {}", local_conn.label()),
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

                    ui.row().px(10.0).pt(2.0).show(|ui| {
                        label(ui, type_scale::CAPTION, p.text_tertiary, "远程服务器");
                    });

                    bounded_scroll_box(ui, 220.0).gap(3.0).show(|ui| {
                        if servers.is_empty() {
                            ui.row().px(10.0).py(6.0).show(|ui| {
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
                                let base_meta = format_remote_server_meta(
                                    srv.version.as_deref(),
                                    srv.zone,
                                    srv.latency_ms,
                                );
                                let meta = if srv.online.is_none() {
                                    format!("探测中… · {base_meta}")
                                } else {
                                    base_meta
                                };
                                let row_hover = state_layer_hover(&p, is_sel);

                                let (_, row_resp) = ui
                                    .row()
                                    .w_fill()
                                    .px(10.0)
                                    .py(7.0)
                                    .gap(8.0)
                                    .rounded(size::TRACK_RADIUS)
                                    .items_center()
                                    .justify_between()
                                    .when(is_sel, |r| r.bg(c(p.primary_container)))
                                    .when(!is_sel, |r| r.hover(|s| s.bg(row_hover)))
                                    .show_with_response(|ui| {
                                        ui.row().w_fill().min_w(0.0).items_center().gap(8.0).show(
                                            |ui| {
                                                leading_slot(ui, 16.0, |ui| dot(ui, &p, st));
                                                ui.column().w_fill().min_w(0.0).gap(1.0).show(
                                                    |ui| {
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
                                                    },
                                                );
                                            },
                                        );

                                        ui.row().items_center().gap(4.0).show(|ui| {
                                            if srv.manageable {
                                                info_pill(ui, &p, "可管理");
                                            } else {
                                                status_pill(ui, &p, Status::Idle, "仅调用");
                                            }
                                        });
                                    });
                                pointer_on_hover(ui, &row_resp);
                                if row_resp.clicked() {
                                    if srv.manageable {
                                        action = Some(Action::SelectScope(
                                            WorkspaceTarget::Remote(srv.id.clone()),
                                        ));
                                        ui.close_popover();
                                    } else if active_target.is_local() {
                                        action = Some(Action::OpenRemotePairing(Some(
                                            srv.inference_url.clone(),
                                        )));
                                        ui.close_popover();
                                    }
                                }
                            }
                        }
                    });

                    hairline_h(ui, &p);

                    let local_only_disabled = !active_target.is_local();
                    ui.column().w_fill().gap(2.0).show(|ui| {
                        if popover_action_row(
                            ui,
                            &p,
                            IconName::Plus,
                            "连接远程服务器…",
                            true,
                            local_only_disabled,
                        ) {
                            action = Some(Action::OpenRemotePairing(None));
                        }
                        if popover_action_row(
                            ui,
                            &p,
                            IconName::Gear,
                            "管理服务器列表…",
                            false,
                            local_only_disabled,
                        ) {
                            action = Some(Action::ManageServers);
                        }
                    });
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
            Some(Action::ManageServers) => {
                self.goto(PageId::Settings(SettingsSection::RemoteServers));
            }
            None => {}
        }
    }
}
