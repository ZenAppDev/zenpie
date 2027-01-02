mod bootstrap;
mod config_routes;
mod keys;
pub(crate) mod provider_oauth;
mod providers;
mod quota_cache;
pub(crate) mod rpc;
mod ws;

use std::sync::Arc;
use std::time::Duration;

use crate::gateway::Json;
use axum::Router;
use axum::extract::{Request, State};
use axum::http::{Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use zenpie_api::{
    ADMIN_HEADER, ADMIN_PROTOCOL_VERSION, ApiError, ConfirmRequest, GatewayCapabilities, Status,
    extract_ws_auth_subprotocol, paths,
};
use zenpie_core::crypto::{hash_secret, verify_secret_hash};
use zenpie_core::router::RouterConfig;
use zenpie_host::wasm::{CallError, unwrap_result};
use zenpie_x::json::{Value, json};

use self::config_routes::{
    add_zone_profile, clear_cache, clear_logs, flush_observer, get_model_policy, get_network,
    get_pipeline, get_protocol, get_router, get_web_search_policy, list_log_files,
    list_zone_profiles, put_model_policy, put_network, put_pipeline, put_protocol, put_router,
    put_web_search_policy, remove_zone_profile, requests, requests_inflight, storage_stats,
    tail_log_file, test_network, update_zone_profile, usage_budget, usage_clear, usage_list_traces,
    usage_summary, usage_trace_detail, usage_trace_preview,
};
pub(crate) use self::keys::{
    ApiKeySpec, bootstrap_initial_key_records, create_admin_key, create_api_key, delete_admin_key,
    delete_api_key, finish_provider_inner, generate_pkce_s256, pool_key_statuses, rotate_admin_key,
    rotate_api_key,
};
use self::keys::{
    add_admin_key, add_api_key, add_pool_key, authorize, finish, keypools, list_admin_keys,
    list_api_keys, remove_admin_key, remove_api_key, remove_pool_key, set_strategy,
    update_pool_key,
};
pub(crate) use self::provider_oauth::{
    ProviderOAuthCoordinator, background_keepalive_loop as background_oauth_keepalive_loop,
};
pub(crate) use self::providers::{
    fetch_providers_quota, fetch_single_provider_quota, parse_provider_descriptors,
    redact_quota_message,
};
use self::providers::{
    list_providers, providers_quota, put_provider_protocol, refresh_provider_quota,
};
pub(crate) use self::quota_cache::{ProviderQuotaCache, background_quota_refresh_loop};
use super::{GatewayError, Shared, discovery};
use crate::gateway::state::PeerLocality;

#[derive(Debug)]
pub(crate) struct AdminError(StatusCode, String, String);

impl AdminError {
    pub(crate) fn new(status: StatusCode, code: &str, msg: impl Into<String>) -> Self {
        Self(status, code.to_string(), msg.into())
    }
}

impl std::fmt::Display for AdminError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.2)
    }
}

impl IntoResponse for AdminError {
    fn into_response(self) -> Response {
        (
            self.0,
            Json(ApiError {
                code: self.1,
                message: self.2,
            }),
        )
            .into_response()
    }
}

impl From<GatewayError> for AdminError {
    fn from(e: GatewayError) -> Self {
        match &e {
            GatewayError::NotFound(_) => {
                Self::new(StatusCode::NOT_FOUND, "not_found", e.to_string())
            }
            GatewayError::Invalid(_) => {
                Self::new(StatusCode::BAD_REQUEST, "invalid_input", e.to_string())
            }
            _ => Self::new(StatusCode::INTERNAL_SERVER_ERROR, "internal", e.to_string()),
        }
    }
}

pub(crate) type AdminResult<T> = Result<Json<T>, AdminError>;

pub(crate) fn router(shared: Arc<Shared>) -> Router {
    let ws_route = Router::new()
        .route(paths::WS, get(ws::upgrade))
        .with_state(ws::WsState {
            shared: Arc::clone(&shared),
        })
        .route_layer(middleware::from_fn_with_state(
            Arc::clone(&shared),
            require_admin,
        ));
    Router::new()
        .route(paths::HEALTHZ, get(|| async { Json(json!({"ok": true})) }))
        .merge(ws_route)
}

