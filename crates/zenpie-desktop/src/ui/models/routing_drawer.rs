//! 468px 低频「高级路由」抽屉（全局默认路由、全局最大上下文上限、虚拟别名与路由安全域/协议转换）。

use std::collections::BTreeSet;

use gpui_kit::component::input::InputState;
use gpui_kit::component::{IconName, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, Context, Entity, InteractiveElement as _, IntoElement, KeyDownEvent, ParentElement as _,
    RenderOnce, SharedString, StatefulInteractiveElement as _, Styled, TestSupportExt as _, Window,
    div,
};
use zenpie_api::RouterConfigDto;

use crate::theme::{ZpTextStyled as _, zp_fonts, zp_tokens};
use crate::tokens::px_to_rems;
use crate::ui::components::{
    DetailDrawer, OverflowTooltipText, ZpButton, ZpCheckbox, ZpInput, strip_model_display_noise,
};
use crate::ui::state_models::split_remote_node_model;

use super::projection::{
    inset_focus_shadow, protocol_engine_summary, register_test_target, render_remote_node_marker,
};
use super::quota::parse_context_cap_input;
use super::{MODELS_CONTROL_KEY_CONTEXT, ModelsView};

/// 无状态 468px「高级路由」抽屉子视图。
#[derive(IntoElement)]
struct AdvancedRoutingDrawerView {
    closing: bool,
    presence_progress: f32,
    known_peers: BTreeSet<String>,
    available_targets: Vec<String>,
    proto_summary: SharedString,
    current_default: String,
    router_draft: RouterConfigDto,
    adv_error: Option<String>,
    default_route_input: Entity<InputState>,
    alias_key_input: Entity<InputState>,
    alias_target_input: Entity<InputState>,
    max_context_input: Entity<InputState>,
    view: Entity<ModelsView>,
}

impl RenderOnce for AdvancedRoutingDrawerView {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let focus_stroke_width = tokens.layout.focus_stroke_width;

        // 分区 1：全局默认路由（支持单色远程节点标记与完整键盘 Tab + Space/Enter 选择）
        let default_pick_chips: Vec<_> = self
            .available_targets
            .iter()
            .take(8)
            .map(|target| {
                let is_selected = self.current_default == *target;
                let target_click = target.clone();
                let target_key = target.clone();
                let view_for_pick = self.view.clone();
                let view_for_key = self.view.clone();
                let remote = split_remote_node_model(target, &self.known_peers, None);
                let display_text = match remote {
                    Some((_, m)) => m.to_string(),
                    None => strip_model_display_noise(target, None),
                };
                let remote_peer = remote.map(|(p, _)| p.to_string());
                let chip_fh = window
                    .use_keyed_state(
                        SharedString::from(format!("models-adv-default-pick-fh-{target}")),
                        cx,
                        |_, cx| cx.focus_handle().tab_stop(true),
                    )
                    .read(cx)
                    .clone();

                h_flex()
                    .id(SharedString::from(format!(
                        "models-adv-default-pick-{target}"
                    )))
                    .key_context(MODELS_CONTROL_KEY_CONTEXT)
                    .h(tokens.height.small_control)
                    .px(tokens.spacing.sm)
                    .rounded(tokens.radius.sm)
                    .border_1()
                    .border_color(if is_selected { c.ink } else { c.line })
                    .bg(if is_selected { c.slab } else { c.bench })
                    .items_center()
                    .gap(tokens.spacing.xs)
                    .test_support()
                    .track_focus(&chip_fh)
                    .focus_visible(move |s| s.shadow(inset_focus_shadow(c.ink, focus_stroke_width)))
                    .hover(move |s| s.bg(c.hover_on(c.slab)))
                    .on_key_down(move |ev: &KeyDownEvent, window, cx| {
                        if matches!(ev.keystroke.key.as_str(), "enter" | "space" | " ") {
                            cx.stop_propagation();
                            view_for_key.update(cx, |this, cx| {
                                this.adv_default_route_input.update(cx, |input, cx| {
                                    input.set_value(target_key.clone(), window, cx);
                                });
                                cx.notify();
                            });
                        }
                    })
                    .on_click(move |_, window, cx| {
                        view_for_pick.update(cx, |this, cx| {
                            this.adv_default_route_input.update(cx, |input, cx| {
                                input.set_value(target_click.clone(), window, cx);
                            });
                            cx.notify();
                        });
                    })
                    .when_some(remote_peer, |this, peer| {
                        this.child(render_remote_node_marker(&peer, cx))
                    })
                    .child(
                        div().max_w(px_to_rems(180.0)).min_w_0().child(
                            OverflowTooltipText::new(
                                SharedString::from(format!(
                                    "models-adv-default-pick-text-{target}"
                                )),
                                display_text,
                            )
                            .full_text(target.clone())
                            .role(tokens.typography.mono)
                            .color(if is_selected {
                                c.ink
                            } else {
                                c.ink_2
                            }),
                        ),
                    )
                    .into_any_element()
            })
            .collect();

