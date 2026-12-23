use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Instant;

use axum::body::Bytes;
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use serde_json::{Value, json};
use zenpie_api::{InFlightRequest, NetworkZone, PipelineSurface, RequestPhase, federation_headers};
use zenpie_host::Slot;
use zenpie_host::bus::{BoxFuture, CallContext};

use super::auth::{
    Caller, FederationContext, authenticate_for, check_federation_headers_for, pipeline_error_for,
    presented_api_key_for,
};
use super::catalog::{attach_pipeline_exhausted, attach_pipeline_request_id, supports_any};
use super::dispatch_peer::dispatch_peer_candidate;
use super::dispatch_provider::dispatch_provider_candidate;
use super::reasoning::{body_mentions_reasoning, inspect_inbound};
use super::route_resolve::{
    OutcomeSession, RouteQuery, collect_forward_headers_with_extra, extract_multipart_model,
    is_multipart_content_type, is_passthrough_candidate_compatible, ms_since,
    report_clear_affinity, resolve_direct_model_candidates, resolve_matched_route_efforts,
    resolve_route_candidates, retain_active_provider_candidates, router_needs_message_features,
};
pub(in crate::gateway::inference) use super::telemetry::{
    BillingUsageOverride, BillingUsageSlot, DispatchMeta,
};
use super::telemetry::{
    StreamCompletionContext, build_inference_observer_event, summarize_error_text,
    wrap_telemetry_body,
};
use super::{InboundProtocol, PathModelTarget, web_search};
use crate::gateway::Shared;
use crate::gateway::pipeline::{
    MiddlewareContext, OnRequestOutcome, PipelineRequest, PipelineResponse, fail_closed_response,
    scope_violation_response,
};
use crate::gateway::protocol::{normalize_protocol, same_protocol};
use crate::gateway::provider_models::active_provider_plugins;
use crate::gateway::routing::{
    PurposeSignal, classify_inference_purpose, extract_route_features, passthrough_route_features,
};
use crate::gateway::trace::{InFlightGuard, TraceBuilder};

pub(super) async fn proxy(
    s: Arc<Shared>,
    headers: HeaderMap,
    body: Bytes,
    protocol: InboundProtocol,
    path: &str,
    path_target: Option<PathModelTarget>,
) -> Response {
    let mut tb = TraceBuilder::new_at(s.instance_id(), "inference", s.now_ms());
    tb.trace.protocol = Some(protocol.as_str().to_string());
    proxy_inner(
        s,
        headers,
        body,
        ProxyTarget {
            protocol: &protocol,
            path,
            path_target: path_target.as_ref(),
        },
        &mut tb,
    )
    .await
}

#[derive(serde::Deserialize)]
struct InboundEnvelope<'a> {
    #[serde(default, borrow)]
    model: Option<std::borrow::Cow<'a, str>>,
}

struct ProxyTarget<'a> {
    protocol: &'a InboundProtocol,
    path: &'a str,
    path_target: Option<&'a PathModelTarget>,
}

