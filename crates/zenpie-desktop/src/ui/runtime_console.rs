//! ZenPie 桌面端全画布「运行控制台」（`RuntimeConsoleView`）。
//!
//! 承载于顶栏右侧运行状态胶囊（`• 运行中 / • 故障转移 / • 未连接`），不是左侧顶级业务页签：
//! - **顶部 86px `PageHead`**：左侧提供 `← 返回<原页面>`（支持 `⌘[` 秒回离开前现场）+ 全页唯一 `24px` 像素读数
//!   + 网关地址 / 可用密钥 / 运行时长键值，右侧内置二级分段页签 **`[ 请求记录 | 运行日志 ]`**；
//! - **`请求记录` 二级页**：左侧就近聚合状态分段（`全部` / `故障转移` / `错误`）+ Agent 快筛 + `FilterInput`，
//!   下方全宽虚拟化 `uniform_list` 展示请求时间、Agent 单色图标、目标模型/工具、跳数摘要与紧凑延迟；
//!   点击任一请求行或从天体仪点击请求记录直达时，右侧滑出 468px `DetailDrawer` 呈现完整逐跳瀑布流、复制摘要，
//!   以及一键钻取至「查看该供应商 →」/「查看该 Agent →」；
//! - **`运行日志` 二级页**：全宽视野展示日志文件列表、级别与关键词就近筛选、虚拟化日志行单击展开完整原文与 `复制该行`、
//!   复制排障摘要与打开日志目录。

use std::fmt;
use std::ops::Range;
use std::rc::Rc;

use gpui_kit::base::{Presence, Transition};
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::scroll::Scrollbar;
use gpui_kit::component::{Icon, IconName, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, AppContext as _, ClipboardItem, Context, Entity, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, MouseButton, ParentElement as _, Render, ScrollStrategy,
    SharedString, StatefulInteractiveElement as _, Styled, Subscription, TestSupportExt as _,
    UniformListScrollHandle, Window, div, px, svg, uniform_list,
};

use crate::federation::TraceRow;
use crate::icons::agent_icon_path;
use crate::theme::{ZpTextStyled as _, zp_fonts, zp_tokens};
use crate::tokens::px_to_rems;
use crate::ui::components::{
    DetailDrawer, FilterInput, OverflowTooltipText, PageHead, PageHeadKv, SegmentItem,
    SegmentedUnderline, StatusTone, ZpButton, compact_latency_ms, compact_tps_label,
    format_storage_bytes,
};
use crate::ui::state::{DesktopModel, DesktopStore, RuntimeConsoleTab, TraceFilter};
use crate::ui::state_system::FilteredLogLine;

/// 紧凑化单行日志预览（剥离 ISO 日期前缀保留时间与正文）。
fn format_compact_log_line(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.len() > 11
        && trimmed.as_bytes().get(4) == Some(&b'-')
        && trimmed.as_bytes().get(7) == Some(&b'-')
        && matches!(trimmed.as_bytes().get(10), Some(&b'T' | &b' '))
    {
        return trimmed[11..].trim_start().to_string();
    }
    trimmed.to_string()
}

fn format_uptime(secs: u64) -> String {
    let days = secs / 86_400;
    let hours = (secs % 86_400) / 3_600;
    let mins = (secs % 3_600) / 60;
    if days > 0 {
        format!("{days}d {hours}h")
    } else if hours > 0 {
        format!("{hours}h {mins}m")
    } else if mins > 0 {
        format!("{mins}m")
    } else {
        format!("{secs}s")
    }
}

/// 全画布「运行控制台」视图（`请求记录 | 运行日志`）。
pub struct RuntimeConsoleView {
    store: Entity<DesktopStore>,
    focus_handle: FocusHandle,
    trace_search_input: Entity<InputState>,
    trace_search_query: String,
    trace_agent_filter: Option<String>,
    trace_scroll_handle: UniformListScrollHandle,
    last_trace_snapshot: Option<TraceRow>,
    log_search_input: Entity<InputState>,
    log_scroll_handle: UniformListScrollHandle,
    expanded_log_index: Option<usize>,
    _subscriptions: Vec<Subscription>,
}

