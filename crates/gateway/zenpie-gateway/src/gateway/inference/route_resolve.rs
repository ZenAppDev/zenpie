use std::time::{Duration, Instant};

use axum::body::Bytes;
use axum::http::{HeaderMap, HeaderName, HeaderValue};
use zenpie_api::{RouteDecisionTrace, TraceHop};
use zenpie_host::Slot;
use zenpie_host::bus::{CallContext, ErrorCode, PluginError};
use zenpie_x::json::{Value, json};

use super::dispatch_provider_prep::{effective_provider_plugin, is_provider_plugin_active};
use super::{CONTROL_BUDGET, InboundProtocol};
use crate::gateway::Shared;
use crate::gateway::pipeline::{b64, iter_wire_headers};
use crate::gateway::protocol::{normalize_protocol, same_protocol};
use crate::gateway::provider_models::{active_provider_plugins, normalize_effort_list};
use crate::gateway::routing::{
    RouteFeatures, RouterStepReply, build_prompt_digest, finalize_prompt_digest, parse_router_reply,
};
use crate::gateway::trace::{TraceBuilder, hop};

fn default_target() -> String {
    "provider".into()
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, serde::Deserialize)]
pub(super) struct RouteCandidate {
    #[serde(default)]
    pub(super) id: Option<String>,
    #[serde(default = "default_target")]
    pub(super) target: String,
    #[serde(default, deserialize_with = "zenpie_x::json::default_on_null")]
    pub(super) plugin: String,
    #[serde(default, deserialize_with = "zenpie_x::json::default_on_null")]
    pub(super) provider: String,
    #[serde(default)]
    pub(super) peer_id: Option<String>,
    #[serde(default)]
    pub(super) model: Option<String>,
    #[serde(default)]
    pub(super) pool: Option<String>,
    #[serde(default)]
    pub(super) protocol: Option<String>,
    #[serde(default = "default_true")]
    pub(super) allow_protocol_translation: bool,
}

impl RouteCandidate {
    pub(super) fn is_peer(&self) -> bool {
        self.target == "peer" || self.plugin == "peer"
    }

    pub(super) fn resolved_peer_id(&self) -> Option<&str> {
        self.peer_id
            .as_deref()
            .filter(|s| !s.is_empty())
            .or_else(|| (!self.provider.is_empty()).then_some(self.provider.as_str()))
    }
}

pub(super) fn resolve_matched_route_efforts(
    s: &Shared,
    model: &str,
    matched_exact: bool,
    matched_default: bool,
) -> Vec<String> {
    if !matched_exact && !matched_default {
        return Vec::new();
    }
    let router_cfg = crate::gateway::state::effective_router_config(s);
    let route = if matched_exact {
        router_cfg.resolve_route_exact(model)
    } else {
        router_cfg.resolve_route(model)
    };
    route
        .map(|r| normalize_effort_list(&r.reasoning_efforts))
        .unwrap_or_default()
}

pub(super) fn router_needs_message_features(
    router: &zenpie_core::router::RouterConfig,
    model: &str,
) -> bool {
    if router.is_empty() {
        return true;
    }
    router.resolve_route(model).is_some_and(|r| {
        r.decision.is_some() || r.candidates.iter().any(|c| c.supports_images == Some(true))
    })
}

pub(super) fn is_passthrough_candidate_compatible(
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
        if !super::dispatch::peer_catalog_supports_passthrough(
            s,
            peer_id,
            eff_model,
            inbound_protocol,
        ) {
            return false;
        }
    }
    true
}

pub(super) async fn ask_router(s: &Shared, ctx: Value) -> Result<Value, PluginError> {
    if s.bus.active(Slot::Router).is_none() {
        return Err(PluginError::new(
            ErrorCode::Unsupported,
            "router_plugin_inactive",
        ));
    }
    let payload = zenpie_x::json::to_vec(&json!({"route-ctx": ctx})).unwrap_or_default();
    s.bus
        .invoke_value(
            &CallContext::host().with_budget(CONTROL_BUDGET),
            Slot::Router,
            "select-candidates",
            &payload,
        )
        .await
        .map_err(|e| e.into_plugin_error())
}

