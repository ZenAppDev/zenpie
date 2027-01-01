use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::http::{HeaderName, HeaderValue, StatusCode};
use zenpie_api::{TraceHop, federation_headers};
use zenpie_host::bus::CallContext;
use zenpie_host::wasm::{Body, CallError, CallOutput, KeyOutcome, WasmPlugin, unwrap_result};
use zenpie_x::json::{Value, json};

use super::dispatch::{
    BillingUsageSlot, CandidateStep, DispatchState, ProviderDoneArgs, ProviderFailArgs,
    build_resp_ctx, finish_warning_headers, parse_provider_body_parts, provider_done_step,
    report_candidate_retry_status, report_candidate_status, take_provider_body,
};
use super::dispatch_provider_prep::{PreparedProviderCall, prepare_provider_candidate_with_guard};
use super::reasoning::{effective_effort_pool, effort_clamp_put, parse_effort_refusal_accepted};
use super::route_resolve::{OutcomeArgs, RouteCandidate, ms_since, provider_hop, report_outcome};
use super::telemetry::{ServedModelSlot, tap_upstream_served_model};
use super::web_search;
use crate::gateway::pipeline::{DROP_RESPONSE_HEADERS, PipelineResponse, iter_wire_headers};
use crate::gateway::provider_models::clamp_effort;
use crate::gateway::trace::InFlightGuard;

const MAX_TRANSIENT_RETRIES: usize = 2;
const MAX_KEY_ROTATIONS: usize = 2;

pub(super) fn is_confirmed_quota_exhaustion(body: &[u8], markers: &[String]) -> bool {
    let Ok(text) = std::str::from_utf8(body) else {
        return false;
    };
    let lower = text.to_ascii_lowercase();
    if !markers.is_empty() {
        return markers
            .iter()
            .any(|m| !m.is_empty() && lower.contains(m.as_str()));
    }
    lower.contains("insufficient_quota")
}

fn parse_retry_after_header(headers: &[Value]) -> Option<Duration> {
    for (name, raw) in iter_wire_headers(headers) {
        if !name.eq_ignore_ascii_case("retry-after") {
            continue;
        }
        if let Ok(s) = std::str::from_utf8(&raw)
            && let Ok(secs) = s.trim().parse::<u64>()
        {
            return Some(Duration::from_secs(secs.clamp(1, 300)));
        }
    }
    None
}

fn is_html_content_type(headers: &[Value]) -> bool {
    for (name, raw) in iter_wire_headers(headers) {
        if !name.eq_ignore_ascii_case("content-type") {
            continue;
        }
        if let Ok(s) = std::str::from_utf8(&raw) {
            let media_type = s.split(';').next().unwrap_or(s).trim();
            if media_type.eq_ignore_ascii_case("text/html")
                || media_type.eq_ignore_ascii_case("application/xhtml+xml")
            {
                return true;
            }
        }
    }
    false
}

struct ProviderHttpTarget<'a> {
    provider: &'a str,
    pool: &'a str,
    upstream_path: &'a str,
}

async fn invoke_provider_http(
    plugin: &Arc<WasmPlugin>,
    ctx: &CallContext,
    target: ProviderHttpTarget<'_>,
    headers_json: &[Value],
    body: Body,
    timeout_ms: u64,
) -> Result<CallOutput, CallError> {
    plugin
        .call_with_bodies(ctx, "provider", "call", vec![body], |h| {
            zenpie_x::json::to_vec(&json!({
                "provider-id": target.provider,
                "cred": { "pool": target.pool },
                "req": {
                    "method": "POST",
                    "url": target.upstream_path,
                    "headers": headers_json,
                    "body": h[0],
                    "timeout-ms": timeout_ms,
                },
            }))
            .unwrap_or_default()
        })
        .await
}

fn mark_exhausted_header(headers: &mut axum::http::HeaderMap, status: u16) {
    if status == 429 || status >= 500 {
        headers.insert(
            HeaderName::from_static(federation_headers::EXHAUSTED),
            HeaderValue::from_static("true"),
        );
    }
}

