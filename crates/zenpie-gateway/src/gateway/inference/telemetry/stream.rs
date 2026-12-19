use std::sync::{Arc, Mutex, PoisonError};
use std::time::Instant;

use serde_json::{Value, json};
use zenpie_api::{RequestPhase, RequestTrace};
use zenpie_host::wasm::{Body, TryNextChunk};

use super::{
    StreamTelemetryTracker, extract_served_model_from_bytes, extract_served_model_from_sse_line,
    starts_with_sse_prefix,
};
use crate::gateway::Shared;
use crate::gateway::inference::InboundProtocol;
use crate::gateway::inference::dispatch::DispatchMeta;
use crate::gateway::pipeline::PipelineResponse;
use crate::gateway::protocol::TelemetrySpec;
use crate::gateway::trace::{InFlightGuard, apply_telemetry_to_trace};

pub(super) fn detect_fallback_phase(val: &Value) -> Option<(RequestPhase, Option<String>)> {
    let has_str = |v: Option<&Value>| v.and_then(Value::as_str).is_some_and(|s| !s.is_empty());
    let ev_type = val.get("type").and_then(Value::as_str).unwrap_or("");
    let openai_tool = val
        .pointer("/choices/0/delta/tool_calls")
        .and_then(Value::as_array)
        .filter(|a| !a.is_empty());
    let is_tool = openai_tool.is_some()
        || val
            .pointer("/choices/0/delta/function_call")
            .is_some_and(|v| !v.is_null())
        || matches!(
            ev_type,
            "response.function_call_arguments.delta" | "response.custom_tool_call_input.delta"
        )
        || (ev_type == "response.output_item.added"
            && matches!(
                val.pointer("/item/type").and_then(Value::as_str),
                Some("function_call" | "custom_tool_call" | "web_search_call")
            ))
        || (ev_type == "content_block_start"
            && val.pointer("/content_block/type").and_then(Value::as_str) == Some("tool_use"))
        || (ev_type == "content_block_delta"
            && val.pointer("/delta/type").and_then(Value::as_str) == Some("input_json_delta"))
        || val
            .pointer("/candidates/0/content/parts/0/functionCall")
            .is_some_and(|v| !v.is_null());
    if is_tool {
        let tool_name = openai_tool
            .and_then(|arr| arr.last())
            .and_then(|tc| tc.pointer("/function/name"))
            .and_then(Value::as_str)
            .or_else(|| val.pointer("/content_block/name").and_then(Value::as_str))
            .or_else(|| val.pointer("/item/name").and_then(Value::as_str))
            .or_else(|| {
                val.pointer("/candidates/0/content/parts/0/functionCall/name")
                    .and_then(Value::as_str)
            })
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        return Some((RequestPhase::ToolCalling, tool_name));
    }
    let is_thinking = has_str(val.pointer("/choices/0/delta/reasoning_content"))
        || has_str(val.pointer("/choices/0/delta/reasoning"))
        || (matches!(
            ev_type,
            "response.reasoning_text.delta" | "response.reasoning_summary_text.delta"
        ) && has_str(val.get("delta")))
        || (ev_type == "response.output_item.added"
            && val.pointer("/item/type").and_then(Value::as_str) == Some("reasoning"))
        || (ev_type == "content_block_start"
            && val.pointer("/content_block/type").and_then(Value::as_str) == Some("thinking"))
        || (ev_type == "content_block_delta" && has_str(val.pointer("/delta/thinking")))
        || (val
            .pointer("/candidates/0/content/parts/0/thought")
            .and_then(Value::as_bool)
            == Some(true)
            && has_str(val.pointer("/candidates/0/content/parts/0/text")));
    if is_thinking {
        return Some((RequestPhase::Thinking, None));
    }
    let is_answering = has_str(val.pointer("/choices/0/delta/content"))
        || (matches!(
            ev_type,
            "response.output_text.delta" | "response.refusal.delta"
        ) && has_str(val.get("delta")))
        || (ev_type == "content_block_delta" && has_str(val.pointer("/delta/text")))
        || (val
            .pointer("/candidates/0/content/parts/0/thought")
            .and_then(Value::as_bool)
            != Some(true)
            && has_str(val.pointer("/candidates/0/content/parts/0/text")));
    is_answering.then_some((RequestPhase::Answering, None))
}

