mod eval;
mod preview;
pub(super) use preview::{browser_action, browser_usage, mask_browser_calls, mcp_section};
mod stream;

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Instant;

use zenpie_api::{RequestPhase, TraceToolCall};
use zenpie_x::json::Value;

pub(in crate::gateway::inference) use self::eval::extract_served_model_from_bytes;
use self::eval::{
    all_when_match, build_tool_dedup_key, eval_match_rule, eval_token_candidates,
    extract_served_model_from_sse_line, first_trimmed_str, first_trimmed_str_slice,
    is_complete_json_bytes, is_non_terminal_stop_reason, is_terminal_sse_event_type, merge_max_u64,
    merge_u64, pick_u64_prefer_nonzero, starts_with_sse_prefix, trimmed_non_empty, visit_indexed,
    visit_nested,
};
pub(super) use self::eval::{count_offered_tools_meta, summarize_error_text};
pub(super) use self::stream::{
    BillingUsageOverride, BillingUsageSlot, DispatchMeta, ServedModelSlot, StreamCompletionContext,
    await_pending_inspection, build_inference_observer_event, tap_upstream_served_model,
    wrap_telemetry_body,
};
use super::InboundProtocol;
use super::route_resolve::ms_since;
use crate::gateway::protocol::{InputNormalization, TelemetrySpec, ToolCallRule, WebSearchRule};
use crate::gateway::trace::TraceTelemetry;

const MAX_SSE_LINE_BYTES: usize = 512 * 1024;
pub(super) const MAX_JSON_TELEMETRY_BYTES: usize = 4 * 1024 * 1024;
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

pub(super) struct StreamTelemetryTracker {
    spec: Option<Arc<TelemetrySpec>>,
    pub(super) mode: TelemetryMode,
    probe_buf: Vec<u8>,
    expect_stream: bool,
    req_t0: Instant,
    first_chunk_ms: Option<u64>,
    pub(super) ttft_ms: Option<u64>,
    pub(super) first_text_ms: Option<u64>,
    line_buf: Vec<u8>,
    line_overflow: bool,
    pub(super) json_buf: Vec<u8>,
    pub(super) json_overflow: bool,
    raw_input_tokens: Option<u64>,
    output_tokens: Option<u64>,
    cache_read_tokens: Option<u64>,
    cache_write_tokens: Option<u64>,
    cache_write_1h_tokens: Option<u64>,
    reported_cost_usd: Option<f64>,
    total_tokens: Option<u64>,
    served_model: Option<String>,
    reasoning_tokens: Option<u64>,
    reasoning_observed: bool,
    stop_reason: Option<String>,
    saw_terminal_finish: bool,
    saw_stream_done: bool,
    pub(super) error_message: Option<String>,
    web_search_requests: Option<u32>,
    counted_ws_ids: BTreeSet<String>,
    grounding_ws_counted: bool,
    seen_tool_call_keys: BTreeSet<String>,
    tool_calls: Vec<TraceToolCall>,
    pub(super) current_phase: Option<RequestPhase>,
    pub(super) active_tool: Option<String>,
    approx_output_bytes: u64,
    preview: Option<preview::OutputPreview>,
}

fn pick_reported_cost(u: &Value) -> Option<f64> {
    ["cost", "cost_usd"]
        .iter()
        .find_map(|k| {
            let v = u.get(*k)?;
            v.as_f64()
                .or_else(|| v.as_str().and_then(|s| s.trim().parse::<f64>().ok()))
        })
        .filter(|c| c.is_finite() && *c >= 0.0)
}

