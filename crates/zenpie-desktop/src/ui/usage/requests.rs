use super::mismatch::{trace_model_mismatch, trace_route_alias};
use super::{
    effective_gen_ms, format_billing_mode_label, format_duration_ms, format_purpose_label,
    format_request_usd, format_timestamp_hms, format_token_count, normalized_trace_input_tokens,
};
use crate::ui::ShellView;
use crate::ui::components::{
    ContainerDynExt, c, c_alpha, dot, empty_state_card, filter_chip, hairline_h, label,
    meta_dot_strip, padded_page, page_header_bar, pointer_on_hover, scroll_column,
    soft_badge_colors, state_layer_hover, status_pill, subtle_pill, surface_card, weight,
    window_pager_bar,
};
use crate::ui::state::usage_state::strip_mcp_tool_prefix;
use crate::ui::usage::context_card::ContextPreviewState;
use cpui::{Align, Container, Ui};
use cpui_icons::IconName;
use desktop_model::federation::TraceRow;
use desktop_model::pages::Status;
use desktop_model::session::Command;
use desktop_model::shell::{PluginCategory, PluginSection};
use desktop_model::tokens::{Palette, type_scale};

const REQUESTS_PAGE_SIZE: usize = 50;

const UNSUPPORTED_WARNINGS: &[(&str, &str)] = &[
    ("dropped:cache_control", "显式缓存标记（cache_control）"),
    ("dropped:image_url", "外链图片地址（image_url）"),
    (
        "dropped:response_format",
        "该结构化输出格式（response_format）",
    ),
    ("dropped:logprobs", "返回词元概率（logprobs）"),
    ("dropped:service_tier", "服务等级参数（service_tier）"),
    ("dropped:top_k", " top_k 采样参数"),
    ("dropped:stop", "自定义停止词（stop）"),
    ("dropped:n", "单次生成多条候选回复（n）"),
];

const EXACT_WARNINGS: &[(&str, &str)] = &[
    (
        "dropped:thinking.unsigned_block",
        "已忽略未签名的历史思考内容（目标协议要求有效签名）",
    ),
    (
        "disabled:thinking_missing_history_signature",
        "因历史工具调用缺少思考签名，已自动关闭本轮思考以避免模型接口报错",
    ),
    (
        "disabled:thinking_with_forced_tool_choice",
        "强制指定工具调用（tool_choice）与思考模式冲突，已自动关闭本轮思考",
    ),
    (
        "disabled:thinking_max_tokens_too_small",
        "请求的最大输出长度（max_tokens）不足以分配思考预算，已自动关闭本轮思考",
    ),
    (
        "dropped:thinking.signature",
        "目标协议不支持原样传递思考签名，已忽略原签名字段",
    ),
    (
        "dropped:redacted_thinking",
        "目标模型不支持加密思考块（redacted_thinking），已自动忽略",
    ),
    (
        "omitted:sampling_with_thinking",
        "开启思考模式时模型接口不允许自定义温度或采样参数，已自动省略",
    ),
    (
        "omitted:sampling_deprecated_for_model",
        "目标模型已弃用传统采样参数，已自动省略",
    ),
    (
        "omitted:sampling_locked_for_model",
        "目标模型采样参数固定不可调，已自动省略",
    ),
    (
        "omitted:top_p_with_temperature",
        "目标协议不允许同时传入 temperature 与 top_p，已自动省略 top_p",
    ),
    (
        "degraded:file_attachment",
        "文件附件已自动转换为文本内容发送",
    ),
    (
        "degraded:response_format_map_schema",
        "动态字典结构化输出（Schema）已自动兼容为通用 JSON 对象约束",
    ),
    (
        "dropped:hosted_tool:google_search_with_functions",
        "目标协议不支持同时启用内置联网搜索与自定义函数工具，已忽略内置联网搜索",
    ),
    (
        "dropped:unsupported_image_mime",
        "包含目标协议不支持的图片格式，已自动忽略",
    ),
];

const WARNING_PREFIXES: &[(&str, &str)] = &[
    ("disabled:", "因协议兼容限制已自动关闭"),
    ("dropped:", "目标协议不支持，已自动忽略"),
    ("degraded:", "已自动兼容处理"),
    ("omitted:", "按目标模型要求已自动省略"),
];