async fn proxy_inner(
    s: Arc<Shared>,
    mut headers: HeaderMap,
    mut body: Bytes,
    target: ProxyTarget<'_>,
    tb: &mut TraceBuilder,
) -> Response {
    let ProxyTarget {
        protocol,
        path,
        path_target,
    } = target;
    let query_key = path_target.and_then(|g| g.query_api_key.as_deref());
    let caller = match authenticate_for(&s, &headers, query_key, protocol) {
        Ok(c) => c,
        Err(r) => return r,
    };
    let req_t0 = Instant::now();
    let presented_key = presented_api_key_for(&headers, query_key, protocol).map(str::to_string);
    let extra_secrets: Vec<&str> = presented_key.iter().map(String::as_str).collect();
    tb.trace.key_id = Some(caller.key_id.clone());
    let fed = match check_federation_headers_for(&s, &headers, protocol) {
        Ok(f) => f,
        Err(r) => return r,
    };
    let effective_agent = caller.agent.clone().or_else(|| fed.agent_hint.clone());
    tb.trace.request_id = fed.request_id.clone();
    tb.trace.via = fed.via.clone();
    tb.trace.agent = effective_agent.clone();

    let mut pre_parsed_request: Option<Value> = None;
    let orig_model = match path_target {
        Some(g) => Some(g.model.clone()),
        None if protocol.is_passthrough() && is_multipart_content_type(&headers) => {
            extract_multipart_model(&headers, &body)
        }
        None if protocol.is_passthrough() => {
            zenpie_x::json::from_slice::<InboundEnvelope<'_>>(&body)
                .ok()
                .and_then(|env| env.model.map(std::borrow::Cow::into_owned))
        }
        None => match zenpie_x::json::from_slice::<Value>(&body) {
            Ok(v @ Value::Object(_)) => {
                let m = v.get("model").and_then(Value::as_str).map(str::to_string);
                pre_parsed_request = Some(v);
                m
            }
            _ => None,
        },
    };

    let started_ms = tb.trace.started_at_ms;
    let mut guard = s.inflight.register(InFlightRequest {
        request_id: fed.request_id.clone(),
        instance_id: s.instance_id().to_string(),
        kind: "inference".into(),
        agent: effective_agent.clone(),
        provider: None,
        model: orig_model.clone(),
        protocol: Some(protocol.as_str().to_string()),
        phase: RequestPhase::Routing,
        started_at_ms: started_ms,
        phase_since_ms: started_ms,
        ttft_ms: None,
        active_tool: None,
        output_tokens_est: None,
    });
    {
        let s_cancel = Arc::clone(&s);
        let cancel_req_id = fed.request_id.clone();
        let cancel_agent = effective_agent.clone();
        let cancel_key_id = caller.key_id.clone();
        let cancel_proto = protocol.as_str().to_string();
        let cancel_secret = presented_key.clone();
        guard.set_on_drop_cancel(move |total_ms, provider, model| {
            let zone = s_cancel.config().zone.clone();
            let secrets: Vec<&str> = cancel_secret.iter().map(String::as_str).collect();
            s_cancel.pipeline.emit_event(
                &s_cancel,
                "request.failed",
                json!({
                    "request_id": cancel_req_id,
                    "instance_id": s_cancel.instance_id(),
                    "started_at_ms": started_ms,
                    "surface": "inference",
                    "agent_id": cancel_agent,
                    "key_id": cancel_key_id,
                    "model": model,
                    "provider": provider,
                    "inbound_protocol": cancel_proto,
                    "zone": zone,
                    "status": 499,
                    "error_code": "client_canceled",
                    "error_summary": "客户端已取消请求（等待响应）",
                    "stage": "client_disconnect",
                    "latency_ms": total_ms,
                }),
                &secrets,
            );
        });
    }

    s.pipeline.emit_event(
        &s,
        "request.started",
        json!({
            "request_id": fed.request_id,
            "surface": "inference",
            "agent_id": effective_agent,
            "model": orig_model,
        }),
        &extra_secrets,
    );

    let mut mw_ctx: Option<MiddlewareContext> = None;
    let mut passed_mws = Vec::new();
    let mut mw_rewrote_request = false;
    if s.pipeline
        .has_active_middlewares(&s, PipelineSurface::Inference)
    {
        let cfg_zone = s.config().zone.clone();
        let initial_mw_ctx = MiddlewareContext {
            request_id: fed.request_id.clone(),
            surface: PipelineSurface::Inference,
            protocol: Some(protocol.as_str().to_string()),
            model_in_path: protocol.model_in_path,
            agent_id: effective_agent.clone(),
            model: orig_model.clone(),
            target_zone: Some(cfg_zone.clone()),
            short_circuited_by: None,
            middleware_meta: BTreeMap::new(),
            trace_ids: Vec::new(),
        };
        let p_req = PipelineRequest {
            method: "POST".into(),
            url: path.to_string(),
            headers,
            body,
        };
        let next_req = match s.pipeline.run_on_request(&s, p_req, initial_mw_ctx).await {
            OnRequestOutcome::Continue { req, ctx, passed } => {
                passed_mws = passed;
                mw_rewrote_request = !passed_mws.is_empty();
                if mw_rewrote_request {
                    pre_parsed_request = None;
                }
                mw_ctx = Some(ctx);
                Ok((req.headers, req.body))
            }
            OnRequestOutcome::ShortCircuit {
                resp,
                ctx,
                passed,
                by,
            } => {
                let final_resp = s.pipeline.run_on_response(resp, &ctx, passed).await;
                let final_resp = attach_pipeline_request_id(final_resp, &fed.request_id);
                let status = final_resp.status.as_u16();
                let elapsed = ms_since(req_t0);
                guard.complete(status < 400, status, elapsed, s.now_ms());
                s.pipeline.emit_event(
                    &s,
                    "request.completed",
                    json!({
                        "request_id": fed.request_id,
                        "instance_id": s.instance_id(),
                        "started_at_ms": started_ms,
                        "surface": "inference",
                        "agent_id": effective_agent,
                        "key_id": caller.key_id,
                        "model": ctx.model,
                        "inbound_protocol": protocol.as_str(),
                        "target_type": "short_circuit",
                        "target_id": by,
                        "zone": cfg_zone,
                        "cross_zone_fallback": false,
                        "status": status,
                        "ttft_ms": elapsed,
                        "latency_ms": elapsed,
                        "reasoning_effort": tb.trace.reasoning_effort,
                        "reasoning_observed": tb.trace.reasoning_observed,
                        "middleware_trace": ctx.trace_ids,
                    }),
                    &extra_secrets,
                );
                return final_resp.into_axum();
            }
            OnRequestOutcome::FailClosed { plugin_id, message } => {
                let resp = fail_closed_response(&plugin_id, &message);
                Err(("middleware_failed", plugin_id, message, resp))
            }
            OnRequestOutcome::ScopeViolation { plugin_id, message } => {
                let resp = scope_violation_response(&plugin_id, &message);
                Err(("scope_violation", plugin_id, message, resp))
            }
        };
        match next_req {
            Ok((next_headers, next_body)) => {
                headers = next_headers;
                body = next_body;
            }
            Err((code, plugin_id, message, resp)) => {
                let status = resp.status.as_u16();
                let elapsed = ms_since(req_t0);
                guard.complete(false, status, elapsed, s.now_ms());
                s.pipeline.emit_event(
                    &s,
                    "request.failed",
                    json!({
                        "request_id": fed.request_id,
                        "instance_id": s.instance_id(),
                        "started_at_ms": started_ms,
                        "surface": "inference",
                        "agent_id": effective_agent,
                        "key_id": caller.key_id,
                        "model": orig_model,
                        "inbound_protocol": protocol.as_str(),
                        "status": status,
                        "error_code": code,
                        "error_summary": message,
                        "plugin_id": plugin_id,
                        "stage": "middleware.on_request",
                        "latency_ms": elapsed,
                    }),
                    &extra_secrets,
                );
                return attach_pipeline_request_id(resp, &fed.request_id).into_axum();
            }
        }
    }

    let (p_resp, dmeta) = (Box::pin(proxy_dispatch_with_guard(
        Arc::clone(&s),
        ProxyDispatchArgs {
            caller: &caller,
            fed: &fed,
            effective_agent: effective_agent.as_deref(),
            headers: &headers,
            body: &body,
            protocol,
            path,
            path_target,
            mw_rewrote_request,
            orig_model: orig_model.as_deref(),
            pre_parsed_request,
            tb,
        },
        Some(&guard),
    )) as BoxFuture<'_, (PipelineResponse, DispatchMeta)>)
        .await;

    let mut mw_trace_ids = Vec::new();
    let final_resp = if let Some(mut ctx) = mw_ctx.take()
        && !passed_mws.is_empty()
    {
        ctx.target_zone = Some(dmeta.zone.clone());
        let resp = s.pipeline.run_on_response(p_resp, &ctx, passed_mws).await;
        mw_trace_ids = ctx.trace_ids;
        resp
    } else {
        p_resp
    };
    let final_resp = attach_pipeline_request_id(final_resp, &fed.request_id);
    let status = final_resp.status.as_u16();
    let elapsed = ms_since(req_t0);
    guard.set_target(
        dmeta.provider_id.as_deref().or(dmeta.target_id.as_deref()),
        tb.trace
            .actual_model
            .as_deref()
            .or(tb.trace.model.as_deref()),
        s.now_ms(),
    );

    let mut init_trace = std::mem::take(&mut tb.trace);
    init_trace.status = status;
    init_trace.total_ms = elapsed;
    if status >= 400 && init_trace.error_summary.is_none() {
        let raw_err = init_trace
            .hops
            .iter()
            .rev()
            .find_map(|h| h.detail.clone())
            .unwrap_or_else(|| format!("HTTP {status}"));
        init_trace.error_summary = Some(summarize_error_text(&s, &extra_secrets, &raw_err));
    }
    if init_trace.request_id.is_empty() {
        init_trace.request_id = fed.request_id.clone();
    }

    if status >= 400 {
        guard.complete(false, status, elapsed, s.now_ms());
        let ev = build_inference_observer_event(
            &init_trace,
            &dmeta,
            protocol.as_str(),
            &mw_trace_ids,
            status,
            false,
        );
        s.pipeline
            .emit_event(&s, "request.failed", ev, &extra_secrets);
        return final_resp.into_axum();
    }

    let hint_sse = final_resp
        .headers
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|ct| {
            ct.as_bytes()
                .windows(17)
                .any(|w| w.eq_ignore_ascii_case(b"text/event-stream"))
        });
    let expect_stream = dmeta.stream;
    let telemetry_spec = s.protocol.telemetry_spec(&s, protocol.as_str()).await;
    let extra_secrets_owned: Vec<String> = presented_key.into_iter().collect();
    guard.clear_on_drop_cancel();
    let final_resp = wrap_telemetry_body(
        Arc::clone(&s),
        protocol.clone(),
        telemetry_spec,
        req_t0,
        StreamCompletionContext {
            guard,
            trace: init_trace,
            dmeta,
            middleware_trace: mw_trace_ids,
            extra_secrets: extra_secrets_owned,
            inbound_protocol: protocol.as_str().to_string(),
            hint_sse,
            expect_stream,
        },
        final_resp,
    )
    .await;
    final_resp.into_axum()
}

