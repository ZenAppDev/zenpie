use std::sync::{Arc, Mutex, PoisonError};
use std::time::Instant;

use serde_json::{Value, json};
use zenpie_api::{
    BillingMode, ModelPricing, RequestPhase, RequestTrace, UsageCostInput, UsagePurpose,
    calculate_usage_cost,
};
use zenpie_host::wasm::{Body, TryNextChunk};

use super::{
    StreamTelemetryTracker, extract_served_model_from_bytes, extract_served_model_from_sse_line,
    starts_with_sse_prefix,
};
use crate::gateway::Shared;
use crate::gateway::inference::InboundProtocol;
use crate::gateway::pipeline::PipelineResponse;
use crate::gateway::protocol::TelemetrySpec;
use crate::gateway::trace::{InFlightGuard, apply_telemetry_to_trace};

#[derive(Debug, Clone, Default)]
pub(in crate::gateway::inference) struct BillingUsageOverride {
    pub(in crate::gateway::inference) input_tokens: u64,
    pub(in crate::gateway::inference) output_tokens: u64,
    pub(in crate::gateway::inference) cache_read_tokens: u64,
    pub(in crate::gateway::inference) cache_write_tokens: u64,
    pub(in crate::gateway::inference) cache_write_1h_tokens: u64,
    pub(in crate::gateway::inference) reasoning_tokens: u64,
    pub(in crate::gateway::inference) web_search_requests: u32,
    pub(in crate::gateway::inference) rounds: u32,
}

pub(in crate::gateway::inference) type BillingUsageSlot = Arc<Mutex<Option<BillingUsageOverride>>>;

pub(in crate::gateway::inference) struct DispatchMeta {
    pub(in crate::gateway::inference) target_type: &'static str,
    pub(in crate::gateway::inference) target_id: Option<String>,
    pub(in crate::gateway::inference) provider_id: Option<String>,
    pub(in crate::gateway::inference) provider_plugin: Option<String>,
    pub(in crate::gateway::inference) pool: Option<String>,
    pub(in crate::gateway::inference) billing_mode: BillingMode,
    pub(in crate::gateway::inference) purpose: UsagePurpose,
    pub(in crate::gateway::inference) purpose_tag: Option<String>,
    pub(in crate::gateway::inference) parent_agent: Option<String>,
    pub(in crate::gateway::inference) subagent: Option<String>,
    pub(in crate::gateway::inference) key_label: Option<String>,
    pub(in crate::gateway::inference) session_id: Option<String>,
    pub(in crate::gateway::inference) route_name: Option<String>,
    pub(in crate::gateway::inference) route_kind: Option<&'static str>,
    pub(in crate::gateway::inference) has_images: bool,
    pub(in crate::gateway::inference) is_compact: bool,
    pub(in crate::gateway::inference) asked_effort: Option<String>,
    pub(in crate::gateway::inference) service_tier: Option<String>,
    pub(in crate::gateway::inference) provider_multiplier: f64,
    pub(in crate::gateway::inference) first_text_ms: Option<u64>,
    pub(in crate::gateway::inference) generation_ms: Option<u64>,
    pub(in crate::gateway::inference) cache_write_1h_tokens: Option<u64>,
    pub(in crate::gateway::inference) zone: String,
    pub(in crate::gateway::inference) cross_zone_fallback: bool,
    pub(in crate::gateway::inference) upstream_protocol: Option<String>,
    pub(in crate::gateway::inference) translated: bool,
    pub(in crate::gateway::inference) stream: bool,
    pub(in crate::gateway::inference) pricing: Option<Value>,
    pub(in crate::gateway::inference) reported_cost_usd: Option<f64>,
    pub(in crate::gateway::inference) context_window: Option<u64>,
    pub(in crate::gateway::inference) context_breakdown: Option<Value>,
    pub(in crate::gateway::inference) preview_sections: Option<Value>,
    pub(in crate::gateway::inference) upstream_served_model: Option<ServedModelSlot>,
    pub(in crate::gateway::inference) billing_usage_override: Option<BillingUsageSlot>,
    pub(in crate::gateway::inference) stream_failure_outcome: Option<(
        crate::gateway::inference::route_resolve::RouteCandidate,
        crate::gateway::inference::route_resolve::OutcomeSession,
    )>,
}

impl Default for DispatchMeta {
    fn default() -> Self {
        Self {
            target_type: "provider",
            target_id: None,
            provider_id: None,
            provider_plugin: None,
            pool: None,
            billing_mode: BillingMode::Payg,
            purpose: UsagePurpose::Chat,
            purpose_tag: None,
            parent_agent: None,
            subagent: None,
            key_label: None,
            session_id: None,
            route_name: None,
            route_kind: None,
            has_images: false,
            is_compact: false,
            asked_effort: None,
            service_tier: None,
            provider_multiplier: 1.0,
            first_text_ms: None,
            generation_ms: None,
            cache_write_1h_tokens: None,
            zone: String::new(),
            cross_zone_fallback: false,
            upstream_protocol: None,
            translated: false,
            stream: false,
            pricing: None,
            reported_cost_usd: None,
            context_window: None,
            context_breakdown: None,
            preview_sections: None,
            upstream_served_model: None,
            billing_usage_override: None,
            stream_failure_outcome: None,
        }
    }
}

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

