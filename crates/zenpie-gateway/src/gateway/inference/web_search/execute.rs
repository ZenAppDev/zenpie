//! 有界多轮 WebSearch 模拟主循环（宿主侧仅做调度与并发搜索执行，协议编解码全权委托 `Slot::Protocol`）。

use std::sync::Arc;

use axum::body::Bytes;
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode};
use futures_util::future::join_all;
use serde_json::{Value, json};
use zenpie_host::bus::{CallContext, PluginError};
use zenpie_host::wasm::{Body, CallOutput, WasmPlugin, unwrap_result};

use super::{
    InboundWebSearchInfo, MAX_EMULATED_ROUNDS, SearchHit, mint_synthetic_search_id, parse_str_list,
    run_mcp_web_search,
};
use crate::gateway::Shared;
use crate::gateway::pipeline::{DROP_RESPONSE_HEADERS, PipelineResponse};
use crate::gateway::protocol::InboundProtocol;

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
    pub(in crate::gateway::inference) stream: bool,
    pub(in crate::gateway::inference) has_next: bool,
    pub(in crate::gateway::inference) standin_tool_name: String,
    pub(in crate::gateway::inference) inbound_ws: InboundWebSearchInfo,
    pub(in crate::gateway::inference) round0_req_json: Value,
}

#[derive(Debug, Clone, Default)]
struct RoundUsage {
    input_tokens: u64,
    output_tokens: u64,
    cache_read_tokens: u64,
    cache_write_tokens: u64,
    reasoning_tokens: u64,
    web_search_requests: u32,
}

impl RoundUsage {
    fn accumulate_from_json(&mut self, v: &Value) {
        self.input_tokens = self
            .input_tokens
            .saturating_add(v.get("input_tokens").and_then(Value::as_u64).unwrap_or(0));
        self.output_tokens = self
            .output_tokens
            .saturating_add(v.get("output_tokens").and_then(Value::as_u64).unwrap_or(0));
        self.cache_read_tokens = self.cache_read_tokens.saturating_add(
            v.get("cache_read_tokens")
                .and_then(Value::as_u64)
                .unwrap_or(0),
        );
        self.cache_write_tokens = self.cache_write_tokens.saturating_add(
            v.get("cache_write_tokens")
                .and_then(Value::as_u64)
                .unwrap_or(0),
        );
        self.reasoning_tokens = self.reasoning_tokens.saturating_add(
            v.get("reasoning_tokens")
                .and_then(Value::as_u64)
                .unwrap_or(0),
        );
        self.web_search_requests = self.web_search_requests.saturating_add(
            v.get("web_search_requests")
                .and_then(Value::as_u64)
                .unwrap_or(0) as u32,
        );
    }

    fn to_json(&self) -> Value {
        json!({
            "input_tokens": self.input_tokens,
            "output_tokens": self.output_tokens,
            "cache_read_tokens": self.cache_read_tokens,
            "cache_write_tokens": self.cache_write_tokens,
            "reasoning_tokens": self.reasoning_tokens,
            "web_search_requests": self.web_search_requests,
        })
    }
}

fn decode_wire_headers_filtered(headers: &[Value]) -> HeaderMap {
    use base64::Engine as _;
    let mut out = HeaderMap::new();
    for h in headers {
        let (Some(name), Some(val)) = (
            h.get("name").and_then(Value::as_str),
            h.get("value").and_then(Value::as_str),
        ) else {
            continue;
        };
        if DROP_RESPONSE_HEADERS
            .iter()
            .any(|d| d.eq_ignore_ascii_case(name))
        {
            continue;
        }
        let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(val) else {
            continue;
        };
        if let (Ok(n), Ok(v)) = (
            HeaderName::from_bytes(name.as_bytes()),
            HeaderValue::from_bytes(&bytes),
        ) {
            out.append(n, v);
        }
    }
    out
}

