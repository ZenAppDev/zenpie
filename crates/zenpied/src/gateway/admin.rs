//! 管理面（`127.0.0.1:3626`）：`X-Zenpie-Admin-Key` 常量时间哈希鉴权（§6）。

use std::convert::Infallible;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::extract::{Path, Request, State};
use axum::http::StatusCode;
use axum::middleware::{self, Next};
use axum::response::sse::{Event as SseEvent, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{Value, json};
use zenpie_api::{
    ADMIN_HEADER, AddPoolKeyRequest, ApiError, ConfirmRequest, KeySummary, NewKeyRequest,
    NewKeyResponse, PoolKeyStatus, PoolStatus, Status, mask_secret, paths,
};
use zenpie_core::config::{AdminKeyRecord, ApiKeyRecord, NewPoolKey};
use zenpie_core::crypto::{generate_secret, hash_secret, verify_secret};
use zenpie_core::{Health, Strategy};
use zenpie_host::bus::CallContext;
use zenpie_host::wasm::{CallError, unwrap_result};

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

type AdminResult<T> = Result<Json<T>, AdminError>;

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
            delete(remove_pool_key),
        )
        .route(
            "/api/v1/keypools/{plugin}/{pool}/strategy",
            put(set_strategy),
        )
        .route(
            "/api/v1/providers/{plugin}/{provider}/authorize",
            post(authorize),
        )
        .route("/api/v1/providers/{plugin}/{provider}/finish", post(finish))
        .route(paths::SHUTDOWN, post(shutdown))
        .route("/api/v1/logs", get(logs))
        .merge(discovery::admin_routes())
        .merge(super::federation::admin_routes())
        .route_layer(middleware::from_fn_with_state(
            Arc::clone(&shared),
            require_admin,
        ));
    Router::new()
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
    Json(s.config().settings(&id, &module))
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
                created_at: k.created_at,
            })
            .collect(),
    )
}

pub(crate) fn create_api_key(
    s: &Shared,
    label: String,
    agent: Option<String>,
    models: Vec<String>,
    allowed_zones: Vec<String>,
    allowed_envs: Vec<String>,
) -> Result<NewKeyResponse, GatewayError> {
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
        created_at: now_secs(),
    };
    s.mutate_config("api_key.added", |cfg| {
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
        req.label,
        req.agent,
        req.models,
        zones,
        req.allowed_envs,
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

async fn keypools(State(s): State<Arc<Shared>>) -> AdminResult<Vec<PoolStatus>> {
    let cfg = s.config();
    let now = Instant::now();
    let mut out = Vec::new();
    for (plugin, pools) in &cfg.keypools {
        for (pool, spec) in pools {
            let plain = cfg
                .pool_keys(&s.key, plugin, pool)
                .map_err(|e| GatewayError::Config(e.to_string()))?;
            let live = s.keypools.snapshot(plugin, pool);
            let keys = plain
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
                .collect();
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
    s.mutate_config("keypool.changed", |cfg| {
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
        Ok(())
    })?;
    s.rebuild_keypools()?;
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

async fn shutdown(State(s): State<Arc<Shared>>) -> Json<Value> {
    s.request_shutdown();
    Json(json!({"ok": true}))
}

/// 最近的插件日志（已打码），供「用量与日志」页。
async fn logs(State(s): State<Arc<Shared>>) -> Json<Value> {
    Json(Value::Array(
        s.logs
            .logs()
            .into_iter()
            .rev()
            .take(500)
            .map(|l| json!({"plugin": l.plugin_id, "level": l.level, "target": l.target, "message": l.message}))
            .collect(),
    ))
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
