//! 运行控制台「请求记录」二级页与无状态单行视图。

use std::ops::Range;
use std::rc::Rc;

use gpui_kit::base::{Presence, Transition};
use gpui_kit::component::scroll::Scrollbar;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, Context, Entity, InteractiveElement as _, IntoElement, MouseButton, ParentElement as _,
    RenderOnce, ScrollStrategy, SharedString, StatefulInteractiveElement as _, Styled,
    TestSupportExt as _, Window, div, px, svg, uniform_list,
};

use super::RuntimeConsoleView;
use super::trace_drawer::TraceDetailDrawer;
use crate::federation::TraceRow;
use crate::icons::agent_icon_path;
use crate::theme::{ZpTextStyled as _, zp_fonts, zp_tokens};
use crate::tokens::px_to_rems;
use crate::ui::components::{
    FilterInput, OverflowTooltipText, SegmentItem, SegmentedUnderline, ZpButton, compact_latency_ms,
};
use crate::ui::state::{DesktopModel, DesktopStore, TraceFilter};

/// 单条请求记录虚拟列表行（无状态 `RenderOnce` 子视图）。
#[derive(IntoElement)]
struct TraceRowView {
    row: TraceRow,
    is_selected: bool,
    store: Entity<DesktopStore>,
}

impl RenderOnce for TraceRowView {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let row = self.row;
        let is_selected = self.is_selected;
        let is_err = DesktopModel::trace_is_error(&row);
        let is_fallback = DesktopModel::trace_triggered_fallback(&row);
        let status_color = if is_err {
            c.err_fg
        } else if is_fallback {
            c.warn_fg
        } else {
            c.ink_3
        };
        let dot_color = if is_err {
            c.err
        } else if is_fallback {
            c.warn
        } else {
            c.live
        };
        let bg = if is_selected { c.slab } else { c.bench };
        let req_click = row.request_id.clone();
        let store_click = self.store;
        let icon_path = agent_icon_path(&row.agent);

        h_flex()
            .id(SharedString::from(format!(
                "rt-trace-row-{}",
                row.request_id
            )))
            .test_support()
            .w_full()
            .h(tokens.height.list_row)
            .px(tokens.spacing.xl)
            .bg(bg)
            .border_b_1()
            .border_color(c.line)
            .items_center()
            .justify_between()
            .gap(tokens.spacing.lg)
            .when(!is_selected, |el| el.hover(move |s| s.bg(c.hover_on(bg))))
            .on_click(move |_, _, cx| {
                cx.stop_propagation();
                store_click.update(cx, |s, cx| {
                    s.toggle_expanded_trace(&req_click, cx);
                });
            })
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .items_center()
                    .gap(tokens.spacing.md)
                    .child(
                        div()
                            .size(px(6.0))
                            .rounded(tokens.radius.full)
                            .flex_shrink_0()
                            .bg(dot_color),
                    )
                    .child(
                        div()
                            .w(px_to_rems(68.0))
                            .flex_shrink_0()
                            .text_color(c.ink_3)
                            .zp_text(tokens.typography.mono, &fonts)
                            .zp_tabular_nums()
                            .child(DesktopModel::format_trace_hms(row.started_at_ms)),
                    )
                    .child(
                        h_flex()
                            .w(px_to_rems(132.0))
                            .flex_shrink_0()
                            .items_center()
                            .gap(tokens.spacing.xs)
                            .child(
                                svg()
                                    .path(icon_path)
                                    .size(px_to_rems(14.0))
                                    .text_color(c.ink_2)
                                    .flex_shrink_0(),
                            )
                            .child(
                                OverflowTooltipText::new(
                                    SharedString::from(format!(
                                        "rt-trace-agent-{}",
                                        row.request_id
                                    )),
                                    row.agent,
                                )
                                .role(tokens.typography.name)
                                .color(c.ink)
                                .flex_1(),
                            ),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap(tokens.spacing.xxs)
                            .child(
                                OverflowTooltipText::new(
                                    SharedString::from(format!(
                                        "rt-trace-target-{}",
                                        row.request_id
                                    )),
                                    row.target,
                                )
                                .role(tokens.typography.mono)
                                .color(c.ink)
                                .w_full(),
                            )
                            .child(
                                OverflowTooltipText::new(
                                    SharedString::from(format!("rt-trace-hops-{}", row.request_id)),
                                    row.chain,
                                )
                                .role(tokens.typography.label)
                                .color(c.ink_3)
                                .w_full(),
                            ),
                    ),
            )
            .child(
                h_flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap(tokens.spacing.md)
                    .child(
                        div()
                            .text_color(status_color)
                            .zp_text(tokens.typography.mono, &fonts)
                            .zp_tabular_nums()
                            .child(format!("HTTP {}", row.status)),
                    )
                    .child(
                        div()
                            .w(px_to_rems(58.0))
                            .flex()
                            .justify_end()
                            .text_color(c.ink_2)
                            .zp_text(tokens.typography.mono, &fonts)
                            .zp_tabular_nums()
                            .child(compact_latency_ms(row.total_ms as u32)),
                    ),
            )
    }
}