pub(super) fn resolve_peer_target_protocol(
    s: &Shared,
    peer_id: &str,
    remote_model: &str,
    candidate_protocol: Option<&str>,
    inbound: &str,
    translatable_targets: &[String],
) -> String {
    if let Some(p) = candidate_protocol.filter(|p| !p.trim().is_empty()) {
        return normalize_protocol(p);
    }
    s.peers.with_peer_catalog(peer_id, |cat| {
        let Some(cat) = cat else {
            return inbound.to_string();
        };
        let Some(entry) = cat.models.iter().find(|m| m.id == remote_model) else {
            return inbound.to_string();
        };
        if entry.protocols.is_empty() || supports_any(&entry.protocols, &[inbound]) {
            return inbound.to_string();
        }
        for target in translatable_targets {
            if entry.protocols.iter().any(|p| same_protocol(p, target)) {
                return target.clone();
            }
        }
        inbound.to_string()
    })
}

pub(super) fn peer_catalog_supports_passthrough(
    s: &Shared,
    peer_id: &str,
    remote_model: &str,
    inbound: &str,
) -> bool {
    s.peers.with_peer_catalog(peer_id, |cat| {
        let Some(cat) = cat else {
            return true;
        };
        let Some(entry) = cat.models.iter().find(|m| m.id == remote_model) else {
            return true;
        };
        entry.protocols.is_empty() || supports_any(&entry.protocols, &[inbound])
    })
}

