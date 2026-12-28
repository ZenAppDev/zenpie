use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use crate::gateway::Json;
use axum::body::Bytes;
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use zenpie_api::{NetworkZone, federation_headers};
use zenpie_core::crypto::{generate_secret, hash_secret, verify_secret_hash};
use zenpie_x::json::{Value, json};

fn next_request_id() -> String {
    static PREFIX: OnceLock<String> = OnceLock::new();
    static SEQ: AtomicU64 = AtomicU64::new(1);
    let prefix = PREFIX.get_or_init(|| {
        generate_secret("req")
            .map(|r| r.chars().take(12).collect())
            .unwrap_or_else(|_| "req_local".into())
    });
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    format!("{prefix}_{seq:x}")
}

use super::{ErrorStyle, InboundProtocol, REQUEST_BUDGET};
use crate::gateway::Shared;
use crate::gateway::pipeline::PipelineResponse;

#[derive(Debug, Clone)]
pub(crate) struct Caller {
    pub(crate) key_id: String,
    pub(crate) agent: Option<String>,
    pub(crate) models: Vec<String>,
    pub(super) allowed_zones: Vec<String>,
    pub(super) allowed_envs: Vec<String>,
    pub(super) profile: Option<ZoneScope>,
}

#[derive(Debug, Clone)]
pub(super) struct ZoneScope {
    pub(super) zones: Vec<String>,
    pub(super) envs: Vec<String>,
    pub(super) missing: bool,
}

fn zone_env_allowed(
    zones: &[String],
    envs: &[String],
    zone: NetworkZone,
    env: Option<&str>,
) -> bool {
    if !zones.is_empty() && !zones.iter().any(|z| z.eq_ignore_ascii_case(zone.as_str())) {
        return false;
    }
    if !envs.is_empty() {
        let Some(e) = env else {
            return false;
        };
        if !envs.iter().any(|allowed| allowed == e) {
            return false;
        }
    }
    true
}

impl Caller {
    pub(crate) fn allows_model(&self, qualified: &str, bare: &str) -> bool {
        self.models.is_empty() || self.models.iter().any(|a| a == qualified || a == bare)
    }

    pub(crate) fn allows_zone_env(&self, zone: NetworkZone, env: Option<&str>) -> bool {
        if !zone_env_allowed(&self.allowed_zones, &self.allowed_envs, zone, env) {
            return false;
        }
        match &self.profile {
            None => true,
            Some(p) if p.missing => false,
            Some(p) => zone_env_allowed(&p.zones, &p.envs, zone, env),
        }
    }
}

#[derive(Debug, Clone)]
pub(super) struct FederationContext {
    pub(super) via: Vec<String>,
    pub(super) no_peer_forward: bool,
    pub(super) request_id: String,
    pub(super) budget: Duration,
    pub(super) agent_hint: Option<String>,
    pub(super) purpose_hint: Option<String>,
    pub(super) subagent_hint: Option<String>,
    pub(super) parent_agent_hint: Option<String>,
    pub(super) session_hint: Option<String>,
}

pub(super) fn check_federation_headers_for(
    s: &Shared,
    headers: &HeaderMap,
    protocol: &InboundProtocol,
) -> Result<FederationContext, Response> {
    let via: Vec<String> = headers
        .get(federation_headers::VIA)
        .and_then(|v| v.to_str().ok())
        .map(|raw| {
            raw.split(',')
                .map(str::trim)
                .filter(|x| !x.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    if via.iter().any(|id| id == s.instance_id()) {
        return Err(error_for(
            protocol,
            StatusCode::LOOP_DETECTED,
            "federation_loop_detected",
            "检测到跨节点环路请求（X-Zenpie-Via 包含本节点 instance_id）",
        ));
    }
    let hops_remaining = headers
        .get(federation_headers::HOPS_REMAINING)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<u32>().ok());
    let no_peer_forward = hops_remaining == Some(0);
    let request_id = headers
        .get(federation_headers::REQUEST_ID)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_string)
        .unwrap_or_else(next_request_id);
    let budget = headers
        .get(federation_headers::DEADLINE_MS)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<u64>().ok())
        .map(|ms| Duration::from_millis(ms.max(100)).min(REQUEST_BUDGET))
        .unwrap_or(REQUEST_BUDGET);
    let header_str = |name: &'static str| -> Option<String> {
        headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(str::to_string)
    };
    let agent_hint = header_str(federation_headers::AGENT);
    let purpose_hint = header_str(federation_headers::PURPOSE);
    let subagent_hint = header_str(federation_headers::SUBAGENT);
    let parent_agent_hint = header_str(federation_headers::PARENT_AGENT);
    let session_hint = header_str(federation_headers::SESSION);
    Ok(FederationContext {
        via,
        no_peer_forward,
        request_id,
        budget,
        agent_hint,
        purpose_hint,
        subagent_hint,
        parent_agent_hint,
        session_hint,
    })
}

pub(super) fn check_federation_headers(
    s: &Shared,
    headers: &HeaderMap,
) -> Result<FederationContext, Response> {
    check_federation_headers_for(s, headers, &InboundProtocol::openai_chat())
}

