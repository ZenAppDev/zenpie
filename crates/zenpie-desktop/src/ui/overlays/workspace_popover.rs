//! 顶栏 `280px` 工作区切换浮层（`Presence` 180ms 动效退场即完全卸载）。

use gpui_kit::component::{Icon, IconName};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

use super::with_test_selector;
use crate::federation::zone_label;
use crate::pages::Status;
use crate::session::{Command, WorkspaceTarget};
use crate::shell::{PageId, SettingsSection};
use crate::tokens::{size, type_scale};
use crate::ui::ShellView;
use crate::ui::components::{
    bounded_scroll_box, c, dot, hairline_h, info_pill, mono, shadow_overlay, status_pill, text,
    weight,
};
use crate::ui::motion::{TopbarPopoverSpec, presence_topbar_popover, state_layer_hover};
use crate::ui::state::compact_host_port;

impl ShellView {
    /// 顶栏 `280px` 工作区切换浮层（`Presence` 180ms 动效退场即完全卸载）。
    pub(in crate::ui) fn workspace_popover_overlay(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let p = *self.palette();
        let left_offset = if cfg!(target_os = "macos") {
            size::MACOS_TRAFFIC_LIGHTS + 92.
        } else {
            116.
        };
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

        presence_topbar_popover(
            TopbarPopoverSpec {
                presence_id: "workspace-popover-presence",
                backdrop_id: "workspace-popover-backdrop",
                is_open: self.federation_menu_open,
                align_end: false,
                horizontal_pad: left_offset,
            },
            window,
            cx,
            |this, _: &ClickEvent, _, cx| {
                this.federation_menu_open = false;
                cx.notify();
            },
            |_window, cx| {
                let hover_bg = state_layer_hover(&p, false);
                let local_row = with_test_selector(
                    div()
                        .id("workspace-item-local")
                        .w_full()
                        .px(px(10.))
                        .py(px(8.))
                        .rounded(px(size::COMPACT_TRACK_RADIUS))
                        .cursor_pointer()
                        .when(is_local_active, |d| d.bg(c(p.primary_container)))
                        .when(!is_local_active, move |d| d.hover(move |h| h.bg(hover_bg)))
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .child(dot(&p, Status::Ok))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .flex()
                                        .flex_col()
                                        .child(
                                            text(
                                                type_scale::BODY,
                                                if is_local_active {
                                                    p.on_primary_container
                                                } else {
                                                    p.text_primary
                                                },
                                                "本机",
                                            )
                                            .font_weight(weight(600)),
                                        )
                                        .child(mono(
                                            if is_local_active {
                                                p.on_primary_container
                                            } else {
                                                p.text_secondary
                                            },
                                            format!("{local_addr} · 运行中"),
                                            cx,
                                        )),
                                ),
                        )
                        .when(is_local_active, |d| {
                            d.child(
                                Icon::new(IconName::Check)
                                    .size(px(13.))
                                    .text_color(c(p.on_primary_container)),
                            )
                        })
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.federation_menu_open = false;
                            if let Some(live) = &this.live {
                                let _ = live
                                    .tx
                                    .send(Command::SelectWorkspaceScope(WorkspaceTarget::Local));
                            }
                            cx.notify();
                        })),
                    || "workspace-item-local".to_string(),
                );

                let mut server_list =
                    bounded_scroll_box("workspace-servers-scroll", 220.).gap(px(3.));
                if servers.is_empty() {
                    server_list = server_list.child(div().px(px(10.)).py(px(6.)).child(text(
                        type_scale::CAPTION,
                        p.text_tertiary,
                        "暂未连接远程服务器（支持云服务器或局域网 Docker）",
                    )));
                } else {
                    for srv in servers {
                        let is_sel = active_target == WorkspaceTarget::Remote(srv.id.clone());
                        let st = match srv.online {
                            Some(true) => Status::Ok,
                            Some(false) => Status::Error,
                            None => Status::Idle,
                        };
                        let meta = match srv.latency_ms {
                            Some(ms) => format!("{} · {} ms", zone_label(srv.zone), ms),
                            None => zone_label(srv.zone).to_string(),
                        };
                        let badge = if srv.manageable {
                            info_pill(&p, "可管理").into_any_element()
                        } else {
                            status_pill(&p, Status::Idle, "仅调用").into_any_element()
                        };
                        let srv_id = srv.id.clone();
                        let srv_id_sel = srv.id.clone();
                        let srv_id_rm = srv.id.clone();
                        let manageable = srv.manageable;
                        let prefill_url = srv.inference_url.clone();
                        let row_hover = state_layer_hover(&p, is_sel);

                        let trailing = div().flex().items_center().gap(px(4.)).child(badge).when(
                            manageable,
                            |d| {
                                d.child(
                                    div()
                                        .id(SharedString::from(format!(
                                            "workspace-remove-{srv_id_rm}"
                                        )))
                                        .size(px(22.))
                                        .rounded(px(size::COMPACT_CONTROL_RADIUS))
                                        .cursor_pointer()
                                        .hover(move |h| h.bg(hover_bg))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .child(
                                            Icon::new(IconName::Close).size(px(11.5)).text_color(
                                                c(if is_sel {
                                                    p.on_primary_container
                                                } else {
                                                    p.text_tertiary
                                                }),
                                            ),
                                        )
                                        .on_click(cx.listener(
                                            move |this, _: &ClickEvent, _, cx| {
                                                cx.stop_propagation();
                                                if let Some(live) = &this.live {
                                                    let _ =
                                                        live.tx.send(Command::RemoveRemoteServer {
                                                            id: srv_id_rm.clone(),
                                                        });
                                                }
                                                cx.notify();
                                            },
                                        )),
                                )
                            },
                        );

                        server_list = server_list.child(with_test_selector(
                            div()
                                .id(SharedString::from(format!("workspace-item-{srv_id}")))
                                .w_full()
                                .px(px(10.))
                                .py(px(7.))
                                .rounded(px(size::COMPACT_TRACK_RADIUS))
                                .cursor_pointer()
                                .when(is_sel, |d| d.bg(c(p.primary_container)))
                                .when(!is_sel, move |d| d.hover(move |h| h.bg(row_hover)))
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(px(8.))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .flex()
                                        .items_center()
                                        .gap(px(8.))
                                        .child(dot(&p, st))
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w_0()
                                                .flex()
                                                .flex_col()
                                                .child(
                                                    text(
                                                        type_scale::BODY,
                                                        if is_sel {
                                                            p.on_primary_container
                                                        } else {
                                                            p.text_primary
                                                        },
                                                        srv.name.clone(),
                                                    )
                                                    .font_weight(weight(if is_sel {
                                                        600
                                                    } else {
                                                        500
                                                    }))
                                                    .whitespace_nowrap()
                                                    .overflow_hidden()
                                                    .text_ellipsis(),
                                                )
                                                .child(text(
                                                    type_scale::CAPTION,
                                                    if is_sel {
                                                        p.on_primary_container
                                                    } else {
                                                        p.text_secondary
                                                    },
                                                    meta,
                                                )),
                                        ),
                                )
                                .child(trailing)
                                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                    this.federation_menu_open = false;
                                    if manageable {
                                        if let Some(live) = &this.live {
                                            let _ = live.tx.send(Command::SelectWorkspaceScope(
                                                WorkspaceTarget::Remote(srv_id.clone()),
                                            ));
                                        }
                                        cx.notify();
                                    } else {
                                        this.open_remote_pairing_sheet(
                                            Some(prefill_url.clone()),
                                            cx,
                                        );
                                    }
                                })),
                            move || format!("workspace-item-{srv_id_sel}"),
                        ));
                    }
                }

                with_test_selector(div(), || "workspace-popover-card".to_string())
                    .w(px(size::WORKSPACE_POPOVER_W))
                    .p(px(10.))
                    .rounded(px(size::SHEET_RADIUS))
                    .bg(c(p.elevated).opacity(p.elevated_alpha))
                    .border_1()
                    .border_color(c(p.border_strong))
                    .shadow(shadow_overlay(&p))
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(div().px(px(8.)).pt(px(2.)).child(text(
                        type_scale::CAPTION,
                        p.text_tertiary,
                        "切换管理工作区",
                    )))
                    .child(local_row)
                    .child(hairline_h(&p))
                    .child(div().px(px(8.)).pt(px(2.)).child(text(
                        type_scale::CAPTION,
                        p.text_tertiary,
                        "远程服务器",
                    )))
                    .child(server_list)
                    .child(hairline_h(&p))
                    .child(with_test_selector(
                        div()
                            .id("workspace-open-remote-sheet")
                            .w_full()
                            .h(px(32.))
                            .px(px(10.))
                            .rounded(px(size::COMPACT_TRACK_RADIUS))
                            .cursor_pointer()
                            .hover(move |d| d.bg(hover_bg))
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                Icon::new(IconName::Plus)
                                    .size(px(14.))
                                    .text_color(c(p.accent_text)),
                            )
                            .child(
                                text(type_scale::SUB, p.accent_text, "连接远程服务器…")
                                    .font_weight(weight(600)),
                            )
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.open_remote_pairing_sheet(None, cx);
                            })),
                        || "workspace-open-remote-sheet".to_string(),
                    ))
                    .child(
                        div()
                            .id("workspace-manage-servers")
                            .w_full()
                            .h(px(30.))
                            .px(px(10.))
                            .rounded(px(size::COMPACT_TRACK_RADIUS))
                            .cursor_pointer()
                            .hover(move |d| d.bg(hover_bg))
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                Icon::new(IconName::Settings2)
                                    .size(px(13.5))
                                    .text_color(c(p.text_secondary)),
                            )
                            .child(text(type_scale::SUB, p.text_secondary, "管理服务器列表…"))
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.federation_menu_open = false;
                                this.goto(PageId::Settings(SettingsSection::Sync));
                                cx.notify();
                            })),
                    )
            },
        )
    }
}
