//! 流式响应零缓冲遥测透传、实时阶段推进与流结束观察者事件派发。

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Instant;

use serde_json::{Value, json};
use zenpie_api::{RequestPhase, RequestTrace};
use zenpie_host::wasm::Body;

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

/// 无协议插件时的通用流式阶段判定（覆盖 OpenAI Chat / Responses / Anthropic / Gemini 常见增量事件）。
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

/// 组装推向观察者管线（`request.completed` / `request.failed`）的完整事件载荷。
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

/// 绑定单次成功推理响应流的完成态上下文（在真实流结束时统一收尾在途守卫与观察者事件）。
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

/// 上游模型嗅探槽位（跨协议翻译前采集，避免译后被请求模型名覆盖）。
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

/// 跨协议响应翻译前的零拷贝上游模型嗅探器：
/// - `Body::Bytes` 同步扫描，零任务开销；
/// - `Body::Channel` 仅在捕获首个 `served_model` 前窥视字节，命中后立即释放缓冲并原样零开销透传，
///   同时监听下游 `tx.closed()` 避免客户端取消后泄漏上游连接。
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

/// 用零缓冲透传通道包裹成功响应体：每个字节块立即转发给客户端，实时推进 `InFlightGuard` 阶段，
/// 并在流真实结束时补齐完整遥测并派发 `request.completed`（或流中断时的 `request.failed`）观察者事件。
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
            trace.error_summary = Some("客户端已取消请求".to_string());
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
    // 已完整缓冲在内存中的响应（典型非流式推理 JSON）：同步提取遥测并立即收尾，零任务零通道开销。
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
        loop {
            let item = tokio::select! {
                biased;
                () = tx.closed() => {
                    client_dropped = true;
                    break;
                }
                next = inner_body.next_chunk() => match next {
                    Some(item) => item,
                    None => break,
                },
            };
            match item {
                Ok(chunk) => {
                    let newly_got_ttft = tracker.feed(&chunk);
                    let send_ok = tx.send(Ok(chunk)).await.is_ok();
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
                    if !send_ok {
                        client_dropped = true;
                        break;
                    }
                }
                Err(e) => {
                    stream_err = true;
                    let _ = tx.send(Err(e)).await;
                    break;
                }
            }
        }
        // 客户端取消或流结束后立即释放上游响应体与插件句柄，再收尾在途与观察者事件。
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
mod tests {
    use super::*;
    use axum::body::Bytes;

