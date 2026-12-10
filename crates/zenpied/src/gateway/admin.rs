//! 管理面（`127.0.0.1:3626`）：`X-Zenpie-Admin-Key` 常量时间哈希鉴权（§6）。

use std::convert::Infallible;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::extract::{Path, Query, Request, State};
use axum::http::StatusCode;
use axum::middleware::{self, Next};
use axum::response::sse::{Event as SseEvent, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{Value, json};
use zenpie_api::{
    ADMIN_HEADER, AddPoolKeyRequest, ApiError, Assignment, ConfirmRequest, KeyPoolSpec, KeySummary,
    LogFileInfo, LogTailResponse, McpConfigDto, ModelPolicyDto, NetworkConfigDto,
    NetworkTestRequest, NetworkTestResultDto, NetworkZone, NewKeyRequest, NewKeyResponse,
    ObserverFlushResult, PipelineConfig, PipelineStatus, PluginState, PoolKeyStatus, PoolStatus,
    ProtocolConfig, ProtocolStatus, ProviderCapabilityInfo, ProviderQuotaEntry,
    ProviderQuotaResponse, ProviderQuotaSnapshot, ProviderQuotaStatus, RequestTrace,
    RouterCandidateDto, RouterConfigDto, RouterRouteDto, RouterStatus, SearchConfigDto,
    SearchSourceDto, SkillsConfigDto, Status, UpdateMcpConfigRequest, UpdatePoolKeyRequest,
    ZoneProfile, mask_secret, paths,
};
use zenpie_core::config::{
    AdminKeyRecord, ApiKeyRecord, GatewayConfig, McpAssignmentRecord, ModelPolicyConfig,
    NewPoolKey, SearchSourceRecord, UpdatePoolKey, ZoneProfileRecord,
};
use zenpie_core::crypto::{generate_secret, hash_secret, verify_secret};
use zenpie_core::router::{RouteCandidateConfig, RouteGroupConfig, RouterConfig};
use zenpie_core::{Health, Strategy};
use zenpie_host::Slot;
use zenpie_host::bus::CallContext;
use zenpie_host::wasm::{CallError, HostKeyPools, unwrap_result};

use super::{GatewayError, Shared, discovery, now_secs};

/// 管理面错误响应。
pub(crate) struct AdminError(StatusCode, String, String);

impl AdminError {
    pub(crate) fn new(status: StatusCode, code: &str, msg: impl Into<String>) -> Self {
        Self(status, code.to_string(), msg.into())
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
        "service": "zenpied",
        "surface": "admin",
        "ok": true,
        "version": env!("CARGO_PKG_VERSION"),
        "healthz": paths::HEALTHZ,
        "api_prefix": "/api/v1",
        "auth_header": ADMIN_HEADER,
    }))
}

pub(crate) fn router(shared: Arc<Shared>) -> Router {
    let api = Router::new()
        .route(paths::STATUS, get(status))
        .route(paths::EVENTS, get(events))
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
        .route(paths::PROVIDERS_QUOTA, get(providers_quota))
        .route(
            "/api/v1/providers/{plugin}/{provider}/authorize",
            post(authorize),
        )
        .route("/api/v1/providers/{plugin}/{provider}/finish", post(finish))
        .route(paths::SHUTDOWN, post(shutdown))
        .route(paths::LOGS, get(logs))
        .route(paths::LOGS_FILES, get(list_log_files))
        .route(paths::LOGS_TAIL, get(tail_log_file))
        .route(
            paths::MODELS_POLICY,
            get(get_model_policy).put(put_model_policy),
        )
        .route(paths::NETWORK, get(get_network).put(put_network))
        .route(paths::NETWORK_TEST, post(test_network))
        .route(paths::STORAGE, get(storage_stats))
        .route(paths::STORAGE_CLEAR_CACHE, post(clear_cache))
        .route(paths::REQUESTS, get(requests))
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
        .route(paths::MCP_CONFIG, get(get_mcp_config).put(put_mcp_config))
        .route(paths::MCP_SEARCH, get(get_mcp_search).put(put_mcp_search))
        .route(
            paths::SKILLS_CONFIG,
            get(get_skills_config).put(put_skills_config),
        )
        .route("/api/v1/observers/{id}/flush", post(flush_observer))
        .merge(discovery::admin_routes())
        .merge(super::federation::admin_routes())
        .merge(super::sync::admin_routes())
        .merge(super::mcp_registry::routes())
        .merge(super::mcp_servers::routes())
        .merge(super::provider_models::admin_routes())
        .route_layer(middleware::from_fn_with_state(
            Arc::clone(&shared),
            require_admin,
        ));
    Router::new()
        .route("/", get(admin_root))
        .route(paths::HEALTHZ, get(|| async { Json(json!({"ok": true})) }))
        .merge(api)
        .with_state(shared)
}

async fn require_admin(State(shared): State<Arc<Shared>>, req: Request, next: Next) -> Response {
    let presented = req
        .headers()
        .get(ADMIN_HEADER)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let ok = presented.is_some_and(|k| {
        shared
            .config
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .admin_keys
            .iter()
            .any(|r| verify_secret(&k, &r.sha256))
    });
    if ok {
        next.run(req).await
    } else {
        AdminError::new(
            StatusCode::UNAUTHORIZED,
            "unauthorized",
            "缺少或错误的 X-Zenpie-Admin-Key",
        )
        .into_response()
    }
}

async fn status(State(s): State<Arc<Shared>>) -> Json<Status> {
    Json(Status {
        version: env!("CARGO_PKG_VERSION").to_string(),
        instance_id: s.instance_id().to_string(),
        zone: zenpie_api::NetworkZone::parse_lossy(&s.config().zone),
        federation_protocol_version: zenpie_api::FEDERATION_PROTOCOL_VERSION,
        inference_addr: super::lock(&s.inference_addr).clone(),
        admin_addr: super::lock(&s.admin_addr).clone(),
        uptime_secs: s.started.elapsed().as_secs(),
        safe_mode: s.safe_mode,
        revision: s.revision(),
        mcp_enabled: s.mcp_enabled(),
        skills_enabled: s.skills_enabled(),
    })
}