pub(super) async fn dispatch_provider_candidate(
    state: &mut DispatchState<'_>,
    candidate: &RouteCandidate,
    has_next: bool,
    guard: Option<&InFlightGuard>,
) -> CandidateStep {
    let prepared = match Box::pin(prepare_provider_candidate_with_guard(
        state, candidate, guard,
    ))
    .await
    {
        Ok(p) => p,
        Err(step) => return step,
    };
    let PreparedProviderCall {
        eff_plugin,
        eff_model,
        target_protocol,
        needs_translation,
        is_private_local,
        model_max_output,
        effective_context_cap,
        model_pricing,
        billing_mode,
        provider_multiplier,
        mut sent_effort,
        upstream_path,
        req_headers: headers_json,
        req_body,
        wire_body_for_retry,
        translated_ctx,
        emulated_round0,
    } = prepared;
    let eff_plugin_id = if eff_plugin.is_empty() {
        candidate.plugin.clone()
    } else {
        eff_plugin
    };
    let plugin = match state.s.loader.plugin(&eff_plugin_id).await {
        Ok(p) => p,
        Err(e) => {
            return state.fail_hop(
                provider_hop(candidate, "failed", Some(e.to_string())),
                StatusCode::BAD_GATEWAY,
                "provider_unavailable",
                e.to_string(),
                is_private_local,
                true,
            );
        }
    };
    let pool = candidate
        .pool
        .clone()
        .unwrap_or_else(|| candidate.provider.clone());
    state
        .s
        .provider_oauth
        .ensure_pool_fresh_before_call(&state.s, &eff_plugin_id, &candidate.provider, &pool)
        .await;
    let provider_ctx =
        match state
            .s
            .proxy_override_for_scope(zenpie_x::proxy::ProxyScope::Inference {
                agent_id: state.effective_agent,
                plugin_id: &eff_plugin_id,
                provider_id: Some(&candidate.provider),
            }) {
            Some(proxy) => state.ctx.clone().with_proxy_override(proxy),
            None => state.ctx.clone(),
        };

    if let Some((round0_req_json, standin_tool_name)) = emulated_round0
        && let Some(inb_ws) = state.inbound_web_search.as_ref()
    {
        let t0 = Instant::now();
        let target_telemetry_spec = state
            .s
            .protocol
            .telemetry_spec(&state.s, &target_protocol)
            .await;
        let emulated_served_model: ServedModelSlot = Arc::new(Mutex::new(None));
        let emulated_billing_usage: BillingUsageSlot = Arc::new(Mutex::new(None));
        match Box::pin(web_search::execute_emulated_web_search(
            web_search::EmulateParams {
                shared: Arc::clone(&state.s),
                plugin: Arc::clone(&plugin),
                ctx: provider_ctx.clone(),
                provider: candidate.provider.clone(),
                pool: pool.clone(),
                upstream_path: upstream_path.clone(),
                headers_json: headers_json.clone(),
                inbound_protocol: state.protocol.clone(),
                target_protocol: target_protocol.clone(),
                inbound_model: state.model.clone(),
                request_id: state.fed.request_id.clone(),
                effective_agent: state.effective_agent.map(str::to_string),
                caller_key_id: state.tb.trace.key_id.clone(),
                stream: state.stream,
                has_next,
                standin_tool_name,
                inbound_ws: inb_ws.clone(),
                round0_req_json,
                target_telemetry_spec,
                upstream_served_model: Arc::clone(&emulated_served_model),
                billing_usage: Arc::clone(&emulated_billing_usage),
                req_t0: state.req_t0,
                budget: state.fed.budget,
            },
        ))
        .await
        {
            Ok(emulated_resp) => {
                let status_code = emulated_resp.status.as_u16();
                let is_ok = emulated_resp.status.is_success();
                if let Some(ref eff) = sent_effort {
                    state.tb.trace.reasoning_effort = Some(eff.clone());
                }
                state.tb.trace.actual_model = Some(eff_model);
                state.tb.hop(TraceHop {
                    status: Some(status_code),
                    latency_ms: ms_since(t0),
                    upstream_protocol: needs_translation.then(|| target_protocol.clone()),
                    translated: needs_translation,
                    ..provider_hop(candidate, if is_ok { "ok" } else { "failed" }, None)
                });
                report_candidate_status(
                    &state.s,
                    candidate,
                    &state.outcome_session,
                    status_code,
                    "status",
                    state.had_target_failure,
                )
                .await;
                return provider_done_step(ProviderDoneArgs {
                    eff_plugin_id: &eff_plugin_id,
                    candidate,
                    pool,
                    billing_mode,
                    provider_multiplier,
                    zone: state.local_zone,
                    upstream_protocol: target_protocol,
                    translated: needs_translation,
                    stream: state.stream,
                    pricing: model_pricing,
                    context_window: effective_context_cap,
                    upstream_served_model: Some(emulated_served_model),
                    billing_usage_override: Some(emulated_billing_usage),
                    stream_failure_outcome: None,
                    resp: emulated_resp,
                });
            }
            Err(web_search::EmulateDispatchError::RetryStatus(status_code)) => {
                return report_candidate_retry_status(
                    state,
                    candidate,
                    status_code,
                    "status",
                    TraceHop {
                        status: Some(status_code),
                        latency_ms: ms_since(t0),
                        upstream_protocol: needs_translation.then(|| target_protocol.clone()),
                        translated: needs_translation,
                        ..provider_hop(candidate, "failed", None)
                    },
                    is_private_local,
                )
                .await;
            }
            Err(web_search::EmulateDispatchError::Plugin(pe, detail)) => {
                return state
                    .fail_provider_plugin(ProviderFailArgs {
                        candidate,
                        pe: &pe,
                        detail: &detail,
                        t0,
                        target_protocol: &target_protocol,
                        needs_translation,
                        is_private_local,
                        has_next,
                        allow_stop: true,
                    })
                    .await;
            }
        }
    }

    let provider = candidate.provider.clone();
    let t0 = Instant::now();
    let mut initial_body = Some(req_body);
    let (mut transient_retries, mut key_rotations, mut rate_limit_retries) =
        (0usize, 0usize, 0usize);
    let (mut out, mut status, mut upstream, mut upstream_headers_wire) = loop {
        let attempt_body = match initial_body.take() {
            Some(b) => b,
            None => Body::from_bytes(wire_body_for_retry.clone().unwrap_or_default()),
        };
        let target = ProviderHttpTarget {
            provider: &provider,
            pool: &pool,
            upstream_path: &upstream_path,
        };
        let mut out = match invoke_provider_http(
            &plugin,
            &provider_ctx,
            target,
            &headers_json,
            attempt_body,
            state.remaining_budget().as_millis() as u64,
        )
        .await
        {
            Ok(out) => out,
            Err(e) => {
                let detail = e.to_string();
                let pe = e.into_plugin_error();
                return state
                    .fail_provider_plugin(ProviderFailArgs {
                        candidate,
                        pe: &pe,
                        detail: &detail,
                        t0,
                        target_protocol: &target_protocol,
                        needs_translation,
                        is_private_local,
                        has_next,
                        allow_stop: false,
                    })
                    .await;
            }
        };
        let mut resp = match unwrap_result(out.value.take().unwrap_or(Value::Null)) {
            Ok(r) => r,
            Err(e) => {
                return state
                    .fail_provider_plugin(ProviderFailArgs {
                        candidate,
                        pe: &e,
                        detail: e.code.as_wit(),
                        t0,
                        target_protocol: &target_protocol,
                        needs_translation,
                        is_private_local,
                        has_next,
                        allow_stop: true,
                    })
                    .await;
            }
        };
        let (status, handle, upstream_headers_wire) = parse_provider_body_parts(&mut resp);
        let upstream = take_provider_body(&out, handle);
        let leased_key_id = out.last_leased_key(&pool);
        let can_rotate = |kr: usize| {
            kr < MAX_KEY_ROTATIONS
                && state.s.keypools.has_available_key(&eff_plugin_id, &pool)
                && wire_body_for_retry.is_some()
        };

        if matches!(status, 502..=504)
            && transient_retries < MAX_TRANSIENT_RETRIES
            && wire_body_for_retry.is_some()
        {
            transient_retries += 1;
            let delay = Duration::from_millis(if transient_retries == 1 { 200 } else { 500 });
            tokio::time::sleep(delay).await;
            continue;
        }
        if status == 429 {
            const MAX_ERROR_INSPECT_BYTES: usize = 256 * 1024;
            let err_bytes = upstream
                .collect_limited(MAX_ERROR_INSPECT_BYTES)
                .await
                .unwrap_or_default();
            let retry_after = parse_retry_after_header(&upstream_headers_wire);
            let cached_table = state.s.protocol.cached_table();
            let markers = cached_table
                .as_deref()
                .map_or(&[][..], |t| t.quota_exhausted_markers.as_slice());
            if is_confirmed_quota_exhaustion(&err_bytes, markers) {
                state.s.keypools.report_key_outcome(
                    &eff_plugin_id,
                    &pool,
                    leased_key_id.as_deref(),
                    KeyOutcome::QuotaExhausted(retry_after),
                );
                if can_rotate(key_rotations) {
                    key_rotations += 1;
                    continue;
                }
            } else if !has_next && rate_limit_retries == 0 && wire_body_for_retry.is_some() {
                rate_limit_retries += 1;
                let delay = retry_after
                    .unwrap_or(Duration::from_millis(300))
                    .min(Duration::from_secs(2));
                tokio::time::sleep(delay).await;
                continue;
            }
            break (
                out,
                status,
                Body::from_bytes(err_bytes),
                upstream_headers_wire,
            );
        }
        if matches!(status, 401..=403) && leased_key_id.is_some() {
            if status == 403 && is_html_content_type(&upstream_headers_wire) {
                // HTML 403 通常是 Cloudflare / WAF / 反代风控拦截页，并非 Key 凭据或额度故障，
                // 避免误冷却 KeyPool 导致后续请求被本地拒绝并报误导性的 429 quota-exhausted。
                state.s.keypools.report_key_outcome(
                    &eff_plugin_id,
                    &pool,
                    leased_key_id.as_deref(),
                    KeyOutcome::TransientError,
                );
                break (out, status, upstream, upstream_headers_wire);
            }
            let outcome = match status {
                401 => KeyOutcome::Unauthorized,
                402 => KeyOutcome::QuotaExhausted(parse_retry_after_header(&upstream_headers_wire)),
                _ => KeyOutcome::QuotaExhausted(Some(Duration::from_secs(60))),
            };
            state.s.keypools.report_key_outcome(
                &eff_plugin_id,
                &pool,
                leased_key_id.as_deref(),
                outcome,
            );
            if can_rotate(key_rotations) {
                key_rotations += 1;
                continue;
            }
        }
        break (out, status, upstream, upstream_headers_wire);
    };

    if (matches!(status, 401 | 402 | 403 | 404 | 429) || status >= 500) && has_next {
        return report_candidate_retry_status(
            state,
            candidate,
            status,
            "status",
            TraceHop {
                status: Some(status),
                latency_ms: ms_since(t0),
                upstream_protocol: needs_translation.then(|| target_protocol.clone()),
                translated: needs_translation,
                ..provider_hop(candidate, "failed", None)
            },
            is_private_local,
        )
        .await;
    }

    if !state.is_passthrough
        && status == 400
        && let Some(sent) = sent_effort.clone()
        && let Some(orig_bytes) = wire_body_for_retry
    {
        const MAX_ERROR_INSPECT_BYTES: usize = 256 * 1024;
        upstream = match upstream.collect_limited(MAX_ERROR_INSPECT_BYTES).await {
            Ok(err_bytes) => {
                let clamped_opt =
                    parse_effort_refusal_accepted(&state.s, &state.ctx, &err_bytes, &sent)
                        .await
                        .and_then(|accepted| {
                            let overlap =
                                effective_effort_pool(&state.route_reasoning_efforts, &accepted);
                            let target = if overlap.is_empty() {
                                &accepted
                            } else {
                                &overlap
                            };
                            let clamped = clamp_effort(&sent, target).filter(|c| c != &sent);
                            effort_clamp_put(&state.s, &candidate.provider, &eff_model, accepted);
                            clamped
                        });
                if let Some(clamped) = clamped_opt {
                    let mut retry_ctx = json!({
                        "schema_version": 1,
                        "request_id": state.fed.request_id,
                        "protocol": target_protocol,
                        "from_protocol": target_protocol,
                        "to_protocol": target_protocol,
                        "inbound_model": state.model,
                        "upstream_model": eff_model,
                        "stream": state.stream,
                        "rewrite_model_field": false,
                        "reasoning_effort": clamped,
                    });
                    if let Some(max_out) = model_max_output {
                        retry_ctx["model_max_output"] = json!(max_out);
                    }
                    if let Some(ctx_cap) = effective_context_cap {
                        retry_ctx["effective_context_cap"] = json!(ctx_cap);
                    }
                    if let Ok(Some(rewritten)) = state
                        .s
                        .protocol
                        .call_request_control_op(
                            &state.s,
                            &state.ctx,
                            crate::gateway::protocol::ControlRequestInput {
                                op: "prepare-same-protocol",
                                req_ctx: retry_ctx,
                                url: &upstream_path,
                                headers: headers_json.clone(),
                                body: orig_bytes,
                            },
                        )
                        .await
                        && !rewritten.body.is_empty()
                    {
                        if let Ok(mut retry_out) = invoke_provider_http(
                            &plugin,
                            &provider_ctx,
                            ProviderHttpTarget {
                                provider: &provider,
                                pool: &pool,
                                upstream_path: &upstream_path,
                            },
                            &headers_json,
                            Body::from_bytes(rewritten.body),
                            state.remaining_budget().as_millis() as u64,
                        )
                        .await
                            && let Ok(mut retry_resp) =
                                unwrap_result(retry_out.value.take().unwrap_or(Value::Null))
                        {
                            sent_effort = Some(clamped.clone());
                            state.tb.trace.reasoning_effort = Some(clamped);
                            out = retry_out;
                            let (s2, h2, hdrs2) = parse_provider_body_parts(&mut retry_resp);
                            status = s2;
                            upstream_headers_wire = hdrs2;
                            take_provider_body(&out, h2)
                        } else {
                            Body::from_bytes(err_bytes)
                        }
                    } else {
                        Body::from_bytes(err_bytes)
                    }
                } else {
                    Body::from_bytes(err_bytes)
                }
            }
            Err(_) => Body::empty(),
        };
    }

    if let Some(ref eff) = sent_effort {
        state.tb.trace.reasoning_effort = Some(eff.clone());
    }
    state.tb.trace.actual_model = Some(eff_model.clone());

    if let Some((lease, req_meta, mut warnings, _req_hold)) = translated_ctx {
        let resp_ctx = build_resp_ctx(
            &state.fed.request_id,
            (&target_protocol, state.protocol_str),
            (&state.model, &eff_model),
            state.stream && status < 400,
            &state.cfg_snapshot.protocol.lossy_mode,
            status >= 400,
            req_meta.as_ref(),
        );
        let target_telemetry_spec = state
            .s
            .protocol
            .telemetry_spec(&state.s, &target_protocol)
            .await;
        let (upstream, upstream_served_model) =
            tap_upstream_served_model(upstream, target_telemetry_spec);
        let mut tr = match state
            .s
            .protocol
            .translate_response(
                lease,
                &state.ctx,
                crate::gateway::protocol::TranslateResponseInput {
                    resp_ctx,
                    status,
                    headers: upstream_headers_wire,
                    body: upstream,
                    drop_headers: DROP_RESPONSE_HEADERS,
                },
            )
            .await
        {
            Ok(tr) => tr,
            Err(e) => {
                let clear_tr = !has_next;
                if clear_tr {
                    state.cleared_affinity = true;
                }
                report_outcome(
                    &state.s,
                    candidate,
                    &state.outcome_session,
                    OutcomeArgs {
                        ok: false,
                        detail: "protocol_translation_failed",
                        status: Some(status),
                        error_code: None,
                        affinity_break: true,
                        failover_rebind: false,
                        clear_affinity: clear_tr,
                    },
                )
                .await;
                return state.fail_hop(
                    TraceHop {
                        status: Some(status),
                        latency_ms: ms_since(t0),
                        upstream_protocol: Some(target_protocol),
                        translated: true,
                        ..provider_hop(
                            candidate,
                            "failed",
                            Some(format!("protocol_translation_failed: {}", e.message())),
                        )
                    },
                    StatusCode::BAD_GATEWAY,
                    "translation_failed",
                    e.message(),
                    is_private_local,
                    true,
                );
            }
        };
        mark_exhausted_header(&mut tr.headers, status);
        finish_warning_headers(
            &mut tr.headers,
            &mut warnings,
            tr.warnings,
            state.cfg_snapshot.protocol.expose_warning_header,
        );
        let tr_ok = tr.status < 400;
        state.tb.hop(TraceHop {
            status: Some(tr.status),
            latency_ms: ms_since(t0),
            upstream_protocol: Some(target_protocol.clone()),
            translated: true,
            translation_warnings: warnings,
            ..provider_hop(candidate, if tr_ok { "ok" } else { "failed" }, None)
        });
        report_candidate_status(
            &state.s,
            candidate,
            &state.outcome_session,
            tr.status,
            "status",
            state.had_target_failure,
        )
        .await;
        let mut hold = vec![out];
        if let Some(h) = tr.hold_output {
            hold.push(h);
        }
        let stream_failure_outcome = (tr_ok && !state.outcome_session.session_key.is_empty())
            .then(|| (candidate.clone(), state.outcome_session.clone()));
        return provider_done_step(ProviderDoneArgs {
            eff_plugin_id: &eff_plugin_id,
            candidate,
            pool,
            billing_mode,
            provider_multiplier,
            zone: state.local_zone,
            upstream_protocol: target_protocol,
            translated: true,
            stream: state.stream,
            pricing: model_pricing,
            context_window: effective_context_cap,
            upstream_served_model: Some(upstream_served_model),
            billing_usage_override: None,
            stream_failure_outcome,
            resp: PipelineResponse {
                status: StatusCode::from_u16(tr.status).unwrap_or(StatusCode::BAD_GATEWAY),
                headers: tr.headers,
                body: tr.body,
                hold,
                leases: tr.hold_lease.into_iter().collect(),
            },
        });
    }

    let is_ok = status < 400;
    state.tb.hop(TraceHop {
        status: Some(status),
        latency_ms: ms_since(t0),
        ..provider_hop(candidate, if is_ok { "ok" } else { "failed" }, None)
    });
    report_candidate_status(
        &state.s,
        candidate,
        &state.outcome_session,
        status,
        "status",
        state.had_target_failure,
    )
    .await;
    let mut resp_headers = crate::gateway::pipeline::decode_wire_headers_filtered(
        Some(&Value::Array(upstream_headers_wire)),
        DROP_RESPONSE_HEADERS,
    );
    mark_exhausted_header(&mut resp_headers, status);
    let stream_failure_outcome = (is_ok && !state.outcome_session.session_key.is_empty())
        .then(|| (candidate.clone(), state.outcome_session.clone()));
    provider_done_step(ProviderDoneArgs {
        eff_plugin_id: &eff_plugin_id,
        candidate,
        pool,
        billing_mode,
        provider_multiplier,
        zone: state.local_zone,
        upstream_protocol: state.protocol_str.to_string(),
        translated: false,
        stream: state.stream,
        pricing: model_pricing,
        context_window: effective_context_cap,
        upstream_served_model: None,
        billing_usage_override: None,
        stream_failure_outcome,
        resp: PipelineResponse {
            status: StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_GATEWAY),
            headers: resp_headers,
            body: upstream,
            hold: vec![out],
            leases: Vec::new(),
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gateway::pipeline::b64;

    #[test]
    fn html_content_type_detects_waf_403_pages_only() {
        let html = vec![json!({
            "name": "Content-Type",
            "value": b64(b"text/html; charset=UTF-8"),
        })];
        let xhtml = vec![json!({
            "name": "content-type",
            "value": b64(b"application/xhtml+xml"),
        })];
        let json_ct = vec![json!({
            "name": "content-type",
            "value": b64(b"application/json; charset=utf-8"),
        })];

        assert!(is_html_content_type(&html));
        assert!(is_html_content_type(&xhtml));
        assert!(!is_html_content_type(&json_ct));
        assert!(!is_html_content_type(&[]));
    }
}
