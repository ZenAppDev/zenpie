//! `PageId::Requests` (`请求记录`): orbital flow hero and compact filterable trace list.

use std::cell::Cell;

use gpui_kit::component::{Icon, IconName};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

use super::{
    effective_gen_ms, format_duration_ms, format_timestamp_hms, format_token_count,
    normalized_trace_input_tokens, requests_list_section, requests_scroll_column,
};
use crate::federation::TraceRow;
use crate::pages::Status;
use crate::tokens::type_scale;
use crate::ui::ShellView;
use crate::ui::components::{
    TABULAR_NUMS, c, dot, empty_state_card, mono, page_header_bar, scaled_rem, text, weight,
};
use crate::ui::motion::state_layer_hover;
use crate::ui::state::LiveMatrix;

thread_local! {
    static REQUEST_FILTER: Cell<usize> = const { Cell::new(0) };
}

pub(super) fn trace_output_tps(t: &TraceRow) -> Option<f64> {
    let out = t.output_tokens?;
    let gen_ms = effective_gen_ms(t.ttft_ms, t.total_ms);
    if out > 0 && gen_ms > 0 {
        Some(out as f64 / (gen_ms as f64 / 1000.0))
    } else {
        None
    }
}

pub(super) fn trace_cache_hit_pct(t: &TraceRow) -> Option<u32> {
    let read = t.cache_read_tokens?;
    let denom = normalized_trace_input_tokens(t);
    if denom == 0 || read == 0 {
        return None;
    }
    Some(
        ((read as f64 / denom as f64) * 100.0)
            .round()
            .clamp(0.0, 100.0) as u32,
    )
}

pub(super) fn trace_has_tool_call(t: &TraceRow) -> bool {
    t.kind == "mcp"
        || !t.tool_calls.is_empty()
        || matches!(t.stop_reason.as_deref(), Some("tool_use" | "tool_calls"))
}

pub(super) fn format_tool_calls_badge(t: &TraceRow) -> Option<String> {
    if !t.tool_calls.is_empty() {
        let total: u32 = t.tool_calls.iter().map(|c| c.count.max(1)).sum();
        let preview: Vec<&str> = t
            .tool_calls
            .iter()
            .take(2)
            .map(|c| c.name.as_str())
            .collect();
        let mut s = format!("工具 ×{total}: {}", preview.join(", "));
        if t.tool_calls.len() > 2 {
            s.push_str(&format!(" +{}", t.tool_calls.len() - 2));
        }
        return Some(s);
    }
    if t.kind != "mcp" && matches!(t.stop_reason.as_deref(), Some("tool_use" | "tool_calls")) {
        return Some("触发工具调用".to_string());
    }
    None
}

pub(super) fn trace_model_callout(t: &TraceRow) -> Option<String> {
    if let Some(served) = t
        .served_model
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        && served != t.target.trim()
    {
        return Some(served.to_string());
    }
    if let Some(actual) = t
        .actual_model
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        && actual != t.target.trim()
    {
        return Some(actual.to_string());
    }
    None
}

pub(super) fn trace_status_kind(t: &TraceRow) -> Status {
    if t.status >= 400 || t.error_summary.is_some() {
        if t.status == 499 {
            Status::Warn
        } else {
            Status::Error
        }
    } else if t.cross_zone_fallback
        || t.hops
            .iter()
            .any(|h| h.outcome == "failed" || h.outcome == "blocked")
    {
        Status::Warn
    } else if (200..300).contains(&t.status) {
        Status::Ok
    } else {
        Status::Idle
    }
}

pub(super) fn format_effort_label(effort: &str) -> String {
    match effort.trim().to_ascii_lowercase().as_str() {
        "off" | "none" => "off".into(),
        "minimal" => "minimal".into(),
        "low" => "low".into(),
        "medium" => "medium".into(),
        "high" => "high".into(),
        "xhigh" => "xhigh".into(),
        "max" => "max".into(),
        other => other.to_string(),
    }
}

pub(super) fn format_protocol_name(raw: &str) -> String {
    match crate::agent_sync::normalize_protocol(raw).as_str() {
        "openai_chat" => "OpenAI".into(),
        "openai_responses" => "OpenAI Responses".into(),
        "anthropic" => "Anthropic".into(),
        "gemini" => "Gemini".into(),
        "embeddings" => "Embeddings".into(),
        "rerank" => "Rerank".into(),
        "systemone" => "SystemOne".into(),
        other => other.to_string(),
    }
}

pub(super) fn format_trace_protocol(t: &TraceRow) -> Option<String> {
    let inbound = t
        .protocol
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(format_protocol_name);
    let upstream = t
        .upstream_protocol
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(format_protocol_name);
    match (inbound, upstream, t.translated) {
        (Some(a), Some(b), true) if a != b => Some(format!("{a} → {b}")),
        (Some(a), Some(b), _) if a != b => Some(format!("{a} → {b}")),
        (Some(a), _, _) => Some(a),
        (None, Some(b), _) => Some(b),
        (None, None, _) => None,
    }
}

