use std::sync::Arc;
use std::time::Instant;

use axum::body::Bytes;
use axum::http::{HeaderMap, StatusCode};
use serde_json::{Value, json};
use zenpie_api::{BillingMode, NetworkZone, PeerHealth, TraceHop, federation_headers};
use zenpie_host::bus::PluginError;
use zenpie_host::wasm::Body;

use super::auth::pipeline_error_for;
use super::catalog::is_pure_passthrough_slice;
use super::dispatch::{
    CandidateStep, DispatchMeta, DispatchState, build_base_req_ctx, build_resp_ctx,
    finish_warning_headers, peer_catalog_supports_passthrough, report_candidate_retry_status,
    report_candidate_status, resolve_peer_target_protocol,
};
use super::reasoning::{
    CandidateEffortInput, ResolvedCandidateEffort, resolve_candidate_reasoning_effort,
};
use super::route_resolve::{
    OutcomeArgs, RouteCandidate, ms_since, peer_hop, report_outcome, resolve_peer_forward_headers,
};
use super::telemetry::tap_upstream_served_model;
use super::{rewrite_model_only_body, validate_path_model};
use crate::gateway::pipeline::{
    DROP_RESPONSE_HEADERS, PipelineResponse, header_map_to_wire, iter_wire_headers,
};
use crate::gateway::protocol::{normalize_protocol, normalize_protocol_list, same_protocol};
use crate::gateway::trace::{InFlightGuard, hop};

fn resolve_peer_content_type(
    inbound_headers: &HeaderMap,
    translated_headers: Option<&[Value]>,
) -> axum::http::HeaderValue {
    if let Some(wire_list) = translated_headers {
        for (name, bytes) in iter_wire_headers(wire_list) {
            if name.eq_ignore_ascii_case("content-type")
                && let Ok(hv) = axum::http::HeaderValue::from_bytes(&bytes)
            {
                return hv;
            }
        }
    } else if let Some(hv) = inbound_headers.get(axum::http::header::CONTENT_TYPE) {
        return hv.clone();
    }
    axum::http::HeaderValue::from_static("application/json")
}

