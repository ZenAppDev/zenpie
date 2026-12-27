mod bootstrap;
mod compression;
mod config_routes;
mod keys;
pub(crate) mod provider_oauth;
mod providers;
mod quota_cache;
mod ws;

use std::convert::Infallible;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use crate::gateway::Json;
use axum::Router;
use axum::extract::{Path, Request, State};
use axum::http::StatusCode;
use axum::middleware::{self, Next};
use axum::response::sse::{Event as SseEvent, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post, put};
use serde_json::{Value, json};
use zenpie_api::{ADMIN_HEADER, ApiError, ConfirmRequest, Status, paths};
use zenpie_core::crypto::{hash_secret, verify_secret_hash};
use zenpie_core::router::RouterConfig;
use zenpie_host::wasm::{CallError, unwrap_result};

pub(crate) use self::config_routes::router_status;
use self::config_routes::{
    add_zone_profile, clear_cache, clear_logs, flush_observer, get_grants, get_model_policy,
    get_network, get_pipeline, get_protocol, get_router, get_web_search_policy, list_log_files,
    list_zone_profiles, logs, put_grants, put_model_policy, put_network, put_pipeline,
    put_protocol, put_router, put_web_search_policy, remove_zone_profile, requests,
    requests_inflight, storage_stats, tail_log_file, test_network, update_zone_profile,
    usage_budget, usage_clear, usage_flow_metrics, usage_list_traces, usage_status, usage_summary,
    usage_trace_detail, usage_trace_preview,
};
pub(crate) use self::keys::{
    ApiKeySpec, create_admin_key, create_api_key, delete_admin_key, delete_api_key,
    finish_provider_inner, generate_pkce_s256, pool_key_statuses,
};
use self::keys::{
    add_admin_key, add_api_key, add_pool_key, authorize, finish, keypools, list_admin_keys,
    list_api_keys, remove_admin_key, remove_api_key, remove_pool_key, set_strategy,
    update_pool_key,
};
pub(crate) use self::provider_oauth::{
    ProviderOAuthCoordinator, background_keepalive_loop as background_oauth_keepalive_loop,
};
use self::providers::{
    list_providers, providers_quota, put_provider_protocol, refresh_provider_quota,
};
pub(crate) use self::providers::{parse_provider_descriptors, redact_quota_message};
pub(crate) use self::quota_cache::{ProviderQuotaCache, background_quota_refresh_loop};
use super::{GatewayError, Shared, discovery};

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

async fn admin_root() -> Json<Value> {
    Json(json!({
        "service": "zenpie",
        "surface": "admin",
        "ok": true,
        "version": env!("CARGO_PKG_VERSION"),
        "healthz": paths::HEALTHZ,
        "api_prefix": "/api/v1",
        "auth_header": ADMIN_HEADER,
    }))
}