pub(super) fn resolve_preferred_target_protocol(
    preferred: Option<&str>,
    inbound_protocol: &str,
    supported_protocols: &[String],
    translatable_protocols: &[String],
    allow_protocol_translation: bool,
) -> Option<String> {
    let forced = normalize_protocol(preferred?);
    if forced.is_empty() || zenpie_core::router::is_passthrough_only_protocol(&forced) {
        return None;
    }
    let provider_supports = supported_protocols.is_empty()
        || supported_protocols
            .iter()
            .any(|p| normalize_protocol(p) == forced);
    if !provider_supports {
        return None;
    }
    let inbound = normalize_protocol(inbound_protocol);
    if inbound == forced {
        return Some(forced);
    }
    if allow_protocol_translation
        && translatable_protocols
            .iter()
            .any(|tp| normalize_protocol(tp) == forced)
    {
        return Some(forced);
    }
    None
}

pub(super) fn resolve_provider_qualified_candidates(
    s: &Shared,
    cfg: &zenpie_core::config::GatewayConfig,
    model: &str,
    inbound_protocol: &str,
    translatable_protocols: &[String],
) -> Vec<RouteCandidate> {
    if cfg.router.is_direct_model_disabled(model) {
        return Vec::new();
    }
    let active_plugins = active_provider_plugins(s);
    let Some((entry, item)) = s
        .provider_models
        .find_by_provider_qualified_for_active_plugins(cfg, &active_plugins, model)
    else {
        return Vec::new();
    };
    let raw_protos = if item.protocols.is_empty() {
        &entry.protocols
    } else {
        &item.protocols
    };
    let mut norm_protos: Vec<String> = raw_protos
        .iter()
        .map(|p| normalize_protocol(p))
        .filter(|p| !p.is_empty())
        .collect();
    if norm_protos.is_empty() {
        norm_protos.push("openai_chat".to_string());
    }
    let inbound = normalize_protocol(inbound_protocol);
    let allow_tx = !zenpie_core::router::is_passthrough_only_protocol(&inbound);
    let preferred = cfg.provider_preferred_protocol(&entry.plugin_id, &entry.provider_id);
    let chosen_proto = resolve_preferred_target_protocol(
        preferred.as_deref(),
        &inbound,
        &norm_protos,
        translatable_protocols,
        allow_tx,
    )
    .or_else(|| {
        if norm_protos.iter().any(|p| p == &inbound) {
            Some(inbound)
        } else {
            translatable_protocols
                .iter()
                .map(|p| normalize_protocol(p))
                .find(|tp| norm_protos.iter().any(|cp| cp == tp))
                .or_else(|| {
                    (allow_tx && s.bus.active(Slot::Protocol).is_none()).then(|| {
                        preferred
                            .as_deref()
                            .map(normalize_protocol)
                            .filter(|p| {
                                !p.is_empty()
                                    && !zenpie_core::router::is_passthrough_only_protocol(p)
                                    && norm_protos.iter().any(|cp| cp == p)
                            })
                            .or_else(|| {
                                norm_protos
                                    .iter()
                                    .find(|p| !zenpie_core::router::is_passthrough_only_protocol(p))
                                    .cloned()
                            })
                    })?
                })
        }
    });
    let Some(target_proto) = chosen_proto else {
        return Vec::new();
    };
    vec![RouteCandidate {
        id: None,
        target: "provider".into(),
        plugin: entry.plugin_id.clone(),
        provider: entry.provider_id.clone(),
        peer_id: None,
        model: Some(item.id.clone()),
        pool: (!entry.pool.is_empty()).then_some(entry.pool.clone()),
        protocol: Some(target_proto),
        allow_protocol_translation: allow_tx,
    }]
}

pub(super) fn resolve_direct_model_candidates(
    s: &Shared,
    cfg: &zenpie_core::config::GatewayConfig,
    target: &str,
    inbound_protocol: &str,
    translatable_protocols: &[String],
    allow_peer_translation: bool,
) -> Vec<RouteCandidate> {
    if cfg.router.is_direct_model_disabled(target) {
        return Vec::new();
    }
    let mut cands = resolve_provider_qualified_candidates(
        s,
        cfg,
        target,
        inbound_protocol,
        translatable_protocols,
    );
    if cands.is_empty()
        && let Some((peer_id, remote_model)) = target.split_once('/')
        && cfg.peers.iter().any(|p| p.enabled && p.id == peer_id)
    {
        cands.push(RouteCandidate {
            id: None,
            target: "peer".into(),
            plugin: String::new(),
            provider: String::new(),
            peer_id: Some(peer_id.to_string()),
            model: Some(remote_model.to_string()),
            pool: None,
            protocol: None,
            allow_protocol_translation: allow_peer_translation,
        });
    }
    cands
}

