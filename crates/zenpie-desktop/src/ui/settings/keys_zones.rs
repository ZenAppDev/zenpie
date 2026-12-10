use gpui_kit::base::Disableable;
use gpui_kit::component::IconName;
use tokio::sync::mpsc::UnboundedSender;
use zenpie_api::{KeySummary, ZoneProfile};

use super::network_zone_text;
use super::sheets_keys::{open_admin_key_sheet, open_zone_profile_sheet};
use crate::session::{Command, IssuedKeyBanner};
use crate::ui::components::{
    c, mask_account, mono, mono_chip, section_heading, text, tonal_section, weight,
};
use crate::ui::motion::state_layer_hover;
use crate::ui::state::LiveMatrix;
use crate::ui::*;

impl ShellView {
    #[inline(never)]
    pub(super) fn settings_access_keys_card(
        &self,
        live: &LiveMatrix,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = self.palette();
        let tx_admin = live.tx.clone();

        let header_right = Button::new("settings-add-admin-key")
            .label("创建管理密钥")
            .outline()
            .compact()
            .on_click(cx.listener(move |_, _, window, cx| {
                open_admin_key_sheet(window, cx, tx_admin.clone());
            }))
            .into_any_element();

        let mut card = tonal_section(p)
            .p(px(20.))
            .gap(px(14.))
            .child(section_heading(
                p,
                IconName::Settings2,
                "密钥列表",
                Some(header_right),
            ));

        if let Some(issued) = &live.issued_key {
            card = card.child(self.settings_issued_key_banner(issued, cx));
        }

        card = card.child(
            div()
                .pt(px(8.))
                .border_t_1()
                .border_color(c(p.outline_variant()))
                .child(text(
                    type_scale::SUB,
                    p.text_secondary,
                    format!("AI 调用密钥（{}）", live.api_keys.len()),
                )),
        );
        if live.api_keys.is_empty() {
            card = card.child(text(
                type_scale::SUB,
                p.text_secondary,
                "尚未创建 AI 调用密钥。点击右上角「创建 AI 调用密钥」即可为 AI 工具或自定义脚本生成独立密钥。",
            ));
        } else {
            for key in &live.api_keys {
                card = card.child(self.settings_api_key_row(key, cx));
            }
        }

        let admin_count = live.admin_keys.len();
        card = card.child(
            div()
                .pt(px(12.))
                .border_t_1()
                .border_color(c(p.outline_variant()))
                .child(text(
                    type_scale::SUB,
                    p.text_secondary,
                    format!("管理密钥（{admin_count}）"),
                )),
        );
        for key in &live.admin_keys {
            card = card.child(self.settings_admin_key_row(key, admin_count <= 1, cx));
        }

        card.into_any_element()
    }