        let section_default = v_flex()
            .w_full()
            .px(tokens.spacing.xl)
            .py(tokens.spacing.lg)
            .border_b_1()
            .border_color(c.line)
            .gap(tokens.spacing.sm)
            .child(
                div()
                    .text_color(c.ink)
                    .zp_text(tokens.typography.headline, &fonts)
                    .child("全局默认路由"),
            )
            .child(ZpInput::new(
                "models-adv-default-route-input",
                &self.default_route_input,
            ))
            .when(!default_pick_chips.is_empty(), |this| {
                this.child(
                    h_flex()
                        .w_full()
                        .flex_wrap()
                        .gap(tokens.spacing.xs)
                        .children(default_pick_chips),
                )
            });

        // 分区 2：虚拟路由别名（alias -> target，支持增删与远程节点单色标记）
        let alias_rows: Vec<_> = self
            .router_draft
            .aliases
            .iter()
            .map(|(alias, target)| {
                let alias_del = alias.clone();
                let view_for_del = self.view.clone();
                let remote = split_remote_node_model(target, &self.known_peers, None);
                let target_model_text = match remote {
                    Some((_, m)) => m.to_string(),
                    None => target.clone(),
                };
                let remote_peer = remote.map(|(p, _)| p.to_string());

                h_flex()
                    .id(SharedString::from(format!("models-adv-alias-row-{alias}")))
                    .w_full()
                    .min_h(tokens.height.command_item)
                    .py(tokens.spacing.xs)
                    .items_center()
                    .justify_between()
                    .gap(tokens.spacing.sm)
                    .child(
                        h_flex()
                            .flex_1()
                            .min_w_0()
                            .items_center()
                            .gap(tokens.spacing.xs)
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .max_w(px_to_rems(120.0))
                                    .truncate()
                                    .text_color(c.ink)
                                    .zp_text(tokens.typography.mono, &fonts)
                                    .child(alias.clone()),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .text_color(c.ink_4)
                                    .zp_text(tokens.typography.mono, &fonts)
                                    .child("→"),
                            )
                            .when_some(remote_peer, |this, peer| {
                                this.child(render_remote_node_marker(&peer, cx))
                            })
                            .child(
                                OverflowTooltipText::new(
                                    SharedString::from(format!("models-adv-alias-target-{alias}")),
                                    target_model_text,
                                )
                                .full_text(target.clone())
                                .role(tokens.typography.mono)
                                .color(c.ink_2)
                                .flex_1(),
                            ),
                    )
                    .child(register_test_target(
                        div()
                            .id(SharedString::from(format!(
                                "models-adv-alias-remove-{alias}"
                            )))
                            .child(
                                ZpButton::new(SharedString::from(format!(
                                    "models-adv-alias-remove-btn-{alias}"
                                )))
                                .small()
                                .ghost()
                                .label("移除")
                                .on_click(move |_, _, cx| {
                                    view_for_del.update(cx, |this, cx| {
                                        this.remove_adv_alias(&alias_del, cx);
                                    });
                                }),
                            ),
                    ))
            })
            .collect();

        let view_for_add_alias = self.view.clone();
        let section_aliases =
            v_flex()
                .id("models-adv-aliases-section")
                .w_full()
                .px(tokens.spacing.xl)
                .py(tokens.spacing.lg)
                .border_b_1()
                .border_color(c.line)
                .gap(tokens.spacing.sm)
                .child(
                    h_flex()
                        .w_full()
                        .items_baseline()
                        .justify_between()
                        .child(
                            div()
                                .text_color(c.ink)
                                .zp_text(tokens.typography.headline, &fonts)
                                .child("虚拟路由别名"),
                        )
                        .child(
                            div()
                                .text_color(c.ink_3)
                                .zp_text(tokens.typography.mono, &fonts)
                                .zp_tabular_nums()
                                .child(format!("{} 条", self.router_draft.aliases.len())),
                        ),
                )
                .when(alias_rows.is_empty(), |this| {
                    this.child(
                        div()
                            .text_color(c.ink_3)
                            .zp_text(tokens.typography.label, &fonts)
                            .child("尚未配置虚拟路由别名"),
                    )
                })
                .children(alias_rows)
                .child(
                    v_flex()
                        .w_full()
                        .pt(tokens.spacing.xs)
                        .gap(tokens.spacing.xs)
                        .child(
                            h_flex()
                                .w_full()
                                .gap(tokens.spacing.xs)
                                .child(div().w(px_to_rems(132.0)).flex_shrink_0().child(
                                    ZpInput::new("models-adv-alias-key", &self.alias_key_input),
                                ))
                                .child(div().flex_1().min_w_0().child(ZpInput::new(
                                    "models-adv-alias-target",
                                    &self.alias_target_input,
                                ))),
                        )
                        .child(
                            h_flex().w_full().justify_end().child(register_test_target(
                                div().id("models-adv-alias-add-wrap").child(
                                    ZpButton::new("models-adv-alias-add")
                                        .small()
                                        .icon(IconName::Plus)
                                        .label("添加别名")
                                        .on_click(move |_, window, cx| {
                                            view_for_add_alias.update(cx, |this, cx| {
                                                this.add_adv_alias(window, cx);
                                            });
                                        }),
                                ),
                            )),
                        ),
                );

        // 分区 3：自定义路由策略开关（跨安全域备用 & 协议转换）+ 远程节点模型来源标记
        let route_policy_rows: Vec<_> = self
            .router_draft
            .routes
            .iter()
            .enumerate()
            .map(|(ix, route)| {
                let route_name = route.name.clone();
                let allow_cross_zone = route.allow_cross_zone_fallback;
                let allow_proto_trans = route.allow_protocol_translation;
                let remote_split = split_remote_node_model(&route_name, &self.known_peers, None);
                let peer_from_cand = route
                    .candidates
                    .iter()
                    .find(|c| c.target.as_deref() == Some("peer"))
                    .and_then(|c| c.peer_id.clone());
                let remote_peer = remote_split.map(|(p, _)| p.to_string()).or(peer_from_cand);
                let display_route = match remote_split {
                    Some((_, m)) => m.to_string(),
                    None => route_name.clone(),
                };

                let view_for_cz = self.view.clone();
                let view_for_cz_cb = self.view.clone();
                let view_for_pt = self.view.clone();
                let view_for_pt_cb = self.view.clone();

                v_flex()
                    .id(SharedString::from(format!(
                        "models-adv-route-row-{route_name}"
                    )))
                    .w_full()
                    .py(tokens.spacing.sm)
                    .gap(tokens.spacing.xs)
                    .child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .gap(tokens.spacing.sm)
                            .when_some(remote_peer, |this, peer| {
                                this.child(render_remote_node_marker(&peer, cx))
                            })
                            .child(
                                OverflowTooltipText::new(
                                    SharedString::from(format!(
                                        "models-adv-route-name-{route_name}"
                                    )),
                                    display_route,
                                )
                                .full_text(route_name.clone())
                                .role(tokens.typography.mono)
                                .color(c.ink)
                                .flex_1(),
                            ),
                    )
                    .child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .gap(tokens.spacing.lg)
                            .child(register_test_target(
                                h_flex()
                                    .id(SharedString::from(format!(
                                        "models-adv-cross-zone-{route_name}"
                                    )))
                                    .items_center()
                                    .gap(tokens.spacing.xs)
                                    .on_click(move |_, _, cx| {
                                        view_for_cz.update(cx, |this, cx| {
                                            if let Some(r) =
                                                this.adv_router_draft.routes.get_mut(ix)
                                            {
                                                r.allow_cross_zone_fallback =
                                                    !r.allow_cross_zone_fallback;
                                                cx.notify();
                                            }
                                        });
                                    })
                                    .child(
                                        div()
                                            .id(SharedString::from(format!(
                                                "models-adv-cross-zone-cb-wrap-{ix}"
                                            )))
                                            .on_click(|_, _, cx| cx.stop_propagation())
                                            .child(
                                                ZpCheckbox::new(
                                                    SharedString::from(format!(
                                                        "models-adv-cross-zone-cb-{ix}"
                                                    )),
                                                    allow_cross_zone,
                                                )
                                                .accessibility_label("跨安全域备用")
                                                .on_toggle(move |_, _, cx| {
                                                    view_for_cz_cb.update(cx, |this, cx| {
                                                        if let Some(r) =
                                                            this.adv_router_draft.routes.get_mut(ix)
                                                        {
                                                            r.allow_cross_zone_fallback =
                                                                !r.allow_cross_zone_fallback;
                                                            cx.notify();
                                                        }
                                                    });
                                                }),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .whitespace_nowrap()
                                            .text_color(c.ink_2)
                                            .zp_text(tokens.typography.label, &fonts)
                                            .child("跨安全域备用"),
                                    ),
                            ))
                            .child(register_test_target(
                                h_flex()
                                    .id(SharedString::from(format!(
                                        "models-adv-proto-trans-{route_name}"
                                    )))
                                    .items_center()
                                    .gap(tokens.spacing.xs)
                                    .on_click(move |_, _, cx| {
                                        view_for_pt.update(cx, |this, cx| {
                                            if let Some(r) =
                                                this.adv_router_draft.routes.get_mut(ix)
                                            {
                                                r.allow_protocol_translation =
                                                    !r.allow_protocol_translation;
                                                cx.notify();
                                            }
                                        });
                                    })
                                    .child(
                                        div()
                                            .id(SharedString::from(format!(
                                                "models-adv-proto-trans-cb-wrap-{ix}"
                                            )))
                                            .on_click(|_, _, cx| cx.stop_propagation())
                                            .child(
                                                ZpCheckbox::new(
                                                    SharedString::from(format!(
                                                        "models-adv-proto-trans-cb-{ix}"
                                                    )),
                                                    allow_proto_trans,
                                                )
                                                .accessibility_label("允许协议转换")
                                                .on_toggle(move |_, _, cx| {
                                                    view_for_pt_cb.update(cx, |this, cx| {
                                                        if let Some(r) =
                                                            this.adv_router_draft.routes.get_mut(ix)
                                                        {
                                                            r.allow_protocol_translation =
                                                                !r.allow_protocol_translation;
                                                            cx.notify();
                                                        }
                                                    });
                                                }),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .whitespace_nowrap()
                                            .text_color(c.ink_2)
                                            .zp_text(tokens.typography.label, &fonts)
                                            .child("允许协议转换"),
                                    ),
                            )),
                    )
            })
            .collect();

        let section_routes = v_flex()
            .id("models-adv-routes-policy-section")
            .w_full()
            .px(tokens.spacing.xl)
            .py(tokens.spacing.lg)
            .gap(tokens.spacing.xs)
            .child(
                h_flex()
                    .w_full()
                    .items_baseline()
                    .justify_between()
                    .child(
                        div()
                            .text_color(c.ink)
                            .zp_text(tokens.typography.headline, &fonts)
                            .child("路由安全域与协议转换"),
                    )
                    .child(
                        div()
                            .whitespace_nowrap()
                            .text_color(c.ink_3)
                            .zp_text(tokens.typography.label, &fonts)
                            .child(self.proto_summary),
                    ),
            )
            .when(route_policy_rows.is_empty(), |this| {
                this.child(
                    div()
                        .text_color(c.ink_3)
                        .zp_text(tokens.typography.label, &fonts)
                        .child("暂无模型路由组"),
                )
            })
            .children(route_policy_rows);

        // 分区 4：全局最大上下文 Token 上限（ModelPolicyDto.global_max_context_tokens）
        let cap_presets: [(&str, &str); 4] = [
            ("128K", "128000"),
            ("200K", "200000"),
            ("512K", "524288"),
            ("不限", ""),
        ];
        let preset_buttons: Vec<_> = cap_presets
            .into_iter()
            .map(|(label, raw_val)| {
                let view_for_preset = self.view.clone();
                let next_val = raw_val.to_string();
                register_test_target(
                    div()
                        .id(SharedString::from(format!("models-adv-cap-preset-{label}")))
                        .child(
                            ZpButton::new(SharedString::from(format!(
                                "models-adv-cap-preset-btn-{label}"
                            )))
                            .small()
                            .ghost()
                            .label(label)
                            .on_click(move |_, window, cx| {
                                view_for_preset.update(cx, |this, cx| {
                                    this.adv_max_context_input.update(cx, |input, cx| {
                                        input.set_value(next_val.clone(), window, cx);
                                    });
                                    this.adv_error = None;
                                    cx.notify();
                                });
                            }),
                        ),
                )
            })
            .collect();

        let section_context_cap = v_flex()
            .id("models-adv-context-cap-section")
            .w_full()
            .px(tokens.spacing.xl)
            .py(tokens.spacing.lg)
            .border_b_1()
            .border_color(c.line)
            .gap(tokens.spacing.sm)
            .child(
                div()
                    .text_color(c.ink)
                    .zp_text(tokens.typography.headline, &fonts)
                    .child("全局最大上下文上限"),
            )
            .child(ZpInput::new(
                "models-adv-max-context-input",
                &self.max_context_input,
            ))
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .gap(tokens.spacing.xs)
                    .children(preset_buttons),
            )
            .when_some(self.adv_error, |this, err| {
                this.child(
                    div()
                        .id("models-adv-error")
                        .w_full()
                        .px(tokens.spacing.md)
                        .py(tokens.spacing.sm)
                        .rounded(tokens.radius.md)
                        .bg(c.err_soft)
                        .border_1()
                        .border_color(c.err_line)
                        .text_color(c.err_fg)
                        .zp_text(tokens.typography.label, &fonts)
                        .child(err),
                )
            });

        let view_for_cancel = self.view.clone();
        let view_for_save = self.view.clone();
        let view_for_close = self.view;
        let footer = h_flex()
            .w_full()
            .items_center()
            .justify_between()
            .gap(tokens.spacing.sm)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_color(c.ink_3)
                    .zp_text(tokens.typography.label, &fonts)
                    .child("同步保存路由表与全局上下文上限"),
            )
            .child(
                h_flex()
                    .items_center()
                    .gap(tokens.spacing.sm)
                    .child(register_test_target(
                        div().id("models-adv-cancel-wrap").child(
                            ZpButton::new("models-adv-cancel")
                                .small()
                                .ghost()
                                .label("取消")
                                .on_click(move |_, window, cx| {
                                    view_for_cancel.update(cx, |this, cx| {
                                        this.close_drawer_direct(window, cx);
                                    });
                                }),
                        ),
                    ))
                    .child(register_test_target(
                        div().id("models-adv-save-wrap").child(
                            ZpButton::new("models-adv-save")
                                .small()
                                .primary()
                                .label("保存路由设置")
                                .on_click(move |_, window, cx| {
                                    view_for_save.update(cx, |this, cx| {
                                        this.submit_advanced_routing(window, cx);
                                    });
                                }),
                        ),
                    )),
            );

        let drawer = DetailDrawer::new("models-detail-drawer", "高级路由")
            .subtitle("虚拟别名、全局默认路由与上下文策略")
            .content_key("advanced-routing")
            .presence_progress(self.presence_progress)
            .closing(self.closing)
            .on_close(move |_, window, cx| {
                view_for_close.update(cx, |this, cx| {
                    this.close_drawer_direct(window, cx);
                });
            })
            .child(section_default)
            .child(section_context_cap)
            .child(section_aliases)
            .child(section_routes)
            .footer(footer);

        let host = div()
            .id("models-advanced-drawer-host")
            .absolute()
            .top_0()
            .right_0()
            .bottom_0()
            .child(drawer);
        if self.closing {
            host.into_any_element()
        } else {
            register_test_target(host).into_any_element()
        }
    }
}