impl Focusable for RuntimeConsoleView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl fmt::Debug for RuntimeConsoleView {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RuntimeConsoleView").finish()
    }
}

impl RuntimeConsoleView {
    /// 构建全画布运行控制台视图。
    pub fn new(store: Entity<DesktopStore>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus_handle = cx.focus_handle().tab_stop(true);
        let trace_search_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("搜索请求 ID、模型或工具…"));
        let log_search_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("搜索日志关键词…"));

        let store_obs = cx.observe(&store, |_, _, cx| cx.notify());
        let trace_sub = cx.subscribe(&trace_search_input, |this, state, ev: &InputEvent, cx| {
            if matches!(ev, InputEvent::Change) {
                this.trace_search_query = state.read(cx).value().to_string();
                cx.notify();
            }
        });
        let log_sub = cx.subscribe(&log_search_input, |this, state, ev: &InputEvent, cx| {
            if matches!(ev, InputEvent::Change) {
                let q = state.read(cx).value().to_string();
                this.expanded_log_index = None;
                this.store.update(cx, |s, cx| s.set_log_search_query(q, cx));
            }
        });

        Self {
            store,
            focus_handle,
            trace_search_input,
            trace_search_query: String::new(),
            trace_agent_filter: None,
            trace_scroll_handle: UniformListScrollHandle::new(),
            last_trace_snapshot: None,
            log_search_input,
            log_scroll_handle: UniformListScrollHandle::new(),
            expanded_log_index: None,
            _subscriptions: vec![store_obs, trace_sub, log_sub],
        }
    }

    fn render_trace_detail_drawer(
        &self,
        row: &TraceRow,
        closing: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let req_id = row.request_id.clone();
        let summary_text = DesktopModel::format_trace_summary(row);
        let store_copy = self.store.clone();
        let store_close = self.store.clone();
        let store_agent = self.store.clone();
        let agent_for_jump = row.agent.clone();
        let first_provider = row.hops.iter().find_map(|h| h.provider.clone());
        let store_pool = self.store.clone();

        let is_err = DesktopModel::trace_is_error(row);
        let is_fallback = DesktopModel::trace_triggered_fallback(row);
        let status_color = if is_err {
            c.err_fg
        } else if is_fallback {
            c.warn_fg
        } else {
            c.live_fg
        };
        let speed_text = DesktopModel::trace_tokens_per_sec(row).map_or_else(
            || "—".to_string(),
            |tps| format!("{} tok/s", compact_tps_label(tps)),
        );
        let ttft_text = row
            .ttft_ms
            .map_or_else(|| "—".to_string(), |ms| compact_latency_ms(ms as u32));

        let mut hops_list = v_flex()
            .w_full()
            .px(tokens.spacing.xl)
            .py(tokens.spacing.lg)
            .gap(tokens.spacing.sm)
            .child(
                div()
                    .text_color(c.ink)
                    .zp_text(tokens.typography.headline, &fonts)
                    .child(format!("路由跳链（{} 跳）", row.hops.len())),
            );

        if row.hops.is_empty() {
            hops_list = hops_list.child(
                div()
                    .text_color(c.ink_3)
                    .zp_text(tokens.typography.body, &fonts)
                    .child("无多跳上游记录"),
            );
        } else {
            let max_ms = row
                .hops
                .iter()
                .map(|h| h.latency_ms)
                .max()
                .unwrap_or(1)
                .max(1);
            for (ix, hop) in row.hops.iter().enumerate() {
                let target_label = if hop.target == "peer" {
                    format!("远程节点 · {}", hop.peer_id.as_deref().unwrap_or("unknown"))
                } else {
                    hop.provider
                        .as_deref()
                        .or(hop.plugin.as_deref())
                        .unwrap_or(hop.target.as_str())
                        .to_string()
                };
                let hop_color = if hop.status == Some(429) {
                    c.warn_fg
                } else if hop.status.is_some_and(|s| s >= 400) {
                    c.err_fg
                } else {
                    c.ink
                };
                let bar_ratio = ((hop.latency_ms as f32) / (max_ms as f32)).clamp(0.08, 1.0);
                hops_list = hops_list.child(
                    v_flex()
                        .w_full()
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
                                    h_flex()
                                        .items_baseline()
                                        .gap(tokens.spacing.xs)
                                        .child(
                                            div()
                                                .text_color(c.ink_3)
                                                .zp_text(tokens.typography.mono, &fonts)
                                                .zp_tabular_nums()
                                                .child(format!("#{}", ix + 1)),
                                        )
                                        .child(
                                            div()
                                                .text_color(hop_color)
                                                .zp_text(tokens.typography.name, &fonts)
                                                .child(target_label),
                                        )
                                        .when_some(hop.status, |this, code| {
                                            this.child(
                                                div()
                                                    .text_color(hop_color)
                                                    .zp_text(tokens.typography.mono, &fonts)
                                                    .zp_tabular_nums()
                                                    .child(format!("HTTP {code}")),
                                            )
                                        }),
                                )
                                .child(
                                    div()
                                        .text_color(c.ink_2)
                                        .zp_text(tokens.typography.mono, &fonts)
                                        .zp_tabular_nums()
                                        .child(compact_latency_ms(hop.latency_ms as u32)),
                                ),
                        )
                        .child(
                            div()
                                .w_full()
                                .h(px(3.0))
                                .bg(c.line)
                                .rounded(tokens.radius.xs)
                                .child(
                                    div()
                                        .h_full()
                                        .w(gpui_kit::relative(bar_ratio))
                                        .bg(hop_color)
                                        .rounded(tokens.radius.xs),
                                ),
                        )
                        .when_some(
                            hop.detail.as_deref().filter(|s| !s.trim().is_empty()),
                            |this, detail| {
                                this.child(
                                    div()
                                        .text_color(c.ink_3)
                                        .zp_text(tokens.typography.label, &fonts)
                                        .child(detail.to_string()),
                                )
                            },
                        ),
                );
            }
        }

        let footer = h_flex()
            .w_full()
            .items_center()
            .justify_between()
            .gap(tokens.spacing.sm)
            .child(
                h_flex()
                    .items_center()
                    .gap(tokens.spacing.xs)
                    .child(
                        ZpButton::new("rt-trace-jump-agent")
                            .ghost()
                            .small()
                            .label("查看 Agent")
                            .on_click(move |_, _, cx| {
                                store_agent.update(cx, |s, cx| {
                                    s.open_agent_in_workbench(&agent_for_jump, cx);
                                });
                            }),
                    )
                    .when_some(first_provider, |this, pool_id| {
                        this.child(
                            ZpButton::new("rt-trace-jump-pool")
                                .ghost()
                                .small()
                                .label("查看供应商")
                                .on_click(move |_, _, cx| {
                                    store_pool.update(cx, |s, cx| {
                                        s.open_pool_in_models(&pool_id, cx);
                                    });
                                }),
                        )
                    }),
            )
            .child(
                ZpButton::new("rt-trace-copy-summary")
                    .small()
                    .icon(IconName::Copy)
                    .label("复制摘要")
                    .on_click(move |_, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(summary_text.clone()));
                        store_copy.update(cx, |s, cx| s.notify_trace_copied(&req_id, cx));
                    }),
            );

        DetailDrawer::new("rt-trace-detail-drawer", row.target.clone())
            .subtitle(format!("{} · {}", row.request_id, row.agent))
            .content_key(format!("trace:{}", row.request_id))
            .closing(closing)
            .footer(footer)
            .on_close(move |_, _, cx| {
                store_close.update(cx, |s, cx| {
                    if let Some(id) = s.model().expanded_trace_id().map(ToString::to_string) {
                        s.toggle_expanded_trace(&id, cx);
                    }
                });
            })
            .child(
                v_flex()
                    .w_full()
                    .px(tokens.spacing.xl)
                    .py(tokens.spacing.lg)
                    .border_b_1()
                    .border_color(c.line)
                    .gap(tokens.spacing.xs)
                    .child(
                        h_flex()
                            .w_full()
                            .justify_between()
                            .child(
                                div()
                                    .text_color(c.ink_3)
                                    .zp_text(tokens.typography.label, &fonts)
                                    .child("状态"),
                            )
                            .child(
                                div()
                                    .text_color(status_color)
                                    .zp_text(tokens.typography.mono, &fonts)
                                    .zp_tabular_nums()
                                    .child(format!("HTTP {}", row.status)),
                            ),
                    )
                    .child(
                        h_flex()
                            .w_full()
                            .justify_between()
                            .child(
                                div()
                                    .text_color(c.ink_3)
                                    .zp_text(tokens.typography.label, &fonts)
                                    .child("耗时 / 首字 / 速率"),
                            )
                            .child(
                                div()
                                    .text_color(c.ink_2)
                                    .zp_text(tokens.typography.mono, &fonts)
                                    .zp_tabular_nums()
                                    .child(format!(
                                        "{} · {} · {}",
                                        compact_latency_ms(row.total_ms as u32),
                                        ttft_text,
                                        speed_text
                                    )),
                            ),
                    )
                    .when_some(
                        row.error_summary
                            .as_deref()
                            .filter(|s| !s.trim().is_empty()),
                        |this, err| {
                            this.child(
                                div()
                                    .pt(tokens.spacing.xs)
                                    .text_color(c.err_fg)
                                    .zp_text(tokens.typography.control, &fonts)
                                    .child(err.to_string()),
                            )
                        },
                    ),
            )
            .child(hops_list)
    }

    fn render_traces_tab(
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
        let drawer_el = if let Some(ref snap) = active_trace {
            Some(
                self.render_trace_detail_drawer(snap, false, cx)
                    .into_any_element(),
            )
        } else if drawer_presence.should_render() {
            self.last_trace_snapshot.as_ref().map(|snap| {
                self.render_trace_detail_drawer(snap, true, cx)
                    .into_any_element()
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
                move |range: Range<usize>, _window, cx| {
                    let tokens = zp_tokens(cx);
                    let c = tokens.colors;
                    let fonts = zp_fonts(cx);
                    range
                        .filter_map(|ix| {
                            let row = rows_rc.get(ix)?;
                            let is_selected =
                                expanded_for_rows.as_deref() == Some(row.request_id.as_str());
                            let is_err = DesktopModel::trace_is_error(row);
                            let is_fallback = DesktopModel::trace_triggered_fallback(row);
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
                            let store_click = store_for_rows.clone();
                            let icon_path = agent_icon_path(&row.agent);
                            Some(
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
                                    .when(!is_selected, |el| {
                                        el.hover(move |s| s.bg(c.hover_on(bg)))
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
                                                    .child(DesktopModel::format_trace_hms(
                                                        row.started_at_ms,
                                                    )),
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
                                                            row.agent.clone(),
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
                                                            row.target.clone(),
                                                        )
                                                        .role(tokens.typography.mono)
                                                        .color(c.ink)
                                                        .w_full(),
                                                    )
                                                    .child(
                                                        OverflowTooltipText::new(
                                                            SharedString::from(format!(
                                                                "rt-trace-hops-{}",
                                                                row.request_id
                                                            )),
                                                            row.chain.clone(),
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
                                    ),
                            )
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

    fn render_logs_tab(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);

        let (
            files,
            loading,
            current_tail_name,
            selected_level,
            filtered_lines,
            total_lines,
            diag_summary,
        ) = {
            let model = self.store.read(cx).model();
            let (fl, tl) = model.filtered_log_lines();
            (
                model.log_files().to_vec(),
                model.is_log_tail_loading(),
                model.log_tail().map(|(f, _)| f.to_string()),
                model
                    .selected_log_level()
                    .map(|s| s.to_ascii_lowercase())
                    .unwrap_or_else(|| "all".to_string()),
                fl,
                tl,
                model.build_diagnostic_summary(),
            )
        };

        let refresh_file = current_tail_name
            .clone()
            .or_else(|| files.first().map(|f| f.name.clone()));
        let store_level = self.store.clone();
        let store_refresh = self.store.clone();
        let store_copy = self.store.clone();
        let store_dir = self.store.clone();

        let toolbar = h_flex()
            .id("rt-logs-toolbar")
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
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .items_center()
                    .gap(tokens.spacing.md)
                    .child(
                        SegmentedUnderline::new(
                            "rt-logs-level",
                            vec![
                                SegmentItem::new("all", "全部"),
                                SegmentItem::new("info", "INFO"),
                                SegmentItem::new("warn", "WARN"),
                                SegmentItem::new("error", "ERROR"),
                            ],
                            selected_level,
                        )
                        .on_select(move |lvl: &SharedString, _, cx| {
                            let target = if lvl.as_ref() == "all" {
                                None
                            } else {
                                Some(lvl.to_string())
                            };
                            store_level.update(cx, |s, cx| s.set_log_level_filter(target, cx));
                        }),
                    )
                    .child(
                        div().w(px_to_rems(180.0)).flex_shrink_0().child(
                            FilterInput::filter("rt-logs-search", &self.log_search_input)
                                .prefix_icon(None),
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
                            .text_color(c.ink_3)
                            .zp_text(tokens.typography.mono, &fonts)
                            .zp_tabular_nums()
                            .child(format!("{} / {} 行", filtered_lines.len(), total_lines)),
                    )
                    .child(
                        ZpButton::new("rt-logs-refresh")
                            .ghost()
                            .small()
                            .label("刷新")
                            .on_click(move |_, _, cx| {
                                store_refresh.update(cx, |s, cx| {
                                    s.refresh_logs_flow(refresh_file.clone(), cx);
                                });
                            }),
                    )
                    .child(
                        ZpButton::new("rt-logs-copy-summary")
                            .ghost()
                            .small()
                            .label("复制排障摘要")
                            .on_click(move |_, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(
                                    diag_summary.clone(),
                                ));
                                store_copy.update(cx, |s, cx| {
                                    s.notify_system_toast(
                                        "已复制排障摘要至剪贴板",
                                        StatusTone::Live,
                                        cx,
                                    );
                                });
                            }),
                    )
                    .child(
                        ZpButton::new("rt-logs-open-dir")
                            .ghost()
                            .small()
                            .label("日志目录")
                            .on_click(move |_, _, cx| {
                                store_dir.update(cx, |s, cx| s.open_logs_dir_flow(cx));
                            }),
                    ),
            );

        let has_real_lines = !loading && !filtered_lines.is_empty();
        let display_lines: Vec<FilteredLogLine> = if loading {
            vec![FilteredLogLine {
                text: "正在加载最新日志…".into(),
                level: "",
            }]
        } else if filtered_lines.is_empty() {
            vec![FilteredLogLine {
                text: if total_lines == 0 {
                    "暂无日志内容".into()
                } else {
                    "当前筛选条件下无匹配日志".into()
                },
                level: "",
            }]
        } else {
            filtered_lines
        };

        let expanded_ix = if has_real_lines {
            self.expanded_log_index
                .filter(|&ix| ix < display_lines.len())
        } else {
            None
        };
        let expanded_line = expanded_ix.and_then(|ix| display_lines.get(ix).cloned());
        let lines_rc = Rc::new(display_lines);
        let line_count = lines_rc.len();

        let log_list = uniform_list(
            "rt-logs-virtual-list",
            line_count,
            cx.processor(move |this, range: Range<usize>, _window, cx| {
                let tokens = zp_tokens(cx);
                let c = tokens.colors;
                let active_exp = this.expanded_log_index;
                range
                    .filter_map(|ix| {
                        let line = lines_rc.get(ix)?;
                        let text_color = match line.level {
                            "ERROR" => c.err_fg,
                            "WARN" => c.warn_fg,
                            _ => c.ink_2,
                        };
                        let is_exp = has_real_lines && active_exp == Some(ix);
                        let row_bg = if is_exp { c.slab } else { c.bench };
                        let compact = if has_real_lines {
                            format_compact_log_line(&line.text)
                        } else {
                            line.text.clone()
                        };
                        Some(
                            h_flex()
                                .id(("rt-log-line", ix))
                                .w_full()
                                .h(px_to_rems(28.0))
                                .px(tokens.spacing.xl)
                                .gap(tokens.spacing.sm)
                                .items_center()
                                .bg(row_bg)
                                .border_b_1()
                                .border_color(c.line.opacity(0.5))
                                .when(has_real_lines, |el| {
                                    el.hover(move |s| s.bg(c.hover_on(row_bg))).on_click(
                                        cx.listener(move |this, _, _, cx| {
                                            this.expanded_log_index =
                                                if this.expanded_log_index == Some(ix) {
                                                    None
                                                } else {
                                                    Some(ix)
                                                };
                                            cx.notify();
                                        }),
                                    )
                                })
                                .when(has_real_lines, |el| {
                                    el.child(
                                        Icon::new(if is_exp {
                                            IconName::ChevronDown
                                        } else {
                                            IconName::ChevronRight
                                        })
                                        .size(px_to_rems(11.0))
                                        .text_color(if is_exp { c.ink } else { c.ink_3 }),
                                    )
                                })
                                .child(
                                    OverflowTooltipText::new(
                                        ("rt-log-line-text", ix),
                                        SharedString::from(compact),
                                    )
                                    .full_text(SharedString::from(line.text.clone()))
                                    .role(tokens.typography.mono)
                                    .color(text_color)
                                    .flex_1(),
                                )
                                .into_any_element(),
                        )
                    })
                    .collect()
            }),
        )
        .size_full()
        .track_scroll(&self.log_scroll_handle);

        let expanded_detail = expanded_ix.zip(expanded_line).map(|(ix, line)| {
            let raw = line.text.clone();
            let store_cp = self.store.clone();
            v_flex()
                .id("rt-log-expanded-detail")
                .w_full()
                .flex_shrink_0()
                .px(tokens.spacing.xl)
                .py(tokens.spacing.md)
                .bg(c.slab)
                .border_t_1()
                .border_color(c.line_strong)
                .gap(tokens.spacing.xs)
                .child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .text_color(c.ink_3)
                                .zp_text(tokens.typography.label, &fonts)
                                .zp_tabular_nums()
                                .child(format!("第 {} 行完整原文", ix + 1)),
                        )
                        .child(
                            h_flex()
                                .items_center()
                                .gap(tokens.spacing.xs)
                                .child(
                                    ZpButton::new("rt-log-copy-line")
                                        .small()
                                        .icon(IconName::Copy)
                                        .label("复制该行")
                                        .on_click(move |_, _, cx| {
                                            cx.write_to_clipboard(ClipboardItem::new_string(
                                                raw.clone(),
                                            ));
                                            store_cp.update(cx, |s, cx| {
                                                s.notify_system_toast(
                                                    "已复制该行日志",
                                                    StatusTone::Live,
                                                    cx,
                                                );
                                            });
                                        }),
                                )
                                .child(
                                    ZpButton::new("rt-log-collapse")
                                        .ghost()
                                        .small()
                                        .label("收起")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.expanded_log_index = None;
                                            cx.notify();
                                        })),
                                ),
                        ),
                )
                .child(
                    div()
                        .w_full()
                        .p(tokens.spacing.sm)
                        .bg(c.bench)
                        .border_1()
                        .border_color(c.line)
                        .rounded(tokens.radius.sm)
                        .text_color(c.ink)
                        .zp_text(tokens.typography.mono, &fonts)
                        .child(line.text),
                )
        });

        let file_bar = (!files.is_empty()).then(|| {
            let store_files = self.store.clone();
            h_flex()
                .id("rt-logs-file-bar")
                .w_full()
                .h(px_to_rems(34.0))
                .flex_shrink_0()
                .px(tokens.spacing.xl)
                .bg(c.bench)
                .border_b_1()
                .border_color(c.line)
                .items_center()
                .gap(tokens.spacing.xs)
                .overflow_hidden()
                .child(
                    div()
                        .flex_shrink_0()
                        .text_color(c.ink_3)
                        .zp_text(tokens.typography.label, &fonts)
                        .child("日志文件"),
                )
                .children(files.iter().take(4).map(|f| {
                    let active = current_tail_name.as_deref() == Some(f.name.as_str());
                    let fname = f.name.clone();
                    let full_tip = format!("{} ({})", f.name, format_storage_bytes(f.size_bytes));
                    let short_name = f
                        .name
                        .strip_suffix(".log")
                        .unwrap_or(&f.name)
                        .chars()
                        .take(26)
                        .collect::<String>();
                    let label = format!("{} ({})", short_name, format_storage_bytes(f.size_bytes));
                    let store_f = store_files.clone();
                    ZpButton::new(SharedString::from(format!("rt-log-file-{}", f.name)))
                        .ghost()
                        .small()
                        .selected(active)
                        .label(label)
                        .tooltip(full_tip)
                        .on_click(move |_, _, cx| {
                            store_f.update(cx, |s, cx| {
                                s.load_log_tail_flow(fname.clone(), 200, cx);
                            });
                        })
                }))
        });

        v_flex()
            .id("rt-logs-tab")
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_hidden()
            .child(toolbar)
            .when_some(file_bar, |this, bar| this.child(bar))
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_hidden()
                    .child(log_list)
                    .child(Scrollbar::vertical(&self.log_scroll_handle).viewport_from_layout()),
            )
            .when_some(expanded_detail, |this, d| this.child(d))
    }
}

