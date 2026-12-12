//! 运行控制台「请求记录」二级页与无状态单行视图。

use std::collections::BTreeMap;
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
use zenpie_api::TraceHop;

use super::RuntimeConsoleView;
use super::telemetry_deck::{render_telemetry_deck, summarize_trace_telemetry};
use super::trace_drawer::TraceDetailDrawer;
use crate::demo::normalize_agent_id;
use crate::federation::TraceRow;
use crate::icons::agent_icon_path;
use crate::theme::{ZpTextStyled as _, zp_fonts, zp_tokens};
use crate::tokens::px_to_rems;
use crate::ui::components::{
    FilterInput, OverflowTooltipText, SegmentItem, SegmentedUnderline, StatusTone, ZpButton,
    compact_latency_ms, responsive_drawer_width, smart_truncate_path,
};
use crate::ui::state::{DesktopModel, DesktopStore, TraceFilter};

const ALL_AGENTS_SEGMENT_ID: &str = "__all__";

fn trace_matches_agent_filter(
    row_agent: &str,
    selected_agent_id: &str,
    selected_agent_name: Option<&str>,
) -> bool {
    let norm_row = normalize_agent_id(row_agent);
    let norm_sel = normalize_agent_id(selected_agent_id);
    if !norm_sel.is_empty() && norm_row == norm_sel {
        return true;
    }
    if let Some(name) = selected_agent_name
        && (row_agent.eq_ignore_ascii_case(name) || norm_row == normalize_agent_id(name))
    {
        return true;
    }
    row_agent.eq_ignore_ascii_case(selected_agent_id)
}

/// 一跳的人话名称：远程节点带节点名，MCP 带工具名，其余用供应商或插件名。
pub(super) fn hop_display_name(hop: &TraceHop) -> String {
    match hop.target.as_str() {
        "peer" => format!("远程节点 {}", hop.peer_id.as_deref().unwrap_or("未知")),
        "mcp" => hop
            .model
            .as_deref()
            .map_or_else(|| "MCP".to_string(), |m| format!("MCP {m}")),
        _ => hop
            .provider
            .as_deref()
            .or(hop.plugin.as_deref())
            .unwrap_or(hop.target.as_str())
            .to_string(),
    }
}

/// 中文动词后接名称：名称以拉丁字母或数字开头时留一个半角空格，以中文开头时不留。
fn cn_then(verb: &str, name: &str) -> String {
    if name.starts_with(|ch: char| ch.is_ascii_alphanumeric()) {
        format!("{verb} {name}")
    } else {
        format!("{verb}{name}")
    }
}

pub(super) fn hop_failed(hop: &TraceHop) -> bool {
    hop.outcome != "ok" || hop.status.is_some_and(|s| s >= 400)
}

fn hop_failure_phrase(hop: &TraceHop) -> String {
    let name = hop_display_name(hop);
    match (hop.status, hop.outcome.as_str()) {
        (Some(code), _) => format!("{name} 返回 {code}"),
        (None, "blocked") => format!("{name} 被访问策略拦截"),
        (None, "skipped") => format!("{name} 不可用，已跳过"),
        _ => format!("{name} 请求失败"),
    }
}

/// 把一条请求记录翻译成一句原因和状态色：失败说清哪一跳返回了什么，
/// 故障转移说清从哪一跳改到了哪一跳，正常请求只给出承接方。
pub(super) fn trace_cause(row: &TraceRow) -> (String, StatusTone) {
    let tone = DesktopModel::trace_final_status_tone(row);
    let first_failed = row.hops.iter().find(|h| hop_failed(h));
    let sentence = match tone {
        StatusTone::Err => match first_failed {
            Some(hop) if row.hops.len() == 1 => format!("{}，未重试", hop_failure_phrase(hop)),
            Some(hop) => format!("{}，备用也未成功", hop_failure_phrase(hop)),
            None => row
                .error_summary
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .map_or_else(
                    || format!("返回 HTTP {}", row.status),
                    // 状态码只写在原因句里，行尾状态位统一写“失败”。
                    |summary| {
                        let code = row.status.to_string();
                        if summary.contains(&code) {
                            summary.to_string()
                        } else {
                            format!("{summary}，HTTP {code}")
                        }
                    },
                ),
        },
        StatusTone::Warn => {
            let last_hop = row.hops.last();
            let last = last_hop.map(hop_display_name);
            match (first_failed, last) {
                (Some(hop), Some(_)) if last_hop.is_some_and(|l| std::ptr::eq(l, hop)) => {
                    format!("{}，最终仍返回成功", hop_failure_phrase(hop))
                }
                (Some(hop), Some(last)) => {
                    format!("{}，{}", hop_failure_phrase(hop), cn_then("已改用", &last))
                }
                (None, Some(last)) if row.cross_zone_fallback => cn_then("已跨网络范围改用", &last),
                (None, Some(last)) => format!("经 {} 跳由 {last} 完成", row.hops.len()),
                (_, None) => "已改用备用路线".to_string(),
            }
        }
        StatusTone::Live | StatusTone::Neutral => row
            .hops
            .last()
            .map_or_else(|| row.provider.clone(), hop_display_name),
    };
    (sentence, tone)
}

