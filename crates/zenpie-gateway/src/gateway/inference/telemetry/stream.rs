//! 流式响应零缓冲遥测透传、实时阶段推进与流结束观察者事件派发。

use std::sync::Arc;
use std::time::Instant;

use serde_json::{Value, json};
use zenpie_api::{RequestPhase, RequestTrace};
use zenpie_host::wasm::Body;

use super::StreamTelemetryTracker;
use crate::gateway::Shared;
use crate::gateway::inference::InboundProtocol;
use crate::gateway::inference::dispatch::DispatchMeta;
use crate::gateway::pipeline::PipelineResponse;
use crate::gateway::protocol::TelemetrySpec;
use crate::gateway::trace::{InFlightGuard, apply_telemetry_to_trace};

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
        m.insert("error_code".into(), Value::String(format!("http_{status}")));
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
}

/// 用零缓冲透传通道包裹成功响应体：每个字节块立即转发给客户端，实时推进 `InFlightGuard` 阶段，
/// 并在流真实结束时补齐完整遥测并派发 `request.completed`（或流中断时的 `request.failed`）观察者事件。
pub(in crate::gateway::inference) fn wrap_telemetry_body(
    s: Arc<Shared>,
    protocol: InboundProtocol,
    telemetry_spec: Option<Arc<TelemetrySpec>>,
    hint_sse: bool,
    req_t0: Instant,
    completion: StreamCompletionContext,
    mut resp: PipelineResponse,
) -> PipelineResponse {
    let status = resp.status.as_u16();
    let mut inner_body = std::mem::replace(&mut resp.body, Body::empty());
    let inner_hold = std::mem::take(&mut resp.hold);
    let (tx, observed_body) = Body::channel(zenpie_host::wasm::PIPE_CAPACITY);
    tokio::spawn(async move {
        let _hold = inner_hold;
        let StreamCompletionContext {
            guard,
            mut trace,
            dmeta,
            middleware_trace,
            extra_secrets,
            inbound_protocol,
        } = completion;
        let mut tracker =
            StreamTelemetryTracker::with_spec(protocol, telemetry_spec, hint_sse, req_t0);
        let mut stream_err = false;
        let mut client_dropped = false;
        while let Some(item) = inner_body.next_chunk().await {
            match item {
                Ok(chunk) => {
                    let newly_got_ttft = tracker.feed(&chunk);
                    let send_ok = tx.send(Ok(chunk)).await.is_ok();
                    if let Some(phase) = tracker.current_phase {
                        guard.update_phase(
                            phase,
                            tracker.active_tool.as_deref(),
                            tracker.ttft_ms,
                            tracker.output_tokens_est(),
                            s.now_ms(),
                        );
                    } else if newly_got_ttft {
                        guard.update_phase(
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
        let final_tel = tracker.finish();
        apply_telemetry_to_trace(&mut trace, final_tel);
        let stream_ok = !stream_err && !client_dropped;
        let final_status = if stream_err {
            502
        } else if client_dropped {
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
        let secret_refs: Vec<&str> = extra_secrets.iter().map(String::as_str).collect();
        s.pipeline.emit_event(&s, ev_type, ev, &secret_refs);
    });
    resp.body = observed_body;
    resp
}
