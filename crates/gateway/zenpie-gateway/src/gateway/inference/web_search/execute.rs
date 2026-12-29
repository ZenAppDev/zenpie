use std::sync::Arc;

use axum::body::Bytes;
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode};
use futures_util::future::join_all;
use zenpie_host::bus::{CallContext, PluginError};
use zenpie_host::wasm::{Body, CallOutput, WasmPlugin, unwrap_result};
use zenpie_x::json::{Value, json};

use super::{
    InboundWebSearchInfo, MAX_EMULATED_ROUNDS, SearchCallMeta, mint_synthetic_search_id,
    parse_str_list, run_mcp_web_search,
};
use crate::gateway::Shared;
use crate::gateway::inference::dispatch::{BillingUsageOverride, BillingUsageSlot};
use crate::gateway::inference::telemetry::{ServedModelSlot, extract_served_model_from_bytes};
use crate::gateway::pipeline::{DROP_RESPONSE_HEADERS, PipelineResponse};
use crate::gateway::protocol::{InboundProtocol, TelemetrySpec};

pub(in crate::gateway::inference) enum EmulateDispatchError {
    RetryStatus(u16),
    Plugin(PluginError, String),
}

pub(in crate::gateway::inference) struct EmulateParams {
    pub(in crate::gateway::inference) shared: Arc<Shared>,
    pub(in crate::gateway::inference) plugin: Arc<WasmPlugin>,
    pub(in crate::gateway::inference) ctx: CallContext,
    pub(in crate::gateway::inference) provider: String,
    pub(in crate::gateway::inference) pool: String,
    pub(in crate::gateway::inference) upstream_path: String,
    pub(in crate::gateway::inference) headers_json: Vec<Value>,
    pub(in crate::gateway::inference) inbound_protocol: InboundProtocol,
    pub(in crate::gateway::inference) target_protocol: String,
    pub(in crate::gateway::inference) inbound_model: String,
    pub(in crate::gateway::inference) request_id: String,
    pub(in crate::gateway::inference) effective_agent: Option<String>,
    pub(in crate::gateway::inference) caller_key_id: Option<String>,
    pub(in crate::gateway::inference) stream: bool,
    pub(in crate::gateway::inference) has_next: bool,
    pub(in crate::gateway::inference) standin_tool_name: String,
    pub(in crate::gateway::inference) inbound_ws: InboundWebSearchInfo,
    pub(in crate::gateway::inference) round0_req_json: Value,
    pub(in crate::gateway::inference) target_telemetry_spec: Option<Arc<TelemetrySpec>>,
    pub(in crate::gateway::inference) upstream_served_model: ServedModelSlot,
    pub(in crate::gateway::inference) billing_usage: BillingUsageSlot,
    pub(in crate::gateway::inference) req_t0: std::time::Instant,
    pub(in crate::gateway::inference) budget: std::time::Duration,
}

impl EmulateParams {
    fn remaining_timeout_ms(&self) -> u64 {
        self.budget
            .saturating_sub(self.req_t0.elapsed())
            .max(std::time::Duration::from_secs(1))
            .as_millis() as u64
    }
}

#[derive(Debug, Clone, Default)]
struct RoundUsage {
    input_tokens: u64,
    output_tokens: u64,
    cache_read_tokens: u64,
    cache_write_tokens: u64,
    cache_write_1h_tokens: u64,
    reasoning_tokens: u64,
    web_search_requests: u32,
}