async fn call_provider_round(
    params: &EmulateParams,
    req_json: &Value,
) -> Result<(u16, Vec<Value>, Body, CallOutput), EmulateDispatchError> {
    let bytes = serde_json::to_vec(req_json).unwrap_or_default();
    let provider = params.provider.clone();
    let pool = params.pool.clone();
    let path = params.upstream_path.clone();
    let headers = params.headers_json.clone();
    let out = params
        .plugin
        .call_with_bodies(
            &params.ctx,
            "provider",
            "call",
            vec![Body::from_bytes(bytes)],
            move |h| {
                serde_json::to_vec(&json!({
                    "provider-id": provider,
                    "cred": {"pool": pool},
                    "req": {"method": "POST", "url": path, "headers": headers, "body": h[0], "timeout-ms": 600_000},
                }))
                .unwrap_or_default()
            },
        )
        .await
        .map_err(|e| {
            let detail = e.to_string();
            EmulateDispatchError::Plugin(e.into_plugin_error(), detail)
        })?;
    let resp = unwrap_result(out.value.clone().unwrap_or(Value::Null)).map_err(|e| {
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
    let header_bytes = serde_json::to_vec(header_json).unwrap_or_default();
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
    let val: Value = serde_json::from_slice(&out_bytes).ok()?;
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
    let body = Bytes::from(serde_json::to_vec(&payload).unwrap_or_default());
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
    let val: Value = serde_json::from_slice(&out_bytes).ok()?;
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
                body: Bytes::from(serde_json::to_vec(&payload).unwrap_or_default()),
            },
        )
        .await
        .ok()??;
    serde_json::from_slice::<Value>(&out.body).ok()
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
            Bytes::from(serde_json::to_vec(&payload).unwrap_or_default()),
        )
        .await
        .ok()??;
    serde_json::from_slice::<Value>(&out_bytes).ok()
}

async fn run_standin_searches(
    params: &EmulateParams,
    standin_calls: &[Value],
) -> Vec<(String, String, Result<Vec<SearchHit>, String>)> {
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
            let args: Value = serde_json::from_str(args_raw).unwrap_or_else(|_| json!({}));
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
            let agent = params.effective_agent.clone();
            async move {
                let res = if query.is_empty() {
                    Err("empty search query".to_string())
                } else {
                    run_mcp_web_search(&shared, agent.as_deref(), &query, count, &allowed, &blocked)
                        .await
                };
                (call_id, query, res)
            }
        })
        .collect();
    join_all(futs).await
}