pub(super) struct RouteQuery<'a> {
    pub(super) body: &'a Bytes,
    pub(super) url: &'a str,
    pub(super) protocol: &'a InboundProtocol,
    pub(super) translatable_protocols: &'a [String],
    pub(super) model: &'a str,
    pub(super) agent: Option<&'a str>,
    pub(super) stream: bool,
    pub(super) exact_only: bool,
    pub(super) default_only: bool,
    pub(super) now_ms: u64,
    pub(super) features: &'a RouteFeatures,
}

pub(super) async fn resolve_route_candidates(
    s: &Shared,
    q: RouteQuery<'_>,
) -> (Vec<RouteCandidate>, Option<RouteDecisionTrace>) {
    let RouteQuery {
        body,
        url,
        protocol,
        translatable_protocols,
        model,
        agent,
        stream,
        exact_only,
        default_only,
        now_ms,
        features,
    } = q;
    let protocol_str = protocol.as_str();
    let mut route_ctx = json!({
        "op": "route",
        "model": model,
        "protocol": protocol.router_compat_str(),
        "canonical_protocol": protocol_str,
        "translatable_protocols": translatable_protocols,
        "agent": agent,
        "stream": stream,
        "exact_only": exact_only,
        "default_only": default_only,
        "now_ms": now_ms,
        "session_key": features.session_key,
        "first_user_hash": features.first_user_hash,
        "has_images": features.has_images,
        "is_compact": features.is_compact,
        "prompt_digest": Value::Null,
    });
    let Ok(step1) = ask_router(s, route_ctx.clone()).await else {
        return (Vec::new(), None);
    };
    match parse_router_reply::<RouteCandidate>(step1) {
        RouterStepReply::Resolved {
            candidates,
            decision,
        } => (candidates, decision),
        RouterStepReply::NeedPromptDigest => {
            if protocol.is_passthrough() {
                tracing::debug!(
                    %model,
                    protocol = %protocol_str,
                    "透传协议禁止构造 prompt_digest 与二次选路重入，已忽略 need_prompt_digest"
                );
                return (Vec::new(), None);
            }
            let digest = if let Ok(Some(out)) = s
                .protocol
                .call_request_control_op(
                    s,
                    &CallContext::host().with_budget(CONTROL_BUDGET),
                    crate::gateway::protocol::ControlRequestInput {
                        op: "extract-prompt-texts",
                        req_ctx: json!({
                            "schema_version": 1,
                            "protocol": protocol_str,
                            "from_protocol": protocol_str,
                        }),
                        url,
                        headers: Vec::new(),
                        body: body.clone(),
                    },
                )
                .await
            {
                let first = out.meta.get("first_user").and_then(Value::as_str);
                let last = out
                    .meta
                    .get("last_user")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let input_chars = out
                    .meta
                    .get("input_chars")
                    .and_then(Value::as_u64)
                    .unwrap_or(0) as usize;
                let stripped = out
                    .meta
                    .get("stripped_non_text")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
                    || out
                        .meta
                        .get("truncated")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                finalize_prompt_digest(first, last, input_chars, stripped, &s.keypools)
            } else {
                let parsed = zenpie_x::json::from_slice::<Value>(body).unwrap_or(Value::Null);
                build_prompt_digest(&parsed, &s.keypools)
            };
            route_ctx["prompt_digest"] = zenpie_x::json::to_value(&digest).unwrap_or(Value::Null);
            let Ok(step2) = ask_router(s, route_ctx).await else {
                return (Vec::new(), None);
            };
            match parse_router_reply::<RouteCandidate>(step2) {
                RouterStepReply::Resolved {
                    candidates,
                    decision,
                } => (candidates, decision),
                RouterStepReply::NeedPromptDigest => {
                    tracing::warn!(
                        %model,
                        "router 插件在第二步仍返回 need_prompt_digest，已中止重入"
                    );
                    (Vec::new(), None)
                }
            }
        }
    }
}

