//! 模型推理解析与多候选故障转移总控调度器（洋葱中间件桥接、安全域门禁与候选循环）。

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Instant;

use axum::body::Bytes;
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use serde_json::{Value, json};
use zenpie_api::{NetworkZone, PipelineSurface, federation_headers};
use zenpie_host::Slot;
use zenpie_host::bus::CallContext;

use super::auth::{
    Caller, FederationContext, authenticate_for, check_federation_headers_for, pipeline_error_for,
    presented_api_key_with_query,
};
use super::catalog::{attach_pipeline_exhausted, attach_pipeline_request_id, supports_any};
use super::dispatch_peer::dispatch_peer_candidate;
use super::dispatch_provider::dispatch_provider_candidate;
use super::reasoning::extract_inbound_reasoning_effort;
use super::route_resolve::{
    OutcomeSession, RouteCandidate, RouteQuery, ask_router, collect_forward_headers, ms_since,
    report_clear_affinity, resolve_provider_qualified_candidates, resolve_route_candidates,
};
use super::telemetry::{summarize_error_text, wrap_telemetry_body};
use super::{GeminiTarget, InferenceProtocol, web_search};
use crate::gateway::Shared;
use crate::gateway::pipeline::{
    MiddlewareContext, OnRequestOutcome, PipelineRequest, PipelineResponse, b64,
    fail_closed_response, scope_violation_response,
};
use crate::gateway::protocol::{normalize_protocol, same_protocol};
use crate::gateway::provider_models::active_provider_plugins;
use crate::gateway::routing::{extract_route_features, passthrough_route_features};
use crate::gateway::trace::TraceBuilder;

/// 模型代理入口：处理请求并为通过鉴权的调用留下一条追踪记录（08 规范 §6.2）。
pub(super) async fn proxy(
    s: Arc<Shared>,
    headers: HeaderMap,
    body: Bytes,
    protocol: InferenceProtocol,
    path: &str,
    gemini: Option<GeminiTarget>,
) -> Response {
    let mut tb = TraceBuilder::new_at(s.instance_id(), "inference", s.now_ms());
    tb.trace.protocol = Some(protocol.as_str().to_string());
    let mut trace_pushed = false;
    let resp = proxy_inner(
        Arc::clone(&s),
        headers,
        body,
        ProxyTarget {
            protocol,
            path,
            gemini: gemini.as_ref(),
        },
        &mut tb,
        &mut trace_pushed,
    )
    .await;
    // 未通过鉴权的请求不记录，避免匿名请求冲刷环形缓冲；已由流式遥测前推入的不再重复写入
    if !trace_pushed && tb.trace.key_id.is_some() {
        let rid = resp
            .headers()
            .get(federation_headers::REQUEST_ID)
            .and_then(|v| v.to_str().ok())
            .map(str::to_string);
        s.traces
            .push(tb.finish(resp.status().as_u16(), rid.as_deref()));
    }
    resp
}

pub(super) struct DispatchMeta {
    pub(super) target_type: &'static str,
    pub(super) target_id: Option<String>,
    pub(super) zone: String,
    pub(super) cross_zone_fallback: bool,
    pub(super) upstream_protocol: Option<String>,
    pub(super) translated: bool,
    pub(super) stream: bool,
}

struct ProxyTarget<'a> {
    protocol: InferenceProtocol,
    path: &'a str,
    gemini: Option<&'a GeminiTarget>,
}