pub(super) struct ProxyDispatchArgs<'a> {
    pub(super) caller: &'a Caller,
    pub(super) fed: &'a FederationContext,
    pub(super) effective_agent: Option<&'a str>,
    pub(super) headers: &'a HeaderMap,
    pub(super) body: &'a Bytes,
    pub(super) protocol: &'a InboundProtocol,
    pub(super) path: &'a str,
    pub(super) path_target: Option<&'a PathModelTarget>,
    pub(super) mw_rewrote_request: bool,
    pub(super) orig_model: Option<&'a str>,
    pub(super) pre_parsed_request: Option<Value>,
    pub(super) tb: &'a mut TraceBuilder,
}

pub(super) enum CandidateStep {
    Next,
    Stop,
    Done(Box<(PipelineResponse, DispatchMeta)>),
}

impl CandidateStep {
    pub(super) fn done(resp: PipelineResponse, meta: DispatchMeta) -> Self {
        Self::Done(Box::new((resp, meta)))
    }
}

pub(super) struct DispatchState<'a> {
    pub(super) s: Arc<Shared>,
    pub(super) cfg_snapshot: Arc<zenpie_core::config::GatewayConfig>,
    pub(super) local_zone: NetworkZone,
    pub(super) is_passthrough: bool,
    pub(super) caller: &'a Caller,
    pub(super) fed: &'a FederationContext,
    pub(super) effective_agent: Option<&'a str>,
    pub(super) headers: &'a HeaderMap,
    pub(super) body: Bytes,
    pub(super) request: Value,
    pub(super) raw_body_model: Option<String>,
    pub(super) is_recursive_search: bool,
    pub(super) needs_synthetic_search_sanitize: bool,
    pub(super) inbound_web_search: Option<web_search::InboundWebSearchInfo>,
    pub(super) inbound_effort: Option<String>,
    pub(super) route_reasoning_efforts: Vec<String>,
    pub(super) protocol: &'a InboundProtocol,
    pub(super) protocol_str: &'a str,
    pub(super) translatable_protocols: Vec<String>,
    pub(super) path: &'a str,
    pub(super) path_target: Option<&'a PathModelTarget>,
    pub(super) model: String,
    pub(super) stream: bool,
    pub(super) forward: Vec<Value>,
    pub(super) ctx: CallContext,
    pub(super) outcome_session: OutcomeSession,
    pub(super) last: Option<PipelineResponse>,
    pub(super) attempted_private_zone: bool,
    pub(super) exhausted_peers: BTreeSet<String>,
    pub(super) had_target_failure: bool,
    pub(super) had_affinity_breaking_failure: bool,
    pub(super) cleared_affinity: bool,
    pub(super) attempted_any_candidate: bool,
    pub(super) tb: &'a mut TraceBuilder,
}