    #[inline(never)]
    fn settings_issued_key_banner(
        &self,
        issued: &IssuedKeyBanner,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = self.palette();
        let secret_copy = issued.secret.clone();
        let display_secret = mask_account(&issued.secret, self.hide_accounts());
        div()
            .p(px(14.))
            .rounded(px(10.))
            .bg(c(p.warn).opacity(if p.is_dark() { 0.14 } else { 0.08 }))
            .flex()
            .justify_between()
            .items_center()
            .gap(px(12.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(text(
                        type_scale::SUB,
                        p.warn,
                        format!(
                            "新{}已生成（{} · {}，关闭后无法再次查看完整内容）：",
                            issued.kind,
                            mask_account(&issued.label, self.hide_accounts()),
                            mask_account(&issued.id, self.hide_accounts())
                        ),
                    ))
                    .child(mono(p.text_primary, display_secret, cx)),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        Button::new("settings-copy-issued-key")
                            .label("复制密钥")
                            .icon(IconName::Copy)
                            .primary()
                            .compact()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(
                                    secret_copy.clone(),
                                ));
                                if let Some(live) = &mut this.live {
                                    live.message = Some("已复制新密钥到剪贴板".into());
                                }
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("settings-dismiss-issued-key")
                            .label("我已保存")
                            .ghost()
                            .compact()
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(live) = &mut this.live {
                                    live.issued_key = None;
                                }
                                cx.notify();
                            })),
                    ),
            )
            .into_any_element()
    }

    #[inline(never)]
    fn settings_api_key_row(&self, key: &KeySummary, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette();
        let hide = self.hide_accounts();
        let kid = key.id.clone();
        let kid_copy = key.id.clone();
        let hover_bg = state_layer_hover(p, false);
        let raw_label = if key.label.trim().is_empty() {
            key.id.as_str()
        } else {
            key.label.as_str()
        };
        let label = mask_account(raw_label, hide);
        let masked_id = mask_account(&key.id, hide);

        let mut meta_parts: Vec<String> = Vec::new();
        if let Some(agent) = &key.agent
            && !agent.trim().is_empty()
        {
            meta_parts.push(format!("绑定工具：{agent}"));
        }
        if let Some(zp) = &key.profile
            && !zp.trim().is_empty()
        {
            meta_parts.push(format!("访问规则：{zp}"));
        }
        if !key.allowed_zones.is_empty() {
            let zs: Vec<&str> = key
                .allowed_zones
                .iter()
                .map(|z| network_zone_text(*z))
                .collect();
            meta_parts.push(format!("允许范围：{}", zs.join(" / ")));
        }
        if !key.allowed_envs.is_empty() {
            meta_parts.push(format!("允许环境：{}", key.allowed_envs.join("、")));
        }

        div()
            .px(px(10.))
            .py(px(10.))
            .rounded(px(8.))
            .hover(move |d| d.bg(hover_bg))
            .flex()
            .justify_between()
            .items_center()
            .gap(px(12.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                text(type_scale::BODY, p.text_primary, label)
                                    .font_weight(weight(500)),
                            )
                            .child(mono_chip(p, masked_id, cx)),
                    )
                    .when(!meta_parts.is_empty(), |d| {
                        d.child(text(
                            type_scale::SUB,
                            p.text_secondary,
                            meta_parts.join(" · "),
                        ))
                    }),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .child(
                        Button::new(SharedString::from(format!("copy-api-key-{}", key.id)))
                            .label("复制编号")
                            .ghost()
                            .compact()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(kid_copy.clone()));
                                if let Some(live) = &mut this.live {
                                    live.message = Some("已复制密钥编号".into());
                                }
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new(SharedString::from(format!("rm-api-key-{}", key.id)))
                            .label("删除")
                            .danger()
                            .ghost()
                            .compact()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(live) = &mut this.live {
                                    let _ = live.tx.send(Command::RemoveApiKey { id: kid.clone() });
                                }
                                cx.notify();
                            })),
                    ),
            )
            .into_any_element()
    }

    #[inline(never)]
    fn settings_admin_key_row(
        &self,
        key: &KeySummary,
        is_last: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = self.palette();
        let hide = self.hide_accounts();
        let kid = key.id.clone();
        let hover_bg = state_layer_hover(p, false);
        let raw_label = if key.label.trim().is_empty() {
            key.id.as_str()
        } else {
            key.label.as_str()
        };

        div()
            .px(px(10.))
            .py(px(8.))
            .rounded(px(8.))
            .hover(move |d| d.bg(hover_bg))
            .flex()
            .justify_between()
            .items_center()
            .gap(px(12.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        text(
                            type_scale::BODY,
                            p.text_primary,
                            mask_account(raw_label, hide),
                        )
                        .font_weight(weight(500)),
                    )
                    .child(mono_chip(p, mask_account(&key.id, hide), cx)),
            )
            .child(
                Button::new(SharedString::from(format!("rm-admin-key-{}", key.id)))
                    .label(if is_last {
                        "保留最后一把"
                    } else {
                        "删除"
                    })
                    .danger()
                    .ghost()
                    .compact()
                    .disabled(is_last)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if is_last {
                            return;
                        }
                        if let Some(live) = &mut this.live {
                            let _ = live.tx.send(Command::RemoveAdminKey { id: kid.clone() });
                        }
                        cx.notify();
                    })),
            )
            .into_any_element()
    }

    #[inline(never)]
    pub(super) fn settings_zone_profiles_card(
        &self,
        live: &LiveMatrix,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = self.palette();
        let tx_add = live.tx.clone();
        let header_right = Button::new("settings-zp-add")
            .label("新增规则")
            .icon(IconName::Plus)
            .outline()
            .compact()
            .on_click(cx.listener(move |_, _, window, cx| {
                open_zone_profile_sheet(window, cx, tx_add.clone(), None);
            }))
            .into_any_element();

        let mut card = tonal_section(p)
            .p(px(20.))
            .gap(px(12.))
            .child(section_heading(
                p,
                IconName::Network,
                "访问范围规则",
                Some(header_right),
            ));

        if live.zone_profiles.is_empty() {
            card = card.child(text(
                type_scale::SUB,
                p.text_secondary,
                "创建访问范围规则后，可在创建 AI 调用密钥时绑定，防止局域网敏感项目误发送到公网服务器。",
            ));
        } else {
            for zp in &live.zone_profiles {
                card = card.child(self.settings_zone_profile_row(zp, live.tx.clone(), cx));
            }
        }

        card.into_any_element()
    }

    #[inline(never)]
    fn settings_zone_profile_row(
        &self,
        zp: &ZoneProfile,
        tx_edit: UnboundedSender<Command>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = self.palette();
        let zp_edit = zp.clone();
        let zp_id_rm = zp.id.clone();
        let zones_desc = if zp.allowed_zones.is_empty() {
            "全部网络".to_string()
        } else {
            zp.allowed_zones
                .iter()
                .map(|z| network_zone_text(*z))
                .collect::<Vec<_>>()
                .join(" / ")
        };
        let envs_desc = if zp.allowed_envs.is_empty() {
            "全部环境".to_string()
        } else {
            zp.allowed_envs.join("、")
        };

        div()
            .pt(px(10.))
            .border_t_1()
            .border_color(c(p.outline_variant()))
            .flex()
            .justify_between()
            .items_center()
            .gap(px(12.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(text(
                                type_scale::BODY,
                                p.text_primary,
                                if zp.label.trim().is_empty() {
                                    zp.id.clone()
                                } else {
                                    zp.label.clone()
                                },
                            ))
                            .child(mono_chip(p, zp.id.clone(), cx)),
                    )
                    .child(text(
                        type_scale::SUB,
                        p.text_secondary,
                        format!("允许网络范围：{zones_desc} · 允许环境：{envs_desc}"),
                    )),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        Button::new(SharedString::from(format!("settings-zp-edit-{}", zp.id)))
                            .label("编辑")
                            .ghost()
                            .compact()
                            .on_click(cx.listener(move |_, _, window, cx| {
                                open_zone_profile_sheet(
                                    window,
                                    cx,
                                    tx_edit.clone(),
                                    Some(zp_edit.clone()),
                                );
                            })),
                    )
                    .child(
                        Button::new(SharedString::from(format!("settings-zp-rm-{}", zp.id)))
                            .label("删除")
                            .danger()
                            .ghost()
                            .compact()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(live) = &mut this.live {
                                    let _ = live.tx.send(Command::RemoveZoneProfile {
                                        id: zp_id_rm.clone(),
                                    });
                                }
                                cx.notify();
                            })),
                    ),
            )
            .into_any_element()
    }
}