impl RoundUsage {
    fn from_json(v: &Value) -> Self {
        let cw_1h = v
            .get("cache_write_1h_tokens")
            .or_else(|| v.pointer("/cache_creation/ephemeral_1h_input_tokens"))
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let cw = v
            .get("cache_write_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0)
            .max(cw_1h);
        Self {
            input_tokens: v.get("input_tokens").and_then(Value::as_u64).unwrap_or(0),
            output_tokens: v.get("output_tokens").and_then(Value::as_u64).unwrap_or(0),
            cache_read_tokens: v
                .get("cache_read_tokens")
                .and_then(Value::as_u64)
                .unwrap_or(0),
            cache_write_tokens: cw,
            cache_write_1h_tokens: cw_1h,
            reasoning_tokens: v
                .get("reasoning_tokens")
                .and_then(Value::as_u64)
                .unwrap_or(0),
            web_search_requests: v
                .get("web_search_requests")
                .and_then(Value::as_u64)
                .unwrap_or(0) as u32,
        }
    }

    fn is_nonzero(&self) -> bool {
        self.input_tokens > 0
            || self.output_tokens > 0
            || self.cache_read_tokens > 0
            || self.cache_write_tokens > 0
            || self.reasoning_tokens > 0
    }

    fn accumulate(&mut self, other: &Self) {
        self.input_tokens = self.input_tokens.saturating_add(other.input_tokens);
        self.output_tokens = self.output_tokens.saturating_add(other.output_tokens);
        self.cache_read_tokens = self
            .cache_read_tokens
            .saturating_add(other.cache_read_tokens);
        self.cache_write_tokens = self
            .cache_write_tokens
            .saturating_add(other.cache_write_tokens);
        self.cache_write_1h_tokens = self
            .cache_write_1h_tokens
            .saturating_add(other.cache_write_1h_tokens);
        self.reasoning_tokens = self.reasoning_tokens.saturating_add(other.reasoning_tokens);
        self.web_search_requests = self
            .web_search_requests
            .saturating_add(other.web_search_requests);
    }

    fn to_json(&self) -> Value {
        json!({
            "input_tokens": self.input_tokens,
            "output_tokens": self.output_tokens,
            "cache_read_tokens": self.cache_read_tokens,
            "cache_write_tokens": self.cache_write_tokens,
            "cache_write_1h_tokens": self.cache_write_1h_tokens,
            "reasoning_tokens": self.reasoning_tokens,
            "web_search_requests": self.web_search_requests,
        })
    }

    fn to_billing_override(&self, rounds: u32) -> BillingUsageOverride {
        BillingUsageOverride {
            input_tokens: self.input_tokens,
            output_tokens: self.output_tokens,
            cache_read_tokens: self.cache_read_tokens,
            cache_write_tokens: self.cache_write_tokens,
            cache_write_1h_tokens: self.cache_write_1h_tokens,
            reasoning_tokens: self.reasoning_tokens,
            web_search_requests: self.web_search_requests,
            rounds,
        }
    }
}

fn decode_wire_headers_filtered(headers: &[Value]) -> HeaderMap {
    crate::gateway::pipeline::decode_wire_headers_filtered(
        Some(&Value::Array(headers.to_vec())),
        DROP_RESPONSE_HEADERS,
    )
}

async fn call_provider_round(
    params: &EmulateParams,
    req_json: &Value,
) -> Result<(u16, Vec<Value>, Body, CallOutput), EmulateDispatchError> {
    let bytes = zenpie_x::json::to_vec(req_json).unwrap_or_default();
    let provider = params.provider.clone();
    let pool = params.pool.clone();
    let path = params.upstream_path.clone();
    let headers = params.headers_json.clone();
    let timeout_ms = params.remaining_timeout_ms();
    let mut out = params
        .plugin
        .call_with_bodies(
            &params.ctx,
            "provider",
            "call",
            vec![Body::from_bytes(bytes)],
            move |h| {
                zenpie_x::json::to_vec(&json!({
                    "provider-id": provider,
                    "cred": {"pool": pool},
                    "req": {"method": "POST", "url": path, "headers": headers, "body": h[0], "timeout-ms": timeout_ms},
                }))
                .unwrap_or_default()
            },
        )
        .await
        .map_err(|e| {
            let detail = e.to_string();
            EmulateDispatchError::Plugin(e.into_plugin_error(), detail)
        })?;
    let resp = unwrap_result(out.value.take().unwrap_or(Value::Null)).map_err(|e| {
        let detail = e.code.as_wit().to_string();
        EmulateDispatchError::Plugin(e, detail)
    })?;
    let status = resp.get("status").and_then(Value::as_u64).unwrap_or(502) as u16;
    let handle = resp.get("body").and_then(Value::as_u64).unwrap_or(0) as u32;
    let body = out.take_body(handle).unwrap_or_else(Body::empty);
    let headers_wire = resp
        .get("headers")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    Ok((status, headers_wire, body, out))
}

fn pack_round_step_input(header_json: &Value, raw_upstream: &[u8]) -> Bytes {
    let header_bytes = zenpie_x::json::to_vec(header_json).unwrap_or_default();
    let len = header_bytes.len() as u32;
    let mut out = Vec::with_capacity(4 + header_bytes.len() + raw_upstream.len());
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(&header_bytes);
    out.extend_from_slice(raw_upstream);
    Bytes::from(out)
}

fn json_string_array(v: Option<&Value>) -> Vec<String> {
    v.and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

struct RoundStepOutput {
    parsed: Value,
    frames: Vec<String>,
    state: Value,
}

async fn plugin_parse_emit_round(
    params: &EmulateParams,
    emitter_state: Option<&Value>,
    raw_upstream: &[u8],
) -> Option<RoundStepOutput> {
    let header = json!({
        "target_protocol": params.target_protocol,
        "standin_tool_name": params.standin_tool_name,
        "inbound_protocol": params.inbound_protocol.as_str(),
        "inbound_model": params.inbound_model,
        "request_id": params.request_id,
        "state": emitter_state,
    });
    let packed = pack_round_step_input(&header, raw_upstream);
    let out_bytes = params
        .shared
        .protocol
        .call_response_control_op(
            &params.shared,
            &params.ctx,
            "ws-parse-emit-round",
            json!({"schema_version": 1}),
            packed,
        )
        .await
        .ok()??;
    let val: Value = zenpie_x::json::from_slice(&out_bytes).ok()?;
    Some(RoundStepOutput {
        parsed: val.get("parsed").cloned().unwrap_or(Value::Null),
        frames: json_string_array(val.get("frames")),
        state: val.get("state").cloned().unwrap_or(Value::Null),
    })
}

async fn plugin_emit_searches(
    params: &EmulateParams,
    emitter_state: &Value,
    client_calls: Option<&[Value]>,
    searches: Option<&[Value]>,
) -> Option<(Vec<String>, Vec<String>, Value)> {
    let mut payload = json!({ "state": emitter_state });
    if let Some(calls) = client_calls {
        payload["client_calls"] = Value::Array(calls.to_vec());
    }
    if let Some(s) = searches {
        payload["searches"] = Value::Array(s.to_vec());
    }
    let body = Bytes::from(zenpie_x::json::to_vec(&payload).unwrap_or_default());
    let out_bytes = params
        .shared
        .protocol
        .call_response_control_op(
            &params.shared,
            &params.ctx,
            "ws-emit-searches",
            json!({"schema_version": 1}),
            body,
        )
        .await
        .ok()??;
    let val: Value = zenpie_x::json::from_slice(&out_bytes).ok()?;
    Some((
        json_string_array(val.get("frames")),
        json_string_array(val.get("formatted_results")),
        val.get("state")
            .cloned()
            .unwrap_or_else(|| emitter_state.clone()),
    ))
}

async fn plugin_append_round(
    params: &EmulateParams,
    req_json: &Value,
    parsed: &Value,
    results: &[(String, String, bool)],
    remove_standin: bool,
) -> Option<Value> {
    let results_json: Vec<Value> = results
        .iter()
        .map(|(id, content, is_err)| json!([id, content, is_err]))
        .collect();
    let payload = json!({
        "req": req_json,
        "parsed": parsed,
        "results": results_json,
    });
    let req_ctx = json!({
        "schema_version": 1,
        "target_protocol": params.target_protocol,
        "standin_tool_name": params.standin_tool_name,
        "remove_standin": remove_standin,
    });
    let out = params
        .shared
        .protocol
        .call_request_control_op(
            &params.shared,
            &params.ctx,
            crate::gateway::protocol::ControlRequestInput {
                op: "ws-append-round",
                req_ctx,
                url: &params.upstream_path,
                headers: Vec::new(),
                body: Bytes::from(zenpie_x::json::to_vec(&payload).unwrap_or_default()),
            },
        )
        .await
        .ok()??;
    zenpie_x::json::from_slice::<Value>(&out.body).ok()
}

async fn plugin_finish(
    params: &EmulateParams,
    emitter_state: &Value,
    stream: bool,
    has_client_tools: bool,
    finish_reason: &str,
    usage: &RoundUsage,
) -> Option<Value> {
    let payload = json!({
        "state": emitter_state,
        "stream": stream,
        "has_client_tools": has_client_tools,
        "finish_reason": finish_reason,
        "usage": usage.to_json(),
    });
    let out_bytes = params
        .shared
        .protocol
        .call_response_control_op(
            &params.shared,
            &params.ctx,
            "ws-finish",
            json!({"schema_version": 1}),
            Bytes::from(zenpie_x::json::to_vec(&payload).unwrap_or_default()),
        )
        .await
        .ok()??;
    zenpie_x::json::from_slice::<Value>(&out_bytes).ok()
}

async fn run_standin_searches(
    params: &EmulateParams,
    standin_calls: &[Value],
) -> Vec<(String, String, Result<Value, String>)> {
    let futs: Vec<_> = standin_calls
        .iter()
        .map(|tc| {
            let call_id = tc
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let args_raw = tc
                .get("args_raw")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let args: Value = zenpie_x::json::from_str(args_raw).unwrap_or_else(|_| json!({}));
            let query = args
                .get("query")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .trim()
                .to_string();
            let count = args.get("count").and_then(Value::as_u64);
            let allowed = if !params.inbound_ws.allowed_domains.is_empty() {
                params.inbound_ws.allowed_domains.clone()
            } else {
                parse_str_list(args.get("allowed_domains"))
            };
            let blocked = if !params.inbound_ws.blocked_domains.is_empty() {
                params.inbound_ws.blocked_domains.clone()
            } else {
                parse_str_list(args.get("blocked_domains"))
            };
            let shared = Arc::clone(&params.shared);
            let request_id = params.request_id.clone();
            let agent = params.effective_agent.clone();
            let caller_key_id = params.caller_key_id.clone();
            async move {
                let res = if query.is_empty() {
                    Err("empty search query".to_string())
                } else {
                    let meta = SearchCallMeta {
                        request_id: Some(request_id.as_str()),
                        agent: agent.as_deref(),
                        caller_key_id: caller_key_id.as_deref(),
                    };
                    run_mcp_web_search(&shared, &meta, &query, count, &allowed, &blocked).await
                };
                (call_id, query, res)
            }
        })
        .collect();
    join_all(futs).await
}

pub(in crate::gateway::inference) async fn execute_emulated_web_search(
    params: EmulateParams,
) -> Result<PipelineResponse, EmulateDispatchError> {
    let (status0, headers0, body0, hold0) =
        call_provider_round(&params, &params.round0_req_json).await?;
    if (matches!(status0, 401 | 402 | 403 | 404 | 429) || status0 >= 500) && params.has_next {
        return Err(EmulateDispatchError::RetryStatus(status0));
    }
    if status0 >= 400 {
        return Ok(PipelineResponse {
            status: StatusCode::from_u16(status0).unwrap_or(StatusCode::BAD_GATEWAY),
            headers: decode_wire_headers_filtered(&headers0),
            body: body0,
            hold: vec![hold0],
            leases: Vec::new(),
        });
    }

    let max_rounds = params
        .inbound_ws
        .max_uses
        .unwrap_or(MAX_EMULATED_ROUNDS as u64)
        .clamp(1, MAX_EMULATED_ROUNDS as u64) as usize;

    if params.stream {
        let (tx, body_stream) = Body::channel(zenpie_host::wasm::PIPE_CAPACITY);
        let mut resp_headers = HeaderMap::new();
        resp_headers.insert(
            HeaderName::from_static("content-type"),
            HeaderValue::from_static("text/event-stream; charset=utf-8"),
        );
        resp_headers.insert(
            HeaderName::from_static("cache-control"),
            HeaderValue::from_static("no-cache"),
        );
        tokio::spawn(async move {
            let outcome =
                match run_emulated_rounds(&params, body0, hold0, max_rounds, Some(&tx)).await {
                    Ok(Some(outcome)) => outcome,
                    Ok(None) => return,
                    Err(pe) => {
                        let _ = tx.send(Err(pe)).await;
                        return;
                    }
                };
            outcome.publish_billing(&params.billing_usage);
            let client_usage = outcome.client_reported_usage();
            if let Some(st) = outcome.emitter_state.as_ref()
                && let Some(fin) = plugin_finish(
                    &params,
                    st,
                    true,
                    outcome.has_client_tools,
                    &outcome.last_finish,
                    &client_usage,
                )
                .await
            {
                for f in json_string_array(fin.get("frames")) {
                    let _ = tx.send(Ok(f.into())).await;
                }
            }
        });

        return Ok(PipelineResponse {
            status: StatusCode::OK,
            headers: resp_headers,
            body: body_stream,
            hold: Vec::new(),
            leases: Vec::new(),
        });
    }

    let outcome = match run_emulated_rounds(&params, body0, hold0, max_rounds, None).await {
        Ok(Some(o)) => o,
        Ok(None) => EmulatedLoopOutcome::default(),
        Err(pe) => {
            let detail = pe.message.clone();
            return Err(EmulateDispatchError::Plugin(pe, detail));
        }
    };
    outcome.publish_billing(&params.billing_usage);
    let client_usage = outcome.client_reported_usage();
    let json_body = if let Some(st) = outcome.emitter_state.as_ref()
        && let Some(fin) = plugin_finish(
            &params,
            st,
            false,
            outcome.has_client_tools,
            &outcome.last_finish,
            &client_usage,
        )
        .await
    {
        fin.get("body").cloned().unwrap_or(Value::Null)
    } else {
        json!({})
    };
    let bytes = zenpie_x::json::to_vec(&json_body).unwrap_or_default();
    let mut resp_headers = HeaderMap::new();
    resp_headers.insert(
        HeaderName::from_static("content-type"),
        HeaderValue::from_static("application/json"),
    );
    Ok(PipelineResponse {
        status: StatusCode::OK,
        headers: resp_headers,
        body: Body::from_bytes(bytes),
        hold: Vec::new(),
        leases: Vec::new(),
    })
}

struct EmulatedLoopOutcome {
    emitter_state: Option<Value>,
    total_usage: RoundUsage,
    last_round_usage: RoundUsage,
    rounds: u32,
    last_finish: String,
    has_client_tools: bool,
}

impl Default for EmulatedLoopOutcome {
    fn default() -> Self {
        Self {
            emitter_state: None,
            total_usage: RoundUsage::default(),
            last_round_usage: RoundUsage::default(),
            rounds: 0,
            last_finish: String::from("stop"),
            has_client_tools: false,
        }
    }
}

impl EmulatedLoopOutcome {
    fn client_reported_usage(&self) -> RoundUsage {
        if self.last_round_usage.is_nonzero() {
            RoundUsage {
                input_tokens: self.last_round_usage.input_tokens,
                output_tokens: self.last_round_usage.output_tokens,
                cache_read_tokens: self.last_round_usage.cache_read_tokens,
                cache_write_tokens: self.last_round_usage.cache_write_tokens,
                cache_write_1h_tokens: self.last_round_usage.cache_write_1h_tokens,
                reasoning_tokens: self.last_round_usage.reasoning_tokens,
                web_search_requests: self.total_usage.web_search_requests,
            }
        } else {
            self.total_usage.clone()
        }
    }

    fn publish_billing(&self, slot: &BillingUsageSlot) {
        if self.total_usage.is_nonzero() || self.total_usage.web_search_requests > 0 {
            *slot
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) =
                Some(self.total_usage.to_billing_override(self.rounds));
        }
    }
}

async fn run_emulated_rounds(
    params: &EmulateParams,
    body0: Body,
    hold0: CallOutput,
    max_rounds: usize,
    stream_tx: Option<&tokio::sync::mpsc::Sender<Result<Bytes, PluginError>>>,
) -> Result<Option<EmulatedLoopOutcome>, PluginError> {
    let mut outcome = EmulatedLoopOutcome::default();
    let mut req_json = params.round0_req_json.clone();
    let mut cur_body = body0;
    let mut _cur_hold = hold0;
    let mut searches_done = 0usize;

    const MAX_EMULATED_ROUND_BODY_BYTES: usize = 16 * 1024 * 1024;

    for round in 0..=max_rounds + 1 {
        let raw = match cur_body
            .collect_limited(MAX_EMULATED_ROUND_BODY_BYTES)
            .await
        {
            Ok(bytes) => bytes,
            Err(pe) => {
                outcome.publish_billing(&params.billing_usage);
                return Err(pe);
            }
        };
        if let Some(m) =
            extract_served_model_from_bytes(&raw, params.target_telemetry_spec.as_deref())
        {
            *params
                .upstream_served_model
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(m);
        }
        let Some(step) =
            plugin_parse_emit_round(params, outcome.emitter_state.as_ref(), &raw).await
        else {
            break;
        };
        outcome.emitter_state = Some(step.state);
        outcome.rounds = outcome.rounds.saturating_add(1);
        if let Some(u) = step.parsed.get("usage") {
            let round_u = RoundUsage::from_json(u);
            if round_u.is_nonzero() || round_u.web_search_requests > 0 {
                outcome.total_usage.accumulate(&round_u);
                if round_u.is_nonzero() {
                    outcome.last_round_usage = round_u;
                }
            }
        }
        if let Some(fr) = step
            .parsed
            .get("finish_reason")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            outcome.last_finish = fr.to_string();
        }
        if let Some(tx) = stream_tx {
            for f in step.frames {
                if tx.send(Ok(f.into())).await.is_err() {
                    outcome.publish_billing(&params.billing_usage);
                    return Ok(None);
                }
            }
        }

        let client_calls = step
            .parsed
            .get("client_calls")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if !client_calls.is_empty() {
            outcome.has_client_tools = true;
            if let Some(st) = outcome.emitter_state.as_ref()
                && let Some((tool_frames, _, next_st)) =
                    plugin_emit_searches(params, st, Some(&client_calls), None).await
            {
                outcome.emitter_state = Some(next_st);
                if let Some(tx) = stream_tx {
                    for f in tool_frames {
                        if tx.send(Ok(f.into())).await.is_err() {
                            outcome.publish_billing(&params.billing_usage);
                            return Ok(None);
                        }
                    }
                }
            }
            break;
        }

        let standin_calls = step
            .parsed
            .get("standin_calls")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if standin_calls.is_empty() || round > max_rounds {
            break;
        }

        let remaining = if round >= max_rounds {
            0
        } else {
            max_rounds.saturating_sub(searches_done)
        };
        let (run_calls, denied_calls) = standin_calls.split_at(standin_calls.len().min(remaining));
        let mut tool_results: Vec<(String, String, bool)> = Vec::new();
        let mut remove_standin = !denied_calls.is_empty();
        if !run_calls.is_empty() {
            let outcomes = run_standin_searches(params, run_calls).await;
            let mut search_items = Vec::with_capacity(outcomes.len());
            let mut meta_list = Vec::with_capacity(outcomes.len());
            for (call_id, query, result) in outcomes {
                searches_done += 1;
                outcome.total_usage.web_search_requests =
                    outcome.total_usage.web_search_requests.saturating_add(1);
                let sid = mint_synthetic_search_id();
                match result {
                    Ok(raw_tool_result) => {
                        search_items.push(json!({
                            "id": sid,
                            "query": query,
                            "raw_tool_result": raw_tool_result,
                        }));
                        meta_list.push((call_id, false));
                    }
                    Err(err) => {
                        search_items.push(json!({
                            "id": sid,
                            "query": query,
                            "hits": [],
                            "error_code": "unavailable",
                            "error": err,
                        }));
                        meta_list.push((call_id, true));
                    }
                }
            }
            if let Some(st) = outcome.emitter_state.as_ref()
                && let Some((search_frames, formatted_list, next_st)) =
                    plugin_emit_searches(params, st, None, Some(&search_items)).await
            {
                outcome.emitter_state = Some(next_st);
                if let Some(tx) = stream_tx {
                    for f in search_frames {
                        if tx.send(Ok(f.into())).await.is_err() {
                            outcome.publish_billing(&params.billing_usage);
                            return Ok(None);
                        }
                    }
                }
                for ((call_id, is_err), formatted) in meta_list.into_iter().zip(formatted_list) {
                    tool_results.push((call_id, formatted, is_err));
                }
            } else {
                break;
            }
            if searches_done >= max_rounds {
                remove_standin = true;
            }
        }
        for tc in denied_calls {
            let cid = tc
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            tool_results.push((
                cid,
                "No more searches: answer with what was found.".into(),
                true,
            ));
        }

        let Some(next_req) = plugin_append_round(
            params,
            &req_json,
            &step.parsed,
            &tool_results,
            remove_standin,
        )
        .await
        else {
            break;
        };
        req_json = next_req;
        match call_provider_round(params, &req_json).await {
            Ok((st, _, next_body, next_hold)) if st < 400 => {
                cur_body = next_body;
                _cur_hold = next_hold;
            }
            Ok((st, _, _, _)) => {
                outcome.publish_billing(&params.billing_usage);
                return Err(PluginError::internal(format!(
                    "emulated web search follow-up round returned HTTP {st}"
                )));
            }
            Err(EmulateDispatchError::Plugin(pe, _)) => {
                outcome.publish_billing(&params.billing_usage);
                return Err(pe);
            }
            Err(EmulateDispatchError::RetryStatus(st)) => {
                outcome.publish_billing(&params.billing_usage);
                return Err(PluginError::internal(format!(
                    "emulated web search follow-up round returned HTTP {st}"
                )));
            }
        }
    }

    Ok(Some(outcome))
}