pub(in crate::gateway::inference) fn build_inference_observer_event(
    trace: &RequestTrace,
    dmeta: &DispatchMeta,
    inbound_protocol: &str,
    middleware_trace: &[String],
    status: u16,
    ok: bool,
) -> Value {
    let provider = dmeta.provider_id.as_deref().or(dmeta.target_id.as_deref());
    let mut ev = json!({
        "request_id": trace.request_id,
        "instance_id": trace.instance_id,
        "started_at_ms": trace.started_at_ms,
        "surface": "inference",
        "agent_id": trace.agent,
        "key_id": trace.key_id,
        "model": trace.model,
        "actual_model": trace.actual_model,
        "served_model": trace.served_model,
        "provider": provider,
        "inbound_protocol": inbound_protocol,
        "upstream_protocol": dmeta.upstream_protocol.as_deref().unwrap_or(inbound_protocol),
        "translated": dmeta.translated,
        "target_type": dmeta.target_type,
        "target_id": dmeta.target_id,
        "zone": dmeta.zone,
        "cross_zone_fallback": dmeta.cross_zone_fallback,
        "status": status,
        "ttft_ms": trace.ttft_ms,
        "latency_ms": trace.total_ms,
        "usage": {
            "input_tokens": trace.input_tokens,
            "output_tokens": trace.output_tokens,
            "reasoning_tokens": trace.reasoning_tokens,
            "cache_read_tokens": trace.cache_read_tokens,
            "cache_write_tokens": trace.cache_write_tokens,
        },
        "reasoning_effort": trace.reasoning_effort,
        "reasoning_observed": trace.reasoning_observed,
        "stop_reason": trace.stop_reason,
        "error_summary": trace.error_summary,
        "web_search_requests": trace.web_search_requests,
        "web_search_mode": trace.web_search_mode,
        "tools_offered": trace.tools_offered,
        "tool_calls": trace.tool_calls,
        "hops": trace.hops,
        "via": trace.via,
        "decision": trace.decision,
        "pricing": dmeta.pricing,
        "context_window": dmeta.context_window,
        "context_breakdown": dmeta.context_breakdown,
        "preview_sections": dmeta.preview_sections,
        "middleware_trace": middleware_trace,
    });
    if !ok && let Value::Object(ref mut m) = ev {
        let code = if status == 499 {
            "client_canceled".to_string()
        } else {
            format!("http_{status}")
        };
        m.insert("error_code".into(), Value::String(code));
        m.insert("stage".into(), Value::String(dmeta.target_type.to_string()));
    }
    ev
}

pub(in crate::gateway::inference) struct StreamCompletionContext {
    pub(in crate::gateway::inference) guard: InFlightGuard,
    pub(in crate::gateway::inference) trace: RequestTrace,
    pub(in crate::gateway::inference) dmeta: DispatchMeta,
    pub(in crate::gateway::inference) middleware_trace: Vec<String>,
    pub(in crate::gateway::inference) extra_secrets: Vec<String>,
    pub(in crate::gateway::inference) inbound_protocol: String,
    pub(in crate::gateway::inference) hint_sse: bool,
    pub(in crate::gateway::inference) expect_stream: bool,
}

pub(in crate::gateway::inference) type ServedModelSlot = Arc<Mutex<Option<String>>>;

const MAX_TAP_PEEK_BYTES: usize = 256 * 1024;
const MAX_TAP_SSE_LINE_BYTES: usize = 64 * 1024;

#[derive(Clone, Copy, PartialEq, Eq)]
enum TapMode {
    Auto,
    Sse,
    Json,
}

struct ServedModelTap {
    spec: Option<Arc<TelemetrySpec>>,
    mode: TapMode,
    buf: Vec<u8>,
    overflowed: bool,
    done: bool,
}

impl ServedModelTap {
    fn new(spec: Option<Arc<TelemetrySpec>>) -> Self {
        Self {
            spec,
            mode: TapMode::Auto,
            buf: Vec::new(),
            overflowed: false,
            done: false,
        }
    }