const STRIP_FORWARD_HEADERS: &[&str] = &[
    "authorization",
    "proxy-authorization",
    "x-api-key",
    "x-goog-api-key",
    "api-key",
    "x-zenpie-admin-key",
    "cookie",
    "host",
    "content-length",
    "transfer-encoding",
    "connection",
    "keep-alive",
    "upgrade",
    "te",
    "trailer",
    "proxy-connection",
    "expect",
    "accept-encoding",
    // 反代 / CDN 入站追踪与防环路头：不得透传给上游供应商或对等节点
    "forwarded",
    "via",
    "cdn-loop",
    "x-real-ip",
    "true-client-ip",
    "x-original-forwarded-for",
    "x-client-ip",
    "fastly-client-ip",
    "fly-client-ip",
    "x-envoy-external-address",
    "x-amzn-trace-id",
    "x-cloud-trace-context",
];

fn should_forward_client_header(name: &str, extra_auth_headers: &[String]) -> bool {
    let lower = name.to_ascii_lowercase();
    !lower.starts_with("x-zenpie-")
        && !lower.starts_with("x-forwarded-")
        && !lower.starts_with("cf-")
        && !STRIP_FORWARD_HEADERS.contains(&lower.as_str())
        && !extra_auth_headers
            .iter()
            .any(|h| h.eq_ignore_ascii_case(&lower))
}

pub(super) fn collect_forward_headers_with_extra(
    headers: &HeaderMap,
    extra_auth_headers: &[String],
) -> Vec<Value> {
    headers
        .iter()
        .filter(|(k, _)| should_forward_client_header(k.as_str(), extra_auth_headers))
        .map(|(k, v)| json!({"name": k.as_str(), "value": b64(v.as_bytes())}))
        .collect()
}

pub(super) fn collect_forward_headers(headers: &HeaderMap) -> Vec<Value> {
    collect_forward_headers_with_extra(headers, &[])
}

pub(super) fn resolve_peer_forward_headers(
    inbound_headers: &HeaderMap,
    translated_headers: Option<&[Value]>,
    extra_auth_headers: &[String],
) -> Vec<(HeaderName, HeaderValue)> {
    let mut out = Vec::new();
    match translated_headers {
        Some(wire_list) => {
            for (name, bytes) in iter_wire_headers(wire_list) {
                if name.eq_ignore_ascii_case("content-type")
                    || !should_forward_client_header(name, extra_auth_headers)
                {
                    continue;
                }
                if let (Ok(hn), Ok(hv)) = (
                    HeaderName::from_bytes(name.as_bytes()),
                    HeaderValue::from_bytes(&bytes),
                ) {
                    out.push((hn, hv));
                }
            }
        }
        None => {
            for (k, val) in inbound_headers {
                let name = k.as_str();
                if !name.eq_ignore_ascii_case("content-type")
                    && should_forward_client_header(name, extra_auth_headers)
                {
                    out.push((k.clone(), val.clone()));
                }
            }
        }
    }
    out
}

pub(super) fn retryable(code: ErrorCode) -> bool {
    matches!(
        code,
        ErrorCode::QuotaExhausted
            | ErrorCode::Timeout
            | ErrorCode::DeviceUnavailable
            | ErrorCode::Internal
            | ErrorCode::Refused
            | ErrorCode::Unauthorized
            | ErrorCode::NeedsReauth
            | ErrorCode::AuthExpired
    )
}

#[derive(Debug, Clone)]
pub(super) struct OutcomeSession {
    pub(super) session_key: String,
    pub(super) route_model: String,
    pub(super) first_user_hash: String,
}

pub(super) struct OutcomeArgs<'a> {
    pub(super) ok: bool,
    pub(super) detail: &'a str,
    pub(super) status: Option<u16>,
    pub(super) error_code: Option<&'a str>,
    pub(super) affinity_break: bool,
    pub(super) failover_rebind: bool,
    pub(super) clear_affinity: bool,
}

