//! 工作台单行 48px 路由条（主/备模型触发器、密钥池计量竖条与策略悬浮 Popover 挂载）。

use gpui_kit::base::{ElementExt as _, Popover as BasePopover, Presence, Transition};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Icon, IconName, h_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    Anchor, Bounds, BoxShadow, Context, Focusable, InteractiveElement as _, IntoElement,
    KeyDownEvent, MouseButton, ParentElement as _, SharedString, StatefulInteractiveElement as _,
    Styled, TestSupportExt as _, Window, div, point, px, size, svg,
};

use super::helpers::AUTO_BACKUP_MODEL_LABEL;
use super::model_picker::{ModelPickerPopoverParams, render_model_picker_popover_content};
use super::policy_popover::{
    PolicyPopoverParams, render_policy_popover_content, render_popover_exit_overlay,
};
use super::snapshot::{
    ModelPickerTarget, PickerExitSnapshot, PolicyExitSnapshot, SelectedAgentSnapshot,
};
use super::{MODEL_PICKER_FLIP_HEIGHT_PX, POLICY_POPOVER_FLIP_HEIGHT_PX, WorkbenchView};
use crate::icons::provider_icon_path;
use crate::orrery::math::NodeStatus;
use crate::theme::{ZpTextStyled as _, zp_fonts, zp_tokens};
use crate::tokens::px_to_rems;
use crate::ui::components::{
    LeadingOpacitySpec, MeterSegments, OverflowTooltipText, ZpButton, ZpButtonVariant,
    sample_leading_opacity, zp_tooltip_delay, zp_tooltip_mark_left, zp_tooltip_mark_shown,
};

