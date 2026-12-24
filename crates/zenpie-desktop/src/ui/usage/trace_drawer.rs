use super::context_card::{ContextCardInput, ContextCardState, render_context_card};
use super::mismatch::{trace_model_mismatch, trace_route_alias};
use super::requests::{
    format_effort_label, format_protocol_name, format_trace_agent, trace_cache_hit_pct,
    trace_output_tps, trace_status_kind,
};
pub use super::requests::{
    format_stop_reason, format_trace_protocol, format_translation_warning, format_web_search_mode,
    is_mcp_noise_trace,
};
use super::{
    format_billing_mode_label, format_duration_ms, format_purpose_label, format_request_usd,
    format_timestamp_full, format_token_count, format_usd,
};
use crate::federation::TraceRow;
use crate::pages::Status;
use crate::tokens::{Palette, type_scale};
use crate::ui::components::{
    ContainerDynExt, c, c_alpha, dot, hairline_h, info_pill, kv_cell, label, mask_account,
    mono_text, scroll_column, soft_badge, stat_tile, status_pill, subtle_pill, surface_card,
    weight,
};
use cpui::Ui;
use cpui_icons::IconName;
use zenpie_api::{TraceDetailDto, TraceHop};

#[derive(Default)]
pub struct TraceDrawerOutcome {
    pub close_clicked: bool,
    pub copy_request_id: Option<String>,
    pub fetch_preview: Option<(String, Option<String>, Option<String>)>,
}

pub struct TraceDrawerContext<'a> {
    pub detail: Option<&'a TraceDetailDto>,
    pub detail_loading: bool,
    pub context_window: Option<u64>,
    pub supports_reasoning: Option<bool>,
    pub card_state: &'a mut ContextCardState,
}

pub fn has_disabled_thinking_warning(t: &TraceRow) -> bool {
    t.translation_warnings
        .iter()
        .chain(t.hops.iter().flat_map(|h| h.translation_warnings.iter()))
        .any(|w| w.trim().starts_with("disabled:thinking_"))
}

pub fn format_drawer_reasoning_effort(t: &TraceRow, supports_reasoning: Option<bool>) -> String {
    if let Some(e) = t
        .reasoning_effort
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return format_effort_label(e);
    }
    if has_disabled_thinking_warning(t) {
        "已自动关闭（协议兼容保护）".into()
    } else if t.reasoning_tokens.unwrap_or(0) > 0 || t.reasoning_observed {
        "自动 / 默认开启".into()
    } else if supports_reasoning == Some(false) {
        "不支持 / 未开启".into()
    } else {
        "默认（未开启）".into()
    }
}

pub fn render_kv_cell(
    ui: &mut Ui<'_>,
    p: &Palette,
    title: &str,
    value: &str,
    value_color: u32,
    is_mono: bool,
) {
    kv_cell(ui, p, title, value, value_color, is_mono, 1);
}

pub fn render_kv_cell_spanned(
    ui: &mut Ui<'_>,
    p: &Palette,
    title: &str,
    value: &str,
    value_color: u32,
    is_mono: bool,
    span_cols: u32,
) {
    kv_cell(ui, p, title, value, value_color, is_mono, span_cols);
}

pub fn render_mini_tile(ui: &mut Ui<'_>, p: &Palette, title: &str, val: &str, fg: u32) {
    stat_tile(ui, p, title, val, fg);
}