    fn feed(&mut self, chunk: &[u8]) -> Option<String> {
        if self.done || self.overflowed || chunk.is_empty() {
            return None;
        }
        if self.mode == TapMode::Auto {
            let pos = chunk.iter().position(|b| !b.is_ascii_whitespace())?;
            let tail = &chunk[pos..];
            if starts_with_sse_prefix(tail) {
                self.mode = TapMode::Sse;
            } else {
                self.mode = TapMode::Json;
            }
        }
        match self.mode {
            TapMode::Sse => self.feed_sse(chunk),
            TapMode::Json => self.feed_json(chunk),
            TapMode::Auto => None,
        }
    }

    fn feed_sse(&mut self, chunk: &[u8]) -> Option<String> {
        let mut rest = chunk;
        while !rest.is_empty() {
            if let Some(nl) = rest.iter().position(|&b| b == b'\n') {
                let seg = &rest[..nl];
                rest = &rest[nl + 1..];
                let found = if self.buf.is_empty() {
                    (seg.len() <= MAX_TAP_SSE_LINE_BYTES)
                        .then(|| extract_served_model_from_sse_line(seg, self.spec.as_deref()))
                        .flatten()
                } else if self.buf.len().saturating_add(seg.len()) <= MAX_TAP_SSE_LINE_BYTES {
                    self.buf.extend_from_slice(seg);
                    let res = extract_served_model_from_sse_line(&self.buf, self.spec.as_deref());
                    self.buf.clear();
                    res
                } else {
                    self.buf.clear();
                    None
                };
                if let Some(model) = found {
                    self.finish_captured();
                    return Some(model);
                }
            } else {
                if self.buf.len().saturating_add(rest.len()) <= MAX_TAP_SSE_LINE_BYTES {
                    self.buf.extend_from_slice(rest);
                } else {
                    self.buf.clear();
                }
                break;
            }
        }
        None
    }

    fn feed_json(&mut self, chunk: &[u8]) -> Option<String> {
        if self.buf.len().saturating_add(chunk.len()) > MAX_TAP_PEEK_BYTES {
            self.overflowed = true;
            self.buf = Vec::new();
            return None;
        }
        self.buf.extend_from_slice(chunk);
        if let Some(model) = extract_served_model_from_bytes(&self.buf, self.spec.as_deref()) {
            self.finish_captured();
            return Some(model);
        }
        None
    }

    fn flush_eof(&mut self) -> Option<String> {
        if self.done || self.overflowed || self.buf.is_empty() {
            return None;
        }
        let buf = std::mem::take(&mut self.buf);
        let found = match self.mode {
            TapMode::Sse => extract_served_model_from_sse_line(&buf, self.spec.as_deref()),
            TapMode::Json => extract_served_model_from_bytes(&buf, self.spec.as_deref()),
            TapMode::Auto => None,
        };
        if found.is_some() {
            self.done = true;
        }
        found
    }

    fn finish_captured(&mut self) {
        self.done = true;
        self.buf = Vec::new();
    }
}

pub(in crate::gateway::inference) fn tap_upstream_served_model(
    body: Body,
    target_spec: Option<Arc<TelemetrySpec>>,
) -> (Body, ServedModelSlot) {
    let slot: ServedModelSlot = Arc::new(Mutex::new(None));
    match body {
        Body::Bytes(chunks) => {
            let mut tap = ServedModelTap::new(target_spec);
            let mut found = None;
            for chunk in &chunks {
                if let Some(m) = tap.feed(chunk) {
                    found = Some(m);
                    break;
                }
            }
            if found.is_none() {
                found = tap.flush_eof();
            }
            if let Some(m) = found {
                *slot.lock().unwrap_or_else(PoisonError::into_inner) = Some(m);
            }
            (Body::Bytes(chunks), slot)
        }
        mut stream_body => {
            let (tx, tapped_body) = Body::channel(zenpie_host::wasm::PIPE_CAPACITY);
            let slot_bg = Arc::clone(&slot);
            tokio::spawn(async move {
                let mut tap = ServedModelTap::new(target_spec);
                loop {
                    let item = tokio::select! {
                        biased;
                        () = tx.closed() => return,
                        next = stream_body.next_chunk() => match next {
                            Some(item) => item,
                            None => {
                                if let Some(m) = tap.flush_eof() {
                                    *slot_bg.lock().unwrap_or_else(PoisonError::into_inner) =
                                        Some(m);
                                }
                                return;
                            }
                        },
                    };
                    match item {
                        Ok(chunk) => {
                            if let Some(m) = tap.feed(&chunk) {
                                *slot_bg.lock().unwrap_or_else(PoisonError::into_inner) = Some(m);
                            }
                            if tx.send(Ok(chunk)).await.is_err() {
                                return;
                            }
                        }
                        Err(e) => {
                            if let Some(m) = tap.flush_eof() {
                                *slot_bg.lock().unwrap_or_else(PoisonError::into_inner) = Some(m);
                            }
                            let _ = tx.send(Err(e)).await;
                            return;
                        }
                    }
                }
            });
            (tapped_body, slot)
        }
    }
}