fn row_b<'u, 'a>(ui: &'u mut Ui<'a>, gap: f32) -> Container<'u, 'a> {
    ui.row().w_fill().items_center().justify_between().gap(gap)
}

fn wrap_r<'u, 'a>(ui: &'u mut Ui<'a>, gap: f32) -> Container<'u, 'a> {
    ui.row().w_fill().flex_wrap().items_center().gap(gap)
}

pub fn trace_output_tps(t: &TraceRow) -> Option<f64> {
    if t.kind == "mcp" {
        return None;
    }
    let out = t.output_tokens?;
    let gen_ms = effective_gen_ms(t.ttft_ms, t.total_ms, out);
    (out > 0 && gen_ms > 0)
        .then(|| out as f64 / (gen_ms as f64 / 1000.0))
        .filter(|v| v.is_finite())
}

pub fn trace_cache_hit_pct(t: &TraceRow) -> Option<u32> {
    let read = t.cache_read_tokens?;
    let denom = normalized_trace_input_tokens(t);
    (denom > 0 && read > 0).then(|| {
        ((read as f64 / denom as f64) * 100.0)
            .round()
            .clamp(0.0, 100.0) as u32
    })
}

pub fn trace_has_tool_call(t: &TraceRow) -> bool {
    t.kind == "mcp"
        || !t.tool_calls.is_empty()
        || matches!(t.stop_reason.as_deref(), Some("tool_use" | "tool_calls"))
}

pub fn is_mcp_noise_trace(t: &TraceRow) -> bool {
    crate::ui::state::usage_state::is_mcp_noise_trace_row(t)
}

pub fn is_mcp_noise_inflight_req(fl: &zenpie_api::InFlightRequest) -> bool {
    crate::ui::state::usage_state::is_mcp_noise_inflight(fl)
}

pub fn format_inflight_target_and_tool(fl: &zenpie_api::InFlightRequest) -> (&str, Option<&str>) {
    fn clean(v: &Option<String>) -> Option<&str> {
        v.as_deref()
            .map(strip_mcp_tool_prefix)
            .filter(|s| !s.is_empty())
    }
    let (tool, model) = (clean(&fl.active_tool), clean(&fl.model));
    let target = if fl.kind == "mcp" {
        let ok = |s: &&str| crate::ui::state::usage_state::clean_mcp_tool_name(s).is_some();
        tool.filter(ok)
            .or_else(|| model.filter(ok))
            .or(tool)
            .or(model)
            .unwrap_or("—")
    } else {
        model.or(tool).unwrap_or("—")
    };
    (target, tool)
}

pub fn format_trace_agent(raw: &str) -> String {
    let t = raw.trim();
    if t.is_empty() || t == "—" {
        return String::new();
    }
    let r = desktop_model::agent_labels::resolve_agent_label(t);
    if r.is_empty() { t.to_string() } else { r }
}

pub fn format_trace_target_label(t: &TraceRow) -> String {
    let target = t.target.trim();
    if t.kind == "mcp" {
        let clean = strip_mcp_tool_prefix(target);
        if clean.is_empty() || matches!(clean, "—" | "–" | "-") {
            "MCPs".into()
        } else if clean.starts_with("MCP") {
            clean.into()
        } else {
            format!("MCPs · {clean}")
        }
    } else if target.is_empty() {
        "—".into()
    } else {
        target.into()
    }
}

pub fn format_translation_warning(raw: &str) -> String {
    let code = raw.trim();
    if let Some((_, msg)) = EXACT_WARNINGS.iter().find(|(k, _)| *k == code) {
        return (*msg).into();
    }
    if let Some((_, what)) = UNSUPPORTED_WARNINGS.iter().find(|(k, _)| *k == code) {
        return format!("目标协议不支持{what}，已自动忽略");
    }
    if let Some(tool) = code.strip_prefix("dropped:hosted_tool:") {
        return format!("目标协议不支持该内置工具（{}），已自动忽略", tool.trim());
    }
    for &(prefix, msg) in WARNING_PREFIXES {
        if let Some(rest) = code.strip_prefix(prefix) {
            return format!("{msg}：{}", rest.replace('_', " "));
        }
    }
    code.to_string()
}

