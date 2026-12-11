//! 流式 SSE 与非流式 JSON 响应零缓冲遥测追踪（TTFT、Token、Cache 命中与错误摘要脱敏）。

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Instant;

use serde_json::Value;
use zenpie_api::TraceToolCall;
use zenpie_host::wasm::Body;

use super::InferenceProtocol;
use super::route_resolve::ms_since;
use crate::gateway::Shared;
use crate::gateway::pipeline::{PipelineResponse, redact_observer_text};
use crate::gateway::trace::TraceTelemetry;

/// SSE 单行缓冲上限，避免畸形超长行导致内存膨胀。
const MAX_SSE_LINE_BYTES: usize = 512 * 1024;
/// 非流式 JSON 响应遥测缓冲上限（超出后继续原样转发，但停止缓存解析）。
pub(super) const MAX_JSON_TELEMETRY_BYTES: usize = 4 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TelemetryMode {
    Auto,
    Sse,
    Json,
}

/// 零延迟透传遥测跟踪器：边转发响应块边提取首字速度（TTFT）、Token 与 Cache 命中。
pub(super) struct StreamTelemetryTracker {
    protocol: InferenceProtocol,
    pub(super) mode: TelemetryMode,
    req_t0: Instant,
    first_chunk_ms: Option<u64>,
    pub(super) ttft_ms: Option<u64>,
    line_buf: Vec<u8>,
    line_overflow: bool,
    pub(super) json_buf: Vec<u8>,
    pub(super) json_overflow: bool,
    input_tokens: Option<u64>,
    anthropic_uncached_input: Option<u64>,
    output_tokens: Option<u64>,
    cache_read_tokens: Option<u64>,
    cache_write_tokens: Option<u64>,
    served_model: Option<String>,
    reasoning_tokens: Option<u64>,
    reasoning_observed: bool,
    stop_reason: Option<String>,
    web_search_requests: Option<u32>,
    counted_ws_ids: BTreeSet<String>,
    gemini_ws_counted: bool,
    seen_tool_call_keys: BTreeSet<String>,
    tool_calls: Vec<TraceToolCall>,
}