#[inline(never)]
pub(crate) async fn dispatch_rpc(
    shared: Arc<Shared>,
    method: &Method,
    path: &str,
    query: Option<&str>,
    body: Vec<u8>,
    peer_locality: PeerLocality,
) -> (u16, Vec<u8>) {
    let _activity = super::state::activity::enter_admin_activity(&shared, method, path);
    let Some(owned_segs) = (match rpc::decode_path_segments(path) {
        Ok(segs) => segs,
        Err(err) => return rpc::encode_admin_error(err),
    }) else {
        return rpc::empty_status(StatusCode::NOT_FOUND);
    };
    let req = rpc::RpcRequest {
        shared,
        query: query.map(str::to_owned),
        body,
        peer_locality,
    };
    let segs: Vec<&str> = owned_segs.iter().map(String::as_str).collect();
    let method = method.as_str();
    if let Some(done) = take_dispatch(dispatch_core_admin(method, &segs, &req).await) {
        return done;
    }
    if let Some(done) = take_dispatch(discovery::dispatch_admin(method, &segs, &req).await) {
        return done;
    }
    if let Some(done) = take_dispatch(super::agents::dispatch_admin(method, &segs, &req).await) {
        return done;
    }
    if let Some(done) = take_dispatch(super::federation::dispatch_admin(method, &segs, &req).await)
    {
        return done;
    }
    if let Some(done) = take_dispatch(super::hub::dispatch_admin(method, &segs, &req).await) {
        return done;
    }
    if let Some(done) =
        take_dispatch(super::local_import::dispatch_admin(method, &segs, &req).await)
    {
        return done;
    }
    if let Some(done) = take_dispatch(super::matrix::dispatch_admin(method, &segs, &req).await) {
        return done;
    }
    if let Some(done) = take_dispatch(super::ota::dispatch_admin(method, &segs, &req).await) {
        return done;
    }
    if let Some(done) = take_dispatch(super::skills_hub::dispatch_admin(method, &segs, &req).await)
    {
        return done;
    }
    if let Some(done) =
        take_dispatch(super::remote_agent::dispatch_admin(method, &segs, &req).await)
    {
        return done;
    }
    if let Some(done) = take_dispatch(super::sync::dispatch_admin(method, &segs, &req).await) {
        return done;
    }
    if let Some(done) = take_dispatch(super::system::dispatch_admin(method, &segs, &req).await) {
        return done;
    }
    if let Some(done) =
        take_dispatch(super::mcp_registry::dispatch_admin(method, &segs, &req).await)
    {
        return done;
    }
    if let Some(done) = take_dispatch(super::mcp_servers::dispatch_admin(method, &segs, &req).await)
    {
        return done;
    }
    if let Some(done) =
        take_dispatch(super::tools_reflect::dispatch_admin(method, &segs, &req).await)
    {
        return done;
    }
    if let Some(done) =
        take_dispatch(super::provider_models::dispatch_admin(method, &segs, &req).await)
    {
        return done;
    }
    rpc::empty_status(StatusCode::NOT_FOUND)
}

fn take_dispatch(outcome: rpc::DispatchMatch) -> Option<(u16, Vec<u8>)> {
    match outcome {
        rpc::DispatchMatch::Handled(Ok(res)) => Some((res.status.as_u16(), res.body)),
        rpc::DispatchMatch::Handled(Err(err)) => Some(rpc::encode_admin_error(err)),
        rpc::DispatchMatch::MethodNotAllowed => {
            Some(rpc::empty_status(StatusCode::METHOD_NOT_ALLOWED))
        }
        rpc::DispatchMatch::NotFound => None,
    }
}

pub(super) fn handled(result: rpc::RpcResult) -> rpc::DispatchMatch {
    rpc::DispatchMatch::Handled(result)
}

pub(super) fn ok_json<T: serde::Serialize>(value: T) -> rpc::DispatchMatch {
    rpc::DispatchMatch::Handled(rpc::RpcResponse::json(&value))
}

pub(super) fn ok_admin<T: serde::Serialize>(res: AdminResult<T>) -> rpc::DispatchMatch {
    rpc::DispatchMatch::Handled(rpc::finish_admin(res))
}

fn bad_path_param(raw: &str) -> AdminError {
    AdminError::new(
        StatusCode::BAD_REQUEST,
        "invalid_path",
        format!("无效路径参数 `{raw}`"),
    )
}

macro_rules! rpc_try {
    ($expr:expr) => {
        match $expr {
            Ok(value) => value,
            Err(err) => return handled(Err(err)),
        }
    };
}