pub(in crate::gateway::inference) fn wrap_telemetry_body(
    s: Arc<Shared>,
    protocol: InboundProtocol,
    telemetry_spec: Option<Arc<TelemetrySpec>>,
    req_t0: Instant,
    completion: StreamCompletionContext,
    resp: PipelineResponse,
) -> PipelineResponse {
    wrap_telemetry_body_inner(
        s,
        protocol,
        telemetry_spec,
        req_t0,
        completion,
        resp,
        #[cfg(test)]
        None,
    )
}

fn cancel_stage_detail(tracker: &StreamTelemetryTracker) -> String {
    if tracker.ttft_ms.is_none() && tracker.first_chunk_ms.is_none() {
        return "等待首字".to_string();
    }
    match tracker.current_phase {
        Some(RequestPhase::Thinking) => "思考中".to_string(),
        Some(RequestPhase::ToolCalling) => tracker
            .active_tool
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|tool| format!("调用工具 {tool}"))
            .unwrap_or_else(|| "调用工具".to_string()),
        Some(RequestPhase::Answering) => "输出中".to_string(),
        Some(RequestPhase::Routing) => "等待响应".to_string(),
        _ => "已收到部分响应".to_string(),
    }
}

fn finalize_telemetry_completion(
    s: &Arc<Shared>,
    status: u16,
    stream_err: bool,
    client_dropped: bool,
    tracker: StreamTelemetryTracker,
    completion: StreamCompletionContext,
    #[cfg(test)] test_event_tx: Option<tokio::sync::oneshot::Sender<(&'static str, Value)>>,
) {
    let StreamCompletionContext {
        guard,
        mut trace,
        dmeta,
        middleware_trace,
        extra_secrets,
        inbound_protocol,
        ..
    } = completion;
    let cancel_detail = cancel_stage_detail(&tracker);
    let final_tel = tracker.finish();
    apply_telemetry_to_trace(&mut trace, final_tel);
    if let Some(upstream_model) = dmeta
        .upstream_served_model
        .as_ref()
        .and_then(|slot| slot.lock().unwrap_or_else(PoisonError::into_inner).clone())
        .filter(|m| !m.trim().is_empty())
    {
        trace.served_model = Some(upstream_model);
    }
    let stream_ok = !stream_err && !client_dropped;
    let final_status = if stream_err {
        502
    } else if client_dropped {
        if trace.error_summary.is_none() {
            trace.error_summary = Some(format!("客户端已取消请求（{cancel_detail}）"));
        }
        499
    } else {
        status
    };
    trace.status = final_status;
    guard.complete(stream_ok, final_status, trace.total_ms, s.now_ms());
    let ev_type = if stream_ok {
        "request.completed"
    } else {
        "request.failed"
    };
    let ev = build_inference_observer_event(
        &trace,
        &dmeta,
        &inbound_protocol,
        &middleware_trace,
        final_status,
        stream_ok,
    );
    #[cfg(test)]
    if let Some(ev_tx) = test_event_tx {
        let _ = ev_tx.send((ev_type, ev.clone()));
    }
    let secret_refs: Vec<&str> = extra_secrets.iter().map(String::as_str).collect();
    s.pipeline.emit_event(s, ev_type, ev, &secret_refs);
}

