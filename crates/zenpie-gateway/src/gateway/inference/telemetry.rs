//! 声明式响应遥测解释器：流式 SSE 与非流式 JSON 零缓冲遥测追踪（热路径零 Wasm 调用）。
//!
//! 规则表由激活的 `Slot::Protocol` 插件在 `capabilities()` 中声明并按插件代际缓存；
//! 未安装协议插件时退回到极简通用 `usage` 兜底，保证同协议直通仍可提取基础用量与模型名。

mod stream;

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Instant;

use serde_json::Value;
use zenpie_api::{RequestPhase, TraceToolCall};

pub(super) use self::stream::{
    ServedModelSlot, StreamCompletionContext, build_inference_observer_event,
    tap_upstream_served_model, wrap_telemetry_body,
};
use super::InboundProtocol;
use super::route_resolve::ms_since;
use crate::gateway::Shared;
use crate::gateway::pipeline::redact_observer_text;
use crate::gateway::protocol::{
    InputNormalization, JsonMatchRule, MergeMode, TelemetrySpec, TokenExpr, ToolCallRule,
    WebSearchRule,
};
use crate::gateway::trace::TraceTelemetry;

/// SSE 单行缓冲上限，避免畸形超长行导致内存膨胀。
const MAX_SSE_LINE_BYTES: usize = 512 * 1024;
/// 非流式 JSON 响应遥测缓冲上限（超出后继续原样转发，但停止缓存解析）。
pub(super) const MAX_JSON_TELEMETRY_BYTES: usize = 4 * 1024 * 1024;
/// 无协议规则表时的通用上游返回模型名 JSON Pointer 兜底路径。
pub(super) const FALLBACK_MODEL_PATHS: &[&str] = &[
    "/model",
    "/response/model",
    "/message/model",
    "/modelVersion",
    "/model_version",
    "/response/modelVersion",
    "/response/model_version",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TelemetryMode {
    Auto,
    Sse,
    Json,
}

/// 零延迟透传遥测跟踪器：边转发响应块边依声明式规则提取 TTFT、Token、Cache 与工具调用。
pub(super) struct StreamTelemetryTracker {
    spec: Option<Arc<TelemetrySpec>>,
    pub(super) mode: TelemetryMode,
    expect_stream: bool,
    req_t0: Instant,
    first_chunk_ms: Option<u64>,
    pub(super) ttft_ms: Option<u64>,
    line_buf: Vec<u8>,
    line_overflow: bool,
    pub(super) json_buf: Vec<u8>,
    pub(super) json_overflow: bool,
    raw_input_tokens: Option<u64>,
    output_tokens: Option<u64>,
    cache_read_tokens: Option<u64>,
    cache_write_tokens: Option<u64>,
    total_tokens: Option<u64>,
    served_model: Option<String>,
    reasoning_tokens: Option<u64>,
    reasoning_observed: bool,
    stop_reason: Option<String>,
    pub(super) error_message: Option<String>,
    web_search_requests: Option<u32>,
    counted_ws_ids: BTreeSet<String>,
    grounding_ws_counted: bool,
    seen_tool_call_keys: BTreeSet<String>,
    tool_calls: Vec<TraceToolCall>,
    pub(super) current_phase: Option<RequestPhase>,
    pub(super) active_tool: Option<String>,
    approx_output_bytes: u64,
}

impl StreamTelemetryTracker {
    #[cfg(test)]
    pub(super) fn new(protocol: InboundProtocol, hint_sse: bool, req_t0: Instant) -> Self {
        Self::with_spec(protocol, None, hint_sse, req_t0)
    }

    pub(super) fn with_spec(
        protocol: InboundProtocol,
        spec: Option<Arc<TelemetrySpec>>,
        hint_sse: bool,
        req_t0: Instant,
    ) -> Self {
        let force_json = protocol.is_passthrough() || spec.as_deref().is_some_and(|s| s.force_json);
        let mode = if force_json {
            TelemetryMode::Json
        } else if hint_sse {
            TelemetryMode::Sse
        } else {
            TelemetryMode::Auto
        };
        Self {
            spec,
            mode,
            expect_stream: hint_sse,
            req_t0,
            first_chunk_ms: None,
            ttft_ms: None,
            line_buf: Vec::new(),
            line_overflow: false,
            json_buf: Vec::new(),
            json_overflow: false,
            raw_input_tokens: None,
            output_tokens: None,
            cache_read_tokens: None,
            cache_write_tokens: None,
            total_tokens: None,
            served_model: None,
            reasoning_tokens: None,
            reasoning_observed: false,
            stop_reason: None,
            error_message: None,
            web_search_requests: None,
            counted_ws_ids: BTreeSet::new(),
            grounding_ws_counted: false,
            seen_tool_call_keys: BTreeSet::new(),
            tool_calls: Vec::new(),
            current_phase: None,
            active_tool: None,
            approx_output_bytes: 0,
        }
    }

    /// 显式声明本次请求是否期望流式响应（用于区分非流式 JSON 与 Gemini 非 SSE JSON 数组流）。
    pub(super) fn with_expect_stream(mut self, expect_stream: bool) -> Self {
        self.expect_stream = expect_stream;
        self
    }

    pub(super) fn output_tokens_est(&self) -> Option<u64> {
        self.output_tokens.or_else(|| {
            (self.approx_output_bytes > 0).then(|| (self.approx_output_bytes / 4).max(1))
        })
    }

    fn record_tool_call(&mut self, dedup_key: Option<String>, name: &str, kind: &str) {
        let name = name.trim();
        if name.is_empty() {
            return;
        }
        if let Some(key) = dedup_key
            && !self.seen_tool_call_keys.insert(key)
        {
            return;
        }
        if let Some(existing) = self
            .tool_calls
            .iter_mut()
            .find(|tc| tc.name == name && tc.kind == kind)
        {
            existing.count = existing.count.saturating_add(1);
        } else {
            self.tool_calls.push(TraceToolCall {
                name: name.to_string(),
                kind: kind.to_string(),
                count: 1,
            });
        }
    }

    fn feed(&mut self, chunk: &[u8]) -> bool {
        self.feed_at(chunk, ms_since(self.req_t0))
    }

    /// 喂入一段原始响应字节；若本块首次观测到真实首字（TTFT 从 `None` 变为 `Some`）则返回 `true`。
    pub(super) fn feed_at(&mut self, chunk: &[u8], now_ms: u64) -> bool {
        if chunk.is_empty() {
            return false;
        }
        let had_ttft = self.ttft_ms.is_some();
        self.first_chunk_ms.get_or_insert(now_ms);

        if self.mode == TelemetryMode::Auto {
            if let Some(pos) = chunk.iter().position(|b| !b.is_ascii_whitespace()) {
                let tail = &chunk[pos..];
                if starts_with_sse_prefix(tail) {
                    self.mode = TelemetryMode::Sse;
                } else {
                    self.mode = TelemetryMode::Json;
                }
            } else {
                return false;
            }
        }

        match self.mode {
            TelemetryMode::Sse => self.feed_sse(chunk, now_ms),
            TelemetryMode::Json => self.feed_json(chunk, now_ms),
            TelemetryMode::Auto => {}
        }

        !had_ttft && self.ttft_ms.is_some()
    }

    fn feed_sse(&mut self, chunk: &[u8], now_ms: u64) {
        let mut rest = chunk;
        while !rest.is_empty() {
            if let Some(nl) = rest.iter().position(|&b| b == b'\n') {
                let seg = &rest[..nl];
                rest = &rest[nl + 1..];
                if self.line_overflow {
                    self.line_buf.clear();
                    self.line_overflow = false;
                    continue;
                }
                if self.line_buf.is_empty() {
                    if !seg.is_empty() && seg.len() <= MAX_SSE_LINE_BYTES {
                        self.inspect_sse_line(seg, now_ms);
                    }
                } else {
                    if self.line_buf.len().saturating_add(seg.len()) <= MAX_SSE_LINE_BYTES {
                        self.line_buf.extend_from_slice(seg);
                        let line = std::mem::take(&mut self.line_buf);
                        self.inspect_sse_line(&line, now_ms);
                        self.line_buf = line;
                        self.line_buf.clear();
                    } else {
                        self.line_buf.clear();
                    }
                }
            } else {
                if !self.line_overflow {
                    if self.line_buf.len().saturating_add(rest.len()) <= MAX_SSE_LINE_BYTES {
                        self.line_buf.extend_from_slice(rest);
                    } else {
                        self.line_overflow = true;
                        self.line_buf.clear();
                    }
                }
                break;
            }
        }
    }

    fn inspect_sse_line(&mut self, raw: &[u8], now_ms: u64) {
        let trimmed = raw.strip_suffix(b"\r").unwrap_or(raw);
        let Ok(line) = std::str::from_utf8(trimmed) else {
            return;
        };
        let Some(rest) = line.strip_prefix("data:") else {
            return;
        };
        let payload = rest.trim();
        if payload.is_empty() || payload == "[DONE]" {
            return;
        }
        // 已完成首字与模型采集且已处于稳定 Answering（或无 phase_rules）后，按预编译键集合快筛：
        // 纯文本增量块零 JSON DOM 解析，同时持续估算输出 Token。
        if self.ttft_ms.is_some()
            && self.served_model.is_some()
            && let Some(spec) = self.spec.as_deref()
            && (spec.phase_rules.is_empty() || self.current_phase == Some(RequestPhase::Answering))
            && (self.reasoning_observed || spec.reasoning_observed_rules.is_empty())
            && !spec.post_ttft_signal_keys.is_empty()
            && !spec
                .post_ttft_signal_keys
                .iter()
                .any(|k| payload.contains(k.as_str()))
        {
            self.approx_output_bytes = self
                .approx_output_bytes
                .saturating_add(payload.len().min(512) as u64);
            return;
        }
        if let Ok(val) = serde_json::from_str::<Value>(payload) {
            self.inspect_json_value(&val, now_ms, true);
        }
    }

    fn feed_json(&mut self, chunk: &[u8], now_ms: u64) {
        if !self.json_overflow {
            if self.json_buf.len().saturating_add(chunk.len()) <= MAX_JSON_TELEMETRY_BYTES {
                self.json_buf.extend_from_slice(chunk);
            } else {
                self.json_overflow = true;
                self.json_buf.clear();
            }
        }
        if self.expect_stream
            && self.ttft_ms.is_none()
            && let Some(spec) = self.spec.as_deref()
            && !spec.json_chunk_ttft_markers.is_empty()
            && let Ok(s) = std::str::from_utf8(chunk)
            && spec
                .json_chunk_ttft_markers
                .iter()
                .any(|m| s.contains(m.as_str()))
        {
            self.ttft_ms = Some(now_ms);
        }
    }

    fn inspect_json_value(&mut self, val: &Value, now_ms: u64, detect_ttft: bool) {
        let Some(spec) = self.spec.clone() else {
            self.inspect_generic_fallback(val, now_ms, detect_ttft);
            return;
        };

        if detect_ttft
            && self.ttft_ms.is_none()
            && spec.ttft_rules.iter().any(|r| eval_match_rule(val, r))
        {
            self.ttft_ms = Some(now_ms);
        }

        if !self.reasoning_observed
            && spec
                .reasoning_observed_rules
                .iter()
                .any(|r| eval_match_rule(val, r))
        {
            self.reasoning_observed = true;
        }

        if let Some(m) = first_trimmed_str(val, &spec.model_paths) {
            self.served_model = Some(m.to_string());
        }

        for rule in &spec.finish_reason_rules {
            if rule.only_if_unset && self.stop_reason.is_some() {
                continue;
            }
            if !all_when_match(val, &rule.when) {
                continue;
            }
            visit_nested(val, &rule.each_at, &mut |item| {
                if let Some(reason) = first_trimmed_str(item, &rule.paths) {
                    self.stop_reason = Some(reason.to_string());
                }
            });
        }

        for rule in &spec.error_message_rules {
            if !all_when_match(val, &rule.when) {
                continue;
            }
            if let Some(req_ptr) = rule.require_pointer.as_deref()
                && val.pointer(req_ptr).is_none_or(Value::is_null)
            {
                continue;
            }
            if let Some(msg) = first_trimmed_str(val, &rule.paths) {
                self.error_message = Some(msg.to_string());
            }
        }

        for rule in &spec.tool_call_rules {
            self.apply_tool_call_rule(val, rule);
        }

        if detect_ttft && !spec.phase_rules.is_empty() {
            if spec
                .phase_rules
                .tool_calling_rules
                .iter()
                .any(|r| eval_match_rule(val, r))
            {
                self.current_phase = Some(RequestPhase::ToolCalling);
                if let Some(last) = self.tool_calls.last() {
                    self.active_tool = Some(last.name.clone());
                }
            } else if spec
                .phase_rules
                .thinking_rules
                .iter()
                .any(|r| eval_match_rule(val, r))
            {
                self.current_phase = Some(RequestPhase::Thinking);
                self.active_tool = None;
                self.approx_output_bytes = self.approx_output_bytes.saturating_add(16);
            } else if spec
                .phase_rules
                .answering_rules
                .iter()
                .any(|r| eval_match_rule(val, r))
            {
                self.current_phase = Some(RequestPhase::Answering);
                self.active_tool = None;
                self.approx_output_bytes = self.approx_output_bytes.saturating_add(16);
            }
        }

        for ws_rule in &spec.web_search_rules {
            self.apply_web_search_rule(val, &spec.usage.roots, ws_rule);
        }

        for root_ptr in &spec.usage.roots {
            let Some(u) = val.pointer(root_ptr).filter(|v| v.is_object()) else {
                continue;
            };
            let merge = spec.usage.merge;
            if let Some(v) = eval_token_candidates(u, &spec.usage.input_tokens) {
                merge_u64(&mut self.raw_input_tokens, v, merge);
            }
            if let Some(v) = eval_token_candidates(u, &spec.usage.output_tokens) {
                merge_u64(&mut self.output_tokens, v, merge);
            }
            if let Some(v) = eval_token_candidates(u, &spec.usage.reasoning_tokens) {
                merge_u64(&mut self.reasoning_tokens, v, merge);
                if v > 0 {
                    self.reasoning_observed = true;
                }
            }
            if let Some(v) = eval_token_candidates(u, &spec.usage.cache_read_tokens) {
                merge_u64(&mut self.cache_read_tokens, v, merge);
            }
            if let Some(v) = eval_token_candidates(u, &spec.usage.cache_write_tokens) {
                merge_u64(&mut self.cache_write_tokens, v, merge);
            }
            if let Some(v) = eval_token_candidates(u, &spec.usage.total_tokens) {
                merge_u64(&mut self.total_tokens, v, merge);
            }
        }
    }

    /// 无协议插件时的通用 `usage` 与阶段兜底：覆盖 OpenAI Chat / Responses / Anthropic / Gemini
    /// 常见流式字段，避免未加载 `protocol-bridge` 时流转图长期停留在「连接中」。
    fn inspect_generic_fallback(&mut self, val: &Value, now_ms: u64, detect_ttft: bool) {
        if detect_ttft && let Some((phase, tool)) = stream::detect_fallback_phase(val) {
            if self.ttft_ms.is_none() {
                self.ttft_ms = Some(now_ms);
            }
            if phase == RequestPhase::Thinking {
                self.reasoning_observed = true;
            }
            self.current_phase = Some(phase);
            match phase {
                RequestPhase::ToolCalling => {
                    if let Some(name) = tool {
                        self.active_tool = Some(name);
                    }
                }
                _ => {
                    self.active_tool = None;
                    self.approx_output_bytes = self.approx_output_bytes.saturating_add(16);
                }
            }
        }
        if let Some(m) = first_trimmed_str_slice(val, FALLBACK_MODEL_PATHS) {
            self.served_model = Some(m.to_string());
        }
        if let Some(r) = first_trimmed_str_slice(
            val,
            &["/choices/0/finish_reason", "/stop_reason", "/status"],
        ) {
            self.stop_reason = Some(r.to_string());
        }
        for root in [
            "/usage",
            "/response/usage",
            "/meta/tokens",
            "/meta/billed_units",
        ] {
            let Some(u) = val.pointer(root).filter(|v| v.is_object()) else {
                continue;
            };
            if let Some(v) = pick_u64_prefer_nonzero(&[
                u.get("prompt_tokens").and_then(Value::as_u64),
                u.get("input_tokens").and_then(Value::as_u64),
                u.get("search_units").and_then(Value::as_u64),
            ]) {
                merge_max_u64(&mut self.raw_input_tokens, v);
            }
            if let Some(v) = pick_u64_prefer_nonzero(&[
                u.get("completion_tokens").and_then(Value::as_u64),
                u.get("output_tokens").and_then(Value::as_u64),
            ]) {
                merge_max_u64(&mut self.output_tokens, v);
            }
            if let Some(v) = pick_u64_prefer_nonzero(&[
                u.pointer("/completion_tokens_details/reasoning_tokens")
                    .and_then(Value::as_u64),
                u.pointer("/output_tokens_details/reasoning_tokens")
                    .and_then(Value::as_u64),
            ]) {
                merge_max_u64(&mut self.reasoning_tokens, v);
                if v > 0 {
                    self.reasoning_observed = true;
                }
            }
            if let Some(v) = pick_u64_prefer_nonzero(&[
                u.pointer("/prompt_tokens_details/cached_tokens")
                    .and_then(Value::as_u64),
                u.pointer("/input_tokens_details/cached_tokens")
                    .and_then(Value::as_u64),
                u.get("cached_tokens").and_then(Value::as_u64),
                u.get("cache_read_input_tokens").and_then(Value::as_u64),
                u.get("cache_read_tokens").and_then(Value::as_u64),
            ]) {
                merge_max_u64(&mut self.cache_read_tokens, v);
            }
            if let Some(v) = pick_u64_prefer_nonzero(&[
                u.get("cache_creation_input_tokens").and_then(Value::as_u64),
                u.get("cache_write_tokens").and_then(Value::as_u64),
            ]) {
                merge_max_u64(&mut self.cache_write_tokens, v);
            }
            if let Some(v) = u.get("total_tokens").and_then(Value::as_u64) {
                merge_max_u64(&mut self.total_tokens, v);
            }
        }
    }

    fn apply_tool_call_rule(&mut self, root: &Value, rule: &ToolCallRule) {
        if !all_when_match(root, &rule.when) {
            return;
        }
        let mut collected: Vec<(Option<String>, String, String)> = Vec::new();
        let mut indices = Vec::new();
        visit_indexed(root, &rule.each_at, &mut indices, &mut |item, idxs| {
            let mut process_obj = |obj: &Value, item_pos: usize| {
                let item_type = rule
                    .type_pointer
                    .as_deref()
                    .and_then(|p| obj.pointer(p))
                    .and_then(Value::as_str);
                if !rule.allowed_types.is_empty()
                    && !item_type.is_some_and(|t| rule.allowed_types.iter().any(|a| a == t))
                {
                    return;
                }
                let Some(name) = first_trimmed_str(obj, &rule.name_paths) else {
                    return;
                };
                let kind = item_type
                    .and_then(|t| rule.kind_map.get(t))
                    .map(String::as_str)
                    .unwrap_or(&rule.default_kind);
                let dedup_key = build_tool_dedup_key(
                    root,
                    obj,
                    rule,
                    idxs,
                    item_pos,
                    self.seen_tool_call_keys.len() + collected.len(),
                );
                collected.push((dedup_key, name.to_string(), kind.to_string()));
            };
            if rule.object_paths.is_empty() {
                let pos = idxs.last().copied().unwrap_or(0);
                process_obj(item, pos);
            } else {
                for (obj_idx, ptr) in rule.object_paths.iter().enumerate() {
                    if let Some(sub) = item.pointer(ptr).filter(|v| !v.is_null()) {
                        process_obj(sub, obj_idx);
                    }
                }
            }
        });
        for (key, name, kind) in collected {
            self.record_tool_call(key, &name, &kind);
        }
    }

    fn apply_web_search_rule(
        &mut self,
        root: &Value,
        usage_roots: &[String],
        rule: &WebSearchRule,
    ) {
        match rule {
            WebSearchRule::UsageU64 { usage_pointer } => {
                for rptr in usage_roots {
                    if let Some(ws) = root
                        .pointer(rptr)
                        .and_then(|u| u.pointer(usage_pointer))
                        .and_then(Value::as_u64)
                        .filter(|&n| n > 0)
                    {
                        let count = ws.min(u64::from(u32::MAX)) as u32;
                        self.web_search_requests =
                            Some(self.web_search_requests.map_or(count, |p| p.max(count)));
                    }
                }
            }
            WebSearchRule::DistinctItems {
                when,
                each_at,
                object_path,
                item_when,
                id_path,
                fallback_prefix,
            } => {
                if !all_when_match(root, when) {
                    return;
                }
                let mut indices = Vec::new();
                visit_indexed(root, each_at, &mut indices, &mut |item, idxs| {
                    let target = match object_path.as_deref() {
                        Some(p) => match item.pointer(p).filter(|v| !v.is_null()) {
                            Some(sub) => sub,
                            None => return,
                        },
                        None => item,
                    };
                    if !all_when_match(target, item_when) {
                        return;
                    }
                    let pos = idxs.last().copied().unwrap_or(self.counted_ws_ids.len());
                    let key = id_path
                        .as_deref()
                        .and_then(|p| trimmed_non_empty(target.pointer(p)))
                        .map(str::to_string)
                        .unwrap_or_else(|| format!("{fallback_prefix}_{pos}"));
                    if self.counted_ws_ids.insert(key) {
                        let next = self.counted_ws_ids.len() as u32;
                        self.web_search_requests =
                            Some(self.web_search_requests.map_or(next, |p| p.max(next)));
                    }
                });
            }
            WebSearchRule::GroundingOnce {
                each_at,
                object_paths,
                query_array_paths,
                chunk_array_paths,
            } => {
                if self.grounding_ws_counted {
                    return;
                }
                visit_nested(root, each_at, &mut |item| {
                    if self.grounding_ws_counted {
                        return;
                    }
                    let Some(gm) = object_paths.iter().find_map(|p| item.pointer(p)) else {
                        return;
                    };
                    let q_count = query_array_paths
                        .iter()
                        .find_map(|p| gm.pointer(p).and_then(Value::as_array))
                        .map_or(0, Vec::len);
                    let has_chunks = chunk_array_paths
                        .iter()
                        .find_map(|p| gm.pointer(p).and_then(Value::as_array))
                        .is_some_and(|a| !a.is_empty());
                    let count = q_count.max(usize::from(has_chunks)) as u32;
                    if count > 0 {
                        self.grounding_ws_counted = true;
                        self.web_search_requests =
                            Some(self.web_search_requests.map_or(count, |p| p.max(count)));
                    }
                });
            }
        }
    }

    fn resolved_input_tokens(&self) -> Option<u64> {
        let Some(spec) = self.spec.as_deref() else {
            if self.raw_input_tokens.is_none() && self.output_tokens.is_none() {
                return self.total_tokens;
            }
            return self.raw_input_tokens;
        };
        let fallback_total = || {
            (self.raw_input_tokens.is_none()
                && self.output_tokens.is_none()
                && spec.usage.total_tokens_fallback)
                .then_some(self.total_tokens)
                .flatten()
        };
        match spec.usage.input_normalization {
            InputNormalization::AddCache => {
                if self.raw_input_tokens.is_some()
                    || self.cache_read_tokens.is_some()
                    || self.cache_write_tokens.is_some()
                {
                    Some(
                        self.raw_input_tokens
                            .unwrap_or(0)
                            .saturating_add(self.cache_read_tokens.unwrap_or(0))
                            .saturating_add(self.cache_write_tokens.unwrap_or(0)),
                    )
                } else {
                    fallback_total()
                }
            }
            InputNormalization::AddCacheIfLtCacheSum => {
                let cache_sum = self
                    .cache_read_tokens
                    .unwrap_or(0)
                    .saturating_add(self.cache_write_tokens.unwrap_or(0));
                match self.raw_input_tokens {
                    Some(inp) if cache_sum > 0 && inp < cache_sum => {
                        Some(inp.saturating_add(cache_sum))
                    }
                    Some(inp) => Some(inp),
                    None if cache_sum > 0 => Some(cache_sum),
                    None => fallback_total(),
                }
            }
            InputNormalization::Direct => self.raw_input_tokens.or_else(fallback_total),
        }
    }

    fn finish(self) -> TraceTelemetry {
        let end_ms = ms_since(self.req_t0);
        self.finish_at(end_ms)
    }

    pub(super) fn finish_at(mut self, end_ms: u64) -> TraceTelemetry {
        match self.mode {
            TelemetryMode::Sse => {
                if !self.line_overflow && !self.line_buf.is_empty() {
                    let line = std::mem::take(&mut self.line_buf);
                    self.inspect_sse_line(&line, end_ms);
                }
            }
            TelemetryMode::Json => {
                if !self.json_overflow && !self.json_buf.is_empty() {
                    let raw = std::mem::take(&mut self.json_buf);
                    if let Ok(val) = serde_json::from_slice::<Value>(&raw) {
                        match val {
                            Value::Array(items) => {
                                for item in &items {
                                    self.inspect_json_value(item, end_ms, false);
                                }
                            }
                            other => self.inspect_json_value(&other, end_ms, false),
                        }
                    }
                }
            }
            TelemetryMode::Auto => {}
        }
        let ttft_ms = if !self.expect_stream && self.mode == TelemetryMode::Json {
            None
        } else {
            self.ttft_ms.or(self.first_chunk_ms)
        };
        TraceTelemetry {
            total_ms: Some(end_ms),
            ttft_ms,
            input_tokens: self.resolved_input_tokens(),
            output_tokens: self.output_tokens,
            cache_read_tokens: self.cache_read_tokens,
            cache_write_tokens: self.cache_write_tokens,
            served_model: self.served_model,
            reasoning_tokens: self.reasoning_tokens,
            reasoning_observed: self.reasoning_observed,
            stop_reason: self.stop_reason,
            web_search_requests: self.web_search_requests,
            web_search_mode: None,
            tool_calls: self.tool_calls,
        }
    }
}

/// 统计入站推理请求 JSON 中向模型声明的可用工具数量（无工具或 0 个时返回 `None`）。
pub(super) fn count_offered_tools(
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

fn all_when_match(val: &Value, conds: &[(String, Vec<String>)]) -> bool {
    conds.iter().all(|(ptr, allowed)| {
        val.pointer(ptr)
            .and_then(Value::as_str)
            .is_some_and(|s| allowed.iter().any(|a| a == s))
    })
}

fn visit_nested<F: FnMut(&Value)>(val: &Value, paths: &[String], f: &mut F) {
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

fn visit_indexed<F: FnMut(&Value, &[usize])>(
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

fn eval_match_rule(root: &Value, rule: &JsonMatchRule) -> bool {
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

fn build_tool_dedup_key(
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

fn eval_token_candidates(u: &Value, exprs: &[TokenExpr]) -> Option<u64> {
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

fn merge_u64(slot: &mut Option<u64>, v: u64, mode: MergeMode) {
    match mode {
        MergeMode::Max => merge_max_u64(slot, v),
        MergeMode::Replace => *slot = Some(v),
        MergeMode::Add => *slot = Some(slot.unwrap_or(0).saturating_add(v)),
    }
}

fn merge_max_u64(slot: &mut Option<u64>, v: u64) {
    *slot = Some(slot.map_or(v, |prev| prev.max(v)));
}

/// 从一组候选解析值中优先返回首个大于 0 的非零值；若全部为 0 则返回 `Some(0)`；全缺失/`null` 返回 `None`。
fn pick_u64_prefer_nonzero(candidates: &[Option<u64>]) -> Option<u64> {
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

fn first_trimmed_str<'a>(val: &'a Value, paths: &[String]) -> Option<&'a str> {
    paths.iter().find_map(|p| trimmed_non_empty(val.pointer(p)))
}

fn first_trimmed_str_slice<'a>(val: &'a Value, paths: &[&str]) -> Option<&'a str> {
    paths.iter().find_map(|p| trimmed_non_empty(val.pointer(p)))
}

fn trimmed_non_empty(v: Option<&Value>) -> Option<&str> {
    v.and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn non_empty_str(v: Option<&Value>) -> bool {
    v.and_then(Value::as_str).is_some_and(|s| !s.is_empty())
}

pub(super) fn summarize_error_text(s: &Shared, extra_secrets: &[&str], raw: &str) -> String {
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
    let val = serde_json::from_str::<Value>(payload).ok()?;
    extract_served_model_from_value(&val, spec)
}

/// 判定首非空白字节是否符合 SSE 帧起始约定（含 `:` 心跳注释与 `id:` / `retry:` 字段）。
pub(super) fn starts_with_sse_prefix(tail: &[u8]) -> bool {
    tail.starts_with(b"data:")
        || tail.starts_with(b"event:")
        || tail.starts_with(b":")
        || tail.starts_with(b"id:")
        || tail.starts_with(b"retry:")
}

/// 从原始上游响应字节（JSON 对象、JSON 数组或 SSE 帧序列）中提取首个非空上游返回模型名。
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
    if let Ok(val) = serde_json::from_slice::<Value>(tail) {
        return match val {
            Value::Array(items) => items
                .iter()
                .find_map(|item| extract_served_model_from_value(item, spec)),
            other => extract_served_model_from_value(&other, spec),
        };
    }
    // 兼容流式 JSON 数组（如 Gemini 非 SSE 分块数组）：首个分块以 `[` 开头且尚未闭合 `]`。
    if tail.starts_with(b"[") {
        let trimmed = tail.trim_ascii_end();
        if !trimmed.ends_with(b"]") {
            let prefix = trimmed.strip_suffix(b",").unwrap_or(trimmed);
            let mut candidate = Vec::with_capacity(prefix.len() + 1);
            candidate.extend_from_slice(prefix);
            candidate.push(b']');
            if let Ok(Value::Array(items)) = serde_json::from_slice::<Value>(&candidate) {
                return items
                    .iter()
                    .find_map(|item| extract_served_model_from_value(item, spec));
            }
        }
    }
    None
}