pub fn render_trace_drawer(
    ui: &mut Ui<'_>,
    p: &Palette,
    t: &TraceRow,
    hide_accounts: bool,
    mut extra: Option<TraceDrawerContext<'_>>,
) -> TraceDrawerOutcome {
    let mut out = TraceDrawerOutcome::default();
    let st = trace_status_kind(t);
    let status_label = match t.status {
        200..300 => format!("{} 成功", t.status),
        429 => "429 触发限流".into(),
        499 => "499 已取消".into(),
        500.. => format!("{} 服务异常", t.status),
        400..500 => format!("{} 请求失败", t.status),
        s => s.to_string(),
    };
    let ts_label = format_timestamp_full(t.started_at_ms).unwrap_or_else(|| "时间未记录".into());
    let resolved_agent = format_trace_agent(&t.agent);
    let agent_display = if resolved_agent.is_empty() {
        let raw = t.agent.trim();
        if raw.is_empty() || raw == "—" {
            "直接调用"
        } else {
            raw
        }
    } else {
        resolved_agent.as_str()
    };
    let agent_key_val = match &t.key_id {
        Some(kid) if !kid.trim().is_empty() => {
            format!("{agent_display} · {}", mask_account(kid, hide_accounts))
        }
        _ => agent_display.into(),
    };
    let is_mcp = t.kind == "mcp";
    let actual_raw = t
        .actual_model
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let mcp_has_model = is_mcp && actual_raw.is_some_and(|m| !m.starts_with("tool:"));
    let actual_val = actual_raw.map(str::to_string).unwrap_or_else(|| {
        if is_mcp {
            "—"
        } else {
            "与请求模型一致"
        }
        .into()
    });
    let had_failover = t.cross_zone_fallback
        || t.hops
            .iter()
            .any(|h| matches!(h.outcome.as_str(), "failed" | "blocked"));
    let actual_changed = !is_mcp && trace_route_alias(t).is_some();
    let model_mismatch = trace_model_mismatch(t);
    let served_changed = model_mismatch.is_some();
    let served_val = match t
        .served_model
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(m) if served_changed => format!("{m}（与请求不一致）"),
        Some(m) => m.into(),
        None => "—".into(),
    };
    let header_status = if served_changed
        && (200..300).contains(&t.status)
        && t.error_summary.is_none()
        && !had_failover
    {
        Status::Ok
    } else {
        st
    };

    let detail_trace = extra
        .as_ref()
        .and_then(|c| c.detail)
        .and_then(|d| d.trace.as_ref());
    let supports_reasoning = extra.as_ref().and_then(|c| c.supports_reasoning);
    let (sixth_title, sixth_val) = if is_mcp && t.reasoning_effort.is_none() {
        (
            "调用类型",
            if mcp_has_model {
                "模型工具调用"
            } else {
                "MCPs 调用"
            }
            .into(),
        )
    } else {
        let val = match (
            detail_trace
                .and_then(|d| d.asked_effort.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty()),
            t.reasoning_effort
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty()),
        ) {
            (Some(a), Some(b)) if !a.eq_ignore_ascii_case(b) => {
                format!("{} -> {}", format_effort_label(a), format_effort_label(b))
            }
            _ => format_drawer_reasoning_effort(t, supports_reasoning),
        };
        ("思考强度", val)
    };
    let proto_val = match format_trace_protocol(t) {
        Some(s) if t.translated => format!("{s}（自动转换）"),
        Some(s) => s,
        None => "—".into(),
    };
    let span = |cond: bool| if cond { 2 } else { 1 };
    let agent_span = span(agent_key_val.chars().count() > 26 || t.provider.chars().count() > 26);
    let model_span = span(t.target.chars().count() > 26 || actual_val.chars().count() > 26);
    let served_proto_span = span(
        served_changed
            || served_val.chars().count() > 24
            || t.translated
            || proto_val.contains('→')
            || proto_val.chars().count() > 22,
    );
    let stop_val = t
        .stop_reason
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .map(format_stop_reason)
        .unwrap_or_else(|| "—".into());

    let fmt_opt_tok = |o: Option<u64>| o.map_or_else(|| "—".into(), format_token_count);
    let (inp_str, out_str) = (fmt_opt_tok(t.input_tokens), fmt_opt_tok(t.output_tokens));
    let reason_str = match t.reasoning_tokens {
        Some(v) if v > 0 => format_token_count(v),
        _ if t.reasoning_observed => "已触发".into(),
        _ => "—".into(),
    };
    let cache_pct = trace_cache_hit_pct(t);
    let cache_pct_str = cache_pct.map_or_else(|| "—".into(), |pct| format!("{pct}%"));

    let mut perf = Vec::new();
    if t.cache_read_tokens.is_some()
        || t.cache_write_tokens.is_some()
        || detail_trace.and_then(|d| d.cache_write_1h_tokens).is_some()
    {
        perf.push(format!(
            "缓存读取 {}",
            t.cache_read_tokens
                .map_or_else(|| "0".into(), format_token_count)
        ));
        perf.push(format!(
            "缓存写入 {}",
            t.cache_write_tokens
                .map_or_else(|| "0".into(), format_token_count)
        ));
        if let Some(cw1h) = detail_trace
            .and_then(|d| d.cache_write_1h_tokens)
            .filter(|&v| v > 0)
        {
            perf.push(format!("1h 缓存写 {}", format_token_count(cw1h)));
        }
    } else {
        perf.push("缓存统计 —".into());
    }
    perf.push(format!(
        "首字延迟 {}",
        t.ttft_ms.map_or_else(|| "—".into(), format_duration_ms)
    ));
    if let Some(ft) = detail_trace.and_then(|d| d.first_text_ms) {
        perf.push(format!("首正文 {}", format_duration_ms(ft)));
    }
    if let Some(g) = detail_trace.and_then(|d| d.generation_ms) {
        perf.push(format!("生成 {}", format_duration_ms(g)));
    }
    perf.push(format!("总耗时 {}", format_duration_ms(t.total_ms)));
    let tps = detail_trace
        .and_then(|d| {
            let (out, g) = (
                d.output_tokens.or(t.output_tokens)?,
                d.generation_ms.filter(|&g| g > 0)?,
            );
            (out > 0).then_some(out as f64 / (g as f64 / 1000.0))
        })
        .or_else(|| trace_output_tps(t));
    if let Some(v) = tps {
        perf.push(format!("生成速度 {v:.1} tok/s"));
    }

    let cost_summary = detail_trace.and_then(|d| {
        if t.cost_unpriced || d.has_pricing == Some(false) {
            return Some((
                "未计价 · 未匹配到模型单价（可在用量插件设置中配置模型单价）".into(),
                true,
            ));
        }
        let billed = if d.billed_cost_usd > 0.0 || d.list_cost_usd > 0.0 {
            d.billed_cost_usd
        } else {
            d.estimated_cost_usd
        };
        if billed <= 0.0 && d.list_cost_usd <= 0.0 && d.cache_saved_usd <= 0.0 {
            return None;
        }
        let mut parts = vec![format!("实付 {}", format_request_usd(billed))];
        if d.list_cost_usd > billed + 1e-6 {
            parts.push(format!("标价 {}", format_request_usd(d.list_cost_usd)));
        }
        if d.cache_saved_usd > 1e-6 {
            parts.push(format!("缓存节省 {}", format_usd(d.cache_saved_usd)));
        }
        Some((parts.join(" · "), false))
    });
    let purpose_pill = detail_trace.map(|d| {
        match d
            .purpose_tag
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(tag) => format!("{} · {tag}", format_purpose_label(d.purpose.as_str())),
            None => format_purpose_label(d.purpose.as_str()),
        }
    });
    let billing_pill = detail_trace.map(|d| format_billing_mode_label(d.billing_mode.as_str()));
    let route_info = detail_trace
        .and_then(|d| d.route_name.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|name| {
            match detail_trace
                .and_then(|d| d.route_kind.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                Some(kind) => format!("{name} ({kind})"),
                None => name.into(),
            }
        });
    let has_tool_section = t.tools_offered.is_some()
        || !t.tool_calls.is_empty()
        || t.web_search_requests.is_some()
        || t.web_search_mode
            .as_deref()
            .is_some_and(|m| !m.trim().is_empty())
        || matches!(t.stop_reason.as_deref(), Some("tool_use" | "tool_calls"));

    ui.column().w_fill().h_fill().overflow_hidden().show(|ui| {
        ui.column().w_fill().px(20.0).py(16.0).gap(8.0).show(|ui| {
            ui.row().w_fill().items_start().justify_between().gap(10.0).show(|ui| {
                ui.row().w_fill().min_w(0.0).flex_wrap().items_center().gap(8.0).show(|ui| {
                    label(ui, type_scale::GROUP, p.text_primary, &t.target).selectable();
                    status_pill(ui, p, header_status, &status_label);
                    if let Some(pl) = &purpose_pill { info_pill(ui, p, pl); }
                    if let Some(bl) = billing_pill { subtle_pill(ui, p, bl); }
                    if served_changed { status_pill(ui, p, Status::Warn, "模型不一致"); }
                });
                if ui.button("关闭").icon(IconName::Close).ghost().icon_only().tooltip("关闭详情").clicked() { out.close_clicked = true; }
            });
            ui.row().w_fill().flex_wrap().items_center().justify_between().gap(8.0).show(|ui| {
                label(ui, type_scale::SUB, p.text_secondary, &ts_label).tabular_nums(true);
                if ui.button("复制请求编号").icon(IconName::Copy).ghost().clicked() { out.copy_request_id = Some(t.request_id.clone()); }
            });
        });
        hairline_h(ui, p);

        scroll_column(ui).px(20.0).py(16.0).gap(14.0).show(|ui| {
            surface_card(ui, p).p(16.0).gap(12.0).show(|ui| {
                label(ui, type_scale::GROUP, p.text_primary, if is_mcp { "工具与模型路线" } else { "模型与路线" });
                ui.grid_cols(2).w_fill().gap(12.0).items_start().show(|ui| {
                    kv_cell(ui, p, "AI 工具 / 密钥", &agent_key_val, p.text_primary, false, agent_span);
                    kv_cell(ui, p, if is_mcp && !mcp_has_model { "执行服务" } else { "模型供应商" }, &t.provider, p.text_primary, false, agent_span);
                    kv_cell(ui, p, if is_mcp { "调用工具" } else { "请求模型" }, &t.target, p.text_primary, true, model_span);
                    kv_cell(ui, p, if is_mcp && !mcp_has_model { "工具标识" } else { "实际调用模型" }, &actual_val, if actual_changed && had_failover { p.warn } else { p.text_primary }, true, model_span);
                    kv_cell(ui, p, sixth_title, &sixth_val, p.text_primary, false, 1);
                    kv_cell(ui, p, "结束原因", &stop_val, p.text_primary, false, 1);
                    kv_cell(ui, p, "供应商返回模型", &served_val, if served_changed { p.warn } else { p.text_primary }, true, served_proto_span);
                    kv_cell(ui, p, "接口协议", &proto_val, p.text_primary, false, served_proto_span);
                    if let Some(rv) = &route_info { kv_cell(ui, p, "命中路由", rv, p.text_primary, true, 1); }
                });
                hairline_h(ui, p);
                ui.row().w_fill().flex_wrap().items_center().justify_between().gap(8.0).show(|ui| {
                    label(ui, type_scale::SUB, p.text_secondary, "请求编号");
                    mono_text(ui, p.text_secondary, &t.request_id).selectable();
                });
                if let Some(mm) = &model_mismatch {
                    ui.column().w_fill().px(12.0).py(10.0).rounded(8.0).bg(c_alpha(p.warn, if p.is_dark() { 0.16 } else { 0.10 })).gap(4.0).show(|ui| {
                        ui.row().items_center().gap(6.0).show(|ui| {
                            ui.icon(IconName::Warning).size(14.0).text_color(c(p.warn));
                            label(ui, type_scale::SUB, p.warn, "模型不一致警告").font_weight(weight(600));
                        });
                        label(ui, type_scale::SUB, p.text_primary, format!("请求目标模型为 {}，但服务商实际返回了 {}。对方可能自动替换或切换了其他模型，请核实该渠道。", mm.expected, mm.served)).w_fill();
                    });
                }
                if !t.translation_warnings.is_empty() {
                    ui.column().w_fill().px(10.0).py(8.0).rounded(8.0).bg(c_alpha(p.warn, if p.is_dark() { 0.14 } else { 0.08 })).gap(3.0).show(|ui| {
                        label(ui, type_scale::SUB, p.warn, "协议转换提示");
                        for w in &t.translation_warnings { label(ui, type_scale::SUB, p.text_secondary, format!("• {}", format_translation_warning(w))); }
                    });
                }
            });

            surface_card(ui, p).p(16.0).gap(12.0).show(|ui| {
                label(ui, type_scale::GROUP, p.text_primary, "Token 与性能");
                ui.grid(104.0).w_fill().gap(8.0).show(|ui| {
                    stat_tile(ui, p, "输入 Token", &inp_str, p.text_primary);
                    stat_tile(ui, p, "输出 Token", &out_str, p.text_primary);
                    stat_tile(ui, p, "思考 Token", &reason_str, p.accent_text());
                    stat_tile(ui, p, "缓存命中", &cache_pct_str, if cache_pct.is_some() { p.ok } else { p.text_primary });
                });
                label(ui, type_scale::SUB, p.text_secondary, perf.join(" · ")).w_fill().tabular_nums(true);
                if let Some((line, warn)) = &cost_summary {
                    label(ui, type_scale::SUB, if *warn { p.warn } else { p.ok }, line).w_fill().tabular_nums(true);
                }
            });

            if let Some(ctx) = extra.as_mut() {
                ctx.card_state.reset_for_request(&t.request_id);
                if let Some(breakdown) = ctx.detail.and_then(|d| d.trace.as_ref()).and_then(|tr| tr.context_breakdown.as_ref()).filter(|b| b.tokens > 0 || !b.parts.is_empty()) {
                    let card_out = render_context_card(ui, p, &ContextCardInput {
                        request_id: &t.request_id, breakdown, context_window: ctx.context_window,
                        input_tokens: t.input_tokens, cache_read_tokens: t.cache_read_tokens, cache_write_tokens: t.cache_write_tokens,
                    }, ctx.card_state);
                    if card_out.fetch_preview.is_some() { out.fetch_preview = card_out.fetch_preview; }
                } else if ctx.detail_loading {
                    surface_card(ui, p).p(14.0).show(|ui| { label(ui, type_scale::SUB, p.text_secondary, "正在加载上下文窗口构成与明细…"); });
                }
            }

            if has_tool_section {
                surface_card(ui, p).p(16.0).gap(10.0).show(|ui| {
                    label(ui, type_scale::GROUP, p.text_primary, "工具调用");
                    if t.tools_offered.is_some() || t.web_search_requests.is_some() || t.web_search_mode.as_deref().is_some_and(|m| !m.trim().is_empty()) {
                        ui.grid_cols(2).w_fill().gap(12.0).items_start().show(|ui| {
                            if let Some(n) = t.tools_offered { kv_cell(ui, p, "声明可用工具数", &format!("{n} 个"), p.text_primary, false, 1); }
                            if let Some(cnt) = t.web_search_requests {
                                let txt = match t.web_search_mode.as_deref().filter(|s| !s.trim().is_empty()) {
                                    Some(m) => format!("{cnt} 次（{}）", format_web_search_mode(m)),
                                    None => format!("{cnt} 次"),
                                };
                                kv_cell(ui, p, "联网搜索", &txt, p.text_primary, false, 1);
                            } else if let Some(m) = t.web_search_mode.as_deref().filter(|s| !s.trim().is_empty()) {
                                kv_cell(ui, p, "联网搜索方式", &format_web_search_mode(m), p.text_primary, false, 1);
                            }
                        });
                    }
                    if t.tool_calls.is_empty() {
                        let note = if matches!(t.stop_reason.as_deref(), Some("tool_use" | "tool_calls")) {
                            "本次已触发工具调用（服务商未返回具体工具名明细）。"
                        } else {
                            "本次请求声明了可用工具，但模型未触发工具调用。"
                        };
                        label(ui, type_scale::SUB, p.text_secondary, note);
                    } else {
                        ui.column().w_fill().gap(6.0).show(|ui| {
                            label(ui, type_scale::SUB, p.text_secondary, "实际触发工具");
                            for tc in &t.tool_calls {
                                let kind_lbl = match tc.kind.as_str() { "function" | "" => "函数", "custom" => "自定义", "server" => "服务端", other => other };
                                ui.row().w_fill().px(10.0).py(6.0).rounded(8.0).bg(c(p.surface_container_high())).items_center().justify_between().gap(8.0).show(|ui| {
                                    ui.row().w_fill().min_w(0.0).flex_wrap().items_center().gap(8.0).show(|ui| {
                                        mono_text(ui, p.text_primary, &tc.name).selectable();
                                        soft_badge(ui, p, p.accent_text(), kind_lbl);
                                    });
                                    label(ui, type_scale::SUB, p.text_secondary, format!("×{}", tc.count.max(1))).font_weight(weight(600)).tabular_nums(true);
                                });
                            }
                        });
                    }
                });
            }

            surface_card(ui, p).p(16.0).gap(10.0).show(|ui| {
                label(ui, type_scale::GROUP, p.text_primary, "转发路径");
                if t.hops.is_empty() {
                    label(ui, type_scale::SUB, p.text_secondary, if t.chain.trim().is_empty() { "单步直接处理" } else { t.chain.as_str() });
                } else {
                    let count = t.hops.len();
                    ui.column().w_fill().show(|ui| {
                        for (idx, hop) in t.hops.iter().enumerate() { render_trace_hop_step(ui, p, hop, idx + 1 == count); }
                    });
                }
            });

            if t.status >= 400 || t.error_summary.is_some() {
                let cancelled = t.status == 499;
                let raw = t.error_summary.as_deref().map(str::trim).filter(|s| !s.is_empty()).unwrap_or(if cancelled {
                    "请求被客户端取消，未返回完整响应。"
                } else {
                    "请求返回异常状态，请检查上方转发路径中的失败步骤或查看运行日志。"
                });
                let summary = if cancelled && raw == "客户端已取消请求" {
                    format!("客户端已取消请求（{}）", if t.ttft_ms.is_some() { "已收到部分响应" } else { "等待首字" })
                } else {
                    raw.into()
                };
                let (diag_col, diag_title) = if cancelled { (p.warn, "取消说明") } else { (p.error, "错误诊断") };
                ui.column().w_fill().p(14.0).rounded(12.0).bg(c_alpha(diag_col, if p.is_dark() { 0.14 } else { 0.08 })).gap(6.0).show(|ui| {
                    ui.row().items_center().gap(6.0).show(|ui| {
                        ui.icon(IconName::Warning).size(15.0).text_color(c(diag_col));
                        label(ui, type_scale::GROUP, diag_col, diag_title);
                    });
                    label(ui, type_scale::BODY, p.text_primary, summary).selectable();
                    for hop in t.hops.iter().filter(|h| h.outcome == "failed") {
                        if let Some(detail) = hop.detail.as_deref().filter(|s| !s.trim().is_empty()) {
                            let who = hop.provider.as_deref().or(hop.peer_id.as_deref()).or(hop.plugin.as_deref()).unwrap_or("服务方");
                            label(ui, type_scale::SUB, p.text_secondary, format!("{who}：{detail}")).selectable();
                        }
                    }
                });
            }
        });
    });
    out
}