impl Render for RuntimeConsoleView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;

        let (active_tab, return_label, trace_count, endpoint, uptime, avail_keys, total_keys) = {
            let model = self.store.read(cx).model();
            let gw = model.gateway_status();
            let (av, tot) = model
                .keypools()
                .iter()
                .fold((0usize, 0usize), |(a, t), kp| {
                    let (ka, kt) = model.pool_available_key_counts(kp);
                    (a + ka, t + kt)
                });
            (
                model.runtime_console_tab(),
                model.nav_return_label().unwrap_or("工作台").to_string(),
                model.trace_rows().len(),
                gw.map(|g| g.inference_addr.clone())
                    .unwrap_or_else(|| "未连接".to_string()),
                gw.map(|g| format_uptime(g.uptime_secs))
                    .unwrap_or_else(|| "—".to_string()),
                av,
                tot,
            )
        };

        let store_back = self.store.clone();
        let store_tab = self.store.clone();
        let tab_items = vec![
            SegmentItem::new(
                RuntimeConsoleTab::Traces.id(),
                RuntimeConsoleTab::Traces.label(),
            ),
            SegmentItem::new(
                RuntimeConsoleTab::Logs.id(),
                RuntimeConsoleTab::Logs.label(),
            ),
        ];

        let head = PageHead::new(trace_count.to_string())
            .readout_unit("条实时请求记录")
            .kv(PageHeadKv::new("网关地址", endpoint))
            .kv(PageHeadKv::new(
                "可用密钥 / 运行时长",
                format!("{avail_keys} / {total_keys} · {uptime}"),
            ))
            .control(
                ZpButton::new("rt-console-back")
                    .ghost()
                    .small()
                    .icon(IconName::ArrowLeft)
                    .label(format!("返回{return_label}"))
                    .tooltip("返回离开前的页面（⌘[）")
                    .on_click(move |_, _, cx| {
                        store_back.update(cx, |s, cx| {
                            let _ = s.navigate_back(cx);
                        });
                    }),
            )
            .control(
                SegmentedUnderline::new("rt-console-tabs", tab_items, active_tab.id()).on_select(
                    move |id: &SharedString, _, cx| {
                        store_tab.update(cx, |s, cx| {
                            s.set_runtime_console_tab(RuntimeConsoleTab::from_id(id.as_ref()), cx);
                        });
                    },
                ),
            );

        let body = match active_tab {
            RuntimeConsoleTab::Traces => self.render_traces_tab(window, cx).into_any_element(),
            RuntimeConsoleTab::Logs => self.render_logs_tab(cx).into_any_element(),
        };

        v_flex()
            .id("zenpie-runtime-console")
            .test_support()
            .track_focus(&self.focus_handle)
            .size_full()
            .overflow_hidden()
            .bg(c.bench)
            .child(head)
            .child(body)
    }
}