    #[tokio::test]
    async fn tap_upstream_served_model_captures_bytes_sse_and_json_array_zero_copy() {
        // 1) Body::Bytes single JSON (Anthropic message.model & Gemini modelVersion)
        let (body, slot) = tap_upstream_served_model(
            Body::from_bytes(r#"{"message":{"model":"actual-upstream-a"}}"#),
            None,
        );
        assert_eq!(
            slot.lock().expect("lock").as_deref(),
            Some("actual-upstream-a")
        );
        assert_eq!(
            body.collect().await.expect("collect"),
            br#"{"message":{"model":"actual-upstream-a"}}"#
        );

        let (body, slot) = tap_upstream_served_model(
            Body::from_bytes(r#"{"modelVersion":"actual-upstream-gm","candidates":[]}"#),
            None,
        );
        assert_eq!(
            slot.lock().expect("lock").as_deref(),
            Some("actual-upstream-gm")
        );
        assert!(!body.collect().await.expect("collect").is_empty());

        // 2) Body::Channel SSE stream forwards every chunk untouched and captures served_model
        let (tx, ch_body) = Body::channel(8);
        let (tapped, slot) = tap_upstream_served_model(ch_body, None);
        tx.send(Ok(Bytes::from_static(
            b"data: {\"id\":\"1\",\"model\":\"upstream-sse-v2\",\"choices\":[]}\n\n",
        )))
        .await
        .expect("send1");
        tx.send(Ok(Bytes::from_static(b"data: [DONE]\n\n")))
            .await
            .expect("send2");
        drop(tx);
        let collected = tapped.collect().await.expect("collect sse");
        assert_eq!(
            collected,
            b"data: {\"id\":\"1\",\"model\":\"upstream-sse-v2\",\"choices\":[]}\n\ndata: [DONE]\n\n"
        );
        assert_eq!(
            slot.lock().expect("lock").as_deref(),
            Some("upstream-sse-v2")
        );

        // 3) Body::Channel Gemini JSON-array stream captures modelVersion on first incomplete chunk
        let (tx, ch_body) = Body::channel(8);
        let (mut tapped, slot) = tap_upstream_served_model(ch_body, None);
        tx.send(Ok(Bytes::from_static(
            br#"[{"candidates":[],"modelVersion":"gm-stream-v3"},"#,
        )))
        .await
        .expect("send arr1");
        let first = tapped
            .next_chunk()
            .await
            .expect("chunk1")
            .expect("ok chunk1");
        assert_eq!(
            &first[..],
            br#"[{"candidates":[],"modelVersion":"gm-stream-v3"},"#
        );
        assert_eq!(slot.lock().expect("lock").as_deref(), Some("gm-stream-v3"));
        drop(tapped);
        // Dropping receiver must close upstream tx promptly
        tokio::time::timeout(std::time::Duration::from_secs(1), tx.closed())
            .await
            .expect("tap must abort promptly when downstream drops");
    }

    #[tokio::test]
    async fn tap_upstream_served_model_handles_sse_keepalive_comment_and_field_prefixes() {
        let (tx, ch_body) = Body::channel(8);
        let (tapped, slot) = tap_upstream_served_model(ch_body, None);
        tx.send(Ok(Bytes::from_static(b": OPENROUTER PROCESSING\n\n")))
            .await
            .expect("send keepalive");
        tx.send(Ok(Bytes::from_static(
            b"data: {\"id\":\"1\",\"model\":\"upstream-keepalive-v3\",\"choices\":[]}\n\n",
        )))
        .await
        .expect("send data");
        tx.send(Ok(Bytes::from_static(b"data: [DONE]\n\n")))
            .await
            .expect("send done");
        drop(tx);

        let collected = tapped.collect().await.expect("collect");
        assert_eq!(
            collected,
            b": OPENROUTER PROCESSING\n\ndata: {\"id\":\"1\",\"model\":\"upstream-keepalive-v3\",\"choices\":[]}\n\ndata: [DONE]\n\n"
        );
        assert_eq!(
            slot.lock().expect("lock").as_deref(),
            Some("upstream-keepalive-v3")
        );

        // Also cover leading `id:` / `retry:` / `:` in sync byte extraction.
        for raw in [
            b": OPENROUTER PROCESSING\n\ndata: {\"model\":\"sync-comment-v1\"}\n\n".as_slice(),
            b"id: 42\ndata: {\"model\":\"sync-id-v2\"}\n\n".as_slice(),
            b"retry: 3000\ndata: {\"model\":\"sync-retry-v3\"}\n\n".as_slice(),
        ] {
            let captured = extract_served_model_from_bytes(raw, None);
            assert!(
                captured.as_deref().is_some_and(|m| m.starts_with("sync-")),
                "expected served_model from SSE prefix payload, got {captured:?}"
            );
        }
    }

    #[tokio::test]
    async fn wrap_telemetry_body_client_disconnect_completes_499_immediately() {
        let (_tmp, shared) = crate::gateway::inference::tests_decision::make_shared();
        let (done_tx, done_rx) = tokio::sync::oneshot::channel::<Value>();
        let done_slot = Arc::new(Mutex::new(Some(done_tx)));
        let sink_slot = Arc::clone(&done_slot);
        shared.inflight.set_emit_sink(Arc::new(move |ev| {
            if ev["phase"] == "cancelled"
                && let Some(tx) = sink_slot
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .take()
            {
                let _ = tx.send(ev);
            }
        }));

        let guard = shared.inflight.register(zenpie_api::InFlightRequest {
            request_id: "req_cancel_stream".into(),
            instance_id: shared.instance_id().to_string(),
            kind: "inference".into(),
            agent: Some("test-agent".into()),
            provider: Some("provider-a".into()),
            model: Some("model-1".into()),
            protocol: Some("openai_chat".into()),
            phase: RequestPhase::Routing,
            started_at_ms: shared.now_ms(),
            phase_since_ms: shared.now_ms(),
            ttft_ms: None,
            active_tool: None,
            output_tokens_est: None,
        });
        assert_eq!(shared.inflight.active_count(), 1);

        // Upstream never sends any bytes (simulating stuck Connecting before first chunk).
        let (upstream_tx, upstream_body) = Body::channel(8);
        let resp = PipelineResponse {
            status: axum::http::StatusCode::OK,
            headers: axum::http::HeaderMap::new(),
            body: upstream_body,
            hold: Vec::new(),
            leases: Vec::new(),
        };
        let wrapped = wrap_telemetry_body(
            Arc::clone(&shared),
            InboundProtocol::from_id("openai_chat"),
            None,
            Instant::now(),
            StreamCompletionContext {
                guard,
                trace: RequestTrace {
                    request_id: "req_cancel_stream".into(),
                    instance_id: shared.instance_id().to_string(),
                    ..RequestTrace::default()
                },
                dmeta: DispatchMeta {
                    provider_id: Some("provider-a".into()),
                    stream: true,
                    ..DispatchMeta::default()
                },
                middleware_trace: Vec::new(),
                extra_secrets: Vec::new(),
                inbound_protocol: "openai_chat".into(),
                hint_sse: true,
                expect_stream: true,
            },
            resp,
        );

        let started = Instant::now();
        drop(wrapped);

        let failed_ev = tokio::time::timeout(std::time::Duration::from_millis(500), done_rx)
            .await
            .expect("client drop must finish inflight immediately")
            .expect("failed event");
        assert!(
            started.elapsed() < std::time::Duration::from_millis(500),
            "disconnect cleanup took too long: {:?}",
            started.elapsed()
        );
        assert_eq!(failed_ev["status"], 499);
        assert_eq!(shared.inflight.active_count(), 0);
        tokio::time::timeout(std::time::Duration::from_millis(500), upstream_tx.closed())
            .await
            .expect("upstream channel must close immediately on client drop");
    }

    #[tokio::test]
    async fn wrap_telemetry_body_prefers_pre_translation_upstream_served_model() {
        let (_tmp, shared) = crate::gateway::inference::tests_decision::make_shared();
        let (ev_tx, ev_rx) = tokio::sync::oneshot::channel::<(&'static str, Value)>();

        let guard = shared.inflight.register(zenpie_api::InFlightRequest {
            request_id: "req_served_override".into(),
            instance_id: shared.instance_id().to_string(),
            kind: "inference".into(),
            agent: None,
            provider: Some("provider-a".into()),
            model: Some("requested-model".into()),
            protocol: Some("openai_chat".into()),
            phase: RequestPhase::Routing,
            started_at_ms: shared.now_ms(),
            phase_since_ms: shared.now_ms(),
            ttft_ms: None,
            active_tool: None,
            output_tokens_est: None,
        });

        // Post-translation non-stream body echoes requested-model, while pre-translation tap captured upstream-real-v9.
        let (upstream_body, slot) = tap_upstream_served_model(
            Body::from_bytes(r#"{"modelVersion":"upstream-real-v9","candidates":[]}"#),
            None,
        );
        let _ = upstream_body.collect().await;

        let translated_resp = PipelineResponse {
            status: axum::http::StatusCode::OK,
            headers: axum::http::HeaderMap::new(),
            body: Body::from_bytes(
                r#"{"model":"requested-model","choices":[{"message":{"content":"hi"}}],"usage":{"prompt_tokens":10,"completion_tokens":5}}"#,
            ),
            hold: Vec::new(),
            leases: Vec::new(),
        };
        let wrapped = wrap_telemetry_body_inner(
            Arc::clone(&shared),
            InboundProtocol::from_id("openai_chat"),
            None,
            Instant::now(),
            StreamCompletionContext {
                guard,
                trace: RequestTrace {
                    request_id: "req_served_override".into(),
                    instance_id: shared.instance_id().to_string(),
                    model: Some("requested-model".into()),
                    ..RequestTrace::default()
                },
                dmeta: DispatchMeta {
                    provider_id: Some("provider-a".into()),
                    translated: true,
                    stream: false,
                    upstream_served_model: Some(slot),
                    ..DispatchMeta::default()
                },
                middleware_trace: Vec::new(),
                extra_secrets: Vec::new(),
                inbound_protocol: "openai_chat".into(),
                hint_sse: false,
                expect_stream: false,
            },
            translated_resp,
            Some(ev_tx),
        );

        let body_bytes = wrapped.body.collect().await.expect("collect");
        assert!(!body_bytes.is_empty());

        let (ev_type, completed_payload) =
            tokio::time::timeout(std::time::Duration::from_secs(2), ev_rx)
                .await
                .expect("wrap_telemetry_body must emit completion event")
                .expect("event");
        assert_eq!(ev_type, "request.completed");
        assert_eq!(completed_payload["served_model"], "upstream-real-v9");
        assert!(
            completed_payload["ttft_ms"].is_null(),
            "non-stream JSON must not record bogus ttft_ms: {completed_payload}"
        );
    }
}