pub(super) async fn dispatch_peer_candidate(
    state: &mut DispatchState<'_>,
    candidate: &RouteCandidate,
    has_next: bool,
    guard: Option<&InFlightGuard>,
) -> CandidateStep {
    if state.fed.no_peer_forward {
        return CandidateStep::done(
            pipeline_error_for(
                state.protocol,
                StatusCode::LOOP_DETECTED,
                "federation_hop_limit",
                "不支持多级跳转：不能经远程服务器再次转发到另一台服务器",
            ),
            DispatchMeta {
                target_type: "peer",
                zone: state.local_zone.as_str().to_string(),
                ..DispatchMeta::default()
            },
        );
    }
    let Some(peer_id) = candidate.resolved_peer_id() else {
        return state.fail_hop(
            TraceHop {
                detail: Some("路由候选缺少 peer_id".into()),
                ..hop("peer", "failed")
            },
            StatusCode::BAD_GATEWAY,
            "invalid_peer_candidate",
            "路由候选缺少 peer_id",
            false,
            false,
        );
    };
    let cand_model = candidate.model.as_deref();
    if state.exhausted_peers.contains(peer_id) {
        state.tb.hop(peer_hop(
            peer_id,
            cand_model,
            "skipped",
            Some("对端已回报 X-Zenpie-Exhausted，不重复重试".into()),
        ));
        return CandidateStep::Next;
    }
    let Ok((rec, secret)) = state.s.peer_record_and_key(peer_id) else {
        return state.fail_hop(
            peer_hop(
                peer_id,
                cand_model,
                "failed",
                Some("远程服务器不存在".into()),
            ),
            StatusCode::SERVICE_UNAVAILABLE,
            "peer_unreachable",
            format!("远程服务器 {peer_id} 不存在"),
            false,
            true,
        );
    };
    let peer_zone = NetworkZone::parse_lossy(&rec.zone);
    if !state.caller.allows_zone_env(peer_zone, rec.env.as_deref()) {
        return state.fail_hop(
            peer_hop(
                peer_id,
                cand_model,
                "blocked",
                Some(format!("API Key 不允许安全域 {}", peer_zone.as_str())),
            ),
            StatusCode::FORBIDDEN,
            "zone_not_allowed",
            format!("当前 API Key 不允许访问安全域 {}", peer_zone.as_str()),
            false,
            false,
        );
    }
    let crossing_zone = state.attempted_private_zone && peer_zone == NetworkZone::External;
    let is_private_peer = matches!(peer_zone, NetworkZone::Local | NetworkZone::Intranet);
    let rt = state.s.peers.runtime(peer_id);
    if !rec.enabled || rt.health == PeerHealth::Unreachable {
        return state.fail_hop(
            peer_hop(
                peer_id,
                cand_model,
                "skipped",
                Some(if rec.enabled {
                    "节点不可达（0 ms 快速失败）".into()
                } else {
                    "节点已停用".into()
                }),
            ),
            StatusCode::SERVICE_UNAVAILABLE,
            "peer_unreachable",
            format!(
                "节点 `{peer_id}`（{}）当前不可达",
                rec.env.as_deref().unwrap_or(peer_zone.label())
            ),
            is_private_peer,
            true,
        );
    }
    let eff_model = candidate
        .model
        .as_deref()
        .filter(|m| !m.is_empty())
        .unwrap_or(&state.model)
        .to_string();
    let cand_proto = candidate
        .protocol
        .as_deref()
        .filter(|p| !p.trim().is_empty());
    if state.is_passthrough {
        if let Some(p) = cand_proto
            && !same_protocol(p, state.protocol_str)
        {
            state.tb.hop(peer_hop(
                peer_id,
                cand_model,
                "skipped",
                Some(format!(
                    "透传协议 `{}` 仅允许同协议直通，跳过 `{}` 候选",
                    state.protocol_str,
                    normalize_protocol(p)
                )),
            ));
            return CandidateStep::Next;
        }
        if !peer_catalog_supports_passthrough(&state.s, peer_id, &eff_model, state.protocol_str) {
            state.tb.hop(peer_hop(
                peer_id,
                cand_model,
                "skipped",
                Some(format!(
                    "对端目录模型 `{eff_model}` 不支持透传协议 `{}`",
                    state.protocol_str
                )),
            ));
            return CandidateStep::Next;
        }
    } else {
        if let Some(p) = cand_proto
            && zenpie_core::router::is_passthrough_only_protocol(p)
        {
            state.tb.hop(peer_hop(
                peer_id,
                cand_model,
                "skipped",
                Some(format!(
                    "对话协议 `{}` 不能转换至透传协议 `{}`",
                    state.protocol_str,
                    normalize_protocol(p)
                )),
            ));
            return CandidateStep::Next;
        }
        if let Some((_, cat)) = state.s.peers.catalogs().get(peer_id)
            && let Some(entry) = cat.models.iter().find(|m| m.id == eff_model)
            && is_pure_passthrough_slice(&normalize_protocol_list(
                entry.protocols.iter().map(String::as_str),
            ))
        {
            state.tb.hop(peer_hop(
                peer_id,
                cand_model,
                "skipped",
                Some(format!(
                    "对端模型 `{eff_model}` 为纯透传模型，不支持对话协议 `{}`",
                    state.protocol_str
                )),
            ));
            return CandidateStep::Next;
        }
    }
    state.attempted_any_candidate = true;
    if let Some(g) = guard {
        g.set_target(Some(peer_id), Some(&eff_model), state.s.now_ms());
    }
    let peer_target_protocol = if state.is_passthrough {
        state.protocol_str.to_string()
    } else {
        resolve_peer_target_protocol(
            &state.s,
            peer_id,
            &eff_model,
            candidate.protocol.as_deref(),
            state.protocol_str,
            &state.translatable_protocols,
        )
    };
    let needs_peer_translation = !same_protocol(state.protocol_str, &peer_target_protocol);
    if needs_peer_translation && !candidate.allow_protocol_translation {
        return state.fail_hop(
            peer_hop(
                peer_id,
                cand_model,
                "blocked",
                Some("该路由候选已禁用跨协议转换".into()),
            ),
            StatusCode::BAD_REQUEST,
            "protocol_translation_disabled",
            "该路由候选已禁用跨协议转换",
            is_private_peer,
            false,
        );
    }
    let peer_inject_effort = if !state.is_passthrough && !state.route_reasoning_efforts.is_empty() {
        let (peer_known, peer_efforts, peer_default) =
            state.s.peers.with_peer_catalog(peer_id, |cat| {
                cat.and_then(|c| c.models.iter().find(|m| m.id == eff_model))
                    .map(|m| {
                        (
                            true,
                            m.reasoning_efforts.clone(),
                            m.default_reasoning_effort.clone(),
                        )
                    })
                    .unwrap_or((false, Vec::new(), None))
            });
        let policy_effort = state
            .cfg_snapshot
            .model_policy
            .reasoning_effort_for_agent(state.effective_agent);
        let ResolvedCandidateEffort { inject, trace, .. } =
            resolve_candidate_reasoning_effort(CandidateEffortInput {
                inbound_effort: state.inbound_effort.as_deref(),
                policy_effort,
                model_known: peer_known,
                model_disables_reasoning: false,
                model_efforts: &peer_efforts,
                model_default_effort: peer_default.as_deref(),
                cached_clamp: None,
                route_efforts: &state.route_reasoning_efforts,
            });
        state.tb.trace.reasoning_effort = trace;
        inject
    } else {
        None
    };
    let (target_url, peer_body, peer_translated_headers, peer_translated) =
        if needs_peer_translation {
            let mut req_ctx = build_base_req_ctx(
                &state.fed.request_id,
                (state.protocol_str, &peer_target_protocol),
                (&state.model, &eff_model),
                state.stream,
                &state.cfg_snapshot.protocol.lossy_mode,
                state.effective_agent,
            );
            if let Some(ref eff) = peer_inject_effort {
                req_ctx["reasoning_effort"] = json!(eff);
            }
            let translated = match state
                .s
                .protocol
                .translate_request(
                    &state.s,
                    &state.ctx,
                    crate::gateway::protocol::TranslateRequestInput {
                        req_ctx,
                        method: "POST",
                        url: state.path,
                        headers: state.forward.clone(),
                        body: state.body.clone(),
                        timeout_ms: state.fed.budget.as_millis() as u64,
                    },
                )
                .await
            {
                Ok(t) => t,
                Err(err) => {
                    return state.fail_translation_err(
                        peer_hop(peer_id, cand_model, "failed", None),
                        &peer_target_protocol,
                        err,
                        is_private_peer,
                    );
                }
            };
            let crate::gateway::protocol::TranslatedRequest {
                lease,
                url: translated_path,
                headers: translated_headers,
                body: translated_body,
                meta: req_meta,
                warnings: req_warnings,
                _hold: req_hold,
            } = translated;
            const MAX_TRANSLATED_REQUEST_BYTES: usize = 16 * 1024 * 1024;
            let body_bytes = match translated_body
                .collect_limited(MAX_TRANSLATED_REQUEST_BYTES)
                .await
            {
                Ok(b) => b,
                Err(e) => {
                    return state.fail_hop(
                        TraceHop {
                            upstream_protocol: Some(peer_target_protocol.clone()),
                            translated: true,
                            ..peer_hop(peer_id, cand_model, "failed", Some(e.message.clone()))
                        },
                        StatusCode::BAD_GATEWAY,
                        "translation_failed",
                        e.message,
                        is_private_peer,
                        false,
                    );
                }
            };
            drop(req_hold);
            (
                format!(
                    "{}{translated_path}",
                    rec.inference_url.trim_end_matches('/')
                ),
                Bytes::from(body_bytes),
                Some(translated_headers),
                Some((lease, req_meta, req_warnings)),
            )
        } else {
            let (peer_path, fallback_body) = match state.path_target {
                Some(g) => {
                    if let Err(reason) = validate_path_model(&eff_model) {
                        return state.fail_hop(
                            peer_hop(peer_id, cand_model, "failed", Some(reason.to_string())),
                            StatusCode::BAD_GATEWAY,
                            "invalid_candidate_model",
                            format!("路由候选模型 `{eff_model}` 不合法：{reason}"),
                            is_private_peer,
                            false,
                        );
                    }
                    (g.canonical_path(&eff_model), state.body.clone())
                }
                None => (
                    state.path.to_string(),
                    rewrite_model_only_body(
                        &state.body,
                        state.raw_body_model.as_deref(),
                        &eff_model,
                    ),
                ),
            };
            let peer_body = if let Some(ref eff) = peer_inject_effort {
                let prep_ctx = json!({
                    "schema_version": 1,
                    "request_id": state.fed.request_id,
                    "protocol": state.protocol_str,
                    "from_protocol": state.protocol_str,
                    "to_protocol": peer_target_protocol,
                    "inbound_model": state.model,
                    "upstream_model": eff_model,
                    "stream": state.stream,
                    "rewrite_model_field": state.path_target.is_none(),
                    "reasoning_effort": eff,
                });
                match state
                    .s
                    .protocol
                    .call_request_control_op(
                        &state.s,
                        &state.ctx,
                        crate::gateway::protocol::ControlRequestInput {
                            op: "prepare-same-protocol",
                            req_ctx: prep_ctx,
                            url: &peer_path,
                            headers: state.forward.clone(),
                            body: state.body.clone(),
                        },
                    )
                    .await
                {
                    Ok(Some(out)) if !out.body.is_empty() => out.body,
                    _ => fallback_body,
                }
            } else {
                fallback_body
            };
            (
                format!("{}{peer_path}", rec.inference_url.trim_end_matches('/')),
                peer_body,
                None,
                None,
            )
        };

    let client =
        match state
            .s
            .peers
            .get_or_build_client(&state.s.dirs, &state.cfg_snapshot.net, &rec)
        {
            Ok(c) => c,
            Err(e) => {
                return state.fail_hop(
                    peer_hop(peer_id, cand_model, "failed", Some(e.to_string())),
                    StatusCode::BAD_GATEWAY,
                    "peer_client_error",
                    e.to_string(),
                    is_private_peer,
                    true,
                );
            }
        };
    let via_val = if state.fed.via.is_empty() {
        state.s.instance_id().to_string()
    } else {
        format!("{},{}", state.fed.via.join(","), state.s.instance_id())
    };
    let content_type = resolve_peer_content_type(state.headers, peer_translated_headers.as_deref());
    let mut builder = client
        .post(&target_url)
        .header("authorization", format!("Bearer {secret}"))
        .header("content-type", content_type)
        .header(federation_headers::VIA, via_val)
        .header(federation_headers::HOPS_REMAINING, "0")
        .header(federation_headers::REQUEST_ID, &state.fed.request_id)
        .header(
            federation_headers::DEADLINE_MS,
            state.fed.budget.as_millis().to_string(),
        )
        .timeout(state.fed.budget);
    for (k, v) in [
        (federation_headers::AGENT, state.effective_agent),
        (
            federation_headers::PURPOSE,
            state.fed.purpose_hint.as_deref(),
        ),
        (
            federation_headers::SUBAGENT,
            state.fed.subagent_hint.as_deref(),
        ),
        (
            federation_headers::PARENT_AGENT,
            state.fed.parent_agent_hint.as_deref(),
        ),
        (
            federation_headers::SESSION,
            state.fed.session_hint.as_deref(),
        ),
        (
            federation_headers::SEARCHING,
            state.is_recursive_search.then_some("1"),
        ),
    ] {
        if let Some(val) = v {
            builder = builder.header(k, val);
        }
    }
    let peer_context_window = state.s.peers.with_peer_catalog(peer_id, |cat| {
        cat.and_then(|c| c.models.iter().find(|m| m.id == eff_model))
            .and_then(|m| m.limit.as_ref())
            .and_then(|l| l.context)
            .filter(|&v| v > 0)
    });
    let peer_context_window = state
        .cfg_snapshot
        .model_policy
        .cap_context(state.effective_agent, peer_context_window)
        .or(peer_context_window);
    let peer_pricing = crate::gateway::routing::resolve_effective_pricing_json(
        &state.cfg_snapshot,
        Some(peer_id),
        &eff_model,
        crate::gateway::routing::lookup_fallback_model_pricing(
            &state.s,
            &state.cfg_snapshot,
            &eff_model,
        ),
    );
    let peer_multiplier = state
        .cfg_snapshot
        .pricing_overrides
        .provider_multiplier(peer_id);
    let peer_billing_mode = if peer_zone == NetworkZone::Local {
        BillingMode::Local
    } else {
        BillingMode::Payg
    };
    let extra_auth_headers: Vec<String> = state
        .s
        .protocol
        .cached_table()
        .map(|t| t.all_auth_headers.clone())
        .unwrap_or_default();
    for (hn, hv) in resolve_peer_forward_headers(
        state.headers,
        peer_translated_headers.as_deref(),
        &extra_auth_headers,
    ) {
        builder = builder.header(hn, hv);
    }
    if crossing_zone {
        state.tb.trace.cross_zone_fallback = true;
        tracing::warn!(peer = %peer_id, req_id = %state.fed.request_id, "触发跨安全域回退：本机/内网候选失败后转发到远端节点");
    }

    let t0 = Instant::now();
    let resp = match builder.body(peer_body).send().await {
        Ok(r) => r,
        Err(e) => {
            state.s.peers.record_outcome(
                peer_id,
                PeerHealth::Unreachable,
                None,
                Some(format!("转发失败：{e}")),
            );
            let clear = !has_next;
            if clear {
                state.cleared_affinity = true;
            }
            report_outcome(
                &state.s,
                candidate,
                &state.outcome_session,
                OutcomeArgs {
                    ok: false,
                    detail: "peer_unreachable",
                    status: None,
                    error_code: Some("device-unavailable"),
                    affinity_break: true,
                    failover_rebind: false,
                    clear_affinity: clear,
                },
            )
            .await;
            return state.fail_hop(
                TraceHop {
                    latency_ms: ms_since(t0),
                    ..peer_hop(
                        peer_id,
                        cand_model,
                        "failed",
                        Some(format!("转发失败：{e}")),
                    )
                },
                StatusCode::SERVICE_UNAVAILABLE,
                "peer_unreachable",
                format!("远程服务器 `{peer_id}` 不可达：{e}"),
                is_private_peer,
                true,
            );
        }
    };

    let latency = t0.elapsed().as_millis() as u64;
    let status = resp.status();
    let exhausted = resp
        .headers()
        .get(federation_headers::EXHAUSTED)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.eq_ignore_ascii_case("true"));
    if exhausted {
        state.exhausted_peers.insert(peer_id.to_string());
    }
    let status_u16 = status.as_u16();
    let should_failover =
        matches!(status_u16, 401 | 402 | 403 | 404 | 429) || status.is_server_error();
    if should_failover && has_next {
        state.s.peers.record_outcome(
            peer_id,
            PeerHealth::Degraded,
            Some(latency),
            Some(format!("HTTP {status_u16}")),
        );
        return report_candidate_retry_status(
            state,
            candidate,
            status_u16,
            "peer status",
            TraceHop {
                status: Some(status_u16),
                latency_ms: latency,
                upstream_protocol: needs_peer_translation.then(|| peer_target_protocol.clone()),
                translated: needs_peer_translation,
                ..peer_hop(peer_id, cand_model, "failed", None)
            },
            is_private_peer,
        )
        .await;
    }
    if status.is_success() {
        state
            .s
            .peers
            .record_outcome(peer_id, PeerHealth::Online, Some(latency), None);
    } else if status.is_server_error() || status == StatusCode::TOO_MANY_REQUESTS {
        state.s.peers.record_outcome(
            peer_id,
            PeerHealth::Degraded,
            Some(latency),
            Some(format!("HTTP {status_u16}")),
        );
    }
    report_candidate_status(
        &state.s,
        candidate,
        &state.outcome_session,
        status_u16,
        "peer",
        state.had_target_failure,
    )
    .await;

    let mut out_headers = HeaderMap::new();
    for (k, v) in resp.headers() {
        if !DROP_RESPONSE_HEADERS
            .iter()
            .any(|d| d.eq_ignore_ascii_case(k.as_str()))
        {
            out_headers.append(k.clone(), v.clone());
        }
    }
    let is_ok = status.is_success();
    let (tx, body_stream) = Body::channel(zenpie_host::wasm::PIPE_CAPACITY);
    let mut resp = resp;
    let (shared_stream, cand_stream, sess_stream) = (
        Arc::clone(&state.s),
        candidate.clone(),
        state.outcome_session.clone(),
    );
    tokio::spawn(async move {
        loop {
            let item = tokio::select! {
                biased;
                () = tx.closed() => return,
                chunk = resp.chunk() => match chunk.transpose() {
                    Some(item) => item,
                    None => return,
                },
            };
            match item {
                Ok(chunk) => {
                    if tx.send(Ok(chunk)).await.is_err() {
                        return;
                    }
                }
                Err(e) => {
                    let _ = tx.send(Err(PluginError::internal(e.to_string()))).await;
                    if is_ok {
                        report_outcome(
                            &shared_stream,
                            &cand_stream,
                            &sess_stream,
                            OutcomeArgs {
                                ok: false,
                                detail: "stream_interrupted",
                                status: None,
                                error_code: Some("device-unavailable"),
                                affinity_break: true,
                                failover_rebind: false,
                                clear_affinity: true,
                            },
                        )
                        .await;
                    }
                    return;
                }
            }
        }
    });

    if let Some((lease, req_meta, mut warnings)) = peer_translated {
        let resp_ctx = build_resp_ctx(
            &state.fed.request_id,
            (&peer_target_protocol, state.protocol_str),
            (&state.model, &eff_model),
            state.stream && is_ok,
            &state.cfg_snapshot.protocol.lossy_mode,
            !is_ok,
            req_meta.as_ref(),
        );
        let target_telemetry_spec = state
            .s
            .protocol
            .telemetry_spec(&state.s, &peer_target_protocol)
            .await;
        let (body_stream, upstream_served_model) =
            tap_upstream_served_model(body_stream, target_telemetry_spec).await;
        let mut tr = match state
            .s
            .protocol
            .translate_response(
                lease,
                &state.ctx,
                crate::gateway::protocol::TranslateResponseInput {
                    resp_ctx,
                    status: status_u16,
                    headers: header_map_to_wire(&out_headers, false, &[]),
                    body: body_stream,
                    drop_headers: DROP_RESPONSE_HEADERS,
                },
            )
            .await
        {
            Ok(tr) => tr,
            Err(e) => {
                return state.fail_hop(
                    TraceHop {
                        status: Some(status_u16),
                        latency_ms: latency,
                        upstream_protocol: Some(peer_target_protocol),
                        translated: true,
                        ..peer_hop(
                            peer_id,
                            cand_model,
                            "failed",
                            Some(format!("protocol_translation_failed: {}", e.message())),
                        )
                    },
                    StatusCode::BAD_GATEWAY,
                    "translation_failed",
                    e.message(),
                    is_private_peer,
                    true,
                );
            }
        };
        finish_warning_headers(
            &mut tr.headers,
            &mut warnings,
            tr.warnings,
            state.cfg_snapshot.protocol.expose_warning_header,
        );
        state.tb.trace.actual_model = Some(eff_model);
        state.tb.hop(TraceHop {
            status: Some(tr.status),
            latency_ms: latency,
            upstream_protocol: Some(peer_target_protocol.clone()),
            translated: true,
            translation_warnings: warnings,
            ..peer_hop(
                peer_id,
                cand_model,
                if tr.status < 400 { "ok" } else { "failed" },
                exhausted.then(|| "远程服务器暂无可用密钥".to_string()),
            )
        });
        return CandidateStep::done(
            PipelineResponse {
                status: StatusCode::from_u16(tr.status).unwrap_or(StatusCode::BAD_GATEWAY),
                headers: tr.headers,
                body: tr.body,
                hold: tr.hold_output.into_iter().collect(),
                leases: tr.hold_lease.into_iter().collect(),
            },
            DispatchMeta {
                target_type: "peer",
                target_id: Some(peer_id.to_string()),
                provider_id: Some(peer_id.to_string()),
                billing_mode: peer_billing_mode,
                provider_multiplier: peer_multiplier,
                zone: peer_zone.as_str().to_string(),
                cross_zone_fallback: crossing_zone,
                upstream_protocol: Some(peer_target_protocol),
                translated: true,
                stream: state.stream,
                pricing: peer_pricing,
                context_window: peer_context_window,
                upstream_served_model: Some(upstream_served_model),
                ..DispatchMeta::default()
            },
        );
    }

    state.tb.trace.actual_model = Some(eff_model);
    state.tb.hop(TraceHop {
        status: Some(status_u16),
        latency_ms: latency,
        ..peer_hop(
            peer_id,
            cand_model,
            if is_ok { "ok" } else { "failed" },
            exhausted.then(|| "远程服务器暂无可用密钥".to_string()),
        )
    });
    CandidateStep::done(
        PipelineResponse {
            status,
            headers: out_headers,
            body: body_stream,
            hold: Vec::new(),
            leases: Vec::new(),
        },
        DispatchMeta {
            target_type: "peer",
            target_id: Some(peer_id.to_string()),
            provider_id: Some(peer_id.to_string()),
            billing_mode: peer_billing_mode,
            provider_multiplier: peer_multiplier,
            zone: peer_zone.as_str().to_string(),
            cross_zone_fallback: crossing_zone,
            upstream_protocol: Some(state.protocol_str.to_string()),
            translated: false,
            stream: state.stream,
            pricing: peer_pricing,
            context_window: peer_context_window,
            ..DispatchMeta::default()
        },
    )
}
