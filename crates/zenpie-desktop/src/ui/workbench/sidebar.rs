//! 工作台左侧 256px Agent 侧栏与拖拽排序残影视图。

use gpui_kit::assets::IconName as LucideIcon;
use gpui_kit::base::ElementExt as _;
use gpui_kit::component::scroll::Scrollbar;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Icon, IconName, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AppContext as _, Context, DragMoveEvent, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, SharedString, StatefulInteractiveElement as _, Styled,
    TestSupportExt as _, Window, div, px, svg,
};

use super::WorkbenchView;
use super::snapshot::{SidebarAgentRowData, SidebarDotKind};
use crate::icons::agent_icon_path;
use crate::theme::{ZpTextStyled as _, zp_fonts, zp_tokens};
use crate::tokens::px_to_rems;
use crate::ui::components::{
    OverflowTooltipText, ZpButton, smooth_hover_progress, smooth_lerp_hsla, zp_tooltip_delay,
    zp_tooltip_mark_left, zp_tooltip_mark_shown,
};

/// 侧栏 Agent 拖拽排序载体。
#[derive(Clone)]
struct DraggedAgentRow {
    agent_id: String,
    plugin_id: String,
    name: String,
}

/// 侧栏 Agent 拖拽时跟随光标的轻量残影芯片（遵循单色无装饰原则）。
struct DraggedAgentGhost {
    plugin_id: String,
    name: String,
}

impl Render for DraggedAgentGhost {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        h_flex()
            .w(px_to_rems(196.0))
            .h(px_to_rems(36.0))
            .px(tokens.spacing.md)
            .gap(tokens.spacing.sm)
            .rounded(tokens.radius.md)
            .bg(c.slab)
            .shadow(tokens.shadow.overlay_shadows())
            .items_center()
            .child(
                svg()
                    .path(agent_icon_path(&self.plugin_id))
                    .size(px_to_rems(14.0))
                    .text_color(c.ink)
                    .flex_shrink_0(),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(c.ink)
                    .zp_text(tokens.typography.name, &fonts)
                    .child(self.name.clone()),
            )
    }
}