impl StreamTelemetryTracker {
    pub(super) fn new(protocol: InferenceProtocol, hint_sse: bool, req_t0: Instant) -> Self {
        Self {
            protocol,
            mode: if protocol.is_passthrough() {
                TelemetryMode::Json
            } else if hint_sse {
                TelemetryMode::Sse
            } else {
                TelemetryMode::Auto
            },
            req_t0,
            first_chunk_ms: None,
            ttft_ms: None,
            line_buf: Vec::new(),
            line_overflow: false,
            json_buf: Vec::new(),
            json_overflow: false,
            input_tokens: None,
            anthropic_uncached_input: None,
            output_tokens: None,
            cache_read_tokens: None,
            cache_write_tokens: None,
            served_model: None,
            reasoning_tokens: None,
            reasoning_observed: false,
            stop_reason: None,
            web_search_requests: None,
            counted_ws_ids: BTreeSet::new(),
            gemini_ws_counted: false,
            seen_tool_call_keys: BTreeSet::new(),
            tool_calls: Vec::new(),
        }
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
                if tail.starts_with(b"data:") || tail.starts_with(b"event:") {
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
        for &b in chunk {
            if b == b'\n' {
                if !self.line_overflow && !self.line_buf.is_empty() {
                    let line = std::mem::take(&mut self.line_buf);
                    self.inspect_sse_line(&line, now_ms);
                } else {
                    self.line_buf.clear();
                    self.line_overflow = false;
                }
            } else if !self.line_overflow {
                if self.line_buf.len() < MAX_SSE_LINE_BYTES {
                    self.line_buf.push(b);
                } else {
                    self.line_overflow = true;
                    self.line_buf.clear();
                }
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
        // Gemini 非 SSE 流式返回（JSON 数组分块）在首个内容块到达时即刻记录 TTFT
        if self.protocol == InferenceProtocol::Gemini
            && self.ttft_ms.is_none()
            && let Ok(s) = std::str::from_utf8(chunk)
            && (s.contains("\"text\"")
                || s.contains("\"functionCall\"")
                || s.contains("\"inlineData\""))
        {
            self.ttft_ms = Some(now_ms);
        }
    }

    fn inspect_json_value(&mut self, val: &Value, now_ms: u64, detect_ttft: bool) {
        match self.protocol {
            InferenceProtocol::OpenAiChat | InferenceProtocol::OpenAiResponses => {
                self.inspect_openai(val, now_ms, detect_ttft)
            }
            InferenceProtocol::Embeddings | InferenceProtocol::SystemOne => {
                self.inspect_passthrough_openai(val, now_ms, detect_ttft)
            }
            InferenceProtocol::Rerank => self.inspect_rerank(val, now_ms, detect_ttft),
            InferenceProtocol::Anthropic => self.inspect_anthropic(val, now_ms, detect_ttft),
            InferenceProtocol::Gemini => self.inspect_gemini(val, now_ms, detect_ttft),
        }
    }

    fn inspect_passthrough_openai(&mut self, val: &Value, now_ms: u64, detect_ttft: bool) {
        self.inspect_openai(val, now_ms, detect_ttft);
        if self.input_tokens.is_none()
            && self.output_tokens.is_none()
            && let Some(total) = val
                .get("usage")
                .or_else(|| val.pointer("/response/usage"))
                .and_then(|u| u.get("total_tokens"))
                .and_then(Value::as_u64)
        {
            self.input_tokens = Some(total);
        }
    }

    fn inspect_rerank(&mut self, val: &Value, now_ms: u64, detect_ttft: bool) {
        self.inspect_openai(val, now_ms, detect_ttft);
        if let Some(tokens) = val.pointer("/meta/tokens").filter(|v| v.is_object()) {
            if self.input_tokens.is_none()
                && let Some(v) = tokens.get("input_tokens").and_then(Value::as_u64)
            {
                self.input_tokens = Some(v);
            }
            if self.output_tokens.is_none()
                && let Some(v) = tokens.get("output_tokens").and_then(Value::as_u64)
            {
                self.output_tokens = Some(v);
            }
        }
        if self.input_tokens.is_none()
            && self.output_tokens.is_none()
            && let Some(total) = val
                .get("usage")
                .or_else(|| val.pointer("/response/usage"))
                .or_else(|| val.pointer("/meta/tokens"))
                .and_then(|u| u.get("total_tokens"))
                .and_then(Value::as_u64)
        {
            self.input_tokens = Some(total);
        }
    }

    fn inspect_openai(&mut self, val: &Value, now_ms: u64, detect_ttft: bool) {
        if detect_ttft && self.ttft_ms.is_none() && openai_has_first_token(val) {
            self.ttft_ms = Some(now_ms);
        }
        if let Some(m) = val
            .get("model")
            .or_else(|| val.pointer("/response/model"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            self.served_model = Some(m.to_string());
        }
        if let Some(choices) = val.get("choices").and_then(Value::as_array) {
            for (choice_idx, ch) in choices.iter().enumerate() {
                if let Some(reason) = ch
                    .get("finish_reason")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    self.stop_reason = Some(reason.to_string());
                }
                for container in [ch.get("delta"), ch.get("message")].into_iter().flatten() {
                    if non_empty_str(container.get("reasoning_content"))
                        || non_empty_str(container.get("reasoning"))
                    {
                        self.reasoning_observed = true;
                    }
                }
                if let Some(tcs) = ch.pointer("/delta/tool_calls").and_then(Value::as_array) {
                    for (pos, tc) in tcs.iter().enumerate() {
                        let tc_type = tc.get("type").and_then(Value::as_str);
                        let kind = if tc_type == Some("custom") {
                            "custom"
                        } else {
                            "function"
                        };
                        let Some(name) = tc
                            .pointer("/function/name")
                            .or_else(|| tc.pointer("/custom/name"))
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                        else {
                            continue;
                        };
                        let key = if let Some(idx) = tc.get("index").and_then(Value::as_u64) {
                            format!("oai_chat_idx:{choice_idx}:{idx}")
                        } else if let Some(id) = trimmed_non_empty(tc.get("id")) {
                            format!("oai_chat_id:{choice_idx}:{id}")
                        } else {
                            format!("oai_chat_pos:{choice_idx}:{pos}")
                        };
                        self.record_tool_call(Some(key), name, kind);
                    }
                }
                if let Some(tcs) = ch.pointer("/message/tool_calls").and_then(Value::as_array) {
                    for (pos, tc) in tcs.iter().enumerate() {
                        let tc_type = tc.get("type").and_then(Value::as_str);
                        let kind = if tc_type == Some("custom") {
                            "custom"
                        } else {
                            "function"
                        };
                        let Some(name) = tc
                            .pointer("/function/name")
                            .or_else(|| tc.pointer("/custom/name"))
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                        else {
                            continue;
                        };
                        let key = if let Some(id) = trimmed_non_empty(tc.get("id")) {
                            format!("oai_chat_msg_id:{choice_idx}:{id}")
                        } else {
                            format!("oai_chat_msg_pos:{choice_idx}:{pos}")
                        };
                        self.record_tool_call(Some(key), name, kind);
                    }
                }
                if let Some(name) = ch
                    .pointer("/delta/function_call/name")
                    .or_else(|| ch.pointer("/message/function_call/name"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    self.record_tool_call(
                        Some(format!("oai_chat_fn:{choice_idx}")),
                        name,
                        "function",
                    );
                }
            }
        }
        if let Some(kind) = val.get("type").and_then(Value::as_str) {
            if matches!(
                kind,
                "response.reasoning_text.delta" | "response.reasoning_summary_text.delta"
            ) && non_empty_str(val.get("delta"))
            {
                self.reasoning_observed = true;
            }
            if matches!(
                kind,
                "response.output_item.added" | "response.output_item.done"
            ) && let Some(item) = val.get("item")
            {
                let item_type = item.get("type").and_then(Value::as_str);
                if matches!(item_type, Some("function_call" | "custom_tool_call"))
                    && let Some(name) = trimmed_non_empty(item.get("name"))
                {
                    let tc_kind = if item_type == Some("custom_tool_call") {
                        "custom"
                    } else {
                        "function"
                    };
                    let key = if let Some(id) = trimmed_non_empty(item.get("id")) {
                        format!("oai_resp_id:{id}")
                    } else if let Some(idx) = val.get("output_index").and_then(Value::as_u64) {
                        format!("oai_resp_idx:{idx}")
                    } else {
                        format!("oai_resp_seq:{}", self.seen_tool_call_keys.len())
                    };
                    self.record_tool_call(Some(key), name, tc_kind);
                }
                if kind == "response.output_item.done" && item_type == Some("web_search_call") {
                    let key = item
                        .get("id")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                        .unwrap_or_else(|| format!("ws_{}", self.counted_ws_ids.len()));
                    if self.counted_ws_ids.insert(key) {
                        let next = self.counted_ws_ids.len() as u32;
                        self.web_search_requests =
                            Some(self.web_search_requests.map_or(next, |p| p.max(next)));
                    }
                }
            }
            if matches!(
                kind,
                "response.completed" | "response.incomplete" | "response.failed"
            ) && let Some(reason) = val
                .pointer("/response/incomplete_details/reason")
                .or_else(|| val.pointer("/response/status"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                self.stop_reason = Some(reason.to_string());
            }
        }
        if let Some(outputs) = val
            .get("output")
            .or_else(|| val.pointer("/response/output"))
            .and_then(Value::as_array)
        {
            if outputs
                .iter()
                .any(|o| o.get("type").and_then(Value::as_str) == Some("reasoning"))
            {
                self.reasoning_observed = true;
            }
            for (idx, item) in outputs.iter().enumerate() {
                let item_type = item.get("type").and_then(Value::as_str);
                if matches!(item_type, Some("function_call" | "custom_tool_call"))
                    && let Some(name) = trimmed_non_empty(item.get("name"))
                {
                    let tc_kind = if item_type == Some("custom_tool_call") {
                        "custom"
                    } else {
                        "function"
                    };
                    let key = if let Some(id) = trimmed_non_empty(item.get("id")) {
                        format!("oai_resp_id:{id}")
                    } else {
                        format!("oai_resp_idx:{idx}")
                    };
                    self.record_tool_call(Some(key), name, tc_kind);
                }
                if item_type == Some("web_search_call") {
                    let key = item
                        .get("id")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                        .unwrap_or_else(|| format!("ws_out_{idx}"));
                    if self.counted_ws_ids.insert(key) {
                        let next = self.counted_ws_ids.len() as u32;
                        self.web_search_requests =
                            Some(self.web_search_requests.map_or(next, |p| p.max(next)));
                    }
                }
            }
        }
        if self.stop_reason.is_none()
            && val.get("object").and_then(Value::as_str) == Some("response")
            && let Some(reason) = val
                .pointer("/incomplete_details/reason")
                .or_else(|| val.get("status"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
        {
            self.stop_reason = Some(reason.to_string());
        }
        let usage = val.get("usage").or_else(|| val.pointer("/response/usage"));
        if let Some(u) = usage.filter(|v| v.is_object()) {
            if let Some(v) = pick_u64_prefer_nonzero(&[
                u.get("prompt_tokens").and_then(Value::as_u64),
                u.get("input_tokens").and_then(Value::as_u64),
            ]) {
                merge_max_u64(&mut self.input_tokens, v);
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
                u.pointer("/prompt_tokens_details/cache_read_tokens")
                    .and_then(Value::as_u64),
                u.pointer("/prompt_tokens_details/cache_read_input_tokens")
                    .and_then(Value::as_u64),
                u.pointer("/input_tokens_details/cached_tokens")
                    .and_then(Value::as_u64),
                u.pointer("/input_tokens_details/cache_read_tokens")
                    .and_then(Value::as_u64),
                u.pointer("/input_tokens_details/cache_read_input_tokens")
                    .and_then(Value::as_u64),
                u.get("prompt_cache_hit_tokens").and_then(Value::as_u64),
                u.get("cache_read_input_tokens").and_then(Value::as_u64),
                u.get("cache_read_tokens").and_then(Value::as_u64),
                u.get("cached_tokens").and_then(Value::as_u64),
                u.get("num_cached_tokens").and_then(Value::as_u64),
            ]) {
                merge_max_u64(&mut self.cache_read_tokens, v);
            }
            if let Some(v) = pick_u64_prefer_nonzero(&[
                u.pointer("/prompt_tokens_details/cache_write_tokens")
                    .and_then(Value::as_u64),
                u.pointer("/prompt_tokens_details/cache_creation_tokens")
                    .and_then(Value::as_u64),
                u.pointer("/prompt_tokens_details/cache_creation_input_tokens")
                    .and_then(Value::as_u64),
                u.pointer("/input_tokens_details/cache_write_tokens")
                    .and_then(Value::as_u64),
                u.pointer("/input_tokens_details/cache_creation_tokens")
                    .and_then(Value::as_u64),
                u.pointer("/input_tokens_details/cache_creation_input_tokens")
                    .and_then(Value::as_u64),
                u.get("cache_creation_input_tokens").and_then(Value::as_u64),
                u.get("cache_write_input_tokens").and_then(Value::as_u64),
                u.get("cache_write_tokens").and_then(Value::as_u64),
                u.get("cache_creation_tokens").and_then(Value::as_u64),
                ephemeral_cache_creation_sum(u),
            ]) {
                merge_max_u64(&mut self.cache_write_tokens, v);
            }
        }
    }

    fn inspect_anthropic(&mut self, val: &Value, now_ms: u64, detect_ttft: bool) {
        if detect_ttft && self.ttft_ms.is_none() && anthropic_has_first_token(val) {
            self.ttft_ms = Some(now_ms);
        }
        if let Some(m) = val
            .pointer("/message/model")
            .or_else(|| val.get("model"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            self.served_model = Some(m.to_string());
        }
        match val.get("type").and_then(Value::as_str) {
            Some("content_block_delta") => {
                if non_empty_str(val.pointer("/delta/thinking")) {
                    self.reasoning_observed = true;
                }
            }
            Some("content_block_start") => {
                let bty = val.pointer("/content_block/type").and_then(Value::as_str);
                if matches!(bty, Some("thinking" | "redacted_thinking")) {
                    self.reasoning_observed = true;
                }
                if matches!(bty, Some("tool_use" | "server_tool_use"))
                    && let Some(name) = trimmed_non_empty(val.pointer("/content_block/name"))
                {
                    let tc_kind = if bty == Some("server_tool_use") {
                        "server"
                    } else {
                        "function"
                    };
                    let key = if let Some(id) = trimmed_non_empty(val.pointer("/content_block/id"))
                    {
                        format!("anth_id:{id}")
                    } else if let Some(idx) = val.get("index").and_then(Value::as_u64) {
                        format!("anth_idx:{idx}")
                    } else {
                        format!("anth_seq:{}", self.seen_tool_call_keys.len())
                    };
                    self.record_tool_call(Some(key), name, tc_kind);
                }
                if bty == Some("server_tool_use")
                    && matches!(
                        val.pointer("/content_block/name").and_then(Value::as_str),
                        Some("web_search" | "deepseek_web_search")
                    )
                {
                    let key = val
                        .pointer("/content_block/id")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                        .unwrap_or_else(|| format!("anth_ws_{}", self.counted_ws_ids.len()));
                    if self.counted_ws_ids.insert(key) {
                        let next = self.counted_ws_ids.len() as u32;
                        self.web_search_requests =
                            Some(self.web_search_requests.map_or(next, |p| p.max(next)));
                    }
                }
            }
            _ => {}
        }
        if let Some(blocks) = val.get("content").and_then(Value::as_array) {
            if blocks.iter().any(|b| {
                matches!(
                    b.get("type").and_then(Value::as_str),
                    Some("thinking" | "redacted_thinking")
                )
            }) {
                self.reasoning_observed = true;
            }
            for (idx, b) in blocks.iter().enumerate() {
                let bty = b.get("type").and_then(Value::as_str);
                if matches!(bty, Some("tool_use" | "server_tool_use"))
                    && let Some(name) = trimmed_non_empty(b.get("name"))
                {
                    let tc_kind = if bty == Some("server_tool_use") {
                        "server"
                    } else {
                        "function"
                    };
                    let key = if let Some(id) = trimmed_non_empty(b.get("id")) {
                        format!("anth_id:{id}")
                    } else {
                        format!("anth_idx:{idx}")
                    };
                    self.record_tool_call(Some(key), name, tc_kind);
                }
                if bty == Some("server_tool_use")
                    && matches!(
                        b.get("name").and_then(Value::as_str),
                        Some("web_search" | "deepseek_web_search")
                    )
                {
                    let key = b
                        .get("id")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                        .unwrap_or_else(|| format!("anth_ws_body_{idx}"));
                    if self.counted_ws_ids.insert(key) {
                        let next = self.counted_ws_ids.len() as u32;
                        self.web_search_requests =
                            Some(self.web_search_requests.map_or(next, |p| p.max(next)));
                    }
                }
            }
        }
        if let Some(reason) = val
            .pointer("/delta/stop_reason")
            .or_else(|| val.pointer("/message/stop_reason"))
            .or_else(|| val.get("stop_reason"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            self.stop_reason = Some(reason.to_string());
        }
        for u in [val.pointer("/message/usage"), val.get("usage")]
            .into_iter()
            .flatten()
            .filter(|v| v.is_object())
        {
            if let Some(v) = u.get("input_tokens").and_then(Value::as_u64) {
                merge_max_u64(&mut self.anthropic_uncached_input, v);
            }
            if let Some(v) = u.get("output_tokens").and_then(Value::as_u64) {
                merge_max_u64(&mut self.output_tokens, v);
            }
            if let Some(v) = pick_u64_prefer_nonzero(&[
                u.get("cache_read_input_tokens").and_then(Value::as_u64),
                u.pointer("/prompt_tokens_details/cached_tokens")
                    .and_then(Value::as_u64),
                u.get("cache_read_tokens").and_then(Value::as_u64),
            ]) {
                merge_max_u64(&mut self.cache_read_tokens, v);
            }
            if let Some(v) = pick_u64_prefer_nonzero(&[
                u.get("cache_creation_input_tokens").and_then(Value::as_u64),
                u.get("cache_write_input_tokens").and_then(Value::as_u64),
                u.get("cache_write_tokens").and_then(Value::as_u64),
                ephemeral_cache_creation_sum(u),
            ]) {
                merge_max_u64(&mut self.cache_write_tokens, v);
            }
            if let Some(ws) = u
                .pointer("/server_tool_use/web_search_requests")
                .and_then(Value::as_u64)
                .filter(|&n| n > 0)
            {
                let count = ws.min(u64::from(u32::MAX)) as u32;
                self.web_search_requests = Some(
                    self.web_search_requests
                        .map_or(count, |prev| prev.max(count)),
                );
            }
        }
    }

    fn inspect_gemini(&mut self, val: &Value, now_ms: u64, detect_ttft: bool) {
        if detect_ttft && self.ttft_ms.is_none() && gemini_has_first_token(val) {
            self.ttft_ms = Some(now_ms);
        }
        if let Some(m) = val
            .get("modelVersion")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            self.served_model = Some(m.to_string());
        }
        if let Some(cands) = val.get("candidates").and_then(Value::as_array) {
            for c in cands {
                if let Some(reason) = c
                    .get("finishReason")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    self.stop_reason = Some(reason.to_string());
                }
                if let Some(parts) = c.pointer("/content/parts").and_then(Value::as_array) {
                    for p in parts {
                        if p.get("thought").and_then(Value::as_bool) == Some(true) {
                            self.reasoning_observed = true;
                        }
                        if let Some(fc) = p.get("functionCall").or_else(|| p.get("function_call"))
                            && let Some(name) = trimmed_non_empty(fc.get("name"))
                        {
                            let key =
                                trimmed_non_empty(fc.get("id")).map(|id| format!("gemini_id:{id}"));
                            self.record_tool_call(key, name, "function");
                        }
                    }
                }
                if !self.gemini_ws_counted
                    && let Some(gm) = c
                        .get("groundingMetadata")
                        .or_else(|| c.get("grounding_metadata"))
                {
                    let q_count = gm
                        .get("webSearchQueries")
                        .or_else(|| gm.get("web_search_queries"))
                        .and_then(Value::as_array)
                        .map_or(0, Vec::len);
                    let has_chunks = gm
                        .get("groundingChunks")
                        .or_else(|| gm.get("grounding_chunks"))
                        .and_then(Value::as_array)
                        .is_some_and(|a| !a.is_empty());
                    let count = q_count.max(usize::from(has_chunks)) as u32;
                    if count > 0 {
                        self.gemini_ws_counted = true;
                        self.web_search_requests = Some(
                            self.web_search_requests
                                .map_or(count, |prev| prev.max(count)),
                        );
                    }
                }
            }
        }
        if let Some(um) = val.get("usageMetadata").filter(|v| v.is_object()) {
            if let Some(v) = um.get("promptTokenCount").and_then(Value::as_u64) {
                merge_max_u64(&mut self.input_tokens, v);
            }
            let cand = um.get("candidatesTokenCount").and_then(Value::as_u64);
            let thoughts = um.get("thoughtsTokenCount").and_then(Value::as_u64);
            if let Some(t) = thoughts {
                merge_max_u64(&mut self.reasoning_tokens, t);
                if t > 0 {
                    self.reasoning_observed = true;
                }
            }
            if cand.is_some() || thoughts.is_some() {
                merge_max_u64(
                    &mut self.output_tokens,
                    cand.unwrap_or(0).saturating_add(thoughts.unwrap_or(0)),
                );
            }
            if let Some(v) = um.get("cachedContentTokenCount").and_then(Value::as_u64) {
                merge_max_u64(&mut self.cache_read_tokens, v);
            }
        }
    }

    fn resolved_input_tokens(&self) -> Option<u64> {
        match self.protocol {
            InferenceProtocol::Anthropic => {
                if self.anthropic_uncached_input.is_some()
                    || self.cache_read_tokens.is_some()
                    || self.cache_write_tokens.is_some()
                {
                    Some(
                        self.anthropic_uncached_input
                            .unwrap_or(0)
                            .saturating_add(self.cache_read_tokens.unwrap_or(0))
                            .saturating_add(self.cache_write_tokens.unwrap_or(0)),
                    )
                } else {
                    None
                }
            }
            InferenceProtocol::OpenAiChat | InferenceProtocol::OpenAiResponses => {
                let cache_sum = self
                    .cache_read_tokens
                    .unwrap_or(0)
                    .saturating_add(self.cache_write_tokens.unwrap_or(0));
                match self.input_tokens {
                    Some(inp) if cache_sum > 0 && inp < cache_sum => {
                        Some(inp.saturating_add(cache_sum))
                    }
                    Some(inp) => Some(inp),
                    None if cache_sum > 0 => Some(cache_sum),
                    None => None,
                }
            }
            InferenceProtocol::Gemini
            | InferenceProtocol::Embeddings
            | InferenceProtocol::Rerank
            | InferenceProtocol::SystemOne => self.input_tokens,
        }
    }

    fn snapshot_in_flight(&self) -> TraceTelemetry {
        TraceTelemetry {
            total_ms: None,
            ttft_ms: self.ttft_ms,
            input_tokens: self.resolved_input_tokens(),
            output_tokens: self.output_tokens,
            cache_read_tokens: self.cache_read_tokens,
            cache_write_tokens: self.cache_write_tokens,
            served_model: self.served_model.clone(),
            reasoning_tokens: self.reasoning_tokens,
            reasoning_observed: self.reasoning_observed,
            stop_reason: self.stop_reason.clone(),
            web_search_requests: self.web_search_requests,
            web_search_mode: None,
            tool_calls: self.tool_calls.clone(),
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
        TraceTelemetry {
            total_ms: Some(end_ms),
            ttft_ms: self.ttft_ms.or(self.first_chunk_ms),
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

/// 统计入站推理请求 JSON 中向模型声明的可用工具数量（无工具或 0 个时返回 None）。
pub(super) fn count_offered_tools(protocol: InferenceProtocol, request: &Value) -> Option<u32> {
    let tools = request.get("tools").and_then(Value::as_array)?;
    let total: usize = match protocol {
        InferenceProtocol::Gemini => tools
            .iter()
            .map(|entry| {
                if let Some(decls) = entry
                    .get("functionDeclarations")
                    .or_else(|| entry.get("function_declarations"))
                    .and_then(Value::as_array)
                {
                    decls.len()
                } else if entry.as_object().is_some_and(|m| !m.is_empty()) {
                    1
                } else {
                    0
                }
            })
            .sum(),
        InferenceProtocol::OpenAiChat
        | InferenceProtocol::OpenAiResponses
        | InferenceProtocol::Anthropic => tools.len(),
        InferenceProtocol::Embeddings
        | InferenceProtocol::Rerank
        | InferenceProtocol::SystemOne => 0,
    };
    (total > 0).then(|| total.min(u32::MAX as usize) as u32)
}

fn merge_max_u64(slot: &mut Option<u64>, v: u64) {
    *slot = Some(slot.map_or(v, |prev| prev.max(v)));
}

/// 从一组候选解析值中优先返回首个大于 0 的非零值；若全部为 0 则返回 Some(0)；全缺失/null 返回 None。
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

fn ephemeral_cache_creation_sum(u: &Value) -> Option<u64> {
    let cc = u.get("cache_creation").filter(|v| v.is_object())?;
    let e5m = cc.get("ephemeral_5m_input_tokens").and_then(Value::as_u64);
    let e1h = cc.get("ephemeral_1h_input_tokens").and_then(Value::as_u64);
    if e5m.is_some() || e1h.is_some() {
        Some(e5m.unwrap_or(0).saturating_add(e1h.unwrap_or(0)))
    } else {
        None
    }
}

fn trimmed_non_empty(v: Option<&Value>) -> Option<&str> {
    v.and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn non_empty_str(v: Option<&Value>) -> bool {
    v.and_then(Value::as_str).is_some_and(|s| !s.is_empty())
}

fn openai_has_first_token(val: &Value) -> bool {
    if let Some(choices) = val.get("choices").and_then(Value::as_array) {
        for ch in choices {
            if let Some(delta) = ch.get("delta")
                && (non_empty_str(delta.get("content"))
                    || non_empty_str(delta.get("reasoning_content"))
                    || non_empty_str(delta.get("reasoning"))
                    || delta
                        .get("tool_calls")
                        .and_then(Value::as_array)
                        .is_some_and(|a| !a.is_empty())
                    || delta.get("function_call").is_some_and(|v| !v.is_null()))
            {
                return true;
            }
        }
    }
    if let Some(kind) = val.get("type").and_then(Value::as_str) {
        if matches!(
            kind,
            "response.output_text.delta"
                | "response.reasoning_text.delta"
                | "response.reasoning_summary_text.delta"
                | "response.function_call_arguments.delta"
                | "response.refusal.delta"
        ) {
            return non_empty_str(val.get("delta"));
        }
        if kind == "response.content_part.added" {
            return true;
        }
    }
    false
}

fn anthropic_has_first_token(val: &Value) -> bool {
    match val.get("type").and_then(Value::as_str) {
        Some("content_block_delta") => {
            let Some(delta) = val.get("delta") else {
                return false;
            };
            non_empty_str(delta.get("text"))
                || non_empty_str(delta.get("thinking"))
                || non_empty_str(delta.get("partial_json"))
        }
        Some("content_block_start") => {
            matches!(
                val.pointer("/content_block/type").and_then(Value::as_str),
                Some("tool_use" | "server_tool_use")
            )
        }
        _ => false,
    }
}

fn gemini_has_first_token(val: &Value) -> bool {
    val.get("candidates")
        .and_then(Value::as_array)
        .is_some_and(|cands| {
            cands.iter().any(|c| {
                c.pointer("/content/parts")
                    .and_then(Value::as_array)
                    .is_some_and(|parts| {
                        parts.iter().any(|p| {
                            non_empty_str(p.get("text"))
                                || p.get("functionCall").is_some_and(|v| !v.is_null())
                                || p.get("inlineData").is_some_and(|v| !v.is_null())
                        })
                    })
            })
        })
}

pub(super) fn summarize_error_text(s: &Shared, extra_secrets: &[&str], raw: &str) -> String {
    let redacted = redact_observer_text(&s.keypools, extra_secrets, raw);
    let compact: String = redacted.split_whitespace().collect::<Vec<_>>().join(" ");
    compact.chars().take(240).collect()
}

/// 用零缓冲透传通道包裹响应体：每个字节块立即转发给客户端，同时提取 TTFT / Token / Cache 回填追踪。
pub(super) fn wrap_telemetry_body(
    s: Arc<Shared>,
    request_id: String,
    protocol: InferenceProtocol,
    hint_sse: bool,
    req_t0: Instant,
    mut resp: PipelineResponse,
) -> PipelineResponse {
    if !resp.status.is_success() {
        return resp;
    }
    let mut inner_body = std::mem::replace(&mut resp.body, Body::empty());
    let inner_hold = std::mem::take(&mut resp.hold);
    let (tx, observed_body) = Body::channel(zenpie_host::wasm::PIPE_CAPACITY);
    let instance_id = s.instance_id().to_string();
    tokio::spawn(async move {
        let _hold = inner_hold;
        let mut tracker = StreamTelemetryTracker::new(protocol, hint_sse, req_t0);
        let mut pushed_ttft = false;
        while let Some(item) = inner_body.next_chunk().await {
            match item {
                Ok(chunk) => {
                    let newly_got_ttft = tracker.feed(&chunk);
                    let send_ok = tx.send(Ok(chunk)).await.is_ok();
                    if newly_got_ttft && !pushed_ttft && tracker.mode == TelemetryMode::Sse {
                        pushed_ttft = true;
                        s.traces.update_telemetry(
                            &request_id,
                            &instance_id,
                            tracker.snapshot_in_flight(),
                        );
                    }
                    if !send_ok {
                        break;
                    }
                }
                Err(e) => {
                    let _ = tx.send(Err(e)).await;
                    break;
                }
            }
        }
        let final_tel = tracker.finish();
        s.traces
            .update_telemetry(&request_id, &instance_id, final_tel);
    });
    resp.body = observed_body;
    resp
}