pub(in crate::gateway::inference) fn compute_inference_cost(
    trace: &RequestTrace,
    dmeta: &DispatchMeta,
) -> zenpie_api::UsageCostBreakdown {
    let parsed_pricing = dmeta.pricing.as_ref().and_then(ModelPricing::from_json);
    let mut cost = calculate_usage_cost(
        parsed_pricing.as_ref(),
        UsageCostInput {
            input_tokens: trace.input_tokens.unwrap_or(0),
            output_tokens: trace.output_tokens.unwrap_or(0),
            cache_read_tokens: trace.cache_read_tokens.unwrap_or(0),
            cache_write_tokens: trace.cache_write_tokens.unwrap_or(0),
            cache_write_1h_tokens: dmeta.cache_write_1h_tokens.unwrap_or(0),
            reasoning_tokens: trace.reasoning_tokens.unwrap_or(0),
            billing_mode: dmeta.billing_mode,
            provider_multiplier: dmeta.provider_multiplier,
            service_tier: dmeta.service_tier.as_deref(),
            model_id: trace
                .served_model
                .as_deref()
                .or(trace.actual_model.as_deref())
                .or(trace.model.as_deref()),
        },
    );
    if let Some(reported) = dmeta
        .reported_cost_usd
        .filter(|c| c.is_finite() && *c >= 0.0)
    {
        if dmeta.billing_mode == BillingMode::Payg {
            cost.billed_usd = reported;
            if cost.list_usd <= 0.0 {
                cost.list_usd = reported;
            }
            cost.has_pricing = true;
            if cost.pricing_source.is_none() {
                cost.pricing_source = Some("upstream".to_string());
            }
        } else if dmeta.billing_mode != BillingMode::Local && cost.list_usd <= 0.0 {
            cost.list_usd = reported;
            cost.has_pricing = true;
            if cost.pricing_source.is_none() {
                cost.pricing_source = Some("upstream".to_string());
            }
        }
    }
    cost
}

