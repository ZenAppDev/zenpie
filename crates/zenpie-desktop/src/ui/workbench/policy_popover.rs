//! 工作台悬浮「策略」Popover 内容渲染与浮层退场包装。

use gpui_kit::base::POPUP_PRIORITY;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Icon, IconName, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, Bounds, Entity, InteractiveElement as _, IntoElement, ParentElement as _,
    Pixels, SharedString, StatefulInteractiveElement as _, Styled, WeakEntity, deferred, div, px,
};

use super::WorkbenchView;
use super::helpers::{apply_agent_context_cap, apply_agent_reasoning_effort, maybe_test_target};
use super::snapshot::PolicyPanelData;
use crate::agent_sync::AgentSyncPolicy;
use crate::theme::{ZpTextStyled as _, zp_fonts, zp_tokens};
use crate::tokens::px_to_rems;
use crate::ui::components::{
    POPOVER_SLIDE_OFFSET_PX, SegmentedUnderline, ZpCheckbox, scale_shadows, zp_tooltip_delay,
    zp_tooltip_mark_left, zp_tooltip_mark_shown,
};
use crate::ui::state::DesktopStore;
use crate::ui::state_navigation::GLOBAL_RULES_CAPABILITY_ID;

pub(super) struct PolicyPopoverParams<'a> {
    pub(super) data: Option<&'a PolicyPanelData>,
    pub(super) store: &'a Entity<DesktopStore>,
    pub(super) weak_view: &'a WeakEntity<WorkbenchView>,
    pub(super) progress: f32,
    pub(super) opacity: f32,
    pub(super) flipped_above: bool,
    pub(super) closing: bool,
}