async fn dispatch_core_admin(
    method: &str,
    segs: &[&str],
    req: &rpc::RpcRequest,
) -> rpc::DispatchMatch {
    match segs {
        ["status"] => match method {
            "GET" => ok_json(status(req.shared()).await.0),
            _ => rpc::DispatchMatch::MethodNotAllowed,
        },
        ["workspace", "bootstrap"] => match method {
            "GET" => ok_json(
                bootstrap::workspace_bootstrap(req.shared(), rpc_try!(req.query()))
                    .await
                    .0,
            ),
            _ => rpc::DispatchMatch::MethodNotAllowed,
        },
        ["workspace", "monitor"] => match method {
            "GET" => ok_json(
                bootstrap::workspace_monitor(req.shared(), rpc_try!(req.query()))
                    .await
                    .0,
            ),
            _ => rpc::DispatchMatch::MethodNotAllowed,
        },
        ["plugins"] => match method {
            "GET" => ok_json(plugins(req.shared()).await.0),
            _ => rpc::DispatchMatch::MethodNotAllowed,
        },
        ["plugins", id, "confirm"] => match method {
            "POST" => {
                ok_admin(confirm(req.shared(), (*id).to_string(), rpc_try!(req.json())).await)
            }
            _ => rpc::DispatchMatch::MethodNotAllowed,
        },
        ["plugins", id, "enable"] => match method {
            "POST" => ok_admin(enable(req.shared(), (*id).to_string()).await),
            _ => rpc::DispatchMatch::MethodNotAllowed,
        },
        ["plugins", id, "disable"] => match method {
            "POST" => ok_admin(disable(req.shared(), (*id).to_string()).await),
            _ => rpc::DispatchMatch::MethodNotAllowed,
        },
        ["plugins", id, "reload"] => match method {
            "POST" => ok_admin(reload(req.shared(), (*id).to_string()).await),
            _ => rpc::DispatchMatch::MethodNotAllowed,
        },
        ["plugins", id, "ui", method_name] => match method {
            "POST" => ok_admin(
                ui_call(
                    req.shared(),
                    (*id).to_string(),
                    (*method_name).to_string(),
                    rpc_try!(req.json()),
                )
                .await,
            ),
            _ => rpc::DispatchMatch::MethodNotAllowed,
        },
        ["plugins", id, "settings", module] => match method {
            "GET" => ok_json(
                get_settings(req.shared(), (*id).to_string(), (*module).to_string())
                    .await
                    .0,
            ),
            "PUT" => ok_admin(
                put_settings(
                    req.shared(),
                    (*id).to_string(),
                    (*module).to_string(),
                    rpc_try!(req.json()),
                )
                .await,
            ),
            _ => rpc::DispatchMatch::MethodNotAllowed,
        },
        ["plugins", id, "granted-hosts"] => match method {
            "GET" => ok_json(
                config_routes::get_grants(req.shared(), (*id).to_string())
                    .await
                    .0,
            ),
            "PUT" => ok_admin(
                config_routes::put_grants(req.shared(), (*id).to_string(), rpc_try!(req.json()))
                    .await,
            ),
            _ => rpc::DispatchMatch::MethodNotAllowed,
        },
        ["plugins", id, "curated-meta", kind] => match method {
            "GET" => ok_admin(
                plugin_curated_meta(
                    req.shared(),
                    (*id).to_string(),
                    (*kind).to_string(),
                    rpc_try!(req.query()),
                )
                .await,
            ),
            _ => rpc::DispatchMatch::MethodNotAllowed,
        },
        ["admin-keys"] => match method {
            "GET" => ok_json(list_admin_keys(req.shared()).await.0),
            "POST" => ok_admin(add_admin_key(req.shared(), rpc_try!(req.json())).await),
            _ => rpc::DispatchMatch::MethodNotAllowed,
        },
        ["admin-keys", id] => match method {
            "DELETE" => ok_admin(remove_admin_key(req.shared(), (*id).to_string()).await),
            _ => rpc::DispatchMatch::MethodNotAllowed,
        },
        ["api-keys"] => match method {
            "GET" => ok_json(list_api_keys(req.shared()).await.0),
            "POST" => ok_admin(add_api_key(req.shared(), rpc_try!(req.json())).await),
            _ => rpc::DispatchMatch::MethodNotAllowed,
        },
        ["api-keys", id] => match method {
            "DELETE" => ok_admin(remove_api_key(req.shared(), (*id).to_string()).await),
            _ => rpc::DispatchMatch::MethodNotAllowed,
        },
        ["keypools"] => match method {
            "GET" => ok_admin(keypools(req.shared()).await),
            _ => rpc::DispatchMatch::MethodNotAllowed,
        },
        ["keypools", plugin, pool, "keys"] => match method {
            "POST" => ok_admin(
                add_pool_key(
                    req.shared(),
                    (*plugin).to_string(),
                    (*pool).to_string(),
                    rpc_try!(req.json()),
                )
                .await,
            ),
            _ => rpc::DispatchMatch::MethodNotAllowed,
        },
        ["keypools", plugin, pool, "keys", key] => match method {
            "PUT" => {
                let key_id = match key.parse::<u64>() {
                    Ok(v) => v,
                    Err(_) => return handled(Err(bad_path_param(key))),
                };
                ok_admin(
                    update_pool_key(
                        req.shared(),
                        (*plugin).to_string(),
                        (*pool).to_string(),
                        key_id,
                        rpc_try!(req.json()),
                    )
                    .await,
                )
            }
            "DELETE" => {
                let key_id = match key.parse::<u64>() {
                    Ok(v) => v,
                    Err(_) => return handled(Err(bad_path_param(key))),
                };
                ok_admin(
                    remove_pool_key(
                        req.shared(),
                        (*plugin).to_string(),
                        (*pool).to_string(),
                        key_id,
                    )
                    .await,
                )
            }
            _ => rpc::DispatchMatch::MethodNotAllowed,
        },
        ["keypools", plugin, pool, "strategy"] => match method {
            "PUT" => ok_admin(
                set_strategy(
                    req.shared(),
                    (*plugin).to_string(),
                    (*pool).to_string(),
                    rpc_try!(req.json()),
                )
                .await,
            ),
            _ => rpc::DispatchMatch::MethodNotAllowed,
        },
        ["providers"] => match method {
            "GET" => ok_json(list_providers(req.shared()).await.0),
            _ => rpc::DispatchMatch::MethodNotAllowed,
        },
        ["providers", "protocol"] => match method {
            "PUT" => ok_admin(put_provider_protocol(req.shared(), rpc_try!(req.json())).await),
            _ => rpc::DispatchMatch::MethodNotAllowed,
        },
        ["providers", "quota"] => match method {
            "GET" => ok_json(providers_quota(req.shared(), rpc_try!(req.query())).await.0),
            _ => rpc::DispatchMatch::MethodNotAllowed,
        },
        ["providers", "quota", "refresh"] => match method {
            "POST" => ok_admin(refresh_provider_quota(req.shared(), rpc_try!(req.json())).await),
            _ => rpc::DispatchMatch::MethodNotAllowed,
        },
        ["providers", plugin, provider, "authorize"] => match method {
            "POST" => ok_admin(
                authorize(
                    req.shared(),
                    (*plugin).to_string(),
                    (*provider).to_string(),
                    rpc_try!(req.json()),
                )
                .await,
            ),
            _ => rpc::DispatchMatch::MethodNotAllowed,
        },
        ["providers", plugin, provider, "finish"] => match method {
            "POST" => ok_admin(
                finish(
                    req.shared(),
                    (*plugin).to_string(),
                    (*provider).to_string(),
                    rpc_try!(req.json()),
                )
                .await,
            ),
            _ => rpc::DispatchMatch::MethodNotAllowed,
        },
        ["shutdown"] => match method {
            "POST" => ok_json(shutdown(req.shared()).await.0),
            _ => rpc::DispatchMatch::MethodNotAllowed,
        },
        ["logs", "files"] => match method {
            "GET" => ok_json(list_log_files(req.shared()).await.0),
            _ => rpc::DispatchMatch::MethodNotAllowed,
        },
        ["logs", "tail"] => match method {
            "GET" => ok_admin(tail_log_file(req.shared(), rpc_try!(req.query())).await),
            _ => rpc::DispatchMatch::MethodNotAllowed,
        },
        ["logs", "clear"] => match method {
            "POST" => ok_admin(clear_logs(req.shared()).await),
            _ => rpc::DispatchMatch::MethodNotAllowed,
        },
        ["models", "detailed"] => match method {
            "GET" => ok_json(models_detailed(req.shared()).await.0),
            _ => rpc::DispatchMatch::MethodNotAllowed,
        },
        ["models", "policy"] => match method {
            "GET" => ok_json(get_model_policy(req.shared()).await.0),
            "PUT" => ok_admin(put_model_policy(req.shared(), rpc_try!(req.json())).await),
            _ => rpc::DispatchMatch::MethodNotAllowed,
        },
        ["network"] => match method {
            "GET" => ok_admin(get_network(req.shared()).await),
            "PUT" => ok_admin(put_network(req.shared(), rpc_try!(req.json())).await),
            _ => rpc::DispatchMatch::MethodNotAllowed,
        },
        ["network", "test"] => match method {
            "POST" => ok_admin(test_network(req.shared(), rpc_try!(req.opt_json())).await),
            _ => rpc::DispatchMatch::MethodNotAllowed,
        },
        ["storage"] => match method {
            "GET" => ok_json(storage_stats(req.shared()).await.0),
            _ => rpc::DispatchMatch::MethodNotAllowed,
        },
        ["storage", "clear-cache"] => match method {
            "POST" => ok_admin(clear_cache(req.shared()).await),
            _ => rpc::DispatchMatch::MethodNotAllowed,
        },
        ["requests"] => match method {
            "GET" => ok_json(requests(req.shared(), rpc_try!(req.query())).await.0),
            _ => rpc::DispatchMatch::MethodNotAllowed,
        },
        ["requests", "inflight"] => match method {
            "GET" => ok_json(requests_inflight(req.shared()).await.0),
            _ => rpc::DispatchMatch::MethodNotAllowed,
        },
        ["usage", "summary"] => match method {
            "GET" => ok_json(usage_summary(req.shared(), rpc_try!(req.query())).await.0),
            _ => rpc::DispatchMatch::MethodNotAllowed,
        },
        ["usage", "traces"] => match method {
            "GET" => ok_json(
                usage_list_traces(req.shared(), rpc_try!(req.query()))
                    .await
                    .0,
            ),
            _ => rpc::DispatchMatch::MethodNotAllowed,
        },
        ["usage", "traces", id] => match method {
            "GET" => ok_json(usage_trace_detail(req.shared(), (*id).to_string()).await.0),
            _ => rpc::DispatchMatch::MethodNotAllowed,
        },
        ["usage", "traces", id, "preview"] => match method {
            "GET" => ok_json(
                usage_trace_preview(req.shared(), (*id).to_string(), rpc_try!(req.query()))
                    .await
                    .0,
            ),
            _ => rpc::DispatchMatch::MethodNotAllowed,
        },
        ["usage", "budget"] => match method {
            "GET" => ok_json(usage_budget(req.shared(), rpc_try!(req.query())).await.0),
            _ => rpc::DispatchMatch::MethodNotAllowed,
        },
        ["usage", "clear"] => match method {
            "POST" => ok_json(usage_clear(req.shared()).await.0),
            _ => rpc::DispatchMatch::MethodNotAllowed,
        },
        ["zone-profiles"] => match method {
            "GET" => ok_json(list_zone_profiles(req.shared()).await.0),
            "POST" => ok_admin(add_zone_profile(req.shared(), rpc_try!(req.json())).await),
            _ => rpc::DispatchMatch::MethodNotAllowed,
        },
        ["zone-profiles", id] => match method {
            "PUT" => ok_admin(
                update_zone_profile(req.shared(), (*id).to_string(), rpc_try!(req.json())).await,
            ),
            "DELETE" => ok_admin(remove_zone_profile(req.shared(), (*id).to_string()).await),
            _ => rpc::DispatchMatch::MethodNotAllowed,
        },
        ["pipeline"] => match method {
            "GET" => ok_json(get_pipeline(req.shared()).await.0),
            "PUT" => ok_admin(put_pipeline(req.shared(), rpc_try!(req.json())).await),
            _ => rpc::DispatchMatch::MethodNotAllowed,
        },
        ["protocol"] => match method {
            "GET" => ok_json(get_protocol(req.shared()).await.0),
            "PUT" => ok_admin(put_protocol(req.shared(), rpc_try!(req.json())).await),
            _ => rpc::DispatchMatch::MethodNotAllowed,
        },
        ["router"] => match method {
            "GET" => ok_json(get_router(req.shared()).await.0),
            "PUT" => ok_admin(put_router(req.shared(), rpc_try!(req.json())).await),
            _ => rpc::DispatchMatch::MethodNotAllowed,
        },
        ["web-search", "policy"] => match method {
            "GET" => ok_json(get_web_search_policy(req.shared()).await.0),
            "PUT" => ok_admin(put_web_search_policy(req.shared(), rpc_try!(req.json())).await),
            _ => rpc::DispatchMatch::MethodNotAllowed,
        },
        ["observers", id, "flush"] => match method {
            "POST" => ok_admin(flush_observer(req.shared(), (*id).to_string()).await),
            _ => rpc::DispatchMatch::MethodNotAllowed,
        },
        _ => rpc::DispatchMatch::NotFound,
    }
}