async fn resolve_completion_pricing(s: &Shared, trace: &RequestTrace, dmeta: &mut DispatchMeta) {
    if dmeta.pricing.is_some() {
        return;
    }
    let candidates: Vec<&str> = [
        trace.served_model.as_deref(),
        trace.actual_model.as_deref(),
        trace.model.as_deref(),
    ]
    .into_iter()
    .flatten()
    .collect();
    let provider_id = dmeta
        .provider_id
        .as_deref()
        .or(dmeta.target_id.as_deref())
        .unwrap_or("");
    let cfg = s.config();
    dmeta.pricing = crate::gateway::routing::resolve_request_pricing(
        s,
        &cfg,
        dmeta.provider_plugin.as_deref().unwrap_or(""),
        provider_id,
        &candidates,
        None,
    )
    .await;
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
    let cost = compute_inference_cost(trace, dmeta);
    let attribution = json!({
        "purpose": dmeta.purpose.as_str(),
        "purpose_tag": dmeta.purpose_tag,
        "agent_id": trace.agent,
        "parent_agent": dmeta.parent_agent,
        "subagent": dmeta.subagent,
        "key_id": trace.key_id,
        "key_label": dmeta.key_label,
        "session_id": dmeta.session_id,
        "route_name": dmeta.route_name,
        "route_kind": dmeta.route_kind,
        "provider": provider,
        "provider_plugin": dmeta.provider_plugin,
        "pool": dmeta.pool,
        "billing_mode": dmeta.billing_mode.as_str(),
        "model": trace.model,
        "actual_model": trace.actual_model,
        "served_model": trace.served_model,
        "has_images": dmeta.has_images,
        "is_compact": dmeta.is_compact,
        "surface": "inference",
        "target_type": dmeta.target_type,
        "zone": dmeta.zone,
    });
    let mut m = serde_json::Map::new();
    m.insert("request_id".into(), json!(trace.request_id));
    m.insert("instance_id".into(), json!(trace.instance_id));
    m.insert("started_at_ms".into(), json!(trace.started_at_ms));
    m.insert("surface".into(), json!("inference"));
    m.insert("purpose".into(), json!(dmeta.purpose.as_str()));
    m.insert("purpose_tag".into(), json!(dmeta.purpose_tag));
    m.insert("agent_id".into(), json!(trace.agent));
    m.insert("parent_agent".into(), json!(dmeta.parent_agent));
    m.insert("subagent".into(), json!(dmeta.subagent));
    m.insert("key_id".into(), json!(trace.key_id));
    m.insert("key_label".into(), json!(dmeta.key_label));
    m.insert("session_id".into(), json!(dmeta.session_id));
    m.insert("route_name".into(), json!(dmeta.route_name));
    m.insert("route_kind".into(), json!(dmeta.route_kind));
    m.insert("model".into(), json!(trace.model));
    m.insert("actual_model".into(), json!(trace.actual_model));
    m.insert("served_model".into(), json!(trace.served_model));
    m.insert("provider".into(), json!(provider));
    m.insert("provider_plugin".into(), json!(dmeta.provider_plugin));
    m.insert("pool".into(), json!(dmeta.pool));
    m.insert("billing_mode".into(), json!(dmeta.billing_mode.as_str()));
    m.insert("has_images".into(), json!(dmeta.has_images));
    m.insert("is_compact".into(), json!(dmeta.is_compact));
    m.insert("inbound_protocol".into(), json!(inbound_protocol));
    m.insert(
        "upstream_protocol".into(),
        json!(
            dmeta
                .upstream_protocol
                .as_deref()
                .unwrap_or(inbound_protocol)
        ),
    );
    m.insert("translated".into(), json!(dmeta.translated));
    m.insert("target_type".into(), json!(dmeta.target_type));
    m.insert("target_id".into(), json!(dmeta.target_id));
    m.insert("zone".into(), json!(dmeta.zone));
    m.insert(
        "cross_zone_fallback".into(),
        json!(dmeta.cross_zone_fallback),
    );
    m.insert("status".into(), json!(status));
    m.insert("ttft_ms".into(), json!(trace.ttft_ms));
    m.insert("first_text_ms".into(), json!(dmeta.first_text_ms));
    m.insert("generation_ms".into(), json!(dmeta.generation_ms));
    m.insert("latency_ms".into(), json!(trace.total_ms));
    m.insert(
        "usage".into(),
        json!({
            "input_tokens": trace.input_tokens,
            "output_tokens": trace.output_tokens,
            "reasoning_tokens": trace.reasoning_tokens,
            "cache_read_tokens": trace.cache_read_tokens,
            "cache_write_tokens": trace.cache_write_tokens,
            "cache_write_1h_tokens": dmeta.cache_write_1h_tokens,
        }),
    );
    m.insert("cost".into(), json!(cost));
    m.insert("cost_usd".into(), json!(cost.billed_usd));
    m.insert("attribution".into(), attribution);
    m.insert("asked_effort".into(), json!(dmeta.asked_effort));
    m.insert("reasoning_effort".into(), json!(trace.reasoning_effort));
    m.insert("reasoning_observed".into(), json!(trace.reasoning_observed));
    m.insert("service_tier".into(), json!(dmeta.service_tier));
    m.insert("stop_reason".into(), json!(trace.stop_reason));
    m.insert("error_summary".into(), json!(trace.error_summary));
    m.insert(
        "web_search_requests".into(),
        json!(trace.web_search_requests),
    );
    m.insert("web_search_mode".into(), json!(trace.web_search_mode));
    m.insert("tools_offered".into(), json!(trace.tools_offered));
    m.insert("tool_calls".into(), json!(trace.tool_calls));
    m.insert("hops".into(), json!(trace.hops));
    m.insert("via".into(), json!(trace.via));
    m.insert("decision".into(), json!(trace.decision));
    m.insert("pricing".into(), json!(dmeta.pricing));
    m.insert("context_window".into(), json!(dmeta.context_window));
    m.insert("context_breakdown".into(), json!(dmeta.context_breakdown));
    m.insert("preview_sections".into(), json!(dmeta.preview_sections));
    m.insert("middleware_trace".into(), json!(middleware_trace));
    if !ok {
        let code = if status == 499 {
            "client_canceled".to_string()
        } else {
            format!("http_{status}")
        };
        m.insert("error_code".into(), Value::String(code));
        m.insert("stage".into(), Value::String(dmeta.target_type.to_string()));
    }
    Value::Object(m)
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

pub(in crate::gateway::inference) async fn wrap_telemetry_body(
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
    .await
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

async fn finalize_telemetry_completion(
    s: &Arc<Shared>,
    status: u16,
    stream_err_code: Option<String>,
    client_dropped: bool,
    tracker: StreamTelemetryTracker,
    completion: StreamCompletionContext,
    #[cfg(test)] test_event_tx: Option<tokio::sync::oneshot::Sender<(&'static str, Value)>>,
) {
    let stream_err = stream_err_code.is_some();
    let StreamCompletionContext {
        guard,
        mut trace,
        mut dmeta,
        middleware_trace,
        extra_secrets,
        inbound_protocol,
        ..
    } = completion;
    if let Some(code_str) = stream_err_code.as_deref()
        && let Some((candidate, outcome_session)) = dmeta.stream_failure_outcome.take()
    {
        crate::gateway::inference::route_resolve::report_outcome(
            s,
            &candidate,
            &outcome_session,
            crate::gateway::inference::route_resolve::OutcomeArgs {
                ok: false,
                detail: "stream_interrupted",
                status: None,
                error_code: Some(code_str),
                affinity_break: true,
                failover_rebind: false,
                clear_affinity: true,
            },
        )
        .await;
    }
    let cancel_detail = cancel_stage_detail(&tracker);
    let final_tel = tracker.finish();
    dmeta.first_text_ms = final_tel.first_text_ms;
    dmeta.generation_ms = final_tel.generation_ms;
    dmeta.cache_write_1h_tokens = final_tel.cache_write_1h_tokens;
    dmeta.reported_cost_usd = final_tel.reported_cost_usd;
    apply_telemetry_to_trace(&mut trace, final_tel);
    if let Some(billing) = dmeta
        .billing_usage_override
        .as_ref()
        .and_then(|slot| slot.lock().unwrap_or_else(PoisonError::into_inner).clone())
    {
        if billing.rounds > 1 || trace.input_tokens.is_none() {
            if billing.input_tokens > 0 {
                trace.input_tokens = Some(billing.input_tokens);
            }
            if billing.output_tokens > 0 {
                trace.output_tokens = Some(billing.output_tokens);
            }
            if billing.cache_read_tokens > 0 {
                trace.cache_read_tokens = Some(billing.cache_read_tokens);
            }
            if billing.cache_write_tokens > 0 {
                trace.cache_write_tokens = Some(billing.cache_write_tokens);
            }
            if billing.cache_write_1h_tokens > 0 {
                dmeta.cache_write_1h_tokens = Some(billing.cache_write_1h_tokens);
            }
            if billing.reasoning_tokens > 0 {
                trace.reasoning_tokens = Some(billing.reasoning_tokens);
            }
        }
        if billing.web_search_requests > 0 {
            trace.web_search_requests = Some(
                trace
                    .web_search_requests
                    .map_or(billing.web_search_requests, |p| {
                        p.max(billing.web_search_requests)
                    }),
            );
        }
    }
    if trace.web_search_requests.unwrap_or(0) > 0
        && matches!(dmeta.purpose, UsagePurpose::Chat | UsagePurpose::ToolUse)
    {
        dmeta.purpose = UsagePurpose::WebSearch;
    } else if (!trace.tool_calls.is_empty()
        || matches!(
            trace.stop_reason.as_deref(),
            Some("tool_use" | "tool_calls")
        ))
        && dmeta.purpose == UsagePurpose::Chat
    {
        dmeta.purpose = UsagePurpose::ToolUse;
    }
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
    let need_event = s.pipeline.has_observer_for(ev_type) || {
        #[cfg(test)]
        {
            test_event_tx.is_some()
        }
        #[cfg(not(test))]
        {
            false
        }
    };
    if !need_event {
        return;
    }
    resolve_completion_pricing(s, &trace, &mut dmeta).await;
    let cost = compute_inference_cost(&trace, &dmeta);
    trace.purpose = Some(dmeta.purpose);
    trace.purpose_tag = dmeta.purpose_tag.clone();
    trace.billing_mode = Some(dmeta.billing_mode);
    trace.route_name = dmeta.route_name.clone();
    trace.provider = dmeta
        .provider_id
        .clone()
        .or_else(|| dmeta.target_id.clone());
    trace.key_label = dmeta.key_label.clone();
    trace.cache_write_1h_tokens = dmeta.cache_write_1h_tokens;
    trace.cache_saved_usd = cost.cache_saved_usd;
    trace.billed_cost_usd = cost.billed_usd;
    trace.list_cost_usd = cost.list_usd;
    trace.has_pricing = Some(cost.has_pricing);
    trace.first_text_ms = dmeta.first_text_ms;
    trace.generation_ms = dmeta.generation_ms;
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

async fn wrap_telemetry_body_inner(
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
            None,
            false,
            tracker,
            completion,
            #[cfg(test)]
            test_event_tx,
        )
        .await;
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
        let mut stream_err_code: Option<String> = None;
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
                        TryNextChunk::Item(Err(e)) => {
                            stream_err_code = Some(e.code.as_wit().to_string());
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
                    stream_err_code = Some(e.code.as_wit().to_string());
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
            stream_err_code,
            client_dropped,
            tracker,
            completion,
            #[cfg(test)]
            test_event_tx,
        )
        .await;
    });
    resp.body = observed_body;
    resp
}

#[cfg(test)]
mod tests;