pub(super) async fn report_outcome(
    s: &Shared,
    candidate: &RouteCandidate,
    session: &OutcomeSession,
    args: OutcomeArgs<'_>,
) {
    if s.bus.active(Slot::Router).is_none() {
        return;
    }
    let now_ms = s.now_ms();
    let payload = if candidate.is_peer() {
        json!({"outcome": {
            "target": "peer",
            "peer_id": candidate.resolved_peer_id(),
            "model": candidate.model,
            "id": candidate.id,
            "ok": args.ok,
            "detail": args.detail,
            "status": args.status,
            "error_code": args.error_code,
            "session_key": session.session_key,
            "route_model": session.route_model,
            "first_user_hash": session.first_user_hash,
            "now_ms": now_ms,
            "affinity_break": args.affinity_break,
            "failover_rebind": args.failover_rebind,
            "clear_affinity": args.clear_affinity,
        }})
    } else {
        json!({"outcome": {
            "target": "provider",
            "plugin": candidate.plugin,
            "provider": candidate.provider,
            "model": candidate.model,
            "id": candidate.id,
            "ok": args.ok,
            "detail": args.detail,
            "status": args.status,
            "error_code": args.error_code,
            "session_key": session.session_key,
            "route_model": session.route_model,
            "first_user_hash": session.first_user_hash,
            "now_ms": now_ms,
            "affinity_break": args.affinity_break,
            "failover_rebind": args.failover_rebind,
            "clear_affinity": args.clear_affinity,
        }})
    };
    let _ = s
        .bus
        .invoke_value(
            &CallContext::host().with_budget(Duration::from_secs(5)),
            Slot::Router,
            "on-outcome",
            &zenpie_x::json::to_vec(&payload).unwrap_or_default(),
        )
        .await;
}

pub(super) async fn report_clear_affinity(s: &Shared, session: &OutcomeSession, detail: &str) {
    if s.bus.active(Slot::Router).is_none() {
        return;
    }
    let payload = json!({"outcome": {
        "target": "route",
        "ok": false,
        "detail": detail,
        "session_key": session.session_key,
        "route_model": session.route_model,
        "first_user_hash": session.first_user_hash,
        "now_ms": s.now_ms(),
        "affinity_break": true,
        "failover_rebind": false,
        "clear_affinity": true,
    }});
    let _ = s
        .bus
        .invoke_value(
            &CallContext::host().with_budget(Duration::from_secs(5)),
            Slot::Router,
            "on-outcome",
            &zenpie_x::json::to_vec(&payload).unwrap_or_default(),
        )
        .await;
}

pub(super) fn peer_hop(
    peer_id: &str,
    model: Option<&str>,
    outcome: &str,
    detail: Option<String>,
) -> TraceHop {
    TraceHop {
        peer_id: Some(peer_id.to_string()),
        model: model.map(str::to_string),
        detail,
        ..hop("peer", outcome)
    }
}

pub(super) fn retain_active_provider_candidates(
    s: &Shared,
    tb: &mut TraceBuilder,
    candidates: Vec<RouteCandidate>,
) -> Vec<RouteCandidate> {
    let mut retained = Vec::with_capacity(candidates.len());
    for candidate in candidates {
        if candidate.is_peer() {
            retained.push(candidate);
            continue;
        }
        let eff_plugin = effective_provider_plugin(s, &candidate);
        if !eff_plugin.is_empty() && !is_provider_plugin_active(s, &eff_plugin) {
            tb.hop(provider_hop(
                &candidate,
                "skipped",
                Some(format!("供应商插件 `{eff_plugin}` 未安装或已停用")),
            ));
            continue;
        }
        retained.push(candidate);
    }
    retained
}

pub(super) fn provider_hop(c: &RouteCandidate, outcome: &str, detail: Option<String>) -> TraceHop {
    TraceHop {
        plugin: Some(c.plugin.clone()).filter(|p| !p.is_empty()),
        provider: Some(c.provider.clone()).filter(|p| !p.is_empty()),
        model: c.model.clone(),
        detail,
        ..hop("provider", outcome)
    }
}

pub(super) fn ms_since(t0: Instant) -> u64 {
    t0.elapsed().as_millis() as u64
}