async fn events(
    State(s): State<Arc<Shared>>,
) -> Sse<impl futures_util::Stream<Item = Result<SseEvent, Infallible>>> {
    let rx = s.events.subscribe();
    let hello = zenpie_api::Event {
        event: "hello".into(),
        revision: s.revision(),
        data: Value::Null,
    };
    let stop = s.shutdown.subscribe();
    // 停机时结束事件流，否则长连接会让优雅停机一直等下去
    let stream = futures_util::stream::unfold(
        (Some(hello), rx, stop),
        |(first, mut rx, mut stop)| async move {
            let ev = match first {
                Some(ev) => ev,
                None => tokio::select! {
                    _ = stop.wait_for(|v| *v) => return None,
                    received = rx.recv() => match received {
                        Ok(ev) => ev,
                        // 落后太多：告诉客户端整体刷新
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                            zenpie_api::Event { event: "resync".into(), revision: 0, data: Value::Null }
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => return None,
                    },
                },
            };
            let data = serde_json::to_string(&ev).unwrap_or_default();
            Some((
                Ok(SseEvent::default().event(ev.event).data(data)),
                (None, rx, stop),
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

/// 声明式界面调用：`describe` / `render-view` / `invoke-action`（桌面端渲染插件页面用）。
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
    let plugin = s.loader.plugin(&id).await.map_err(|e| {
        AdminError::new(StatusCode::BAD_REQUEST, "plugin_unavailable", e.to_string())
    })?;
    let out = plugin
        .call(
            &CallContext::host().with_budget(Duration::from_secs(15)),
            "ui-decl",
            &method,
            serde_json::to_vec(&args).unwrap_or_default(),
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
    let cfg = s.config();
    if module == "default" {
        if id == "router-core" && !cfg.router.is_empty() {
            let mut out = match cfg.settings(&id, &module) {
                Value::Object(m) => m,
                _ => serde_json::Map::new(),
            };
            if let Value::Object(router_obj) = cfg.router.to_legacy_value() {
                for (k, v) in router_obj {
                    out.insert(k, v);
                }
            }
            return Json(Value::Object(out));
        }
        if id == super::mcp_hub::BUILTIN_MCP_HUB_ID {
            return Json(cfg.mcp_hub_settings_view());
        }
    }
    Json(cfg.settings(&id, &module))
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
    s.mutate_config("plugin.settings", |cfg| {
        if module == "default" {
            if id == "router-core" {
                cfg.router = RouterConfig::from_legacy_value(&value);
            } else if id == super::mcp_hub::BUILTIN_MCP_HUB_ID {
                cfg.apply_mcp_hub_settings(&value);
            }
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

fn new_id(prefix: &str) -> Result<String, GatewayError> {
    let raw = generate_secret(prefix).map_err(|e| GatewayError::Config(e.to_string()))?;
    Ok(raw.chars().take(prefix.len() + 1 + 10).collect())
}

async fn list_admin_keys(State(s): State<Arc<Shared>>) -> Json<Vec<KeySummary>> {
    Json(
        s.config()
            .admin_keys
            .iter()
            .map(|k| KeySummary {
                id: k.id.clone(),
                label: k.label.clone(),
                agent: None,
                allowed_zones: Vec::new(),
                allowed_envs: Vec::new(),
                profile: None,
                created_at: k.created_at,
            })
            .collect(),
    )
}

pub(crate) fn create_admin_key(s: &Shared, label: &str) -> Result<NewKeyResponse, GatewayError> {
    let secret = generate_secret("zpa").map_err(|e| GatewayError::Config(e.to_string()))?;
    let id = new_id("adm")?;
    let record = AdminKeyRecord {
        id: id.clone(),
        label: label.to_string(),
        sha256: hash_secret(&secret),
        created_at: now_secs(),
    };
    s.mutate_config("admin_key.added", |cfg| {
        cfg.admin_keys.push(record);
        Ok(())
    })?;
    Ok(NewKeyResponse { id, secret })
}

async fn add_admin_key(
    State(s): State<Arc<Shared>>,
    Json(req): Json<NewKeyRequest>,
) -> AdminResult<NewKeyResponse> {
    Ok(Json(create_admin_key(&s, &req.label)?))
}

pub(crate) fn delete_admin_key(s: &Shared, id: &str, allow_last: bool) -> Result<(), GatewayError> {
    s.mutate_config("admin_key.removed", |cfg| {
        let before = cfg.admin_keys.len();
        cfg.admin_keys.retain(|k| k.id != id);
        if cfg.admin_keys.len() == before {
            return Err(GatewayError::NotFound(format!("管理 Key {id}")));
        }
        if cfg.admin_keys.is_empty() && !allow_last {
            return Err(GatewayError::Invalid(
                "不能删除最后一把管理 Key（会把自己锁在外面），请先添加新 Key 或经本机 IPC 操作"
                    .into(),
            ));
        }
        Ok(())
    })
}

async fn remove_admin_key(
    State(s): State<Arc<Shared>>,
    Path(id): Path<String>,
) -> AdminResult<Value> {
    delete_admin_key(&s, &id, false)?;
    Ok(Json(json!({"ok": true})))
}

async fn list_api_keys(State(s): State<Arc<Shared>>) -> Json<Vec<KeySummary>> {
    Json(
        s.config()
            .api_keys
            .iter()
            .map(|k| KeySummary {
                id: k.id.clone(),
                label: k.label.clone(),
                agent: k.agent.clone(),
                allowed_zones: k
                    .allowed_zones
                    .iter()
                    .map(|z| NetworkZone::parse_lossy(z))
                    .collect(),
                allowed_envs: k.allowed_envs.clone(),
                profile: k.profile.clone(),
                created_at: k.created_at,
            })
            .collect(),
    )
}

/// 新建 API Key 的参数。
#[derive(Debug, Default)]
pub(crate) struct ApiKeySpec {
    pub(crate) label: String,
    pub(crate) agent: Option<String>,
    pub(crate) models: Vec<String>,
    pub(crate) allowed_zones: Vec<String>,
    pub(crate) allowed_envs: Vec<String>,
    pub(crate) profile: Option<String>,
}

pub(crate) fn create_api_key(s: &Shared, spec: ApiKeySpec) -> Result<NewKeyResponse, GatewayError> {
    let ApiKeySpec {
        label,
        agent,
        models,
        allowed_zones,
        allowed_envs,
        profile,
    } = spec;
    let secret = generate_secret("zpk").map_err(|e| GatewayError::Config(e.to_string()))?;
    let id = new_id("key")?;
    let record = ApiKeyRecord {
        id: id.clone(),
        label,
        sha256: hash_secret(&secret),
        agent,
        models,
        allowed_zones,
        allowed_envs,
        profile,
        created_at: now_secs(),
    };
    s.mutate_config("api_key.added", |cfg| {
        if let Some(pid) = &record.profile
            && !cfg.zone_profiles.iter().any(|p| &p.id == pid)
        {
            return Err(GatewayError::NotFound(format!("安全域 Profile {pid}")));
        }
        cfg.api_keys.push(record);
        Ok(())
    })?;
    Ok(NewKeyResponse { id, secret })
}

pub(crate) fn delete_api_key(s: &Shared, id: &str) -> Result<(), GatewayError> {
    s.mutate_config("api_key.removed", |cfg| {
        let before = cfg.api_keys.len();
        cfg.api_keys.retain(|k| k.id != id);
        if cfg.api_keys.len() == before {
            return Err(GatewayError::NotFound(format!("API Key {id}")));
        }
        Ok(())
    })
}

async fn add_api_key(
    State(s): State<Arc<Shared>>,
    Json(req): Json<NewKeyRequest>,
) -> AdminResult<NewKeyResponse> {
    let zones = req
        .allowed_zones
        .iter()
        .map(|z| z.as_str().to_string())
        .collect();
    Ok(Json(create_api_key(
        &s,
        ApiKeySpec {
            label: req.label,
            agent: req.agent,
            models: req.models,
            allowed_zones: zones,
            allowed_envs: req.allowed_envs,
            profile: req.profile.filter(|p| !p.is_empty()),
        },
    )?))
}

async fn remove_api_key(
    State(s): State<Arc<Shared>>,
    Path(id): Path<String>,
) -> AdminResult<Value> {
    delete_api_key(&s, &id)?;
    Ok(Json(json!({"ok": true})))
}

fn health_str(h: Health) -> &'static str {
    match h {
        Health::Healthy => "healthy",
        Health::Cooldown => "cooldown",
        Health::HalfOpen => "half_open",
        _ => "invalid",
    }
}

pub(crate) fn pool_key_statuses(
    s: &Shared,
    cfg: &GatewayConfig,
    plugin: &str,
    pool: &str,
) -> Result<Vec<PoolKeyStatus>, GatewayError> {
    let now = Instant::now();
    let plain = cfg
        .pool_keys(&s.key, plugin, pool)
        .map_err(|e| GatewayError::Config(e.to_string()))?;
    let live = s.keypools.snapshot(plugin, pool);
    Ok(plain
        .iter()
        .map(|k| {
            let slot = live.iter().find(|l| l.id.0 == k.id);
            PoolKeyStatus {
                id: k.id,
                label: k.label.clone(),
                masked: mask_secret(&k.secret),
                health: slot
                    .map_or("healthy", |l| health_str(l.health()))
                    .to_string(),
                cooldown_secs: slot
                    .and_then(|l| l.cooldown_until())
                    .map(|u| u.saturating_duration_since(now).as_secs()),
                weight: k.weight,
                priority: k.priority,
            }
        })
        .collect())
}

async fn keypools(State(s): State<Arc<Shared>>) -> AdminResult<Vec<PoolStatus>> {
    let cfg = s.config();
    let mut out = Vec::new();
    for (plugin, pools) in &cfg.keypools {
        for (pool, spec) in pools {
            let keys = pool_key_statuses(&s, &cfg, plugin, pool)?;
            out.push(PoolStatus {
                plugin: plugin.clone(),
                pool: pool.clone(),
                strategy: spec.strategy.as_str().to_string(),
                keys,
            });
        }
    }
    Ok(Json(out))
}

async fn update_pool_key(
    State(s): State<Arc<Shared>>,
    Path((plugin, pool, key_id)): Path<(String, String, u64)>,
    Json(req): Json<UpdatePoolKeyRequest>,
) -> AdminResult<Value> {
    if let Some(secret) = req.secret.as_deref()
        && secret.trim().is_empty()
    {
        return Err(AdminError::new(
            StatusCode::BAD_REQUEST,
            "invalid_input",
            "新凭据明文不能为空白；若仅修改备注或权重请省略 secret 字段",
        ));
    }
    let master_key = s.key.clone();
    let rotated = s.mutate_config("keypool.changed", |cfg| {
        let updated = cfg
            .update_pool_key(
                &master_key,
                &plugin,
                &pool,
                key_id,
                UpdatePoolKey {
                    label: req.label.as_deref(),
                    secret: req.secret.as_deref().map(str::trim),
                    weight: req.weight,
                    priority: req.priority,
                },
            )
            .map_err(|e| GatewayError::Config(e.to_string()))?;
        updated.ok_or_else(|| GatewayError::NotFound(format!("KeyPool {plugin}/{pool}#{key_id}")))
    })?;
    s.rebuild_keypools_resetting(if rotated {
        Some((&plugin, &pool, key_id))
    } else {
        None
    })?;
    s.emit("keypool.changed", json!({"plugin": plugin, "pool": pool}));
    Ok(Json(json!({"ok": true, "rotated": rotated})))
}

async fn add_pool_key(
    State(s): State<Arc<Shared>>,
    Path((plugin, pool)): Path<(String, String)>,
    Json(req): Json<AddPoolKeyRequest>,
) -> AdminResult<Value> {
    let key = s.key.clone();
    let id = s.mutate_config("keypool.changed", |cfg| {
        cfg.add_pool_key(
            &key,
            &plugin,
            &pool,
            NewPoolKey {
                label: &req.label,
                secret: &req.secret,
                weight: req.weight,
                priority: req.priority,
            },
        )
        .map_err(|e| GatewayError::Config(e.to_string()))
    })?;
    s.rebuild_keypools()?;
    s.emit("keypool.changed", json!({"plugin": plugin, "pool": pool}));
    Ok(Json(json!({"id": id})))
}

async fn remove_pool_key(
    State(s): State<Arc<Shared>>,
    Path((plugin, pool, key)): Path<(String, String, u64)>,
) -> AdminResult<Value> {
    let pool_emptied = s.mutate_config("keypool.changed", |cfg| {
        let is_empty = {
            let keys = &mut cfg
                .keypools
                .get_mut(&plugin)
                .and_then(|p| p.get_mut(&pool))
                .ok_or_else(|| GatewayError::NotFound(format!("KeyPool {plugin}/{pool}")))?
                .keys;
            let before = keys.len();
            keys.retain(|k| k.id != key);
            if keys.len() == before {
                return Err(GatewayError::NotFound(format!("Key {key}")));
            }
            keys.is_empty()
        };
        if is_empty {
            super::provider_models::prune_unconfigured_pool_routes(cfg, &plugin, &pool);
        }
        Ok(is_empty)
    })?;
    s.rebuild_keypools()?;
    if pool_emptied {
        let evicted = s.provider_models.remove_pool(&plugin, &pool);
        if evicted > 0 {
            s.emit(
                "provider.models_updated",
                json!({"plugin_id": plugin, "pool": pool, "evicted": evicted}),
            );
        }
    }
    s.emit("keypool.changed", json!({"plugin": plugin, "pool": pool}));
    Ok(Json(json!({"ok": true})))
}

#[derive(Deserialize)]
struct StrategyReq {
    strategy: Strategy,
}

async fn set_strategy(
    State(s): State<Arc<Shared>>,
    Path((plugin, pool)): Path<(String, String)>,
    Json(req): Json<StrategyReq>,
) -> AdminResult<Value> {
    s.mutate_config("keypool.changed", |cfg| {
        cfg.keypools
            .entry(plugin.clone())
            .or_default()
            .entry(pool.clone())
            .or_default()
            .strategy = req.strategy;
        Ok(())
    })?;
    s.rebuild_keypools()?;
    s.emit("keypool.changed", json!({"plugin": plugin, "pool": pool}));
    Ok(Json(json!({"ok": true})))
}

async fn call_provider(
    s: &Arc<Shared>,
    plugin: &str,
    function: &str,
    args: Value,
) -> Result<Value, AdminError> {
    let p = s.loader.plugin(plugin).await.map_err(|e| {
        AdminError::new(StatusCode::BAD_REQUEST, "plugin_unavailable", e.to_string())
    })?;
    let out = p
        .call(
            &CallContext::host().with_budget(Duration::from_secs(30)),
            "provider",
            function,
            serde_json::to_vec(&args).unwrap_or_default(),
        )
        .await
        .map_err(|e| AdminError::new(StatusCode::BAD_GATEWAY, "plugin_error", e.to_string()))?;
    unwrap_result(out.value.unwrap_or(Value::Null))
        .map_err(|e| AdminError::new(StatusCode::BAD_GATEWAY, e.code.as_wit(), e.message))
}

#[derive(Deserialize)]
struct AuthorizeReq {
    #[serde(default)]
    method: String,
}

/// 订阅类供应商登录第一步（如设备码流程）：插件返回给用户看的验证地址与代码。
async fn authorize(
    State(s): State<Arc<Shared>>,
    Path((plugin, provider)): Path<(String, String)>,
    Json(req): Json<AuthorizeReq>,
) -> AdminResult<Value> {
    Ok(Json(
        call_provider(
            &s,
            &plugin,
            "authorize",
            json!({"provider-id": provider, "method": req.method}),
        )
        .await?,
    ))
}

#[derive(Deserialize)]
struct FinishReq {
    auth_id: String,
    #[serde(default)]
    input: String,
    #[serde(default)]
    label: String,
}

/// 订阅类供应商登录第二步：插件换取凭据，宿主以 `enc:v1:` 存进该供应商的 KeyPool。
async fn finish(
    State(s): State<Arc<Shared>>,
    Path((plugin, provider)): Path<(String, String)>,
    Json(req): Json<FinishReq>,
) -> AdminResult<Value> {
    let cred = call_provider(
        &s,
        &plugin,
        "finish",
        json!({"provider-id": provider, "auth-id": req.auth_id, "input": req.input}),
    )
    .await?;
    let secret = serde_json::to_string(&cred).unwrap_or_default();
    let key = s.key.clone();
    let label = if req.label.is_empty() {
        "subscription".to_string()
    } else {
        req.label
    };
    let id = s.mutate_config("keypool.changed", |cfg| {
        cfg.add_pool_key(
            &key,
            &plugin,
            &provider,
            NewPoolKey {
                label: &label,
                secret: &secret,
                weight: 1,
                priority: 0,
            },
        )
        .map_err(|e| GatewayError::Config(e.to_string()))
    })?;
    s.rebuild_keypools()?;
    s.emit(
        "keypool.changed",
        json!({"plugin": plugin, "pool": provider}),
    );
    Ok(Json(json!({"id": id})))
}

/// 单个供应商 `list-providers` 的超时预算。
const QUOTA_LIST_BUDGET: Duration = Duration::from_secs(10);
/// 单个供应商 `provider.quota` 的超时预算（单供应商隔离，避免慢上游拖垮整页）。
const QUOTA_CALL_BUDGET: Duration = Duration::from_secs(12);

#[derive(Debug, Clone, PartialEq, Eq)]
struct ProviderDescriptor {
    id: String,
    name: String,
    auth: Vec<String>,
    quota_supported: Option<bool>,
    quota_pool: Option<String>,
    protocols: Vec<String>,
    supports_custom_instances: Option<bool>,
    default_base_url: Option<String>,
    extra_pools: Vec<KeyPoolSpec>,
}

fn parse_extra_pools(raw: Option<&Value>) -> Vec<KeyPoolSpec> {
    let Some(arr) = raw.and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in arr {
        let Some(pool) = entry
            .get("pool")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        if out
            .iter()
            .any(|existing: &KeyPoolSpec| existing.pool == pool)
        {
            continue;
        }
        let label = entry
            .get("label")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(pool)
            .to_string();
        let description = entry
            .get("description")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let purpose = entry
            .get("purpose")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let optional = entry
            .get("optional")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let prefixes = entry
            .get("prefixes")
            .and_then(Value::as_array)
            .map(|vals| {
                vals.iter()
                    .filter_map(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let console_url = entry
            .get("console_url")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        out.push(KeyPoolSpec {
            pool: pool.to_string(),
            label,
            description,
            purpose,
            optional,
            prefixes,
            console_url,
        });
    }
    out
}

fn parse_provider_descriptors(raw: &Value) -> Vec<ProviderDescriptor> {
    let Some(arr) = raw.as_array() else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(|item| {
            let id = item
                .get("id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())?
                .to_string();
            let name = item
                .get("name")
                .or_else(|| item.get("label"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(&id)
                .to_string();
            let auth = item
                .get("auth")
                .and_then(Value::as_array)
                .map(|vals| {
                    vals.iter()
                        .filter_map(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            let quota_supported = item.get("quota_supported").and_then(Value::as_bool);
            let quota_pool = item
                .get("quota_pool")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let protocols = item
                .get("protocols")
                .and_then(Value::as_array)
                .map(|vals| {
                    vals.iter()
                        .filter_map(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            let supports_custom_instances = item
                .get("supports_custom_instances")
                .and_then(Value::as_bool);
            let default_base_url = item
                .get("default_base_url")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let extra_pools = parse_extra_pools(item.get("extra_pools"));
            Some(ProviderDescriptor {
                id,
                name,
                auth,
                quota_supported,
                quota_pool,
                protocols,
                supports_custom_instances,
                default_base_url,
                extra_pools,
            })
        })
        .collect()
}

fn looks_unconfigured_hint(msg: &str) -> bool {
    let lower = msg.to_ascii_lowercase();
    msg.contains("未配置")
        || msg.contains("尚未配置")
        || msg.contains("未登录")
        || msg.contains("尚未登录")
        || msg.contains("缺少")
        || lower.contains("not configured")
        || lower.contains("missing")
        || lower.contains("no key")
        || lower.contains("empty pool")
}

fn classify_quota_error(raw_code: Option<&str>, message: &str) -> ProviderQuotaStatus {
    match raw_code.map(str::trim) {
        Some("unsupported") => ProviderQuotaStatus::Unsupported,
        Some("invalid-input" | "needs-reauth" | "auth-expired" | "not-found" | "unconfigured") => {
            ProviderQuotaStatus::Unconfigured
        }
        Some("unauthorized") if looks_unconfigured_hint(message) => {
            ProviderQuotaStatus::Unconfigured
        }
        _ => ProviderQuotaStatus::Error,
    }
}

pub(crate) fn redact_quota_message(s: &Shared, raw: &str) -> String {
    super::pipeline::redact_observer_text(&s.keypools, &[], raw)
}

fn redact_quota_json(keypools: &HostKeyPools, value: &mut Value) {
    match value {
        Value::String(text) => {
            *text = super::pipeline::redact_observer_text(keypools, &[], text);
        }
        Value::Array(items) => {
            for item in items {
                redact_quota_json(keypools, item);
            }
        }
        Value::Object(map) => {
            for v in map.values_mut() {
                redact_quota_json(keypools, v);
            }
        }
        Value::Null | Value::Bool(_) | Value::Number(_) => {}
    }
}

fn is_valid_hinted_pool_name(candidate: &str, plugin_id: &str, provider_id: &str) -> bool {
    let trimmed = candidate.trim();
    if trimmed.is_empty() || trimmed.len() > 64 {
        return false;
    }
    if trimmed == plugin_id || trimmed == provider_id {
        return false;
    }
    let bytes = trimmed.as_bytes();
    if !bytes[0].is_ascii_alphanumeric() {
        return false;
    }
    if !bytes
        .iter()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    {
        return false;
    }
    // Reject API key prefixes (e.g. `sk-mgmt-`) or trailing separators.
    if trimmed.ends_with('-')
        || trimmed.ends_with('_')
        || trimmed.ends_with('.')
        || trimmed.to_ascii_lowercase().starts_with("sk-")
    {
        return false;
    }
    true
}

fn take_pool_ident(s: &str) -> &str {
    let end = s
        .bytes()
        .position(|b| !(b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.')))
        .unwrap_or(s.len());
    &s[..end]
}

/// Extract a dedicated management/quota KeyPool name mentioned in an `Unconfigured` quota error
/// message (e.g. `provider-zenmux/zenmux-management` or `` KeyPool `zenmux-management` ``).
/// Generic across all plugins without hardcoding any plugin IDs.
fn extract_hinted_quota_pool(plugin_id: &str, provider_id: &str, message: &str) -> Option<String> {
    if !plugin_id.is_empty() {
        let prefix = format!("{plugin_id}/");
        let mut search = message;
        while let Some(pos) = search.find(&prefix) {
            let after = &search[pos + prefix.len()..];
            let cand = take_pool_ident(after);
            if is_valid_hinted_pool_name(cand, plugin_id, provider_id) {
                return Some(cand.to_string());
            }
            search = after;
        }
    }

    const KEYWORDS: &[&str] = &["keypool", "key_pool", "pool", "凭据池", "密钥池"];
    const STOPWORDS: &[&str] = &[
        "is",
        "are",
        "was",
        "be",
        "empty",
        "missing",
        "not",
        "no",
        "for",
        "of",
        "in",
        "to",
        "with",
        "has",
        "have",
        "need",
        "needs",
        "required",
        "configured",
        "unconfigured",
        "key",
        "keys",
    ];
    let lower = message.to_ascii_lowercase();
    let plugin_prefix = format!("{plugin_id}/");
    for kw in KEYWORDS {
        let mut offset = 0;
        while let Some(rel) = lower[offset..].find(kw) {
            let start = offset + rel;
            let end = start + kw.len();
            offset = end;
            if kw.is_ascii() {
                let prev_ident = start > 0 && message.as_bytes()[start - 1].is_ascii_alphanumeric();
                let next_ident =
                    end < message.len() && message.as_bytes()[end].is_ascii_alphanumeric();
                if prev_ident || next_ident {
                    continue;
                }
            }
            let rest = message[end..].trim_start_matches(|c: char| {
                c.is_whitespace() || matches!(c, ':' | '：' | '=' | '(' | '（')
            });
            let delimited = rest
                .strip_prefix('`')
                .and_then(|s| s.split_once('`').map(|(inner, _)| inner))
                .or_else(|| {
                    rest.strip_prefix('"')
                        .and_then(|s| s.split_once('"').map(|(inner, _)| inner))
                })
                .or_else(|| {
                    rest.strip_prefix('\'')
                        .and_then(|s| s.split_once('\'').map(|(inner, _)| inner))
                })
                .or_else(|| {
                    rest.strip_prefix('「')
                        .and_then(|s| s.split_once('」').map(|(inner, _)| inner))
                });
            if let Some(inner) = delimited {
                let cand = inner.strip_prefix(&plugin_prefix).unwrap_or(inner).trim();
                if is_valid_hinted_pool_name(cand, plugin_id, provider_id)
                    && !STOPWORDS.contains(&cand.to_ascii_lowercase().as_str())
                {
                    return Some(cand.to_string());
                }
                continue;
            }
            let tok = if let Some(after_slash) = rest.strip_prefix(&plugin_prefix) {
                take_pool_ident(after_slash)
            } else {
                take_pool_ident(rest)
            };
            if is_valid_hinted_pool_name(tok, plugin_id, provider_id)
                && !STOPWORDS.contains(&tok.to_ascii_lowercase().as_str())
            {
                return Some(tok.to_string());
            }
        }
    }

    None
}

fn interpret_quota_value(
    keypools: &HostKeyPools,
    plugin_id: &str,
    desc: &ProviderDescriptor,
    value: Value,
    latency_ms: u64,
) -> ProviderQuotaEntry {
    if let Some(mut ok_val) = value.get("ok").cloned() {
        redact_quota_json(keypools, &mut ok_val);
        return match serde_json::from_value::<ProviderQuotaSnapshot>(ok_val.clone()) {
            Ok(mut snap) => {
                snap.raw = Some(ok_val);
                let label = snap
                    .label
                    .as_deref()
                    .map(str::trim)
                    .filter(|l| !l.is_empty())
                    .unwrap_or(&desc.name)
                    .to_string();
                ProviderQuotaEntry {
                    plugin_id: plugin_id.to_string(),
                    provider_id: desc.id.clone(),
                    label,
                    quota_pool: desc.quota_pool.clone(),
                    status: ProviderQuotaStatus::Ok,
                    quota: Some(snap),
                    message: None,
                    latency_ms,
                }
            }
            Err(e) => ProviderQuotaEntry {
                plugin_id: plugin_id.to_string(),
                provider_id: desc.id.clone(),
                label: desc.name.clone(),
                quota_pool: desc.quota_pool.clone(),
                status: ProviderQuotaStatus::Error,
                quota: None,
                message: Some(super::pipeline::redact_observer_text(
                    keypools,
                    &[],
                    &format!("配额响应格式不合法：{e}"),
                )),
                latency_ms,
            },
        };
    }
    if let Some(err_val) = value.get("err") {
        let raw_code = err_val.get("code").and_then(Value::as_str);
        let raw_msg = err_val
            .get("message")
            .and_then(Value::as_str)
            .filter(|m| !m.trim().is_empty())
            .unwrap_or("配额查询失败");
        let redacted = super::pipeline::redact_observer_text(keypools, &[], raw_msg);
        let status = classify_quota_error(raw_code, &redacted);
        let quota_pool = desc.quota_pool.clone().or_else(|| {
            matches!(status, ProviderQuotaStatus::Unconfigured)
                .then(|| extract_hinted_quota_pool(plugin_id, &desc.id, &redacted))
                .flatten()
        });
        return ProviderQuotaEntry {
            plugin_id: plugin_id.to_string(),
            provider_id: desc.id.clone(),
            label: desc.name.clone(),
            quota_pool,
            status,
            quota: None,
            message: Some(redacted),
            latency_ms,
        };
    }
    let msg = match unwrap_result(value) {
        Ok(_) => "配额响应缺少 ok 信封".to_string(),
        Err(e) => e.message,
    };
    ProviderQuotaEntry {
        plugin_id: plugin_id.to_string(),
        provider_id: desc.id.clone(),
        label: desc.name.clone(),
        quota_pool: desc.quota_pool.clone(),
        status: ProviderQuotaStatus::Error,
        quota: None,
        message: Some(super::pipeline::redact_observer_text(keypools, &[], &msg)),
        latency_ms,
    }
}

/// `GET /api/v1/providers`：轻量枚举全部已激活 `provider` 插件声明的供应商与能力提示（零上游网络请求）。
async fn list_providers(State(s): State<Arc<Shared>>) -> Json<Vec<ProviderCapabilityInfo>> {
    let mut provider_plugins: Vec<(String, String)> = s
        .plugin_infos()
        .into_iter()
        .filter(|info| {
            matches!(info.state, PluginState::Active { .. })
                && info.slots.iter().any(|sl| sl.slot == "provider")
        })
        .map(|info| (info.id, info.name))
        .collect();
    provider_plugins.sort_by(|a, b| a.0.cmp(&b.0));

    let futs = provider_plugins
        .into_iter()
        .map(|(plugin_id, plugin_name)| {
            let s = Arc::clone(&s);
            async move {
                let Ok(plugin) = s.loader.plugin(&plugin_id).await else {
                    return Vec::new();
                };
                let Ok(out) = plugin
                    .call(
                        &CallContext::host().with_budget(QUOTA_LIST_BUDGET),
                        "provider",
                        "list-providers",
                        b"{}".to_vec(),
                    )
                    .await
                else {
                    return Vec::new();
                };
                let Ok(raw) = unwrap_result(out.value.unwrap_or(Value::Null)) else {
                    return Vec::new();
                };
                parse_provider_descriptors(&raw)
                    .into_iter()
                    .map(|desc| ProviderCapabilityInfo {
                        supports_custom_instances: desc
                            .supports_custom_instances
                            .unwrap_or(plugin_id == "provider-std"),
                        plugin_id: plugin_id.clone(),
                        plugin_name: plugin_name.clone(),
                        provider_id: desc.id,
                        name: desc.name,
                        auth: desc.auth,
                        quota_supported: desc.quota_supported,
                        quota_pool: desc.quota_pool,
                        protocols: desc.protocols,
                        default_base_url: desc.default_base_url,
                        extra_pools: desc.extra_pools,
                    })
                    .collect::<Vec<_>>()
            }
        });

    let mut out: Vec<ProviderCapabilityInfo> = futures_util::future::join_all(futs)
        .await
        .into_iter()
        .flatten()
        .collect();
    out.sort_by(|a, b| {
        a.plugin_id
            .cmp(&b.plugin_id)
            .then_with(|| a.provider_id.cmp(&b.provider_id))
    });
    Json(out)
}

#[derive(Debug, Deserialize, Default)]
struct ProvidersQuotaQuery {
    /// 仅返回已配置对应 KeyPool 且支持配额查询的供应商条目（桌面端自适应隐藏未绑定区域/供应商）。
    #[serde(default)]
    configured_only: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum ConfiguredQuotaAction {
    /// Dedicated or primary quota pool has keys; invoke `provider.quota`.
    Query,
    /// Primary inference pool has keys, while dedicated management/quota pool is missing;
    /// emit an actionable `Unconfigured` entry pointing directly to the missing pool.
    PromptDedicatedPool(String),
    /// Provider has no keys configured at all; skip in `configured_only` mode.
    Skip,
}

fn plan_configured_quota_check(
    cfg: &GatewayConfig,
    plugin_id: &str,
    desc: &ProviderDescriptor,
) -> ConfiguredQuotaAction {
    let dedicated_pool = desc
        .quota_pool
        .as_deref()
        .map(str::trim)
        .filter(|qp| !qp.is_empty() && *qp != desc.id);
    if let Some(qp) = dedicated_pool {
        if cfg.has_pool_keys(plugin_id, qp) {
            ConfiguredQuotaAction::Query
        } else if cfg.has_pool_keys(plugin_id, &desc.id) {
            ConfiguredQuotaAction::PromptDedicatedPool(qp.to_string())
        } else {
            ConfiguredQuotaAction::Skip
        }
    } else if cfg.has_pool_keys(plugin_id, &desc.id) {
        ConfiguredQuotaAction::Query
    } else {
        ConfiguredQuotaAction::Skip
    }
}

#[cfg(test)]
fn provider_quota_pool_configured(
    cfg: &GatewayConfig,
    plugin_id: &str,
    desc: &ProviderDescriptor,
) -> bool {
    matches!(
        plan_configured_quota_check(cfg, plugin_id, desc),
        ConfiguredQuotaAction::Query
    )
}

fn retain_configured_quota_entry(cfg: &GatewayConfig, entry: &ProviderQuotaEntry) -> bool {
    match entry.status {
        ProviderQuotaStatus::Unsupported => false,
        ProviderQuotaStatus::Unconfigured => {
            if cfg.has_pool_keys(&entry.plugin_id, &entry.provider_id) {
                return true;
            }
            let has_distinct_quota_pool = entry
                .quota_pool
                .as_deref()
                .map(str::trim)
                .is_some_and(|qp| !qp.is_empty() && qp != entry.provider_id);
            if has_distinct_quota_pool {
                return cfg
                    .keypools
                    .get(&entry.plugin_id)
                    .is_some_and(|pools| pools.values().any(|p| !p.keys.is_empty()));
            }
            false
        }
        _ => true,
    }
}

/// `GET /api/v1/providers/quota`：按需并发查询全部已激活 `provider` 插件的配额与余额（03-plugin-abi.md §3.3）。
///
/// 单个插件或 provider 的超时、未配置、不支持或报错均局部隔离，绝不拖垮其它条目，且全部提示文本经宿主强制脱敏。
/// 传入 `?configured_only=true` 时，自动跳过未配置 KeyPool 的供应商与不支持配额的供应商（例如仅绑定 `minimax-cn` 时隐藏 `minimax-global`）。
async fn providers_quota(
    State(s): State<Arc<Shared>>,
    Query(query): Query<ProvidersQuotaQuery>,
) -> Json<ProviderQuotaResponse> {
    let cfg = s.config();
    let configured_only = query.configured_only;
    let mut provider_plugins: Vec<(String, String)> = s
        .plugin_infos()
        .into_iter()
        .filter(|info| {
            matches!(info.state, PluginState::Active { .. })
                && info.slots.iter().any(|sl| sl.slot == "provider")
        })
        .map(|info| (info.id, info.name))
        .collect();
    provider_plugins.sort_by(|a, b| a.0.cmp(&b.0));

    // 1. 并发枚举各活跃 provider 插件导出的 provider 列表
    let list_futs = provider_plugins
        .into_iter()
        .map(|(plugin_id, plugin_name)| {
            let s = Arc::clone(&s);
            async move {
                let t0 = Instant::now();
                let plugin = match s.loader.plugin(&plugin_id).await {
                    Ok(p) => p,
                    Err(e) => {
                        return Err(ProviderQuotaEntry {
                            plugin_id: plugin_id.clone(),
                            provider_id: plugin_id,
                            label: plugin_name,
                            quota_pool: None,
                            status: ProviderQuotaStatus::Error,
                            quota: None,
                            message: Some(redact_quota_message(&s, &format!("加载插件失败：{e}"))),
                            latency_ms: t0.elapsed().as_millis() as u64,
                        });
                    }
                };
                let out = match plugin
                    .call(
                        &CallContext::host().with_budget(QUOTA_LIST_BUDGET),
                        "provider",
                        "list-providers",
                        b"{}".to_vec(),
                    )
                    .await
                {
                    Ok(o) => o,
                    Err(e) => {
                        return Err(ProviderQuotaEntry {
                            plugin_id: plugin_id.clone(),
                            provider_id: plugin_id,
                            label: plugin_name,
                            quota_pool: None,
                            status: ProviderQuotaStatus::Error,
                            quota: None,
                            message: Some(redact_quota_message(
                                &s,
                                &format!("读取 provider 列表失败：{e}"),
                            )),
                            latency_ms: t0.elapsed().as_millis() as u64,
                        });
                    }
                };
                let raw = match unwrap_result(out.value.unwrap_or(Value::Null)) {
                    Ok(v) => v,
                    Err(e) => {
                        return Err(ProviderQuotaEntry {
                            plugin_id: plugin_id.clone(),
                            provider_id: plugin_id,
                            label: plugin_name,
                            quota_pool: None,
                            status: ProviderQuotaStatus::Error,
                            quota: None,
                            message: Some(redact_quota_message(&s, &e.message)),
                            latency_ms: t0.elapsed().as_millis() as u64,
                        });
                    }
                };
                Ok((plugin_id, plugin, parse_provider_descriptors(&raw)))
            }
        });

    let mut entries = Vec::new();
    let mut quota_tasks = Vec::new();
    for item in futures_util::future::join_all(list_futs).await {
        match item {
            Err(err_entry) => {
                let plugin_has_any_key = cfg
                    .keypools
                    .get(&err_entry.plugin_id)
                    .is_some_and(|pools| pools.values().any(|p| !p.keys.is_empty()));
                if !configured_only || plugin_has_any_key {
                    entries.push(err_entry);
                }
            }
            Ok((plugin_id, plugin, descriptors)) => {
                for desc in descriptors {
                    if desc.quota_supported == Some(false) {
                        if !configured_only {
                            entries.push(ProviderQuotaEntry {
                                plugin_id: plugin_id.clone(),
                                provider_id: desc.id,
                                label: desc.name,
                                quota_pool: desc.quota_pool,
                                status: ProviderQuotaStatus::Unsupported,
                                quota: None,
                                message: Some("该供应商不支持配额查询".into()),
                                latency_ms: 0,
                            });
                        }
                        continue;
                    }
                    if configured_only {
                        match plan_configured_quota_check(&cfg, &plugin_id, &desc) {
                            ConfiguredQuotaAction::Query => {}
                            ConfiguredQuotaAction::PromptDedicatedPool(qp) => {
                                entries.push(ProviderQuotaEntry {
                                    plugin_id: plugin_id.clone(),
                                    provider_id: desc.id,
                                    label: desc.name,
                                    quota_pool: Some(qp),
                                    status: ProviderQuotaStatus::Unconfigured,
                                    quota: None,
                                    message: Some(
                                        "尚未填写独立管理/配额密钥，补充后即可查看剩余套餐与账户余额。"
                                            .into(),
                                    ),
                                    latency_ms: 0,
                                });
                                continue;
                            }
                            ConfiguredQuotaAction::Skip => continue,
                        }
                    }
                    let s = Arc::clone(&s);
                    let plugin_id = plugin_id.clone();
                    let plugin = Arc::clone(&plugin);
                    quota_tasks.push(async move {
                        let pool = desc.quota_pool.clone().unwrap_or_else(|| desc.id.clone());
                        let args = serde_json::to_vec(&json!({
                            "provider-id": desc.id,
                            "cred": {"pool": pool},
                        }))
                        .unwrap_or_default();
                        let t0 = Instant::now();
                        match plugin
                            .call(
                                &CallContext::host().with_budget(QUOTA_CALL_BUDGET),
                                "provider",
                                "quota",
                                args,
                            )
                            .await
                        {
                            Ok(out) => interpret_quota_value(
                                &s.keypools,
                                &plugin_id,
                                &desc,
                                out.value.unwrap_or(Value::Null),
                                t0.elapsed().as_millis() as u64,
                            ),
                            Err(e) => ProviderQuotaEntry {
                                plugin_id,
                                provider_id: desc.id,
                                label: desc.name,
                                quota_pool: desc.quota_pool,
                                status: ProviderQuotaStatus::Error,
                                quota: None,
                                message: Some(redact_quota_message(&s, &e.to_string())),
                                latency_ms: t0.elapsed().as_millis() as u64,
                            },
                        }
                    });
                }
            }
        }
    }

    // 2. 并发拉取每个 provider 的配额快照（单条目超时与错误隔离）
    entries.extend(futures_util::future::join_all(quota_tasks).await);
    if configured_only {
        entries.retain(|e| retain_configured_quota_entry(&cfg, e));
    }
    entries.sort_by(|a, b| {
        a.plugin_id
            .cmp(&b.plugin_id)
            .then_with(|| a.provider_id.cmp(&b.provider_id))
    });

    Json(ProviderQuotaResponse {
        fetched_at: now_secs(),
        entries,
    })
}

async fn shutdown(State(s): State<Arc<Shared>>) -> Json<Value> {
    s.request_shutdown();
    Json(json!({"ok": true}))
}

/// 最近的插件与网关日志（已打码，含重启 JSONL 回填，11 规范 §3.3），供「用量与日志」页。
async fn logs(State(s): State<Arc<Shared>>) -> Json<Vec<zenpie_api::LogEntry>> {
    let entries: Vec<zenpie_api::LogEntry> = s.logs.recent().into_iter().rev().take(500).collect();
    Json(entries)
}

/// `GET /api/v1/logs/files`：列出 `~/.zenpie/logs/` 下的持久化诊断与审计日志文件。
async fn list_log_files(State(s): State<Arc<Shared>>) -> Json<Vec<LogFileInfo>> {
    let files = zenpie_x::logging::list_log_files(&s.dirs.logs)
        .into_iter()
        .map(|f| LogFileInfo {
            name: f.name,
            path: f.path.display().to_string(),
            size_bytes: f.size_bytes,
            modified_at: f.modified_at,
        })
        .collect();
    Json(files)
}

#[derive(Debug, Deserialize)]
struct LogTailQuery {
    file: String,
    #[serde(default)]
    lines: Option<usize>,
}

/// `GET /api/v1/logs/tail?file=<name>&lines=<N>`：严格目录禁闭校验下读取单个日志文件尾部内容。
async fn tail_log_file(
    State(s): State<Arc<Shared>>,
    Query(q): Query<LogTailQuery>,
) -> AdminResult<LogTailResponse> {
    let file = q.file.trim();
    if file.is_empty() {
        return Err(AdminError::new(
            StatusCode::BAD_REQUEST,
            "invalid_input",
            "缺少 file 查询参数",
        ));
    }
    let max_lines = q.lines.unwrap_or(200).min(5000);
    let raw = zenpie_x::logging::read_log_tail(&s.dirs.logs, std::path::Path::new(file), max_lines)
        .map_err(|e| match e.kind() {
            std::io::ErrorKind::PermissionDenied => {
                AdminError::new(StatusCode::FORBIDDEN, "forbidden", e.to_string())
            }
            std::io::ErrorKind::NotFound => {
                AdminError::new(StatusCode::NOT_FOUND, "not_found", e.to_string())
            }
            _ => AdminError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal",
                format!("读取日志文件失败：{e}"),
            ),
        })?;
    let content = super::pipeline::redact_observer_text(&s.keypools, &[], &raw);
    let lines = if content.is_empty() {
        0
    } else {
        content.lines().count()
    };
    Ok(Json(LogTailResponse {
        name: file.to_string(),
        lines,
        content,
    }))
}

fn proxy_mode_to_str(mode: zenpie_x::proxy::ProxyMode) -> &'static str {
    match mode {
        zenpie_x::proxy::ProxyMode::System => "system",
        zenpie_x::proxy::ProxyMode::Custom => "custom",
        zenpie_x::proxy::ProxyMode::Direct => "direct",
    }
}

fn parse_proxy_mode(raw: &str) -> Result<zenpie_x::proxy::ProxyMode, AdminError> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "" | "system" => Ok(zenpie_x::proxy::ProxyMode::System),
        "custom" => Ok(zenpie_x::proxy::ProxyMode::Custom),
        "direct" => Ok(zenpie_x::proxy::ProxyMode::Direct),
        other => Err(AdminError::new(
            StatusCode::BAD_REQUEST,
            "invalid_input",
            format!("无效的代理模式 `{other}`，仅支持 system / custom / direct"),
        )),
    }
}

fn network_config_to_dto(
    cfg: &zenpie_x::proxy::NetworkConfig,
    fallback_proxy: Option<&str>,
) -> NetworkConfigDto {
    let norm = cfg.normalized();
    let resolved = zenpie_x::proxy::resolve_proxy(&norm, fallback_proxy);
    NetworkConfigDto {
        mode: proxy_mode_to_str(norm.mode).to_string(),
        http_proxy: norm.http_proxy,
        https_proxy: norm.https_proxy,
        all_proxy: norm.all_proxy,
        no_proxy: norm.no_proxy,
        effective_source: Some(resolved.source.clone()),
        effective_proxy: resolved.summary_redacted(),
    }
}

fn network_config_from_dto(
    dto: &NetworkConfigDto,
) -> Result<zenpie_x::proxy::NetworkConfig, AdminError> {
    let mode = parse_proxy_mode(&dto.mode)?;
    let cfg = zenpie_x::proxy::NetworkConfig {
        mode,
        http_proxy: dto.http_proxy.clone(),
        https_proxy: dto.https_proxy.clone(),
        all_proxy: dto.all_proxy.clone(),
        no_proxy: dto.no_proxy.clone(),
    }
    .normalized();
    cfg.validate()
        .map_err(|e| AdminError::new(StatusCode::BAD_REQUEST, "invalid_input", e.to_string()))?;
    Ok(cfg)
}

/// `GET /api/v1/network`：读取 `~/.zenpie/config/network.toml` 及当前脱敏生效代理摘要。
async fn get_network(State(s): State<Arc<Shared>>) -> AdminResult<NetworkConfigDto> {
    let cfg = zenpie_x::proxy::load_network_config(&s.dirs)
        .map_err(|e| GatewayError::Config(format!("读取 network.toml 失败：{e}")))?;
    let fallback = s.config().net.proxy;
    Ok(Json(network_config_to_dto(&cfg, fallback.as_deref())))
}

/// `PUT /api/v1/network`：原子保存 `~/.zenpie/config/network.toml` 并无锁热替换网关与插件出站 HTTP 客户端。
async fn put_network(
    State(s): State<Arc<Shared>>,
    Json(req): Json<NetworkConfigDto>,
) -> AdminResult<NetworkConfigDto> {
    let net_cfg = network_config_from_dto(&req)?;
    let saved = s.apply_network_config(&net_cfg)?;
    let fallback = s.config().net.proxy;
    Ok(Json(network_config_to_dto(&saved, fallback.as_deref())))
}

/// `POST /api/v1/network/test`：使用指定或当前代理配置探测目标 URL 连通性。
async fn test_network(
    State(s): State<Arc<Shared>>,
    req: Option<Json<NetworkTestRequest>>,
) -> AdminResult<NetworkTestResultDto> {
    let req = req.map(|Json(r)| r).unwrap_or_default();
    let net_cfg = match &req.config {
        Some(dto) => network_config_from_dto(dto)?,
        None => zenpie_x::proxy::load_network_config(&s.dirs)
            .map_err(|e| GatewayError::Config(format!("读取 network.toml 失败：{e}")))?,
    };
    let test_url = req
        .test_url
        .as_deref()
        .map(str::trim)
        .filter(|u| !u.is_empty())
        .unwrap_or("https://api.github.com");
    if !(test_url.starts_with("http://") || test_url.starts_with("https://")) {
        return Err(AdminError::new(
            StatusCode::BAD_REQUEST,
            "invalid_input",
            "测试地址必须以 http:// 或 https:// 开头",
        ));
    }
    let res = zenpie_x::proxy::test_proxy_connectivity(&net_cfg, test_url)
        .await
        .map_err(|msg| AdminError::new(StatusCode::BAD_GATEWAY, "proxy_test_failed", msg))?;
    Ok(Json(NetworkTestResultDto {
        test_url: res.test_url,
        status: res.status,
        latency_ms: res.latency_ms,
        mode: proxy_mode_to_str(res.mode).to_string(),
        source: res.source,
        effective_proxy: res.effective_proxy,
    }))
}

fn model_policy_to_dto(policy: &ModelPolicyConfig) -> ModelPolicyDto {
    ModelPolicyDto {
        global_max_context_tokens: policy.global_max_context_tokens,
        per_agent_max_context_tokens: policy.per_agent_max_context_tokens.clone(),
        per_agent_reasoning_effort: policy.per_agent_reasoning_effort.clone(),
    }
}

/// `GET /api/v1/models/policy`：读取全局与按 Agent 的上下文上限及默认思考强度策略。
async fn get_model_policy(State(s): State<Arc<Shared>>) -> Json<ModelPolicyDto> {
    Json(model_policy_to_dto(&s.config().model_policy))
}

/// `PUT /api/v1/models/policy`：更新全局与按 Agent 的上下文上限及默认思考强度策略。
async fn put_model_policy(
    State(s): State<Arc<Shared>>,
    Json(req): Json<ModelPolicyDto>,
) -> AdminResult<ModelPolicyDto> {
    let next = ModelPolicyConfig {
        global_max_context_tokens: req.global_max_context_tokens,
        per_agent_max_context_tokens: req.per_agent_max_context_tokens,
        per_agent_reasoning_effort: req.per_agent_reasoning_effort,
    }
    .normalized();
    for (agent, effort) in &next.per_agent_reasoning_effort {
        if !super::provider_models::is_canonical_effort(effort) {
            return Err(AdminError::new(
                StatusCode::BAD_REQUEST,
                "invalid_input",
                format!(
                    "Agent `{agent}` 的思考强度 `{effort}` 不合法，仅支持 {}",
                    super::provider_models::EFFORT_ORDER.join(" / ")
                ),
            ));
        }
    }
    let out = model_policy_to_dto(&next);
    s.mutate_config("models.policy_updated", |cfg| {
        cfg.model_policy = next;
        Ok(())
    })?;
    s.emit("models.policy_updated", json!({"source": "admin"}));
    Ok(Json(out))
}

/// `GET /api/v1/storage`：统计 `~/.zenpie/` 目录与各类空间占用（11 规范 §5.3）。
async fn storage_stats(State(s): State<Arc<Shared>>) -> Json<zenpie_api::StorageStats> {
    let u = zenpie_x::storage_usage(&s.dirs);
    Json(zenpie_api::StorageStats {
        home_dir: u.home_dir.display().to_string(),
        source_bytes: u.source_bytes,
        cache_bytes: u.cache_bytes,
        logs_bytes: u.logs_bytes,
        state_bytes: u.state_bytes,
    })
}

/// `POST /api/v1/storage/clear-cache`：仅清空 `cache/` 可重建文件，保留 `config/`、`data/`、`state/`（11 规范 §5.3）。
async fn clear_cache(State(s): State<Arc<Shared>>) -> AdminResult<zenpie_api::ClearCacheResult> {
    let freed_bytes = zenpie_x::clear_cache(&s.dirs)
        .map_err(|e| GatewayError::Config(format!("清理缓存失败：{e}")))?;
    s.emit("storage.changed", json!({"freed_bytes": freed_bytes}));
    Ok(Json(zenpie_api::ClearCacheResult { freed_bytes }))
}

#[derive(Deserialize)]
struct RequestsQuery {
    #[serde(default)]
    request_id: Option<String>,
    #[serde(default)]
    limit: Option<usize>,
}

/// `GET /api/v1/requests?request_id=&limit=`：本节点的请求追踪记录（最新在前，08 规范 §6.2）。
async fn requests(
    State(s): State<Arc<Shared>>,
    Query(q): Query<RequestsQuery>,
) -> Json<Vec<RequestTrace>> {
    let rid = q.request_id.as_deref().filter(|r| !r.is_empty());
    Json(s.traces.query(rid, q.limit.unwrap_or(100)))
}

/// `GET /api/v1/router/status`：只读查询独占路由插件的动态决策延迟窗口、熔断状态与亲和统计。
pub(crate) async fn router_status(State(s): State<Arc<Shared>>) -> Json<RouterStatus> {
    let Some(active) = s.bus.active(Slot::Router) else {
        return Json(RouterStatus::default());
    };
    let plugin_id = Some(active.plugin_id);
    let payload = serde_json::to_vec(&json!({
        "route-ctx": {
            "op": "status",
            "now_ms": s.now_ms(),
        }
    }))
    .unwrap_or_default();
    let out = s
        .bus
        .invoke(
            &CallContext::host().with_budget(Duration::from_secs(5)),
            Slot::Router,
            "select-candidates",
            &payload,
        )
        .await;
    if let Ok(bytes) = out
        && let Ok(val @ Value::Object(_)) = serde_json::from_slice::<Value>(&bytes)
        && let Ok(mut parsed) = serde_json::from_value::<RouterStatus>(val)
    {
        parsed.plugin_id = plugin_id;
        return Json(parsed);
    }
    Json(RouterStatus {
        plugin_id,
        ..RouterStatus::default()
    })
}

fn profile_view(p: &ZoneProfileRecord) -> ZoneProfile {
    ZoneProfile {
        id: p.id.clone(),
        label: p.label.clone(),
        allowed_zones: p
            .allowed_zones
            .iter()
            .map(|z| NetworkZone::parse_lossy(z))
            .collect(),
        allowed_envs: p.allowed_envs.clone(),
    }
}

fn profile_record(p: ZoneProfile) -> ZoneProfileRecord {
    let mut zones: Vec<String> = p
        .allowed_zones
        .iter()
        .map(|z| z.as_str().to_string())
        .collect();
    zones.dedup();
    ZoneProfileRecord {
        label: if p.label.trim().is_empty() {
            p.id.clone()
        } else {
            p.label.trim().to_string()
        },
        id: p.id,
        allowed_zones: zones,
        allowed_envs: p
            .allowed_envs
            .into_iter()
            .map(|e| e.trim().to_string())
            .filter(|e| !e.is_empty())
            .collect(),
    }
}

async fn list_zone_profiles(State(s): State<Arc<Shared>>) -> Json<Vec<ZoneProfile>> {
    Json(s.config().zone_profiles.iter().map(profile_view).collect())
}

async fn add_zone_profile(
    State(s): State<Arc<Shared>>,
    Json(req): Json<ZoneProfile>,
) -> AdminResult<ZoneProfile> {
    if !super::federation::valid_peer_id(&req.id) {
        return Err(GatewayError::Invalid(
            "安全域 Profile id 只能包含小写字母、数字、- 与 _（且不能为 local）".into(),
        )
        .into());
    }
    let record = profile_record(req);
    let view = profile_view(&record);
    s.mutate_config("zone_profile.added", |cfg| {
        if cfg.zone_profiles.iter().any(|p| p.id == record.id) {
            return Err(GatewayError::Invalid(format!(
                "安全域 Profile {} 已存在",
                record.id
            )));
        }
        cfg.zone_profiles.push(record);
        Ok(())
    })?;
    Ok(Json(view))
}

async fn update_zone_profile(
    State(s): State<Arc<Shared>>,
    Path(id): Path<String>,
    Json(mut req): Json<ZoneProfile>,
) -> AdminResult<ZoneProfile> {
    req.id = id.clone();
    let record = profile_record(req);
    let view = profile_view(&record);
    s.mutate_config("zone_profile.updated", |cfg| {
        let Some(slot) = cfg.zone_profiles.iter_mut().find(|p| p.id == id) else {
            return Err(GatewayError::NotFound(format!("安全域 Profile {id}")));
        };
        *slot = record;
        Ok(())
    })?;
    Ok(Json(view))
}

async fn remove_zone_profile(
    State(s): State<Arc<Shared>>,
    Path(id): Path<String>,
) -> AdminResult<Value> {
    s.mutate_config("zone_profile.removed", |cfg| {
        let bound: Vec<&str> = cfg
            .api_keys
            .iter()
            .filter(|k| k.profile.as_deref() == Some(id.as_str()))
            .map(|k| k.label.as_str())
            .collect();
        if !bound.is_empty() {
            return Err(GatewayError::Invalid(format!(
                "安全域 Profile {id} 仍被 {} 把 API Key 绑定（{}），请先改绑或删除这些 Key",
                bound.len(),
                bound.join("、")
            )));
        }
        let before = cfg.zone_profiles.len();
        cfg.zone_profiles.retain(|p| p.id != id);
        if cfg.zone_profiles.len() == before {
            return Err(GatewayError::NotFound(format!("安全域 Profile {id}")));
        }
        Ok(())
    })?;
    Ok(Json(json!({"ok": true})))
}

async fn get_grants(State(s): State<Arc<Shared>>, Path(id): Path<String>) -> Json<Vec<String>> {
    Json(
        s.config()
            .granted_hosts
            .get(&id)
            .cloned()
            .unwrap_or_default(),
    )
}

#[derive(Deserialize)]
struct GrantsReq {
    hosts: Vec<String>,
}

/// 用户为插件授权额外主机（原生界面添加自建服务时调用）。主机名格式与清单白名单相同。
async fn put_grants(
    State(s): State<Arc<Shared>>,
    Path(id): Path<String>,
    Json(req): Json<GrantsReq>,
) -> AdminResult<Value> {
    let mut hosts: Vec<String> = req
        .hosts
        .iter()
        .map(|h| h.trim().to_ascii_lowercase())
        .collect();
    if let Some(bad) = hosts.iter().find(|h| !zenpie_host::valid_allow_host(h)) {
        return Err(AdminError::new(
            StatusCode::BAD_REQUEST,
            "invalid_input",
            format!("主机名 {bad} 不合法：只写主机名，不带 scheme、端口或路径"),
        ));
    }
    hosts.sort();
    hosts.dedup();
    s.mutate_config("plugin.granted_hosts", |cfg| {
        if hosts.is_empty() {
            cfg.granted_hosts.remove(&id);
        } else {
            cfg.granted_hosts.insert(id.clone(), hosts.clone());
        }
        Ok(())
    })?;
    Ok(Json(json!({"ok": true, "hosts": hosts})))
}

async fn get_protocol(State(s): State<Arc<Shared>>) -> Json<ProtocolStatus> {
    Json(s.protocol.status(&s).await)
}

async fn put_protocol(
    State(s): State<Arc<Shared>>,
    Json(req): Json<ProtocolConfig>,
) -> AdminResult<ProtocolStatus> {
    let record = super::protocol::config_from_api(&req);
    record
        .validate()
        .map_err(|msg| AdminError::new(StatusCode::BAD_REQUEST, "invalid_input", msg))?;
    s.mutate_config("protocol.updated", |cfg| {
        cfg.protocol = record;
        Ok(())
    })?;
    s.emit("protocol.updated", json!({"source": "admin"}));
    Ok(Json(s.protocol.status(&s).await))
}

fn router_to_dto(cfg: &RouterConfig) -> RouterConfigDto {
    RouterConfigDto {
        routes: cfg
            .routes
            .iter()
            .map(|r| RouterRouteDto {
                name: r.name.clone(),
                strategy: r.strategy.clone(),
                allow_cross_zone_fallback: r.allow_cross_zone_fallback,
                allow_protocol_translation: r.allow_protocol_translation,
                auto_discovered: r.auto_discovered,
                decision: r.decision.clone(),
                candidates: r
                    .candidates
                    .iter()
                    .map(|c| RouterCandidateDto {
                        id: c.id.clone(),
                        description: c.description.clone(),
                        supports_images: c.supports_images,
                        target: c.target.clone(),
                        plugin: c.plugin.clone(),
                        provider: c.provider.clone(),
                        pool: c.pool.clone(),
                        peer_id: c.peer_id.clone(),
                        model: c.model.clone(),
                        protocol: c.protocol.clone(),
                        protocols: c.protocols.clone(),
                        allow_cross_zone_fallback: c.allow_cross_zone_fallback,
                        allow_protocol_translation: c.allow_protocol_translation,
                    })
                    .collect(),
            })
            .collect(),
        aliases: cfg.aliases.clone(),
        default_route: cfg.default_route.clone(),
    }
}

fn router_from_dto(dto: RouterConfigDto) -> RouterConfig {
    RouterConfig {
        routes: dto
            .routes
            .into_iter()
            .map(|r| RouteGroupConfig {
                name: r.name,
                strategy: r.strategy,
                allow_cross_zone_fallback: r.allow_cross_zone_fallback,
                allow_protocol_translation: r.allow_protocol_translation,
                auto_discovered: r.auto_discovered,
                decision: r.decision,
                candidates: r
                    .candidates
                    .into_iter()
                    .map(|c| RouteCandidateConfig {
                        id: c.id,
                        description: c.description,
                        supports_images: c.supports_images,
                        target: c.target,
                        plugin: c.plugin,
                        provider: c.provider,
                        pool: c.pool,
                        peer_id: c.peer_id,
                        model: c.model,
                        protocol: c.protocol,
                        protocols: c.protocols,
                        allow_cross_zone_fallback: c.allow_cross_zone_fallback,
                        allow_protocol_translation: c.allow_protocol_translation,
                    })
                    .collect(),
            })
            .collect(),
        aliases: dto.aliases,
        default_route: dto.default_route,
    }
}

async fn get_router(State(s): State<Arc<Shared>>) -> Json<RouterConfigDto> {
    let cfg = s.config();
    let effective = if !cfg.router.is_empty() {
        cfg.router
    } else {
        RouterConfig::from_legacy_value(&cfg.settings("router-core", "default"))
    };
    Json(router_to_dto(&effective))
}

async fn put_router(
    State(s): State<Arc<Shared>>,
    Json(req): Json<RouterConfigDto>,
) -> AdminResult<Value> {
    let router_cfg = router_from_dto(req);
    s.mutate_config("router.updated", |cfg| {
        cfg.router = router_cfg;
        cfg.sync_router_legacy_mirror();
        Ok(())
    })?;
    s.emit("router.changed", json!({"source": "admin"}));
    s.emit(
        "plugin.settings_changed",
        json!({"id": "router-core", "module": "default"}),
    );
    Ok(Json(json!({"ok": true, "revision": s.revision()})))
}

fn search_to_dto(cfg: &zenpie_core::config::SearchHubConfig) -> SearchConfigDto {
    SearchConfigDto {
        sources: cfg
            .sources
            .iter()
            .map(|src| SearchSourceDto {
                id: src.id.clone(),
                kind: src.kind.clone(),
                base_url: src.base_url.clone(),
                pool: src.pool.clone(),
                enabled: src.enabled,
            })
            .collect(),
    }
}

fn search_from_dto(dto: SearchConfigDto) -> Vec<SearchSourceRecord> {
    let mut seen_ids = std::collections::BTreeSet::new();
    dto.sources
        .into_iter()
        .filter_map(|src| {
            let id = src.id.trim().to_string();
            if id.is_empty() || !seen_ids.insert(id.to_ascii_lowercase()) {
                return None;
            }
            let kind = if src.kind.trim().is_empty() {
                id.to_ascii_lowercase()
            } else {
                src.kind.trim().to_ascii_lowercase()
            };
            Some(SearchSourceRecord {
                id,
                kind,
                base_url: src
                    .base_url
                    .map(|u| u.trim().to_string())
                    .filter(|u| !u.is_empty()),
                pool: src
                    .pool
                    .map(|p| p.trim().to_string())
                    .filter(|p| !p.is_empty()),
                enabled: src.enabled,
            })
        })
        .collect()
}

fn assignments_from_config(cfg: &GatewayConfig) -> Vec<Assignment> {
    let view = cfg.mcp_hub_settings_view();
    zenpie_decl::assignments_of(&view)
}

fn assignments_to_records(assignments: Vec<Assignment>) -> Vec<McpAssignmentRecord> {
    assignments
        .into_iter()
        .filter_map(|a| {
            let val = serde_json::to_value(a).ok()?;
            serde_json::from_value::<McpAssignmentRecord>(val).ok()
        })
        .collect()
}

async fn get_mcp_config(State(s): State<Arc<Shared>>) -> AdminResult<McpConfigDto> {
    let cfg = s.config();
    let servers = super::mcp_servers::list_servers_for(&s, &cfg)?;
    let assignments = assignments_from_config(&cfg);
    let search = search_to_dto(&cfg.search);
    Ok(Json(McpConfigDto {
        enabled: cfg.mcp.enabled,
        servers,
        assignments,
        search,
    }))
}

async fn put_mcp_config(
    State(s): State<Arc<Shared>>,
    Json(req): Json<UpdateMcpConfigRequest>,
) -> AdminResult<Value> {
    // When turning MCP Hub off, also deactivate any active external `Slot::Mcp` plugin so
    // `Status.mcp_enabled` (`bus.active(Slot::Mcp).is_some() || cfg.mcp.enabled`) flips cleanly.
    let external_mcp_ids: Vec<String> = if req.enabled == Some(false) {
        super::lock(&s.plugins)
            .iter()
            .filter_map(|(id, rec)| {
                let is_mcp = rec.candidate.as_ref().is_some_and(|c| {
                    c.manifest
                        .modules
                        .iter()
                        .any(|m| m.slot == zenpie_host::Slot::Mcp)
                });
                is_mcp.then(|| id.clone())
            })
            .collect()
    } else {
        Vec::new()
    };
    let mut deactivated_external = false;
    s.mutate_config("mcp.config_updated", |cfg| {
        if let Some(enabled) = req.enabled {
            cfg.mcp.enabled = enabled;
            if !enabled && !external_mcp_ids.is_empty() {
                let before = cfg.active_plugins.len();
                cfg.active_plugins
                    .retain(|id| !external_mcp_ids.iter().any(|ext| ext == id));
                deactivated_external = cfg.active_plugins.len() != before;
            }
        }
        if let Some(assignments) = req.assignments {
            cfg.mcp.assignments = assignments_to_records(assignments);
        }
        if let Some(search) = req.search {
            cfg.search.sources = search_from_dto(search);
        }
        cfg.sync_mcp_legacy_mirror();
        Ok(())
    })?;
    if deactivated_external
        || (req.enabled == Some(false) && s.bus.active(zenpie_host::Slot::Mcp).is_some())
    {
        s.refresh_plugins().await?;
    }
    s.emit("mcp.changed", json!({"source": "admin"}));
    s.emit(
        "plugin.settings_changed",
        json!({"id": super::mcp_hub::BUILTIN_MCP_HUB_ID, "module": "default"}),
    );
    Ok(Json(json!({"ok": true, "revision": s.revision()})))
}

async fn get_mcp_search(State(s): State<Arc<Shared>>) -> Json<SearchConfigDto> {
    let cfg = s.config();
    Json(search_to_dto(&cfg.search))
}

async fn put_mcp_search(
    State(s): State<Arc<Shared>>,
    Json(req): Json<SearchConfigDto>,
) -> AdminResult<Value> {
    s.mutate_config("mcp.search_updated", |cfg| {
        cfg.search.sources = search_from_dto(req);
        cfg.sync_mcp_legacy_mirror();
        Ok(())
    })?;
    s.emit("mcp.changed", json!({"source": "search"}));
    s.emit(
        "plugin.settings_changed",
        json!({"id": super::mcp_hub::BUILTIN_MCP_HUB_ID, "module": "default"}),
    );
    Ok(Json(json!({"ok": true, "revision": s.revision()})))
}

async fn get_skills_config(State(s): State<Arc<Shared>>) -> Json<SkillsConfigDto> {
    Json(SkillsConfigDto {
        enabled: s.config().skills.enabled,
    })
}

async fn put_skills_config(
    State(s): State<Arc<Shared>>,
    Json(req): Json<SkillsConfigDto>,
) -> AdminResult<Value> {
    s.mutate_config("skills.config_updated", |cfg| {
        cfg.skills.enabled = req.enabled;
        Ok(())
    })?;
    s.emit("skills.changed", json!({"enabled": req.enabled}));
    Ok(Json(json!({"ok": true, "revision": s.revision()})))
}

async fn get_pipeline(State(s): State<Arc<Shared>>) -> Json<PipelineStatus> {
    Json(s.pipeline.status(&s))
}

async fn put_pipeline(
    State(s): State<Arc<Shared>>,
    Json(req): Json<PipelineConfig>,
) -> AdminResult<PipelineStatus> {
    let record = super::pipeline::api_to_record(&req);
    record
        .validate()
        .map_err(|msg| AdminError::new(StatusCode::BAD_REQUEST, "invalid_input", msg))?;

    // 校验引用的插件均已安装且声明了匹配的槽位（12 规范 §5.2）
    {
        let plugins = super::lock(&s.plugins);
        for mw in &record.middlewares {
            let Some(rec) = plugins.get(&mw.plugin_id) else {
                return Err(AdminError::new(
                    StatusCode::BAD_REQUEST,
                    "invalid_input",
                    format!("中间件插件 `{}` 未安装", mw.plugin_id),
                ));
            };
            let declares_mw = rec.candidate.as_ref().is_some_and(|c| {
                c.manifest
                    .modules
                    .iter()
                    .any(|m| m.slot == zenpie_host::Slot::Middleware)
            });
            if !declares_mw {
                return Err(AdminError::new(
                    StatusCode::BAD_REQUEST,
                    "invalid_input",
                    format!("插件 `{}` 未声明 middleware 槽位", mw.plugin_id),
                ));
            }
        }
        for obs in &record.observers {
            let Some(rec) = plugins.get(&obs.plugin_id) else {
                return Err(AdminError::new(
                    StatusCode::BAD_REQUEST,
                    "invalid_input",
                    format!("观察者插件 `{}` 未安装", obs.plugin_id),
                ));
            };
            let declares_obs = rec.candidate.as_ref().is_some_and(|c| {
                c.manifest
                    .modules
                    .iter()
                    .any(|m| m.slot == zenpie_host::Slot::Observer)
            });
            if !declares_obs {
                return Err(AdminError::new(
                    StatusCode::BAD_REQUEST,
                    "invalid_input",
                    format!("插件 `{}` 未声明 observer 槽位", obs.plugin_id),
                ));
            }
        }
    }

    s.mutate_config("pipeline.updated", |cfg| {
        cfg.pipeline = record;
        Ok(())
    })?;
    s.pipeline.reconcile_observers(&s).await;
    s.emit("pipeline.updated", json!({"source": "admin"}));
    Ok(Json(s.pipeline.status(&s)))
}

async fn flush_observer(
    State(s): State<Arc<Shared>>,
    Path(id): Path<String>,
) -> AdminResult<ObserverFlushResult> {
    let res = s
        .pipeline
        .flush_observer(&id)
        .await
        .map_err(|msg| AdminError::new(StatusCode::NOT_FOUND, "not_found", msg))?;
    Ok(Json(res))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quota_error_classification_covers_all_plugin_conventions() {
        assert_eq!(
            classify_quota_error(Some("unsupported"), "不支持"),
            ProviderQuotaStatus::Unsupported
        );
        assert_eq!(
            classify_quota_error(
                Some("invalid-input"),
                "查看额度需要 ZenMux 管理 Key（sk-mgmt- 开头）"
            ),
            ProviderQuotaStatus::Unconfigured
        );
        assert_eq!(
            classify_quota_error(Some("needs-reauth"), "KeyPool 为空"),
            ProviderQuotaStatus::Unconfigured
        );
        assert_eq!(
            classify_quota_error(Some("auth-expired"), "OAuth token expired"),
            ProviderQuotaStatus::Unconfigured
        );
        assert_eq!(
            classify_quota_error(Some("not-found"), "尚未配置凭据"),
            ProviderQuotaStatus::Unconfigured
        );
        assert_eq!(
            classify_quota_error(Some("unauthorized"), "尚未配置 API Key"),
            ProviderQuotaStatus::Unconfigured
        );
        assert_eq!(
            classify_quota_error(Some("unauthorized"), "ZenMux 管理 Key 无效或已被吊销"),
            ProviderQuotaStatus::Error
        );
        assert_eq!(
            classify_quota_error(Some("timeout"), "上游超时"),
            ProviderQuotaStatus::Error
        );
        assert_eq!(
            classify_quota_error(Some("internal"), "上游返回 500"),
            ProviderQuotaStatus::Error
        );
    }

    #[test]
    fn provider_descriptor_parser_reads_optional_quota_hints() {
        let raw = json!([
            {
                "id": "zenmux-builder",
                "name": "ZenMux Builder Plan",
                "auth": ["api_key"],
                "quota_supported": true,
                "quota_pool": "zenmux-management"
            },
            {
                "id": "openai",
                "quota_supported": false
            },
            {
                "id": "minimax-cn",
                "label": "MiniMax (CN)",
                "auth": ["api_key"]
            },
            {
                "id": "copilot",
                "name": "GitHub Copilot",
                "auth": ["device_code"]
            },
            {"id": ""}
        ]);
        let list = parse_provider_descriptors(&raw);
        assert_eq!(list.len(), 4);
        assert_eq!(list[0].id, "zenmux-builder");
        assert_eq!(list[0].name, "ZenMux Builder Plan");
        assert_eq!(list[0].auth, vec!["api_key".to_string()]);
        assert_eq!(list[0].quota_supported, Some(true));
        assert_eq!(list[0].quota_pool.as_deref(), Some("zenmux-management"));
        assert_eq!(list[1].id, "openai");
        assert_eq!(list[1].name, "openai");
        assert_eq!(list[1].quota_supported, Some(false));
        assert_eq!(list[2].name, "MiniMax (CN)");
        assert_eq!(list[2].quota_supported, None);
        assert_eq!(list[3].auth, vec!["device_code".to_string()]);
    }

    #[test]
    fn adaptive_quota_pool_check_distinguishes_configured_regions() {
        let key = zenpie_core::crypto::MasterKey::generate().expect("key");
        let mut cfg = GatewayConfig::default();
        cfg.add_pool_key(
            &key,
            "provider-minimax",
            "minimax-cn",
            NewPoolKey {
                label: "cn",
                secret: "sk-cn-1234",
                weight: 1,
                priority: 0,
            },
        )
        .expect("add cn");

        let cn = ProviderDescriptor {
            id: "minimax-cn".into(),
            name: "MiniMax CN".into(),
            auth: vec!["api_key".into()],
            quota_supported: Some(true),
            quota_pool: None,
            protocols: Vec::new(),
            supports_custom_instances: None,
            default_base_url: None,
            extra_pools: Vec::new(),
        };
        let global = ProviderDescriptor {
            id: "minimax-global".into(),
            name: "MiniMax Global".into(),
            auth: vec!["api_key".into()],
            quota_supported: Some(true),
            quota_pool: None,
            protocols: Vec::new(),
            supports_custom_instances: None,
            default_base_url: None,
            extra_pools: Vec::new(),
        };
        let zenmux = ProviderDescriptor {
            id: "zenmux-builder".into(),
            name: "ZenMux Builder".into(),
            auth: vec!["api_key".into()],
            quota_supported: Some(true),
            quota_pool: Some("zenmux-management".into()),
            protocols: Vec::new(),
            supports_custom_instances: None,
            default_base_url: None,
            extra_pools: Vec::new(),
        };

        assert!(provider_quota_pool_configured(
            &cfg,
            "provider-minimax",
            &cn
        ));
        assert!(!provider_quota_pool_configured(
            &cfg,
            "provider-minimax",
            &global
        ));
        assert!(!provider_quota_pool_configured(
            &cfg,
            "provider-zenmux",
            &zenmux
        ));
    }

    #[test]
    fn redact_quota_json_scrubs_warning_and_nested_raw_fields() {
        let pools = HostKeyPools::default();
        let mut ok_val = json!({
            "plan": "demo",
            "warning": "上游提示 Bearer tok_warn_9988 需要检查",
            "extra": {
                "auth": "sk-raw-secret-123456",
                "notes": ["正常说明", "vela_ctrl_nested_7788"]
            }
        });
        redact_quota_json(&pools, &mut ok_val);
        let snap: ProviderQuotaSnapshot =
            serde_json::from_value(ok_val.clone()).expect("deserialize snapshot");
        let warn = snap.warning.as_deref().unwrap_or("");
        assert!(warn.contains("上游提示"));
        assert!(!warn.contains("tok_warn_9988"));
        let raw_str = ok_val.to_string();
        assert!(!raw_str.contains("tok_warn_9988"));
        assert!(!raw_str.contains("sk-raw-secret-123456"));
        assert!(!raw_str.contains("vela_ctrl_nested_7788"));
        assert!(raw_str.contains("正常说明"));
    }

    #[test]
    fn parse_provider_descriptors_passes_through_generic_extra_pools() {
        let raw = json!([
            {
                "id": "acme-cloud",
                "name": "Acme Cloud",
                "auth": ["api_key"],
                "quota_supported": true,
                "quota_pool": "acme-mgr",
                "protocols": ["openai_chat", "anthropic"],
                "extra_pools": [
                    {
                        "pool": "acme-mgr",
                        "label": "Management Key",
                        "description": "Used only for balance and usage queries",
                        "purpose": "quota",
                        "optional": true,
                        "prefixes": ["sk-mg-v1-", "sk-mgmt-"],
                        "console_url": "https://example.com/platform/management"
                    },
                    {
                        "pool": "acme-mgr",
                        "label": "Duplicate should be deduplicated"
                    },
                    {
                        "pool": "acme-billing"
                    },
                    {
                        "pool": "   "
                    }
                ]
            },
            {
                "id": "legacy-provider",
                "name": "Legacy Provider"
            }
        ]);
        let descs = parse_provider_descriptors(&raw);
        assert_eq!(descs.len(), 2);
        assert_eq!(descs[0].extra_pools.len(), 2);
        assert_eq!(
            descs[0].extra_pools[0],
            KeyPoolSpec {
                pool: "acme-mgr".into(),
                label: "Management Key".into(),
                description: Some("Used only for balance and usage queries".into()),
                purpose: Some("quota".into()),
                optional: true,
                prefixes: vec!["sk-mg-v1-".into(), "sk-mgmt-".into()],
                console_url: Some("https://example.com/platform/management".into()),
            }
        );
        assert_eq!(
            descs[0].extra_pools[1],
            KeyPoolSpec {
                pool: "acme-billing".into(),
                label: "acme-billing".into(),
                description: None,
                purpose: None,
                optional: false,
                prefixes: Vec::new(),
                console_url: None,
            }
        );
        assert!(descs[1].extra_pools.is_empty());
    }

    #[test]
    fn router_dto_conversion_preserves_decision_and_candidate_metadata() {
        let decision_cfg = json!({
            "enabled": true,
            "kind": "systemone",
            "model": "jev-latest",
            "timeout_ms": 800,
            "min_confidence": 0.6
        });
        let initial = RouterConfig::from_legacy_value(&json!({
            "routes": [
                {
                    "name": "smart-coding",
                    "strategy": "failover",
                    "decision": decision_cfg,
                    "candidates": [
                        {
                            "id": "sonnet-default",
                            "description": "Routine development",
                            "supports_images": false,
                            "plugin": "provider-std",
                            "provider": "anthropic",
                            "model": "claude-sonnet-4-5",
                            "protocol": "anthropic"
                        }
                    ]
                },
                {
                    "name": "plain",
                    "strategy": "failover",
                    "candidates": [
                        {
                            "plugin": "provider-std",
                            "provider": "openai",
                            "model": "gpt-4o",
                            "protocol": "openai"
                        }
                    ]
                }
            ]
        }));

        let dto = router_to_dto(&initial);
        let wire = serde_json::to_value(&dto).expect("serialize dto");
        let decoded_dto: RouterConfigDto = serde_json::from_value(wire).expect("deserialize dto");
        let roundtripped = router_from_dto(decoded_dto);
        assert_eq!(roundtripped, initial);
        assert_eq!(
            roundtripped.routes[0].decision.as_ref(),
            Some(&decision_cfg)
        );
        assert_eq!(
            roundtripped.routes[0].candidates[0].id.as_deref(),
            Some("sonnet-default")
        );
        assert_eq!(
            roundtripped.routes[0].candidates[0].description.as_deref(),
            Some("Routine development")
        );
        assert_eq!(
            roundtripped.routes[0].candidates[0].supports_images,
            Some(false)
        );
        assert_eq!(roundtripped.routes[1].decision, None);
        assert_eq!(roundtripped.routes[1].candidates[0].supports_images, None);
        assert_eq!(roundtripped.routes[1].candidates[0].id, None);
        assert_eq!(roundtripped.routes[1].candidates[0].description, None);
    }

    #[test]
    fn configured_quota_plan_and_retain_surface_dedicated_management_pool_v1_0_2() {
        let key = zenpie_core::crypto::MasterKey::generate().expect("key");
        let mut cfg = GatewayConfig::default();
        cfg.add_pool_key(
            &key,
            "provider-zenmux",
            "zenmux-builder",
            NewPoolKey {
                label: "builder",
                secret: "sk-zm-builder-1234",
                weight: 1,
                priority: 0,
            },
        )
        .expect("add builder key");

        let builder = ProviderDescriptor {
            id: "zenmux-builder".into(),
            name: "ZenMux Builder Plan".into(),
            auth: vec!["api_key".into()],
            quota_supported: Some(true),
            quota_pool: Some("zenmux-management".into()),
            protocols: Vec::new(),
            supports_custom_instances: None,
            default_base_url: None,
            extra_pools: Vec::new(),
        };
        let payg = ProviderDescriptor {
            id: "zenmux-payg".into(),
            name: "ZenMux Pay As You Go".into(),
            auth: vec!["api_key".into()],
            quota_supported: Some(true),
            quota_pool: Some("zenmux-management".into()),
            protocols: Vec::new(),
            supports_custom_instances: None,
            default_base_url: None,
            extra_pools: Vec::new(),
        };

        // Builder has inference key but lacks management key -> actionable prompt!
        assert_eq!(
            plan_configured_quota_check(&cfg, "provider-zenmux", &builder),
            ConfiguredQuotaAction::PromptDedicatedPool("zenmux-management".into())
        );
        // PayG has neither inference key nor management key -> skipped.
        assert_eq!(
            plan_configured_quota_check(&cfg, "provider-zenmux", &payg),
            ConfiguredQuotaAction::Skip
        );

        let prompt_entry = ProviderQuotaEntry {
            plugin_id: "provider-zenmux".into(),
            provider_id: "zenmux-builder".into(),
            label: "ZenMux Builder Plan".into(),
            quota_pool: Some("zenmux-management".into()),
            status: ProviderQuotaStatus::Unconfigured,
            quota: None,
            message: Some("尚未填写独立管理/配额密钥".into()),
            latency_ms: 0,
        };
        assert!(retain_configured_quota_entry(&cfg, &prompt_entry));

        // Truly unconfigured provider (e.g. minimax-global) stays hidden.
        let unconfigured_minimax = ProviderQuotaEntry {
            plugin_id: "provider-minimax".into(),
            provider_id: "minimax-global".into(),
            label: "MiniMax Global".into(),
            quota_pool: None,
            status: ProviderQuotaStatus::Unconfigured,
            quota: None,
            message: None,
            latency_ms: 0,
        };
        assert!(!retain_configured_quota_entry(&cfg, &unconfigured_minimax));

        // Once management key is added, both plans can run live quota queries.
        cfg.add_pool_key(
            &key,
            "provider-zenmux",
            "zenmux-management",
            NewPoolKey {
                label: "mgmt",
                secret: "sk-mgmt-9999",
                weight: 1,
                priority: 0,
            },
        )
        .expect("add mgmt key");
        assert_eq!(
            plan_configured_quota_check(&cfg, "provider-zenmux", &builder),
            ConfiguredQuotaAction::Query
        );
        assert_eq!(
            plan_configured_quota_check(&cfg, "provider-zenmux", &payg),
            ConfiguredQuotaAction::Query
        );
    }

    #[test]
    fn legacy_v0_1_0_quota_unconfigured_extracts_dedicated_pool_and_retains_prompt() {
        let key = zenpie_core::crypto::MasterKey::generate().expect("key");
        let mut cfg = GatewayConfig::default();
        cfg.add_pool_key(
            &key,
            "provider-zenmux",
            "zenmux-builder",
            NewPoolKey {
                label: "builder",
                secret: "sk-zm-builder-1234",
                weight: 1,
                priority: 0,
            },
        )
        .expect("add builder key");

        // v0.1.0 descriptor has `quota_pool: None`.
        let legacy_desc = ProviderDescriptor {
            id: "zenmux-builder".into(),
            name: "ZenMux Builder Plan".into(),
            auth: vec!["api_key".into()],
            quota_supported: Some(true),
            quota_pool: None,
            protocols: Vec::new(),
            supports_custom_instances: None,
            default_base_url: None,
            extra_pools: Vec::new(),
        };
        assert_eq!(
            plan_configured_quota_check(&cfg, "provider-zenmux", &legacy_desc),
            ConfiguredQuotaAction::Query
        );

        let pools = HostKeyPools::default();

        // Format 1: backtick-quoted KeyPool name.
        let entry1 = interpret_quota_value(
            &pools,
            "provider-zenmux",
            &legacy_desc,
            json!({
                "err": {
                    "code": "invalid-input",
                    "message": "查看额度需要管理 Key（sk-mgmt- 开头），请在 KeyPool `zenmux-management` 中配置"
                }
            }),
            15,
        );
        assert_eq!(entry1.status, ProviderQuotaStatus::Unconfigured);
        assert_eq!(entry1.quota_pool.as_deref(), Some("zenmux-management"));
        assert!(retain_configured_quota_entry(&cfg, &entry1));

        // Format 2: `<plugin_id>/<pool_name>` notation.
        let entry2 = interpret_quota_value(
            &pools,
            "provider-zenmux",
            &legacy_desc,
            json!({
                "err": {
                    "code": "needs-reauth",
                    "message": "sk-mgmt- 开头，加进 KeyPool provider-zenmux/zenmux-management；只用于查额度"
                }
            }),
            12,
        );
        assert_eq!(entry2.status, ProviderQuotaStatus::Unconfigured);
        assert_eq!(entry2.quota_pool.as_deref(), Some("zenmux-management"));
        assert!(retain_configured_quota_entry(&cfg, &entry2));

        // Generic parser must not mistake key prefixes or stopwords for pool names.
        assert_eq!(
            extract_hinted_quota_pool(
                "provider-acme",
                "acme-main",
                "KeyPool is empty; requires sk-mgmt- key"
            ),
            None
        );
        assert_eq!(
            extract_hinted_quota_pool(
                "provider-acme",
                "acme-main",
                "请在凭据池「acme-billing」添加查询密钥"
            )
            .as_deref(),
            Some("acme-billing")
        );
        // Primary pool itself must not be misidentified as a dedicated extra pool.
        assert_eq!(
            extract_hinted_quota_pool("provider-acme", "acme-main", "KeyPool `acme-main` is empty"),
            None
        );
    }
}