impl ModelsView {
    /// 打开 468px「高级路由」抽屉并从仓库同步最新草稿。
    pub fn open_advanced_routing(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.clear_remove_provider_arm();
        self.key_inline_editor = None;
        self.armed_delete_custom_provider = None;
        self.store
            .update(cx, |s, cx| s.open_advanced_routing_drawer(cx));
        self.sync_advanced_routing_draft(window, cx);
        cx.notify();
    }

    pub(super) fn sync_advanced_routing_draft(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (router, policy) = {
            let model = self.store.read(cx).model();
            (model.router_config().clone(), model.model_policy().clone())
        };
        let default_route_val = router.default_route.clone().unwrap_or_default();
        let max_ctx_val = policy
            .global_max_context_tokens
            .map(|v| v.to_string())
            .unwrap_or_default();
        self.adv_router_draft = router;
        self.adv_policy_draft = policy;
        self.adv_error = None;
        self.adv_initialized = true;
        self.adv_default_route_input.update(cx, |input, cx| {
            input.set_value(default_route_val, window, cx)
        });
        self.adv_alias_key_input
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.adv_alias_target_input
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.adv_max_context_input
            .update(cx, |input, cx| input.set_value(max_ctx_val, window, cx));
    }

    /// 向高级路由草稿添加一条虚拟别名映射（`alias -> target`）。
    fn add_adv_alias(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let alias = self.adv_alias_key_input.read(cx).value().trim().to_string();
        let target = self
            .adv_alias_target_input
            .read(cx)
            .value()
            .trim()
            .to_string();
        if alias.is_empty() || target.is_empty() {
            self.adv_error = Some("请同时填写虚拟别名与目标模型".to_string());
            cx.notify();
            return;
        }
        if alias == target {
            self.adv_error = Some("别名与目标模型不能相同".to_string());
            cx.notify();
            return;
        }
        self.adv_router_draft.aliases.insert(alias, target);
        self.adv_error = None;
        self.adv_alias_key_input
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.adv_alias_target_input
            .update(cx, |input, cx| input.set_value("", window, cx));
        cx.notify();
    }