pub(super) fn is_multipart_content_type(headers: &HeaderMap) -> bool {
    headers
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|ct| {
            ct.trim_start()
                .as_bytes()
                .get(..10)
                .is_some_and(|p| p.eq_ignore_ascii_case(b"multipart/"))
        })
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() {
        return Some(0);
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

pub(super) fn extract_multipart_model(headers: &HeaderMap, body: &[u8]) -> Option<String> {
    let ct = headers.get("content-type")?.to_str().ok()?;
    let boundary = ct.split(';').find_map(|part| {
        let trimmed = part.trim();
        let (k, v) = trimmed.split_once('=')?;
        k.trim()
            .eq_ignore_ascii_case("boundary")
            .then(|| v.trim().trim_matches('"'))
            .filter(|b| !b.is_empty())
    })?;
    let mut delim = Vec::with_capacity(2 + boundary.len());
    delim.extend_from_slice(b"--");
    delim.extend_from_slice(boundary.as_bytes());
    let mut rest = body;
    let first = find_subslice(rest, &delim)?;
    rest = &rest[first + delim.len()..];
    loop {
        if rest.starts_with(b"--") {
            break;
        }
        let next_pos = find_subslice(rest, &delim);
        let section = match next_pos {
            Some(pos) => &rest[..pos],
            None => rest,
        };
        let split = find_subslice(section, b"\r\n\r\n")
            .map(|p| (&section[..p], &section[p + 4..]))
            .or_else(|| {
                find_subslice(section, b"\n\n").map(|p| (&section[..p], &section[p + 2..]))
            });
        if let Some((hdr_bytes, val_bytes)) = split
            && let Ok(hdrs) = std::str::from_utf8(hdr_bytes)
        {
            let is_model_field = hdrs.lines().any(|line| {
                let Some((hname, hval)) = line.split_once(':') else {
                    return false;
                };
                hname.trim().eq_ignore_ascii_case("content-disposition")
                    && hval.split(';').any(|param| {
                        let p = param.trim();
                        p.eq_ignore_ascii_case("name=\"model\"")
                            || p.eq_ignore_ascii_case("name=model")
                    })
            });
            if is_model_field && let Ok(val) = std::str::from_utf8(val_bytes) {
                let trimmed = val.trim_matches(|c| matches!(c, '\r' | '\n' | ' ' | '\t'));
                if !trimmed.is_empty() {
                    return Some(trimmed.to_string());
                }
            }
        }
        match next_pos {
            Some(pos) => rest = &rest[pos + delim.len()..],
            None => break,
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forward_headers_strip_reverse_proxy_and_cdn_headers() {
        let mut headers = HeaderMap::new();
        for (name, val) in [
            ("cdn-loop", "cloudflare"),
            ("cf-connecting-ip", "203.0.113.10"),
            ("cf-ipcountry", "CN"),
            ("cf-ray", "a72b8b283bd42271-SJC"),
            ("cf-visitor", r#"{"scheme":"https"}"#),
            ("x-forwarded-for", "203.0.113.10"),
            ("x-forwarded-host", "zenpie.example.com"),
            ("x-forwarded-proto", "https"),
            ("x-real-ip", "203.0.113.10"),
            ("true-client-ip", "203.0.113.10"),
            ("forwarded", "for=203.0.113.10;proto=https"),
            ("via", "1.1 Caddy"),
            ("authorization", "Bearer zpk_secret"),
            ("x-zenpie-agent", "pi"),
            ("user-agent", "pi-client/1.0"),
            ("openai-beta", "responses=experimental"),
            ("anthropic-version", "2023-06-01"),
            ("x-codex-turn-state", "turn_abc"),
        ] {
            headers.insert(
                HeaderName::from_bytes(name.as_bytes()).expect("valid test header name"),
                HeaderValue::from_str(val).expect("valid test header value"),
            );
        }

        let wire = collect_forward_headers_with_extra(&headers, &[]);
        let kept: Vec<&str> = wire
            .iter()
            .filter_map(|h| h.get("name").and_then(Value::as_str))
            .collect();
        for forbidden in [
            "cdn-loop",
            "cf-connecting-ip",
            "cf-ipcountry",
            "cf-ray",
            "cf-visitor",
            "x-forwarded-for",
            "x-forwarded-host",
            "x-forwarded-proto",
            "x-real-ip",
            "true-client-ip",
            "forwarded",
            "via",
            "authorization",
            "x-zenpie-agent",
        ] {
            assert!(
                !kept.contains(&forbidden),
                "反代/CDN 或鉴权头 `{forbidden}` 不得透传给上游"
            );
        }
        for allowed in [
            "user-agent",
            "openai-beta",
            "anthropic-version",
            "x-codex-turn-state",
        ] {
            assert!(kept.contains(&allowed), "业务头 `{allowed}` 应保留透传");
        }

        let peer_hdrs = resolve_peer_forward_headers(&headers, None, &[]);
        let peer_names: Vec<&str> = peer_hdrs.iter().map(|(k, _)| k.as_str()).collect();
        assert!(!peer_names.contains(&"cdn-loop"));
        assert!(!peer_names.contains(&"cf-ray"));
        assert!(!peer_names.contains(&"x-forwarded-for"));
        assert!(!peer_names.contains(&"via"));
        assert!(peer_names.contains(&"openai-beta"));
    }
}