impl WorkbenchView {
    pub(super) fn render_sidebar(
        &self,
        rows: &[SidebarAgentRowData],
        agents_probed: bool,
        has_custom_agent_order: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let row_count = rows.len();
        let store_for_probe = self.store.clone();
        let sidebar_row_bounds = self.sidebar_row_bounds.clone();
        let drag_drop_target = self.drag_drop_target.clone();

        let list_scroll = v_flex()
            .id("workbench-agent-list")
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.sidebar_scroll_handle)
            .on_scroll(cx.listener(|this, _, _, cx| {
                this.check_scroll_collapse(cx);
            }))
            .when(!agents_probed, |this| {
                let store_probe = store_for_probe.clone();
                this.child(
                    v_flex()
                        .id("wb-probe-gate-card")
                        .test_support()
                        .w_full()
                        .flex_shrink_0()
                        .px(tokens.spacing.xl)
                        .py(tokens.spacing.lg)
                        .gap(tokens.spacing.sm)
                        .border_b_1()
                        .border_color(c.line)
                        .bg(c.bench)
                        .child(
                            h_flex()
                                .items_center()
                                .gap(tokens.spacing.sm)
                                .child(
                                    Icon::new(IconName::Search)
                                        .size(px_to_rems(13.0))
                                        .text_color(c.ink_3),
                                )
                                .child(
                                    div()
                                        .text_color(c.ink_2)
                                        .zp_text(tokens.typography.name, &fonts)
                                        .child("尚未检测本机 Agent"),
                                ),
                        )
                        .child(
                            div()
                                .text_color(c.ink_3)
                                .zp_text(tokens.typography.label, &fonts)
                                .child(
                                    "默认不自动扫描目录或钥匙串；检测后新发现项保持「不接管」。",
                                ),
                        )
                        .child(
                            div().id("wb-probe-local-agents-slot").test_support().child(
                                ZpButton::new("wb-probe-local-agents")
                                    .ghost()
                                    .small()
                                    .icon(IconName::Search)
                                    .label("检测本机 Agent")
                                    .on_click(move |_, _, cx| {
                                        store_probe.update(cx, |s, cx| {
                                            s.probe_local_agents(cx);
                                        });
                                    }),
                            ),
                        ),
                )
            })
            .when(agents_probed && rows.is_empty(), |this| {
                this.child(
                    v_flex()
                        .w_full()
                        .flex_shrink_0()
                        .px(tokens.spacing.xl)
                        .py(tokens.spacing.xxl)
                        .gap(tokens.spacing.xs)
                        .child(
                            div()
                                .text_color(c.ink_3)
                                .zp_text(tokens.typography.body, &fonts)
                                .child("未发现本机 Agent"),
                        ),
                )
            })
            .children(rows.iter().enumerate().map(|(ix, row)| {
                let is_selected = row.is_selected;
                let is_managed = row.is_managed;
                let _ = row_count;

                let agent_id_for_click = row.agent_id.clone();
                let agent_id_for_hover = row.agent_id.clone();
                let agent_id_for_bounds = row.agent_id.clone();
                let agent_id_for_move = row.agent_id.clone();
                let agent_id_for_drop = row.agent_id.clone();
                let bounds_map_prepaint = sidebar_row_bounds.clone();
                let drop_above = drag_drop_target
                    .as_ref()
                    .is_some_and(|(tid, after)| tid == &row.agent_id && !*after);
                let drop_below = drag_drop_target
                    .as_ref()
                    .is_some_and(|(tid, after)| tid == &row.agent_id && *after);
                let drag_payload = DraggedAgentRow {
                    agent_id: row.agent_id.clone(),
                    plugin_id: row.plugin_id.clone(),
                    name: row.name.clone(),
                };
                let icon_path = agent_icon_path(&row.plugin_id);
                let row_id = SharedString::from(format!("wb-agent-row:{}", row.plugin_id));
                let is_hovered =
                    !is_selected && self.hovered_agent_id.as_deref() == Some(row.agent_id.as_str());
                let show_grip = self.hovered_agent_id.as_deref() == Some(row.agent_id.as_str());
                let hover_t = smooth_hover_progress(row_id.clone(), is_hovered, window, cx);

                let row_bg = if is_selected {
                    c.slab
                } else {
                    smooth_lerp_hsla(c.bench, c.hover_on(c.bench), hover_t)
                };
                let name_color = if is_selected {
                    c.ink
                } else if !is_managed {
                    c.ink_3
                } else {
                    smooth_lerp_hsla(c.ink_2, c.ink, hover_t)
                };
                let icon_fg = if is_selected {
                    c.ink
                } else if is_managed {
                    smooth_lerp_hsla(c.ink_2, c.ink, hover_t)
                } else {
                    c.ink_3
                };
                let sub_color = c.ink_3;

                let dot_color = match row.dot_kind {
                    SidebarDotKind::None => c.bench.opacity(0.0),
                    SidebarDotKind::Live => c.live,
                    SidebarDotKind::Warn => c.warn,
                    SidebarDotKind::Err => c.err,
                };
                let status_tip = if matches!(row.dot_kind, SidebarDotKind::None) {
                    None
                } else {
                    row.status_tooltip.clone()
                };
                let dot_tip_delay = zp_tooltip_delay(cx);

                // 固定右侧 5×5px 状态圆点槽位（零行内变宽文字挤占；平静态透明无噪声）
                let status_dot_slot = h_flex()
                    .id(SharedString::from(format!(
                        "wb-agent-dot:{}",
                        row.plugin_id
                    )))
                    .test_support()
                    .w(px_to_rems(16.0))
                    .h(px_to_rems(16.0))
                    .flex_shrink_0()
                    .items_center()
                    .justify_end()
                    .when_some(status_tip, |this, tip| {
                        this.on_hover(|hovered, _, cx| {
                            if !*hovered {
                                zp_tooltip_mark_left(cx);
                            }
                        })
                        .tooltip_show_delay(dot_tip_delay)
                        .tooltip(move |window, cx| {
                            zp_tooltip_mark_shown(cx);
                            Tooltip::new(tip.clone()).build(window, cx)
                        })
                    })
                    .child(
                        div()
                            .size(tokens.layout.status_dot_size)
                            .flex_shrink_0()
                            .rounded(tokens.radius.full)
                            .bg(dot_color),
                    );

                let name_el = OverflowTooltipText::new(
                    SharedString::from(format!("wb-agent-name:{}", row.plugin_id)),
                    row.name.clone(),
                )
                .role(tokens.typography.name)
                .color(name_color)
                .flex_1();

                let model_el = OverflowTooltipText::new(
                    SharedString::from(format!("wb-agent-model:{}", row.plugin_id)),
                    row.model_display.clone(),
                )
                .full_text(row.model_full.clone())
                .role(tokens.typography.mono)
                .color(sub_color)
                .w_full();

                h_flex()
                    .id(row_id)
                    .group("wb-agent-row")
                    .test_support()
                    .relative()
                    .w_full()
                    .h(tokens.height.list_row)
                    .flex_shrink_0()
                    .pl(tokens.spacing.md)
                    .pr(tokens.spacing.xl)
                    .bg(row_bg)
                    .items_center()
                    .gap(tokens.spacing.sm)
                    // 统一保留底部 1px 发丝线；首行永久保留 1px 顶线槽（未选中透明），彻底消除选中首行 1px 抖动
                    .border_b_1()
                    .border_color(c.line)
                    .when(ix == 0, |this| {
                        this.border_t_1().border_color(if is_selected {
                            c.line
                        } else {
                            c.bench.opacity(0.0)
                        })
                    })
                    // DESIGN.md：选中行左侧 2px `ink` 竖条，与其他列表选中指示保持一致
                    .when(is_selected, |this| {
                        this.child(
                            div()
                                .absolute()
                                .top_0()
                                .bottom_0()
                                .left_0()
                                .w(px(2.0))
                                .bg(c.ink),
                        )
                    })
                    .when(!is_selected, |this| {
                        this.active(move |s| s.bg(c.pressed_on(c.bench)))
                    })
                    .on_prepaint(move |bounds, _, _| {
                        bounds_map_prepaint
                            .borrow_mut()
                            .insert(agent_id_for_bounds.clone(), bounds);
                    })
                    .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                        this.handle_sidebar_row_hover(&agent_id_for_hover, *hovered, cx);
                    }))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.select_sidebar_agent(&agent_id_for_click, window, cx);
                    }))
                    .on_drag(drag_payload, |dragged, _, _, cx| {
                        let plugin_id = dragged.plugin_id.clone();
                        let name = dragged.name.clone();
                        cx.new(|_| DraggedAgentGhost { plugin_id, name })
                    })
                    .on_drag_move(cx.listener(
                        move |this, ev: &DragMoveEvent<DraggedAgentRow>, _, cx| {
                            if ev.drag(cx).agent_id == agent_id_for_move {
                                return;
                            }
                            let maybe_bounds = this
                                .sidebar_row_bounds
                                .borrow()
                                .get(&agent_id_for_move)
                                .copied();
                            if let Some(bounds) = maybe_bounds
                                && bounds.contains(&ev.event.position)
                            {
                                let place_after = ev.event.position.y > bounds.center().y;
                                let next = Some((agent_id_for_move.clone(), place_after));
                                if this.drag_drop_target != next {
                                    this.drag_drop_target = next;
                                    cx.notify();
                                }
                            }
                        },
                    ))
                    .on_drop(cx.listener(move |this, dragged: &DraggedAgentRow, _, cx| {
                        let place_after = this
                            .drag_drop_target
                            .as_ref()
                            .filter(|(tid, _)| tid == &agent_id_for_drop)
                            .is_some_and(|(_, after)| *after);
                        this.drag_drop_target = None;
                        this.store.update(cx, |s, cx| {
                            let _ = s.reorder_agent(
                                &dragged.agent_id,
                                &agent_id_for_drop,
                                place_after,
                                cx,
                            );
                        });
                        cx.notify();
                    }))
                    // 拖拽插入指示线（2px ink 横线，上沿或下沿）
                    .when(drop_above, |this| {
                        this.child(
                            div()
                                .absolute()
                                .top_0()
                                .left(tokens.spacing.md)
                                .right(tokens.spacing.md)
                                .h(px(2.0))
                                .bg(c.ink),
                        )
                    })
                    .when(drop_below, |this| {
                        this.child(
                            div()
                                .absolute()
                                .bottom_0()
                                .left(tokens.spacing.md)
                                .right(tokens.spacing.md)
                                .h(px(2.0))
                                .bg(c.ink),
                        )
                    })
                    // 低打扰悬停拖拽把手（平时透明保持静谧，悬停显现）
                    .child(
                        div()
                            .w(px_to_rems(10.0))
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .opacity(if show_grip { 0.8 } else { 0.0 })
                            .child(
                                Icon::new(LucideIcon::GripVertical)
                                    .size(px_to_rems(11.0))
                                    .text_color(c.ink_4),
                            ),
                    )
                    .child(
                        svg()
                            .path(icon_path)
                            .size(px_to_rems(15.0))
                            .text_color(icon_fg)
                            .flex_shrink_0(),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap(tokens.spacing.xxs)
                            .child(
                                h_flex()
                                    .w_full()
                                    .min_w_0()
                                    .items_center()
                                    .justify_between()
                                    .gap(tokens.spacing.sm)
                                    .child(name_el)
                                    .child(status_dot_slot),
                            )
                            .child(model_el),
                    )
            }));

        let list_container = div()
            .relative()
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_hidden()
            .child(list_scroll)
            .child(Scrollbar::vertical(&self.sidebar_scroll_handle).viewport_from_layout());

        let store_for_rescan = self.store.clone();
        let store_for_reset_order = self.store.clone();
        let sidebar_footer = h_flex()
            .id("workbench-sidebar-footer")
            .test_support()
            .w_full()
            .h(tokens.height.dense_row)
            .flex_shrink_0()
            .px(tokens.spacing.lg)
            .bg(c.bench)
            .border_t_1()
            .border_color(c.line)
            .items_center()
            .justify_between()
            .gap(tokens.spacing.sm)
            .child(if has_custom_agent_order {
                div()
                    .id("wb-reset-agent-order-slot")
                    .test_support()
                    .child(
                        ZpButton::new("wb-reset-agent-order")
                            .ghost()
                            .small()
                            .icon(IconName::RotateCw)
                            .label("恢复默认排序")
                            .on_click(move |_, _, cx| {
                                store_for_reset_order.update(cx, |s, cx| {
                                    let _ = s.reset_agent_order(cx);
                                });
                            }),
                    )
                    .into_any_element()
            } else {
                div().into_any_element()
            })
            .child(
                div().id("wb-rescan-slot").test_support().child(
                    ZpButton::new("wb-rescan")
                        .ghost()
                        .small()
                        .icon(IconName::RefreshCw)
                        .label("检测本机 Agent")
                        .on_click(move |_, _, cx| {
                            store_for_rescan.update(cx, |s, cx| {
                                s.probe_local_agents(cx);
                            });
                        }),
                ),
            );

        v_flex()
            .id("workbench-sidebar")
            .test_support()
            .w(tokens.layout.sidebar_width)
            .h_full()
            .flex_shrink_0()
            .bg(c.bench)
            .border_r_1()
            .border_color(c.line)
            .child(list_container)
            .child(sidebar_footer)
    }
}
