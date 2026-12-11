//! 有界多轮 WebSearch 模拟主循环（支持流式单信封 SSE 与非流式 JSON）。

use std::sync::Arc;

use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode};
use futures_util::future::join_all;
use serde_json::{Value, json};
use zenpie_host::wasm::Body;

use super::emitter::{EmulateDispatchError, EmulateParams, EmulatedClientEmitter, RoundUsage};
use super::round::{
    append_target_round_exchange, call_provider_round, format_hits_for_model, parse_round_payload,
    run_mcp_web_search,
};
use super::{
    MAX_EMULATED_ROUNDS, mint_synthetic_search_id, parse_str_list, remove_standin_tool_from_target,
};
use crate::gateway::pipeline::{DROP_RESPONSE_HEADERS, PipelineResponse};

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

/// Execute bounded multi-turn WebSearch emulation backed by `Slot::Mcp::call-tool("web_search")`.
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
            let mut emitter = EmulatedClientEmitter::new(
                params.inbound_protocol,
                params.inbound_model.clone(),
                &params.request_id,
            );
            let mut total_usage = RoundUsage::default();
            let mut req_json = params.round0_req_json.clone();
            let mut cur_body = body0;
            let mut _cur_hold = hold0;
            let mut searches_done = 0usize;
            let mut last_finish = String::from("stop");
            let mut has_client_tools = false;

            for round in 0..=max_rounds {
                let raw = cur_body.collect().await.unwrap_or_default();
                let mut frames = Vec::new();
                let parsed = parse_round_payload(
                    &params.target_protocol,
                    &raw,
                    &params.standin_tool_name,
                    &mut emitter,
                    &mut frames,
                );
                total_usage.accumulate(&parsed.usage);
                if !parsed.finish_reason.is_empty() {
                    last_finish = parsed.finish_reason.clone();
                }
                for f in frames {
                    if tx.send(Ok(f.into())).await.is_err() {
                        return;
                    }
                }

                // Mixed-call rule: if the model also emitted client tool calls alongside our
                // hidden search tool, forward client tool calls and stop looping immediately.
                if !parsed.client_calls.is_empty() {
                    has_client_tools = true;
                    let mut tool_frames = Vec::new();
                    emitter.push_client_tool_calls(&parsed.client_calls, &mut tool_frames);
                    for f in tool_frames {
                        if tx.send(Ok(f.into())).await.is_err() {
                            return;
                        }
                    }
                    break;
                }
                if parsed.standin_calls.is_empty() {
                    break;
                }

                // Execute batched stand-in calls in parallel via Slot::Mcp::call-tool("web_search")
                let limit_hit = round >= max_rounds || searches_done >= max_rounds;
                let mut tool_results: Vec<(String, String, bool)> = Vec::new();
                let mut search_frames = Vec::new();
                if limit_hit {
                    for tc in &parsed.standin_calls {
                        tool_results.push((
                            tc.id.clone(),
                            "No more searches: answer with what was found.".into(),
                            true,
                        ));
                    }
                    remove_standin_tool_from_target(
                        &params.target_protocol,
                        &mut req_json,
                        &params.standin_tool_name,
                    );
                } else {
                    let futs: Vec<_> = parsed
                        .standin_calls
                        .iter()
                        .map(|tc| {
                            let args: Value =
                                serde_json::from_str(&tc.args_raw).unwrap_or_else(|_| json!({}));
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
                                    run_mcp_web_search(
                                        &shared,
                                        agent.as_deref(),
                                        &query,
                                        count,
                                        &allowed,
                                        &blocked,
                                    )
                                    .await
                                };
                                (query, res)
                            }
                        })
                        .collect();
                    let outcomes = join_all(futs).await;
                    for (tc, (query, outcome)) in parsed.standin_calls.iter().zip(outcomes) {
                        searches_done += 1;
                        total_usage.web_search_requests =
                            total_usage.web_search_requests.saturating_add(1);
                        let sid = mint_synthetic_search_id();
                        match outcome {
                            Ok(hits) => {
                                let formatted = format_hits_for_model(&hits, None);
                                emitter.push_web_search(sid, query, hits, None, &mut search_frames);
                                tool_results.push((tc.id.clone(), formatted, false));
                            }
                            Err(err) => {
                                let formatted = format_hits_for_model(&[], Some(&err));
                                emitter.push_web_search(
                                    sid,
                                    query,
                                    Vec::new(),
                                    Some("unavailable".into()),
                                    &mut search_frames,
                                );
                                tool_results.push((tc.id.clone(), formatted, true));
                            }
                        }
                    }
                    if searches_done >= max_rounds {
                        remove_standin_tool_from_target(
                            &params.target_protocol,
                            &mut req_json,
                            &params.standin_tool_name,
                        );
                    }
                }
                for f in search_frames {
                    if tx.send(Ok(f.into())).await.is_err() {
                        return;
                    }
                }

                append_target_round_exchange(
                    &params.target_protocol,
                    &mut req_json,
                    &parsed,
                    &tool_results,
                );
                match call_provider_round(&params, &req_json).await {
                    Ok((st, _, next_body, next_hold)) if st < 400 => {
                        cur_body = next_body;
                        _cur_hold = next_hold;
                    }
                    _ => break,
                }
            }

            let mut end_frames = Vec::new();
            emitter.finish_sse(
                has_client_tools,
                &last_finish,
                &total_usage,
                &mut end_frames,
            );
            for f in end_frames {
                let _ = tx.send(Ok(f.into())).await;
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
    let mut emitter = EmulatedClientEmitter::new(
        params.inbound_protocol,
        params.inbound_model.clone(),
        &params.request_id,
    );
    let mut total_usage = RoundUsage::default();
    let mut req_json = params.round0_req_json.clone();
    let mut cur_body = body0;
    let mut _cur_hold = hold0;
    let mut searches_done = 0usize;
    let mut last_finish = String::from("stop");
    let mut has_client_tools = false;
    let mut scratch = Vec::new();

    for round in 0..=max_rounds {
        let raw = cur_body.collect().await.unwrap_or_default();
        let parsed = parse_round_payload(
            &params.target_protocol,
            &raw,
            &params.standin_tool_name,
            &mut emitter,
            &mut scratch,
        );
        total_usage.accumulate(&parsed.usage);
        if !parsed.finish_reason.is_empty() {
            last_finish = parsed.finish_reason.clone();
        }
        if !parsed.client_calls.is_empty() {
            has_client_tools = true;
            emitter.push_client_tool_calls(&parsed.client_calls, &mut scratch);
            break;
        }
        if parsed.standin_calls.is_empty() {
            break;
        }
        let limit_hit = round >= max_rounds || searches_done >= max_rounds;
        let mut tool_results: Vec<(String, String, bool)> = Vec::new();
        if limit_hit {
            for tc in &parsed.standin_calls {
                tool_results.push((
                    tc.id.clone(),
                    "No more searches: answer with what was found.".into(),
                    true,
                ));
            }
            remove_standin_tool_from_target(
                &params.target_protocol,
                &mut req_json,
                &params.standin_tool_name,
            );
        } else {
            let futs: Vec<_> = parsed
                .standin_calls
                .iter()
                .map(|tc| {
                    let args: Value =
                        serde_json::from_str(&tc.args_raw).unwrap_or_else(|_| json!({}));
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
                            run_mcp_web_search(
                                &shared,
                                agent.as_deref(),
                                &query,
                                count,
                                &allowed,
                                &blocked,
                            )
                            .await
                        };
                        (query, res)
                    }
                })
                .collect();
            let outcomes = join_all(futs).await;
            for (tc, (query, outcome)) in parsed.standin_calls.iter().zip(outcomes) {
                searches_done += 1;
                total_usage.web_search_requests = total_usage.web_search_requests.saturating_add(1);
                let sid = mint_synthetic_search_id();
                match outcome {
                    Ok(hits) => {
                        let formatted = format_hits_for_model(&hits, None);
                        emitter.push_web_search(sid, query, hits, None, &mut scratch);
                        tool_results.push((tc.id.clone(), formatted, false));
                    }
                    Err(err) => {
                        let formatted = format_hits_for_model(&[], Some(&err));
                        emitter.push_web_search(
                            sid,
                            query,
                            Vec::new(),
                            Some("unavailable".into()),
                            &mut scratch,
                        );
                        tool_results.push((tc.id.clone(), formatted, true));
                    }
                }
            }
            if searches_done >= max_rounds {
                remove_standin_tool_from_target(
                    &params.target_protocol,
                    &mut req_json,
                    &params.standin_tool_name,
                );
            }
        }
        append_target_round_exchange(
            &params.target_protocol,
            &mut req_json,
            &parsed,
            &tool_results,
        );
        match call_provider_round(&params, &req_json).await {
            Ok((st, _, next_body, next_hold)) if st < 400 => {
                cur_body = next_body;
                _cur_hold = next_hold;
            }
            _ => break,
        }
    }

    let json_body = emitter.build_json_response(has_client_tools, &last_finish, &total_usage);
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