/// 详情抽屉顶部的结论句。具体哪一跳返回了什么写在链路里，这里不重复状态码和节点名。
pub(super) fn trace_outcome_headline(row: &TraceRow) -> String {
    match DesktopModel::trace_final_status_tone(row) {
        StatusTone::Err if row.hops.len() > 1 => {
            format!("请求失败，{} 条路线均未成功", row.hops.len())
        }
        StatusTone::Err if row.hops.len() == 1 => "请求失败，未重试".to_string(),
        StatusTone::Err => "请求失败".to_string(),
        StatusTone::Warn => row.hops.last().map_or_else(
            || "已改用备用路线完成".to_string(),
            |last| format!("{} 完成", cn_then("已改用", &hop_display_name(last))),
        ),
        StatusTone::Live | StatusTone::Neutral => "请求成功".to_string(),
    }
}

/// 行尾固定状态位的结论词：失败、故障转移、完成。状态码只在原因句里出现一次。
pub(super) fn trace_status_label(tone: StatusTone) -> String {
    match tone {
        StatusTone::Err => "失败".to_string(),
        StatusTone::Warn => "故障转移".to_string(),
        StatusTone::Live | StatusTone::Neutral => "完成".to_string(),
    }
}

/// 单条请求记录虚拟列表行（无状态 `RenderOnce` 子视图）。
#[derive(IntoElement)]
struct TraceRowView {
    row: TraceRow,
    agent_display: String,
    is_selected: bool,
    store: Entity<DesktopStore>,
}