pub fn format_web_search_mode(mode: &str) -> String {
    match mode.trim() {
        "native" => "原生搜索",
        "emulated" => "MCP 模拟",
        "mcp" => "MCP 直调",
        "stripped" | "drop" => "已移除",
        other => other,
    }
    .into()
}

pub fn format_stop_reason(reason: &str) -> String {
    match reason.trim() {
        "end_turn" | "stop" | "STOP" | "completed" => "正常完成",
        "pending" => "异步生成中",
        "error" | "failed" => "执行失败",
        "max_tokens" | "length" | "MAX_TOKENS" => "达到长度上限",
        "tool_use" | "tool_calls" => "调用外部工具",
        "content_filter" | "safety" | "SAFETY" => "触发安全过滤",
        "stop_sequence" => "命中停止词",
        other => other,
    }
    .into()
}

pub fn format_web_search_badge(t: &TraceRow) -> Option<String> {
    let mode = t
        .web_search_mode
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let count = t.web_search_requests.filter(|&n| n > 0);
    match (mode, count) {
        (Some(m), Some(n)) if n > 1 => Some(format!("{} ×{n}", format_web_search_mode(m))),
        (Some(m), _) => Some(format_web_search_mode(m)),
        (None, Some(n)) if n > 1 => Some(format!("联网搜索 ×{n}")),
        (None, Some(_)) => Some("联网搜索".into()),
        (None, None) => None,
    }
}

pub fn format_tool_calls_badge(t: &TraceRow) -> Option<String> {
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
    let stop = matches!(t.stop_reason.as_deref(), Some("tool_use" | "tool_calls"));
    (t.kind != "mcp" && stop).then(|| "触发工具调用".into())
}

pub fn trace_status_kind(t: &TraceRow) -> Status {
    if t.status >= 400 || t.error_summary.is_some() {
        if t.status == 499 {
            Status::Warn
        } else {
            Status::Error
        }
    } else if t.cross_zone_fallback
        || trace_model_mismatch(t).is_some()
        || t.hops
            .iter()
            .any(|h| matches!(h.outcome.as_str(), "failed" | "blocked"))
    {
        Status::Warn
    } else if (200..300).contains(&t.status) {
        Status::Ok
    } else {
        Status::Idle
    }
}

pub fn format_effort_label(effort: &str) -> String {
    match effort.trim().to_ascii_lowercase().as_str() {
        "off" | "none" => "off",
        "auto" => "自动",
        other => other,
    }
    .into()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReasoningBadgeTone {
    Accent,
    Muted,
    Warn,
}

pub fn format_row_reasoning_badge(t: &TraceRow) -> Option<(String, ReasoningBadgeTone)> {
    if let Some(effort) = t
        .reasoning_effort
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let tone = if matches!(effort.to_ascii_lowercase().as_str(), "off" | "none") {
            ReasoningBadgeTone::Muted
        } else {
            ReasoningBadgeTone::Accent
        };
        return Some((format!("思考: {}", format_effort_label(effort)), tone));
    }
    if super::trace_drawer::has_disabled_thinking_warning(t) {
        return Some(("思考: 已自动关闭".into(), ReasoningBadgeTone::Warn));
    }
    let observed = t.reasoning_tokens.unwrap_or(0) > 0 || t.reasoning_observed;
    observed.then(|| ("思考: 自动".into(), ReasoningBadgeTone::Muted))
}

pub fn format_protocol_name(raw: &str) -> String {
    let t = raw.trim();
    match t.to_ascii_lowercase().as_str() {
        "images_generations" => return "OpenAI Images".into(),
        "images_edits" => return "OpenAI Image Edit".into(),
        "videos" => return "OpenAI Videos".into(),
        "mcp" => return "MCP".into(),
        _ => {}
    }
    match desktop_model::agent_sync::normalize_protocol(t).as_str() {
        "openai_chat" => "OpenAI Chat",
        "openai_responses" => "OpenAI Responses",
        "anthropic" => "Anthropic Messages",
        "gemini" => "Google Gemini",
        "embeddings" => "Embeddings",
        "rerank" => "Rerank",
        "systemone" => "SystemOne",
        other => other,
    }
    .into()
}