impl WorkbenchView {
    pub(super) fn render_routing_strip(
        &mut self,
        selected: &SelectedAgentSnapshot,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let m = tokens.motion;
        let focus_stroke_width = tokens.layout.focus_stroke_width;
        let routing = &selected.routing;
        let viewport = window.viewport_size();

        let reduced_motion = cx.reduce_motion();
        // 1. 悬浮模型选择器 Popover（锚定在固定 224×32px 触发按钮，自动上下翻转 + 视口钳制，160ms ease-out 进 / 110ms ease-out 出）
        let picker_presence = Presence::new("wb-model-picker-presence", self.model_picker_open)
            .transition(
                Transition::new(if reduced_motion {
                    std::time::Duration::ZERO
                } else if self.model_picker_open {
                    m.popover_enter
                } else {
                    m.popover_exit
                })
                .easing(m.gpui_ease_out()),
            )
            .sample(window, cx);
        let picker_progress = picker_presence.progress.clamp(0.0, 1.0);
        let picker_opacity = sample_leading_opacity(
            "wb-model-picker",
            LeadingOpacitySpec {
                present: self.model_picker_open,
                enter_dur: m.popover_enter,
                exit_dur: m.popover_exit,
                easing: m.gpui_ease_out(),
                reduced_motion,
            },
            window,
            cx,
        );

        let topbar_h = tokens.height.topbar.to_pixels(window.rem_size());
        let safe_bounds = Bounds::new(
            point(px(16.0), topbar_h + px(8.0)),
            size(
                (viewport.width - px(32.0)).max(px(200.0)),
                (viewport.height - topbar_h - px(24.0)).max(px(160.0)),
            ),
        );

        let picker_trigger_bounds = self.model_picker_trigger_bounds.get();
        let picker_flip_above = picker_trigger_bounds.size.height > px(0.0)
            && (viewport.height - picker_trigger_bounds.bottom()) < px(MODEL_PICKER_FLIP_HEIGHT_PX)
            && (picker_trigger_bounds.top() - topbar_h)
                > (viewport.height - picker_trigger_bounds.bottom());
        let picker_anchor = if picker_flip_above {
            Anchor::BottomLeft
        } else {
            Anchor::TopLeft
        };

        if let Some(ref data) = selected.model_picker {
            self.model_picker_last_snapshot = Some(PickerExitSnapshot {
                data: data.clone(),
                provider_filter: self.model_picker_provider.clone(),
                highlighted_ix: self.model_picker_highlighted_ix,
                flipped_above: picker_flip_above,
            });
        } else if !picker_presence.should_render() {
            self.model_picker_last_snapshot = None;
        }

        let trigger_bounds_cell = self.model_picker_trigger_bounds.clone();
        let picker_last_bounds = self.model_picker_last_bounds.clone();
        let icon_source = routing.model_icon_source.clone();
        let primary_remote_node = routing.primary_remote_node.clone();
        let has_active_model = routing.has_active_model;
        let active_model_display = routing.active_model_display.clone();
        let active_model_full = routing.active_model_full.clone();
        let explicit_backup = routing.backup_model.is_some();
        let backup_remote_node = routing.backup_remote_node.clone();
        let backup_icon_source = routing.backup_icon_source.clone();
        let backup_display = routing.backup_model_display.clone();
        let backup_full = routing.backup_model_full.clone();
        let fallback_pool_display = routing.fallback_pool.as_ref().map(|fb| fb.display.clone());
        let has_no_backup_at_all = !explicit_backup && fallback_pool_display.is_none();
        let picker_search_focus = self.model_picker_search.read(cx).focus_handle(cx);
        let picker_search_entity = self.model_picker_search.clone();
        let picker_scroll = self.model_picker_scroll_handle.clone();
        let picker_data = selected.model_picker.clone();
        let picker_highlighted_ix = self.model_picker_highlighted_ix;
        let picker_provider_filter = self.model_picker_provider.clone();
        let picker_target = self.model_picker_target;
        let weak_for_picker = cx.weak_entity();
        let weak_for_picker_key = cx.weak_entity();
        let weak_for_primary_seg = cx.weak_entity();
        let weak_for_backup_seg = cx.weak_entity();
        let store_for_picker = self.store.clone();
        let picker_trigger_focus = self.model_picker_trigger_focus.clone();
        let picker_is_open = self.model_picker_open;

        // 1. 一体化主/备二维模型复合触发器 + 单个 408px 二维 Popover
        let model_picker_popover = BasePopover::new("wb-model-picker-popover")
            .flex()
            .flex_1()
            .min_w(px_to_rems(356.0))
            .max_w(px_to_rems(520.0))
            .anchor(picker_anchor)
            .offset(px(8.0))
            .boundary(safe_bounds)
            .open(picker_is_open)
            .track_focus(&picker_search_focus)
            .on_position(move |resolved, _| {
                picker_last_bounds.set(Some(resolved.bounds));
            })
            .on_open_change(cx.listener(|this, open: &bool, window, cx| {
                this.set_model_picker_open(*open, window, cx);
            }))
            .trigger_with(move |is_open, _window, cx| {
                let tokens = zp_tokens(cx);
                let c = tokens.colors;
                let fonts = zp_fonts(cx);
                let border_color = if is_open { c.ink } else { c.line_strong };
                let text_color = if has_active_model { c.ink } else { c.ink_3 };
                let weak_key = weak_for_picker_key.clone();
                let weak_prim = weak_for_primary_seg.clone();
                let weak_bkp = weak_for_backup_seg.clone();
                let primary_active = is_open && picker_target == ModelPickerTarget::Primary;
                let backup_active = is_open && picker_target == ModelPickerTarget::Backup;

                h_flex()
                    .id("wb-model-picker-trigger")
                    .test_support()
                    .track_focus(&picker_trigger_focus)
                    .focus_visible(move |s| {
                        s.shadow(vec![
                            BoxShadow::new(px(0.0), px(0.0), c.ink)
                                .blur_radius(px(0.0))
                                .spread_radius(focus_stroke_width)
                                .inset(),
                        ])
                    })
                    .min_w(px_to_rems(356.0))
                    .max_w(px_to_rems(520.0))
                    .flex_1()
                    .w_full()
                    .h(tokens.height.group_header)
                    .bg(c.slab)
                    .rounded(tokens.radius.md)
                    .border_1()
                    .border_color(border_color)
                    .overflow_hidden()
                    .items_center()
                    .on_key_down(move |ev: &KeyDownEvent, window, cx| {
                        if matches!(ev.keystroke.key.as_str(), "enter" | "space") {
                            cx.stop_propagation();
                            let _ = weak_key.update(cx, |view, cx| {
                                view.set_model_picker_open(!view.model_picker_open, window, cx);
                            });
                        }
                    })
                    .on_prepaint(move |bounds, _, _| {
                        trigger_bounds_cell.set(bounds);
                    })
                    // 左半区：主模型槽
                    .child(
                        h_flex()
                            .id("wb-model-picker-primary-seg")
                            .test_support()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .px(tokens.spacing.md)
                            .gap(tokens.spacing.xs)
                            .items_center()
                            .bg(if primary_active { c.hover } else { c.slab })
                            .hover(move |s| s.bg(c.hover_on(c.slab)))
                            .active(move |s| s.bg(c.pressed_on(c.slab)))
                            .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                let _ = weak_prim.update(cx, |view, cx| {
                                    if view.model_picker_open
                                        && view.model_picker_target == ModelPickerTarget::Backup
                                    {
                                        cx.stop_propagation();
                                        view.set_model_picker_target(
                                            ModelPickerTarget::Primary,
                                            cx,
                                        );
                                    } else {
                                        view.model_picker_target = ModelPickerTarget::Primary;
                                    }
                                });
                            })
                            .child(if primary_remote_node.is_some() {
                                Icon::new(IconName::HardDrive)
                                    .size(px_to_rems(14.0))
                                    .text_color(text_color)
                                    .into_any_element()
                            } else {
                                svg()
                                    .path(provider_icon_path(&icon_source))
                                    .size(px_to_rems(14.0))
                                    .text_color(text_color)
                                    .flex_shrink_0()
                                    .into_any_element()
                            })
                            .when_some(primary_remote_node.clone(), |this, peer_id| {
                                this.child(
                                    div()
                                        .id("wb-primary-remote-node")
                                        .test_support()
                                        .min_w_0()
                                        .max_w(px_to_rems(64.0))
                                        .flex_shrink_0()
                                        .child(
                                            OverflowTooltipText::new(
                                                "wb-primary-remote-node-text",
                                                peer_id,
                                            )
                                            .role(tokens.typography.mono)
                                            .color(c.ink_3)
                                            .tooltip_enabled(!is_open),
                                        ),
                                )
                            })
                            .child(
                                OverflowTooltipText::new(
                                    "wb-model-trigger-label",
                                    active_model_display,
                                )
                                .full_text(active_model_full)
                                .role(tokens.typography.mono)
                                .color(text_color)
                                .tooltip_enabled(!is_open)
                                .flex_1(),
                            ),
                    )
                    // 中央 1px 竖向发丝分隔线
                    .child(
                        div()
                            .w(px(1.0))
                            .h(px_to_rems(16.0))
                            .bg(c.line)
                            .flex_shrink_0(),
                    )
                    // 右半区：备用模型槽（点击直接展开同一弹层的「备用模型」维度）
                    .child(
                        h_flex()
                            .id("wb-model-picker-backup-seg")
                            .test_support()
                            .w(px_to_rems(152.0))
                            .h_full()
                            .flex_shrink_0()
                            .px(tokens.spacing.sm)
                            .gap(tokens.spacing.xs)
                            .items_center()
                            .justify_between()
                            .bg(if backup_active {
                                c.hover
                            } else if explicit_backup {
                                c.slab
                            } else {
                                c.bench
                            })
                            .hover(move |s| s.bg(c.hover_on(c.slab)))
                            .active(move |s| s.bg(c.pressed_on(c.slab)))
                            .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                let _ = weak_bkp.update(cx, |view, cx| {
                                    if view.model_picker_open
                                        && view.model_picker_target == ModelPickerTarget::Primary
                                    {
                                        cx.stop_propagation();
                                        view.set_model_picker_target(ModelPickerTarget::Backup, cx);
                                    } else {
                                        view.model_picker_target = ModelPickerTarget::Backup;
                                    }
                                });
                            })
                            .child(
                                h_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .items_center()
                                    .gap(tokens.spacing.xs)
                                    .child(
                                        div()
                                            .flex_shrink_0()
                                            .whitespace_nowrap()
                                            .text_color(c.ink_3)
                                            .zp_text(tokens.typography.label, &fonts)
                                            .child("备用"),
                                    )
                                    .when(explicit_backup, |this| {
                                        let icon_src =
                                            backup_icon_source.clone().unwrap_or_default();
                                        this.child(if backup_remote_node.is_some() {
                                            Icon::new(IconName::HardDrive)
                                                .size(px_to_rems(12.0))
                                                .text_color(c.ink_2)
                                                .into_any_element()
                                        } else {
                                            svg()
                                                .path(provider_icon_path(&icon_src))
                                                .size(px_to_rems(12.0))
                                                .text_color(c.ink_2)
                                                .flex_shrink_0()
                                                .into_any_element()
                                        })
                                        .when_some(backup_remote_node.clone(), |row, peer_id| {
                                            row.child(
                                                div()
                                                    .id("wb-backup-remote-node")
                                                    .test_support()
                                                    .min_w_0()
                                                    .max_w(px_to_rems(48.0))
                                                    .flex_shrink_0()
                                                    .child(
                                                        OverflowTooltipText::new(
                                                            "wb-backup-remote-node-text",
                                                            peer_id,
                                                        )
                                                        .role(tokens.typography.mono)
                                                        .color(c.ink_3)
                                                        .tooltip_enabled(!is_open),
                                                    ),
                                            )
                                        })
                                        .child(
                                            OverflowTooltipText::new(
                                                "wb-backup-trigger-label",
                                                backup_display.clone(),
                                            )
                                            .full_text(backup_full.clone())
                                            .role(tokens.typography.mono)
                                            .color(c.ink)
                                            .tooltip_enabled(!is_open)
                                            .flex_1(),
                                        )
                                    })
                                    .when(!explicit_backup && !has_no_backup_at_all, |this| {
                                        let label = fallback_pool_display
                                            .clone()
                                            .unwrap_or_else(|| "自动".to_string());
                                        this.child(
                                            OverflowTooltipText::new(
                                                "wb-fallback-pool-label",
                                                label,
                                            )
                                            .full_text(AUTO_BACKUP_MODEL_LABEL)
                                            .role(tokens.typography.control)
                                            .color(c.ink_2)
                                            .tooltip_enabled(!is_open)
                                            .flex_1(),
                                        )
                                    })
                                    .when(has_no_backup_at_all, |this| {
                                        this.child(
                                            div()
                                                .id("wb-fallback-empty")
                                                .test_support()
                                                .flex_1()
                                                .min_w_0()
                                                .whitespace_nowrap()
                                                .text_color(c.ink_3)
                                                .zp_text(tokens.typography.label, &fonts)
                                                .child("自动"),
                                        )
                                    }),
                            )
                            .child(
                                Icon::new(if is_open {
                                    IconName::ChevronUp
                                } else {
                                    IconName::ChevronDown
                                })
                                .size(px_to_rems(12.0))
                                .text_color(c.ink_3),
                            ),
                    )
                    .into_any_element()
            })
            .content(move |_pop_state, window, pop_cx| {
                render_model_picker_popover_content(
                    ModelPickerPopoverParams {
                        data: picker_data.as_ref(),
                        search_input: &picker_search_entity,
                        scroll_handle: &picker_scroll,
                        active_provider: picker_provider_filter.as_deref(),
                        highlighted_ix: picker_highlighted_ix,
                        progress: picker_progress,
                        opacity: picker_opacity,
                        flipped_above: picker_flip_above,
                        closing: false,
                        store: &store_for_picker,
                        weak_view: &weak_for_picker,
                    },
                    window,
                    pop_cx,
                )
            });

        // 2. 固定 112px 主密钥池计量竖条 + 可用数槽位（零条件文本挤动右侧备用列）
        let primary_meter_slot = if let Some(pool) = &routing.primary_pool {
            let pool_id = pool.pool_id.clone();
            let segments = pool.segments.clone();
            let count_text = format!("{}/{}", pool.avail, pool.total);
            let count_color = match pool.tone {
                NodeStatus::Err => c.err_fg,
                NodeStatus::Warn => c.warn_fg,
                NodeStatus::Neutral | NodeStatus::Live => c.ink_3,
            };
            let tip = pool.tooltip.clone();
            let tip_delay = zp_tooltip_delay(cx);
            let store_for_pool = self.store.clone();
            let store_for_pool_key = self.store.clone();
            let click_pool_id = pool_id.clone();
            let key_pool_id = pool_id.clone();
            let meter_focus = self.pool_meter_focus.clone();

            h_flex()
                .id(SharedString::from(format!("wb-pool-meter:{pool_id}")))
                .test_support()
                .track_focus(&meter_focus)
                .focus_visible(move |s| {
                    s.shadow(vec![
                        BoxShadow::new(px(0.0), px(0.0), c.ink)
                            .blur_radius(px(0.0))
                            .spread_radius(focus_stroke_width)
                            .inset(),
                    ])
                })
                .w(px_to_rems(112.0))
                .h(tokens.height.control)
                .flex_shrink_0()
                .px(tokens.spacing.xs)
                .rounded(tokens.radius.md)
                .items_center()
                .gap(tokens.spacing.sm)
                .hover(move |s| s.bg(c.hover))
                .active(move |s| s.bg(c.pressed_on(c.bench)))
                .on_hover(|hovered, _, cx| {
                    if !*hovered {
                        zp_tooltip_mark_left(cx);
                    }
                })
                .tooltip_show_delay(tip_delay)
                .tooltip(move |window, cx| {
                    zp_tooltip_mark_shown(cx);
                    Tooltip::new(tip.clone()).build(window, cx)
                })
                .on_key_down(move |ev: &KeyDownEvent, _, cx| {
                    if matches!(ev.keystroke.key.as_str(), "enter" | "space") {
                        cx.stop_propagation();
                        store_for_pool_key.update(cx, |s, cx| {
                            s.open_pool_in_models(&key_pool_id, cx);
                        });
                    }
                })
                .on_click(move |_, _, cx| {
                    store_for_pool.update(cx, |s, cx| {
                        s.open_pool_in_models(&click_pool_id, cx);
                    });
                })
                .child(
                    MeterSegments::new(
                        SharedString::from(format!("wb-meter-seg:{pool_id}")),
                        segments,
                    )
                    .small(),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .whitespace_nowrap()
                        .text_color(count_color)
                        .zp_text(tokens.typography.mono, &fonts)
                        .zp_tabular_nums()
                        .child(count_text),
                )
                .into_any_element()
        } else {
            h_flex()
                .id("wb-pool-meter-empty")
                .test_support()
                .w(px_to_rems(112.0))
                .h(tokens.height.control)
                .flex_shrink_0()
                .px(tokens.spacing.xs)
                .items_center()
                .child(
                    div()
                        .whitespace_nowrap()
                        .text_color(c.ink_3)
                        .zp_text(tokens.typography.label, &fonts)
                        .child("无活跃密钥池"),
                )
                .into_any_element()
        };

        // 3. 悬浮「策略」Popover（锚定在右侧策略按钮，160ms ease-out 进 / 110ms ease-out 出，零工具网格纵向推挤）
        let policy_presence = Presence::new("wb-policy-popover-presence", self.policy_panel_open)
            .transition(
                Transition::new(if reduced_motion {
                    std::time::Duration::ZERO
                } else if self.policy_panel_open {
                    m.popover_enter
                } else {
                    m.popover_exit
                })
                .easing(m.gpui_ease_out()),
            )
            .sample(window, cx);
        let policy_progress = policy_presence.progress.clamp(0.0, 1.0);
        let policy_opacity = sample_leading_opacity(
            "wb-policy-popover",
            LeadingOpacitySpec {
                present: self.policy_panel_open,
                enter_dur: m.popover_enter,
                exit_dur: m.popover_exit,
                easing: m.gpui_ease_out(),
                reduced_motion,
            },
            window,
            cx,
        );

        let policy_bounds = self.policy_trigger_bounds.get();
        let policy_flip_above = policy_bounds.size.height > px(0.0)
            && (viewport.height - policy_bounds.bottom()) < px(POLICY_POPOVER_FLIP_HEIGHT_PX)
            && (policy_bounds.top() - topbar_h) > (viewport.height - policy_bounds.bottom());
        let policy_anchor = if policy_flip_above {
            Anchor::BottomRight
        } else {
            Anchor::TopRight
        };

        if let Some(ref data) = selected.policy_panel {
            self.policy_last_snapshot = Some(PolicyExitSnapshot {
                data: data.clone(),
                flipped_above: policy_flip_above,
            });
        } else if !policy_presence.should_render() {
            self.policy_last_snapshot = None;
        }

        let policy_btn_variant = if self.policy_panel_open || routing.has_policy_override {
            ZpButtonVariant::Default
        } else {
            ZpButtonVariant::Ghost
        };
        let policy_trigger_bounds_cell = self.policy_trigger_bounds.clone();
        let policy_last_bounds = self.policy_last_bounds.clone();
        let policy_data = selected.policy_panel.clone();
        let store_for_policy = self.store.clone();
        let weak_for_policy = cx.weak_entity();
        let policy_is_open = self.policy_panel_open;

        let policy_popover = BasePopover::new("wb-policy-popover")
            .anchor(policy_anchor)
            .offset(px(6.0))
            .boundary(safe_bounds)
            .open(policy_is_open)
            .on_position(move |resolved, _| {
                policy_last_bounds.set(Some(resolved.bounds));
            })
            .on_open_change(cx.listener(|this, open: &bool, _, cx| {
                this.set_policy_panel_open(*open, cx);
            }))
            .trigger_with(move |is_open, _window, _cx| {
                div()
                    .id("wb-policy-toggle-slot")
                    .test_support()
                    .flex_shrink_0()
                    .on_prepaint(move |bounds, _, _| {
                        policy_trigger_bounds_cell.set(bounds);
                    })
                    .child(
                        ZpButton::new("wb-policy-toggle")
                            .with_variant(policy_btn_variant)
                            .selected(is_open)
                            .small()
                            .icon(IconName::Settings2)
                            .label("策略"),
                    )
                    .into_any_element()
            })
            .content(move |_pop_state, _window, pop_cx| {
                render_policy_popover_content(
                    PolicyPopoverParams {
                        data: policy_data.as_ref(),
                        store: &store_for_policy,
                        weak_view: &weak_for_policy,
                        progress: policy_progress,
                        opacity: policy_opacity,
                        flipped_above: policy_flip_above,
                        closing: false,
                    },
                    pop_cx,
                )
            });

        // 退出阶段 110ms 非交互真实内容淡出（保留末帧快照内容，零空白方框 / 零焦点占位 / 零测试干扰）
        let picker_exit_ghost = (!self.model_picker_open && picker_presence.should_render())
            .then(|| {
                let bounds = self.model_picker_last_bounds.get()?;
                let snap = self.model_picker_last_snapshot.clone()?;
                Some((bounds, snap))
            })
            .flatten()
            .map(|(bounds, snap)| {
                let content = render_model_picker_popover_content(
                    ModelPickerPopoverParams {
                        data: Some(&snap.data),
                        search_input: &self.model_picker_search,
                        scroll_handle: &self.model_picker_scroll_handle,
                        active_provider: snap.provider_filter.as_deref(),
                        highlighted_ix: snap.highlighted_ix,
                        progress: picker_progress,
                        opacity: picker_opacity,
                        flipped_above: snap.flipped_above,
                        closing: true,
                        store: &self.store,
                        weak_view: &cx.weak_entity(),
                    },
                    window,
                    cx,
                );
                render_popover_exit_overlay(bounds, content)
            });
        let policy_exit_ghost = (!self.policy_panel_open && policy_presence.should_render())
            .then(|| {
                let bounds = self.policy_last_bounds.get()?;
                let snap = self.policy_last_snapshot.clone()?;
                Some((bounds, snap))
            })
            .flatten()
            .map(|(bounds, snap)| {
                let content = render_policy_popover_content(
                    PolicyPopoverParams {
                        data: Some(&snap.data),
                        store: &self.store,
                        weak_view: &cx.weak_entity(),
                        progress: policy_progress,
                        opacity: policy_opacity,
                        flipped_above: snap.flipped_above,
                        closing: true,
                    },
                    cx,
                );
                render_popover_exit_overlay(bounds, content)
            });

        h_flex()
            .id("workbench-routing-row")
            .test_support()
            .w_full()
            .h(tokens.height.grid_cell)
            .flex_shrink_0()
            .px(tokens.spacing.xl)
            .bg(c.bench)
            .border_b_1()
            .border_color(c.line)
            .items_center()
            .justify_between()
            .gap(tokens.spacing.md)
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .items_center()
                    .gap(tokens.spacing.sm)
                    .child(model_picker_popover)
                    .child(primary_meter_slot),
            )
            .child(policy_popover)
            .when_some(picker_exit_ghost, |this, ghost| this.child(ghost))
            .when_some(policy_exit_ghost, |this, ghost| this.child(ghost))
    }
}
