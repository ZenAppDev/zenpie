//! 系统抽屉分区：远程节点（`SystemSection::Federation`）。
//!
//! 本机信息是设置行；节点是 56px 对象行，点击行在下方展开编辑表单，移除放在表单里。

use crate::tokens::px_to_rems;
use gpui_kit::component::{Icon, IconName, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    ClipboardItem, Context, InteractiveElement as _, IntoElement, ParentElement as _, SharedString,
    StatefulInteractiveElement as _, Styled, TestSupportExt as _, Window, div,
};
use zenpie_api::{AddPeerRequest, NetworkZone, PeerHealth, PeerInfo, UpdatePeerRequest};

use super::SystemDrawerView;
use super::helpers::{network_zone_from_id, network_zone_id, rem_px};
use crate::theme::{ZpTextStyled as _, zp_fonts, zp_tokens};
use crate::ui::components::{
    OverflowTooltipText, SectionLabel, SegmentItem, SegmentedUnderline, SettingRow, StatusTone,
    ZpButton, ZpInput,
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

        let local_group = v_flex()
            .w_full()
            .child(SectionLabel::new("本机"))
            .child(
                SettingRow::new("system-local-node-id", "节点标识")
                    .status(local_id, StatusTone::Neutral)
                    .mono(),
            )
            .child(
                SettingRow::new("system-local-node-zone", "网络范围")
                    .status(local_zone, StatusTone::Neutral),
            )
            .child(
                SettingRow::new("system-local-node-addr", "网关地址")
                    .status(inference_addr, StatusTone::Neutral)
                    .mono(),
            );

        // 一次性签发密钥横幅：明文只显示一次，必须能复制。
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
                .border_t_1()
                .border_b_1()
                .border_color(c.warn_line)
                .gap(tokens.spacing.sm)
                .child(
                    div()
                        .text_color(c.warn_fg)
                        .zp_text(tokens.typography.name, &fonts)
                        .child(format!("新{kind_text}只显示这一次")),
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
                        .items_center()
                        .gap(tokens.spacing.xs)
                        .child(
                            OverflowTooltipText::new("system-issued-key-label", banner.label)
                                .role(tokens.typography.label)
                                .color(c.ink_3)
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
                        })
                        .child(
                            ZpButton::new("system-issued-key-dismiss")
                                .ghost()
                                .small()
                                .label("关闭")
                                .on_click(move |_, _, cx| {
                                    store_dismiss.update(cx, |s, cx| {
                                        s.dismiss_issued_key_banner(cx);
                                    });
                                }),
                        )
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
                                        s.notify_system_toast("已复制密钥", StatusTone::Live, cx);
                                    });
                                }),
                        ),
                )
        });

        // 接入：配对码是主路径，手动填写是备用路径，两者在同一行。
        let manual_open = self.peer_form_open && self.peer_editing_id.is_none();
        let intake_bar = self.inputs.as_ref().map(|inputs| {
            let pairing_non_empty = !inputs.peer_pairing_uri.read(cx).value().trim().is_empty();
            h_flex()
                .id("system-peer-pairing-bar")
                .w_full()
                .px(tokens.spacing.xl)
                .py(tokens.spacing.sm)
                .items_center()
                .gap(tokens.spacing.sm)
                .child(div().flex_1().min_w_0().child(ZpInput::new(
                    "system-peer-pairing-input",
                    &inputs.peer_pairing_uri,
                )))
                .child(
                    ZpButton::new("system-peer-pairing-submit")
                        .small()
                        .disabled(!pairing_non_empty)
                        .label("配对")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.submit_pairing_uri(window, cx);
                        })),
                )
                .child(
                    ZpButton::new("system-peer-add-toggle")
                        .ghost()
                        .small()
                        .fixed_width(rem_px(window, 76.0))
                        .label(if manual_open {
                            "收起"
                        } else {
                            "手动添加"
                        })
                        .on_click(cx.listener(|this, _, window, cx| {
                            if this.peer_form_open && this.peer_editing_id.is_none() {
                                this.peer_form_open = false;
                                cx.notify();
                            } else {
                                this.open_add_peer_form(window, cx);
                            }
                        })),
                )
        });

        let peer_form =
            |editing: Option<&str>, cx: &mut Context<Self>| {
                let inputs = self.inputs.as_ref()?;
                let zone_items = vec![
                    SegmentItem::new("local", "本机"),
                    SegmentItem::new("intranet", "内网"),
                    SegmentItem::new("external", "远端"),
                ];
                let field = |id: &'static str,
                         label: &'static str,
                         state: &gpui_kit::Entity<gpui_kit::component::input::InputState>| {
                SettingRow::new(SharedString::from(format!("{id}-row")), label)
                    .control(div().w(rem_px(window, 260.0)).child(ZpInput::new(id, state)))
            };
                let remove_button = editing.map(|peer_id| {
                    let danger = DangerAction::RemovePeer {
                        id: peer_id.to_string(),
                    };
                    let armed = self.store.read(cx).model().is_danger_armed(&danger);
                    let store_remove = self.store.clone();
                    ZpButton::new(SharedString::from(format!("system-peer-remove-{peer_id}")))
                        .when(armed, |b| b.danger().confirm_pending(true))
                        .when(!armed, ZpButton::ghost)
                        .small()
                        .fixed_width(rem_px(window, 112.0))
                        .label(if armed {
                            danger.confirm_label()
                        } else {
                            "移除节点"
                        })
                        .on_click(move |_, _, cx| {
                            store_remove.update(cx, |s, cx| {
                                s.trigger_danger_action(danger.clone(), cx);
                            });
                        })
                });
                Some(
                    v_flex()
                        .id("system-peer-form")
                        .test_support()
                        .w_full()
                        .py(tokens.spacing.sm)
                        .bg(c.bench)
                        .border_t_1()
                        .border_b_1()
                        .border_color(c.line)
                        .child(field("system-peer-name-input", "名称", &inputs.peer_name))
                        .child(field("system-peer-url-input", "推理地址", &inputs.peer_url))
                        .child(field(
                            "system-peer-admin-url-input",
                            "管理地址",
                            &inputs.peer_admin_url,
                        ))
                        .child(field(
                            "system-peer-key-input",
                            "访问密钥",
                            &inputs.peer_api_key,
                        ))
                        .child(
                            SettingRow::new("system-peer-zone-row", "网络范围").control(
                                SegmentedUnderline::new(
                                    "system-peer-zone-select",
                                    zone_items,
                                    network_zone_id(self.peer_zone),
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
                                .px(tokens.spacing.xl)
                                .pt(tokens.spacing.sm)
                                .items_center()
                                .gap(tokens.spacing.xs)
                                .when_some(remove_button, |this, b| this.child(b))
                                .child(div().flex_1())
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
                                        .label(if editing.is_some() {
                                            "保存修改"
                                        } else {
                                            "添加节点"
                                        })
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.submit_peer_form(window, cx);
                                        })),
                                ),
                        ),
                )
            };

        let mut peers_group = v_flex()
            .w_full()
            .child(SectionLabel::new(format!("远程节点 {}", peers.len())))
            .when_some(intake_bar, |this, el| this.child(el));
        if manual_open && let Some(form) = peer_form(None, cx) {
            peers_group = peers_group.child(form);
        }

        for peer in peers {
            let peer_id = peer.id.clone();
            let editing_this =
                self.peer_form_open && self.peer_editing_id.as_deref() == Some(peer_id.as_str());
            let (status_text, status_color) = match peer.health {
                PeerHealth::Online => (
                    peer.latency_ms
                        .map_or_else(|| "在线".to_string(), |ms| format!("{ms}ms")),
                    c.ink_2,
                ),
                PeerHealth::Degraded => ("降级".to_string(), c.warn_fg),
                PeerHealth::Unreachable | _ => ("不可达".to_string(), c.err_fg),
            };
            let store_probe = self.store.clone();
            let id_probe = peer_id.clone();
            let peer_probing = self
                .store
                .read(cx)
                .model()
                .is_probing(&format!("peer:{peer_id}"));
            let peer_for_edit = peer.clone();

            peers_group = peers_group.child(
                h_flex()
                    .id(SharedString::from(format!("system-peer-row-{peer_id}")))
                    .test_support()
                    .w_full()
                    .h(tokens.height.list_row)
                    .px(tokens.spacing.xl)
                    .when(editing_this, |el| el.bg(c.bench))
                    .border_t_1()
                    .border_color(c.line)
                    .items_center()
                    .gap(tokens.spacing.md)
                    .when(!editing_this, |el| {
                        el.hover(move |s| s.bg(c.hover_on(c.slab)))
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if this.peer_editing_id.as_deref() == Some(peer_for_edit.id.as_str()) {
                            this.peer_form_open = false;
                            this.peer_editing_id = None;
                            cx.notify();
                        } else {
                            this.open_edit_peer_form(&peer_for_edit, window, cx);
                        }
                    }))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap(tokens.spacing.xxs)
                            .child(
                                OverflowTooltipText::new(
                                    SharedString::from(format!("system-peer-name-{peer_id}")),
                                    if peer.name.is_empty() {
                                        peer_id.clone()
                                    } else {
                                        peer.name.clone()
                                    },
                                )
                                .role(tokens.typography.name)
                                .color(c.ink)
                                .w_full(),
                            )
                            .child(
                                OverflowTooltipText::new(
                                    SharedString::from(format!("system-peer-url-{peer_id}")),
                                    peer.inference_url.clone(),
                                )
                                .role(tokens.typography.mono)
                                .color(c.ink_3)
                                .w_full(),
                            ),
                    )
                    .child(
                        div()
                            .w(rem_px(window, 56.0))
                            .flex()
                            .justify_end()
                            .whitespace_nowrap()
                            .text_color(status_color)
                            .zp_text(tokens.typography.label, &fonts)
                            .zp_tabular_nums()
                            .child(status_text),
                    )
                    .child(
                        ZpButton::new(SharedString::from(format!("system-peer-probe-{peer_id}")))
                            .small()
                            .label(if peer_probing {
                                "测试中…"
                            } else {
                                "测试连通"
                            })
                            .disabled(peer_probing)
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                store_probe.update(cx, |s, cx| {
                                    s.probe_peer_flow(id_probe.clone(), cx);
                                });
                            }),
                    )
                    // 行尾箭头表明这一行可以展开编辑，展开后朝下。
                    .child(
                        Icon::new(if editing_this {
                            IconName::ChevronDown
                        } else {
                            IconName::ChevronRight
                        })
                        .size(px_to_rems(13.0))
                        .text_color(c.ink_3),
                    ),
            );
            if editing_this && let Some(form) = peer_form(Some(peer_id.as_str()), cx) {
                peers_group = peers_group.child(form);
            }
        }

        let keys_section = self.render_federation_keys_section(window, cx);
        let zones_section = self.render_federation_zones_section(window, cx);

        v_flex()
            .id("system-section-federation")
            .w_full()
            .child(local_group)
            .when_some(issued_banner_el, |this, el| this.child(el))
            .child(peers_group)
            .child(keys_section)
            .child(zones_section)
    }
}