pub(super) fn attach_request_id(mut resp: Response, request_id: &str) -> Response {
    if let Ok(v) = HeaderValue::from_str(request_id) {
        resp.headers_mut()
            .insert(HeaderName::from_static(federation_headers::REQUEST_ID), v);
    }
    resp
}

fn google_error_status(status: StatusCode) -> &'static str {
    match status {
        StatusCode::BAD_REQUEST => "INVALID_ARGUMENT",
        StatusCode::UNAUTHORIZED => "UNAUTHENTICATED",
        StatusCode::FORBIDDEN => "PERMISSION_DENIED",
        StatusCode::NOT_FOUND => "NOT_FOUND",
        StatusCode::TOO_MANY_REQUESTS => "RESOURCE_EXHAUSTED",
        StatusCode::INTERNAL_SERVER_ERROR => "INTERNAL",
        StatusCode::BAD_GATEWAY | StatusCode::SERVICE_UNAVAILABLE => "UNAVAILABLE",
        StatusCode::GATEWAY_TIMEOUT => "DEADLINE_EXCEEDED",
        StatusCode::LOOP_DETECTED => "ABORTED",
        _ => "UNKNOWN",
    }
}

pub(super) fn error_payload(
    protocol: &InboundProtocol,
    status: StatusCode,
    code: &str,
    message: String,
) -> Value {
    match protocol.error_style {
        ErrorStyle::GoogleRpc => json!({
            "error": {
                "code": status.as_u16(),
                "status": google_error_status(status),
                "type": code,
                "message": message,
            }
        }),
        ErrorStyle::OpenAi => {
            json!({"error": {"type": code, "code": code, "message": message}})
        }
    }
}

pub(super) fn error_for(
    protocol: &InboundProtocol,
    status: StatusCode,
    code: &str,
    message: impl Into<String>,
) -> Response {
    (
        status,
        Json(error_payload(protocol, status, code, message.into())),
    )
        .into_response()
}

pub(super) fn error(status: StatusCode, code: &str, message: impl Into<String>) -> Response {
    error_for(&InboundProtocol::openai_chat(), status, code, message)
}

pub(super) fn pipeline_error_for(
    protocol: &InboundProtocol,
    status: StatusCode,
    code: &str,
    message: impl Into<String>,
) -> PipelineResponse {
    let body = zenpie_x::json::to_vec(&error_payload(protocol, status, code, message.into()))
        .unwrap_or_default();
    let mut headers = HeaderMap::new();
    headers.insert("content-type", HeaderValue::from_static("application/json"));
    PipelineResponse::from_bytes(status, headers, Bytes::from(body))
}

pub(super) fn presented_api_key_for<'a>(
    headers: &'a HeaderMap,
    query_key: Option<&'a str>,
    protocol: &InboundProtocol,
) -> Option<&'a str> {
    headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .or_else(|| headers.get("x-api-key").and_then(|v| v.to_str().ok()))
        .or_else(|| {
            protocol
                .auth_headers
                .iter()
                .find_map(|hdr| headers.get(hdr.as_str()).and_then(|v| v.to_str().ok()))
        })
        .or_else(|| protocol.allow_query_api_key.then_some(query_key).flatten())
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

pub(super) fn presented_api_key(headers: &HeaderMap) -> Option<&str> {
    presented_api_key_for(headers, None, &InboundProtocol::openai_chat())
}

pub(super) fn authenticate_for(
    s: &Shared,
    headers: &HeaderMap,
    query_key: Option<&str>,
    protocol: &InboundProtocol,
) -> Result<Caller, Response> {
    let Some(presented) = presented_api_key_for(headers, query_key, protocol) else {
        return Err(error_for(
            protocol,
            StatusCode::UNAUTHORIZED,
            "unauthorized",
            "缺少 API Key",
        ));
    };
    let presented_hash = hash_secret(presented);
    let cfg = s.config();
    cfg.api_keys
        .iter()
        .find(|k| verify_secret_hash(&presented_hash, &k.sha256))
        .map(|k| Caller {
            key_id: k.id.clone(),
            agent: k.agent.clone(),
            models: k.models.clone(),
            allowed_zones: k.allowed_zones.clone(),
            allowed_envs: k.allowed_envs.clone(),
            profile: k.profile.as_ref().map(|pid| {
                match cfg.zone_profiles.iter().find(|p| &p.id == pid) {
                    Some(p) => ZoneScope {
                        zones: p.allowed_zones.clone(),
                        envs: p.allowed_envs.clone(),
                        missing: false,
                    },
                    None => ZoneScope {
                        zones: Vec::new(),
                        envs: Vec::new(),
                        missing: true,
                    },
                }
            }),
        })
        .ok_or_else(|| {
            error_for(
                protocol,
                StatusCode::UNAUTHORIZED,
                "unauthorized",
                "API Key 无效",
            )
        })
}

pub(super) fn authenticate(s: &Shared, headers: &HeaderMap) -> Result<Caller, Response> {
    authenticate_for(s, headers, None, &InboundProtocol::openai_chat())
}