pub(super) fn admin_key_hash_valid(shared: &Shared, key_hash: &str) -> bool {
    shared
        .config
        .load()
        .admin_keys
        .iter()
        .any(|r| verify_secret_hash(key_hash, &r.sha256))
}

pub(super) fn presented_admin_key(headers: &axum::http::HeaderMap) -> Option<String> {
    if let Some(k) = headers
        .get(ADMIN_HEADER)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return Some(k.to_string());
    }
    headers
        .get("sec-websocket-protocol")
        .and_then(|v| v.to_str().ok())
        .and_then(extract_ws_auth_subprotocol)
        .map(str::to_string)
}

async fn require_admin(State(shared): State<Arc<Shared>>, req: Request, next: Next) -> Response {
    let presented = presented_admin_key(req.headers());
    let ok = presented.is_some_and(|k| {
        let actual_hash = hash_secret(&k);
        admin_key_hash_valid(&shared, &actual_hash)
    });
    if ok {
        next.run(req).await
    } else {
        AdminError::new(
            StatusCode::UNAUTHORIZED,
            "unauthorized",
            "缺少管理密钥或密钥无效",
        )
        .into_response()
    }
}

impl Shared {
    pub(crate) fn status_snapshot(&self) -> Status {
        let cfg = self.config();
        Status {
            version: env!("CARGO_PKG_VERSION").to_string(),
            instance_id: self.instance_id().to_string(),
            zone: zenpie_api::NetworkZone::parse_lossy(&cfg.zone),
            federation_protocol_version: zenpie_api::FEDERATION_PROTOCOL_VERSION,
            inference_addr: super::lock(&self.inference_addr).clone(),
            admin_addr: super::lock(&self.admin_addr).clone(),
            uptime_secs: self.started.elapsed().as_secs(),
            safe_mode: self.safe_mode,
            revision: self.revision(),
            mcp_enabled: self.mcp_enabled(),
            skills_enabled: self
                .local_host
                .as_ref()
                .is_some_and(|h| h.active_skills_plugin().is_some()),
            router_enabled: self.router_enabled(),
            web_search_mode: cfg.web_search_mode,
            active_requests: self.active_requests(),
            idle_secs: self.idle_secs(),
            headless: !self.local_host_enabled,
            capabilities: GatewayCapabilities {
                protocol_version: ADMIN_PROTOCOL_VERSION,
                gateway_os: std::env::consts::OS.to_string(),
                gateway_arch: std::env::consts::ARCH.to_string(),
                host_local_fs: self.local_host_enabled,
                ota_supported: !self.ota.auto_disabled(),
                sync_supported: true,
                plugins_supported: true,
            },
        }
    }
}