pub(crate) fn router(shared: Arc<Shared>) -> Router {
    let api_rpc = Router::new()
        .route(paths::STATUS, get(status))
        .route(
            paths::WORKSPACE_BOOTSTRAP,
            get(bootstrap::workspace_bootstrap),
        )
        .route(paths::WORKSPACE_MONITOR, get(bootstrap::workspace_monitor))
        .route(paths::PLUGINS, get(plugins))
        .route("/api/v1/plugins/{id}/confirm", post(confirm))
        .route("/api/v1/plugins/{id}/enable", post(enable))
        .route("/api/v1/plugins/{id}/disable", post(disable))
        .route("/api/v1/plugins/{id}/reload", post(reload))
        .route("/api/v1/plugins/{id}/ui/{method}", post(ui_call))
        .route(
            "/api/v1/plugins/{id}/settings/{module}",
            get(get_settings).put(put_settings),
        )
        .route(
            "/api/v1/plugins/{id}/granted-hosts",
            get(get_grants).put(put_grants),
        )
        .route(paths::ADMIN_KEYS, get(list_admin_keys).post(add_admin_key))
        .route("/api/v1/admin-keys/{id}", delete(remove_admin_key))
        .route(paths::API_KEYS, get(list_api_keys).post(add_api_key))
        .route("/api/v1/api-keys/{id}", delete(remove_api_key))
        .route(paths::KEYPOOLS, get(keypools))
        .route("/api/v1/keypools/{plugin}/{pool}/keys", post(add_pool_key))
        .route(
            "/api/v1/keypools/{plugin}/{pool}/keys/{key}",
            put(update_pool_key).delete(remove_pool_key),
        )
        .route(
            "/api/v1/keypools/{plugin}/{pool}/strategy",
            put(set_strategy),
        )
        .route(paths::PROVIDERS, get(list_providers))
        .route(paths::PROVIDER_PROTOCOL, put(put_provider_protocol))
        .route(paths::PROVIDERS_QUOTA, get(providers_quota))
        .route(paths::PROVIDERS_QUOTA_REFRESH, post(refresh_provider_quota))
        .route(
            "/api/v1/providers/{plugin}/{provider}/authorize",
            post(authorize),
        )
        .route("/api/v1/providers/{plugin}/{provider}/finish", post(finish))
        .route(paths::SHUTDOWN, post(shutdown))
        .route(paths::LOGS, get(logs))
        .route(paths::LOGS_FILES, get(list_log_files))
        .route(paths::LOGS_TAIL, get(tail_log_file))
        .route(paths::LOGS_CLEAR, post(clear_logs))
        .route(
            paths::MODELS_POLICY,
            get(get_model_policy).put(put_model_policy),
        )
        .route(paths::NETWORK, get(get_network).put(put_network))
        .route(paths::NETWORK_TEST, post(test_network))
        .route(paths::STORAGE, get(storage_stats))
        .route(paths::STORAGE_CLEAR_CACHE, post(clear_cache))
        .route(paths::REQUESTS, get(requests))
        .route(paths::REQUESTS_INFLIGHT, get(requests_inflight))
        .route(paths::USAGE_STATUS, get(usage_status))
        .route(paths::USAGE_SUMMARY, get(usage_summary))
        .route(paths::USAGE_TRACES, get(usage_list_traces))
        .route("/api/v1/usage/traces/{id}", get(usage_trace_detail))
        .route(
            "/api/v1/usage/traces/{id}/preview",
            get(usage_trace_preview),
        )
        .route(paths::USAGE_FLOW_METRICS, get(usage_flow_metrics))
        .route(paths::USAGE_BUDGET, get(usage_budget))
        .route(paths::USAGE_CLEAR, post(usage_clear))
        .route(paths::ROUTER_STATUS, get(router_status))
        .route(
            paths::ZONE_PROFILES,
            get(list_zone_profiles).post(add_zone_profile),
        )
        .route(
            "/api/v1/zone-profiles/{id}",
            put(update_zone_profile).delete(remove_zone_profile),
        )
        .route(paths::PIPELINE, get(get_pipeline).put(put_pipeline))
        .route(paths::PROTOCOL, get(get_protocol).put(put_protocol))
        .route(paths::ROUTER, get(get_router).put(put_router))
        .route(
            paths::WEB_SEARCH_POLICY,
            get(get_web_search_policy).put(put_web_search_policy),
        )
        .route("/api/v1/observers/{id}/flush", post(flush_observer))
        .route(paths::MODELS_DETAILED, get(models_detailed))
        .route(
            "/api/v1/plugins/{id}/curated-meta/{kind}",
            get(plugin_curated_meta),
        )
        .merge(discovery::admin_routes())
        .merge(super::agents::admin_routes())
        .merge(super::federation::admin_routes())
        .merge(super::hub::admin_routes())
        .merge(super::local_import::admin_routes())
        .merge(super::matrix::admin_routes())
        .merge(super::oauth_loopback::admin_routes())
        .merge(super::ota::admin_routes())
        .merge(super::prefs::admin_routes())
        .merge(super::remote_agent::admin_routes())
        .merge(super::skills_hub::admin_routes())
        .merge(super::sync::admin_routes())
        .merge(super::system::admin_routes())
        .merge(super::workspace_nodes::admin_routes())
        .merge(super::mcp_registry::routes())
        .merge(super::mcp_servers::routes())
        .merge(super::tools_reflect::admin_routes())
        .merge(super::provider_models::admin_routes())
        .route_layer(middleware::from_fn_with_state(
            Arc::clone(&shared),
            super::state::activity::track_admin_activity,
        ))
        .with_state(Arc::clone(&shared));
    let ws_route = Router::new()
        .route(paths::WS, get(ws::upgrade))
        .with_state(ws::WsState {
            shared: Arc::clone(&shared),
            rpc_router: api_rpc.clone(),
        })
        .route_layer(middleware::from_fn_with_state(
            Arc::clone(&shared),
            require_admin,
        ));
    let http_events = Router::new()
        .route(paths::EVENTS, get(events))
        .with_state(Arc::clone(&shared));
    let http_api = api_rpc
        .merge(http_events)
        .route_layer(middleware::from_fn(compression::gzip_response))
        .route_layer(middleware::from_fn_with_state(
            Arc::clone(&shared),
            require_admin,
        ));
    Router::new()
        .route("/", get(admin_root))
        .route(paths::HEALTHZ, get(|| async { Json(json!({"ok": true})) }))
        .merge(ws_route)
        .merge(http_api)
}

pub(super) fn admin_key_hash_valid(shared: &Shared, key_hash: &str) -> bool {
    shared
        .config
        .load()
        .admin_keys
        .iter()
        .any(|r| verify_secret_hash(key_hash, &r.sha256))
}