async fn proxy_inner(
    s: Arc<Shared>,
    mut headers: HeaderMap,
    mut body: Bytes,
    target: ProxyTarget<'_>,
    tb: &mut TraceBuilder,
    trace_pushed: &mut bool,
) -> Response {
    let ProxyTarget {
        protocol,
        path,
        gemini,
    } = target;
    let query_key = gemini.and_then(|g| g.query_api_key.as_deref());
    let caller = match authenticate_for(&s, &headers, query_key, protocol) {
        Ok(c) => c,
        Err(r) => return r,
    };
    let req_t0 = Instant::now();
    let presented_key = presented_api_key_with_query(&headers, query_key).map(str::to_string);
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

    let orig_model = match gemini {
        Some(g) => Some(g.model.clone()),
        None => serde_json::from_slice::<Value>(&body)
            .ok()
            .and_then(|v| v.get("model").and_then(Value::as_str).map(str::to_string)),
    };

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

    let cfg_zone = s.config().zone;
    let mut mw_ctx = MiddlewareContext {
        request_id: fed.request_id.clone(),
        surface: PipelineSurface::Inference,
        agent_id: effective_agent.clone(),
        model: orig_model.clone(),
        target_zone: Some(cfg_zone.clone()),
        short_circuited_by: None,
        middleware_meta: BTreeMap::new(),
        trace_ids: Vec::new(),
    };

    let mut passed_mws = Vec::new();
    let mut mw_rewrote_request = false;
    if s.pipeline
        .has_active_middlewares(&s, PipelineSurface::Inference)
    {
        let p_req = PipelineRequest {
            method: "POST".into(),
            url: path.to_string(),
            headers,
            body,
        };
        match s.pipeline.run_on_request(&s, p_req, mw_ctx).await {
            OnRequestOutcome::Continue { req, ctx, passed } => {
                headers = req.headers;
                body = req.body;
                mw_ctx = ctx;
                passed_mws = passed;
                mw_rewrote_request = !passed_mws.is_empty();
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
                s.pipeline.emit_event(
                    &s,
                    "request.completed",
                    json!({
                        "request_id": fed.request_id,
                        "surface": "inference",
                        "agent_id": effective_agent,
                        "model": ctx.model,
                        "target_type": "short_circuit",
                        "target_id": by,
                        "zone": cfg_zone,
                        "cross_zone_fallback": false,
                        "status": status,
                        "ttft_ms": ms_since(req_t0),
                        "latency_ms": ms_since(req_t0),
                        "middleware_trace": ctx.trace_ids,
                    }),
                    &extra_secrets,
                );
                return final_resp.into_axum();
            }
            OnRequestOutcome::FailClosed { plugin_id, message } => {
                s.pipeline.emit_event(
                    &s,
                    "request.failed",
                    json!({
                        "request_id": fed.request_id,
                        "surface": "inference",
                        "agent_id": effective_agent,
                        "error_code": "middleware_failed",
                        "plugin_id": plugin_id,
                        "stage": "middleware.on_request",
                        "latency_ms": ms_since(req_t0),
                    }),
                    &extra_secrets,
                );
                return attach_pipeline_request_id(
                    fail_closed_response(&plugin_id, &message),
                    &fed.request_id,
                )
                .into_axum();
            }
            OnRequestOutcome::ScopeViolation { plugin_id, message } => {
                s.pipeline.emit_event(
                    &s,
                    "request.failed",
                    json!({
                        "request_id": fed.request_id,
                        "surface": "inference",
                        "agent_id": effective_agent,
                        "error_code": "scope_violation",
                        "plugin_id": plugin_id,
                        "stage": "middleware.on_request",
                        "latency_ms": ms_since(req_t0),
                    }),
                    &extra_secrets,
                );
                return attach_pipeline_request_id(
                    scope_violation_response(&plugin_id, &message),
                    &fed.request_id,
                )
                .into_axum();
            }
        }
    }

    let (p_resp, dmeta) = proxy_dispatch(
        Arc::clone(&s),
        ProxyDispatchArgs {
            caller: &caller,
            fed: &fed,
            effective_agent: effective_agent.as_deref(),
            headers: &headers,
            body: &body,
            protocol,
            path,
            gemini,
            mw_rewrote_request,
            orig_model: orig_model.as_deref(),
            tb,
        },
    )
    .await;

    let final_resp = if passed_mws.is_empty() {
        p_resp
    } else {
        mw_ctx.target_zone = Some(dmeta.zone.clone());
        s.pipeline
            .run_on_response(p_resp, &mw_ctx, passed_mws)
            .await
    };
    let final_resp = attach_pipeline_request_id(final_resp, &fed.request_id);
    let status = final_resp.status.as_u16();
    let elapsed = ms_since(req_t0);
    if status < 400 {
        s.pipeline.emit_event(
            &s,
            "request.completed",
            json!({
                "request_id": fed.request_id,
                "surface": "inference",
                "agent_id": effective_agent,
                "model": tb.trace.model,
                "inbound_protocol": protocol.as_str(),
                "upstream_protocol": dmeta.upstream_protocol.as_deref().unwrap_or(protocol.as_str()),
                "translated": dmeta.translated,
                "target_type": dmeta.target_type,
                "target_id": dmeta.target_id,
                "zone": dmeta.zone,
                "cross_zone_fallback": dmeta.cross_zone_fallback,
                "status": status,
                "ttft_ms": elapsed,
                "latency_ms": elapsed,
                "middleware_trace": mw_ctx.trace_ids,
            }),
            &extra_secrets,
        );
    } else {
        s.pipeline.emit_event(
            &s,
            "request.failed",
            json!({
                "request_id": fed.request_id,
                "surface": "inference",
                "agent_id": effective_agent,
                "model": tb.trace.model,
                "inbound_protocol": protocol.as_str(),
                "upstream_protocol": dmeta.upstream_protocol.as_deref().unwrap_or(protocol.as_str()),
                "translated": dmeta.translated,
                "error_code": format!("http_{status}"),
                "stage": dmeta.target_type,
                "latency_ms": elapsed,
            }),
            &extra_secrets,
        );
    }
    // 先把初始追踪写入环形缓冲，再启动零缓冲遥测透传任务，确保 update_telemetry 绝不早于 push
    let mut init_trace = tb.trace.clone();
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
    s.traces.push(init_trace);
    *trace_pushed = true;

    // 仅在响应头显式声明 text/event-stream 时直接锁定 SSE；否则交由 Auto 依据首字节识别
    // SSE（含漏设 Content-Type 的 OpenAI 代理）与 JSON / Gemini 非 SSE 数组流。
    let hint_sse = final_resp
        .headers
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|ct| ct.to_ascii_lowercase().contains("text/event-stream"));
    let _ = dmeta.stream;
    let final_resp = wrap_telemetry_body(
        Arc::clone(&s),
        fed.request_id.clone(),
        protocol,
        hint_sse,
        req_t0,
        final_resp,
    );
    final_resp.into_axum()
}