async fn status(s: Arc<Shared>) -> Json<Status> {
    Json(s.status_snapshot())
}

async fn plugins(s: Arc<Shared>) -> Json<Vec<zenpie_api::PluginInfo>> {
    Json(s.plugin_infos())
}

async fn confirm(s: Arc<Shared>, id: String, req: ConfirmRequest) -> AdminResult<Value> {
    s.confirm_plugin(&id, &req.expected_sha256).await?;
    Ok(Json(json!({"ok": true})))
}

async fn enable(s: Arc<Shared>, id: String) -> AdminResult<Value> {
    s.set_enabled(&id, true).await?;
    Ok(Json(json!({"ok": true})))
}

async fn disable(s: Arc<Shared>, id: String) -> AdminResult<Value> {
    s.set_enabled(&id, false).await?;
    Ok(Json(json!({"ok": true})))
}

async fn reload(s: Arc<Shared>, id: String) -> AdminResult<Value> {
    s.reload_plugin(&id).await?;
    Ok(Json(json!({"ok": true})))
}

async fn ui_call(s: Arc<Shared>, id: String, method: String, args: Value) -> AdminResult<Value> {
    if !["describe", "render-view", "invoke-action"].contains(&method.as_str()) {
        return Err(AdminError::new(
            StatusCode::NOT_FOUND,
            "not_found",
            format!("未知方法 {method}"),
        ));
    }
    if s.is_local_plugin(&id)
        && let Some(host) = &s.local_host
    {
        let value = host
            .ui_call(&id, &method, args)
            .await
            .map_err(|e| AdminError::new(StatusCode::BAD_GATEWAY, "plugin_error", e.to_string()))?;
        return Ok(Json(value));
    }
    let plugin = s.loader.plugin(&id).await.map_err(|e| {
        AdminError::new(StatusCode::BAD_REQUEST, "plugin_unavailable", e.to_string())
    })?;
    let scope = if s.loader.has_slot(&id, zenpie_host::Slot::Provider) {
        zenpie_x::proxy::ProxyScope::Inference {
            agent_id: None,
            plugin_id: &id,
            provider_id: None,
        }
    } else {
        zenpie_x::proxy::ProxyScope::McpAndTools {
            plugin_id: Some(&id),
        }
    };
    let out = plugin
        .call(
            &s.call_ctx_for_scope(Duration::from_secs(15), scope),
            "ui-decl",
            &method,
            zenpie_x::json::to_vec(&args).unwrap_or_default(),
        )
        .await
        .map_err(|e: CallError| {
            AdminError::new(StatusCode::BAD_GATEWAY, "plugin_error", e.to_string())
        })?;
    let value = unwrap_result(out.value.unwrap_or(Value::Null))
        .map_err(|e| AdminError::new(StatusCode::BAD_GATEWAY, e.code.as_wit(), e.message))?;
    Ok(Json(value))
}

