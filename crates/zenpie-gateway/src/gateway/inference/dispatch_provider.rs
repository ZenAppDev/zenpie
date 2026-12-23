use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::http::{HeaderName, HeaderValue, StatusCode};
use serde_json::{Value, json};
use zenpie_api::{TraceHop, federation_headers};
use zenpie_host::wasm::{Body, KeyOutcome, unwrap_result};

use super::auth::pipeline_error_for;
use super::catalog::plugin_error_pipeline;
use super::dispatch::{BillingUsageSlot, CandidateStep, DispatchMeta, DispatchState};
use super::dispatch_provider_prep::{PreparedProviderCall, prepare_provider_candidate_with_guard};
use super::reasoning::{effective_effort_pool, effort_clamp_put, parse_effort_refusal_accepted};
use super::route_resolve::{
    OutcomeArgs, RouteCandidate, ms_since, provider_hop, report_outcome, retryable,
};
use super::telemetry::{ServedModelSlot, tap_upstream_served_model};
use super::web_search;
use crate::gateway::pipeline::{DROP_RESPONSE_HEADERS, PipelineResponse, iter_wire_headers};
use crate::gateway::protocol::attach_warning_header;
use crate::gateway::provider_models::clamp_effort;
use crate::gateway::routing::should_break_affinity;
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

