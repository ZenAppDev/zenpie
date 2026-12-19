use super::mismatch::trace_model_mismatch;
use super::{effective_gen_ms, normalized_trace_input_tokens};
use crate::federation::TraceRow;
use crate::pages::Status;
use crate::ui::state::usage_state::strip_mcp_tool_prefix;

pub fn trace_output_tps(t: &TraceRow) -> Option<f64> {
    if t.kind == "mcp" {
        return None;
    }
    let out = t.output_tokens?;
    let gen_ms = effective_gen_ms(t.ttft_ms, t.total_ms, out);
    if out > 0 && gen_ms > 0 {
        let tps = out as f64 / (gen_ms as f64 / 1000.0);
        tps.is_finite().then_some(tps)
    } else {
        None
    }
}

pub fn trace_cache_hit_pct(t: &TraceRow) -> Option<u32> {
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
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "—" {
        return String::new();
    }
    let resolved = crate::agent_labels::resolve_agent_label(trimmed);
    if resolved.is_empty() {
        trimmed.to_string()
    } else {
        resolved
    }
}

pub fn format_trace_target_label(t: &TraceRow) -> String {
    let target = t.target.trim();
    if t.kind == "mcp" {
        let clean = strip_mcp_tool_prefix(target);
        if clean.is_empty() || clean == "—" || clean == "–" || clean == "-" {
            "MCPs".to_string()
        } else if clean.starts_with("MCP") {
            clean.to_string()
        } else {
            format!("MCPs · {clean}")
        }
    } else if target.is_empty() {
        "—".to_string()
    } else {
        target.to_string()
    }
}

pub fn format_web_search_badge(t: &TraceRow) -> Option<String> {
    let mode = t
        .web_search_mode
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let count = t.web_search_requests.filter(|&n| n > 0);
    let label = match (mode, count) {
        (Some(m), Some(n)) if n > 1 => {
            format!("{} ×{n}", super::trace_drawer::format_web_search_mode(m))
        }
        (Some(m), _) => super::trace_drawer::format_web_search_mode(m),
        (None, Some(n)) if n > 1 => format!("联网搜索 ×{n}"),
        (None, Some(_)) => "联网搜索".into(),
        (None, None) => return None,
    };
    Some(label)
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
    if t.kind != "mcp" && matches!(t.stop_reason.as_deref(), Some("tool_use" | "tool_calls")) {
        return Some("触发工具调用".to_string());
    }
    None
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
            .any(|h| h.outcome == "failed" || h.outcome == "blocked")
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
        "off" | "none" => "off".into(),
        "auto" => "自动".into(),
        "minimal" => "minimal".into(),
        "low" => "low".into(),
        "medium" => "medium".into(),
        "high" => "high".into(),
        "xhigh" => "xhigh".into(),
        "max" => "max".into(),
        other => other.to_string(),
    }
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
    if t.reasoning_tokens.unwrap_or(0) > 0 || t.reasoning_observed {
        return Some(("思考: 自动".into(), ReasoningBadgeTone::Muted));
    }
    None
}

pub fn format_protocol_name(raw: &str) -> String {
    let trimmed = raw.trim();
    match trimmed.to_ascii_lowercase().as_str() {
        "images_generations" => return "OpenAI Images".into(),
        "images_edits" => return "OpenAI Image Edit".into(),
        "videos" => return "OpenAI Videos".into(),
        "mcp" => return "MCP".into(),
        _ => {}
    }
    match crate::agent_sync::normalize_protocol(trimmed).as_str() {
        "openai_chat" => "OpenAI Chat".into(),
        "openai_responses" => "OpenAI Responses".into(),
        "anthropic" => "Anthropic Messages".into(),
        "gemini" => "Google Gemini".into(),
        "embeddings" => "Embeddings".into(),
        "rerank" => "Rerank".into(),
        "systemone" => "SystemOne".into(),
        other => other.to_string(),
    }
}

pub fn format_trace_protocol(t: &TraceRow) -> Option<String> {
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

pub fn trace_model_window_and_reasoning(
    selected_trace: Option<&TraceRow>,
    detailed_models: &[zenpie_api::InferenceModelItem],
) -> (Option<u64>, Option<bool>) {
    let selected_model_meta = selected_trace.and_then(|tr| {
        let find_meta = |cand: &str| {
            let c = cand.trim();
            if c.is_empty() {
                return None;
            }
            detailed_models.iter().find(|m| {
                m.id == c || m.id.ends_with(&format!("/{c}")) || c.ends_with(&format!("/{}", m.id))
            })
        };
        tr.actual_model
            .as_deref()
            .and_then(find_meta)
            .or_else(|| find_meta(&tr.target))
    });
    let context_window = selected_model_meta
        .and_then(|m| m.limit.as_ref())
        .and_then(|l| l.context);
    let supports_reasoning = selected_model_meta
        .map(|m| !m.reasoning_efforts.is_empty() || m.default_reasoning_effort.is_some());
    (context_window, supports_reasoning)
}