pub fn render_trace_hop_step(ui: &mut Ui<'_>, p: &Palette, hop: &TraceHop, is_last: bool) {
    let (st, outcome_cn) = match hop.outcome.as_str() {
        "ok" => (Status::Ok, "成功"),
        "skipped" => (Status::Warn, "已跳过"),
        "blocked" => (Status::Warn, "已拦截"),
        "failed" => (Status::Error, "失败"),
        other => (Status::Idle, other),
    };
    let target = match hop.target.as_str() {
        "peer" => format!(
            "远程服务器 · {}",
            hop.peer_id.as_deref().unwrap_or("未知服务器")
        ),
        "mcp" => "MCPs".into(),
        "tools" => format!("工具插件 · {}", hop.plugin.as_deref().unwrap_or("内置工具")),
        _ => match (hop.provider.as_deref(), hop.plugin.as_deref()) {
            (Some(pr), Some(pl)) if pr != pl => format!("{pr} ({pl})"),
            (Some(pr), _) => pr.into(),
            (None, Some(pl)) => pl.into(),
            (None, None) => "模型供应商".into(),
        },
    };
    let right_meta = hop.status.map_or_else(
        || format_duration_ms(hop.latency_ms),
        |c| format!("HTTP {c} · {}", format_duration_ms(hop.latency_ms)),
    );

    ui.row().w_fill().gap(10.0).show(|ui| {
        ui.column().w(12.0).h_fill().items_center().show(|ui| {
            ui.row().mt(6.0).show(|ui| dot(ui, p, st));
            if !is_last {
                ui.column()
                    .w(1.0)
                    .h_fill()
                    .my(4.0)
                    .bg(c(p.outline_variant()));
            }
        });
        ui.column()
            .w_fill()
            .pb(if is_last { 2.0 } else { 12.0 })
            .gap(3.0)
            .show(|ui| {
                ui.row()
                    .w_fill()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(8.0)
                    .show(|ui| {
                        ui.row().flex_wrap().items_center().gap(6.0).show(|ui| {
                            label(ui, type_scale::BODY, p.text_primary, &target)
                                .font_weight(weight(500));
                            status_pill(ui, p, st, outcome_cn);
                        });
                        mono_text(ui, p.text_secondary, right_meta).tabular_nums(true);
                    });
                if let Some(model) = hop.model.as_deref().filter(|s| !s.trim().is_empty()) {
                    let mut line = format!("模型：{model}");
                    if hop.translated
                        && let Some(up) = hop.upstream_protocol.as_deref()
                    {
                        line.push_str(&format!(" · 转换为 {}", format_protocol_name(up)));
                    }
                    mono_text(ui, p.text_secondary, line).w_fill();
                }
                if let Some(detail) = hop.detail.as_deref().filter(|s| !s.trim().is_empty()) {
                    label(ui, type_scale::SUB, p.text_secondary, detail);
                }
                if !hop.translation_warnings.is_empty() {
                    let warnings: Vec<String> = hop
                        .translation_warnings
                        .iter()
                        .map(|w| format_translation_warning(w))
                        .collect();
                    label(
                        ui,
                        type_scale::SUB,
                        p.warn,
                        format!("转换提示：{}", warnings.join("；")),
                    );
                }
            });
    });
}
