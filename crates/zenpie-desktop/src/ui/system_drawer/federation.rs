//! 系统抽屉分区 1：远程节点（`SystemSection::Federation`）本机信息、签发横幅与节点清单。

use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    ClipboardItem, Context, InteractiveElement as _, IntoElement, ParentElement as _, SharedString,
    Styled, TestSupportExt as _, Window, div,
};
use zenpie_api::{AddPeerRequest, NetworkZone, PeerHealth, PeerInfo, UpdatePeerRequest};

use super::SystemDrawerView;
use super::helpers::{
    field_label, kv_row, network_zone_from_id, network_zone_id, rem_px, section_heading,
};
use crate::theme::{ZpTextStyled as _, zp_fonts, zp_tokens};
use crate::ui::components::{
    OverflowTooltipText, SegmentItem, SegmentedUnderline, StatusTone, ZpButton, ZpInput,
};
use crate::ui::state::DangerAction;

impl SystemDrawerView {
    pub(super) fn open_add_peer_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.peer_form_open = true;
        self.peer_editing_id = None;
        self.peer_zone = NetworkZone::External;
        if let Some(inputs) = self.inputs.as_ref() {
            let n = inputs.peer_name.clone();
            let u = inputs.peer_url.clone();
            let a = inputs.peer_admin_url.clone();
            let k = inputs.peer_api_key.clone();
            n.update(cx, |s, cx| s.set_value("", window, cx));
            u.update(cx, |s, cx| s.set_value("", window, cx));
            a.update(cx, |s, cx| s.set_value("", window, cx));
            k.update(cx, |s, cx| s.set_value("", window, cx));
        }
        cx.notify();
    }

    fn open_edit_peer_form(
        &mut self,
        peer: &PeerInfo,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.peer_form_open = true;
        self.peer_editing_id = Some(peer.id.clone());
        self.peer_zone = peer.zone;
        if let Some(inputs) = self.inputs.as_ref() {
            let n = inputs.peer_name.clone();
            let u = inputs.peer_url.clone();
            let a = inputs.peer_admin_url.clone();
            let k = inputs.peer_api_key.clone();
            n.update(cx, |s, cx| s.set_value(peer.name.clone(), window, cx));
            u.update(cx, |s, cx| {
                s.set_value(peer.inference_url.clone(), window, cx)
            });
            a.update(cx, |s, cx| {
                s.set_value(peer.admin_url.clone().unwrap_or_default(), window, cx)
            });
            k.update(cx, |s, cx| s.set_value("", window, cx));
        }
        cx.notify();
    }

    pub(super) fn submit_pairing_uri(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(uri_input) = self.inputs.as_ref().map(|i| i.peer_pairing_uri.clone()) else {
            return;
        };
        let raw = uri_input.read(cx).value().trim().to_string();
        if raw.is_empty() {
            return;
        }
        if self
            .store
            .update(cx, |s, cx| s.pair_remote_uri_flow(raw, cx))
            .is_ok()
        {
            uri_input.update(cx, |s, cx| s.set_value("", window, cx));
            self.peer_form_open = false;
            self.peer_editing_id = None;
        }
        cx.notify();
    }

    pub(super) fn submit_peer_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(inputs) = self.inputs.as_ref() else {
            return;
        };
        let url_raw = inputs.peer_url.read(cx).value().trim().to_string();
        if self.peer_editing_id.is_none()
            && crate::federation::uri::looks_like_pairing_uri(&url_raw)
        {
            let res = self
                .store
                .update(cx, |s, cx| s.pair_remote_uri_flow(url_raw, cx));
            if res.is_ok() {
                self.peer_form_open = false;
                if let Some(inputs) = self.inputs.as_ref() {
                    let u = inputs.peer_url.clone();
                    let k = inputs.peer_api_key.clone();
                    u.update(cx, |s, cx| s.set_value("", window, cx));
                    k.update(cx, |s, cx| s.set_value("", window, cx));
                }
            }
            cx.notify();
            return;
        }
        let name = inputs.peer_name.read(cx).value().trim().to_string();
        let url = url_raw;
        let admin_url = inputs.peer_admin_url.read(cx).value().trim().to_string();
        let api_key = inputs.peer_api_key.read(cx).value().trim().to_string();
        let zone = self.peer_zone;

        let res = if let Some(editing_id) = self.peer_editing_id.clone() {
            let req = UpdatePeerRequest {
                name: if name.is_empty() { None } else { Some(name) },
                zone: Some(zone),
                inference_url: Some(url),
                admin_url: Some(admin_url),
                api_key: if api_key.is_empty() {
                    None
                } else {
                    Some(api_key)
                },
                ..UpdatePeerRequest::default()
            };
            self.store
                .update(cx, |s, cx| s.update_peer_flow(editing_id, req, cx))
        } else {
            let req = AddPeerRequest {
                id: String::new(),
                name,
                zone: Some(zone),
                inference_url: url,
                admin_url: if admin_url.is_empty() {
                    None
                } else {
                    Some(admin_url)
                },
                api_key,
                enabled: true,
                ..AddPeerRequest::default()
            };
            self.store.update(cx, |s, cx| s.add_peer_flow(req, cx))
        };

        if res.is_ok() {
            self.peer_form_open = false;
            self.peer_editing_id = None;
            if let Some(inputs) = self.inputs.as_ref() {
                let k = inputs.peer_api_key.clone();
                k.update(cx, |s, cx| s.set_value("", window, cx));
            }
        }
        cx.notify();
    }

    pub(super) fn render_federation_section(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);

        let (gw, peers, issued_banner) = {
            let model = self.store.read(cx).model();
            (
                model.gateway_status().cloned(),
                model.peers().to_vec(),
                model.issued_key_banner().cloned(),
            )
        };

        let (local_id, local_zone, inference_addr) = match gw {
            Some(status) => (
                status.instance_id,
                status.zone.label().to_string(),
                status.inference_addr,
            ),
            None => (
                "local".to_string(),
                NetworkZone::Local.label().to_string(),
                "127.0.0.1:3625".to_string(),
            ),
        };

        // 1. 本机节点信息
        let local_section = v_flex()
            .w_full()
            .px(tokens.spacing.xl)
            .py(tokens.spacing.lg)
            .border_b_1()
            .border_color(c.line)
            .gap(tokens.spacing.sm)
            .child(section_heading("本机节点", cx))
            .child(kv_row("节点标识", local_id, true, cx))
            .child(kv_row("安全域", local_zone, false, cx))
            .child(kv_row("网关地址", inference_addr, true, cx));

        // 2. 一次性签发密钥横幅（明文仅显示一次，提供显式复制与关闭）
        let issued_banner_el = issued_banner.map(|banner| {
            let kind_text = if banner.kind == "admin_key" {
                "管理密钥"
            } else {
                "推理密钥"
            };
            let banner_id = (!banner.id.trim().is_empty()).then_some(banner.id);
            let secret_copy = banner.secret.clone();
            let store_copy = self.store.clone();
            let store_dismiss = self.store.clone();
            v_flex()
                .id("system-issued-key-banner")
                .test_support()
                .w_full()
                .px(tokens.spacing.xl)
                .py(tokens.spacing.md)
                .bg(c.warn_soft)
                .border_b_1()
                .border_color(c.warn_line)
                .gap(tokens.spacing.xs)
                .child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .justify_between()
                        .gap(tokens.spacing.sm)
                        .child(
                            div()
                                .text_color(c.warn_fg)
                                .zp_text(tokens.typography.name, &fonts)
                                .child(format!("新签发{kind_text}（仅展示一次）")),
                        )
                        .child(
                            h_flex()
                                .min_w_0()
                                .items_center()
                                .gap(tokens.spacing.xs)
                                .child(
                                    OverflowTooltipText::new(
                                        "system-issued-key-label",
                                        banner.label,
                                    )
                                    .role(tokens.typography.label)
                                    .color(c.ink_2)
                                    .flex_1(),
                                )
                                .when_some(banner_id, |this, id| {
                                    this.child(
                                        div()
                                            .flex_shrink_0()
                                            .text_color(c.ink_3)
                                            .zp_text(tokens.typography.mono, &fonts)
                                            .child(id),
                                    )
                                }),
                        ),
                )
                .child(
                    OverflowTooltipText::new("system-issued-key-secret", banner.secret)
                        .role(tokens.typography.mono)
                        .color(c.ink)
                        .w_full(),
                )
                .child(
                    h_flex()
                        .w_full()
                        .justify_end()
                        .gap(tokens.spacing.xs)
                        .child(
                            ZpButton::new("system-issued-key-copy")
                                .primary()
                                .small()
                                .label("复制密钥")
                                .on_click(move |_, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                        secret_copy.clone(),
                                    ));
                                    store_copy.update(cx, |s, cx| {
                                        s.notify_system_toast(
                                            "已复制密钥至剪贴板",
                                            StatusTone::Live,
                                            cx,
                                        );
                                    });
                                }),
                        )
                        .child(
                            ZpButton::new("system-issued-key-dismiss")
                                .ghost()
                                .small()
                                .label("关闭提示")
                                .on_click(move |_, _, cx| {
                                    store_dismiss.update(cx, |s, cx| {
                                        s.dismiss_issued_key_banner(cx);
                                    });
                                }),
                        ),
                )
        });

        // 3. 远程节点清单 + 添加/编辑表单
        let mut peers_section = v_flex().w_full().border_b_1().border_color(c.line).child(
            h_flex()
                .w_full()
                .px(tokens.spacing.xl)
                .pt(tokens.spacing.lg)
                .pb(tokens.spacing.sm)
                .items_center()
                .justify_between()
                .gap(tokens.spacing.sm)
                .child(
                    h_flex()
                        .items_baseline()
                        .gap(tokens.spacing.xs)
                        .child(section_heading("远程节点", cx))
                        .child(
                            div()
                                .whitespace_nowrap()
                                .text_color(c.ink_3)
                                .zp_text(tokens.typography.label, &fonts)
                                .zp_tabular_nums()
                                .child(peers.len().to_string()),
                        ),
                )
                .child(
                    ZpButton::new("system-peer-add-toggle")
                        .small()
                        .fixed_width(rem_px(window, 104.0))
                        .label(if self.peer_form_open && self.peer_editing_id.is_none() {
                            "收起表单"
                        } else {
                            "添加远程节点"
                        })
                        .on_click(cx.listener(|this, _, window, cx| {
                            if this.peer_form_open && this.peer_editing_id.is_none() {
                                this.peer_form_open = false;
                                cx.notify();
                            } else {
                                this.open_add_peer_form(window, cx);
                            }
                        })),
                ),
        );

        if let Some(inputs) = self.inputs.as_ref() {
            let pairing_non_empty = !inputs.peer_pairing_uri.read(cx).value().trim().is_empty();
            peers_section = peers_section.child(
                h_flex()
                    .id("system-peer-pairing-bar")
                    .w_full()
                    .px(tokens.spacing.xl)
                    .pb(tokens.spacing.md)
                    .items_center()
                    .gap(tokens.spacing.sm)
                    .child(div().flex_1().min_w_0().child(ZpInput::new(
                        "system-peer-pairing-input",
                        &inputs.peer_pairing_uri,
                    )))
                    .child(
                        ZpButton::new("system-peer-pairing-submit")
                            .small()
                            .fixed_width(rem_px(window, 76.0))
                            .disabled(!pairing_non_empty)
                            .label("一键配对")
                            .tooltip("粘贴 docker logs 或 zenpie key pair 生成的配对串直连转发")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.submit_pairing_uri(window, cx);
                            })),
                    ),
            );
        }

        if self.peer_form_open
            && let Some(inputs) = self.inputs.as_ref()
        {
            let zone_id_str = network_zone_id(self.peer_zone);
            let zone_items = vec![
                SegmentItem::new("local", "本机"),
                SegmentItem::new("intranet", "内网"),
                SegmentItem::new("external", "远端"),
            ];
            let submit_label = if self.peer_editing_id.is_some() {
                "保存节点修改"
            } else {
                "保存远程节点"
            };
            peers_section = peers_section.child(
                v_flex()
                    .id("system-peer-form")
                    .test_support()
                    .w_full()
                    .px(tokens.spacing.xl)
                    .py(tokens.spacing.md)
                    .bg(c.bench)
                    .border_t_1()
                    .border_color(c.line)
                    .gap(tokens.spacing.sm)
                    .child(
                        v_flex()
                            .w_full()
                            .gap(tokens.spacing.xs)
                            .child(field_label("节点名称", cx))
                            .child(ZpInput::new("system-peer-name-input", &inputs.peer_name)),
                    )
                    .child(
                        v_flex()
                            .w_full()
                            .gap(tokens.spacing.xs)
                            .child(field_label("推理端点 URL", cx))
                            .child(ZpInput::new("system-peer-url-input", &inputs.peer_url)),
                    )
                    .child(
                        v_flex()
                            .w_full()
                            .gap(tokens.spacing.xs)
                            .child(field_label("管理端点 URL（可选）", cx))
                            .child(ZpInput::new(
                                "system-peer-admin-url-input",
                                &inputs.peer_admin_url,
                            )),
                    )
                    .child(
                        v_flex()
                            .w_full()
                            .gap(tokens.spacing.xs)
                            .child(field_label("访问密钥（推理 / 管理密钥）", cx))
                            .child(ZpInput::new("system-peer-key-input", &inputs.peer_api_key)),
                    )
                    .child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .justify_between()
                            .gap(tokens.spacing.sm)
                            .child(field_label("安全域", cx))
                            .child(
                                SegmentedUnderline::new(
                                    "system-peer-zone-select",
                                    zone_items,
                                    zone_id_str,
                                )
                                .on_select(cx.listener(
                                    |this, id: &SharedString, _, cx| {
                                        this.peer_zone = network_zone_from_id(id.as_ref());
                                        cx.notify();
                                    },
                                )),
                            ),
                    )
                    .child(
                        h_flex()
                            .w_full()
                            .justify_end()
                            .gap(tokens.spacing.xs)
                            .child(
                                ZpButton::new("system-peer-form-cancel")
                                    .ghost()
                                    .small()
                                    .label("取消")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.peer_form_open = false;
                                        this.peer_editing_id = None;
                                        cx.notify();
                                    })),
                            )
                            .child(
                                ZpButton::new("system-peer-form-submit")
                                    .primary()
                                    .small()
                                    .label(submit_label)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.submit_peer_form(window, cx);
                                    })),
                            ),
                    ),
            );
        }

        if peers.is_empty() {
            peers_section = peers_section.child(
                div()
                    .px(tokens.spacing.xl)
                    .pb(tokens.spacing.lg)
                    .text_color(c.ink_3)
                    .zp_text(tokens.typography.body, &fonts)
                    .child("尚未添加远程节点"),
            );
        } else {
            let mut list = v_flex().w_full();
            for peer in peers {
                let peer_clone = peer.clone();
                let peer_id = peer.id.clone();
                let (health_label, health_fg, dot_color) = match peer.health {
                    PeerHealth::Online => ("在线", c.ink_2, None),
                    PeerHealth::Degraded => ("降级", c.warn_fg, Some(c.warn)),
                    PeerHealth::Unreachable | _ => ("不可达", c.err_fg, Some(c.err)),
                };
                let danger = DangerAction::RemovePeer {
                    id: peer_id.clone(),
                };
                let armed = self.store.read(cx).model().is_danger_armed(&danger);
                let remove_label = if armed {
                    danger.confirm_label()
                } else {
                    "移除节点"
                };

                let store_probe = self.store.clone();
                let id_probe = peer_id.clone();
                let store_remove = self.store.clone();

                let latency_str = peer
                    .latency_ms
                    .map(|ms| format!("{ms}ms"))
                    .unwrap_or_else(|| "—".to_string());

                list = list.child(
                    v_flex()
                        .id(SharedString::from(format!("system-peer-row-{peer_id}")))
                        .w_full()
                        .px(tokens.spacing.xl)
                        .py(tokens.spacing.sm)
                        .border_t_1()
                        .border_color(c.line)
                        .gap(tokens.spacing.xs)
                        .child(
                            h_flex()
                                .w_full()
                                .items_center()
                                .justify_between()
                                .gap(tokens.spacing.sm)
                                .child(
                                    v_flex()
                                        .flex_1()
                                        .min_w_0()
                                        .gap(tokens.spacing.xxs)
                                        .child(
                                            OverflowTooltipText::new(
                                                SharedString::from(format!(
                                                    "system-peer-name-{peer_id}"
                                                )),
                                                if peer.name.is_empty() {
                                                    peer_id.clone()
                                                } else {
                                                    peer.name
                                                },
                                            )
                                            .role(tokens.typography.name)
                                            .color(c.ink)
                                            .w_full(),
                                        )
                                        .child(
                                            h_flex()
                                                .min_w_0()
                                                .items_baseline()
                                                .gap(tokens.spacing.sm)
                                                .child(
                                                    div()
                                                        .flex_shrink_0()
                                                        .whitespace_nowrap()
                                                        .text_color(c.ink_3)
                                                        .zp_text(tokens.typography.label, &fonts)
                                                        .child(peer.zone.label()),
                                                )
                                                .child(
                                                    div()
                                                        .flex_shrink_0()
                                                        .whitespace_nowrap()
                                                        .text_color(c.ink_3)
                                                        .zp_text(tokens.typography.mono, &fonts)
                                                        .zp_tabular_nums()
                                                        .child(latency_str),
                                                )
                                                .child(
                                                    OverflowTooltipText::new(
                                                        SharedString::from(format!(
                                                            "system-peer-url-{peer_id}"
                                                        )),
                                                        peer.inference_url,
                                                    )
                                                    .role(tokens.typography.mono)
                                                    .color(c.ink_3)
                                                    .flex_1(),
                                                ),
                                        ),
                                )
                                .child(
                                    h_flex()
                                        .flex_shrink_0()
                                        .items_center()
                                        .gap(tokens.spacing.xs)
                                        .child(
                                            div()
                                                .size(tokens.layout.status_dot_size)
                                                .rounded(tokens.radius.full)
                                                .flex_shrink_0()
                                                .when_some(dot_color, |this, dc| this.bg(dc))
                                                .opacity(if dot_color.is_some() {
                                                    1.0
                                                } else {
                                                    0.0
                                                }),
                                        )
                                        .child(
                                            div()
                                                .whitespace_nowrap()
                                                .text_color(health_fg)
                                                .zp_text(tokens.typography.label, &fonts)
                                                .child(health_label),
                                        ),
                                ),
                        )
                        .child(
                            h_flex()
                                .w_full()
                                .items_center()
                                .justify_between()
                                .gap(tokens.spacing.sm)
                                .child(
                                    h_flex()
                                        .items_center()
                                        .gap(tokens.spacing.md)
                                        .child(
                                            div()
                                                .whitespace_nowrap()
                                                .text_color(c.ink_3)
                                                .zp_text(tokens.typography.label, &fonts)
                                                .zp_tabular_nums()
                                                .child(format!("模型 {}", peer.model_count)),
                                        )
                                        .child(
                                            div()
                                                .whitespace_nowrap()
                                                .text_color(c.ink_3)
                                                .zp_text(tokens.typography.label, &fonts)
                                                .zp_tabular_nums()
                                                .child(format!("MCP {}", peer.mcp_tool_count)),
                                        ),
                                )
                                .child(
                                    h_flex()
                                        .items_center()
                                        .gap(tokens.spacing.xs)
                                        .child(
                                            ZpButton::new(SharedString::from(format!(
                                                "system-peer-edit-{peer_id}"
                                            )))
                                            .ghost()
                                            .small()
                                            .label("编辑")
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                this.open_edit_peer_form(&peer_clone, window, cx);
                                            })),
                                        )
                                        .child(
                                            ZpButton::new(SharedString::from(format!(
                                                "system-peer-probe-{peer_id}"
                                            )))
                                            .small()
                                            .label("测试连通")
                                            .on_click(move |_, _, cx| {
                                                store_probe.update(cx, |s, cx| {
                                                    s.probe_peer_flow(id_probe.clone(), cx);
                                                });
                                            }),
                                        )
                                        .child(
                                            ZpButton::new(SharedString::from(format!(
                                                "system-peer-remove-{peer_id}"
                                            )))
                                            .when(armed, |b| b.danger().confirm_pending(true))
                                            .when(!armed, ZpButton::ghost)
                                            .small()
                                            .fixed_width(rem_px(window, 112.0))
                                            .label(remove_label)
                                            .on_click(move |_, _, cx| {
                                                store_remove.update(cx, |s, cx| {
                                                    s.trigger_danger_action(danger.clone(), cx);
                                                });
                                            }),
                                        ),
                                ),
                        ),
                );
            }
            peers_section = peers_section.child(list);
        }

        let keys_section = self.render_federation_keys_section(window, cx);
        let zones_section = self.render_federation_zones_section(window, cx);

        v_flex()
            .id("system-section-federation")
            .w_full()
            .child(local_section)
            .when_some(issued_banner_el, |this, el| this.child(el))
            .child(peers_section)
            .child(keys_section)
            .child(zones_section)
    }
}
