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
    CandidateStep, DispatchMeta, DispatchState, peer_catalog_supports_passthrough,
    resolve_peer_target_protocol,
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
use crate::gateway::protocol::{
    TranslationError, attach_warning_header, normalize_protocol, normalize_protocol_list,
    same_protocol,
};
use crate::gateway::routing::should_break_affinity;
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
    let DispatchState {
        ref s,
        ref cfg_snapshot,
        ref local_zone,
        is_passthrough,
        caller,
        fed,
        effective_agent,
        headers,
        ref body,
        ref raw_body_model,
        is_recursive_search,
        ref inbound_effort,
        ref route_reasoning_efforts,
        protocol,
        protocol_str,
        ref translatable_protocols,
        path,
        path_target,
        ref model,
        stream,
        ref forward,
        ref ctx,
        ref outcome_session,
        ref mut last,
        ref mut attempted_private_zone,
        ref mut exhausted_peers,
        ref mut had_target_failure,
        ref mut had_affinity_breaking_failure,
        ref mut cleared_affinity,
        ref mut attempted_any_candidate,
        ref mut tb,
        ..
    } = *state;
    let raw_body_model = raw_body_model.as_deref();
    let default_meta = DispatchMeta {
        zone: local_zone.as_str().to_string(),
        ..DispatchMeta::default()
    };
    if fed.no_peer_forward {
        return CandidateStep::done(
            pipeline_error_for(
                protocol,
                StatusCode::LOOP_DETECTED,
                "federation_hop_limit",
                "不支持多级跳转：不能经远程服务器再次转发到另一台服务器",
            ),
            DispatchMeta {
                target_type: "peer",
                ..default_meta
            },
        );
    }
    let Some(peer_id) = candidate.resolved_peer_id() else {
        tb.hop(TraceHop {
            detail: Some("路由候选缺少 peer_id".into()),
            ..hop("peer", "failed")
        });
        *last = Some(pipeline_error_for(
            protocol,
            StatusCode::BAD_GATEWAY,
            "invalid_peer_candidate",
            "路由候选缺少 peer_id",
        ));
        return CandidateStep::Next;
    };
    let cand_model = candidate.model.as_deref();
    if exhausted_peers.contains(peer_id) {
        tb.hop(peer_hop(
            peer_id,
            cand_model,
            "skipped",
            Some("对端已回报 X-Zenpie-Exhausted，不重复重试".into()),
        ));
        return CandidateStep::Next;
    }
    let Ok((rec, secret)) = s.peer_record_and_key(peer_id) else {
        *had_target_failure = true;
        *had_affinity_breaking_failure = true;
        tb.hop(peer_hop(
            peer_id,
            cand_model,
            "failed",
            Some("远程服务器不存在".into()),
        ));
        *last = Some(pipeline_error_for(
            protocol,
            StatusCode::SERVICE_UNAVAILABLE,
            "peer_unreachable",
            format!("远程服务器 {peer_id} 不存在"),
        ));
        return CandidateStep::Next;
    };
    let peer_zone = NetworkZone::parse_lossy(&rec.zone);
    if !caller.allows_zone_env(peer_zone, rec.env.as_deref()) {
        tb.hop(peer_hop(
            peer_id,
            cand_model,
            "blocked",
            Some(format!("API Key 不允许安全域 {}", peer_zone.as_str())),
        ));
        *last = Some(pipeline_error_for(
            protocol,
            StatusCode::FORBIDDEN,
            "zone_not_allowed",
            format!("当前 API Key 不允许访问安全域 {}", peer_zone.as_str()),
        ));
        return CandidateStep::Next;
    }
    let crossing_zone = *attempted_private_zone && peer_zone == NetworkZone::External;
    let is_private_peer = matches!(peer_zone, NetworkZone::Local | NetworkZone::Intranet);
    let rt = s.peers.runtime(peer_id);
    if !rec.enabled || rt.health == PeerHealth::Unreachable {
        *had_target_failure = true;
        *had_affinity_breaking_failure = true;
        if is_private_peer {
            *attempted_private_zone = true;
        }
        tb.hop(peer_hop(
            peer_id,
            cand_model,
            "skipped",
            Some(if rec.enabled {
                "节点不可达（0 ms 快速失败）".into()
            } else {
                "节点已停用".into()
            }),
        ));
        *last = Some(pipeline_error_for(
            protocol,
            StatusCode::SERVICE_UNAVAILABLE,
            "peer_unreachable",
            format!(
                "节点 `{peer_id}`（{}）当前不可达",
                rec.env.as_deref().unwrap_or(peer_zone.label())
            ),
        ));
        return CandidateStep::Next;
    }
    let eff_model = candidate
        .model
        .as_deref()
        .filter(|m| !m.is_empty())
        .unwrap_or(model);
    if is_passthrough {
        if let Some(p) = candidate
            .protocol
            .as_deref()
            .filter(|p| !p.trim().is_empty())
            && !same_protocol(p, protocol_str)
        {
            tb.hop(peer_hop(
                peer_id,
                cand_model,
                "skipped",
                Some(format!(
                    "透传协议 `{protocol_str}` 仅允许同协议直通，跳过 `{}` 候选",
                    normalize_protocol(p)
                )),
            ));
            return CandidateStep::Next;
        }
        if !peer_catalog_supports_passthrough(s, peer_id, eff_model, protocol_str) {
            tb.hop(peer_hop(
                peer_id,
                cand_model,
                "skipped",
                Some(format!(
                    "对端目录模型 `{eff_model}` 不支持透传协议 `{protocol_str}`"
                )),
            ));
            return CandidateStep::Next;
        }
    } else {
        if let Some(p) = candidate
            .protocol
            .as_deref()
            .filter(|p| !p.trim().is_empty())
            && zenpie_core::router::is_passthrough_only_protocol(p)
        {
            tb.hop(peer_hop(
                peer_id,
                cand_model,
                "skipped",
                Some(format!(
                    "对话协议 `{protocol_str}` 不能转换至透传协议 `{}`",
                    normalize_protocol(p)
                )),
            ));
            return CandidateStep::Next;
        }
        if let Some((_, cat)) = s.peers.catalogs().get(peer_id)
            && let Some(entry) = cat.models.iter().find(|m| m.id == eff_model)
            && is_pure_passthrough_slice(&normalize_protocol_list(
                entry.protocols.iter().map(String::as_str),
            ))
        {
            tb.hop(peer_hop(
                peer_id,
                cand_model,
                "skipped",
                Some(format!(
                    "对端模型 `{eff_model}` 为纯透传模型，不支持对话协议 `{protocol_str}`"
                )),
            ));
            return CandidateStep::Next;
        }
    }
    *attempted_any_candidate = true;
    if let Some(g) = guard {
        g.set_target(Some(peer_id), Some(eff_model), s.now_ms());
    }
    let peer_target_protocol = if is_passthrough {
        protocol_str.to_string()
    } else {
        resolve_peer_target_protocol(
            s,
            peer_id,
            eff_model,
            candidate.protocol.as_deref(),
            protocol_str,
            translatable_protocols,
        )
    };
    let needs_peer_translation = !same_protocol(protocol_str, &peer_target_protocol);
    if needs_peer_translation && !candidate.allow_protocol_translation {
        if is_private_peer {
            *attempted_private_zone = true;
        }
        tb.hop(peer_hop(
            peer_id,
            cand_model,
            "blocked",
            Some("该路由候选已禁用跨协议转换".into()),
        ));
        *last = Some(pipeline_error_for(
            protocol,
            StatusCode::BAD_REQUEST,
            "protocol_translation_disabled",
            "该路由候选已禁用跨协议转换",
        ));
        return CandidateStep::Next;
    }
    let peer_inject_effort = if !is_passthrough && !route_reasoning_efforts.is_empty() {
        let (peer_known, peer_efforts, peer_default) = s.peers.with_peer_catalog(peer_id, |cat| {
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
        let policy_effort = cfg_snapshot
            .model_policy
            .reasoning_effort_for_agent(effective_agent);
        let ResolvedCandidateEffort { inject, trace, .. } =
            resolve_candidate_reasoning_effort(CandidateEffortInput {
                inbound_effort: inbound_effort.as_deref(),
                policy_effort,
                model_known: peer_known,
                model_disables_reasoning: false,
                model_efforts: &peer_efforts,
                model_default_effort: peer_default.as_deref(),
                cached_clamp: None,
                route_efforts: route_reasoning_efforts,
            });
        tb.trace.reasoning_effort = trace;
        inject
    } else {
        None
    };
    let (target_url, peer_body, peer_translated_headers, peer_translated) =
        if needs_peer_translation {
            let mut req_ctx = json!({
                "schema_version": 1,
                "request_id": fed.request_id,
                "from_protocol": protocol_str,
                "to_protocol": peer_target_protocol,
                "inbound_model": model,
                "upstream_model": eff_model,
                "stream": stream,
                "lossy_mode": cfg_snapshot.protocol.lossy_mode,
                "agent_id": effective_agent,
            });
            if let Some(ref eff) = peer_inject_effort {
                req_ctx["reasoning_effort"] = json!(eff);
            }
            let translated = match s
                .protocol
                .translate_request(
                    s,
                    ctx,
                    crate::gateway::protocol::TranslateRequestInput {
                        req_ctx,
                        method: "POST",
                        url: path,
                        headers: forward.clone(),
                        body: body.clone(),
                        timeout_ms: fed.budget.as_millis() as u64,
                    },
                )
                .await
            {
                Ok(t) => t,
                Err(TranslationError::PluginRequired(msg)) => {
                    if is_private_peer {
                        *attempted_private_zone = true;
                    }
                    tb.hop(TraceHop {
                        upstream_protocol: Some(peer_target_protocol.clone()),
                        translated: true,
                        ..peer_hop(peer_id, cand_model, "failed", Some(msg.clone()))
                    });
                    *last = Some(pipeline_error_for(
                        protocol,
                        StatusCode::SERVICE_UNAVAILABLE,
                        "protocol_plugin_required",
                        msg,
                    ));
                    return CandidateStep::Next;
                }
                Err(TranslationError::Rejected(msg)) => {
                    if is_private_peer {
                        *attempted_private_zone = true;
                    }
                    tb.hop(TraceHop {
                        upstream_protocol: Some(peer_target_protocol.clone()),
                        translated: true,
                        ..peer_hop(peer_id, cand_model, "failed", Some(msg.clone()))
                    });
                    *last = Some(pipeline_error_for(
                        protocol,
                        StatusCode::BAD_REQUEST,
                        "unsupported_feature",
                        msg,
                    ));
                    return CandidateStep::Next;
                }
                Err(TranslationError::Failed(msg)) => {
                    if is_private_peer {
                        *attempted_private_zone = true;
                    }
                    tb.hop(TraceHop {
                        upstream_protocol: Some(peer_target_protocol.clone()),
                        translated: true,
                        ..peer_hop(
                            peer_id,
                            cand_model,
                            "failed",
                            Some(format!("protocol_translation_failed: {msg}")),
                        )
                    });
                    *last = Some(pipeline_error_for(
                        protocol,
                        StatusCode::BAD_GATEWAY,
                        "translation_failed",
                        msg,
                    ));
                    return CandidateStep::Next;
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
            let body_bytes = match translated_body.collect().await {
                Ok(b) => b,
                Err(e) => {
                    if is_private_peer {
                        *attempted_private_zone = true;
                    }
                    tb.hop(TraceHop {
                        upstream_protocol: Some(peer_target_protocol.clone()),
                        translated: true,
                        ..peer_hop(peer_id, cand_model, "failed", Some(e.message.clone()))
                    });
                    *last = Some(pipeline_error_for(
                        protocol,
                        StatusCode::BAD_GATEWAY,
                        "translation_failed",
                        e.message,
                    ));
                    return CandidateStep::Next;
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
            let (peer_path, fallback_body) = match path_target {
                Some(g) => {
                    if let Err(reason) = validate_path_model(eff_model) {
                        if is_private_peer {
                            *attempted_private_zone = true;
                        }
                        tb.hop(peer_hop(
                            peer_id,
                            cand_model,
                            "failed",
                            Some(reason.to_string()),
                        ));
                        *last = Some(pipeline_error_for(
                            protocol,
                            StatusCode::BAD_GATEWAY,
                            "invalid_candidate_model",
                            format!("路由候选模型 `{eff_model}` 不合法：{reason}"),
                        ));
                        return CandidateStep::Next;
                    }
                    (g.canonical_path(eff_model), body.clone())
                }
                None => (
                    path.to_string(),
                    rewrite_model_only_body(body, raw_body_model, eff_model),
                ),
            };
            let peer_body = if let Some(ref eff) = peer_inject_effort {
                let prep_ctx = json!({
                    "schema_version": 1,
                    "request_id": fed.request_id,
                    "protocol": protocol_str,
                    "from_protocol": protocol_str,
                    "to_protocol": peer_target_protocol,
                    "inbound_model": model,
                    "upstream_model": eff_model,
                    "stream": stream,
                    "rewrite_model_field": path_target.is_none(),
                    "reasoning_effort": eff,
                });
                match s
                    .protocol
                    .call_request_control_op(
                        s,
                        ctx,
                        crate::gateway::protocol::ControlRequestInput {
                            op: "prepare-same-protocol",
                            req_ctx: prep_ctx,
                            url: &peer_path,
                            headers: forward.clone(),
                            body: body.clone(),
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
    let client = match s
        .peers
        .get_or_build_client(&s.dirs, &cfg_snapshot.net, &rec)
    {
        Ok(c) => c,
        Err(e) => {
            *had_target_failure = true;
            *had_affinity_breaking_failure = true;
            if is_private_peer {
                *attempted_private_zone = true;
            }
            tb.hop(peer_hop(peer_id, cand_model, "failed", Some(e.to_string())));
            *last = Some(pipeline_error_for(
                protocol,
                StatusCode::BAD_GATEWAY,
                "peer_client_error",
                e.to_string(),
            ));
            return CandidateStep::Next;
        }
    };
    let via_val = if fed.via.is_empty() {
        s.instance_id().to_string()
    } else {
        format!("{},{}", fed.via.join(","), s.instance_id())
    };
    let content_type = resolve_peer_content_type(headers, peer_translated_headers.as_deref());
    let mut builder = client
        .post(&target_url)
        .header("authorization", format!("Bearer {secret}"))
        .header("content-type", content_type)
        .header(federation_headers::VIA, via_val)
        .header(federation_headers::HOPS_REMAINING, "0")
        .header(federation_headers::REQUEST_ID, &fed.request_id)
        .header(
            federation_headers::DEADLINE_MS,
            fed.budget.as_millis().to_string(),
        )
        .timeout(fed.budget);
    if let Some(ag) = effective_agent {
        builder = builder.header(federation_headers::AGENT, ag);
    }
    if let Some(ref p) = fed.purpose_hint {
        builder = builder.header(federation_headers::PURPOSE, p);
    }
    if let Some(ref sub) = fed.subagent_hint {
        builder = builder.header(federation_headers::SUBAGENT, sub);
    }
    if let Some(ref pa) = fed.parent_agent_hint {
        builder = builder.header(federation_headers::PARENT_AGENT, pa);
    }
    if let Some(ref sess) = fed.session_hint {
        builder = builder.header(federation_headers::SESSION, sess);
    }
    if is_recursive_search {
        builder = builder.header(federation_headers::SEARCHING, "1");
    }
    let peer_context_window = s.peers.with_peer_catalog(peer_id, |cat| {
        cat.and_then(|c| c.models.iter().find(|m| m.id == eff_model))
            .and_then(|m| m.limit.as_ref())
            .and_then(|l| l.context)
            .filter(|&v| v > 0)
    });
    let peer_context_window = cfg_snapshot
        .model_policy
        .cap_context(effective_agent, peer_context_window)
        .or(peer_context_window);
    let peer_pricing = crate::gateway::routing::resolve_effective_pricing_json(
        cfg_snapshot,
        Some(peer_id),
        eff_model,
        crate::gateway::routing::lookup_fallback_model_pricing(s, cfg_snapshot, eff_model),
    );
    let peer_multiplier = cfg_snapshot.pricing_overrides.provider_multiplier(peer_id);
    let peer_billing_mode = if peer_zone == NetworkZone::Local {
        BillingMode::Local
    } else {
        BillingMode::Payg
    };
    let extra_auth_headers: Vec<String> = s
        .protocol
        .cached_table()
        .map(|t| t.all_auth_headers.clone())
        .unwrap_or_default();
    for (hn, hv) in resolve_peer_forward_headers(
        headers,
        peer_translated_headers.as_deref(),
        &extra_auth_headers,
    ) {
        builder = builder.header(hn, hv);
    }
    if crossing_zone {
        tb.trace.cross_zone_fallback = true;
        tracing::warn!(peer = %peer_id, req_id = %fed.request_id, "触发跨安全域回退：本机/内网候选失败后转发到远端节点");
    }
    let t0 = Instant::now();
    match builder.body(peer_body).send().await {
        Ok(resp) => {
            let latency = t0.elapsed().as_millis() as u64;
            let status = resp.status();
            let exhausted = resp
                .headers()
                .get(federation_headers::EXHAUSTED)
                .and_then(|v| v.to_str().ok())
                .is_some_and(|v| v.eq_ignore_ascii_case("true"));
            if exhausted {
                exhausted_peers.insert(peer_id.to_string());
            }
            if (status == StatusCode::TOO_MANY_REQUESTS
                || status == StatusCode::PAYMENT_REQUIRED
                || status == StatusCode::UNAUTHORIZED
                || status == StatusCode::FORBIDDEN
                || status == StatusCode::NOT_FOUND
                || status.is_server_error())
                && has_next
            {
                *had_target_failure = true;
                *had_affinity_breaking_failure = true;
                if is_private_peer {
                    *attempted_private_zone = true;
                }
                s.peers.record_outcome(
                    peer_id,
                    PeerHealth::Degraded,
                    Some(latency),
                    Some(format!("HTTP {}", status.as_u16())),
                );
                tb.hop(TraceHop {
                    status: Some(status.as_u16()),
                    latency_ms: latency,
                    upstream_protocol: needs_peer_translation.then(|| peer_target_protocol.clone()),
                    translated: needs_peer_translation,
                    ..peer_hop(peer_id, cand_model, "failed", None)
                });
                report_outcome(
                    s,
                    candidate,
                    outcome_session,
                    OutcomeArgs {
                        ok: false,
                        detail: &format!("peer status {}", status.as_u16()),
                        status: Some(status.as_u16()),
                        error_code: None,
                        affinity_break: true,
                        failover_rebind: false,
                        clear_affinity: false,
                    },
                )
                .await;
                return CandidateStep::Next;
            }
            if status.is_success() {
                s.peers
                    .record_outcome(peer_id, PeerHealth::Online, Some(latency), None);
            } else if status.is_server_error() || status == StatusCode::TOO_MANY_REQUESTS {
                s.peers.record_outcome(
                    peer_id,
                    PeerHealth::Degraded,
                    Some(latency),
                    Some(format!("HTTP {}", status.as_u16())),
                );
            }
            let is_ok = status.is_success();
            let aff_break = !is_ok && should_break_affinity(Some(status.as_u16()), None);
            let clear = aff_break;
            let rebind = is_ok && *had_target_failure;
            if is_ok && !rebind {
                let s_bg = Arc::clone(s);
                let cand_bg = candidate.clone();
                let sess_bg = outcome_session.clone();
                let st = status.as_u16();
                tokio::spawn(async move {
                    report_outcome(
                        &s_bg,
                        &cand_bg,
                        &sess_bg,
                        OutcomeArgs {
                            ok: true,
                            detail: &format!("peer {st}"),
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
                        ok: is_ok,
                        detail: &format!("peer {}", status.as_u16()),
                        status: Some(status.as_u16()),
                        error_code: None,
                        affinity_break: aff_break,
                        failover_rebind: rebind,
                        clear_affinity: clear,
                    },
                )
                .await;
            }
            let mut out_headers = HeaderMap::new();
            for (k, v) in resp.headers() {
                if DROP_RESPONSE_HEADERS
                    .iter()
                    .any(|d| d.eq_ignore_ascii_case(k.as_str()))
                {
                    continue;
                }
                out_headers.append(k.clone(), v.clone());
            }
            let (tx, body_stream) = Body::channel(zenpie_host::wasm::PIPE_CAPACITY);
            let mut resp = resp;
            let shared_stream = Arc::clone(s);
            let cand_stream = candidate.clone();
            let sess_stream = outcome_session.clone();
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
                let resp_ctx = json!({
                    "schema_version": 1,
                    "request_id": fed.request_id,
                    "from_protocol": peer_target_protocol,
                    "to_protocol": protocol_str,
                    "inbound_model": model,
                    "upstream_model": eff_model,
                    "stream": stream && status.is_success(),
                    "lossy_mode": cfg_snapshot.protocol.lossy_mode,
                    "is_error": !status.is_success(),
                    "request_meta": req_meta,
                });
                let target_telemetry_spec =
                    s.protocol.telemetry_spec(s, &peer_target_protocol).await;
                let (body_stream, upstream_served_model) =
                    tap_upstream_served_model(body_stream, target_telemetry_spec);
                match s
                    .protocol
                    .translate_response(
                        lease,
                        ctx,
                        crate::gateway::protocol::TranslateResponseInput {
                            resp_ctx,
                            status: status.as_u16(),
                            headers: header_map_to_wire(&out_headers, false, &[]),
                            body: body_stream,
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
                        attach_warning_header(
                            &mut tr.headers,
                            &warnings,
                            cfg_snapshot.protocol.expose_warning_header,
                        );
                        tb.trace.actual_model = Some(eff_model.to_string());
                        tb.hop(TraceHop {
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
                                status: StatusCode::from_u16(tr.status)
                                    .unwrap_or(StatusCode::BAD_GATEWAY),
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
                                stream,
                                pricing: peer_pricing.clone(),
                                context_window: peer_context_window,
                                upstream_served_model: Some(upstream_served_model),
                                ..DispatchMeta::default()
                            },
                        );
                    }
                    Err(e) => {
                        *had_target_failure = true;
                        *had_affinity_breaking_failure = true;
                        if is_private_peer {
                            *attempted_private_zone = true;
                        }
                        tb.hop(TraceHop {
                            status: Some(status.as_u16()),
                            latency_ms: latency,
                            upstream_protocol: Some(peer_target_protocol.clone()),
                            translated: true,
                            ..peer_hop(
                                peer_id,
                                cand_model,
                                "failed",
                                Some(format!("protocol_translation_failed: {}", e.message())),
                            )
                        });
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
            tb.trace.actual_model = Some(eff_model.to_string());
            tb.hop(TraceHop {
                status: Some(status.as_u16()),
                latency_ms: latency,
                ..peer_hop(
                    peer_id,
                    cand_model,
                    if status.is_success() { "ok" } else { "failed" },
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
                    upstream_protocol: Some(protocol_str.to_string()),
                    translated: false,
                    stream,
                    pricing: peer_pricing,
                    context_window: peer_context_window,
                    ..DispatchMeta::default()
                },
            )
        }
        Err(e) => {
            *had_target_failure = true;
            *had_affinity_breaking_failure = true;
            if is_private_peer {
                *attempted_private_zone = true;
            }
            tb.hop(TraceHop {
                latency_ms: ms_since(t0),
                ..peer_hop(
                    peer_id,
                    cand_model,
                    "failed",
                    Some(format!("转发失败：{e}")),
                )
            });
            s.peers.record_outcome(
                peer_id,
                PeerHealth::Unreachable,
                None,
                Some(format!("转发失败：{e}")),
            );
            let clear = !has_next;
            if clear {
                *cleared_affinity = true;
            }
            report_outcome(
                s,
                candidate,
                outcome_session,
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
            *last = Some(pipeline_error_for(
                protocol,
                StatusCode::SERVICE_UNAVAILABLE,
                "peer_unreachable",
                format!("远程服务器 `{peer_id}` 不可达：{e}"),
            ));
            CandidateStep::Next
        }
    }
}