pub fn format_trace_protocol(t: &TraceRow) -> Option<String> {
    let norm = |opt: &Option<String>| {
        opt.as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(format_protocol_name)
    };
    match (norm(&t.protocol), norm(&t.upstream_protocol)) {
        (Some(a), Some(b)) if a != b => Some(format!("{a} → {b}")),
        (Some(a), _) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    }
}

pub fn trace_model_window_and_reasoning(
    selected_trace: Option<&TraceRow>,
    detailed_models: &[zenpie_api::InferenceModelItem],
) -> (Option<u64>, Option<bool>) {
    let meta = selected_trace.and_then(|tr| {
        let find = |cand: &str| {
            let c = cand.trim();
            (!c.is_empty())
                .then(|| {
                    detailed_models.iter().find(|m| {
                        let (a, b) = (format!("/{c}"), format!("/{}", m.id));
                        m.id == c || m.id.ends_with(&a) || c.ends_with(&b)
                    })
                })
                .flatten()
        };
        tr.actual_model
            .as_deref()
            .and_then(find)
            .or_else(|| find(&tr.target))
    });
    (
        meta.and_then(|m| m.limit.as_ref()).and_then(|l| l.context),
        meta.map(|m| !m.reasoning_efforts.is_empty() || m.default_reasoning_effort.is_some()),
    )
}

fn format_scoped_filter_chip(key: &str, val: &str) -> String {
    match key {
        "range" => format!(
            "时间: {}",
            super::overview::analytics::active_range_label(val)
        ),
        "purpose" => format!("用途: {}", format_purpose_label(val)),
        "billing_mode" => format!("计费: {}", format_billing_mode_label(val)),
        "agent" => format!("Agent: {}", format_trace_agent(val)),
        "provider" => format!("供应商: {val}"),
        "model" => format!("模型: {val}"),
        "route" => format!("路由: {val}"),
        "key_id" => format!("密钥: {val}"),
        "status_class" => format!("状态: {val}"),
        _ => format!("{key}: {val}"),
    }
}

fn render_right_mono(ui: &mut Ui<'_>, min_w: f32, text: &str, fg: u32) {
    ui.row().min_w(min_w).justify_end().show(|ui| {
        ui.text(text)
            .mono()
            .tabular_nums(true)
            .text_size(12.0)
            .font_weight(weight(500))
            .text_align(Align::End)
            .text_color(c(fg));
    });
}

fn build_trace_meta(t: &TraceRow) -> Vec<String> {
    let mut meta = Vec::new();
    if let Some(hms) = format_timestamp_hms(t.started_at_ms) {
        meta.push(hms);
    }
    let agent = format_trace_agent(&t.agent);
    if !agent.is_empty() {
        meta.push(agent);
    }
    if let Some(proto) = format_trace_protocol(t) {
        meta.push(proto);
    }
    if t.input_tokens.is_some() || t.output_tokens.is_some() {
        let inp = t
            .input_tokens
            .map_or_else(|| "0".into(), format_token_count);
        let out = t
            .output_tokens
            .map_or_else(|| "0".into(), format_token_count);
        let mut tok = format!("{inp} 入 / {out} 出");
        if let Some(r) = t.reasoning_tokens.filter(|&v| v > 0) {
            tok.push_str(&format!("（含 {} 思考）", format_token_count(r)));
        } else if t.reasoning_observed {
            tok.push_str("（含思考）");
        }
        meta.push(tok);
    }
    match (
        trace_cache_hit_pct(t),
        t.cache_write_tokens.filter(|&v| v > 0),
    ) {
        (Some(pct), Some(cw)) => {
            meta.push(format!("缓存 {pct}% · 写入 {}", format_token_count(cw)))
        }
        (Some(pct), None) => meta.push(format!("缓存 {pct}%")),
        (None, Some(cw)) => meta.push(format!("缓存写入 {}", format_token_count(cw))),
        (None, None) => {}
    }
    if let Some(ttft) = t.ttft_ms {
        meta.push(format!("首字 {}", format_duration_ms(ttft)));
    }
    meta
}

