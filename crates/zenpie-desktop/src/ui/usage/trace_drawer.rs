//! Right-side 520px detail drawer and hop timeline for a selected request trace.

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::{Icon, IconName};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use zenpie_api::TraceHop;

use super::requests::{
    format_effort_label, format_protocol_name, format_trace_protocol, trace_cache_hit_pct,
    trace_output_tps, trace_status_kind,
};
use super::{
    format_duration_ms, format_timestamp_full, format_token_count, requests_scroll_column,
};
use crate::federation::TraceRow;
use crate::pages::Status;
use crate::tokens::type_scale;
use crate::ui::ShellView;
use crate::ui::components::{
    c, dot, mask_account, mono, scaled_rem, status_pill, text, tonal_section, weight,
};
use crate::ui::motion::{animate_sheet_enter, state_layer_hover};

fn format_stop_reason(reason: &str) -> String {
    match reason.trim() {
        "end_turn" | "stop" | "STOP" => "正常完成".into(),
        "max_tokens" | "length" | "MAX_TOKENS" => "达到长度上限".into(),
        "tool_use" | "tool_calls" => "调用外部工具".into(),
        "content_filter" | "safety" | "SAFETY" => "触发安全过滤".into(),
        "stop_sequence" => "命中停止词".into(),
        other => other.to_string(),
    }
}