impl ShellView {
    #[inline(never)]
    pub(super) fn live_requests_page(
        &self,
        live: &LiveMatrix,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = self.palette();
        let req_filter = REQUEST_FILTER.with(Cell::get);

        let filtered_traces: Vec<&TraceRow> = live
            .traces
            .iter()
            .filter(|t| match req_filter {
                1 => t.kind != "mcp",
                2 => trace_has_tool_call(t),
                3 => t.status >= 400 || t.error_summary.is_some(),
                _ => true,
            })
            .collect();

        let filter_ctrl = self.segmented(
            "requests-filter",
            &[
                format!("全部 ({})", live.traces.len()),
                "模型对话".to_string(),
                "工具调用".to_string(),
                "异常".to_string(),
            ],
            req_filter,
            |_this, i, _, _| {
                REQUEST_FILTER.with(|c| c.set(i));
            },
            cx,
        );

        let header = page_header_bar(
            p,
            "请求记录",
            Some("点击任意一条请求，在右侧查看完整模型路线、Token 明细与转发路径".into()),
            Some(filter_ctrl.into_any_element()),
        )
        .flex_shrink_0();

        let selected_trace = live
            .selected_trace_id
            .as_deref()
            .and_then(|id| live.traces.iter().find(|t| t.request_id == id));

        let list_body: AnyElement = if filtered_traces.is_empty() {
            empty_state_card(
                p,
                IconName::FileText,
                if live.traces.is_empty() {
                    "暂无请求记录"
                } else {
                    "当前筛选下暂无匹配请求"
                },
                if live.traces.is_empty() {
                    "当 AI 工具通过 ZenPie 发起对话或工具调用时，记录会实时出现在这里。"
                } else {
                    "切换上方筛选条件即可查看其余请求记录。"
                },
                None,
            )
            .flex_shrink_0()
            .into_any_element()
        } else {
            let mut list = requests_list_section(p);
            for (idx, trace) in filtered_traces.iter().take(120).enumerate() {
                let selected = live.selected_trace_id.as_deref() == Some(trace.request_id.as_str());
                list = list.child(self.request_compact_row(idx, trace, selected, cx));
            }
            list.into_any_element()
        };

        let flow_hero = div()
            .w_full()
            .flex_shrink_0()
            .child(self.live_flow_canvas(live, cx));

        let left_main = self
            .padded()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .overflow_hidden()
            .gap(px(14.))
            .child(header)
            .child(
                requests_scroll_column("live-requests-scroll")
                    .gap(px(14.))
                    .child(flow_hero)
                    .child(list_body),
            );

        div()
            .size_full()
            .min_h_0()
            .overflow_hidden()
            .flex()
            .child(left_main)
            .when_some(selected_trace, |d, trace| {
                d.child(self.request_detail_sheet(trace, cx))
            })
            .into_any_element()
    }

    #[inline(never)]
    fn request_compact_row(
        &self,
        idx: usize,
        t: &TraceRow,
        selected: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = self.palette();
        let req_id = t.request_id.clone();
        let st = trace_status_kind(t);
        let hover_bg = state_layer_hover(p, selected);
        let swapped = trace_model_callout(t);

        let mut line1_left = div()
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(dot(p, st))
            .child(
                text(
                    type_scale::BODY,
                    if selected {
                        p.on_primary_container()
                    } else {
                        p.text_primary
                    },
                    if t.kind == "mcp" {
                        format!("MCP · {}", t.target)
                    } else {
                        t.target.clone()
                    },
                )
                .font_weight(weight(600))
                .whitespace_nowrap()
                .overflow_hidden()
                .text_ellipsis(),
            );

        if let Some(actual_or_served) = swapped {
            line1_left = line1_left.child(
                div()
                    .flex_none()
                    .px(px(6.))
                    .py(px(1.))
                    .rounded(px(5.))
                    .bg(c(p.warn).opacity(if p.is_dark() { 0.18 } else { 0.12 }))
                    .child(
                        div()
                            .text_size(scaled_rem(12.))
                            .font_weight(weight(500))
                            .text_color(c(p.warn))
                            .whitespace_nowrap()
                            .child(format!("→ {actual_or_served}")),
                    ),
            );
        }

        if !t.provider.is_empty() && t.provider != "—" {
            line1_left = line1_left.child(
                text(
                    type_scale::SUB,
                    if selected {
                        p.on_primary_container()
                    } else {
                        p.text_secondary
                    },
                    t.provider.clone(),
                )
                .flex_none()
                .whitespace_nowrap(),
            );
        }

        if let Some(effort) = t
            .reasoning_effort
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            line1_left = line1_left.child(
                text(
                    type_scale::SUB,
                    if selected {
                        p.on_primary_container()
                    } else {
                        p.accent_text()
                    },
                    format!("思考: {}", format_effort_label(effort)),
                )
                .flex_none()
                .whitespace_nowrap(),
            );
        }