pub(super) fn headers_map_to_wire(headers: &HeaderMap) -> Vec<Value> {
    headers
        .iter()
        .map(|(k, v)| json!({"name": k.as_str(), "value": b64(v.as_bytes())}))
        .collect()
}

/// 解析 Peer 候选的目标上游协议（14 规范 §5.2 / D5）：
/// - 路由候选显式指定 `protocol` 时直接采用；
/// - 否则查 Peer 目录中该模型原生支持的协议：若包含入站协议 `inbound` 则同协议直通；
///   若仅支持其他协议 `N` 且入口节点激活了可转换 `inbound -> N` 的 `protocol` 插件，则选用 `N` 做入口兜底转换。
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
    let catalogs = s.peers.catalogs();
    let Some((_, cat)) = catalogs.get(peer_id) else {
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
}

/// 核对联邦 Peer 的 `FederationCatalog` 是否允许以非对话透传协议 `inbound` 单跳转发 `remote_model`
/// （14-protocol-translation.md §2.2）：
/// - 对端尚未缓存目录、对端目录未列出该限定名，或对端该模型条目 `protocols` 为空（未限制协议）时放行单跳；
/// - 对端目录明确声明了该模型的 `protocols` 列表时，必须包含相同入站协议 `inbound`。
pub(super) fn peer_catalog_supports_passthrough(
    s: &Shared,
    peer_id: &str,
    remote_model: &str,
    inbound: &str,
) -> bool {
    let catalogs = s.peers.catalogs();
    let Some((_, cat)) = catalogs.get(peer_id) else {
        return true;
    };
    let Some(entry) = cat.models.iter().find(|m| m.id == remote_model) else {
        return true;
    };
    entry.protocols.is_empty() || supports_any(&entry.protocols, &[inbound])
}

fn is_passthrough_candidate_compatible(
    s: &Shared,
    candidate: &RouteCandidate,
    inbound_model: &str,
    inbound_protocol: &str,
) -> bool {
    if let Some(p) = candidate
        .protocol
        .as_deref()
        .filter(|p| !p.trim().is_empty())
        && !same_protocol(p, inbound_protocol)
    {
        return false;
    }
    if candidate.is_peer()
        && let Some(peer_id) = candidate.resolved_peer_id()
    {
        let eff_model = candidate
            .model
            .as_deref()
            .filter(|m| !m.is_empty())
            .unwrap_or(inbound_model);
        if !peer_catalog_supports_passthrough(s, peer_id, eff_model, inbound_protocol) {
            return false;
        }
    }
    true
}

