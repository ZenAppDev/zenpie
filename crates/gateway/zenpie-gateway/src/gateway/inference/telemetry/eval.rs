use zenpie_x::json::Value;

use super::FALLBACK_MODEL_PATHS;
use crate::gateway::Shared;
use crate::gateway::inference::InboundProtocol;
use crate::gateway::pipeline::redact_observer_text;
use crate::gateway::protocol::{JsonMatchRule, MergeMode, TelemetrySpec, TokenExpr, ToolCallRule};

pub(in crate::gateway::inference) fn count_offered_tools_meta(
    protocol: &InboundProtocol,
    spec: Option<&TelemetrySpec>,
    meta: &crate::gateway::inference::request_meta::InboundRequestMeta,
    raw_body: &[u8],
) -> Option<u32> {
    if protocol.is_passthrough() {
        return None;
    }
    let Some(rule) = spec.and_then(|s| s.tools_offered.as_ref()) else {
        return (meta.tools_len > 0).then(|| meta.tools_len.min(u32::MAX as usize) as u32);
    };
    if rule.array_path == "/tools" {
        let total = if rule.nested_array_paths.is_empty() {
            meta.tools_len
        } else if rule
            .nested_array_paths
            .iter()
            .all(|p| p == "/functionDeclarations" || p == "/function_declarations")
            && rule.count_non_empty_object_fallback
        {
            meta.gemini_tools_count
        } else {
            let v: Value = zenpie_x::json::from_slice(raw_body).ok()?;
            return count_offered_tools(protocol, spec, &v);
        };
        return (total > 0).then(|| total.min(u32::MAX as usize) as u32);
    }
    let v: Value = zenpie_x::json::from_slice(raw_body).ok()?;
    count_offered_tools(protocol, spec, &v)
}

pub(in crate::gateway::inference) fn count_offered_tools(
    protocol: &InboundProtocol,
    spec: Option<&TelemetrySpec>,
    request: &Value,
) -> Option<u32> {
    if protocol.is_passthrough() {
        return None;
    }
    let Some(rule) = spec.and_then(|s| s.tools_offered.as_ref()) else {
        let total = request.get("tools").and_then(Value::as_array)?.len();
        return (total > 0).then(|| total.min(u32::MAX as usize) as u32);
    };
    let tools = request
        .pointer(&rule.array_path)
        .and_then(Value::as_array)?;
    let total: usize = if rule.nested_array_paths.is_empty() {
        tools.len()
    } else {
        tools
            .iter()
            .map(|entry| {
                if let Some(decls) = rule
                    .nested_array_paths
                    .iter()
                    .find_map(|p| entry.pointer(p).and_then(Value::as_array))
                {
                    decls.len()
                } else if rule.count_non_empty_object_fallback
                    && entry.as_object().is_some_and(|m| !m.is_empty())
                {
                    1
                } else {
                    0
                }
            })
            .sum()
    };
    (total > 0).then(|| total.min(u32::MAX as usize) as u32)
}

pub(super) fn all_when_match(val: &Value, conds: &[(String, Vec<String>)]) -> bool {
    conds.iter().all(|(ptr, allowed)| {
        val.pointer(ptr)
            .and_then(Value::as_str)
            .is_some_and(|s| allowed.iter().any(|a| a == s))
    })
}

pub(super) fn visit_nested<F: FnMut(&Value)>(val: &Value, paths: &[String], f: &mut F) {
    if paths.is_empty() {
        f(val);
        return;
    }
    if let Some(arr) = val.pointer(&paths[0]).and_then(Value::as_array) {
        for item in arr {
            visit_nested(item, &paths[1..], f);
        }
    }
}

pub(super) fn visit_indexed<F: FnMut(&Value, &[usize])>(
    val: &Value,
    paths: &[String],
    indices: &mut Vec<usize>,
    f: &mut F,
) {
    if paths.is_empty() {
        f(val, indices);
        return;
    }
    if let Some(arr) = val.pointer(&paths[0]).and_then(Value::as_array) {
        for (idx, item) in arr.iter().enumerate() {
            indices.push(idx);
            visit_indexed(item, &paths[1..], indices, f);
            indices.pop();
        }
    }
}