fn wrap_telemetry_body_inner(
    s: Arc<Shared>,
    protocol: InboundProtocol,
    telemetry_spec: Option<Arc<TelemetrySpec>>,
    req_t0: Instant,
    completion: StreamCompletionContext,
    mut resp: PipelineResponse,
    #[cfg(test)] test_event_tx: Option<tokio::sync::oneshot::Sender<(&'static str, Value)>>,
) -> PipelineResponse {
    let status = resp.status.as_u16();
    let inner_body = std::mem::replace(&mut resp.body, Body::empty());
    let inner_hold = std::mem::take(&mut resp.hold);
    if let Body::Bytes(chunks) = inner_body {
        let mut tracker = StreamTelemetryTracker::with_spec(
            protocol,
            telemetry_spec,
            completion.hint_sse,
            req_t0,
        )
        .with_expect_stream(completion.expect_stream);
        for chunk in &chunks {
            tracker.feed(chunk);
        }
        drop(inner_hold);
        finalize_telemetry_completion(
            &s,
            status,
            false,
            false,
            tracker,
            completion,
            #[cfg(test)]
            test_event_tx,
        );
        resp.body = Body::Bytes(chunks);
        return resp;
    }

    let mut inner_body = inner_body;
    let (tx, observed_body) = Body::channel(zenpie_host::wasm::PIPE_CAPACITY);
    tokio::spawn(async move {
        let _hold = inner_hold;
        let mut tracker = StreamTelemetryTracker::with_spec(
            protocol,
            telemetry_spec,
            completion.hint_sse,
            req_t0,
        )
        .with_expect_stream(completion.expect_stream);
        let mut stream_err = false;
        let mut client_dropped = false;
        let mut delivered_completion = false;
        loop {
            let item = tokio::select! {
                biased;
                () = tx.closed() => {
                    if delivered_completion {
                        while let TryNextChunk::Item(Ok(chunk)) = inner_body.try_next_chunk() {
                            tracker.feed(&chunk);
                        }
                        break;
                    }
                    match inner_body.try_next_chunk() {
                        TryNextChunk::Closed => break,
                        TryNextChunk::Item(Err(_)) => {
                            stream_err = true;
                            break;
                        }
                        TryNextChunk::Pending | TryNextChunk::Item(Ok(_)) => {
                            if !tracker.is_complete_json_body() {
                                client_dropped = true;
                            }
                            break;
                        }
                    }
                }
                next = inner_body.next_chunk() => match next {
                    Some(item) => item,
                    None => break,
                },
            };
            match item {
                Ok(chunk) => {
                    let prev_json_len = tracker.json_buf.len();
                    let newly_got_ttft = tracker.feed(&chunk);
                    let send_ok = tx.send(Ok(chunk)).await.is_ok();
                    if !send_ok {
                        if delivered_completion {
                            while let TryNextChunk::Item(Ok(extra)) = inner_body.try_next_chunk() {
                                tracker.feed(&extra);
                            }
                        } else if !tracker.is_complete_json_prefix(prev_json_len) {
                            client_dropped = true;
                        }
                        break;
                    }
                    if !delivered_completion && tracker.has_sse_completion() {
                        delivered_completion = true;
                    }
                    if let Some(phase) = tracker.current_phase {
                        completion.guard.update_phase(
                            phase,
                            tracker.active_tool.as_deref(),
                            tracker.ttft_ms,
                            tracker.output_tokens_est(),
                            s.now_ms(),
                        );
                    } else if newly_got_ttft {
                        completion.guard.update_phase(
                            RequestPhase::Answering,
                            None,
                            tracker.ttft_ms,
                            tracker.output_tokens_est(),
                            s.now_ms(),
                        );
                    }
                }
                Err(e) => {
                    stream_err = true;
                    let _ = tx.send(Err(e)).await;
                    break;
                }
            }
        }
        drop(inner_body);
        drop(_hold);
        finalize_telemetry_completion(
            &s,
            status,
            stream_err,
            client_dropped,
            tracker,
            completion,
            #[cfg(test)]
            test_event_tx,
        );
    });
    resp.body = observed_body;
    resp
}

#[cfg(test)]
mod tests;