async fn get_settings(s: Arc<Shared>, id: String, module: String) -> Json<Value> {
    if s.is_local_plugin(&id)
        && let Some(host) = &s.local_host
    {
        return Json(host.settings(&id, &module));
    }
    let cfg = s.config();
    Json(super::state::synthesize_router_settings(
        &cfg, &s.bus, &id, &module,
    ))
}

async fn put_settings(
    s: Arc<Shared>,
    id: String,
    module: String,
    value: Value,
) -> AdminResult<Value> {
    if !value.is_object() {
        return Err(AdminError::new(
            StatusCode::BAD_REQUEST,
            "invalid_input",
            "设置必须是 JSON 对象",
        ));
    }
    if s.is_local_plugin(&id)
        && let Some(host) = &s.local_host
    {
        host.set_settings(&id, &module, value)
            .map_err(|e| AdminError::new(StatusCode::BAD_REQUEST, "plugin_error", e.to_string()))?;
        s.emit(
            "plugin.settings_changed",
            json!({"id": id, "module": module}),
        );
        return Ok(Json(json!({"ok": true, "revision": s.revision()})));
    }
    let is_active_router = match s.bus.active(zenpie_host::Slot::Router) {
        Some(active) => active.plugin_id == id,
        None => s.plugin_has_slot(&id, zenpie_host::Slot::Router),
    };
    let mut edit = s.begin_config_edit("plugin.settings");
    let is_router_payload = module == "default"
        && is_active_router
        && value.as_object().is_some_and(|obj| {
            obj.contains_key("routes")
                || obj.contains_key("aliases")
                || obj.contains_key("default_route")
                || obj.contains_key("disabled_direct_models")
                || obj.contains_key("auto_group_models")
        });
    let mut parsed_router = is_router_payload.then(|| RouterConfig::from_legacy_value(&value));
    edit.config
        .plugin_settings
        .entry(id.clone())
        .or_default()
        .insert(module.clone(), value);
    if let Some(mut router_cfg) = parsed_router.take() {
        super::state::heal_legacy_prefixed_candidates(
            &mut router_cfg,
            &edit.config,
            &s.provider_models,
        );
        super::state::apply_router_config(&mut edit.config, &[id.as_str()], router_cfg)?;
    }
    edit.commit()?;
    s.emit(
        "plugin.settings_changed",
        json!({"id": id, "module": module}),
    );
    Ok(Json(json!({"ok": true, "revision": s.revision()})))
}

async fn shutdown(s: Arc<Shared>) -> Json<Value> {
    s.request_shutdown();
    Json(json!({"ok": true}))
}

#[derive(serde::Deserialize, Default)]
struct CuratedMetaQuery {
    #[serde(default)]
    base_url: Option<String>,
}

