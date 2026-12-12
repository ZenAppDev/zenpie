//! 系统抽屉分区 1 子模块：本机推理/管理密钥与安全域策略管理。

use gpui_kit::component::{Icon, IconName, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    Context, InteractiveElement as _, IntoElement, ParentElement as _, SharedString,
    StatefulInteractiveElement as _, Styled, TestSupportExt as _, Window, div,
};
use zenpie_api::{NetworkZone, NewKeyRequest, ZoneProfile};

use super::SystemDrawerView;
use super::helpers::{field_label, rem_px};
use crate::theme::{ZpTextStyled as _, zp_fonts, zp_tokens};
use crate::tokens::px_to_rems;
use crate::ui::components::{OverflowTooltipText, ZpButton, ZpCheckbox, ZpInput};
use crate::ui::state::DangerAction;

impl SystemDrawerView {
    pub(super) fn open_add_zone_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.federation_zones_expanded = true;
        self.zone_form_open = true;
        self.zone_editing_id = None;
        self.zone_allow_local = true;
        self.zone_allow_intranet = true;
        self.zone_allow_external = false;
        if let Some(inputs) = self.inputs.as_ref() {
            let id_in = inputs.zone_id.clone();
            let lbl_in = inputs.zone_label.clone();
            let env_in = inputs.zone_envs.clone();
            id_in.update(cx, |s, cx| s.set_value("", window, cx));
            lbl_in.update(cx, |s, cx| s.set_value("", window, cx));
            env_in.update(cx, |s, cx| s.set_value("", window, cx));
        }
        cx.notify();
    }

    fn open_edit_zone_form(
        &mut self,
        zone: &ZoneProfile,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.federation_zones_expanded = true;
        self.zone_form_open = true;
        self.zone_editing_id = Some(zone.id.clone());
        self.zone_allow_local = zone.allowed_zones.contains(&NetworkZone::Local);
        self.zone_allow_intranet = zone.allowed_zones.contains(&NetworkZone::Intranet);
        self.zone_allow_external = zone.allowed_zones.contains(&NetworkZone::External);
        if let Some(inputs) = self.inputs.as_ref() {
            let id_in = inputs.zone_id.clone();
            let lbl_in = inputs.zone_label.clone();
            let env_in = inputs.zone_envs.clone();
            id_in.update(cx, |s, cx| s.set_value(zone.id.clone(), window, cx));
            lbl_in.update(cx, |s, cx| s.set_value(zone.label.clone(), window, cx));
            env_in.update(cx, |s, cx| {
                s.set_value(zone.allowed_envs.join(", "), window, cx)
            });
        }
        cx.notify();
    }

    pub(super) fn submit_zone_form(&mut self, cx: &mut Context<Self>) {
        let Some(inputs) = self.inputs.as_ref() else {
            return;
        };
        let is_edit = self.zone_editing_id.is_some();
        let id = self
            .zone_editing_id
            .clone()
            .unwrap_or_else(|| inputs.zone_id.read(cx).value().trim().to_string());
        let label = inputs.zone_label.read(cx).value().trim().to_string();
        let envs_raw = inputs.zone_envs.read(cx).value().to_string();
        let allowed_envs: Vec<String> = envs_raw
            .split([',', '，'])
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        let mut allowed_zones = Vec::new();
        if self.zone_allow_local {
            allowed_zones.push(NetworkZone::Local);
        }
        if self.zone_allow_intranet {
            allowed_zones.push(NetworkZone::Intranet);
        }
        if self.zone_allow_external {
            allowed_zones.push(NetworkZone::External);
        }

        let res = self.store.update(cx, |s, cx| {
            s.save_zone_profile_flow(
                is_edit,
                ZoneProfile {
                    id,
                    label,
                    allowed_zones,
                    allowed_envs,
                },
                cx,
            )
        });
        if res.is_ok() {
            self.zone_form_open = false;
            self.zone_editing_id = None;
        }
        cx.notify();
    }

    pub(super) fn render_federation_keys_section(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let (api_keys, admin_keys) = {
            let model = self.store.read(cx).model();
            (model.api_keys().to_vec(), model.admin_keys().to_vec())
        };

        // 4. 本机推理 API Key 与管理 Admin Key（默认折叠渐进披露）
        let total_keys = api_keys.len() + admin_keys.len();
        let mut keys_section = v_flex().w_full().border_b_1().border_color(c.line).child(
            h_flex()
                .id("system-federation-keys-toggle")
                .test_support()
                .w_full()
                .h(tokens.height.dense_row)
                .px(tokens.spacing.xl)
                .items_center()
                .justify_between()
                .gap(tokens.spacing.sm)
                .hover(move |s| s.bg(c.hover_on(c.slab)))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.federation_keys_expanded = !this.federation_keys_expanded;
                    cx.notify();
                }))
                .child(
                    h_flex()
                        .items_center()
                        .gap(tokens.spacing.xs)
                        .child(
                            Icon::new(if self.federation_keys_expanded {
                                IconName::ChevronDown
                            } else {
                                IconName::ChevronRight
                            })
                            .size(px_to_rems(13.0))
                            .text_color(c.ink_3),
                        )
                        .child(
                            div()
                                .text_color(c.ink)
                                .zp_text(tokens.typography.body, &fonts)
                                .child("访问密钥"),
                        ),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .whitespace_nowrap()
                        .text_color(c.ink_3)
                        .zp_text(tokens.typography.label, &fonts)
                        .zp_tabular_nums()
                        .child(total_keys.to_string()),
                ),
        );

        if self.federation_keys_expanded {
            if let Some(inputs) = self.inputs.as_ref() {
                keys_section = keys_section
                    .child(
                        h_flex()
                            .w_full()
                            .px(tokens.spacing.xl)
                            .pt(tokens.spacing.xs)
                            .pb(tokens.spacing.sm)
                            .items_center()
                            .gap(tokens.spacing.xs)
                            .child(div().flex_1().min_w_0().child(ZpInput::new(
                                "system-create-api-key-input",
                                &inputs.api_key_label,
                            )))
                            .child(
                                ZpButton::new("system-create-api-key-btn")
                                    .small()
                                    .fixed_width(rem_px(window, 92.0))
                                    .label("创建推理密钥")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        let Some(inp) = this.inputs.as_ref() else {
                                            return;
                                        };
                                        let label = inp.api_key_label.read(cx).value().to_string();
                                        let ok = this
                                            .store
                                            .update(cx, |s, cx| {
                                                s.create_api_key_flow(
                                                    NewKeyRequest {
                                                        label,
                                                        ..NewKeyRequest::default()
                                                    },
                                                    cx,
                                                )
                                            })
                                            .is_ok();
                                        if ok {
                                            let st = inp.api_key_label.clone();
                                            st.update(cx, |i, cx| i.set_value("", window, cx));
                                        }
                                    })),
                            ),
                    )
                    .child(
                        h_flex()
                            .w_full()
                            .px(tokens.spacing.xl)
                            .pb(tokens.spacing.md)
                            .items_center()
                            .gap(tokens.spacing.xs)
                            .child(div().flex_1().min_w_0().child(ZpInput::new(
                                "system-create-admin-key-input",
                                &inputs.admin_key_label,
                            )))
                            .child(
                                ZpButton::new("system-create-admin-key-btn")
                                    .small()
                                    .fixed_width(rem_px(window, 92.0))
                                    .label("创建管理密钥")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        let Some(inp) = this.inputs.as_ref() else {
                                            return;
                                        };
                                        let label =
                                            inp.admin_key_label.read(cx).value().to_string();
                                        let ok = this
                                            .store
                                            .update(cx, |s, cx| s.create_admin_key_flow(label, cx))
                                            .is_ok();
                                        if ok {
                                            let st = inp.admin_key_label.clone();
                                            st.update(cx, |i, cx| i.set_value("", window, cx));
                                        }
                                    })),
                            ),
                    );
            }

            for key in api_keys {
                let key_id = key.id.clone();
                let danger = DangerAction::RemoveApiKey { id: key_id.clone() };
                let armed = self.store.read(cx).model().is_danger_armed(&danger);
                let revoke_label = if armed {
                    danger.confirm_label()
                } else {
                    "吊销密钥"
                };
                let store_rev = self.store.clone();
                keys_section = keys_section.child(
                    h_flex()
                        .id(SharedString::from(format!("system-apikey-row-{key_id}")))
                        .w_full()
                        .h(tokens.height.dense_row)
                        .px(tokens.spacing.xl)
                        .border_t_1()
                        .border_color(c.line)
                        .items_center()
                        .justify_between()
                        .gap(tokens.spacing.sm)
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .child(
                                    OverflowTooltipText::new(
                                        SharedString::from(format!("system-apikey-label-{key_id}")),
                                        if key.label.is_empty() {
                                            key_id.clone()
                                        } else {
                                            key.label
                                        },
                                    )
                                    .role(tokens.typography.control)
                                    .color(c.ink)
                                    .w_full(),
                                )
                                .child(
                                    OverflowTooltipText::new(
                                        SharedString::from(format!("system-apikey-sub-{key_id}")),
                                        format!("推理密钥  {key_id}"),
                                    )
                                    .role(tokens.typography.mono)
                                    .color(c.ink_3)
                                    .w_full(),
                                ),
                        )
                        .child(
                            ZpButton::new(SharedString::from(format!(
                                "system-apikey-revoke-{key_id}"
                            )))
                            .when(armed, |b| b.danger().confirm_pending(true))
                            .when(!armed, ZpButton::ghost)
                            .small()
                            .fixed_width(rem_px(window, 112.0))
                            .label(revoke_label)
                            .on_click(move |_, _, cx| {
                                store_rev.update(cx, |s, cx| {
                                    s.trigger_danger_action(danger.clone(), cx);
                                });
                            }),
                        ),
                );
            }

            for key in admin_keys {
                let key_id = key.id.clone();
                let danger = DangerAction::RemoveAdminKey { id: key_id.clone() };
                let armed = self.store.read(cx).model().is_danger_armed(&danger);
                let revoke_label = if armed {
                    danger.confirm_label()
                } else {
                    "吊销密钥"
                };
                let store_rev = self.store.clone();
                keys_section = keys_section.child(
                    h_flex()
                        .id(SharedString::from(format!("system-adminkey-row-{key_id}")))
                        .w_full()
                        .h(tokens.height.dense_row)
                        .px(tokens.spacing.xl)
                        .border_t_1()
                        .border_color(c.line)
                        .items_center()
                        .justify_between()
                        .gap(tokens.spacing.sm)
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .child(
                                    OverflowTooltipText::new(
                                        SharedString::from(format!(
                                            "system-adminkey-label-{key_id}"
                                        )),
                                        if key.label.is_empty() {
                                            key_id.clone()
                                        } else {
                                            key.label
                                        },
                                    )
                                    .role(tokens.typography.control)
                                    .color(c.ink)
                                    .w_full(),
                                )
                                .child(
                                    OverflowTooltipText::new(
                                        SharedString::from(format!("system-adminkey-sub-{key_id}")),
                                        format!("管理密钥  {key_id}"),
                                    )
                                    .role(tokens.typography.mono)
                                    .color(c.ink_3)
                                    .w_full(),
                                ),
                        )
                        .child(
                            ZpButton::new(SharedString::from(format!(
                                "system-adminkey-revoke-{key_id}"
                            )))
                            .when(armed, |b| b.danger().confirm_pending(true))
                            .when(!armed, ZpButton::ghost)
                            .small()
                            .fixed_width(rem_px(window, 136.0))
                            .label(revoke_label)
                            .on_click(move |_, _, cx| {
                                store_rev.update(cx, |s, cx| {
                                    s.trigger_danger_action(danger.clone(), cx);
                                });
                            }),
                        ),
                );
            }
        }

        keys_section
    }

    pub(super) fn render_federation_zones_section(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let zones = self.store.read(cx).model().zone_profiles().to_vec();

        // 5. 安全域策略清单 + 添加/编辑/两段删除（默认折叠渐进披露）
        let zones_count = zones.len();
        let mut zones_section = v_flex().w_full().child(
            h_flex()
                .id("system-federation-zones-toggle")
                .test_support()
                .w_full()
                .h(tokens.height.dense_row)
                .px(tokens.spacing.xl)
                .items_center()
                .justify_between()
                .gap(tokens.spacing.sm)
                .hover(move |s| s.bg(c.hover_on(c.slab)))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.federation_zones_expanded = !this.federation_zones_expanded;
                    cx.notify();
                }))
                .child(
                    h_flex()
                        .items_center()
                        .gap(tokens.spacing.xs)
                        .child(
                            Icon::new(if self.federation_zones_expanded {
                                IconName::ChevronDown
                            } else {
                                IconName::ChevronRight
                            })
                            .size(px_to_rems(13.0))
                            .text_color(c.ink_3),
                        )
                        .child(
                            div()
                                .text_color(c.ink)
                                .zp_text(tokens.typography.body, &fonts)
                                .child("访问策略"),
                        ),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .whitespace_nowrap()
                        .text_color(c.ink_3)
                        .zp_text(tokens.typography.label, &fonts)
                        .zp_tabular_nums()
                        .child(zones_count.to_string()),
                ),
        );

        if self.federation_zones_expanded {
            zones_section = zones_section.child(
                h_flex()
                    .w_full()
                    .px(tokens.spacing.xl)
                    .pb(tokens.spacing.sm)
                    .justify_end()
                    .child(
                        ZpButton::new("system-zone-add-toggle")
                            .small()
                            .fixed_width(rem_px(window, 104.0))
                            .label(if self.zone_form_open && self.zone_editing_id.is_none() {
                                "收起表单"
                            } else {
                                "新增访问策略"
                            })
                            .on_click(cx.listener(|this, _, window, cx| {
                                if this.zone_form_open && this.zone_editing_id.is_none() {
                                    this.zone_form_open = false;
                                    cx.notify();
                                } else {
                                    this.open_add_zone_form(window, cx);
                                }
                            })),
                    ),
            );

            if self.zone_form_open
                && let Some(inputs) = self.inputs.as_ref()
            {
                zones_section = zones_section.child(
                    v_flex()
                        .id("system-zone-form")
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
                                .child(field_label("策略名称", cx))
                                .child(ZpInput::new("system-zone-label-input", &inputs.zone_label)),
                        )
                        .when(self.zone_editing_id.is_none(), |this| {
                            this.child(
                                v_flex()
                                    .w_full()
                                    .gap(tokens.spacing.xs)
                                    .child(field_label("策略 ID（留空自动生成）", cx))
                                    .child(ZpInput::new("system-zone-id-input", &inputs.zone_id)),
                            )
                        })
                        .child(
                            h_flex()
                                .w_full()
                                .flex_wrap()
                                .items_center()
                                .gap(tokens.spacing.sm)
                                .child(field_label("允许访问", cx))
                                // 三档互相独立，用勾选框表达多选，而不是看起来像单选的按钮组。
                                .children(
                                    [
                                        ("local", "本机", self.zone_allow_local),
                                        ("intranet", "内网", self.zone_allow_intranet),
                                        ("external", "远端", self.zone_allow_external),
                                    ]
                                    .into_iter()
                                    .map(
                                        |(key, label, checked)| {
                                            h_flex()
                                                .items_center()
                                                .gap(tokens.spacing.xs)
                                                .child(
                                                    ZpCheckbox::new(
                                                        SharedString::from(format!(
                                                            "system-zone-toggle-{key}"
                                                        )),
                                                        checked,
                                                    )
                                                    .accessibility_label(format!("允许{label}"))
                                                    .on_toggle(cx.listener(
                                                        move |this, _, _, cx| {
                                                            let slot = match key {
                                                                "local" => {
                                                                    &mut this.zone_allow_local
                                                                }
                                                                "intranet" => {
                                                                    &mut this.zone_allow_intranet
                                                                }
                                                                _ => &mut this.zone_allow_external,
                                                            };
                                                            *slot = !*slot;
                                                            cx.notify();
                                                        },
                                                    )),
                                                )
                                                .child(
                                                    div()
                                                        .text_color(c.ink)
                                                        .zp_text(tokens.typography.control, &fonts)
                                                        .child(label),
                                                )
                                        },
                                    ),
                                ),
                        )
                        .child(
                            v_flex()
                                .w_full()
                                .gap(tokens.spacing.xs)
                                .child(field_label("环境标签（逗号分隔）", cx))
                                .child(ZpInput::new("system-zone-envs-input", &inputs.zone_envs)),
                        )
                        .child(
                            h_flex()
                                .w_full()
                                .justify_end()
                                .gap(tokens.spacing.xs)
                                .child(
                                    ZpButton::new("system-zone-form-cancel")
                                        .ghost()
                                        .small()
                                        .label("取消")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.zone_form_open = false;
                                            this.zone_editing_id = None;
                                            cx.notify();
                                        })),
                                )
                                .child(
                                    ZpButton::new("system-zone-form-submit")
                                        .primary()
                                        .small()
                                        .label(if self.zone_editing_id.is_some() {
                                            "保存策略修改"
                                        } else {
                                            "保存访问策略"
                                        })
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.submit_zone_form(cx);
                                        })),
                                ),
                        ),
                );
            }

            if zones.is_empty() {
                zones_section = zones_section.child(
                    div()
                        .px(tokens.spacing.xl)
                        .pb(tokens.spacing.lg)
                        .text_color(c.ink_3)
                        .zp_text(tokens.typography.body, &fonts)
                        .child("使用默认规则（本机、内网、远端）"),
                );
            } else {
                let mut list = v_flex().w_full();
                for zone in zones {
                    let zone_clone = zone.clone();
                    let zone_id = zone.id.clone();
                    let danger = DangerAction::RemoveZoneProfile {
                        id: zone_id.clone(),
                    };
                    let armed = self.store.read(cx).model().is_danger_armed(&danger);
                    let remove_label = if armed {
                        danger.confirm_label()
                    } else {
                        "移除策略"
                    };
                    let store_del = self.store.clone();
                    let zones_desc = if zone.allowed_zones.is_empty() {
                        "不限网络范围".to_string()
                    } else {
                        zone.allowed_zones
                            .iter()
                            .map(|z| z.label())
                            .collect::<Vec<_>>()
                            .join(" / ")
                    };
                    list =
                        list.child(
                            h_flex()
                                .id(SharedString::from(format!("system-zone-{zone_id}")))
                                .w_full()
                                .h(tokens.height.dense_row)
                                .px(tokens.spacing.xl)
                                .border_t_1()
                                .border_color(c.line)
                                .items_center()
                                .justify_between()
                                .gap(tokens.spacing.sm)
                                .child(
                                    v_flex()
                                        .flex_1()
                                        .min_w_0()
                                        .child(
                                            OverflowTooltipText::new(
                                                SharedString::from(format!(
                                                    "system-zone-label-{zone_id}"
                                                )),
                                                if zone.label.is_empty() {
                                                    zone_id.clone()
                                                } else {
                                                    zone.label
                                                },
                                            )
                                            .role(tokens.typography.control)
                                            .color(c.ink)
                                            .w_full(),
                                        )
                                        .child(
                                            OverflowTooltipText::new(
                                                SharedString::from(format!(
                                                    "system-zone-desc-{zone_id}"
                                                )),
                                                zones_desc,
                                            )
                                            .role(tokens.typography.label)
                                            .color(c.ink_3)
                                            .w_full(),
                                        ),
                                )
                                .child(
                                    h_flex()
                                        .flex_shrink_0()
                                        .items_center()
                                        .gap(tokens.spacing.xs)
                                        .child(
                                            ZpButton::new(SharedString::from(format!(
                                                "system-zone-edit-{zone_id}"
                                            )))
                                            .ghost()
                                            .small()
                                            .label("编辑")
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                this.open_edit_zone_form(&zone_clone, window, cx);
                                            })),
                                        )
                                        .child(
                                            ZpButton::new(SharedString::from(format!(
                                                "system-zone-remove-{zone_id}"
                                            )))
                                            .when(armed, |b| b.danger().confirm_pending(true))
                                            .when(!armed, ZpButton::ghost)
                                            .small()
                                            .fixed_width(rem_px(window, 112.0))
                                            .label(remove_label)
                                            .on_click(move |_, _, cx| {
                                                store_del.update(cx, |s, cx| {
                                                    s.trigger_danger_action(danger.clone(), cx);
                                                });
                                            }),
                                        ),
                                ),
                        );
                }
                zones_section = zones_section.child(list);
            }
        }

        zones_section
    }
}