impl RuntimeConsoleView {
    pub(super) fn render_traces_tab(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let m = tokens.motion;

        // 消费待聚焦定位请求（如从天体仪点击请求进入）
        let pending_focus = self
            .store
            .update(cx, |s, cx| s.take_focused_trace_request_id(cx));

        let (filter, expanded_id, agents_list, all_rows) = {
            let model = self.store.read(cx).model();
            let filtered: Vec<TraceRow> = model
                .filtered_trace_rows(&self.trace_search_query)
                .into_iter()
                .filter(|row| match self.trace_agent_filter.as_deref() {
                    Some(agent_name) => row.agent.eq_ignore_ascii_case(agent_name),
                    None => true,
                })
                .cloned()
                .collect();
            let agents: Vec<String> = model.agents().iter().map(|a| a.name.clone()).collect();
            (
                model.trace_filter(),
                model.expanded_trace_id().map(ToString::to_string),
                agents,
                filtered,
            )
        };

        if let Some(ref target_id) = pending_focus
            && let Some(ix) = all_rows.iter().position(|r| r.request_id == *target_id)
        {
            self.trace_scroll_handle
                .scroll_to_item(ix, ScrollStrategy::Center);
        }

        let active_trace = expanded_id
            .as_deref()
            .and_then(|id| all_rows.iter().find(|r| r.request_id == id).cloned());
        let drawer_open = active_trace.is_some();
        let drawer_presence = Presence::new("rt-trace-drawer-presence", drawer_open)
            .transition(
                Transition::new(if drawer_open {
                    m.drawer_enter
                } else {
                    m.drawer_exit
                })
                .easing(m.gpui_ease_drawer()),
            )
            .sample(window, cx);
        if let Some(ref snap) = active_trace {
            self.last_trace_snapshot = Some(snap.clone());
        } else if !drawer_presence.should_render() {
            self.last_trace_snapshot = None;
        }
        let drawer_el = if let Some(snap) = active_trace {
            Some(TraceDetailDrawer::new(snap, false, self.store.clone()).into_any_element())
        } else if drawer_presence.should_render() {
            self.last_trace_snapshot.clone().map(|snap| {
                TraceDetailDrawer::new(snap, true, self.store.clone()).into_any_element()
            })
        } else {
            None
        };

        let active_filter_id = match filter {
            TraceFilter::All => "all",
            TraceFilter::Fallback => "fallback",
            TraceFilter::Errors => "errors",
        };
        let store_filter = self.store.clone();
        let toolbar = h_flex()
            .id("rt-traces-toolbar")
            .w_full()
            .h(tokens.height.topbar)
            .flex_shrink_0()
            .px(tokens.spacing.xl)
            .bg(c.bench)
            .border_b_1()
            .border_color(c.line)
            .items_center()
            .justify_between()
            .gap(tokens.spacing.md)
            .child(
                // 左侧就近聚合：状态分段 + 搜索框 + Agent 筛选
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .items_center()
                    .gap(tokens.spacing.md)
                    .child(
                        SegmentedUnderline::new(
                            "rt-traces-filter",
                            vec![
                                SegmentItem::new("all", "全部"),
                                SegmentItem::new("fallback", "故障转移"),
                                SegmentItem::new("errors", "错误"),
                            ],
                            active_filter_id,
                        )
                        .on_select(move |seg: &SharedString, _, cx| {
                            let next = match seg.as_ref() {
                                "fallback" => TraceFilter::Fallback,
                                "errors" => TraceFilter::Errors,
                                _ => TraceFilter::All,
                            };
                            store_filter.update(cx, |s, cx| s.set_trace_filter(next, cx));
                        }),
                    )
                    .child(
                        div().w(px_to_rems(200.0)).child(
                            FilterInput::filter("rt-traces-search", &self.trace_search_input)
                                .prefix_icon(None),
                        ),
                    )
                    .child(
                        h_flex()
                            .items_center()
                            .gap(tokens.spacing.xs)
                            .child(
                                ZpButton::new("rt-agent-filter-all")
                                    .ghost()
                                    .small()
                                    .selected(self.trace_agent_filter.is_none())
                                    .label("全部 Agent")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.trace_agent_filter = None;
                                        cx.notify();
                                    })),
                            )
                            .children(agents_list.into_iter().take(5).map(|name| {
                                let selected =
                                    self.trace_agent_filter.as_deref() == Some(name.as_str());
                                let name_click = name.clone();
                                ZpButton::new(SharedString::from(format!("rt-agent-filter-{name}")))
                                    .ghost()
                                    .small()
                                    .selected(selected)
                                    .label(name)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if this.trace_agent_filter.as_deref()
                                            == Some(name_click.as_str())
                                        {
                                            this.trace_agent_filter = None;
                                        } else {
                                            this.trace_agent_filter = Some(name_click.clone());
                                        }
                                        cx.notify();
                                    }))
                            })),
                    ),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .whitespace_nowrap()
                    .text_color(c.ink_3)
                    .zp_text(tokens.typography.mono, &fonts)
                    .zp_tabular_nums()
                    .child(format!("{} 条", all_rows.len())),
            );

        let rows_rc = Rc::new(all_rows);
        let row_count = rows_rc.len();
        let store_for_rows = self.store.clone();
        let expanded_for_rows = expanded_id;

        let content = if row_count == 0 {
            v_flex()
                .flex_1()
                .min_h_0()
                .w_full()
                .px(tokens.spacing.xl)
                .py(tokens.spacing.xxl)
                .gap(tokens.spacing.sm)
                .child(
                    div()
                        .text_color(c.ink_2)
                        .zp_text(tokens.typography.body, &fonts)
                        .child("当前筛选条件下暂无请求记录。"),
                )
                .into_any_element()
        } else {
            let list = uniform_list(
                "rt-traces-virtual-list",
                row_count,
                move |range: Range<usize>, _window, _cx| {
                    range
                        .filter_map(|ix| {
                            let row = rows_rc.get(ix)?.clone();
                            let is_selected =
                                expanded_for_rows.as_deref() == Some(row.request_id.as_str());
                            Some(TraceRowView {
                                row,
                                is_selected,
                                store: store_for_rows.clone(),
                            })
                        })
                        .collect()
                },
            )
            .size_full()
            .track_scroll(&self.trace_scroll_handle);

            div()
                .relative()
                .flex_1()
                .min_h_0()
                .w_full()
                .overflow_hidden()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        this.store.update(cx, |s, cx| {
                            if let Some(id) = s.model().expanded_trace_id().map(ToString::to_string)
                            {
                                s.toggle_expanded_trace(&id, cx);
                            }
                        });
                    }),
                )
                .child(list)
                .child(Scrollbar::vertical(&self.trace_scroll_handle).viewport_from_layout())
                .into_any_element()
        };

        v_flex()
            .id("rt-traces-tab")
            .relative()
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_hidden()
            .child(toolbar)
            .child(content)
            .when_some(drawer_el, |this, drawer| {
                this.child(
                    div()
                        .id("rt-trace-drawer-overlay")
                        .absolute()
                        .top_0()
                        .right_0()
                        .bottom_0()
                        .flex()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(drawer),
                )
            })
    }
}