pub(super) fn render_policy_popover_content(
    params: PolicyPopoverParams<'_>,
    cx: &mut App,
) -> AnyElement {
    let PolicyPopoverParams {
        data,
        store,
        weak_view,
        progress,
        opacity,
        flipped_above,
        closing,
    } = params;
    let tokens = zp_tokens(cx);
    let c = tokens.colors;
    let fonts = zp_fonts(cx);
    let opacity = opacity.clamp(0.0, 1.0);
    let shadows = scale_shadows(&tokens.shadow.overlay_shadows(), opacity.powi(3));
    let slide_px = if flipped_above {
        POPOVER_SLIDE_OFFSET_PX * (1.0 - progress)
    } else {
        -POPOVER_SLIDE_OFFSET_PX * (1.0 - progress)
    };

    let Some(data) = data else {
        return div().into_any_element();
    };

    let store_for_cap = store.clone();
    let agent_id_for_cap = data.agent_id.clone();
    let store_for_effort = store.clone();
    let agent_id_for_effort = data.agent_id.clone();
    let weak_for_rules = weak_view.clone();
    let toggle_tip_delay = zp_tooltip_delay(cx);

    let build_sync_toggle = |id: &'static str,
                             label: &'static str,
                             checked: bool,
                             disabled_reason: Option<String>,
                             mutate: fn(&mut AgentSyncPolicy, bool)| {
        let store_t = store.clone();
        let plugin_id_t = data.plugin_id.clone();
        let is_disabled = disabled_reason.is_some();
        let tip = disabled_reason.map(SharedString::from);
        let row_id = if closing {
            SharedString::from(format!("{id}-exiting"))
        } else {
            SharedString::from(id)
        };

        let cb = ZpCheckbox::new(SharedString::from(format!("{row_id}-cb")), checked)
            .focusable(false)
            .disabled(is_disabled || closing);

        maybe_test_target(
            h_flex()
                .id(row_id)
                .flex_1()
                .min_w_0()
                .h(px_to_rems(28.0))
                .px(tokens.spacing.sm)
                .rounded(tokens.radius.sm)
                .items_center()
                .gap(tokens.spacing.sm)
                .when(!is_disabled && !closing, |this| {
                    this.hover(move |s| s.bg(c.hover))
                        .on_click(move |_, _, cx| {
                            store_t.update(cx, |s, cx| {
                                if let Some(cur) = s.model().find_agent(&plugin_id_t).cloned() {
                                    let mut next = cur.policy.clone();
                                    mutate(&mut next, !checked);
                                    s.save_agent_sync_policy(&plugin_id_t, next, cx);
                                }
                            });
                        })
                })
                .when(is_disabled, |this| this.opacity(0.55))
                .when(!closing, |this| {
                    this.when_some(tip, |this, reason| {
                        this.on_hover(|hovered, _, cx| {
                            if !*hovered {
                                zp_tooltip_mark_left(cx);
                            }
                        })
                        .tooltip_show_delay(toggle_tip_delay)
                        .tooltip(move |window, cx| {
                            zp_tooltip_mark_shown(cx);
                            Tooltip::new(reason.clone()).build(window, cx)
                        })
                    })
                })
                .child(cb)
                .child(
                    div()
                        .whitespace_nowrap()
                        .text_color(if is_disabled { c.ink_3 } else { c.ink })
                        .zp_text(tokens.typography.control, &fonts)
                        .child(label),
                ),
            !closing,
        )
    };

    let sync_models_row = build_sync_toggle(
        "wb-policy-sync-models",
        "同步模型",
        data.sync_models,
        None,
        |p, v| p.sync_models = v,
    );
    let sync_mcp_row = build_sync_toggle(
        "wb-policy-sync-mcp",
        "同步 MCP",
        data.sync_mcp,
        None,
        |p, v| p.sync_mcp = v,
    );
    let sync_skills_row = build_sync_toggle(
        "wb-policy-sync-skills",
        "同步 Skills",
        data.sync_skills,
        data.skills_unsupported_reason.clone(),
        |p, v| p.sync_skills = v,
    );
    let sync_rules_row = build_sync_toggle(
        "wb-policy-sync-rules",
        "同步全局规则",
        data.sync_rules,
        None,
        |p, v| p.sync_rules = v,
    );

    let rules_meta = if data.global_rules_exists {
        format!("{} 字节", data.global_rules_bytes)
    } else {
        "尚未创建".to_string()
    };

    maybe_test_target(
        v_flex()
            .id(if closing {
                "workbench-policy-panel-exiting"
            } else {
                "workbench-policy-panel"
            })
            .relative()
            .top(px(slide_px))
            .opacity(opacity)
            .w(px_to_rems(380.0))
            .bg(c.slab)
            .rounded(tokens.radius.lg)
            .overflow_hidden()
            .shadow(shadows)
            // 1. 4 维度同步开关（模型 / MCP / Skills / 全局规则）
            .child(
                v_flex()
                    .id(if closing {
                        "wb-policy-sync-dims-exiting"
                    } else {
                        "wb-policy-sync-dims"
                    })
                    .w_full()
                    .px(tokens.spacing.lg)
                    .py(tokens.spacing.sm)
                    .gap(tokens.spacing.xs)
                    .border_b_1()
                    .border_color(c.line)
                    .child(
                        div()
                            .text_color(c.ink_3)
                            .zp_text(tokens.typography.label, &fonts)
                            .child("同步维度"),
                    )
                    .child(
                        h_flex()
                            .w_full()
                            .gap(tokens.spacing.sm)
                            .child(sync_models_row)
                            .child(sync_mcp_row),
                    )
                    .child(
                        h_flex()
                            .w_full()
                            .gap(tokens.spacing.sm)
                            .child(sync_skills_row)
                            .child(sync_rules_row),
                    ),
            )
            // 2. 上下文上限
            .child(
                h_flex()
                    .w_full()
                    .min_h(tokens.height.dense_row)
                    .px(tokens.spacing.lg)
                    .py(tokens.spacing.xs)
                    .border_b_1()
                    .border_color(c.line)
                    .items_center()
                    .justify_between()
                    .gap(tokens.spacing.md)
                    .child(
                        div()
                            .flex_shrink_0()
                            .whitespace_nowrap()
                            .text_color(c.ink_3)
                            .zp_text(tokens.typography.label, &fonts)
                            .child("上下文上限"),
                    )
                    .child(maybe_test_target(
                        div()
                            .id(if closing {
                                "wb-context-cap-slot-exiting"
                            } else {
                                "wb-context-cap-slot"
                            })
                            .child(
                                SegmentedUnderline::new(
                                    SharedString::from(format!(
                                        "{}:{}",
                                        if closing {
                                            "wb-context-cap-exiting"
                                        } else {
                                            "wb-context-cap"
                                        },
                                        data.agent_id
                                    )),
                                    data.cap_items.clone(),
                                    data.active_cap_id.clone(),
                                )
                                .when(!closing, |seg| {
                                    seg.on_select(move |seg_id: &SharedString, _, cx| {
                                        let cap = if seg_id.as_ref() == "inherit" {
                                            None
                                        } else {
                                            seg_id.as_ref().parse::<u64>().ok()
                                        };
                                        store_for_cap.update(cx, |s, cx| {
                                            let next = apply_agent_context_cap(
                                                s.model().model_policy(),
                                                &agent_id_for_cap,
                                                cap,
                                            );
                                            s.save_model_policy(next, cx);
                                        });
                                    })
                                }),
                            ),
                        !closing,
                    )),
            )
            // 3. 思考强度
            .child(
                h_flex()
                    .w_full()
                    .min_h(tokens.height.dense_row)
                    .px(tokens.spacing.lg)
                    .py(tokens.spacing.xs)
                    .border_b_1()
                    .border_color(c.line)
                    .items_center()
                    .justify_between()
                    .gap(tokens.spacing.md)
                    .child(
                        div()
                            .flex_shrink_0()
                            .whitespace_nowrap()
                            .text_color(c.ink_3)
                            .zp_text(tokens.typography.label, &fonts)
                            .child("思考强度"),
                    )
                    .child(maybe_test_target(
                        div()
                            .id(if closing {
                                "wb-reasoning-effort-slot-exiting"
                            } else {
                                "wb-reasoning-effort-slot"
                            })
                            .child(
                                SegmentedUnderline::new(
                                    SharedString::from(format!(
                                        "{}:{}",
                                        if closing {
                                            "wb-reasoning-effort-exiting"
                                        } else {
                                            "wb-reasoning-effort"
                                        },
                                        data.agent_id
                                    )),
                                    data.effort_items.clone(),
                                    data.active_effort_id.clone(),
                                )
                                .when(!closing, |seg| {
                                    seg.on_select(move |seg_id: &SharedString, _, cx| {
                                        let effort = if seg_id.as_ref() == "default" {
                                            None
                                        } else {
                                            Some(seg_id.as_ref())
                                        };
                                        store_for_effort.update(cx, |s, cx| {
                                            let next = apply_agent_reasoning_effort(
                                                s.model().model_policy(),
                                                &agent_id_for_effort,
                                                effort,
                                            );
                                            s.save_model_policy(next, cx);
                                        });
                                    })
                                }),
                            ),
                        !closing,
                    )),
            )
            // 4. 全局规则（AGENTS.md）抽屉入口
            .child(maybe_test_target(
                h_flex()
                    .id(if closing {
                        "wb-policy-open-global-rules-exiting"
                    } else {
                        "wb-policy-open-global-rules"
                    })
                    .w_full()
                    .h(tokens.height.dense_row)
                    .px(tokens.spacing.lg)
                    .items_center()
                    .justify_between()
                    .gap(tokens.spacing.sm)
                    .when(!closing, |this| {
                        let store_for_rules = store.clone();
                        this.hover(move |s| s.bg(c.hover))
                            .on_click(move |_, _, cx| {
                                let _ = weak_for_rules.update(cx, |view, cx| {
                                    view.policy_panel_open = false;
                                    cx.notify();
                                });
                                store_for_rules.update(cx, |s, cx| {
                                    s.open_capability_in_capabilities(
                                        GLOBAL_RULES_CAPABILITY_ID,
                                        cx,
                                    );
                                });
                            })
                    })
                    .child(
                        h_flex()
                            .items_center()
                            .gap(tokens.spacing.sm)
                            .child(
                                Icon::new(IconName::FileText)
                                    .size(px_to_rems(13.0))
                                    .text_color(c.ink_3),
                            )
                            .child(
                                div()
                                    .whitespace_nowrap()
                                    .text_color(c.ink)
                                    .zp_text(tokens.typography.control, &fonts)
                                    .child("编辑全局规则（AGENTS.md）"),
                            ),
                    )
                    .child(
                        h_flex()
                            .items_center()
                            .gap(tokens.spacing.xs)
                            .child(
                                div()
                                    .whitespace_nowrap()
                                    .text_color(c.ink_3)
                                    .zp_text(tokens.typography.mono, &fonts)
                                    .zp_tabular_nums()
                                    .child(rules_meta),
                            )
                            .child(
                                Icon::new(IconName::ChevronRight)
                                    .size(px_to_rems(12.0))
                                    .text_color(c.ink_3),
                            ),
                    ),
                !closing,
            )),
        !closing,
    )
}

/// 浮层关闭时的 110ms 非交互退场包装（承接末帧真实内容快照，零空白方框 / 零焦点占位 / 零测试干扰）。
pub(super) fn render_popover_exit_overlay(
    bounds: Bounds<Pixels>,
    content: AnyElement,
) -> impl IntoElement {
    deferred(
        div()
            .absolute()
            .left(bounds.origin.x)
            .top(bounds.origin.y)
            .w(bounds.size.width)
            .h(bounds.size.height)
            .child(content),
    )
    .with_priority(POPUP_PRIORITY)
}