pub(super) struct ProxyDispatchArgs<'a> {
    pub(super) caller: &'a Caller,
    pub(super) fed: &'a FederationContext,
    pub(super) effective_agent: Option<&'a str>,
    pub(super) headers: &'a HeaderMap,
    pub(super) body: &'a Bytes,
    pub(super) protocol: InferenceProtocol,
    pub(super) path: &'a str,
    pub(super) gemini: Option<&'a GeminiTarget>,
    pub(super) mw_rewrote_request: bool,
    pub(super) orig_model: Option<&'a str>,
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
    pub(super) cfg_snapshot: zenpie_core::config::GatewayConfig,
    pub(super) local_zone: NetworkZone,
    pub(super) proto_cfg: zenpie_core::config::ProtocolConfigRecord,
    pub(super) is_passthrough: bool,
    pub(super) caller: &'a Caller,
    pub(super) fed: &'a FederationContext,
    pub(super) effective_agent: Option<&'a str>,
    pub(super) headers: &'a HeaderMap,
    pub(super) body: Bytes,
    pub(super) request: Value,
    pub(super) raw_body_model: Option<String>,
    pub(super) is_recursive_search: bool,
    pub(super) inbound_web_search: Option<web_search::InboundWebSearchInfo>,
    pub(super) inbound_effort: Option<String>,
    pub(super) protocol: InferenceProtocol,
    pub(super) protocol_str: &'static str,
    pub(super) translatable_protocols: Vec<String>,
    pub(super) path: &'a str,
    pub(super) gemini: Option<&'a GeminiTarget>,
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

