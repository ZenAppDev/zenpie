mod auth;
mod catalog;
mod dispatch;
mod dispatch_peer;
mod dispatch_provider;
mod dispatch_provider_prep;
mod mcp;
mod reasoning;
mod route_resolve;
mod telemetry;
#[cfg(test)]
mod tests_core;
#[cfg(test)]
mod tests_decision;
#[cfg(test)]
mod tests_passthrough;
#[cfg(test)]
mod tests_reasoning;
#[cfg(test)]
mod tests_route_reasoning;
#[cfg(test)]
mod tests_stale_routes;
#[cfg(test)]
mod tests_tools_limits;
mod web_search;

use std::sync::Arc;
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, State};
use axum::http::{HeaderMap, Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};

pub(super) fn contains_subslice(haystack: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() || haystack.len() < needle.len() {
        return false;
    }
    haystack.windows(needle.len()).any(|w| w == needle)
}

pub(super) fn rewrite_model_only_body(
    request: &Value,
    raw_body: &Bytes,
    raw_body_model: Option<&str>,
    eff_model: &str,
) -> Bytes {
    if raw_body_model == Some(eff_model) {
        return raw_body.clone();
    }
    let mut candidate_req = if request.is_object() {
        request.clone()
    } else if let Ok(v @ Value::Object(_)) = zenpie_x::json::from_slice::<Value>(raw_body) {
        v
    } else {
        return raw_body.clone();
    };
    candidate_req["model"] = Value::String(eff_model.to_string());
    Bytes::from(zenpie_x::json::to_vec(&candidate_req).unwrap_or_else(|_| raw_body.to_vec()))
}
use crate::gateway::Json;
use axum::Router;
use serde_json::{Value, json};
use zenpie_api::paths;

pub(crate) use self::auth::Caller;
use self::auth::{attach_request_id, authenticate_for, check_federation_headers_for, error_for};
use self::catalog::{federation_catalog, gemini_models, models};
use self::dispatch::proxy;
use self::mcp::mcp;
use super::Shared;
pub(super) use super::protocol::{
    EndpointLookup, ErrorStyle, InboundProtocol, PathModelTarget, sanitize_query_api_key,
    validate_path_model,
};

pub(crate) const REQUEST_BUDGET: Duration = Duration::from_secs(600);
pub(crate) const CONTROL_BUDGET: Duration = Duration::from_secs(60);

async fn inference_root(State(s): State<Arc<Shared>>) -> Json<Value> {
    let endpoints = s.protocol.advertised_endpoints(&s).await;
    Json(json!({
        "service": "zenpie",
        "surface": "inference",
        "ok": true,
        "version": env!("CARGO_PKG_VERSION"),
        "endpoints": endpoints,
    }))
}

pub(crate) fn router(shared: Arc<Shared>) -> Router {
    Router::new()
        .route("/", get(inference_root))
        .route("/healthz", get(|| async { Json(json!({"ok": true})) }))
        .route("/v1/models", get(models))
        .route("/v1beta/models", get(gemini_models))
        .route(paths::FEDERATION_CATALOG, get(federation_catalog))
        .route("/mcp", post(mcp))
        .merge(super::media::routes())
        .fallback(dynamic_protocol_proxy)
        .layer(axum::middleware::from_fn_with_state(
            Arc::clone(&shared),
            super::state::activity::track_inference_activity,
        ))
        .layer(DefaultBodyLimit::max(16 << 20))
        .with_state(shared)
}

async fn dynamic_protocol_proxy(
    State(s): State<Arc<Shared>>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let path = uri.path();
    let raw_query = uri.query();
    match s
        .protocol
        .resolve_inbound_endpoint(&s, method.as_str(), path, raw_query)
        .await
    {
        EndpointLookup::Matched {
            protocol,
            canonical_path,
            path_target,
        } => proxy(s, headers, body, protocol, &canonical_path, path_target).await,
        EndpointLookup::InvalidPath {
            protocol,
            query_api_key,
            reason,
        } => {
            if let Err(resp) = authenticate_for(&s, &headers, query_api_key.as_deref(), &protocol) {
                return resp;
            }
            let fed = match check_federation_headers_for(&s, &headers, &protocol) {
                Ok(f) => f,
                Err(r) => return r,
            };
            attach_request_id(
                error_for(
                    &protocol,
                    StatusCode::BAD_REQUEST,
                    "invalid_request",
                    reason,
                ),
                &fed.request_id,
            )
        }
        EndpointLookup::NotFound => StatusCode::NOT_FOUND.into_response(),
    }
}