impl ShellView {
    #[inline(never)]
    pub(super) fn request_detail_sheet(&self, t: &TraceRow, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette();
        let hide_accounts = self.hide_accounts();
        let st = trace_status_kind(t);
        let req_id_copy = t.request_id.clone();

        let status_label = if (200..300).contains(&t.status) {
            format!("{} 成功", t.status)
        } else if t.status == 429 {
            "429 触发限流".into()
        } else if t.status == 499 {
            "499 已取消".into()
        } else if t.status >= 500 {
            format!("{} 服务异常", t.status)
        } else if t.status >= 400 {
            format!("{} 请求失败", t.status)
        } else {
            t.status.to_string()
        };

        let ts_label =
            format_timestamp_full(t.started_at_ms).unwrap_or_else(|| "时间未记录".to_string());

        let header = div()
            .flex_shrink_0()
            .px(px(20.))
            .py(px(16.))
            .border_b_1()
            .border_color(c(p.outline_variant()))
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(
                div()
                    .flex()
                    .items_start()
                    .justify_between()
                    .gap(px(10.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                text(type_scale::GROUP, p.text_primary, t.target.clone())
                                    .whitespace_nowrap()
                                    .overflow_hidden()
                                    .text_ellipsis(),
                            )
                            .child(status_pill(p, st, status_label)),
                    )
                    .child(
                        div()
                            .id("req-detail-close")
                            .flex_none()
                            .size(px(28.))
                            .rounded_full()
                            .cursor_pointer()
                            .hover(|d| d.bg(state_layer_hover(p, false)))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                Icon::new(IconName::Close)
                                    .size(px(15.))
                                    .text_color(c(p.text_secondary)),
                            )
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.select_trace(None, cx);
                            })),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(text(type_scale::SUB, p.text_secondary, ts_label))
                    .child(
                        Button::new("req-copy-id")
                            .label("复制请求编号")
                            .icon(IconName::Copy)
                            .ghost()
                            .compact()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(
                                    req_id_copy.clone(),
                                ));
                                if let Some(live) = &mut this.live {
                                    live.message = Some("已复制请求编号到剪贴板".into());
                                }
                                cx.notify();
                            })),
                    ),
            );

        let agent_key_val = match &t.key_id {
            Some(kid) if !kid.trim().is_empty() => {
                format!("{} · {}", t.agent, mask_account(kid, hide_accounts))
            }
            _ => t.agent.clone(),
        };
        let actual_val = t
            .actual_model
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("与请求模型一致")
            .to_string();
        let actual_changed = t
            .actual_model
            .as_deref()
            .is_some_and(|m| !m.trim().is_empty() && m != t.target);

        let served_changed = t.served_model.as_deref().is_some_and(|m| {
            !m.trim().is_empty() && m != t.actual_model.as_deref().unwrap_or(t.target.as_str())
        });
        let served_val = match t.served_model.as_deref().filter(|s| !s.trim().is_empty()) {
            Some(m) if served_changed => format!("{m}（与目标不一致）"),
            Some(m) => m.to_string(),
            None => "—".into(),
        };

        let effort_val = match t
            .reasoning_effort
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(e) => format_effort_label(e),
            None => "未指定 / 默认".into(),
        };

        let proto_val = match format_trace_protocol(t) {
            Some(s) if t.translated => format!("{s}（自动转换）"),
            Some(s) => s,
            None => "—".into(),
        };

        let stop_val = t
            .stop_reason
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(format_stop_reason)
            .unwrap_or_else(|| "—".into());

        let kv_cell = |label: &'static str, value: String, value_color: u32, is_mono: bool| {
            div()
                .w(px(214.))
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(text(type_scale::SUB, p.text_secondary, label))
                .child(if is_mono {
                    mono(value_color, value, cx)
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .text_ellipsis()
                } else {
                    text(type_scale::BODY, value_color, value)
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .text_ellipsis()
                })
        };

        let mut routing_section = tonal_section(p)
            .flex_shrink_0()
            .p(px(16.))
            .gap(px(12.))
            .child(text(type_scale::GROUP, p.text_primary, "模型与路线"))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(12.))
                    .child(kv_cell(
                        "AI 工具 / 密钥",
                        agent_key_val,
                        p.text_primary,
                        false,
                    ))
                    .child(kv_cell(
                        "模型供应商",
                        t.provider.clone(),
                        p.text_primary,
                        false,
                    ))
                    .child(kv_cell("请求模型", t.target.clone(), p.text_primary, true))
                    .child(kv_cell(
                        "实际调用模型",
                        actual_val,
                        if actual_changed {
                            p.warn
                        } else {
                            p.text_primary
                        },
                        true,
                    ))
                    .child(kv_cell(
                        "供应商返回模型",
                        served_val,
                        if served_changed {
                            p.warn
                        } else {
                            p.text_primary
                        },
                        true,
                    ))
                    .child(kv_cell("思考强度", effort_val, p.text_primary, false))
                    .child(kv_cell("接口格式", proto_val, p.text_primary, false))
                    .child(kv_cell("结束原因", stop_val, p.text_primary, false)),
            )
            .child(
                div()
                    .pt(px(8.))
                    .border_t_1()
                    .border_color(c(p.outline_variant()))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(text(type_scale::SUB, p.text_secondary, "请求编号"))
                    .child(
                        mono(p.text_secondary, t.request_id.clone(), cx)
                            .overflow_hidden()
                            .text_ellipsis(),
                    ),
            );

        if !t.translation_warnings.is_empty() {
            routing_section = routing_section.child(
                div()
                    .px(px(10.))
                    .py(px(8.))
                    .rounded(px(8.))
                    .bg(c(p.warn).opacity(if p.is_dark() { 0.14 } else { 0.08 }))
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .child(text(type_scale::SUB, p.warn, "格式转换提示"))
                    .children(
                        t.translation_warnings
                            .iter()
                            .map(|w| text(type_scale::SUB, p.text_secondary, format!("• {w}"))),
                    ),
            );
        }

        let inp_str = t
            .input_tokens
            .map_or_else(|| "—".into(), format_token_count);
        let out_str = t
            .output_tokens
            .map_or_else(|| "—".into(), format_token_count);
        let reason_str = match t.reasoning_tokens {
            Some(v) if v > 0 => format_token_count(v),
            _ if t.reasoning_observed => "已触发".into(),
            _ => "—".into(),
        };
        let cache_pct_str = trace_cache_hit_pct(t)
            .map(|pct| format!("{pct}%"))
            .unwrap_or_else(|| "—".into());

        let mini_tile = |label: &'static str, val: String, fg: u32| {
            div()
                .flex_1()
                .min_w_0()
                .p(px(10.))
                .rounded(px(10.))
                .bg(c(p.surface_container_high()))
                .flex()
                .flex_col()
                .gap(px(3.))
                .child(text(type_scale::SUB, p.text_secondary, label))
                .child(
                    div()
                        .text_size(scaled_rem(16.))
                        .font_weight(weight(600))
                        .text_color(c(fg))
                        .whitespace_nowrap()
                        .child(val),
                )
        };

        let has_trace_cache = t.cache_read_tokens.is_some() || t.cache_write_tokens.is_some();
        let mut perf_parts = Vec::new();
        if has_trace_cache {
            perf_parts.push(format!(
                "缓存读取 {}",
                t.cache_read_tokens
                    .map_or_else(|| "0".into(), format_token_count)
            ));
            perf_parts.push(format!(
                "缓存写入 {}",
                t.cache_write_tokens
                    .map_or_else(|| "0".into(), format_token_count)
            ));
        } else {
            perf_parts.push("缓存统计 —".into());
        }
        perf_parts.push(format!(
            "首字延迟 {}",
            t.ttft_ms
                .map(format_duration_ms)
                .unwrap_or_else(|| "—".into())
        ));
        perf_parts.push(format!("总耗时 {}", format_duration_ms(t.total_ms)));
        if let Some(tps) = trace_output_tps(t) {
            perf_parts.push(format!("生成速度 {tps:.1} tok/s"));
        }

        let perf_section = tonal_section(p)
            .flex_shrink_0()
            .p(px(16.))
            .gap(px(12.))
            .child(text(type_scale::GROUP, p.text_primary, "Token 与性能"))
            .child(
                div()
                    .flex()
                    .gap(px(8.))
                    .child(mini_tile("输入 Token", inp_str, p.text_primary))
                    .child(mini_tile("输出 Token", out_str, p.text_primary))
                    .child(mini_tile("思考 Token", reason_str, p.accent_text()))
                    .child(mini_tile(
                        "缓存命中",
                        cache_pct_str,
                        if trace_cache_hit_pct(t).is_some() {
                            p.ok
                        } else {
                            p.text_primary
                        },
                    )),
            )
            .child(text(
                type_scale::SUB,
                p.text_secondary,
                perf_parts.join(" · "),
            ));

        let has_tool_section = t.tools_offered.is_some()
            || !t.tool_calls.is_empty()
            || t.web_search_requests.is_some()
            || t.web_search_mode
                .as_deref()
                .is_some_and(|m| !m.trim().is_empty())
            || matches!(t.stop_reason.as_deref(), Some("tool_use" | "tool_calls"));
        let tool_section = has_tool_section.then(|| {
            let mut sec = tonal_section(p)
                .flex_shrink_0()
                .p(px(16.))
                .gap(px(10.))
                .child(text(type_scale::GROUP, p.text_primary, "工具调用"));

            let mut summary_row = div().flex().flex_wrap().gap(px(12.));
            if let Some(offered) = t.tools_offered {
                summary_row = summary_row.child(kv_cell(
                    "声明可用工具数",
                    format!("{offered} 个"),
                    p.text_primary,
                    false,
                ));
            }
            if let Some(ws_count) = t.web_search_requests {
                let ws_text = match t
                    .web_search_mode
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                {
                    Some(mode) => format!("{ws_count} 次（{mode}）"),
                    None => format!("{ws_count} 次"),
                };
                summary_row =
                    summary_row.child(kv_cell("联网搜索", ws_text, p.text_primary, false));
            } else if let Some(mode) = t
                .web_search_mode
                .as_deref()
                .filter(|s| !s.trim().is_empty())
            {
                summary_row = summary_row.child(kv_cell(
                    "联网搜索模式",
                    mode.to_string(),
                    p.text_primary,
                    false,
                ));
            }
            if t.tools_offered.is_some()
                || t.web_search_requests.is_some()
                || t.web_search_mode
                    .as_deref()
                    .is_some_and(|m| !m.trim().is_empty())
            {
                sec = sec.child(summary_row);
            }

            if t.tool_calls.is_empty() {
                let note = if matches!(t.stop_reason.as_deref(), Some("tool_use" | "tool_calls")) {
                    "本次已触发工具调用（上游未返回具体工具名明细）。"
                } else {
                    "本次请求声明了可用工具，但模型未触发工具调用。"
                };
                sec = sec.child(text(type_scale::SUB, p.text_secondary, note));
            } else {
                let mut calls_col = div().flex().flex_col().gap(px(6.));
                calls_col =
                    calls_col.child(text(type_scale::SUB, p.text_secondary, "实际触发工具"));
                for tc in &t.tool_calls {
                    let kind_label = match tc.kind.as_str() {
                        "function" | "" => "函数",
                        "custom" => "自定义",
                        "server" => "服务端",
                        other => other,
                    };
                    let count = tc.count.max(1);
                    calls_col = calls_col.child(
                        div()
                            .px(px(10.))
                            .py(px(6.))
                            .rounded(px(8.))
                            .bg(c(p.surface_container_high()))
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.))
                                    .child(
                                        mono(p.text_primary, tc.name.clone(), cx)
                                            .whitespace_nowrap()
                                            .overflow_hidden()
                                            .text_ellipsis(),
                                    )
                                    .child(
                                        div()
                                            .flex_none()
                                            .px(px(6.))
                                            .py(px(1.))
                                            .rounded(px(4.))
                                            .bg(c(p.accent).opacity(if p.is_dark() {
                                                0.16
                                            } else {
                                                0.10
                                            }))
                                            .child(text(
                                                type_scale::SUB,
                                                p.accent_text(),
                                                kind_label,
                                            )),
                                    ),
                            )
                            .child(
                                text(type_scale::SUB, p.text_secondary, format!("×{count}"))
                                    .font_weight(weight(600))
                                    .flex_none(),
                            ),
                    );
                }
                sec = sec.child(calls_col);
            }
            sec
        });

        let mut hops_section = tonal_section(p)
            .flex_shrink_0()
            .p(px(16.))
            .gap(px(10.))
            .child(text(type_scale::GROUP, p.text_primary, "转发路径"));

        if t.hops.is_empty() {
            let chain_text = if t.chain.trim().is_empty() {
                "单步直接处理".to_string()
            } else {
                t.chain.clone()
            };
            hops_section = hops_section.child(text(type_scale::SUB, p.text_secondary, chain_text));
        } else {
            let mut timeline = div().flex().flex_col();
            let count = t.hops.len();
            for (idx, hop) in t.hops.iter().enumerate() {
                timeline = timeline.child(self.trace_hop_step(hop, idx + 1 == count, cx));
            }
            hops_section = hops_section.child(timeline);
        }

        let error_section = (t.status >= 400 || t.error_summary.is_some()).then(|| {
            let summary = t
                .error_summary
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("请求返回异常状态，请检查上方转发路径中的失败步骤或查看运行日志。");
            let mut box_el = div()
                .flex_shrink_0()
                .p(px(14.))
                .rounded(px(12.))
                .bg(c(p.error).opacity(if p.is_dark() { 0.14 } else { 0.08 }))
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .child(
                            Icon::new(IconName::TriangleAlert)
                                .size(px(15.))
                                .text_color(c(p.error)),
                        )
                        .child(text(type_scale::GROUP, p.error, "错误诊断")),
                )
                .child(text(type_scale::BODY, p.text_primary, summary.to_string()));

            for hop in t.hops.iter().filter(|h| h.outcome == "failed") {
                if let Some(detail) = hop.detail.as_deref().filter(|s| !s.trim().is_empty()) {
                    let who = hop
                        .provider
                        .as_deref()
                        .or(hop.peer_id.as_deref())
                        .or(hop.plugin.as_deref())
                        .unwrap_or("服务方");
                    box_el = box_el.child(text(
                        type_scale::SUB,
                        p.text_secondary,
                        format!("{who}：{detail}"),
                    ));
                }
            }
            box_el
        });

        let body = requests_scroll_column("req-detail-scroll")
            .px(px(20.))
            .py(px(16.))
            .gap(px(14.))
            .child(routing_section)
            .child(perf_section)
            .when_some(tool_section, |d, tools| d.child(tools))
            .child(hops_section)
            .when_some(error_section, |d, err| d.child(err));

        let panel = div()
            .w(px(520.))
            .flex_none()
            .h_full()
            .min_h_0()
            .overflow_hidden()
            .bg(c(p.elevated).opacity(p.elevated_alpha))
            .border_l_1()
            .border_color(c(p.outline_variant()))
            .flex()
            .flex_col()
            .child(header)
            .child(body);

        animate_sheet_enter(
            panel,
            SharedString::from(format!("req-detail-sheet-{}", t.request_id)),
            self.reduce_motion(),
        )
    }

    fn trace_hop_step(&self, hop: &TraceHop, is_last: bool, cx: &App) -> AnyElement {
        let p = self.palette();
        let (st, outcome_cn) = match hop.outcome.as_str() {
            "ok" => (Status::Ok, "成功"),
            "skipped" => (Status::Warn, "已跳过"),
            "blocked" => (Status::Warn, "已拦截"),
            "failed" => (Status::Error, "失败"),
            other => (Status::Idle, other),
        };
        let target_label = match hop.target.as_str() {
            "peer" => format!(
                "远程服务器 · {}",
                hop.peer_id.as_deref().unwrap_or("未知服务器")
            ),
            "mcp" => "MCP 工具".to_string(),
            _ => match (hop.provider.as_deref(), hop.plugin.as_deref()) {
                (Some(prov), Some(plug)) if prov != plug => format!("{prov} ({plug})"),
                (Some(prov), _) => prov.to_string(),
                (None, Some(plug)) => plug.to_string(),
                (None, None) => "模型供应商".into(),
            },
        };

        let mut right_meta = Vec::new();
        if let Some(code) = hop.status {
            right_meta.push(format!("HTTP {code}"));
        }
        right_meta.push(format_duration_ms(hop.latency_ms));

        let mut content = div()
            .flex_1()
            .min_w_0()
            .pb(px(if is_last { 2. } else { 12. }))
            .flex()
            .flex_col()
            .gap(px(3.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child(
                                text(type_scale::BODY, p.text_primary, target_label)
                                    .font_weight(weight(500))
                                    .whitespace_nowrap()
                                    .overflow_hidden()
                                    .text_ellipsis(),
                            )
                            .child(status_pill(p, st, outcome_cn)),
                    )
                    .child(
                        mono(p.text_secondary, right_meta.join(" · "), cx)
                            .flex_none()
                            .whitespace_nowrap(),
                    ),
            );

        if let Some(model) = hop.model.as_deref().filter(|s| !s.trim().is_empty()) {
            let mut model_line = format!("模型：{model}");
            if hop.translated
                && let Some(up) = hop.upstream_protocol.as_deref()
            {
                model_line.push_str(&format!(" · 转换为 {}", format_protocol_name(up)));
            }
            content = content.child(mono(p.text_secondary, model_line, cx));
        }

        if let Some(detail) = hop.detail.as_deref().filter(|s| !s.trim().is_empty()) {
            content = content.child(text(type_scale::SUB, p.text_secondary, detail.to_string()));
        }

        if !hop.translation_warnings.is_empty() {
            content = content.child(text(
                type_scale::SUB,
                p.warn,
                format!("转换提示：{}", hop.translation_warnings.join("；")),
            ));
        }

        div()
            .flex()
            .gap(px(10.))
            .child(
                div()
                    .w(px(12.))
                    .flex_none()
                    .flex()
                    .flex_col()
                    .items_center()
                    .child(div().mt(px(6.)).child(dot(p, st)))
                    .when(!is_last, |d| {
                        d.child(
                            div()
                                .flex_1()
                                .w(px(1.))
                                .my(px(4.))
                                .bg(c(p.outline_variant())),
                        )
                    }),
            )
            .child(content)
            .into_any_element()
    }
}