/// Execute bounded multi-turn WebSearch emulation backed by `Slot::Tools` / `Slot::Mcp`
/// (`web_search`) and protocol-specific codecs hosted in `Slot::Protocol` (`core/protocol-bridge`).
pub(in crate::gateway::inference) async fn execute_emulated_web_search(
    params: EmulateParams,
) -> Result<PipelineResponse, EmulateDispatchError> {
    let (status0, headers0, body0, hold0) =
        call_provider_round(&params, &params.round0_req_json).await?;
    if (status0 == 429 || status0 == 401 || status0 == 403 || status0 >= 500) && params.has_next {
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
            let mut emitter_state: Option<Value> = None;
            let mut total_usage = RoundUsage::default();
            let mut req_json = params.round0_req_json.clone();
            let mut cur_body = body0;
            let mut _cur_hold = hold0;
            let mut searches_done = 0usize;
            let mut last_finish = String::from("stop");
            let mut has_client_tools = false;

            for round in 0..=max_rounds {
                let raw = cur_body.collect().await.unwrap_or_default();
                let Some(step) =
                    plugin_parse_emit_round(&params, emitter_state.as_ref(), &raw).await
                else {
                    break;
                };
                emitter_state = Some(step.state);
                if let Some(u) = step.parsed.get("usage") {
                    total_usage.accumulate_from_json(u);
                }
                if let Some(fr) = step
                    .parsed
                    .get("finish_reason")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    last_finish = fr.to_string();
                }
                for f in step.frames {
                    if tx.send(Ok(f.into())).await.is_err() {
                        return;
                    }
                }

                let client_calls = step
                    .parsed
                    .get("client_calls")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                if !client_calls.is_empty() {
                    has_client_tools = true;
                    if let Some(st) = emitter_state.as_ref()
                        && let Some((tool_frames, _, next_st)) =
                            plugin_emit_searches(&params, st, Some(&client_calls), None).await
                    {
                        emitter_state = Some(next_st);
                        for f in tool_frames {
                            if tx.send(Ok(f.into())).await.is_err() {
                                return;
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
                if standin_calls.is_empty() {
                    break;
                }

                let limit_hit = round >= max_rounds || searches_done >= max_rounds;
                let mut tool_results: Vec<(String, String, bool)> = Vec::new();
                let mut remove_standin = limit_hit;
                if limit_hit {
                    for tc in &standin_calls {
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
                } else {
                    let outcomes = run_standin_searches(&params, &standin_calls).await;
                    let mut search_items = Vec::with_capacity(outcomes.len());
                    let mut meta_list = Vec::with_capacity(outcomes.len());
                    for (call_id, query, outcome) in outcomes {
                        searches_done += 1;
                        total_usage.web_search_requests =
                            total_usage.web_search_requests.saturating_add(1);
                        let sid = mint_synthetic_search_id();
                        match outcome {
                            Ok(hits) => {
                                search_items.push(json!({
                                    "id": sid,
                                    "query": query,
                                    "hits": hits.iter().map(SearchHit::to_json).collect::<Vec<_>>(),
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
                    if let Some(st) = emitter_state.as_ref()
                        && let Some((search_frames, formatted_list, next_st)) =
                            plugin_emit_searches(&params, st, None, Some(&search_items)).await
                    {
                        emitter_state = Some(next_st);
                        for f in search_frames {
                            if tx.send(Ok(f.into())).await.is_err() {
                                return;
                            }
                        }
                        for ((call_id, is_err), formatted) in
                            meta_list.into_iter().zip(formatted_list)
                        {
                            tool_results.push((call_id, formatted, is_err));
                        }
                    } else {
                        break;
                    }
                    if searches_done >= max_rounds {
                        remove_standin = true;
                    }
                }

                let Some(next_req) = plugin_append_round(
                    &params,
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
                match call_provider_round(&params, &req_json).await {
                    Ok((st, _, next_body, next_hold)) if st < 400 => {
                        cur_body = next_body;
                        _cur_hold = next_hold;
                    }
                    _ => break,
                }
            }

            if let Some(st) = emitter_state.as_ref()
                && let Some(fin) = plugin_finish(
                    &params,
                    st,
                    true,
                    has_client_tools,
                    &last_finish,
                    &total_usage,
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

    // Non-streaming multi-turn emulation
    let mut emitter_state: Option<Value> = None;
    let mut total_usage = RoundUsage::default();
    let mut req_json = params.round0_req_json.clone();
    let mut cur_body = body0;
    let mut _cur_hold = hold0;
    let mut searches_done = 0usize;
    let mut last_finish = String::from("stop");
    let mut has_client_tools = false;

    for round in 0..=max_rounds {
        let raw = cur_body.collect().await.unwrap_or_default();
        let Some(step) = plugin_parse_emit_round(&params, emitter_state.as_ref(), &raw).await
        else {
            break;
        };
        emitter_state = Some(step.state);
        if let Some(u) = step.parsed.get("usage") {
            total_usage.accumulate_from_json(u);
        }
        if let Some(fr) = step
            .parsed
            .get("finish_reason")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            last_finish = fr.to_string();
        }
        let client_calls = step
            .parsed
            .get("client_calls")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if !client_calls.is_empty() {
            has_client_tools = true;
            if let Some(st) = emitter_state.as_ref()
                && let Some((_, _, next_st)) =
                    plugin_emit_searches(&params, st, Some(&client_calls), None).await
            {
                emitter_state = Some(next_st);
            }
            break;
        }
        let standin_calls = step
            .parsed
            .get("standin_calls")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if standin_calls.is_empty() {
            break;
        }
        let limit_hit = round >= max_rounds || searches_done >= max_rounds;
        let mut tool_results: Vec<(String, String, bool)> = Vec::new();
        let mut remove_standin = limit_hit;
        if limit_hit {
            for tc in &standin_calls {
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
        } else {
            let outcomes = run_standin_searches(&params, &standin_calls).await;
            let mut search_items = Vec::with_capacity(outcomes.len());
            let mut meta_list = Vec::with_capacity(outcomes.len());
            for (call_id, query, outcome) in outcomes {
                searches_done += 1;
                total_usage.web_search_requests = total_usage.web_search_requests.saturating_add(1);
                let sid = mint_synthetic_search_id();
                match outcome {
                    Ok(hits) => {
                        search_items.push(json!({
                            "id": sid,
                            "query": query,
                            "hits": hits.iter().map(SearchHit::to_json).collect::<Vec<_>>(),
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
            if let Some(st) = emitter_state.as_ref()
                && let Some((_, formatted_list, next_st)) =
                    plugin_emit_searches(&params, st, None, Some(&search_items)).await
            {
                emitter_state = Some(next_st);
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
        let Some(next_req) = plugin_append_round(
            &params,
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
        match call_provider_round(&params, &req_json).await {
            Ok((st, _, next_body, next_hold)) if st < 400 => {
                cur_body = next_body;
                _cur_hold = next_hold;
            }
            _ => break,
        }
    }

    let json_body = if let Some(st) = emitter_state.as_ref()
        && let Some(fin) = plugin_finish(
            &params,
            st,
            false,
            has_client_tools,
            &last_finish,
            &total_usage,
        )
        .await
    {
        fin.get("body").cloned().unwrap_or(Value::Null)
    } else {
        json!({})
    };
    let bytes = serde_json::to_vec(&json_body).unwrap_or_default();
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