        if let Some(tool_badge) = format_tool_calls_badge(t) {
            line1_left = line1_left.child(
                div()
                    .flex_none()
                    .px(px(6.))
                    .py(px(1.))
                    .rounded(px(5.))
                    .bg(c(p.accent).opacity(if p.is_dark() { 0.18 } else { 0.11 }))
                    .child(
                        div()
                            .text_size(scaled_rem(11.5))
                            .font_weight(weight(500))
                            .text_color(c(if selected {
                                p.on_primary_container()
                            } else {
                                p.accent_text()
                            }))
                            .whitespace_nowrap()
                            .child(tool_badge),
                    ),
            );
        }

        let latency_tps = match trace_output_tps(t) {
            Some(tps) => format!("{} · {:.0} tok/s", format_duration_ms(t.total_ms), tps),
            None => format_duration_ms(t.total_ms),
        };
        let status_fg = if (200..300).contains(&t.status) {
            p.ok
        } else if t.status >= 500 {
            p.error
        } else if t.status >= 400 {
            p.warn
        } else {
            p.text_secondary
        };

        let line1_right = div()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(10.))
            .child(
                div()
                    .debug_selector(move || format!("req-row-latency-{idx}"))
                    .w(px(124.))
                    .flex_none()
                    .flex()
                    .justify_end()
                    .child(
                        div()
                            .text_size(scaled_rem(12.))
                            .font_weight(weight(500))
                            .text_color(c(if selected {
                                p.on_primary_container()
                            } else {
                                p.text_primary
                            }))
                            .font_features(TABULAR_NUMS.clone())
                            .whitespace_nowrap()
                            .child(latency_tps),
                    ),
            )
            .child(
                div()
                    .debug_selector(move || format!("req-row-status-{idx}"))
                    .w(px(46.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .px(px(7.))
                    .py(px(1.))
                    .rounded_full()
                    .bg(c(status_fg).opacity(if p.is_dark() { 0.16 } else { 0.10 }))
                    .child(
                        div()
                            .text_size(scaled_rem(12.))
                            .font_weight(weight(600))
                            .text_color(c(status_fg))
                            .font_features(TABULAR_NUMS.clone())
                            .whitespace_nowrap()
                            .child(t.status.to_string()),
                    ),
            )
            .child(
                div().w(px(14.)).flex_none().flex().justify_end().child(
                    Icon::new(IconName::ChevronRight)
                        .size(px(14.))
                        .text_color(c(p.text_tertiary())),
                ),
            );

        let mut meta_parts: Vec<String> = Vec::new();
        if let Some(hms) = format_timestamp_hms(t.started_at_ms) {
            meta_parts.push(hms);
        }
        if !t.agent.trim().is_empty() {
            meta_parts.push(t.agent.clone());
        }
        if let Some(proto) = format_trace_protocol(t) {
            meta_parts.push(proto);
        }
        if t.input_tokens.is_some() || t.output_tokens.is_some() {
            let mut tok = format!(
                "{} 入 / {} 出",
                t.input_tokens
                    .map_or_else(|| "0".into(), format_token_count),
                t.output_tokens
                    .map_or_else(|| "0".into(), format_token_count)
            );
            if let Some(r) = t.reasoning_tokens.filter(|&v| v > 0) {
                tok.push_str(&format!("（含 {} 思考）", format_token_count(r)));
            } else if t.reasoning_observed {
                tok.push_str("（含思考）");
            }
            meta_parts.push(tok);
        }
        match (
            trace_cache_hit_pct(t),
            t.cache_write_tokens.filter(|&v| v > 0),
        ) {
            (Some(pct), Some(cw)) => {
                meta_parts.push(format!("缓存 {pct}% · 写入 {}", format_token_count(cw)));
            }
            (Some(pct), None) => {
                meta_parts.push(format!("缓存 {pct}%"));
            }
            (None, Some(cw)) => {
                meta_parts.push(format!("缓存写入 {}", format_token_count(cw)));
            }
            (None, None) => {}
        }
        if let Some(ttft) = t.ttft_ms {
            meta_parts.push(format!("首字 {}", format_duration_ms(ttft)));
        }

        div()
            .id(SharedString::from(format!(
                "req-row-{idx}-{}",
                t.request_id
            )))
            .flex_shrink_0()
            .min_h(px(56.))
            .px(px(16.))
            .py(px(10.))
            .when(idx > 0, |d| {
                d.border_t_1().border_color(c(p.outline_variant()))
            })
            .when(selected, |d| {
                d.bg(c(p.primary_container()).opacity(if p.is_dark() { 0.55 } else { 0.62 }))
            })
            .hover(move |d| d.bg(hover_bg))
            .cursor_pointer()
            .flex()
            .flex_col()
            .justify_center()
            .gap(px(4.))
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .child(line1_left)
                    .child(line1_right),
            )
            .when(!meta_parts.is_empty(), |d| {
                d.child(
                    div().pl(px(15.)).child(
                        mono(
                            if selected {
                                p.on_primary_container()
                            } else {
                                p.text_secondary
                            },
                            meta_parts.join("  ·  "),
                            cx,
                        )
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .text_ellipsis(),
                    ),
                )
            })
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.select_trace(Some(req_id.clone()), cx);
            }))
            .into_any_element()
    }
}