impl StreamTelemetryTracker {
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
            probe_buf: Vec::new(),
            expect_stream: hint_sse,
            req_t0,
            first_chunk_ms: None,
            ttft_ms: None,
            first_text_ms: None,
            line_buf: Vec::new(),
            line_overflow: false,
            json_buf: Vec::new(),
            json_overflow: false,
            raw_input_tokens: None,
            output_tokens: None,
            cache_read_tokens: None,
            cache_write_tokens: None,
            cache_write_1h_tokens: None,
            reported_cost_usd: None,
            total_tokens: None,
            served_model: None,
            reasoning_tokens: None,
            reasoning_observed: false,
            stop_reason: None,
            saw_terminal_finish: false,
            saw_stream_done: false,
            error_message: None,
            web_search_requests: None,
            counted_ws_ids: BTreeSet::new(),
            grounding_ws_counted: false,
            seen_tool_call_keys: BTreeSet::new(),
            tool_calls: Vec::new(),
            current_phase: None,
            active_tool: None,
            approx_output_bytes: 0,
            preview: None,
        }
    }

    pub(super) fn with_expect_stream(mut self, expect_stream: bool) -> Self {
        self.expect_stream = expect_stream;
        self
    }

    fn capture_preview(&mut self, enabled: bool) {
        self.preview = enabled.then(preview::OutputPreview::default);
    }

    pub(super) fn output_tokens_est(&self) -> Option<u64> {
        // Some providers send a single nonzero count at message_start and no
        // further usage until the end. Keep the live estimate independent of billing.
        let reported = self.output_tokens.filter(|&n| n > 0);
        let estimate = (self.approx_output_bytes > 0).then(|| self.approx_output_bytes.div_ceil(4));
        if self.has_sse_completion() {
            reported.or(estimate)
        } else {
            reported.max(estimate)
        }
    }

    pub(super) fn live_cache_read_tokens(&self) -> Option<u64> {
        self.cache_read_tokens
    }

    pub(super) fn has_sse_completion(&self) -> bool {
        self.saw_stream_done || self.saw_terminal_finish
    }

    pub(super) fn is_complete_json_body(&self) -> bool {
        self.is_complete_json_prefix(self.json_buf.len())
    }

    pub(super) fn is_complete_json_prefix(&self, len: usize) -> bool {
        if self.mode != TelemetryMode::Json
            || self.json_overflow
            || len == 0
            || len > self.json_buf.len()
        {
            return false;
        }
        is_complete_json_bytes(&self.json_buf[..len])
    }

    fn record_stop_reason(&mut self, raw: &str) {
        let trimmed = raw.trim();
        if is_non_terminal_stop_reason(trimmed) {
            return;
        }
        self.stop_reason = Some(trimmed.to_string());
        self.saw_terminal_finish = true;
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

    pub(super) fn feed_at(&mut self, chunk: &[u8], now_ms: u64) -> bool {
        if chunk.is_empty() {
            return false;
        }
        let had_ttft = self.ttft_ms.is_some();
        self.first_chunk_ms.get_or_insert(now_ms);

        if self.mode == TelemetryMode::Auto {
            if self.probe_buf.is_empty()
                && let Some(mode) = detect_stream_mode(chunk)
            {
                self.mode = mode;
                let stripped = strip_utf8_bom(chunk);
                match self.mode {
                    TelemetryMode::Sse => self.feed_sse(stripped, now_ms),
                    TelemetryMode::Json => self.feed_json(stripped, now_ms),
                    TelemetryMode::Auto => {}
                }
                return !had_ttft && self.ttft_ms.is_some();
            }
            self.probe_buf.extend_from_slice(chunk);
            if let Some(mode) = detect_stream_mode(&self.probe_buf) {
                self.mode = mode;
                let buffered = std::mem::take(&mut self.probe_buf);
                let stripped = strip_utf8_bom(&buffered);
                match self.mode {
                    TelemetryMode::Sse => self.feed_sse(stripped, now_ms),
                    TelemetryMode::Json => self.feed_json(stripped, now_ms),
                    TelemetryMode::Auto => {}
                }
            }
            return !had_ttft && self.ttft_ms.is_some();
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
        if payload.is_empty() {
            return;
        }
        if payload == "[DONE]" {
            self.saw_stream_done = true;
            return;
        }
        // Phase changes and text deltas can arrive after the first answer,
        // including from providers with partial telemetry specifications.
        if let Ok(val) = zenpie_x::json::from_str::<Value>(payload) {
            if self.current_phase == Some(RequestPhase::Answering)
                && self.ttft_ms.is_some()
                && self.served_model.is_some()
                && let Some(spec) = self.spec.as_deref()
                && !spec.post_ttft_signal_keys.is_empty()
                && !spec
                    .post_ttft_signal_keys
                    .iter()
                    .any(|k| payload.contains(k.as_str()))
                && matches!(
                    stream::detect_fallback_phase(&val),
                    Some((RequestPhase::Answering, _))
                )
            {
                // Repeated answer deltas still advance the preview and token estimate.
                self.observe_content(&val, true);
                return;
            }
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
            && spec.json_chunk_ttft_markers.iter().any(|m| {
                let needle = m.as_bytes();
                !needle.is_empty() && chunk.windows(needle.len()).any(|w| w == needle)
            })
        {
            self.ttft_ms = Some(now_ms);
        }
    }

    fn observe_content(&mut self, val: &Value, streaming: bool) {
        if let Some(preview) = &mut self.preview {
            preview.observe(val);
        }
        if streaming {
            let bytes = stream::delta_bytes(val);
            self.approx_output_bytes = self.approx_output_bytes.saturating_add(bytes);
        }
    }

    fn inspect_json_value(&mut self, val: &Value, now_ms: u64, detect_ttft: bool) {
        self.observe_content(val, detect_ttft);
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

        if let Some(ev_type) = val.get("type").and_then(Value::as_str)
            && is_terminal_sse_event_type(ev_type)
        {
            self.saw_stream_done = true;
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
                    self.record_stop_reason(reason);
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

        let mut matched_call = false;
        for rule in &spec.tool_call_rules {
            matched_call |= self.apply_tool_call_rule(val, rule);
        }

        if detect_ttft {
            let matches = |rules: &[crate::gateway::protocol::JsonMatchRule]| {
                rules.iter().any(|r| eval_match_rule(val, r))
            };
            let rules = &spec.phase_rules;
            let fallback = stream::detect_fallback_phase(val);
            let phase = if rules.is_empty() {
                fallback.as_ref().map(|(phase, _)| *phase)
            } else if matches(&rules.tool_calling_rules) {
                Some(RequestPhase::ToolCalling)
            } else if matches(&rules.thinking_rules) {
                Some(RequestPhase::Thinking)
            } else if matches(&rules.answering_rules) {
                Some(RequestPhase::Answering)
            } else {
                fallback.as_ref().map(|(phase, _)| *phase)
            };
            if let Some(phase) = phase {
                let tool = fallback.and_then(|(_, name)| name);
                if phase == RequestPhase::ToolCalling && !matched_call {
                    self.record_fallback_calls(val, tool.as_deref());
                }
                self.set_phase(phase, tool, now_ms);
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
            let cw_1h = eval_token_candidates(u, &spec.usage.cache_write_1h_tokens).or_else(|| {
                pick_u64_prefer_nonzero(&[
                    u.pointer("/cache_creation/ephemeral_1h_input_tokens")
                        .and_then(Value::as_u64),
                    u.pointer("/prompt_tokens_details/cache_write_1h_tokens")
                        .and_then(Value::as_u64),
                    u.pointer("/input_tokens_details/cache_write_1h_tokens")
                        .and_then(Value::as_u64),
                    u.get("cache_write_1h_tokens").and_then(Value::as_u64),
                ])
            });
            if let Some(v) = cw_1h {
                merge_u64(&mut self.cache_write_1h_tokens, v, merge);
                if v > 0 && self.cache_write_tokens.unwrap_or(0) < v {
                    merge_u64(&mut self.cache_write_tokens, v, merge);
                }
            }
            if let Some(v) = eval_token_candidates(u, &spec.usage.total_tokens) {
                merge_u64(&mut self.total_tokens, v, merge);
            }
            if let Some(cost) = pick_reported_cost(u) {
                self.reported_cost_usd = Some(cost);
            }
        }
    }

    fn set_phase(&mut self, phase: RequestPhase, name: Option<String>, now_ms: u64) {
        if phase == RequestPhase::Thinking {
            self.reasoning_observed = true;
        }
        if phase == RequestPhase::Answering {
            self.first_text_ms.get_or_insert(now_ms);
        }
        if phase == RequestPhase::ToolCalling {
            if let Some(name) = name {
                self.active_tool = Some(name);
            } else if self.current_phase != Some(phase) {
                self.active_tool = self.tool_calls.last().map(|tc| tc.name.clone());
            }
        } else {
            self.active_tool = None;
        }
        self.current_phase = Some(phase);
    }

    fn record_fallback_calls(&mut self, val: &Value, name: Option<&str>) {
        if let Some(calls) = val
            .pointer("/choices/0/delta/tool_calls")
            .and_then(Value::as_array)
        {
            for call in calls {
                if let Some(label) = call.pointer("/function/name").and_then(Value::as_str) {
                    self.record_tool_call(
                        call["id"].as_str().map(str::to_owned),
                        label,
                        "function",
                    );
                }
            }
        } else if let Some(name) = name {
            let block = val.get("item").unwrap_or(&val["content_block"]);
            let kind = match block["type"].as_str() {
                Some("mcp_call" | "mcp_tool_use") => "mcp",
                _ => "function",
            };
            self.record_tool_call(block["id"].as_str().map(str::to_owned), name, kind);
        }
    }

    fn inspect_generic_fallback(&mut self, val: &Value, now_ms: u64, detect_ttft: bool) {
        if detect_ttft && let Some((phase, tool)) = stream::detect_fallback_phase(val) {
            self.ttft_ms.get_or_insert(now_ms);
            if phase == RequestPhase::ToolCalling {
                self.record_fallback_calls(val, tool.as_deref());
            }
            self.set_phase(phase, tool, now_ms);
        }
        if let Some(m) = first_trimmed_str_slice(val, FALLBACK_MODEL_PATHS) {
            self.served_model = Some(m.to_string());
        }
        let ev_type = val.get("type").and_then(Value::as_str);
        if ev_type.is_some_and(is_terminal_sse_event_type) {
            self.saw_stream_done = true;
        }
        if let Some(r) = first_trimmed_str_slice(
            val,
            &[
                "/choices/0/finish_reason",
                "/delta/stop_reason",
                "/message/stop_reason",
                "/stop_reason",
                "/candidates/0/finishReason",
                "/candidates/0/finish_reason",
            ],
        ) {
            self.record_stop_reason(r);
        } else if ev_type.is_some_and(is_terminal_sse_event_type) {
            if let Some(r) = first_trimmed_str_slice(
                val,
                &["/response/incomplete_details/reason", "/response/status"],
            ) {
                self.record_stop_reason(r);
            }
        } else if val.get("object").and_then(Value::as_str) == Some("response") {
            if let Some(r) =
                first_trimmed_str_slice(val, &["/incomplete_details/reason", "/status"])
            {
                self.record_stop_reason(r);
            }
        } else if let Some(r) = first_trimmed_str_slice(val, &["/status"]) {
            self.record_stop_reason(r);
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
            if let Some(cost) = pick_reported_cost(u) {
                self.reported_cost_usd = Some(cost);
            }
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
            if let Some(v) = pick_u64_prefer_nonzero(&[
                u.pointer("/cache_creation/ephemeral_1h_input_tokens")
                    .and_then(Value::as_u64),
                u.pointer("/prompt_tokens_details/cache_write_1h_tokens")
                    .and_then(Value::as_u64),
                u.pointer("/input_tokens_details/cache_write_1h_tokens")
                    .and_then(Value::as_u64),
                u.get("cache_write_1h_tokens").and_then(Value::as_u64),
            ]) {
                merge_max_u64(&mut self.cache_write_1h_tokens, v);
                if v > 0 && self.cache_write_tokens.unwrap_or(0) < v {
                    merge_max_u64(&mut self.cache_write_tokens, v);
                }
            }
            if let Some(v) = u.get("total_tokens").and_then(Value::as_u64) {
                merge_max_u64(&mut self.total_tokens, v);
            }
        }
    }

    fn apply_tool_call_rule(&mut self, root: &Value, rule: &ToolCallRule) -> bool {
        if !all_when_match(root, &rule.when) {
            return false;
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
        let matched = !collected.is_empty();
        for (key, name, kind) in collected {
            self.record_tool_call(key, &name, &kind);
        }
        matched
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

    pub(super) fn resolved_input_tokens(&self) -> Option<u64> {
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
        if self.mode == TelemetryMode::Auto && !self.probe_buf.is_empty() {
            let buffered = std::mem::take(&mut self.probe_buf);
            let stripped = strip_utf8_bom(&buffered);
            let pos = stripped
                .iter()
                .position(|b| !b.is_ascii_whitespace())
                .unwrap_or(stripped.len());
            if starts_with_sse_prefix(&stripped[pos..]) {
                self.mode = TelemetryMode::Sse;
                self.feed_sse(stripped, end_ms);
            } else {
                self.mode = TelemetryMode::Json;
                self.feed_json(stripped, end_ms);
            }
        }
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
                    if let Ok(val) = zenpie_x::json::from_slice::<Value>(&raw) {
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
        let first_text_ms = if !self.expect_stream && self.mode == TelemetryMode::Json {
            None
        } else {
            self.first_text_ms
        };
        let generation_ms = if self.expect_stream || self.mode == TelemetryMode::Sse {
            first_text_ms
                .or(ttft_ms)
                .filter(|&start| end_ms > start)
                .map(|start| end_ms.saturating_sub(start))
        } else {
            None
        };
        TraceTelemetry {
            total_ms: Some(end_ms),
            ttft_ms,
            first_text_ms,
            generation_ms,
            input_tokens: self.resolved_input_tokens(),
            output_tokens: self.output_tokens,
            cache_read_tokens: self.cache_read_tokens,
            cache_write_tokens: self.cache_write_tokens,
            cache_write_1h_tokens: self.cache_write_1h_tokens,
            reported_cost_usd: self.reported_cost_usd,
            served_model: self.served_model,
            reasoning_tokens: self.reasoning_tokens,
            reasoning_observed: self.reasoning_observed,
            stop_reason: self.stop_reason,
            web_search_requests: self.web_search_requests,
            tool_calls: self.tool_calls,
            output_preview: self.preview.map(|p| p.sections()).unwrap_or_default(),
        }
    }
}

pub(super) fn strip_utf8_bom(bytes: &[u8]) -> &[u8] {
    bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes)
}

pub(super) fn detect_stream_mode(bytes: &[u8]) -> Option<TelemetryMode> {
    if bytes == b"\xEF" || bytes == b"\xEF\xBB" {
        return None;
    }
    let stripped = strip_utf8_bom(bytes);
    let pos = stripped.iter().position(|b| !b.is_ascii_whitespace())?;
    let tail = &stripped[pos..];
    if starts_with_sse_prefix(tail) {
        return Some(TelemetryMode::Sse);
    }
    if matches!(tail.first(), Some(b'{' | b'[')) {
        return Some(TelemetryMode::Json);
    }
    if tail.len() < 6 && !tail.contains(&b'\n') {
        return None;
    }
    Some(TelemetryMode::Json)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gateway::trace::{TraceBuilder, apply_telemetry_to_trace};
    use zenpie_api::{BillingMode, ModelPricing, UsageCostInput, calculate_usage_cost};
    use zenpie_x::json::json;

    #[test]
    fn message_start_usage_does_not_freeze_live_estimates_or_change_billing() {
        let spec = zenpie_x::json::from_value(json!({"usage":{
            "roots":["/message/usage","/usage"],"merge":"max","output_tokens":["/output_tokens"]
        }}))
        .expect("usage rules");
        let mut tracker = StreamTelemetryTracker::with_spec(
            InboundProtocol::openai_chat(),
            Some(Arc::new(spec)),
            true,
            Instant::now(),
        );
        let mut estimates = Vec::new();
        for event in [
            json!({"type":"message_start","message":{"usage":{"output_tokens":1}}}),
            json!({"type":"content_block_delta","delta":{"type":"text_delta","text":"a".repeat(400)}}),
            json!({"type":"content_block_delta","delta":{"type":"text_delta","text":"a".repeat(400)}}),
            json!({"type":"message_delta","usage":{"output_tokens":171}}),
        ] {
            tracker.feed_at(format!("data: {event}\n").as_bytes(), 10);
            estimates.push(tracker.output_tokens_est());
        }
        assert_eq!(&estimates[..3], &[Some(1), Some(100), Some(200)]);
        assert_eq!(tracker.finish_at(20).output_tokens, Some(171));
    }

    #[test]
    fn parallel_calls_count_each_id_once_on_partial_specs() {
        let mut tracker = StreamTelemetryTracker::with_spec(
            InboundProtocol::openai_chat(),
            Some(Arc::new(TelemetrySpec::default())),
            true,
            Instant::now(),
        );
        let event = json!({"choices":[{"delta":{"tool_calls":[
            {"id":"1","function":{"name":"read"}},
            {"id":"2","function":{"name":"read"}},
            {"id":"3","function":{"name":"write"}}
        ]}}]});
        tracker.inspect_json_value(&event, 1, true);
        tracker.inspect_json_value(&event, 2, true);
        assert_eq!(tracker.active_tool.as_deref(), Some("write"));
        assert_eq!(tracker.tool_calls.len(), 2);
        assert_eq!(tracker.tool_calls[0].count, 2);
        assert_eq!(tracker.tool_calls[1].count, 1);
    }

    #[test]
    fn partial_spec_tracks_reasoning_tools_and_answer_without_counting_envelopes() {
        let mut tracker = StreamTelemetryTracker::with_spec(
            InboundProtocol::openai_chat(),
            Some(Arc::new(TelemetrySpec::default())),
            true,
            Instant::now(),
        );
        let mut feed = |time, event: Value| {
            let bytes = format!("data: {event}\n");
            tracker.feed_at(bytes.as_bytes(), time);
            (
                tracker.current_phase,
                tracker.active_tool.clone(),
                tracker.output_tokens_est(),
            )
        };
        assert_eq!(
            feed(1, json!({"type":"response.created"})),
            (None, None, None)
        );
        assert_eq!(
            feed(
                2,
                json!({"type":"response.output_item.added","item":{"type":"reasoning"}})
            ),
            (Some(RequestPhase::Thinking), None, None)
        );
        assert_eq!(
            feed(
                3,
                json!({"type":"response.reasoning_summary_text.delta","delta":"abcd"})
            )
            .2,
            Some(1)
        );
        assert_eq!(
            feed(
                4,
                json!({"type":"response.output_item.added","item":{"type":"mcp_call","name":"read"}})
            ),
            (
                Some(RequestPhase::ToolCalling),
                Some("read".into()),
                Some(1)
            )
        );
        assert_eq!(
            feed(
                5,
                json!({"type":"response.mcp_call_arguments.delta","delta":"{}"})
            )
            .1
            .as_deref(),
            Some("read")
        );
        assert_eq!(
            feed(
                6,
                json!({"type":"response.output_text.delta","delta":"done"})
            ),
            (Some(RequestPhase::Answering), None, Some(3))
        );
        let tel = tracker.finish_at(100);
        assert!(tel.reasoning_observed);
        assert_eq!(tel.first_text_ms, Some(6));
        assert_eq!(tel.tool_calls[0].name, "read");
        assert_eq!(tel.tool_calls[0].kind, "mcp");
        assert_eq!(tel.output_tokens, None);
        assert!(tel.output_preview.is_empty());
    }

    #[test]
    fn anthropic_add_cache_normalizes_input_tokens_to_total_prompt_tokens() {
        let spec: TelemetrySpec = zenpie_x::json::from_value(json!({
            "usage": {
                "roots": ["/message/usage", "/usage"],
                "merge": "max",
                "input_tokens": ["/input_tokens"],
                "output_tokens": ["/output_tokens"],
                "cache_read_tokens": ["/cache_read_input_tokens"],
                "cache_write_tokens": ["/cache_creation_input_tokens"],
                "input_normalization": "add_cache"
            }
        }))
        .expect("parse anthropic TelemetrySpec");

        let mut tracker = StreamTelemetryTracker::with_spec(
            InboundProtocol {
                id: "anthropic".into(),
                ..InboundProtocol::openai_chat()
            },
            Some(Arc::new(spec)),
            true,
            Instant::now(),
        );
        let chunk = concat!(
            "data: {\"type\":\"message_start\",\"message\":{\"model\":\"claude-opus-4-6\",",
            "\"usage\":{\"input_tokens\":7600,\"cache_read_input_tokens\":32400,\"cache_creation_input_tokens\":2000}}}\n",
            "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},",
            "\"usage\":{\"output_tokens\":510}}\n",
            "data: {\"type\":\"message_stop\"}\n"
        );
        tracker.feed_at(chunk.as_bytes(), 120);

        assert_eq!(tracker.resolved_input_tokens(), Some(42_000));
        assert_eq!(tracker.live_cache_read_tokens(), Some(32_400));

        let tel = tracker.finish_at(850);
        let mut builder = TraceBuilder::new_at("inst-1", "inference", 1_700_000_000_000);
        apply_telemetry_to_trace(&mut builder.trace, tel);
        let trace = builder.finish(200, Some("req-anth-1"));

        assert_eq!(trace.input_tokens, Some(42_000));
        assert_eq!(trace.cache_read_tokens, Some(32_400));
        assert_eq!(trace.cache_write_tokens, Some(2_000));
        assert_eq!(trace.output_tokens, Some(510));

        let pricing = ModelPricing {
            input: Some(15.0),
            output: Some(75.0),
            cache_read: Some(1.5),
            cache_write: Some(18.75),
            ..Default::default()
        };
        let cost = calculate_usage_cost(
            Some(&pricing),
            UsageCostInput {
                input_tokens: trace.input_tokens.unwrap_or(0),
                output_tokens: trace.output_tokens.unwrap_or(0),
                cache_read_tokens: trace.cache_read_tokens.unwrap_or(0),
                cache_write_tokens: trace.cache_write_tokens.unwrap_or(0),
                billing_mode: BillingMode::Payg,
                ..Default::default()
            },
        );
        let expected_uncached_usd = 7_600.0 * 15.0 / 1_000_000.0;
        assert!(
            (cost.input_usd - expected_uncached_usd).abs() < 1e-9,
            "uncached input cost {} must match raw uncached 7600 tokens ({})",
            cost.input_usd,
            expected_uncached_usd
        );
    }
}