pub(super) fn eval_match_rule(root: &Value, rule: &JsonMatchRule) -> bool {
    if !all_when_match(root, &rule.when) {
        return false;
    }
    let mut matched = false;
    visit_nested(root, &rule.each_at, &mut |item| {
        if matched || !all_when_match(item, &rule.item_when) {
            return;
        }
        let guard_ok = rule
            .any_bool_not_true
            .iter()
            .all(|p| item.pointer(p).and_then(Value::as_bool) != Some(true));
        if !guard_ok {
            return;
        }
        let hit = rule.always
            || rule
                .any_non_empty_str
                .iter()
                .any(|p| non_empty_str(item.pointer(p)))
            || rule
                .any_non_null
                .iter()
                .any(|p| item.pointer(p).is_some_and(|v| !v.is_null()))
            || rule.any_non_empty_array.iter().any(|p| {
                item.pointer(p)
                    .and_then(Value::as_array)
                    .is_some_and(|a| !a.is_empty())
            })
            || rule
                .any_bool_true
                .iter()
                .any(|p| item.pointer(p).and_then(Value::as_bool) == Some(true));
        if hit {
            matched = true;
        }
    });
    matched
}

pub(super) fn build_tool_dedup_key(
    root: &Value,
    obj: &Value,
    rule: &ToolCallRule,
    indices: &[usize],
    item_pos: usize,
    seq_fallback: usize,
) -> Option<String> {
    let group = rule.dedup_group.as_deref()?;
    let outer = if rule.include_outer_pos && !indices.is_empty() {
        format!(":{}", indices[0])
    } else {
        String::new()
    };
    for ptr in &rule.dedup_paths {
        if let Some(n) = obj.pointer(ptr).and_then(Value::as_u64) {
            return Some(format!("{group}{outer}:idx:{n}"));
        }
        if let Some(s) = trimmed_non_empty(obj.pointer(ptr)) {
            return Some(format!("{group}{outer}:id:{s}"));
        }
    }
    for ptr in &rule.root_dedup_paths {
        if let Some(n) = root.pointer(ptr).and_then(Value::as_u64) {
            return Some(format!("{group}{outer}:root:{n}"));
        }
        if let Some(s) = trimmed_non_empty(root.pointer(ptr)) {
            return Some(format!("{group}{outer}:root:{s}"));
        }
    }
    if rule.dedup_fallback_pos {
        if indices.is_empty() && rule.object_paths.is_empty() {
            return Some(format!("{group}{outer}:seq:{seq_fallback}"));
        }
        return Some(format!("{group}{outer}:pos:{item_pos}"));
    }
    if rule.include_outer_pos && !outer.is_empty() {
        return Some(format!("{group}{outer}"));
    }
    None
}

fn eval_token_expr(u: &Value, expr: &TokenExpr) -> Option<u64> {
    match expr {
        TokenExpr::Pointer(p) => u.pointer(p).and_then(Value::as_u64),
        TokenExpr::Sum { sum } => {
            let mut any = false;
            let mut total = 0u64;
            for ptr in sum {
                if let Some(v) = u.pointer(ptr).and_then(Value::as_u64) {
                    any = true;
                    total = total.saturating_add(v);
                }
            }
            any.then_some(total)
        }
    }
}

pub(super) fn eval_token_candidates(u: &Value, exprs: &[TokenExpr]) -> Option<u64> {
    let mut saw_zero = false;
    for expr in exprs {
        if let Some(v) = eval_token_expr(u, expr) {
            if v > 0 {
                return Some(v);
            }
            saw_zero = true;
        }
    }
    saw_zero.then_some(0)
}

pub(super) fn merge_u64(slot: &mut Option<u64>, v: u64, mode: MergeMode) {
    match mode {
        MergeMode::Max => merge_max_u64(slot, v),
        MergeMode::Replace => *slot = Some(v),
        MergeMode::Add => *slot = Some(slot.unwrap_or(0).saturating_add(v)),
    }
}

pub(super) fn merge_max_u64(slot: &mut Option<u64>, v: u64) {
    *slot = Some(slot.map_or(v, |prev| prev.max(v)));
}

pub(super) fn pick_u64_prefer_nonzero(candidates: &[Option<u64>]) -> Option<u64> {
    let mut saw_zero = false;
    for &cand in candidates {
        if let Some(v) = cand {
            if v > 0 {
                return Some(v);
            }
            saw_zero = true;
        }
    }
    saw_zero.then_some(0)
}

pub(super) fn first_trimmed_str<'a>(val: &'a Value, paths: &[String]) -> Option<&'a str> {
    paths.iter().find_map(|p| trimmed_non_empty(val.pointer(p)))
}

pub(super) fn first_trimmed_str_slice<'a>(val: &'a Value, paths: &[&str]) -> Option<&'a str> {
    paths.iter().find_map(|p| trimmed_non_empty(val.pointer(p)))
}