impl RenderOnce for TraceRowView {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let row = self.row;
        let agent_display = self.agent_display;
        let is_selected = self.is_selected;
        let (cause, tone) = trace_cause(&row);
        let status_text = trace_status_label(tone);
        let (cause_color, status_color) = match tone {
            StatusTone::Err => (c.err_fg, c.err_fg),
            StatusTone::Warn => (c.warn_fg, c.warn_fg),
            StatusTone::Live | StatusTone::Neutral => (c.ink_3, c.ink_3),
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
            .relative()
            .w_full()
            .h(tokens.height.list_row)
            .px(tokens.spacing.xl)
            .bg(bg)
            .border_b_1()
            .border_color(c.line)
            .items_center()
            .justify_between()
            .gap(tokens.spacing.lg)
            // 选中行与其他对象列表一致：实面底色加左侧 2px `ink` 竖条。
            .when(is_selected, |el| {
                el.child(
                    div()
                        .absolute()
                        .left_0()
                        .top_0()
                        .bottom_0()
                        .w(px(2.0))
                        .bg(c.ink),
                )
            })
            .when(!is_selected, |el| {
                el.hover(move |s| s.bg(c.hover_on(bg)))
                    .active(move |s| s.bg(c.pressed_on(bg)))
            })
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
                                    agent_display,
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
                                    cause,
                                )
                                .role(tokens.typography.label)
                                .color(cause_color)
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
                            .w(px_to_rems(72.0))
                            .flex()
                            .justify_end()
                            .whitespace_nowrap()
                            .text_color(status_color)
                            .zp_text(tokens.typography.label, &fonts)
                            .zp_tabular_nums()
                            .child(status_text),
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
    /// ↑↓ 移动选中请求；详情抽屉开着时原地切换到新请求。
    pub(super) fn move_trace_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        let ids = &self.visible_trace_ids;
        if ids.is_empty() {
            return;
        }
        let expanded = self
            .store
            .read(cx)
            .model()
            .expanded_trace_id()
            .map(ToString::to_string);
        let current = expanded
            .clone()
            .or_else(|| self.keyboard_selected_trace.clone());
        let next_ix = match current.and_then(|id| ids.iter().position(|x| *x == id)) {
            Some(ix) => (ix as isize + delta).clamp(0, ids.len() as isize - 1) as usize,
            None if delta >= 0 => 0,
            None => ids.len() - 1,
        };
        let next = ids[next_ix].clone();
        self.keyboard_selected_trace = Some(next.clone());
        self.trace_scroll_handle
            .scroll_to_item(next_ix, ScrollStrategy::Nearest);
        if expanded.is_some_and(|id| id != next) {
            self.store
                .update(cx, |s, cx| s.toggle_expanded_trace(&next, cx));
        }
        cx.notify();
    }

    /// 回车打开选中请求的详情；已打开时收起。
    pub(super) fn toggle_selected_trace(&mut self, cx: &mut Context<Self>) {
        let expanded = self
            .store
            .read(cx)
            .model()
            .expanded_trace_id()
            .map(ToString::to_string);
        let target = expanded.or_else(|| {
            self.keyboard_selected_trace
                .clone()
                .filter(|id| self.visible_trace_ids.contains(id))
                .or_else(|| self.visible_trace_ids.first().cloned())
        });
        if let Some(id) = target {
            self.keyboard_selected_trace = Some(id.clone());
            self.store
                .update(cx, |s, cx| s.toggle_expanded_trace(&id, cx));
        }
    }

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

        let (filter, expanded_id, agents_list, agent_display_map, agent_scoped_rows, all_rows) = {
            let model = self.store.read(cx).model();
            let agents: Vec<(String, String)> = model
                .agents()
                .iter()
                .map(|a| (a.agent_id.clone(), a.name.clone()))
                .collect();
            let mut display_map: BTreeMap<String, String> = BTreeMap::new();
            for (agent_id, name) in &agents {
                let norm_id = normalize_agent_id(agent_id);
                if !norm_id.is_empty() {
                    display_map.insert(norm_id, name.clone());
                }
                let norm_name = normalize_agent_id(name);
                if !norm_name.is_empty() {
                    display_map.entry(norm_name).or_insert_with(|| name.clone());
                }
            }
            let selected_agent_name = self.trace_agent_filter.as_deref().and_then(|sel_id| {
                agents
                    .iter()
                    .find(|(aid, _)| aid == sel_id)
                    .map(|(_, name)| name.as_str())
            });
            let scoped: Vec<TraceRow> = model
                .trace_rows()
                .iter()
                .filter(|row| match self.trace_agent_filter.as_deref() {
                    Some(agent_id) => {
                        trace_matches_agent_filter(&row.agent, agent_id, selected_agent_name)
                    }
                    None => true,
                })
                .cloned()
                .collect();
            let filtered: Vec<TraceRow> = model
                .filtered_trace_rows(&self.trace_search_query)
                .into_iter()
                .filter(|row| match self.trace_agent_filter.as_deref() {
                    Some(agent_id) => {
                        trace_matches_agent_filter(&row.agent, agent_id, selected_agent_name)
                    }
                    None => true,
                })
                .cloned()
                .collect();
            (
                model.trace_filter(),
                model.expanded_trace_id().map(ToString::to_string),
                agents,
                display_map,
                scoped,
                filtered,
            )
        };
        let deck_summary = summarize_trace_telemetry(&agent_scoped_rows);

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
        let drawer_progress = drawer_presence.progress.clamp(0.0, 1.0);
        let deck_inset = if drawer_presence.should_render() {
            responsive_drawer_width(window, cx) * drawer_progress
        } else {
            px(0.0)
        };
        let deck_available_w = (window.viewport_size().width - deck_inset).max(px(0.0));
        let deck = render_telemetry_deck(&deck_summary, deck_available_w, cx);
        let drawer_el = if let Some(snap) = active_trace {
            Some(
                TraceDetailDrawer::new(snap, false, drawer_progress, self.store.clone())
                    .into_any_element(),
            )
        } else if drawer_presence.should_render() {
            self.last_trace_snapshot.clone().map(|snap| {
                TraceDetailDrawer::new(snap, true, drawer_progress, self.store.clone())
                    .into_any_element()
            })
        } else {
            None
        };

        // 只列出有请求记录的 Agent，全部列出不截断；没有请求的 Agent 作为筛选项没有意义。
        let agents_with_traces: Vec<(String, String)> = {
            let model = self.store.read(cx).model();
            agents_list
                .iter()
                .filter(|(agent_id, name)| {
                    model
                        .trace_rows()
                        .iter()
                        .any(|row| trace_matches_agent_filter(&row.agent, agent_id, Some(name)))
                })
                .cloned()
                .collect()
        };
        let mut agent_segments = vec![SegmentItem::new(ALL_AGENTS_SEGMENT_ID, "全部 Agent")];
        for (agent_id, agent_name) in agents_with_traces {
            agent_segments.push(SegmentItem::new(
                agent_id,
                smart_truncate_path(&agent_name, 14),
            ));
        }
        let active_agent_id = self
            .trace_agent_filter
            .as_deref()
            .filter(|id| agent_segments.iter().any(|s| s.id.as_ref() == *id))
            .unwrap_or(ALL_AGENTS_SEGMENT_ID)
            .to_string();
        let active_filter_id = match filter {
            TraceFilter::All => "all",
            TraceFilter::Fallback => "fallback",
            TraceFilter::Errors => "errors",
        };
        let total_count = self.store.read(cx).model().trace_rows().len();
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
                    .overflow_hidden()
                    .items_center()
                    .gap(tokens.spacing.md)
                    .child(
                        div().flex_shrink_0().child(
                            SegmentedUnderline::new(
                                "rt-traces-filter",
                                vec![
                                    SegmentItem::new("all", "全部"),
                                    SegmentItem::new("fallback", "故障转移"),
                                    SegmentItem::new("errors", "错误"),
                                ],
                                active_filter_id,
                            )
                            .on_select(
                                move |seg: &SharedString, _, cx| {
                                    let next = match seg.as_ref() {
                                        "fallback" => TraceFilter::Fallback,
                                        "errors" => TraceFilter::Errors,
                                        _ => TraceFilter::All,
                                    };
                                    store_filter.update(cx, |s, cx| s.set_trace_filter(next, cx));
                                },
                            ),
                        ),
                    )
                    .child(
                        div().w(px_to_rems(184.0)).flex_shrink_0().child(
                            FilterInput::filter("rt-traces-search", &self.trace_search_input)
                                .prefix_icon(None),
                        ),
                    )
                    .child(
                        div().flex_1().min_w_0().overflow_hidden().child(
                            SegmentedUnderline::new(
                                "rt-traces-agent-filter",
                                agent_segments,
                                active_agent_id,
                            )
                            .on_select(cx.listener(
                                |this, seg: &SharedString, _, cx| {
                                    if seg.as_ref() == ALL_AGENTS_SEGMENT_ID {
                                        this.trace_agent_filter = None;
                                    } else {
                                        this.trace_agent_filter = Some(seg.to_string());
                                    }
                                    cx.notify();
                                },
                            )),
                        ),
                    ),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .whitespace_nowrap()
                    .text_color(c.ink_3)
                    .zp_text(tokens.typography.mono, &fonts)
                    .zp_tabular_nums()
                    // 总条数在页头；这里只在筛选生效时给出筛选后的条数。
                    .child(if all_rows.len() == total_count {
                        String::new()
                    } else {
                        format!("筛选后 {} 条", all_rows.len())
                    }),
            );

        self.visible_trace_ids = all_rows.iter().map(|r| r.request_id.clone()).collect();
        let rows_rc = Rc::new(all_rows);
        let agent_display_rc = Rc::new(agent_display_map);
        let row_count = rows_rc.len();
        let store_for_rows = self.store.clone();
        let expanded_for_rows = expanded_id.or_else(|| self.keyboard_selected_trace.clone());

        let content = if row_count == 0 {
            v_flex()
                .flex_1()
                .min_h_0()
                .w_full()
                .px(tokens.spacing.xl)
                .py(tokens.spacing.xxl)
                .gap(tokens.spacing.md)
                .items_start()
                .child(
                    div()
                        .text_color(c.ink_2)
                        .zp_text(tokens.typography.body, &fonts)
                        .child(if total_count == 0 {
                            "网关还没有收到请求。"
                        } else {
                            "没有符合筛选条件的请求。"
                        }),
                )
                .when(total_count > 0, |this| {
                    this.child(
                        ZpButton::new("rt-traces-clear-filters")
                            .small()
                            .label("清除筛选")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.trace_agent_filter = None;
                                this.trace_search_input
                                    .update(cx, |input, cx| input.set_value("", window, cx));
                                this.trace_search_query.clear();
                                this.store
                                    .update(cx, |s, cx| s.set_trace_filter(TraceFilter::All, cx));
                                cx.notify();
                            })),
                    )
                })
                .into_any_element()
        } else {
            let list = uniform_list(
                "rt-traces-virtual-list",
                row_count,
                move |range: Range<usize>, _window, _cx| {
                    range
                        .filter_map(|ix| {
                            let row = rows_rc.get(ix)?.clone();
                            let agent_display = agent_display_rc
                                .get(&normalize_agent_id(&row.agent))
                                .cloned()
                                .unwrap_or_else(|| row.agent.clone());
                            let is_selected =
                                expanded_for_rows.as_deref() == Some(row.request_id.as_str());
                            Some(TraceRowView {
                                row,
                                agent_display,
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
            // 抽屉打开时遥测让出抽屉的宽度，四个指标挤进左侧可见区域，排查单条请求时仍能看到整体健康度。
            .child(div().w_full().pr(deck_inset).child(deck))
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
                        .when(drawer_open, |el| {
                            el.on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        })
                        .child(drawer),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hop(provider: &str, status: Option<u16>, outcome: &str) -> TraceHop {
        TraceHop {
            target: "provider".into(),
            provider: Some(provider.into()),
            status,
            outcome: outcome.into(),
            ..TraceHop::default()
        }
    }

    #[test]
    fn single_failed_hop_names_the_hop_and_says_no_retry() {
        let row = TraceRow {
            status: 502,
            hops: vec![hop("zenmux", Some(502), "failed")],
            ..TraceRow::default()
        };
        let (text, tone) = trace_cause(&row);
        assert_eq!(text, "zenmux 返回 502，未重试");
        assert_eq!(tone, StatusTone::Err);
        assert_eq!(trace_status_label(tone), "失败");
        assert_eq!(trace_outcome_headline(&row), "请求失败，未重试");
    }

    #[test]
    fn fallback_names_failed_hop_and_replacement() {
        let row = TraceRow {
            status: 200,
            hops: vec![
                hop("anthropic", Some(429), "failed"),
                TraceHop {
                    target: "peer".into(),
                    peer_id: Some("corp-gpu".into()),
                    status: Some(200),
                    outcome: "ok".into(),
                    ..TraceHop::default()
                },
            ],
            ..TraceRow::default()
        };
        let (text, tone) = trace_cause(&row);
        assert_eq!(text, "anthropic 返回 429，已改用远程节点 corp-gpu");
        assert_eq!(tone, StatusTone::Warn);
        assert_eq!(trace_status_label(tone), "故障转移");
        assert_eq!(trace_outcome_headline(&row), "已改用远程节点 corp-gpu 完成");

        let to_provider = TraceRow {
            status: 200,
            hops: vec![
                hop("anthropic", Some(429), "failed"),
                hop("openai", Some(200), "ok"),
            ],
            ..TraceRow::default()
        };
        assert_eq!(
            trace_cause(&to_provider).0,
            "anthropic 返回 429，已改用 openai"
        );
        assert_eq!(trace_outcome_headline(&to_provider), "已改用 openai 完成");
    }

    #[test]
    fn blocked_hop_without_status_says_policy_blocked() {
        let row = TraceRow {
            status: 403,
            hops: vec![TraceHop {
                target: "peer".into(),
                peer_id: Some("lab".into()),
                outcome: "blocked".into(),
                ..TraceHop::default()
            }],
            ..TraceRow::default()
        };
        assert_eq!(trace_cause(&row).0, "远程节点 lab 被访问策略拦截，未重试");
    }

    #[test]
    fn success_shows_only_served_hop() {
        let row = TraceRow {
            status: 200,
            ttft_ms: Some(320),
            hops: vec![hop("openai", Some(200), "ok")],
            ..TraceRow::default()
        };
        let (text, tone) = trace_cause(&row);
        assert_eq!(text, "openai");
        assert_eq!(trace_status_label(tone), "完成");
        assert_eq!(trace_outcome_headline(&row), "请求成功");
    }
}
