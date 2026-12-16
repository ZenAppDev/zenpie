//! 顶栏 `280px` 工作区切换浮层（本机服务 + 受管远程节点列表 + 一键粘贴配对入口）。

use cpui::{Align, CursorIcon, Response, Side, Ui};
use cpui_icons::IconName;

use crate::federation::zone_label;
use crate::pages::Status;
use crate::session::{Command, InstanceConnectionState, WorkspaceTarget};
use crate::shell::{PageId, SettingsSection};
use crate::tokens::{size, type_scale};
use crate::ui::ShellView;
use crate::ui::components::{
    bounded_scroll_box, c, c_alpha, dot, hairline_h, info_pill, label, mono_text, pointer_on_hover,
    state_layer_hover, status_pill, weight,
};
use crate::ui::state::compact_host_port;

/// 规范化实例版本显示（统一带 `v` 前缀，空串返回 `None`）。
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

/// 组装远程服务器副标题（版本 · 安全域 · 延迟）。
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
                                dot(ui, &p, local_conn.status());
                                ui.column().w_fill().gap(2.0).children(|ui| {
                                    ui.row().items_center().gap(6.0).children(|ui| {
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
                                                .children(|ui| {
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
                                                .font_weight(weight(if is_sel { 600 } else { 500 }))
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

                    // Paste-pairing trigger
                    let (_, pair_resp) = ui
                        .row()
                        .w_fill()
                        .h(32.0)
                        .px(10.0)
                        .gap(8.0)
                        .rounded(size::COMPACT_TRACK_RADIUS)
                        .when(local_only_disabled, |r| r.opacity(0.58))
                        .when(!local_only_disabled, |r| r.hover(|s| s.bg(hover_bg)))
                        .items_center()
                        .justify_between()
                        .children_with_response(|ui| {
                            ui.row().items_center().gap(8.0).children(|ui| {
                                let fg = if local_only_disabled {
                                    p.text_tertiary
                                } else {
                                    p.accent_text
                                };
                                ui.icon(IconName::Plus).size(14.0).text_color(c(fg));
                                label(ui, type_scale::SUB, fg, "连接远程服务器…").font_semibold();
                            });
                            if local_only_disabled {
                                ui.icon(IconName::Lock)
                                    .size(12.0)
                                    .text_color(c(p.text_secondary));
                            }
                        });
                    if local_only_disabled {
                        ui.tooltip(&pair_resp, "仅限本地实例");
                        if pair_resp.hovered() {
                            ui.set_cursor(CursorIcon::NotAllowed);
                        }
                    } else {
                        pointer_on_hover(ui, &pair_resp);
                        if pair_resp.clicked() {
                            action = Some(Action::OpenRemotePairing(None));
                            ui.close_popover();
                        }
                    }

                    // Manage server list link
                    let manage_disabled = local_only_disabled;
                    let (_, manage_resp) = ui
                        .row()
                        .w_fill()
                        .h(30.0)
                        .px(10.0)
                        .gap(8.0)
                        .rounded(size::COMPACT_TRACK_RADIUS)
                        .when(manage_disabled, |r| r.opacity(0.58))
                        .when(!manage_disabled, |r| r.hover(|s| s.bg(hover_bg)))
                        .items_center()
                        .justify_between()
                        .children_with_response(|ui| {
                            ui.row().items_center().gap(8.0).children(|ui| {
                                ui.icon(IconName::Gear).size(13.5).text_color(c(
                                    if manage_disabled {
                                        p.text_tertiary
                                    } else {
                                        p.text_secondary
                                    },
                                ));
                                label(
                                    ui,
                                    type_scale::SUB,
                                    if manage_disabled {
                                        p.text_tertiary
                                    } else {
                                        p.text_secondary
                                    },
                                    "管理服务器列表…",
                                );
                            });
                            if manage_disabled {
                                ui.icon(IconName::Lock)
                                    .size(12.0)
                                    .text_color(c(p.text_secondary));
                            }
                        });
                    if manage_disabled {
                        ui.tooltip(&manage_resp, "仅限本地实例");
                        if manage_resp.hovered() {
                            ui.set_cursor(CursorIcon::NotAllowed);
                        }
                    } else {
                        pointer_on_hover(ui, &manage_resp);
                        if manage_resp.clicked() {
                            action = Some(Action::ManageServers);
                            ui.close_popover();
                        }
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
            Some(Action::ManageServers) => {
                self.goto(PageId::Settings(SettingsSection::RemoteServers));
            }
            None => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use zenpie_api::NetworkZone;

    use super::{format_instance_version, format_remote_server_meta};

    #[test]
    fn workspace_popover_formats_instance_version_and_remote_meta() {
        assert_eq!(format_instance_version("0.0.8").as_deref(), Some("v0.0.8"));
        assert_eq!(format_instance_version("v0.0.9").as_deref(), Some("v0.0.9"));
        assert_eq!(format_instance_version("   "), None);

        assert_eq!(
            format_remote_server_meta(Some("0.0.8"), NetworkZone::Intranet, Some(14)),
            "v0.0.8 · 局域网 · 14 ms"
        );
        assert_eq!(
            format_remote_server_meta(Some("v0.1.0"), NetworkZone::External, None),
            "v0.1.0 · 公网"
        );
        assert_eq!(
            format_remote_server_meta(None, NetworkZone::Intranet, Some(9)),
            "局域网 · 9 ms"
        );
    }
}