impl ShellView {
    pub(super) fn live_requests_page(&mut self, ui: &mut Ui<'_>) {
        let p = self.palette;
        let (hide_accounts, reduce_motion) = (self.hide_accounts(), self.reduce_motion());
        let allow_escape =
            !self.palette_open && !self.remote_sheet_open && !self.update_dialog_open;
        let mut req_filter = self.requests_filter;
        let Some(live) = self.live.as_ref() else {
            return;
        };

        let mut req_query_filter = live.usage.requests_filter.clone();
        let prev_search = req_query_filter.search.clone();
        let scoped_chips = req_query_filter.active_chips();
        let has_active_filters = !req_query_filter.is_empty();
        let visible_total = live
            .traces
            .iter()
            .filter(|t| !is_mcp_noise_trace(t))
            .count();
        let filter_options = [
            format!("全部 ({visible_total})"),
            "模型对话".into(),
            "工具调用".into(),
            "异常".into(),
        ];

        let detail_trace = live.usage.detail.as_ref().and_then(|d| d.trace.as_ref());
        let filtered_indices: Vec<usize> = live
            .traces
            .iter()
            .enumerate()
            .filter(|(_, t)| !is_mcp_noise_trace(t))
            .filter(|(_, t)| {
                let dt = detail_trace.filter(|d| d.request_id == t.request_id);
                req_query_filter.matches_trace(t, dt)
            })
            .filter(|(_, t)| match req_filter {
                1 => t.kind != "mcp" && !trace_has_tool_call(t),
                2 => trace_has_tool_call(t),
                3 => matches!(trace_status_kind(t), Status::Error | Status::Warn),
                _ => true,
            })
            .map(|(i, _)| i)
            .collect();

        let filter_sig = (req_filter, prev_search.clone(), scoped_chips.clone());
        let mut row_limit = ui.local("requests-row-limit", || REQUESTS_PAGE_SIZE);
        let prev_sig = ui.local("requests-filter-sig", || {
            (0usize, String::new(), Vec::new())
        });
        if prev_sig != filter_sig {
            row_limit = REQUESTS_PAGE_SIZE;
            ui.local_mut(
                "requests-filter-sig",
                || (0usize, String::new(), Vec::new()),
                |s| *s = filter_sig,
            );
        }

        let selected_id = live.selected_trace_id.as_deref();
        let selected_trace = selected_id.and_then(|id| {
            live.traces
                .iter()
                .find(|t| t.request_id == id && !is_mcp_noise_trace(t))
        });
        let (ctx_window, supports_reasoning) =
            trace_model_window_and_reasoning(selected_trace, &live.detailed_models);
        let usage_unavailable = live.usage.is_plugin_unavailable();
        let visible_inflight: Vec<_> = live
            .usage
            .inflight
            .iter()
            .filter(|fl| !fl.phase.is_terminal() && !is_mcp_noise_inflight_req(fl))
            .collect();

        let (mut next_selected, mut copy_req_id, mut fetch_preview) = (None, None, None);
        let (mut updated_card_state, mut remove_chip_key) = (None, None);
        let (mut open_marketplace, mut clear_clicked, mut clear_all) = (false, false, false);

        ui.column().fill().overflow_hidden().show(|ui| {
            padded_page(ui).gap(12.0).show(|ui| {
                let sub = "点击任意一条请求，在小窗口查看完整用途归因、上下文构成、Token 与费用明细";
                page_header_bar(ui, &p, "请求与详情", Some(sub), |ui| {
                    if visible_total > 0
                        && !usage_unavailable
                        && ui.button("清空记录").ghost().clicked()
                    {
                        clear_clicked = true;
                    }
                });
                row_b(ui, 10.0).flex_wrap().show(|ui| {
                    ui.row().flex_wrap().items_center().gap(6.0).show(|ui| {
                        for (idx, opt) in filter_options.iter().enumerate() {
                            if filter_chip(ui, &p, opt, req_filter == idx).clicked() {
                                req_filter = idx;
                            }
                        }
                    });
                    ui.row()
                        .w(272.0)
                        .h(32.0)
                        .px(11.0)
                        .gap(6.0)
                        .rounded_full()
                        .bg(c(p.surface_container))
                        .border(1.0, c_alpha(p.hairline, 0.85))
                        .items_center()
                        .show(|ui| {
                            ui.icon(IconName::Search).size(13.0).text_color(c(p.text_tertiary));
                            ui.text_input(&mut req_query_filter.search)
                                .placeholder("搜索模型、Agent、供应商或编号…")
                                .w_fill()
                                .unframed();
                        });
                });
                if !scoped_chips.is_empty() || has_active_filters {
                    wrap_r(ui, 6.0).show(|ui| {
                        label(ui, type_scale::CAPTION, p.text_tertiary, "筛选条件");
                        for (key, val) in &scoped_chips {
                            let chip_txt = format!("{} ×", format_scoped_filter_chip(key, val));
                            if filter_chip(ui, &p, chip_txt, true).clicked() {
                                remove_chip_key = Some(*key);
                            }
                        }
                        if ui.button("清除筛选").ghost().clicked() {
                            clear_all = true;
                        }
                    });
                }

                scroll_column(ui).gap(14.0).show(|ui| {
                    if !visible_inflight.is_empty() {
                        surface_card(ui, &p).p(12.0).gap(6.0).show(|ui| {
                            row_b(ui, 8.0).show(|ui| {
                                let msg = format!("实时处理中 · {} 条", visible_inflight.len());
                                status_pill(ui, &p, Status::Ok, msg);
                                let hint = "完成后将自动归档至下方请求列表";
                                label(ui, type_scale::CAPTION, p.text_secondary, hint);
                            });
                            for fl in visible_inflight.iter().copied().take(4) {
                                let phase = match fl.phase {
                                    zenpie_api::RequestPhase::Routing => "等待响应",
                                    zenpie_api::RequestPhase::Thinking => "思考中",
                                    zenpie_api::RequestPhase::ToolCalling => "调用工具",
                                    zenpie_api::RequestPhase::Answering => "回答中",
                                    zenpie_api::RequestPhase::Cancelled => "已取消",
                                    _ => "处理中",
                                };
                                let agent = fl
                                    .agent
                                    .as_deref()
                                    .map(format_trace_agent)
                                    .filter(|s| !s.is_empty())
                                    .unwrap_or_else(|| "直接调用".into());
                                let (model, tool) = format_inflight_target_and_tool(fl);
                                let tok = fl.output_tokens_est.filter(|&n| n > 0);
                                let detail = tool
                                    .map(|t| format!("{phase} · {t}"))
                                    .or_else(|| tok.map(|n| format!("{phase} · {n} tok")))
                                    .unwrap_or_else(|| phase.into());
                                row_b(ui, 8.0).show(|ui| {
                                    let head = format!("{agent} → {model}");
                                    label(ui, type_scale::SUB, p.text_primary, head).truncate();
                                    label(ui, type_scale::CAPTION, p.accent_text(), detail)
                                        .tabular_nums(true);
                                });
                            }
                        });
                    }
                    if filtered_indices.is_empty() {
                        let show_install = usage_unavailable && visible_total == 0;
                        let (title, body) = if show_install {
                            (
                                "未启用用量与请求记录插件",
                                "安装并启用「用量记录与上下文分析」插件，即可持久化查看历史请求追踪、8 分区上下文窗口拆解与费用统计。",
                            )
                        } else if visible_total == 0 {
                            (
                                "暂无请求记录",
                                "当 AI 工具通过 ZenPie 发起对话或工具调用时，记录会实时出现在这里。",
                            )
                        } else {
                            ("当前筛选下暂无匹配请求", "切换上方筛选条件即可查看其余请求记录。")
                        };
                        empty_state_card(ui, &p, IconName::FileText, title, body, |ui| {
                            if show_install && ui.button("前往插件市场安装").primary().clicked() {
                                open_marketplace = true;
                            }
                        });
                    } else {
                        let total = filtered_indices.len();
                        let shown = total.min(row_limit.max(REQUESTS_PAGE_SIZE));
                        surface_card(ui, &p).clip_rounded_fit().show(|ui| {
                            let iter = filtered_indices.iter().take(shown).copied().enumerate();
                            for (row_idx, trace_idx) in iter {
                                let t = &live.traces[trace_idx];
                                if row_idx > 0 {
                                    hairline_h(ui, &p);
                                }
                                let sel = selected_id == Some(t.request_id.as_str());
                                if render_request_compact_row(ui, &p, row_idx, t, sel) {
                                    next_selected = Some(Some(t.request_id.clone()));
                                }
                            }
                            if total > REQUESTS_PAGE_SIZE {
                                hairline_h(ui, &p);
                                let next = window_pager_bar(
                                    ui, &p, shown, total, REQUESTS_PAGE_SIZE, "条请求",
                                );
                                if let Some(n) = next {
                                    row_limit = n;
                                }
                            }
                        });
                    }
                });
            });

            if let Some(trace) = selected_trace {
                let mut card_state = live.usage.context_card.clone();
                let input = super::TraceModalInput {
                    modal_key: "requests-trace-modal",
                    trace,
                    hide_accounts,
                    reduce_motion,
                    allow_escape,
                    detail: live.usage.detail.as_ref(),
                    detail_loading: live.usage.detail_loading,
                    context_window: ctx_window,
                    supports_reasoning,
                    card_state: &mut card_state,
                };
                let outcome = super::render_selected_trace_modal(ui, &p, input);
                if outcome.close {
                    next_selected = Some(None);
                }
                copy_req_id = outcome.copy_request_id;
                fetch_preview = outcome.fetch_preview;
                updated_card_state = Some(card_state);
            }
        });

        ui.local_mut(
            "requests-row-limit",
            || REQUESTS_PAGE_SIZE,
            |s| *s = row_limit,
        );
        self.requests_filter = req_filter;
        let mut dirty = req_query_filter.search != prev_search;
        if let Some(key) = remove_chip_key {
            req_query_filter.clear_chip(key);
            dirty = true;
        }
        if clear_all {
            req_query_filter.clear();
            dirty = true;
        }
        if let Some(live) = &mut self.live {
            if dirty {
                live.usage.requests_filter = req_query_filter.clone();
                let q = if req_query_filter.is_empty() {
                    Default::default()
                } else {
                    req_query_filter.to_traces_query()
                };
                let _ = live.tx.send(Command::LoadUsageTraces(q));
            }
            if let Some(cs) = updated_card_state {
                live.usage.context_card = cs;
            }
            if clear_clicked {
                live.selected_trace_id = None;
                live.usage.clear_trace_detail();
                let _ = live.tx.send(Command::ClearUsageHistory);
            }
            if let Some((request_id, kind, item_name)) = fetch_preview {
                live.usage.context_card.preview = ContextPreviewState::Loading;
                let _ = live.tx.send(Command::LoadTracePreview {
                    request_id,
                    kind,
                    item_name,
                });
            }
            if copy_req_id.is_some() {
                live.message = Some("已复制请求编号到剪贴板".into());
            }
        }
        if open_marketplace {
            self.open_plugins(PluginSection::Marketplace, PluginCategory::Observer);
        }
        if let Some(sel) = next_selected {
            self.select_trace(sel);
        }
        if let Some(req_id) = copy_req_id {
            ui.copy_text(&req_id);
            self.push_toast("已复制请求编号到剪贴板", false);
        }
    }
}