#[cfg(test)]
pub(super) async fn proxy_dispatch(
    s: Arc<Shared>,
    args: ProxyDispatchArgs<'_>,
) -> (PipelineResponse, DispatchMeta) {
    proxy_dispatch_with_guard(s, args, None).await
}

async fn proxy_dispatch_with_guard(
    s: Arc<Shared>,
    args: ProxyDispatchArgs<'_>,
    guard: Option<&InFlightGuard>,
) -> (PipelineResponse, DispatchMeta) {
    let ProxyDispatchArgs {
        caller,
        fed,
        effective_agent,
        headers,
        body,
        protocol,
        path,
        path_target,
        mw_rewrote_request,
        orig_model,
        pre_parsed_request,
        tb,
    } = args;
    let cfg_snapshot = s.config();
    let local_zone = NetworkZone::parse_lossy(&cfg_snapshot.zone);
    let is_passthrough = protocol.is_passthrough();
    let default_meta = DispatchMeta {
        zone: local_zone.as_str().to_string(),
        ..DispatchMeta::default()
    };

    let (request, raw_body_model_owned, envelope_stream) =
        if is_passthrough && is_multipart_content_type(headers) {
            (Value::Null, extract_multipart_model(headers, body), false)
        } else if is_passthrough {
            let Ok(env) = zenpie_x::json::from_slice::<InboundEnvelope<'_>>(body) else {
                return (
                    pipeline_error_for(
                        protocol,
                        StatusCode::BAD_REQUEST,
                        "invalid_request",
                        "请求体必须是 JSON 对象",
                    ),
                    default_meta,
                );
            };
            (
                Value::Null,
                env.model.map(std::borrow::Cow::into_owned),
                false,
            )
        } else {
            let req_val: Value = match pre_parsed_request {
                Some(v @ Value::Object(_)) => v,
                _ => match zenpie_x::json::from_slice(body) {
                    Ok(v @ Value::Object(_)) => v,
                    _ => {
                        return (
                            pipeline_error_for(
                                protocol,
                                StatusCode::BAD_REQUEST,
                                "invalid_request",
                                "请求体必须是 JSON 对象",
                            ),
                            default_meta,
                        );
                    }
                },
            };
            let raw_model = req_val
                .get("model")
                .and_then(Value::as_str)
                .map(str::to_string);
            let stream_flag = req_val
                .get("stream")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            (req_val, raw_model, stream_flag)
        };
    let is_recursive_search = headers.get(federation_headers::SEARCHING).is_some();
    let needs_synthetic_search_sanitize =
        !is_passthrough && web_search::body_mentions_synthetic_search(body);
    let raw_body_model = raw_body_model_owned.as_deref();
    if is_passthrough && raw_body_model.is_none_or(|m| m.trim().is_empty()) {
        return (
            pipeline_error_for(
                protocol,
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "请求体必须包含非空字符串字段 model",
            ),
            default_meta,
        );
    }
    let model = match path_target {
        Some(g) => g.model.clone(),
        None if is_passthrough => raw_body_model.unwrap_or_default().trim().to_string(),
        None => raw_body_model.unwrap_or_default().to_string(),
    };
    tb.trace.model = Some(model.clone()).filter(|m| !m.is_empty());
    let mw_changed_model = mw_rewrote_request && orig_model.map(str::trim) != Some(model.trim());
    if !caller.models.is_empty() && !caller.models.iter().any(|m| m == &model) {
        let code = if mw_changed_model {
            "scope_violation"
        } else {
            "model_not_allowed"
        };
        return (
            pipeline_error_for(
                protocol,
                StatusCode::FORBIDDEN,
                code,
                format!("该 API Key 不允许使用模型 {model}"),
            ),
            default_meta,
        );
    }
    if mw_changed_model
        && let Some((peer_id, _)) = model.split_once('/')
        && let Some(peer) = cfg_snapshot.peers.iter().find(|p| p.id == peer_id)
    {
        let pzone = NetworkZone::parse_lossy(&peer.zone);
        if !caller.allows_zone_env(pzone, peer.env.as_deref()) {
            return (
                scope_violation_response(
                    "middleware",
                    &format!(
                        "中间件改写目标模型 `{model}` 越出允许的安全域 {}",
                        pzone.as_str()
                    ),
                ),
                default_meta,
            );
        }
    }
    let stream = if is_passthrough {
        false
    } else {
        match path_target {
            Some(g) => g.is_stream(),
            None => envelope_stream,
        }
    };
    let compiled_table = s.protocol.compiled_table(&s).await;
    let has_router_plugin = s.bus.active(Slot::Router).is_some();
    let need_routing_inspect = !is_passthrough
        && has_router_plugin
        && s.bus.active(Slot::Protocol).is_some()
        && router_needs_message_features(&cfg_snapshot.router, &model);
    let need_param_inspect = !is_passthrough
        && (body_mentions_reasoning(body, &compiled_table.reasoning_markers)
            || web_search::body_mentions_web_search(body, &compiled_table.web_search_markers));
    let want_context = !is_passthrough
        && s.bus.active(Slot::Protocol).is_some()
        && crate::gateway::pipeline::usage_plugin::has_active_observer(&s);
    let want_preview = want_context
        && crate::gateway::pipeline::usage_plugin::should_include_prompt_preview(&s).await;
    let inspect_ctx = CallContext::host().with_budget(fed.budget);
    let inspection = if need_param_inspect || need_routing_inspect || want_context {
        inspect_inbound(
            &s,
            &inspect_ctx,
            protocol,
            path,
            headers,
            body,
            super::reasoning::InspectOptions {
                include_context: want_context,
                include_preview: want_preview,
            },
        )
        .await
    } else {
        super::reasoning::InboundInspection::default()
    };
    let inbound_effort = inspection.reasoning_effort.or_else(|| {
        (!is_passthrough)
            .then(|| super::reasoning::extract_fallback_inbound_effort(&request))
            .flatten()
    });
    let inbound_web_search = inspection.web_search;
    let inbound_context_breakdown = inspection.context_breakdown;
    let inbound_preview_sections = inspection.preview_sections;
    let telemetry_spec = if is_passthrough {
        None
    } else {
        s.protocol.telemetry_spec(&s, protocol.as_str()).await
    };
    tb.trace.reasoning_effort = inbound_effort.clone();
    tb.trace.tools_offered = if is_passthrough {
        None
    } else {
        super::telemetry::count_offered_tools(protocol, telemetry_spec.as_deref(), &request)
    };
    let protocol_str = protocol.as_str();
    let translatable_protocols = if is_passthrough {
        Vec::new()
    } else {
        s.protocol.translatable_targets(&s, protocol_str).await
    };
    tracing::debug!(key = %caller.key_id, agent = ?effective_agent, %model, protocol = %protocol_str, req_id = %fed.request_id, "模型请求");

    let key_record = cfg_snapshot.api_keys.iter().find(|k| k.id == caller.key_id);
    let key_label = key_record
        .map(|k| k.label.trim().to_string())
        .filter(|s| !s.is_empty());
    let key_purpose = key_record.and_then(|k| k.purpose.clone());
    let service_tier = request
        .get("service_tier")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let route_now_ms = s.now_ms();
    let features = if is_passthrough {
        passthrough_route_features(headers, &caller.key_id, &model)
    } else {
        extract_route_features(
            inspection.routing_features.as_ref(),
            &request,
            headers,
            &caller.key_id,
            &model,
        )
    };
    let (initial_purpose, purpose_tag) = classify_inference_purpose(&PurposeSignal {
        purpose_hint: fed.purpose_hint.as_deref(),
        key_purpose: key_purpose.as_deref(),
        subagent_hint: fed.subagent_hint.as_deref(),
        protocol: protocol_str,
        is_compact: features.is_compact,
        has_web_search: inbound_web_search.is_some(),
        tools_offered: tb.trace.tools_offered,
        request: &request,
    });
    let auxiliary_request = initial_purpose.is_auxiliary();
    let base_session_id = Some(features.session_key.clone());
    let asked_effort_for_meta = inbound_effort.clone();
    let apply_attribution =
        |meta: &mut DispatchMeta, route_kind: Option<&'static str>, route_name: Option<String>| {
            meta.purpose = initial_purpose;
            meta.purpose_tag = purpose_tag.clone();
            meta.parent_agent = fed.parent_agent_hint.clone();
            meta.subagent = fed.subagent_hint.clone();
            meta.key_label = key_label.clone();
            meta.session_id = base_session_id.clone();
            meta.route_kind = route_kind;
            meta.route_name = route_name;
            meta.has_images = features.has_images;
            meta.is_compact = features.is_compact;
            meta.asked_effort = asked_effort_for_meta.clone();
            meta.service_tier = service_tier.clone();
        };
    let mut default_meta = default_meta;
    apply_attribution(&mut default_meta, None, None);
    let (mut candidates, mut decision_trace) = if has_router_plugin {
        resolve_route_candidates(
            &s,
            RouteQuery {
                request: &request,
                body,
                url: path,
                protocol,
                translatable_protocols: &translatable_protocols,
                model: &model,
                agent: effective_agent,
                stream,
                exact_only: true,
                default_only: false,
                now_ms: route_now_ms,
                features: &features,
            },
        )
        .await
    } else {
        (Vec::new(), None)
    };
    candidates = retain_active_provider_candidates(&s, tb, candidates);
    let matched_exact_route = !candidates.is_empty();
    let mut matched_default_route = false;
    let direct_target = cfg_snapshot
        .router
        .aliases
        .get(&model)
        .map(String::as_str)
        .unwrap_or(model.as_str());
    if candidates.is_empty() {
        candidates = resolve_direct_model_candidates(
            &s,
            &cfg_snapshot,
            direct_target,
            protocol_str,
            &translatable_protocols,
            !is_passthrough,
        );
    }
    if candidates.is_empty() && has_router_plugin {
        let active_plugins = active_provider_plugins(&s);
        let matched_known_model = cfg_snapshot.router.has_route(&model)
            || cfg_snapshot.router.is_direct_model_disabled(&model)
            || cfg_snapshot.router.is_direct_model_disabled(direct_target)
            || cfg_snapshot.router.resolve_route_exact(&model).is_some()
            || s.provider_models
                .find_by_provider_qualified_for_active_plugins(
                    &cfg_snapshot,
                    &active_plugins,
                    direct_target,
                )
                .is_some()
            || s.provider_models
                .snapshot_for_active_plugins(
                    zenpie_x::now_unix_secs(),
                    &cfg_snapshot,
                    &active_plugins,
                )
                .providers
                .iter()
                .any(|e| e.models.iter().any(|m| m.enabled && m.id == model));
        if !matched_known_model {
            let (default_cands, default_trace) = resolve_route_candidates(
                &s,
                RouteQuery {
                    request: &request,
                    body,
                    url: path,
                    protocol,
                    translatable_protocols: &translatable_protocols,
                    model: &model,
                    agent: effective_agent,
                    stream,
                    exact_only: false,
                    default_only: true,
                    now_ms: route_now_ms,
                    features: &features,
                },
            )
            .await;
            candidates = retain_active_provider_candidates(&s, tb, default_cands);
            if candidates.is_empty()
                && !is_passthrough
                && let Some(def_name) = cfg_snapshot.router.default_route.as_deref()
                && !cfg_snapshot.router.has_route(def_name)
            {
                candidates = resolve_direct_model_candidates(
                    &s,
                    &cfg_snapshot,
                    def_name,
                    protocol_str,
                    &translatable_protocols,
                    true,
                );
            }
            matched_default_route = !candidates.is_empty();
            if decision_trace.is_none() {
                decision_trace = default_trace;
            }
        }
    }
    tb.trace.decision = decision_trace;
    if candidates.is_empty() {
        if !has_router_plugin {
            let has_router_rules = cfg_snapshot.router.routes.iter().any(|r| r.name == model)
                || cfg_snapshot.router.aliases.contains_key(&model);
            let installed_router_id = s.has_installed_slot(Slot::Router).then(|| {
                s.plugin_infos()
                    .into_iter()
                    .find(|info| info.slots.iter().any(|sl| sl.slot == "router"))
                    .map(|info| info.id)
                    .unwrap_or_else(|| "router".into())
            });
            if has_router_rules {
                let msg = if let Some(pid) = installed_router_id {
                    format!(
                        "模型路由（{model}）需要启用路由插件：检测到已安装但未启用，请在「插件管理」中启用 {pid}，或使用「供应商/模型」直连名称"
                    )
                } else {
                    format!(
                        "模型路由（{model}）需要模型路由插件（router 槽位）：请在「插件管理」中安装并启用路由插件，或使用「供应商/模型」直连名称"
                    )
                };
                tb.trace.error_summary = Some(msg.clone());
                return (
                    pipeline_error_for(
                        protocol,
                        StatusCode::SERVICE_UNAVAILABLE,
                        "router_plugin_required",
                        msg,
                    ),
                    default_meta,
                );
            }
            let msg = match installed_router_id {
                Some(pid) => format!(
                    "没有可用路由：{model}（当前未启用路由插件，可使用「供应商/模型」直连，或在「插件管理」中启用 {pid}）"
                ),
                None => format!(
                    "没有可用路由：{model}（当前未启用路由插件，可使用「供应商/模型」直连，或在「插件管理」中安装并启用 router 槽位插件）"
                ),
            };
            tb.trace.error_summary = Some(msg.clone());
            return (
                pipeline_error_for(protocol, StatusCode::NOT_FOUND, "model_not_found", msg),
                default_meta,
            );
        }
        tb.trace.error_summary = Some(format!("没有可用路由：{model}"));
        return (
            pipeline_error_for(
                protocol,
                StatusCode::NOT_FOUND,
                "model_not_found",
                format!("没有可用路由：{model}"),
            ),
            default_meta,
        );
    }
    let forward = collect_forward_headers_with_extra(headers, &compiled_table.all_auth_headers);

    let route_reasoning_efforts = if is_passthrough {
        Vec::new()
    } else {
        resolve_matched_route_efforts(&s, &model, matched_exact_route, matched_default_route)
    };
    let (route_kind, route_name) = if matched_exact_route {
        (Some("route"), Some(model.clone()))
    } else if matched_default_route {
        (
            Some("default_route"),
            cfg_snapshot
                .router
                .default_route
                .clone()
                .or_else(|| Some(model.clone())),
        )
    } else if cfg_snapshot.router.aliases.contains_key(&model) {
        (Some("alias"), Some(direct_target.to_string()))
    } else {
        (Some("direct"), Some(model.clone()))
    };
    let outcome_session = if auxiliary_request {
        OutcomeSession {
            session_key: String::new(),
            route_model: model.clone(),
            first_user_hash: String::new(),
        }
    } else {
        OutcomeSession {
            session_key: features.session_key.clone(),
            route_model: model.clone(),
            first_user_hash: features.first_user_hash.clone(),
        }
    };
    let total = candidates.len();
    let mut state = DispatchState {
        s: Arc::clone(&s),
        cfg_snapshot,
        local_zone,
        is_passthrough,
        caller,
        fed,
        effective_agent,
        headers,
        body: body.clone(),
        request,
        raw_body_model: raw_body_model_owned,
        is_recursive_search,
        needs_synthetic_search_sanitize,
        inbound_web_search,
        inbound_effort,
        route_reasoning_efforts,
        protocol,
        protocol_str,
        translatable_protocols,
        path,
        path_target,
        model: model.clone(),
        stream,
        forward,
        ctx: inspect_ctx,
        outcome_session,
        last: None,
        attempted_private_zone: false,
        exhausted_peers: BTreeSet::new(),
        had_target_failure: false,
        had_affinity_breaking_failure: false,
        cleared_affinity: false,
        attempted_any_candidate: false,
        tb,
    };

    for (i, candidate) in candidates.iter().enumerate() {
        let has_next = if is_passthrough {
            candidates[i + 1..]
                .iter()
                .any(|next_c| is_passthrough_candidate_compatible(&s, next_c, &model, protocol_str))
        } else {
            i + 1 < total
        };
        let step_fut: BoxFuture<'_, CandidateStep> = if candidate.is_peer() {
            Box::pin(dispatch_peer_candidate(
                &mut state, candidate, has_next, guard,
            ))
        } else {
            Box::pin(dispatch_provider_candidate(
                &mut state, candidate, has_next, guard,
            ))
        };
        let step = step_fut.await;
        match step {
            CandidateStep::Next => continue,
            CandidateStep::Stop => break,
            CandidateStep::Done(boxed) => {
                let (resp, mut meta) = *boxed;
                meta.context_breakdown = inbound_context_breakdown;
                meta.preview_sections = inbound_preview_sections;
                apply_attribution(&mut meta, route_kind, route_name);
                return (resp, meta);
            }
        }
    }
    let mut default_meta = DispatchMeta {
        context_breakdown: inbound_context_breakdown,
        preview_sections: inbound_preview_sections,
        ..default_meta
    };
    apply_attribution(&mut default_meta, route_kind, route_name);
    if state.had_affinity_breaking_failure && !state.cleared_affinity {
        report_clear_affinity(&s, &state.outcome_session, "all_candidates_failed").await;
    }
    if !state.attempted_any_candidate && state.last.is_none() {
        state.tb.trace.error_summary = Some(format!("没有可用路由：{model}"));
        return (
            pipeline_error_for(
                protocol,
                StatusCode::NOT_FOUND,
                "model_not_found",
                format!("没有可用路由：{model}"),
            ),
            default_meta,
        );
    }
    let failed = state.last.unwrap_or_else(|| {
        pipeline_error_for(
            protocol,
            StatusCode::BAD_GATEWAY,
            "all_candidates_failed",
            "全部候选均失败",
        )
    });
    (attach_pipeline_exhausted(failed), default_meta)
}