    /// 从高级路由草稿移除一条虚拟别名映射。
    fn remove_adv_alias(&mut self, alias: &str, cx: &mut Context<Self>) {
        self.adv_router_draft.aliases.remove(alias);
        self.adv_error = None;
        cx.notify();
    }

    /// 保存「高级路由」抽屉修改（同步下发 `SaveRouterConfig` 与 `SaveModelPolicy`）。
    pub fn submit_advanced_routing(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let raw_ctx = self.adv_max_context_input.read(cx).value().to_string();
        let parsed_cap = match parse_context_cap_input(&raw_ctx) {
            Ok(cap) => cap,
            Err(err) => {
                self.adv_error = Some(err);
                cx.notify();
                return;
            }
        };

        let mut router = self.adv_router_draft.clone();
        let raw_default = self
            .adv_default_route_input
            .read(cx)
            .value()
            .trim()
            .to_string();
        router.default_route = (!raw_default.is_empty()).then_some(raw_default);

        let mut policy = self.adv_policy_draft.clone();
        policy.global_max_context_tokens = parsed_cap;

        self.adv_error = None;
        self.adv_initialized = false;
        self.store.update(cx, |s, cx| {
            s.save_advanced_routing(router, policy, cx);
            s.close_advanced_routing_drawer(cx);
        });
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    pub(super) fn render_advanced_routing_drawer(
        &self,
        closing: bool,
        presence_progress: f32,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let model = self.store.read(cx).model();
        let known_peers = model.known_remote_peer_ids();
        let available_targets = model.available_route_targets();
        let proto_summary = protocol_engine_summary(model.protocol_status());
        let current_default = self
            .adv_default_route_input
            .read(cx)
            .value()
            .trim()
            .to_string();

        AdvancedRoutingDrawerView {
            closing,
            presence_progress,
            known_peers,
            available_targets,
            proto_summary,
            current_default,
            router_draft: self.adv_router_draft.clone(),
            adv_error: self.adv_error.clone(),
            default_route_input: self.adv_default_route_input.clone(),
            alias_key_input: self.adv_alias_key_input.clone(),
            alias_target_input: self.adv_alias_target_input.clone(),
            max_context_input: self.adv_max_context_input.clone(),
            view: cx.entity().clone(),
        }
    }
}