pub(crate) async fn invoke_plugin_action_any(
    s: &Arc<Shared>,
    plugin_id: &str,
    module: &str,
    action_id: &str,
    input: Value,
) -> Result<Value, AdminError> {
    let args = json!({
        "module": module,
        "call": {
            "action": action_id,
            "input": input,
        }
    });
    if s.is_local_plugin(plugin_id)
        && let Some(host) = &s.local_host
    {
        return host
            .ui_call(plugin_id, "invoke-action", args)
            .await
            .map_err(|e| AdminError::new(StatusCode::BAD_GATEWAY, "plugin_error", e.to_string()));
    }
    let gw_res = match s.loader.plugin(plugin_id).await {
        Ok(plugin) => {
            let scope = if s.loader.has_slot(plugin_id, zenpie_host::Slot::Provider) {
                zenpie_x::proxy::ProxyScope::Inference {
                    agent_id: None,
                    plugin_id,
                    provider_id: None,
                }
            } else {
                zenpie_x::proxy::ProxyScope::McpAndTools {
                    plugin_id: Some(plugin_id),
                }
            };
            match plugin
                .call(
                    &s.call_ctx_for_scope(Duration::from_secs(15), scope),
                    "ui-decl",
                    "invoke-action",
                    zenpie_x::json::to_vec(&args).unwrap_or_default(),
                )
                .await
            {
                Ok(out) => unwrap_result(out.value.unwrap_or(Value::Null)).map_err(|e| {
                    AdminError::new(StatusCode::BAD_GATEWAY, e.code.as_wit(), e.message)
                }),
                Err(e) => Err(AdminError::new(
                    StatusCode::BAD_GATEWAY,
                    "plugin_error",
                    e.to_string(),
                )),
            }
        }
        Err(e) => Err(AdminError::new(
            StatusCode::BAD_REQUEST,
            "plugin_unavailable",
            e.to_string(),
        )),
    };
    let err = match gw_res {
        Ok(ok) => return Ok(ok),
        Err(err) => err,
    };
    if plugin_id == "skills"
        && let Some(host) = &s.local_host
        && let Some(fallback_pid) = host.active_skills_plugin()
    {
        return host
            .ui_call(&fallback_pid, "invoke-action", args)
            .await
            .map_err(|_| err);
    }
    Err(err)
}

async fn plugin_curated_meta(
    s: Arc<Shared>,
    id: String,
    kind: String,
    q: CuratedMetaQuery,
) -> AdminResult<Value> {
    match kind.as_str() {
        "mcp_curated" => Ok(Json(
            invoke_plugin_action_any(&s, &id, "default", "mcp-curated-meta", json!({})).await?,
        )),
        "skills_curated" => Ok(Json(
            invoke_plugin_action_any(&s, &id, "default", "skills-curated-meta", json!({})).await?,
        )),
        "protocol" => {
            let input = json!({ "base_url": q.base_url.unwrap_or_default() });
            let (cat_res, snip_res) = tokio::join!(
                invoke_plugin_action_any(&s, &id, "default", "protocol-catalog", input.clone()),
                invoke_plugin_action_any(&s, &id, "default", "protocol-snippets", input),
            );
            Ok(Json(json!({
                "catalog": cat_res.ok(),
                "snippets": snip_res.ok(),
            })))
        }
        "custom_provider_presets" => {
            let (base_res, catalog_res) = tokio::join!(
                invoke_plugin_action_any(&s, &id, "default", "list_presets", json!({})),
                invoke_plugin_action_any(
                    &s,
                    "tools-model-catalog",
                    "default",
                    "model-catalog-providers",
                    json!({}),
                ),
            );
            Ok(Json(json!({
                "base": base_res.ok(),
                "catalog": catalog_res.ok(),
            })))
        }
        _ => Err(AdminError::new(
            StatusCode::BAD_REQUEST,
            "invalid_input",
            format!("未知元数据类别 `{kind}`"),
        )),
    }
}

pub(crate) async fn build_detailed_models(s: &Shared) -> Vec<zenpie_api::InferenceModelItem> {
    super::inference::catalog::detailed_models_for_admin(s, None).await
}