pub(super) async fn proxy_dispatch(
    s: Arc<Shared>,
    args: ProxyDispatchArgs<'_>,
) -> (PipelineResponse, DispatchMeta) {
    let ProxyDispatchArgs {
        caller,
        fed,
        effective_agent,
        headers,
        body,
        protocol,
        path,
        gemini,
        mw_rewrote_request,
        orig_model,
        tb,
    } = args;
    let cfg_snapshot = s.config();
    let local_zone = NetworkZone::parse_lossy(&cfg_snapshot.zone);
    let proto_cfg = cfg_snapshot.protocol.clone();
    let is_passthrough = protocol.is_passthrough();
    let default_meta = DispatchMeta {
        target_type: "provider",
        target_id: None,
        zone: local_zone.as_str().to_string(),
        cross_zone_fallback: false,
        upstream_protocol: None,
        translated: false,
        stream: false,
    };

    let mut request: Value = match serde_json::from_slice(body) {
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
    };
    let is_recursive_search = headers.get(federation_headers::SEARCHING).is_some();
    let sanitized_body_owned: Option<Bytes> = if !is_passthrough
        && web_search::body_mentions_synthetic_search(body)
        && web_search::sanitize_synthetic_search_history(protocol, &mut request)
    {
        serde_json::to_vec(&request).ok().map(Bytes::from)
    } else {
        None
    };
    let body: &Bytes = sanitized_body_owned.as_ref().unwrap_or(body);
    let inbound_web_search = if !is_passthrough && web_search::body_mentions_web_search(body) {
        web_search::extract_inbound_web_search(protocol, &request)
    } else {
        None
    };
    let raw_body_model_owned = request
        .get("model")
        .and_then(Value::as_str)
        .map(str::to_string);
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
    let model = match gemini {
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
    // 中间件改写为越界安全域的 Peer 模型时，立即以 scope_violation 拦截（12 规范 §3.5）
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
        match gemini {
            Some(g) => g.is_stream(),
            None => request
                .get("stream")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        }
    };
    let inbound_effort = if is_passthrough {
        None
    } else {
        extract_inbound_reasoning_effort(protocol, &request)
    };
    tb.trace.reasoning_effort = inbound_effort.clone();
    tb.trace.tools_offered = if is_passthrough {
        None
    } else {
        super::telemetry::count_offered_tools(protocol, &request)
    };
    let protocol_str = protocol.as_str();
    let translatable_protocols = if is_passthrough {
        Vec::new()
    } else {
        s.protocol.translatable_targets(&s, protocol_str).await
    };
    tracing::debug!(key = %caller.key_id, agent = ?effective_agent, %model, protocol = %protocol_str, req_id = %fed.request_id, "模型请求");

    // Resolution priority:
    // 1. Exact route / alias / route-candidate provider-qualified match (without falling back to default_route)
    // 2. Discovered enabled provider-qualified `{provider_id}/{model_id}` match
    // 3. Direct peer-qualified `{peer_id}/{remote_model}` match
    // 4. Built-in `default_route` fallback
    let has_external_router = s.bus.active(Slot::Router).is_some();
    let route_now_ms = s.now_ms();
    let features = if is_passthrough {
        passthrough_route_features(headers, &caller.key_id, &model)
    } else {
        extract_route_features(&request, headers, protocol_str, &caller.key_id, &model)
    };
    let (mut candidates, decision_trace) = resolve_route_candidates(
        &s,
        RouteQuery {
            request: &request,
            protocol,
            translatable_protocols: &translatable_protocols,
            model: &model,
            agent: effective_agent,
            stream,
            exact_only: !has_external_router,
            now_ms: route_now_ms,
            features: &features,
        },
    )
    .await;
    tb.trace.decision = decision_trace;
    if candidates.is_empty() {
        candidates = resolve_provider_qualified_candidates(
            &s,
            &cfg_snapshot,
            &model,
            protocol_str,
            &translatable_protocols,
        );
    }
    if candidates.is_empty()
        && let Some((peer_id, remote_model)) = model.split_once('/')
        && cfg_snapshot.peers.iter().any(|p| p.id == peer_id)
    {
        candidates.push(RouteCandidate {
            id: None,
            target: "peer".into(),
            plugin: String::new(),
            provider: String::new(),
            peer_id: Some(peer_id.to_string()),
            model: Some(remote_model.to_string()),
            pool: None,
            protocol: None,
            allow_protocol_translation: !is_passthrough,
            allow_cross_zone_fallback: false,
        });
    }
    if candidates.is_empty() && !has_external_router {
        let router_cfg_for_exact = if !cfg_snapshot.router.is_empty() {
            cfg_snapshot.router.clone()
        } else {
            zenpie_core::router::RouterConfig::from_legacy_value(
                &cfg_snapshot.settings("router-core", "default"),
            )
        };
        let active_plugins = active_provider_plugins(&s);
        let matched_known_model = router_cfg_for_exact.resolve_route_exact(&model).is_some()
            || s.provider_models
                .find_by_provider_qualified_for_active_plugins(
                    &cfg_snapshot,
                    &active_plugins,
                    &model,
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
            let default_ctx = json!({
                "op": "route",
                "model": model,
                "protocol": protocol.router_compat_str(),
                "canonical_protocol": protocol_str,
                "translatable_protocols": translatable_protocols,
                "agent": effective_agent,
                "stream": stream,
                "default_only": true,
            });
            if let Ok(v) = ask_router(&s, default_ctx).await {
                candidates = serde_json::from_value(v).unwrap_or_default();
            }
        }
    }
    if candidates.is_empty() {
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
    // 原样透传原生 Agent 的 User-Agent、协议头及自定义业务头，仅剥离凭据、逐跳与 x-zenpie-* 内部头
    let forward = collect_forward_headers(headers);

    let total = candidates.len();
    let mut state = DispatchState {
        s: Arc::clone(&s),
        cfg_snapshot,
        local_zone,
        proto_cfg,
        is_passthrough,
        caller,
        fed,
        effective_agent,
        headers,
        body: body.clone(),
        request,
        raw_body_model: raw_body_model_owned,
        is_recursive_search,
        inbound_web_search,
        inbound_effort,
        protocol,
        protocol_str,
        translatable_protocols,
        path,
        gemini,
        model: model.clone(),
        stream,
        forward,
        ctx: CallContext::host().with_budget(fed.budget),
        outcome_session: OutcomeSession {
            session_key: features.session_key.clone(),
            route_model: model.clone(),
            first_user_hash: features.first_user_hash.clone(),
        },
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
        let step = if candidate.is_peer() {
            dispatch_peer_candidate(&mut state, candidate, has_next).await
        } else {
            dispatch_provider_candidate(&mut state, candidate, has_next).await
        };
        match step {
            CandidateStep::Next => continue,
            CandidateStep::Stop => break,
            CandidateStep::Done(boxed) => return *boxed,
        }
    }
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