async fn require_admin(State(shared): State<Arc<Shared>>, req: Request, next: Next) -> Response {
    let presented = req
        .headers()
        .get(ADMIN_HEADER)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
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
        }
    }
}

async fn status(State(s): State<Arc<Shared>>) -> Json<Status> {
    Json(s.status_snapshot())
}

pub(super) struct SseClientGuard(Arc<Shared>);

impl SseClientGuard {
    pub(super) fn acquire(shared: &Arc<Shared>) -> Self {
        shared.sse_clients.fetch_add(1, Ordering::AcqRel);
        Self(Arc::clone(shared))
    }
}

impl Drop for SseClientGuard {
    fn drop(&mut self) {
        self.0.sse_clients.fetch_sub(1, Ordering::AcqRel);
    }
}

async fn events(
    State(s): State<Arc<Shared>>,
) -> Sse<impl futures_util::Stream<Item = Result<SseEvent, Infallible>>> {
    let client_guard = SseClientGuard::acquire(&s);
    let rx = s.events.subscribe();
    let hello = zenpie_api::Event {
        event: "hello".into(),
        revision: s.revision(),
        data: Value::Null,
    };
    let stop = s.shutdown.subscribe();
    let stream = futures_util::stream::unfold(
        (Some(hello), rx, stop, client_guard),
        |(first, mut rx, mut stop, client_guard)| async move {
            let ev = match first {
                Some(ev) => ev,
                None => tokio::select! {
                    _ = stop.wait_for(|v| *v) => return None,
                    received = rx.recv() => match received {
                        Ok(ev) => ev,
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                            zenpie_api::Event { event: "resync".into(), revision: 0, data: Value::Null }
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => return None,
                    },
                },
            };
            let data = zenpie_x::json::to_string(&ev).unwrap_or_default();
            Some((
                Ok(SseEvent::default().event(ev.event).data(data)),
                (None, rx, stop, client_guard),
            ))
        },
    );
    Sse::new(stream).keep_alive(KeepAlive::new().interval(Duration::from_secs(15)))
}

async fn plugins(State(s): State<Arc<Shared>>) -> Json<Vec<zenpie_api::PluginInfo>> {
    Json(s.plugin_infos())
}

async fn confirm(
    State(s): State<Arc<Shared>>,
    Path(id): Path<String>,
    Json(req): Json<ConfirmRequest>,
) -> AdminResult<Value> {
    s.confirm_plugin(&id, &req.expected_sha256).await?;
    Ok(Json(json!({"ok": true})))
}

async fn enable(State(s): State<Arc<Shared>>, Path(id): Path<String>) -> AdminResult<Value> {
    s.set_enabled(&id, true).await?;
    Ok(Json(json!({"ok": true})))
}

async fn disable(State(s): State<Arc<Shared>>, Path(id): Path<String>) -> AdminResult<Value> {
    s.set_enabled(&id, false).await?;
    Ok(Json(json!({"ok": true})))
}

async fn reload(State(s): State<Arc<Shared>>, Path(id): Path<String>) -> AdminResult<Value> {
    s.reload_plugin(&id).await?;
    Ok(Json(json!({"ok": true})))
}

async fn ui_call(
    State(s): State<Arc<Shared>>,
    Path((id, method)): Path<(String, String)>,
    Json(args): Json<Value>,
) -> AdminResult<Value> {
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

async fn get_settings(
    State(s): State<Arc<Shared>>,
    Path((id, module)): Path<(String, String)>,
) -> Json<Value> {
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
    State(s): State<Arc<Shared>>,
    Path((id, module)): Path<(String, String)>,
    Json(value): Json<Value>,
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
        Some(r) => r.plugin_id == id,
        None => s.plugin_has_slot(&id, zenpie_host::Slot::Router),
    };
    s.mutate_config("plugin.settings", |cfg| {
        if module == "default"
            && is_active_router
            && let Some(obj) = value.as_object()
            && (obj.contains_key("routes")
                || obj.contains_key("aliases")
                || obj.contains_key("default_route"))
        {
            cfg.router = RouterConfig::from_legacy_value(&value);
        }
        cfg.plugin_settings
            .entry(id.clone())
            .or_default()
            .insert(module.clone(), value);
        Ok(())
    })?;
    s.emit(
        "plugin.settings_changed",
        json!({"id": id, "module": module}),
    );
    Ok(Json(json!({"ok": true, "revision": s.revision()})))
}

async fn shutdown(State(s): State<Arc<Shared>>) -> Json<Value> {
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
    State(s): State<Arc<Shared>>,
    Path((id, kind)): Path<(String, String)>,
    axum::extract::Query(q): axum::extract::Query<CuratedMetaQuery>,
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

async fn models_detailed(
    State(s): State<Arc<Shared>>,
) -> Json<Vec<zenpie_api::InferenceModelItem>> {
    Json(build_detailed_models(&s).await)
}