async fn models_detailed(s: Arc<Shared>) -> Json<Vec<zenpie_api::InferenceModelItem>> {
    Json(build_detailed_models(&s).await)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gateway::state::test_support::{new_test_gateway, register_test_plugin};
    use zenpie_core::router::{RouteCandidateConfig, RouteGroupConfig};
    use zenpie_host::Slot;

    #[tokio::test]
    async fn put_settings_preserves_cross_zone_policy_and_validates_efforts() {
        let gw = new_test_gateway("admin-put-settings-b3", false);
        register_test_plugin(&gw.shared, "router-basic", Slot::Router);

        {
            let mut edit = gw.shared.begin_config_edit("seed");
            edit.config.router.routes = vec![
                RouteGroupConfig {
                    name: "trusted-cross".into(),
                    allow_cross_zone_fallback: true,
                    candidates: vec![RouteCandidateConfig {
                        target: Some("provider".into()),
                        plugin: Some("p1".into()),
                        provider: Some("prov1".into()),
                        model: "m1".into(),
                        allow_cross_zone_fallback: Some(true),
                        ..Default::default()
                    }],
                    ..Default::default()
                },
                RouteGroupConfig {
                    name: "strict-local".into(),
                    allow_cross_zone_fallback: false,
                    candidates: vec![RouteCandidateConfig {
                        target: Some("provider".into()),
                        plugin: Some("p1".into()),
                        provider: Some("prov1".into()),
                        model: "m2".into(),
                        allow_cross_zone_fallback: None,
                        ..Default::default()
                    }],
                    ..Default::default()
                },
            ];
            edit.commit().expect("seed router");
        }

        let payload = json!({
            "routes": [
                {
                    "name": "trusted-cross",
                    "allow_cross_zone_fallback": false,
                    "candidates": [
                        {
                            "target": "provider",
                            "plugin": "p1",
                            "provider": "prov1",
                            "model": "m1",
                            "allow_cross_zone_fallback": false
                        }
                    ]
                },
                {
                    "name": "strict-local",
                    "allow_cross_zone_fallback": true,
                    "candidates": [
                        {
                            "target": "provider",
                            "plugin": "p1",
                            "provider": "prov1",
                            "model": "m2",
                            "allow_cross_zone_fallback": true
                        }
                    ]
                },
                {
                    "name": "brand-new",
                    "allow_cross_zone_fallback": true,
                    "candidates": [
                        {
                            "target": "provider",
                            "plugin": "p1",
                            "provider": "prov1",
                            "model": "m3",
                            "allow_cross_zone_fallback": true
                        }
                    ]
                }
            ]
        });

        put_settings(
            Arc::clone(&gw.shared),
            "router-basic".into(),
            "default".into(),
            payload,
        )
        .await
        .expect("put_settings succeeds with sanitized flags");

        let cfg = gw.shared.config();
        let trusted = cfg
            .router
            .routes
            .iter()
            .find(|r| r.name == "trusted-cross")
            .expect("trusted-cross present");
        assert!(trusted.allow_cross_zone_fallback);
        assert_eq!(trusted.candidates[0].allow_cross_zone_fallback, Some(true));

        let strict = cfg
            .router
            .routes
            .iter()
            .find(|r| r.name == "strict-local")
            .expect("strict-local present");
        assert!(
            !strict.allow_cross_zone_fallback,
            "put_settings must not enable cross-zone fallback on existing false route"
        );
        assert_eq!(strict.candidates[0].allow_cross_zone_fallback, None);

        let brand_new = cfg
            .router
            .routes
            .iter()
            .find(|r| r.name == "brand-new")
            .expect("brand-new present");
        assert!(
            !brand_new.allow_cross_zone_fallback,
            "put_settings must strip cross-zone fallback on new route"
        );
        assert_eq!(brand_new.candidates[0].allow_cross_zone_fallback, None);

        let bad_effort = json!({
            "routes": [
                {
                    "name": "bad-effort",
                    "reasoning_efforts": ["turbo-invalid"],
                    "candidates": []
                }
            ]
        });
        let err = put_settings(
            Arc::clone(&gw.shared),
            "router-basic".into(),
            "default".into(),
            bad_effort,
        )
        .await;
        assert!(
            err.is_err(),
            "put_settings must reject invalid reasoning_efforts"
        );
    }

    #[tokio::test]
    async fn c1_non_loopback_admin_peer_rejected_on_local_host_routes() {
        use crate::gateway::state::PeerLocality;
        use std::net::SocketAddr;

        let gw = crate::gateway::state::test_support::new_test_gateway_local("admin-c1-loopback");
        let addr = |s: &str| s.parse::<SocketAddr>().expect("parse addr");
        assert!(PeerLocality::from_addr(addr("127.0.0.1:1234")).is_loopback());
        assert!(PeerLocality::from_addr(addr("[::1]:1234")).is_loopback());
        assert!(PeerLocality::from_addr(addr("[::ffff:127.0.0.1]:1234")).is_loopback());
        assert!(!PeerLocality::from_addr(addr("192.168.1.50:1234")).is_loopback());
        assert!(!PeerLocality::from_addr(addr("[2001:db8::1]:1234")).is_loopback());
        assert!(!PeerLocality::from_addr(addr("[::ffff:192.168.1.50]:1234")).is_loopback());

        for (method, path, body) in [
            (
                Method::POST,
                paths::LOCAL_IMPORT_PROBE,
                br#"{"plugin_id":"p","authorize_response":{"local_import":{"sources":[]}}}"#
                    .to_vec(),
            ),
            (Method::GET, paths::SKILLS_EXTERNAL, Vec::new()),
            (Method::POST, paths::AGENTS_REDETECT, b"{}".to_vec()),
            (
                Method::PUT,
                "/api/v1/agents/agent-claude/policy",
                b"{}".to_vec(),
            ),
        ] {
            let msg = ws::dispatch_ws_rpc(
                Arc::clone(&gw.shared),
                1,
                method,
                path.parse().expect("parse uri"),
                body,
                PeerLocality::REMOTE,
            )
            .await;
            let zenpie_x::ws_rpc::WsMessage::Binary(bin) = msg else {
                panic!("expected binary WS frame for {path}");
            };
            let raw = zenpie_x::ws_rpc::unpack_wire(&bin).expect("unpack wire");
            let zenpie_api::WsServerFrame::Response { status, body, .. } =
                zenpie_api::decode_ws_server_frame(&raw).expect("decode server frame")
            else {
                panic!("expected Response frame for {path}");
            };
            assert_eq!(
                status,
                403,
                "remote WS peer must get 403 on {path}, got {status} ({})",
                String::from_utf8_lossy(&body)
            );
        }

        let msg = ws::dispatch_ws_rpc(
            Arc::clone(&gw.shared),
            2,
            Method::POST,
            paths::LOCAL_IMPORT_PROBE.parse().expect("parse uri"),
            br#"{"plugin_id":"p","authorize_response":{}}"#.to_vec(),
            PeerLocality::LOOPBACK,
        )
        .await;
        let zenpie_x::ws_rpc::WsMessage::Binary(bin) = msg else {
            panic!("expected binary WS frame");
        };
        let raw = zenpie_x::ws_rpc::unpack_wire(&bin).expect("unpack wire");
        let zenpie_api::WsServerFrame::Response { status, .. } =
            zenpie_api::decode_ws_server_frame(&raw).expect("decode server frame")
        else {
            panic!("expected Response frame");
        };
        assert_eq!(status, 200, "loopback WS peer must succeed on local route");
    }
}
