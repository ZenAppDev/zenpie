use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Instant;

use axum::body::Bytes;
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use zenpie_api::{
    BillingMode, InFlightRequest, NetworkZone, PipelineSurface, RequestPhase, TraceHop,
    federation_headers,
};
use zenpie_host::Slot;
use zenpie_host::bus::{BoxFuture, CallContext, PluginError};
use zenpie_host::wasm::Body;
use zenpie_x::json::{Value, json};

use super::auth::{
    Caller, FederationContext, authenticate_for, check_federation_headers_for, pipeline_error_for,
    presented_api_key_for,
};
use super::catalog::{
    attach_pipeline_exhausted, attach_pipeline_request_id, plugin_error_pipeline, supports_any,
};
use super::dispatch_peer::dispatch_peer_candidate;
use super::dispatch_provider::dispatch_provider_candidate;
use super::reasoning::{body_mentions_reasoning, inspect_inbound};
use super::route_resolve::{
    OutcomeArgs, OutcomeSession, RouteCandidate, RouteQuery, collect_forward_headers_with_extra,
    extract_multipart_model, is_multipart_content_type, is_passthrough_candidate_compatible,
    ms_since, provider_hop, report_clear_affinity, report_outcome, resolve_direct_model_candidates,
    resolve_matched_route_efforts, resolve_route_candidates, retain_active_provider_candidates,
    router_needs_message_features,
};
pub(in crate::gateway::inference) use super::telemetry::{
    BillingUsageOverride, BillingUsageSlot, DispatchMeta,
};
use super::telemetry::{
    ServedModelSlot, StreamCompletionContext, await_pending_inspection,
    build_inference_observer_event, summarize_error_text, wrap_telemetry_body,
};
use super::{InboundProtocol, PathModelTarget, web_search};
use crate::gateway::Shared;
use crate::gateway::pipeline::{
    MiddlewareContext, OnRequestOutcome, PipelineRequest, PipelineResponse, fail_closed_response,
    scope_violation_response,
};
use crate::gateway::protocol::{
    TranslationError, attach_warning_header, normalize_protocol, same_protocol,
};
use crate::gateway::provider_models::active_provider_plugins;
use crate::gateway::routing::{
    classify_inference_purpose_meta, extract_route_features_meta, passthrough_route_features,
    should_break_affinity,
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

    let mut pre_parsed_request: Option<super::request_meta::InboundRequestMeta> = None;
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
        None => super::request_meta::parse_inbound_request_meta(&body)
            .ok()
            .and_then(|meta| {
                let m = meta.model.clone();
                pre_parsed_request = Some(meta);
                m
            }),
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
        input_tokens_est: None,
        output_tokens_est: None,
        input_tokens: None,
        cache_read_tokens: None,
    });
    {
        let (s_c, req_id_c, ag_c, key_c, proto_c, sec_c) = (
            Arc::clone(&s),
            fed.request_id.clone(),
            effective_agent.clone(),
            caller.key_id.clone(),
            protocol.as_str().to_string(),
            presented_key.clone(),
        );
        guard.set_on_drop_cancel(move |total_ms, provider, model| {
            let secrets: Vec<&str> = sec_c.iter().map(String::as_str).collect();
            s_c.pipeline.emit_event(
                &s_c,
                "request.failed",
                json!({
                    "request_id": req_id_c,
                    "instance_id": s_c.instance_id(),
                    "started_at_ms": started_ms,
                    "surface": "inference",
                    "agent_id": ag_c,
                    "key_id": key_c,
                    "model": model,
                    "provider": provider,
                    "inbound_protocol": proto_c,
                    "zone": s_c.config().zone,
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

    s.pipeline.emit_event_lazy(
        &s,
        "request.started",
        || {
            json!({
                "request_id": fed.request_id,
                "surface": "inference",
                "agent_id": effective_agent,
                "model": orig_model,
            })
        },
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
        match s.pipeline.run_on_request(&s, p_req, initial_mw_ctx).await {
            OnRequestOutcome::Continue { req, ctx, passed } => {
                passed_mws = passed;
                mw_rewrote_request = !passed_mws.is_empty();
                if mw_rewrote_request {
                    pre_parsed_request = None;
                }
                mw_ctx = Some(ctx);
                headers = req.headers;
                body = req.body;
            }
            OnRequestOutcome::ShortCircuit {
                resp,
                ctx,
                passed,
                by,
            } => {
                let final_resp = attach_pipeline_request_id(
                    s.pipeline.run_on_response(resp, &ctx, passed).await,
                    &fed.request_id,
                );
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
                return fail_middleware_request(
                    MiddlewareFailCtx {
                        s: &s,
                        guard,
                        req_t0,
                        request_id: &fed.request_id,
                        started_ms,
                        agent: effective_agent.as_deref(),
                        key_id: &caller.key_id,
                        model: orig_model.as_deref(),
                        protocol: protocol.as_str(),
                        extra_secrets: &extra_secrets,
                        code: "middleware_failed",
                        plugin_id: &plugin_id,
                        message: &message,
                    },
                    fail_closed_response(&plugin_id, &message),
                );
            }
            OnRequestOutcome::ScopeViolation { plugin_id, message } => {
                return fail_middleware_request(
                    MiddlewareFailCtx {
                        s: &s,
                        guard,
                        req_t0,
                        request_id: &fed.request_id,
                        started_ms,
                        agent: effective_agent.as_deref(),
                        key_id: &caller.key_id,
                        model: orig_model.as_deref(),
                        protocol: protocol.as_str(),
                        extra_secrets: &extra_secrets,
                        code: "scope_violation",
                        plugin_id: &plugin_id,
                        message: &message,
                    },
                    scope_violation_response(&plugin_id, &message),
                );
            }
        }
    }

    let (p_resp, mut dmeta) = (Box::pin(proxy_dispatch_with_guard(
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
            req_t0,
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
        if status >= 500 {
            let detail = init_trace
                .error_summary
                .as_deref()
                .map(|m| summarize_error_text(&s, &extra_secrets, m))
                .unwrap_or_default();
            tracing::warn!(
                req_id = %init_trace.request_id,
                provider = dmeta
                    .provider_id
                    .as_deref()
                    .or(dmeta.target_id.as_deref())
                    .unwrap_or(""),
                model = init_trace
                    .actual_model
                    .as_deref()
                    .or(init_trace.model.as_deref())
                    .unwrap_or(""),
                status,
                elapsed_ms = elapsed,
                error = %detail,
                "推理请求返回服务端错误"
            );
        }
        let permit = guard.preview.clone();
        guard.complete(false, status, elapsed, s.now_ms());
        await_pending_inspection(&mut dmeta).await;
        if s.pipeline.has_observer_for("request.failed") {
            let event = build_inference_observer_event(
                &init_trace,
                &dmeta,
                protocol.as_str(),
                &mw_trace_ids,
                status,
                false,
            );
            s.pipeline.emit_with_preview(
                &s,
                "request.failed",
                event,
                &extra_secrets,
                Some(&permit),
            );
        }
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
    wrap_telemetry_body(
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
    .await
    .into_axum()
}

struct MiddlewareFailCtx<'a> {
    s: &'a Shared,
    guard: InFlightGuard,
    req_t0: Instant,
    request_id: &'a str,
    started_ms: u64,
    agent: Option<&'a str>,
    key_id: &'a str,
    model: Option<&'a str>,
    protocol: &'a str,
    extra_secrets: &'a [&'a str],
    code: &'a str,
    plugin_id: &'a str,
    message: &'a str,
}

fn fail_middleware_request(ctx: MiddlewareFailCtx<'_>, resp: PipelineResponse) -> Response {
    let status = resp.status.as_u16();
    let elapsed = ms_since(ctx.req_t0);
    ctx.guard.complete(false, status, elapsed, ctx.s.now_ms());
    ctx.s.pipeline.emit_event(
        ctx.s,
        "request.failed",
        json!({
            "request_id": ctx.request_id,
            "instance_id": ctx.s.instance_id(),
            "started_at_ms": ctx.started_ms,
            "surface": "inference",
            "agent_id": ctx.agent,
            "key_id": ctx.key_id,
            "model": ctx.model,
            "inbound_protocol": ctx.protocol,
            "status": status,
            "error_code": ctx.code,
            "error_summary": ctx.message,
            "plugin_id": ctx.plugin_id,
            "stage": "middleware.on_request",
            "latency_ms": elapsed,
        }),
        ctx.extra_secrets,
    );
    attach_pipeline_request_id(resp, ctx.request_id).into_axum()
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
        let Some(entry) = cat.and_then(|c| c.models.iter().find(|m| m.id == remote_model)) else {
            return inbound.to_string();
        };
        if entry.protocols.is_empty() || supports_any(&entry.protocols, &[inbound]) {
            return inbound.to_string();
        }
        translatable_targets
            .iter()
            .find(|t| entry.protocols.iter().any(|p| same_protocol(p, t)))
            .cloned()
            .unwrap_or_else(|| inbound.to_string())
    })
}

pub(super) fn peer_catalog_supports_passthrough(
    s: &Shared,
    peer_id: &str,
    remote_model: &str,
    inbound: &str,
) -> bool {
    s.peers.with_peer_catalog(peer_id, |cat| {
        cat.and_then(|c| c.models.iter().find(|m| m.id == remote_model))
            .is_none_or(|e| e.protocols.is_empty() || supports_any(&e.protocols, &[inbound]))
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
    pub(super) pre_parsed_request: Option<super::request_meta::InboundRequestMeta>,
    pub(super) req_t0: Instant,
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
    pub(super) request_meta: super::request_meta::InboundRequestMeta,
    pub(super) raw_body_model: Option<String>,
    pub(super) is_recursive_search: bool,
    pub(super) can_emulate_ws: Option<bool>,
    pub(super) needs_synthetic_search_sanitize: bool,
    pub(super) inbound_web_search: Option<web_search::InboundWebSearchInfo>,
    pub(super) inbound_effort: Option<String>,
    pub(super) route_reasoning_efforts: Vec<String>,
    pub(super) protocol: &'a InboundProtocol,
    pub(super) protocol_str: &'a str,
    pub(super) translatable_protocols: Vec<String>,
    pub(super) all_auth_headers: Vec<String>,
    pub(super) path: &'a str,
    pub(super) path_target: Option<&'a PathModelTarget>,
    pub(super) model: String,
    pub(super) stream: bool,
    pub(super) forward: Vec<Value>,
    pub(super) req_t0: Instant,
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

impl DispatchState<'_> {
    pub(super) fn remaining_budget(&self) -> std::time::Duration {
        self.fed
            .budget
            .saturating_sub(self.req_t0.elapsed())
            .max(std::time::Duration::from_secs(1))
    }

    pub(super) fn mark_private(&mut self, is_private: bool) {
        if is_private {
            self.attempted_private_zone = true;
        }
    }

    pub(super) fn fail_hop(
        &mut self,
        hop: TraceHop,
        status: StatusCode,
        code: &str,
        msg: impl Into<String>,
        is_private: bool,
        target_failure: bool,
    ) -> CandidateStep {
        if target_failure {
            self.had_target_failure = true;
            self.had_affinity_breaking_failure = true;
        }
        self.mark_private(is_private);
        self.tb.hop(hop);
        self.last = Some(pipeline_error_for(self.protocol, status, code, msg));
        CandidateStep::Next
    }

    pub(super) fn fail_translation_err(
        &mut self,
        base_hop: TraceHop,
        target_protocol: &str,
        err: TranslationError,
        is_private: bool,
    ) -> CandidateStep {
        let (status, code, msg, detail) = match err {
            TranslationError::PluginRequired(m) => (
                StatusCode::SERVICE_UNAVAILABLE,
                "protocol_plugin_required",
                m.clone(),
                m,
            ),
            TranslationError::Rejected(m) => {
                (StatusCode::BAD_REQUEST, "unsupported_feature", m.clone(), m)
            }
            TranslationError::Failed(m) => {
                let d = format!("protocol_translation_failed: {m}");
                (StatusCode::BAD_GATEWAY, "translation_failed", m, d)
            }
        };
        let hop = TraceHop {
            upstream_protocol: Some(target_protocol.to_string()),
            translated: true,
            detail: Some(detail),
            ..base_hop
        };
        self.fail_hop(hop, status, code, msg, is_private, false)
    }
}

pub(super) struct ProviderFailArgs<'a> {
    pub(super) candidate: &'a RouteCandidate,
    pub(super) pe: &'a PluginError,
    pub(super) detail: &'a str,
    pub(super) t0: Instant,
    pub(super) target_protocol: &'a str,
    pub(super) needs_translation: bool,
    pub(super) is_private_local: bool,
    pub(super) has_next: bool,
    pub(super) allow_stop: bool,
}

impl DispatchState<'_> {
    pub(super) async fn fail_provider_plugin(
        &mut self,
        args: ProviderFailArgs<'_>,
    ) -> CandidateStep {
        let ProviderFailArgs {
            candidate,
            pe,
            detail,
            t0,
            target_protocol,
            needs_translation,
            is_private_local,
            has_next,
            allow_stop,
        } = args;
        let aff_break = should_break_affinity(None, Some(pe.code));
        let retry = !allow_stop || super::route_resolve::retryable(pe.code);
        self.had_target_failure = true;
        self.had_affinity_breaking_failure |= aff_break;
        let clear = (!retry || !has_next) && aff_break;
        if clear {
            self.cleared_affinity = true;
        }
        self.mark_private(is_private_local);
        self.tb.hop(TraceHop {
            latency_ms: ms_since(t0),
            upstream_protocol: needs_translation.then(|| target_protocol.to_string()),
            translated: needs_translation,
            ..provider_hop(candidate, "failed", Some(detail.to_string()))
        });
        report_outcome(
            &self.s,
            candidate,
            &self.outcome_session,
            OutcomeArgs {
                ok: false,
                detail,
                status: None,
                error_code: Some(pe.code.as_wit()),
                affinity_break: aff_break,
                failover_rebind: false,
                clear_affinity: clear,
            },
        )
        .await;
        self.last = Some(plugin_error_pipeline(self.protocol, pe));
        if retry {
            CandidateStep::Next
        } else {
            CandidateStep::Stop
        }
    }
}

pub(super) fn merge_warnings(base: &mut Vec<String>, extra: Vec<String>) {
    for w in extra {
        if !base.contains(&w) {
            base.push(w);
        }
    }
}

pub(super) fn build_base_req_ctx(
    request_id: &str,
    protocols: (&str, &str),
    models: (&str, &str),
    stream: bool,
    lossy_mode: &str,
    agent_id: Option<&str>,
) -> Value {
    let (from_protocol, to_protocol) = protocols;
    let (inbound_model, upstream_model) = models;
    json!({
        "schema_version": 1,
        "request_id": request_id,
        "from_protocol": from_protocol,
        "to_protocol": to_protocol,
        "inbound_model": inbound_model,
        "upstream_model": upstream_model,
        "stream": stream,
        "lossy_mode": lossy_mode,
        "agent_id": agent_id,
    })
}

pub(super) fn build_resp_ctx(
    request_id: &str,
    protocols: (&str, &str),
    models: (&str, &str),
    stream_ok: bool,
    lossy_mode: &str,
    is_error: bool,
    request_meta: Option<&Value>,
) -> Value {
    let (from_protocol, to_protocol) = protocols;
    let (inbound_model, upstream_model) = models;
    json!({
        "schema_version": 1,
        "request_id": request_id,
        "from_protocol": from_protocol,
        "to_protocol": to_protocol,
        "inbound_model": inbound_model,
        "upstream_model": upstream_model,
        "stream": stream_ok,
        "lossy_mode": lossy_mode,
        "is_error": is_error,
        "request_meta": request_meta,
    })
}

pub(super) async fn report_candidate_status(
    s: &Arc<Shared>,
    candidate: &RouteCandidate,
    outcome_session: &OutcomeSession,
    status: u16,
    detail_prefix: &str,
    had_target_failure: bool,
) {
    let is_ok = status < 400;
    let rebind = is_ok && had_target_failure;
    if is_ok && !rebind {
        let s_bg = Arc::clone(s);
        let cand_bg = candidate.clone();
        let sess_bg = outcome_session.clone();
        let detail = format!("{detail_prefix} {status}");
        tokio::spawn(async move {
            report_outcome(
                &s_bg,
                &cand_bg,
                &sess_bg,
                OutcomeArgs {
                    ok: true,
                    detail: &detail,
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
        let aff_break = !is_ok && should_break_affinity(Some(status), None);
        let detail = format!("{detail_prefix} {status}");
        report_outcome(
            s,
            candidate,
            outcome_session,
            OutcomeArgs {
                ok: is_ok,
                detail: &detail,
                status: Some(status),
                error_code: None,
                affinity_break: aff_break,
                failover_rebind: rebind,
                clear_affinity: aff_break,
            },
        )
        .await;
    }
}

pub(super) async fn report_candidate_retry_status(
    state: &mut DispatchState<'_>,
    candidate: &RouteCandidate,
    status: u16,
    detail_prefix: &str,
    hop: TraceHop,
    is_private: bool,
) -> CandidateStep {
    state.had_target_failure = true;
    state.had_affinity_breaking_failure = true;
    state.mark_private(is_private);
    state.tb.hop(hop);
    state.last = Some(pipeline_error_for(
        state.protocol,
        StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_GATEWAY),
        "upstream_error",
        format!("{detail_prefix} {status}"),
    ));
    report_outcome(
        &state.s,
        candidate,
        &state.outcome_session,
        OutcomeArgs {
            ok: false,
            detail: &format!("{detail_prefix} {status}"),
            status: Some(status),
            error_code: None,
            affinity_break: true,
            failover_rebind: false,
            clear_affinity: false,
        },
    )
    .await;
    CandidateStep::Next
}

pub(super) struct ProviderDoneArgs<'a> {
    pub(super) eff_plugin_id: &'a str,
    pub(super) candidate: &'a RouteCandidate,
    pub(super) pool: String,
    pub(super) billing_mode: BillingMode,
    pub(super) provider_multiplier: f64,
    pub(super) zone: NetworkZone,
    pub(super) upstream_protocol: String,
    pub(super) translated: bool,
    pub(super) stream: bool,
    pub(super) pricing: Option<Value>,
    pub(super) context_window: Option<u64>,
    pub(super) upstream_served_model: Option<ServedModelSlot>,
    pub(super) billing_usage_override: Option<BillingUsageSlot>,
    pub(super) stream_failure_outcome: Option<(RouteCandidate, OutcomeSession)>,
    pub(super) resp: PipelineResponse,
}

pub(super) fn provider_done_step(a: ProviderDoneArgs<'_>) -> CandidateStep {
    CandidateStep::done(
        a.resp,
        DispatchMeta {
            target_type: "provider",
            target_id: Some(format!("{}:{}", a.eff_plugin_id, a.candidate.provider)),
            provider_id: Some(a.candidate.provider.clone()),
            provider_plugin: Some(a.eff_plugin_id.to_string()),
            pool: Some(a.pool),
            billing_mode: a.billing_mode,
            provider_multiplier: a.provider_multiplier,
            zone: a.zone.as_str().to_string(),
            cross_zone_fallback: false,
            upstream_protocol: Some(a.upstream_protocol),
            translated: a.translated,
            stream: a.stream,
            stream_failure_outcome: a.stream_failure_outcome,
            pricing: a.pricing,
            context_window: a.context_window,
            upstream_served_model: a.upstream_served_model,
            billing_usage_override: a.billing_usage_override,
            ..DispatchMeta::default()
        },
    )
}

pub(super) fn finish_warning_headers(
    headers: &mut HeaderMap,
    base: &mut Vec<String>,
    extra: Vec<String>,
    expose: bool,
) {
    merge_warnings(base, extra);
    attach_warning_header(headers, base, expose);
}

pub(super) fn parse_provider_body_parts(resp: &mut Value) -> (u16, u32, Vec<Value>) {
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
    let headers = resp
        .get_mut("headers")
        .and_then(Value::as_array_mut)
        .map(std::mem::take)
        .unwrap_or_default();
    (status, handle, headers)
}

pub(super) type CallOutputAlias = zenpie_host::wasm::CallOutput;

pub(super) fn take_provider_body(out: &CallOutputAlias, handle: u32) -> Body {
    out.take_body(handle).unwrap_or_else(Body::empty)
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
        req_t0,
        tb,
    } = args;
    let cfg_snapshot = s.config();
    let local_zone = NetworkZone::parse_lossy(&cfg_snapshot.zone);
    let is_passthrough = protocol.is_passthrough();
    let default_meta = DispatchMeta {
        zone: local_zone.as_str().to_string(),
        ..DispatchMeta::default()
    };

    let (request_meta, raw_body_model_owned, envelope_stream) =
        if is_passthrough && is_multipart_content_type(headers) {
            let model = if !mw_rewrote_request {
                orig_model.map(str::to_string)
            } else {
                extract_multipart_model(headers, body)
            };
            (
                super::request_meta::InboundRequestMeta::default(),
                model,
                false,
            )
        } else if is_passthrough {
            let model = if !mw_rewrote_request && let Some(m) = orig_model {
                Some(m.to_string())
            } else {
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
                env.model.map(std::borrow::Cow::into_owned)
            };
            (
                super::request_meta::InboundRequestMeta::default(),
                model,
                false,
            )
        } else {
            let meta = match pre_parsed_request {
                Some(m) => m,
                None => match super::request_meta::parse_inbound_request_meta(body) {
                    Ok(m) => m,
                    Err(_) => {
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
            let raw_model = meta.model.clone();
            let stream_flag = meta.stream;
            (meta, raw_model, stream_flag)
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
    let bare_model = model.split_once('/').map_or(model.as_str(), |(_, b)| b);
    if !caller.allows_model(&model, bare_model) {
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
        path_target.map_or(envelope_stream, PathModelTarget::is_stream)
    };
    let compiled_table = s.protocol.compiled_table(&s).await;
    let has_router_plugin = s.bus.active(Slot::Router).is_some();
    let need_routing_inspect = !is_passthrough
        && has_router_plugin
        && s.bus.active(Slot::Protocol).is_some()
        && router_needs_message_features(&cfg_snapshot.router, &model);
    let body_has_reasoning =
        !is_passthrough && body_mentions_reasoning(body, &compiled_table.reasoning_markers);
    let body_has_web_search = !is_passthrough
        && web_search::body_mentions_web_search(body, &compiled_table.web_search_markers);
    let body_has_nested_reasoning_wrapper = body_has_reasoning
        && (super::contains_subslice(body, b"extra_body")
            || super::contains_subslice(body, b"chat_template_kwargs")
            || super::contains_subslice(body, b"\"google\""));
    let need_effort_inspect = body_has_reasoning
        && (request_meta.inbound_effort.is_none() || body_has_nested_reasoning_wrapper);
    let need_sync_inspect = body_has_web_search || need_effort_inspect || need_routing_inspect;
    let (want_context, want_preview) = if !is_passthrough && s.bus.active(Slot::Protocol).is_some()
    {
        crate::gateway::pipeline::usage_plugin::context_capture_flags(&s).await
    } else {
        (false, false)
    };
    let publisher = guard.map(InFlightGuard::publisher);
    let preview_key = presented_api_key_for(
        headers,
        path_target.and_then(|p| p.query_api_key.as_deref()),
        protocol,
    )
    .map(str::to_owned);
    let publish = move |s: &Shared, inspection: &super::reasoning::InboundInspection| {
        if let Some(publisher) = publisher {
            let secrets: Vec<_> = preview_key.as_deref().into_iter().collect();
            publisher.inspect(
                s,
                &secrets,
                inspection.context_breakdown.as_ref(),
                inspection
                    .preview_sections
                    .as_ref()
                    .filter(|_| want_preview),
            );
        }
    };
    let inspect_ctx = CallContext::host().with_budget(fed.budget);
    let (inspection, pending_inspection) = if need_sync_inspect {
        let inspected = inspect_inbound(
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
        .await;
        publish(&s, &inspected);
        (inspected, None)
    } else if want_context || want_preview {
        let s_bg = Arc::clone(&s);
        let ctx_bg = inspect_ctx.clone();
        let proto_bg = protocol.clone();
        let path_bg = path.to_string();
        let headers_bg = headers.clone();
        let body_bg = body.clone();
        let handle = tokio::spawn(async move {
            let inspected = inspect_inbound(
                &s_bg,
                &ctx_bg,
                &proto_bg,
                &path_bg,
                &headers_bg,
                &body_bg,
                super::reasoning::InspectOptions {
                    include_context: want_context,
                    include_preview: want_preview,
                },
            )
            .await;
            publish(&s_bg, &inspected);
            inspected
        });
        (
            super::reasoning::InboundInspection::default(),
            Some(Arc::new(tokio::sync::Mutex::new(Some(handle)))),
        )
    } else {
        (super::reasoning::InboundInspection::default(), None)
    };
    let inbound_effort = inspection
        .reasoning_effort
        .or_else(|| request_meta.inbound_effort.clone())
        .or_else(|| {
            body_has_reasoning
                .then(|| zenpie_x::json::from_slice::<Value>(body).ok())
                .flatten()
                .and_then(|v| super::reasoning::extract_fallback_inbound_effort(&v))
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
        super::telemetry::count_offered_tools_meta(
            protocol,
            telemetry_spec.as_deref(),
            &request_meta,
            body,
        )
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
    let service_tier = request_meta.service_tier.clone();
    let route_now_ms = s.now_ms();
    let features = if is_passthrough {
        passthrough_route_features(headers, &caller.key_id, &model)
    } else {
        extract_route_features_meta(
            inspection.routing_features.as_ref(),
            request_meta.prompt_cache_key.as_deref(),
            request_meta.metadata_session_id.as_deref(),
            headers,
            &caller.key_id,
            &model,
        )
    };
    let (initial_purpose, purpose_tag) = classify_inference_purpose_meta(
        fed.purpose_hint.as_deref(),
        key_purpose.as_deref(),
        fed.subagent_hint.as_deref(),
        protocol_str,
        features.is_compact,
        request_meta.request_max_tokens(),
        &request_meta.prompt_snippet,
    );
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
        .map_or(model.as_str(), String::as_str);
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
                .has_enabled_model(&cfg_snapshot, &active_plugins, &model);
        if !matched_known_model {
            let (default_cands, default_trace) = resolve_route_candidates(
                &s,
                RouteQuery {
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
        let (status, code, msg) = if !has_router_plugin {
            let has_rules = cfg_snapshot.router.routes.iter().any(|r| r.name == model)
                || cfg_snapshot.router.aliases.contains_key(&model);
            let installed = s.installed_slot_plugin_id(Slot::Router);
            if has_rules {
                let m = match installed {
                    Some(pid) => format!(
                        "模型路由（{model}）需要启用路由插件：检测到已安装但未启用，请在「插件管理」中启用 {pid}，或使用「供应商/模型」直连名称"
                    ),
                    None => format!(
                        "模型路由（{model}）需要模型路由插件（router 槽位）：请在「插件管理」中安装并启用路由插件，或使用「供应商/模型」直连名称"
                    ),
                };
                (StatusCode::SERVICE_UNAVAILABLE, "router_plugin_required", m)
            } else if direct_target.contains('/') {
                let m = format!(
                    "未找到可用的直连模型：{model}（请确认对应供应商插件已启用、已配置密钥且该模型已启用；若刚清理缓存或更新插件，请等待模型目录刷新后重试）"
                );
                (StatusCode::NOT_FOUND, "model_not_found", m)
            } else {
                let m = match installed {
                    Some(pid) => format!(
                        "没有可用路由：{model}（当前未启用路由插件，可使用「供应商/模型」直连，或在「插件管理」中启用 {pid}）"
                    ),
                    None => format!(
                        "没有可用路由：{model}（当前未启用路由插件，可使用「供应商/模型」直连，或在「插件管理」中安装并启用 router 槽位插件）"
                    ),
                };
                (StatusCode::NOT_FOUND, "model_not_found", m)
            }
        } else {
            (
                StatusCode::NOT_FOUND,
                "model_not_found",
                format!("没有可用路由：{model}"),
            )
        };
        tb.trace.error_summary = Some(msg.clone());
        return (
            pipeline_error_for(protocol, status, code, msg),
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
        request_meta,
        raw_body_model: raw_body_model_owned,
        is_recursive_search,
        can_emulate_ws: None,
        needs_synthetic_search_sanitize,
        inbound_web_search,
        inbound_effort,
        route_reasoning_efforts,
        protocol,
        protocol_str,
        translatable_protocols,
        all_auth_headers: compiled_table.all_auth_headers.clone(),
        path,
        path_target,
        model: model.clone(),
        stream,
        forward,
        req_t0,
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
        match step_fut.await {
            CandidateStep::Next => continue,
            CandidateStep::Stop => break,
            CandidateStep::Done(boxed) => {
                let (resp, mut meta) = *boxed;
                meta.capture_preview = want_preview;
                meta.context_breakdown = inbound_context_breakdown;
                meta.preview_sections = inbound_preview_sections;
                meta.pending_inspection = pending_inspection;
                apply_attribution(&mut meta, route_kind, route_name);
                return (resp, meta);
            }
        }
    }
    let mut default_meta = DispatchMeta {
        context_breakdown: inbound_context_breakdown,
        preview_sections: inbound_preview_sections,
        pending_inspection,
        ..default_meta
    };
    apply_attribution(&mut default_meta, route_kind, route_name);
    if state.had_affinity_breaking_failure && !state.cleared_affinity {
        report_clear_affinity(&s, &state.outcome_session, "all_candidates_failed").await;
    }
    if !state.attempted_any_candidate && state.last.is_none() {
        let msg = format!("没有可用路由：{model}");
        state.tb.trace.error_summary = Some(msg.clone());
        return (
            pipeline_error_for(protocol, StatusCode::NOT_FOUND, "model_not_found", msg),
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