#[inline(never)]
fn render_request_compact_row(
    ui: &mut Ui<'_>,
    p: &Palette,
    idx: usize,
    t: &TraceRow,
    selected: bool,
) -> bool {
    let st = trace_status_kind(t);
    let sel_fg = |fb: u32| {
        if selected {
            p.on_primary_container()
        } else {
            fb
        }
    };
    let latency_tps = match trace_output_tps(t) {
        Some(tps) if tps >= 10.0 => format!("{} · {tps:.0} tok/s", format_duration_ms(t.total_ms)),
        Some(tps) => format!("{} · {tps:.1} tok/s", format_duration_ms(t.total_ms)),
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
    let meta = build_trace_meta(t);
    let mut clicked = false;
    ui.key(("req-row", idx, &t.request_id), |ui| {
        let sel_alpha = if p.is_dark() { 0.55 } else { 0.62 };
        let (_, resp) = ui
            .column()
            .w_fill()
            .min_h(56.0)
            .px(16.0)
            .py(10.0)
            .justify_center()
            .gap(4.0)
            .when(selected, |d| {
                d.bg(c_alpha(p.primary_container(), sel_alpha))
            })
            .hover(|s| s.bg(state_layer_hover(p, selected)))
            .show_with_response(|ui| {
                row_b(ui, 12.0).show(|ui| {
                    wrap_r(ui, 8.0).min_w(0.0).show(|ui| {
                        dot(ui, p, st);
                        let target = format_trace_target_label(t);
                        label(ui, type_scale::BODY, sel_fg(p.text_primary), target)
                            .font_weight(weight(600));
                        if let Some(alias) = trace_route_alias(t) {
                            let (bg, fg) = if t.kind == "mcp" {
                                (p.accent, sel_fg(p.accent_text()))
                            } else {
                                (p.surface_container_high(), sel_fg(p.text_secondary))
                            };
                            soft_badge_colors(ui, p, bg, fg, format!("→ {alias}"));
                        }
                        if let Some(mm) = trace_model_mismatch(t) {
                            status_pill(ui, p, Status::Warn, format!("实际返回 {}", mm.served));
                        }
                        if !t.provider.is_empty() && t.provider != "—" {
                            label(ui, type_scale::SUB, sel_fg(p.text_secondary), &t.provider);
                        }
                        if let Some((badge, tone)) = format_row_reasoning_badge(t) {
                            let base = match tone {
                                ReasoningBadgeTone::Accent => p.accent_text(),
                                ReasoningBadgeTone::Muted => p.text_secondary,
                                ReasoningBadgeTone::Warn => p.warn,
                            };
                            label(ui, type_scale::SUB, sel_fg(base), badge);
                        }
                        if let Some(badge) = format_tool_calls_badge(t) {
                            soft_badge_colors(ui, p, p.accent, sel_fg(p.accent_text()), badge);
                        }
                        if let Some(badge) = format_web_search_badge(t) {
                            subtle_pill(ui, p, badge);
                        }
                        if let Some(bm) = t.billing_mode
                            && bm != zenpie_api::BillingMode::Payg
                        {
                            subtle_pill(ui, p, format_billing_mode_label(bm.as_str()));
                        }
                        if let Some(purpose) = t.purpose
                            && !matches!(
                                purpose,
                                zenpie_api::UsagePurpose::Chat
                                    | zenpie_api::UsagePurpose::ToolUse
                                    | zenpie_api::UsagePurpose::McpTool
                            )
                        {
                            subtle_pill(ui, p, format_purpose_label(purpose.as_str()));
                        }
                    });
                    ui.row().items_center().gap(10.0).show(|ui| {
                        if t.kind != "mcp" {
                            let billed = t.billed_cost_micros as f64 / 1_000_000.0;
                            let list = t.list_cost_micros as f64 / 1_000_000.0;
                            let cost_txt = if t.cost_unpriced {
                                "未计价".into()
                            } else if billed > 0.0 {
                                format_request_usd(billed)
                            } else if list > 0.0 {
                                format!("$0 / {}", format_request_usd(list))
                            } else {
                                "$0.00".into()
                            };
                            let base_fg = if t.cost_unpriced {
                                p.warn
                            } else {
                                p.text_secondary
                            };
                            render_right_mono(ui, 88.0, &cost_txt, sel_fg(base_fg));
                        }
                        render_right_mono(ui, 140.0, &latency_tps, sel_fg(p.text_primary));
                        let st_txt = if t.status == 499 {
                            "已取消".to_string()
                        } else {
                            t.status.to_string()
                        };
                        let bg_alpha = if p.is_dark() { 0.16 } else { 0.10 };
                        ui.row()
                            .min_w(46.0)
                            .px(7.0)
                            .py(1.0)
                            .rounded_full()
                            .center()
                            .bg(c_alpha(status_fg, bg_alpha))
                            .show(|ui| {
                                ui.text(&st_txt)
                                    .mono()
                                    .tabular_nums(t.status != 499)
                                    .text_size(12.0)
                                    .font_weight(weight(600))
                                    .text_color(c(status_fg));
                            });
                        ui.row().w(14.0).justify_end().show(|ui| {
                            ui.icon(IconName::ChevronRight)
                                .size(14.0)
                                .text_color(c(p.text_tertiary()));
                        });
                    });
                });
                if !meta.is_empty() {
                    ui.row().w_fill().pl(15.0).show(|ui| {
                        let (c1, c2) = (sel_fg(p.text_secondary), sel_fg(p.text_tertiary()));
                        meta_dot_strip(ui, &meta, c1, c2, true);
                    });
                }
            });
        pointer_on_hover(ui, &resp);
        clicked = resp.clicked();
    });
    clicked
}