pub(super) async fn dispatch_provider_candidate(
    state: &mut DispatchState<'_>,
    candidate: &RouteCandidate,
    has_next: bool,
    guard: Option<&InFlightGuard>,
) -> CandidateStep {
    let prepared = match prepare_provider_candidate_with_guard(state, candidate, guard).await {
        Ok(p) => p,
        Err(step) => return step,
    };
    let PreparedProviderCall {
        eff_plugin,
        eff_model: eff_model_owned,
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
        req_headers,
        req_body,
        wire_body_for_retry,
        translated_ctx,
        emulated_round0,
    } = prepared;
    let eff_model = eff_model_owned.as_str();
    let eff_plugin_id = if !eff_plugin.is_empty() {
        eff_plugin.as_str()
    } else {
        candidate.plugin.as_str()
    };
    let DispatchState {
        ref s,
        ref cfg_snapshot,
        local_zone,
        is_passthrough,
        fed,
        effective_agent,
        ref inbound_web_search,
        ref route_reasoning_efforts,
        protocol,
        protocol_str,
        ref model,
        stream,
        ref ctx,
        ref outcome_session,
        ref mut last,
        ref mut attempted_private_zone,
        ref mut had_target_failure,
        ref mut had_affinity_breaking_failure,
        ref mut cleared_affinity,
        ref mut tb,
        ..
    } = *state;
    let plugin = match s.loader.plugin(eff_plugin_id).await {
        Ok(p) => p,
        Err(e) => {
            *had_target_failure = true;
            *had_affinity_breaking_failure = true;
            if is_private_local {
                *attempted_private_zone = true;
            }
            tb.hop(provider_hop(candidate, "failed", Some(e.to_string())));
            *last = Some(pipeline_error_for(
                protocol,
                StatusCode::BAD_GATEWAY,
                "provider_unavailable",
                e.to_string(),
            ));
            return CandidateStep::Next;
        }
    };
    let pool = candidate
        .pool
        .clone()
        .unwrap_or_else(|| candidate.provider.clone());
    s.provider_oauth
        .ensure_pool_fresh_before_call(s, eff_plugin_id, &candidate.provider, &pool)
        .await;
    let provider_ctx = ctx.clone().with_proxy_override(s.proxy_for_scope(
        zenpie_x::proxy::ProxyScope::Inference {
            agent_id: effective_agent,
            plugin_id: eff_plugin_id,
            provider_id: Some(&candidate.provider),
        },
    ));
    if let Some((round0_req_json, standin_tool_name)) = emulated_round0
        && let Some(inb_ws) = inbound_web_search.as_ref()
    {
        let t0 = Instant::now();
        let target_telemetry_spec = s.protocol.telemetry_spec(s, &target_protocol).await;
        let emulated_served_model: ServedModelSlot = Arc::new(Mutex::new(None));
        let emulated_billing_usage: BillingUsageSlot = Arc::new(Mutex::new(None));
        match web_search::execute_emulated_web_search(web_search::EmulateParams {
            shared: Arc::clone(s),
            plugin: Arc::clone(&plugin),
            ctx: provider_ctx.clone(),
            provider: candidate.provider.clone(),
            pool: pool.clone(),
            upstream_path: upstream_path.clone(),
            headers_json: req_headers.clone(),
            inbound_protocol: protocol.clone(),
            target_protocol: target_protocol.clone(),
            inbound_model: model.clone(),
            request_id: fed.request_id.clone(),
            effective_agent: effective_agent.map(str::to_string),
            caller_key_id: tb.trace.key_id.clone(),
            stream,
            has_next,
            standin_tool_name,
            inbound_ws: inb_ws.clone(),
            round0_req_json,
            target_telemetry_spec,
            upstream_served_model: Arc::clone(&emulated_served_model),
            billing_usage: Arc::clone(&emulated_billing_usage),
        })
        .await
        {
            Ok(emulated_resp) => {
                let is_ok = emulated_resp.status.is_success();
                let status_code = emulated_resp.status.as_u16();
                let aff_break = !is_ok && should_break_affinity(Some(status_code), None);
                if let Some(ref eff) = sent_effort {
                    tb.trace.reasoning_effort = Some(eff.clone());
                }
                tb.trace.actual_model = Some(eff_model.to_string());
                tb.hop(TraceHop {
                    status: Some(status_code),
                    latency_ms: ms_since(t0),
                    upstream_protocol: needs_translation.then(|| target_protocol.clone()),
                    translated: needs_translation,
                    ..provider_hop(candidate, if is_ok { "ok" } else { "failed" }, None)
                });
                let emulated_rebind = is_ok && *had_target_failure;
                if is_ok && !emulated_rebind {
                    let s_bg = Arc::clone(s);
                    let cand_bg = candidate.clone();
                    let sess_bg = outcome_session.clone();
                    tokio::spawn(async move {
                        report_outcome(
                            &s_bg,
                            &cand_bg,
                            &sess_bg,
                            OutcomeArgs {
                                ok: true,
                                detail: &format!("status {status_code}"),
                                status: Some(status_code),
                                error_code: None,
                                affinity_break: false,
                                failover_rebind: false,
                                clear_affinity: false,
                            },
                        )
                        .await;
                    });
                } else {
                    report_outcome(
                        s,
                        candidate,
                        outcome_session,
                        OutcomeArgs {
                            ok: is_ok,
                            detail: &format!("status {status_code}"),
                            status: Some(status_code),
                            error_code: None,
                            affinity_break: aff_break,
                            failover_rebind: emulated_rebind,
                            clear_affinity: aff_break,
                        },
                    )
                    .await;
                }
                return CandidateStep::done(
                    emulated_resp,
                    DispatchMeta {
                        target_type: "provider",
                        target_id: Some(format!("{eff_plugin_id}:{}", candidate.provider)),
                        provider_id: Some(candidate.provider.clone()),
                        provider_plugin: Some(eff_plugin_id.to_string()),
                        pool: Some(pool.clone()),
                        billing_mode,
                        provider_multiplier,
                        zone: local_zone.as_str().to_string(),
                        cross_zone_fallback: false,
                        upstream_protocol: Some(target_protocol),
                        translated: needs_translation,
                        stream,
                        pricing: model_pricing.clone(),
                        context_window: effective_context_cap,
                        upstream_served_model: Some(emulated_served_model),
                        billing_usage_override: Some(emulated_billing_usage),
                        ..DispatchMeta::default()
                    },
                );
            }
            Err(web_search::EmulateDispatchError::RetryStatus(status_code)) => {
                *had_target_failure = true;
                *had_affinity_breaking_failure = true;
                if is_private_local {
                    *attempted_private_zone = true;
                }
                tb.hop(TraceHop {
                    status: Some(status_code),
                    latency_ms: ms_since(t0),
                    upstream_protocol: needs_translation.then(|| target_protocol.clone()),
                    translated: needs_translation,
                    ..provider_hop(candidate, "failed", None)
                });
                report_outcome(
                    s,
                    candidate,
                    outcome_session,
                    OutcomeArgs {
                        ok: false,
                        detail: &format!("status {status_code}"),
                        status: Some(status_code),
                        error_code: None,
                        affinity_break: true,
                        failover_rebind: false,
                        clear_affinity: false,
                    },
                )
                .await;
                return CandidateStep::Next;
            }
            Err(web_search::EmulateDispatchError::Plugin(pe, detail)) => {
                let aff_break = should_break_affinity(None, Some(pe.code));
                let retry = retryable(pe.code);
                *had_target_failure = true;
                *had_affinity_breaking_failure |= aff_break;
                let clear = (!retry || !has_next) && aff_break;
                if clear {
                    *cleared_affinity = true;
                }
                if is_private_local {
                    *attempted_private_zone = true;
                }
                tb.hop(TraceHop {
                    latency_ms: ms_since(t0),
                    upstream_protocol: needs_translation.then(|| target_protocol.clone()),
                    translated: needs_translation,
                    ..provider_hop(candidate, "failed", Some(detail.clone()))
                });
                report_outcome(
                    s,
                    candidate,
                    outcome_session,
                    OutcomeArgs {
                        ok: false,
                        detail: &detail,
                        status: None,
                        error_code: Some(pe.code.as_wit()),
                        affinity_break: aff_break,
                        failover_rebind: false,
                        clear_affinity: clear,
                    },
                )
                .await;
                *last = Some(plugin_error_pipeline(protocol, &pe));
                if retry {
                    return CandidateStep::Next;
                }
                return CandidateStep::Stop;
            }
        }
    }
    let headers_json = req_headers;
    let provider = candidate.provider.clone();
    let t0 = Instant::now();
    let mut initial_body = Some(req_body);
    let mut transient_retries = 0usize;
    let mut key_rotations = 0usize;
    let mut rate_limit_retries = 0usize;
    let (mut out, mut status, mut upstream, mut upstream_headers_wire) = loop {
        let attempt_body = match initial_body.take() {
            Some(b) => b,
            None => Body::from_bytes(
                wire_body_for_retry
                    .clone()
                    .expect("retry loop requires buffered body"),
            ),
        };
        let call = plugin
            .call_with_bodies(&provider_ctx, "provider", "call", vec![attempt_body], |h| {
                zenpie_x::json::to_vec(&json!({
                    "provider-id": &provider,
                    "cred": {"pool": &pool},
                    "req": {"method": "POST", "url": &upstream_path, "headers": &headers_json, "body": h[0], "timeout-ms": 600_000},
                }))
                .unwrap_or_default()
            })
            .await;
        let mut out = match call {
            Ok(out) => out,
            Err(e) => {
                let detail = e.to_string();
                let pe = e.into_plugin_error();
                let aff_break = should_break_affinity(None, Some(pe.code));
                *had_target_failure = true;
                *had_affinity_breaking_failure |= aff_break;
                let clear = !has_next && aff_break;
                if clear {
                    *cleared_affinity = true;
                }
                if is_private_local {
                    *attempted_private_zone = true;
                }
                tb.hop(TraceHop {
                    latency_ms: ms_since(t0),
                    upstream_protocol: needs_translation.then(|| target_protocol.clone()),
                    translated: needs_translation,
                    ..provider_hop(candidate, "failed", Some(detail.clone()))
                });
                report_outcome(
                    s,
                    candidate,
                    outcome_session,
                    OutcomeArgs {
                        ok: false,
                        detail: &detail,
                        status: None,
                        error_code: Some(pe.code.as_wit()),
                        affinity_break: aff_break,
                        failover_rebind: false,
                        clear_affinity: clear,
                    },
                )
                .await;
                *last = Some(plugin_error_pipeline(protocol, &pe));
                return CandidateStep::Next;
            }
        };
        let mut resp = match unwrap_result(out.value.take().unwrap_or(Value::Null)) {
            Ok(r) => r,
            Err(e) => {
                let aff_break = should_break_affinity(None, Some(e.code));
                let retry = retryable(e.code);
                *had_target_failure = true;
                *had_affinity_breaking_failure |= aff_break;
                let clear = (!retry || !has_next) && aff_break;
                if clear {
                    *cleared_affinity = true;
                }
                if is_private_local {
                    *attempted_private_zone = true;
                }
                tb.hop(TraceHop {
                    latency_ms: ms_since(t0),
                    upstream_protocol: needs_translation.then(|| target_protocol.clone()),
                    translated: needs_translation,
                    ..provider_hop(candidate, "failed", Some(e.code.as_wit().to_string()))
                });
                report_outcome(
                    s,
                    candidate,
                    outcome_session,
                    OutcomeArgs {
                        ok: false,
                        detail: e.code.as_wit(),
                        status: None,
                        error_code: Some(e.code.as_wit()),
                        affinity_break: aff_break,
                        failover_rebind: false,
                        clear_affinity: clear,
                    },
                )
                .await;
                *last = Some(plugin_error_pipeline(protocol, &e));
                if retry {
                    return CandidateStep::Next;
                }
                return CandidateStep::Stop;
            }
        };
        let status = resp
            .get("status")
            .and_then(Value::as_u64)
            .and_then(|s| u16::try_from(s).ok())
            .unwrap_or(502);
        let handle = resp
            .get("body")
            .and_then(Value::as_u64)
            .and_then(|h| u32::try_from(h).ok())
            .unwrap_or(0);
        let upstream = out.take_body(handle).unwrap_or_else(Body::empty);
        let upstream_headers_wire = resp
            .get_mut("headers")
            .and_then(Value::as_array_mut)
            .map(std::mem::take)
            .unwrap_or_default();

        let leased_key_id = out.last_leased_key(&pool);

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
            let err_bytes = upstream.collect().await.unwrap_or_default();
            let retry_after = parse_retry_after_header(&upstream_headers_wire);
            let cached_table = s.protocol.cached_table();
            let quota_markers = cached_table
                .as_deref()
                .map_or(&[][..], |t| t.quota_exhausted_markers.as_slice());
            if is_confirmed_quota_exhaustion(&err_bytes, quota_markers) {
                s.keypools.report_key_outcome(
                    eff_plugin_id,
                    &pool,
                    leased_key_id.as_deref(),
                    KeyOutcome::QuotaExhausted(retry_after),
                );
                if key_rotations < MAX_KEY_ROTATIONS
                    && s.keypools.has_available_key(eff_plugin_id, &pool)
                    && wire_body_for_retry.is_some()
                {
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

        if status == 402 && leased_key_id.is_some() {
            let retry_after = parse_retry_after_header(&upstream_headers_wire);
            s.keypools.report_key_outcome(
                eff_plugin_id,
                &pool,
                leased_key_id.as_deref(),
                KeyOutcome::QuotaExhausted(retry_after),
            );
            if key_rotations < MAX_KEY_ROTATIONS
                && s.keypools.has_available_key(eff_plugin_id, &pool)
                && wire_body_for_retry.is_some()
            {
                key_rotations += 1;
                continue;
            }
            break (out, status, upstream, upstream_headers_wire);
        }

        if matches!(status, 401 | 403) && leased_key_id.is_some() {
            let outcome = if status == 401 {
                KeyOutcome::Unauthorized
            } else {
                KeyOutcome::QuotaExhausted(Some(Duration::from_secs(60)))
            };
            s.keypools
                .report_key_outcome(eff_plugin_id, &pool, leased_key_id.as_deref(), outcome);
            if key_rotations < MAX_KEY_ROTATIONS
                && s.keypools.has_available_key(eff_plugin_id, &pool)
                && wire_body_for_retry.is_some()
            {
                key_rotations += 1;
                continue;
            }
        }

        break (out, status, upstream, upstream_headers_wire);
    };
    if (matches!(status, 401 | 402 | 403 | 404 | 429) || status >= 500) && has_next {
        *had_target_failure = true;
        *had_affinity_breaking_failure = true;
        if is_private_local {
            *attempted_private_zone = true;
        }
        tb.hop(TraceHop {
            status: Some(status),
            latency_ms: ms_since(t0),
            upstream_protocol: needs_translation.then(|| target_protocol.clone()),
            translated: needs_translation,
            ..provider_hop(candidate, "failed", None)
        });
        report_outcome(
            s,
            candidate,
            outcome_session,
            OutcomeArgs {
                ok: false,
                detail: &format!("status {status}"),
                status: Some(status),
                error_code: None,
                affinity_break: true,
                failover_rebind: false,
                clear_affinity: false,
            },
        )
        .await;
        return CandidateStep::Next;
    }
    if !is_passthrough
        && status == 400
        && let Some(sent) = sent_effort.clone()
        && let Some(orig_bytes) = wire_body_for_retry
    {
        match upstream.collect().await {
            Ok(err_bytes) => {
                if let Some(accepted) =
                    parse_effort_refusal_accepted(s, ctx, &err_bytes, &sent).await
                    && let Some(clamped) = {
                        let overlap = effective_effort_pool(route_reasoning_efforts, &accepted);
                        let target = if overlap.is_empty() {
                            &accepted
                        } else {
                            &overlap
                        };
                        effort_clamp_put(s, &candidate.provider, eff_model, accepted.clone());
                        clamp_effort(&sent, target)
                    }
                    && clamped != sent
                {
                    let mut retry_ctx = json!({
                        "schema_version": 1,
                        "request_id": fed.request_id,
                        "protocol": target_protocol,
                        "from_protocol": target_protocol,
                        "to_protocol": target_protocol,
                        "inbound_model": model,
                        "upstream_model": eff_model,
                        "stream": stream,
                        "rewrite_model_field": false,
                        "reasoning_effort": clamped,
                    });
                    if let Some(max_out) = model_max_output {
                        retry_ctx["model_max_output"] = json!(max_out);
                    }
                    if let Some(ctx_cap) = effective_context_cap {
                        retry_ctx["effective_context_cap"] = json!(ctx_cap);
                    }
                    if let Ok(Some(rewritten)) = s
                        .protocol
                        .call_request_control_op(
                            s,
                            ctx,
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
                        sent_effort = Some(clamped.clone());
                        tb.trace.reasoning_effort = Some(clamped);
                        if let Ok(mut retry_out) = plugin
                            .call_with_bodies(
                                &provider_ctx,
                                "provider",
                                "call",
                                vec![Body::from_bytes(rewritten.body)],
                                |h| {
                                    zenpie_x::json::to_vec(&json!({
                                        "provider-id": &provider,
                                        "cred": {"pool": &pool},
                                        "req": {"method": "POST", "url": &upstream_path, "headers": &headers_json, "body": h[0], "timeout-ms": 600_000},
                                    }))
                                    .unwrap_or_default()
                                },
                            )
                            .await
                            && let Ok(mut retry_resp) =
                                unwrap_result(retry_out.value.take().unwrap_or(Value::Null))
                        {
                            out = retry_out;
                            status = retry_resp
                                .get("status")
                                .and_then(Value::as_u64)
                                .and_then(|s| u16::try_from(s).ok())
                                .unwrap_or(502);
                            let h2 = retry_resp
                                .get("body")
                                .and_then(Value::as_u64)
                                .and_then(|h| u32::try_from(h).ok())
                                .unwrap_or(0);
                            upstream = out.take_body(h2).unwrap_or_else(Body::empty);
                            upstream_headers_wire = retry_resp
                                .get_mut("headers")
                                .and_then(Value::as_array_mut)
                                .map(std::mem::take)
                                .unwrap_or_default();
                        } else {
                            upstream = Body::from_bytes(err_bytes);
                        }
                    } else {
                        upstream = Body::from_bytes(err_bytes);
                    }
                } else {
                    upstream = Body::from_bytes(err_bytes);
                }
            }
            Err(_) => {
                upstream = Body::empty();
            }
        }
    }
    if let Some(ref eff) = sent_effort {
        tb.trace.reasoning_effort = Some(eff.clone());
    }
    let is_ok = status < 400;
    let aff_break = !is_ok && should_break_affinity(Some(status), None);
    let clear = aff_break;
    let rebind = is_ok && *had_target_failure;
    tb.trace.actual_model = Some(eff_model.to_string());
    if let Some((lease, req_meta, mut warnings, _req_hold)) = translated_ctx {
        let resp_ctx = json!({
            "schema_version": 1,
            "request_id": fed.request_id,
            "from_protocol": target_protocol,
            "to_protocol": protocol_str,
            "inbound_model": model,
            "upstream_model": eff_model,
            "stream": stream && status < 400,
            "lossy_mode": cfg_snapshot.protocol.lossy_mode,
            "is_error": status >= 400,
            "request_meta": req_meta,
        });
        let target_telemetry_spec = s.protocol.telemetry_spec(s, &target_protocol).await;
        let (upstream, upstream_served_model) =
            tap_upstream_served_model(upstream, target_telemetry_spec);
        match s
            .protocol
            .translate_response(
                lease,
                ctx,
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
            Ok(mut tr) => {
                for w in tr.warnings {
                    if !warnings.contains(&w) {
                        warnings.push(w);
                    }
                }
                if status == 429 || status >= 500 {
                    tr.headers.insert(
                        HeaderName::from_static(federation_headers::EXHAUSTED),
                        HeaderValue::from_static("true"),
                    );
                }
                attach_warning_header(
                    &mut tr.headers,
                    &warnings,
                    cfg_snapshot.protocol.expose_warning_header,
                );
                let tr_ok = tr.status < 400;
                let tr_aff_break = !tr_ok && should_break_affinity(Some(tr.status), None);
                tb.hop(TraceHop {
                    status: Some(tr.status),
                    latency_ms: ms_since(t0),
                    upstream_protocol: Some(target_protocol.clone()),
                    translated: true,
                    translation_warnings: warnings,
                    ..provider_hop(candidate, if tr_ok { "ok" } else { "failed" }, None)
                });
                let mut hold = vec![out];
                if let Some(h) = tr.hold_output {
                    hold.push(h);
                }
                let tr_rebind = tr_ok && *had_target_failure;
                if tr_ok && !tr_rebind {
                    let s_bg = Arc::clone(s);
                    let cand_bg = candidate.clone();
                    let sess_bg = outcome_session.clone();
                    let st = tr.status;
                    tokio::spawn(async move {
                        report_outcome(
                            &s_bg,
                            &cand_bg,
                            &sess_bg,
                            OutcomeArgs {
                                ok: true,
                                detail: &format!("status {st}"),
                                status: Some(st),
                                error_code: None,
                                affinity_break: false,
                                failover_rebind: false,
                                clear_affinity: false,
                            },
                        )
                        .await;
                    });
                } else {
                    report_outcome(
                        s,
                        candidate,
                        outcome_session,
                        OutcomeArgs {
                            ok: tr_ok,
                            detail: &format!("status {}", tr.status),
                            status: Some(tr.status),
                            error_code: None,
                            affinity_break: tr_aff_break,
                            failover_rebind: tr_rebind,
                            clear_affinity: tr_aff_break,
                        },
                    )
                    .await;
                }
                let stream_failure_outcome = (tr_ok && !outcome_session.session_key.is_empty())
                    .then(|| (candidate.clone(), outcome_session.clone()));
                return CandidateStep::done(
                    PipelineResponse {
                        status: StatusCode::from_u16(tr.status).unwrap_or(StatusCode::BAD_GATEWAY),
                        headers: tr.headers,
                        body: tr.body,
                        hold,
                        leases: tr.hold_lease.into_iter().collect(),
                    },
                    DispatchMeta {
                        target_type: "provider",
                        target_id: Some(format!("{eff_plugin_id}:{}", candidate.provider)),
                        provider_id: Some(candidate.provider.clone()),
                        provider_plugin: Some(eff_plugin_id.to_string()),
                        pool: Some(pool.clone()),
                        billing_mode,
                        provider_multiplier,
                        zone: local_zone.as_str().to_string(),
                        cross_zone_fallback: false,
                        upstream_protocol: Some(target_protocol),
                        translated: true,
                        stream,
                        stream_failure_outcome,
                        pricing: model_pricing.clone(),
                        context_window: effective_context_cap,
                        upstream_served_model: Some(upstream_served_model),
                        ..DispatchMeta::default()
                    },
                );
            }
            Err(e) => {
                *had_target_failure = true;
                *had_affinity_breaking_failure = true;
                if is_private_local {
                    *attempted_private_zone = true;
                }
                let clear_tr = !has_next;
                if clear_tr {
                    *cleared_affinity = true;
                }
                tb.hop(TraceHop {
                    status: Some(status),
                    latency_ms: ms_since(t0),
                    upstream_protocol: Some(target_protocol.clone()),
                    translated: true,
                    ..provider_hop(
                        candidate,
                        "failed",
                        Some(format!("protocol_translation_failed: {}", e.message())),
                    )
                });
                report_outcome(
                    s,
                    candidate,
                    outcome_session,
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
                *last = Some(pipeline_error_for(
                    protocol,
                    StatusCode::BAD_GATEWAY,
                    "translation_failed",
                    e.message(),
                ));
                return CandidateStep::Next;
            }
        }
    }
    tb.hop(TraceHop {
        status: Some(status),
        latency_ms: ms_since(t0),
        ..provider_hop(candidate, if is_ok { "ok" } else { "failed" }, None)
    });
    if is_ok && !rebind {
        let s_bg = Arc::clone(s);
        let cand_bg = candidate.clone();
        let sess_bg = outcome_session.clone();
        tokio::spawn(async move {
            report_outcome(
                &s_bg,
                &cand_bg,
                &sess_bg,
                OutcomeArgs {
                    ok: true,
                    detail: &format!("status {status}"),
                    status: Some(status),
                    error_code: None,
                    affinity_break: false,
                    failover_rebind: false,
                    clear_affinity: false,
                },
            )
            .await;
        });
    } else {
        report_outcome(
            s,
            candidate,
            outcome_session,
            OutcomeArgs {
                ok: is_ok,
                detail: &format!("status {status}"),
                status: Some(status),
                error_code: None,
                affinity_break: aff_break,
                failover_rebind: rebind,
                clear_affinity: clear,
            },
        )
        .await;
    }
    let mut resp_headers = crate::gateway::pipeline::decode_wire_headers_filtered(
        Some(&Value::Array(upstream_headers_wire)),
        DROP_RESPONSE_HEADERS,
    );
    if status == 429 || status >= 500 {
        resp_headers.insert(
            HeaderName::from_static(federation_headers::EXHAUSTED),
            HeaderValue::from_static("true"),
        );
    }
    let stream_failure_outcome = (is_ok && !outcome_session.session_key.is_empty())
        .then(|| (candidate.clone(), outcome_session.clone()));
    CandidateStep::done(
        PipelineResponse {
            status: StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_GATEWAY),
            headers: resp_headers,
            body: upstream,
            hold: vec![out],
            leases: Vec::new(),
        },
        DispatchMeta {
            target_type: "provider",
            target_id: Some(format!("{eff_plugin_id}:{}", candidate.provider)),
            provider_id: Some(candidate.provider.clone()),
            provider_plugin: Some(eff_plugin_id.to_string()),
            pool: Some(pool),
            billing_mode,
            provider_multiplier,
            zone: local_zone.as_str().to_string(),
            cross_zone_fallback: false,
            upstream_protocol: Some(protocol_str.to_string()),
            translated: false,
            stream,
            pricing: model_pricing,
            context_window: effective_context_cap,
            stream_failure_outcome,
            ..DispatchMeta::default()
        },
    )
}