pub(super) fn trimmed_non_empty(v: Option<&Value>) -> Option<&str> {
    v.and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn non_empty_str(v: Option<&Value>) -> bool {
    v.and_then(Value::as_str).is_some_and(|s| !s.is_empty())
}

pub(super) fn is_non_terminal_stop_reason(raw: &str) -> bool {
    matches!(
        raw.trim().to_ascii_lowercase().as_str(),
        "" | "null"
            | "none"
            | "unspecified"
            | "finish_reason_unspecified"
            | "in_progress"
            | "queued"
            | "running"
            | "pending"
            | "started"
            | "streaming"
            | "generating"
            | "created"
            | "cancelled"
            | "canceled"
    )
}

pub(super) fn is_terminal_sse_event_type(ev_type: &str) -> bool {
    matches!(
        ev_type,
        "message_stop"
            | "response.completed"
            | "response.incomplete"
            | "response.done"
            | "response.failed"
    )
}

pub(super) fn is_complete_json_bytes(raw: &[u8]) -> bool {
    let trimmed = raw.trim_ascii();
    let looks_closed = (trimmed.starts_with(b"{") && trimmed.ends_with(b"}"))
        || (trimmed.starts_with(b"[") && trimmed.ends_with(b"]"));
    if !looks_closed {
        return false;
    }
    zenpie_x::json::from_slice::<zenpie_x::json::Value>(trimmed).is_ok()
}

pub(in crate::gateway::inference) fn summarize_error_text(
    s: &Shared,
    extra_secrets: &[&str],
    raw: &str,
) -> String {
    let redacted = redact_observer_text(&s.keypools, extra_secrets, raw);
    let compact: String = redacted.split_whitespace().collect::<Vec<_>>().join(" ");
    compact.chars().take(240).collect()
}

pub(super) fn extract_served_model_from_value(
    val: &Value,
    spec: Option<&TelemetrySpec>,
) -> Option<String> {
    if let Some(s) = spec
        && let Some(m) = first_trimmed_str(val, &s.model_paths)
    {
        return Some(m.to_string());
    }
    first_trimmed_str_slice(val, FALLBACK_MODEL_PATHS).map(str::to_string)
}

pub(super) fn extract_served_model_from_sse_line(
    raw: &[u8],
    spec: Option<&TelemetrySpec>,
) -> Option<String> {
    let trimmed = raw.strip_suffix(b"\r").unwrap_or(raw);
    let line = std::str::from_utf8(trimmed).ok()?;
    let rest = line.strip_prefix("data:")?;
    let payload = rest.trim();
    if payload.is_empty() || payload == "[DONE]" {
        return None;
    }
    let has_custom_path = spec.is_some_and(|s| {
        s.model_paths
            .iter()
            .any(|p| !p.to_ascii_lowercase().contains("model"))
    });
    if !has_custom_path && !payload.contains("\"model") {
        return None;
    }
    let val = zenpie_x::json::from_str::<Value>(payload).ok()?;
    extract_served_model_from_value(&val, spec)
}

pub(super) fn starts_with_sse_prefix(tail: &[u8]) -> bool {
    tail.starts_with(b"data:")
        || tail.starts_with(b"event:")
        || tail.starts_with(b":")
        || tail.starts_with(b"id:")
        || tail.starts_with(b"retry:")
}

pub(in crate::gateway::inference) fn extract_served_model_from_bytes(
    bytes: &[u8],
    spec: Option<&TelemetrySpec>,
) -> Option<String> {
    let pos = bytes.iter().position(|b| !b.is_ascii_whitespace())?;
    let tail = &bytes[pos..];
    if starts_with_sse_prefix(tail) {
        for raw_line in bytes.split(|&b| b == b'\n') {
            if let Some(m) = extract_served_model_from_sse_line(raw_line, spec) {
                return Some(m);
            }
        }
        return None;
    }
    if let Ok(val) = zenpie_x::json::from_slice::<Value>(tail) {
        return match val {
            Value::Array(items) => items
                .iter()
                .find_map(|item| extract_served_model_from_value(item, spec)),
            other => extract_served_model_from_value(&other, spec),
        };
    }
    if tail.starts_with(b"[") {
        let trimmed = tail.trim_ascii_end();
        if !trimmed.ends_with(b"]") {
            let prefix = trimmed.strip_suffix(b",").unwrap_or(trimmed);
            let mut candidate = Vec::with_capacity(prefix.len() + 1);
            candidate.extend_from_slice(prefix);
            candidate.push(b']');
            if let Ok(Value::Array(items)) = zenpie_x::json::from_slice::<Value>(&candidate) {
                return items
                    .iter()
                    .find_map(|item| extract_served_model_from_value(item, spec));
            }
        }
    }
    None
}
