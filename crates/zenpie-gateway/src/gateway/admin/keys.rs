use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::gateway::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use deser::Deserialize;
use zenpie_api::{
    AddPoolKeyRequest, KeySummary, NetworkZone, NewKeyRequest, NewKeyResponse, PoolKeyStatus,
    PoolStatus, UpdatePoolKeyRequest, mask_secret,
};
use zenpie_core::config::{AdminKeyRecord, ApiKeyRecord, GatewayConfig, NewPoolKey, UpdatePoolKey};
use zenpie_core::crypto::{generate_secret, hash_secret};
use zenpie_core::{Health, Strategy};
use zenpie_host::wasm::unwrap_result;
use zenpie_x::json::{Value, json};

use super::{AdminError, AdminResult};
use crate::gateway::{GatewayError, Shared, provider_models};

fn new_id(prefix: &str) -> Result<String, GatewayError> {
    let raw = generate_secret(prefix).map_err(|e| GatewayError::Config(e.to_string()))?;
    Ok(raw.chars().take(prefix.len() + 1 + 10).collect())
}

pub(super) async fn list_admin_keys(State(s): State<Arc<Shared>>) -> Json<Vec<KeySummary>> {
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
        created_at: zenpie_x::now_unix_secs(),
    };
    s.mutate_config("admin_key.added", |cfg| {
        cfg.admin_keys.push(record);
        Ok(())
    })?;
    Ok(NewKeyResponse { id, secret })
}

pub(super) async fn add_admin_key(
    State(s): State<Arc<Shared>>,
    Json(req): Json<NewKeyRequest>,
) -> AdminResult<NewKeyResponse> {
    Ok(Json(create_admin_key(&s, &req.label)?))
}

pub(crate) fn rotate_admin_key(s: &Shared, id: &str) -> Result<NewKeyResponse, GatewayError> {
    let secret = generate_secret("zpa").map_err(|e| GatewayError::Config(e.to_string()))?;
    let new_id_val = new_id("adm")?;
    let hash = hash_secret(&secret);
    let now = zenpie_x::now_unix_secs();
    s.mutate_config("admin_key.rotated", |cfg| {
        let idx = cfg
            .admin_keys
            .iter()
            .position(|k| k.id == id)
            .ok_or_else(|| GatewayError::NotFound(format!("管理密钥 {id}")))?;
        let label = cfg.admin_keys[idx].label.clone();
        cfg.admin_keys.remove(idx);
        cfg.admin_keys.push(AdminKeyRecord {
            id: new_id_val.clone(),
            label,
            sha256: hash,
            created_at: now,
        });
        Ok(())
    })?;
    Ok(NewKeyResponse {
        id: new_id_val,
        secret,
    })
}

pub(crate) fn delete_admin_key(s: &Shared, id: &str, allow_last: bool) -> Result<(), GatewayError> {
    s.mutate_config("admin_key.removed", |cfg| {
        let before = cfg.admin_keys.len();
        cfg.admin_keys.retain(|k| k.id != id);
        if cfg.admin_keys.len() == before {
            return Err(GatewayError::NotFound(format!("管理密钥 {id}")));
        }
        if cfg.admin_keys.is_empty() && !allow_last {
            return Err(GatewayError::Invalid(
                "不能删除最后一把管理密钥（否则将无法管理服务），请先创建新密钥".into(),
            ));
        }
        Ok(())
    })
}

pub(super) async fn remove_admin_key(
    State(s): State<Arc<Shared>>,
    Path(id): Path<String>,
) -> AdminResult<Value> {
    delete_admin_key(&s, &id, false)?;
    Ok(Json(json!({"ok": true})))
}

pub(super) async fn list_api_keys(State(s): State<Arc<Shared>>) -> Json<Vec<KeySummary>> {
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
        purpose: None,
        models,
        allowed_zones,
        allowed_envs,
        profile,
        created_at: zenpie_x::now_unix_secs(),
    };
    s.mutate_config("api_key.added", |cfg| {
        if let Some(pid) = &record.profile
            && !cfg.zone_profiles.iter().any(|p| &p.id == pid)
        {
            return Err(GatewayError::NotFound(format!("访问范围规则 {pid}")));
        }
        cfg.api_keys.push(record);
        Ok(())
    })?;
    Ok(NewKeyResponse { id, secret })
}

pub(crate) fn rotate_api_key(s: &Shared, id: &str) -> Result<NewKeyResponse, GatewayError> {
    let secret = generate_secret("zpk").map_err(|e| GatewayError::Config(e.to_string()))?;
    let new_id_val = new_id("key")?;
    let hash = hash_secret(&secret);
    let now = zenpie_x::now_unix_secs();
    s.mutate_config("api_key.rotated", |cfg| {
        let idx = cfg
            .api_keys
            .iter()
            .position(|k| k.id == id)
            .ok_or_else(|| GatewayError::NotFound(format!("AI 调用密钥 {id}")))?;
        let old = cfg.api_keys.remove(idx);
        cfg.api_keys.push(ApiKeyRecord {
            id: new_id_val.clone(),
            label: old.label,
            sha256: hash,
            agent: old.agent,
            purpose: old.purpose,
            models: old.models,
            allowed_zones: old.allowed_zones,
            allowed_envs: old.allowed_envs,
            profile: old.profile,
            created_at: now,
        });
        Ok(())
    })?;
    Ok(NewKeyResponse {
        id: new_id_val,
        secret,
    })
}

pub(crate) type BootstrapKeysBundle = (NewKeyResponse, NewKeyResponse, String, Option<String>);

pub(crate) fn bootstrap_initial_key_records(
    s: &Shared,
) -> Result<Option<BootstrapKeysBundle>, GatewayError> {
    if !s.config().admin_keys.is_empty() || !s.config().api_keys.is_empty() {
        return Ok(None);
    }
    let adm_secret = generate_secret("zpa").map_err(|e| GatewayError::Config(e.to_string()))?;
    let adm_id = new_id("adm")?;
    let api_secret = generate_secret("zpk").map_err(|e| GatewayError::Config(e.to_string()))?;
    let api_id = new_id("key")?;
    let adm_hash = hash_secret(&adm_secret);
    let api_hash = hash_secret(&api_secret);
    let now = zenpie_x::now_unix_secs();
    s.try_mutate_config("keys.bootstrap", |cfg| {
        if !cfg.admin_keys.is_empty() || !cfg.api_keys.is_empty() {
            return Ok(None);
        }
        cfg.admin_keys.push(AdminKeyRecord {
            id: adm_id.clone(),
            label: "initial-admin".to_string(),
            sha256: adm_hash,
            created_at: now,
        });
        cfg.api_keys.push(ApiKeyRecord {
            id: api_id.clone(),
            label: "initial-api".to_string(),
            sha256: api_hash,
            agent: None,
            purpose: None,
            models: Vec::new(),
            allowed_zones: Vec::new(),
            allowed_envs: Vec::new(),
            profile: None,
            created_at: now,
        });
        Ok(Some((
            NewKeyResponse {
                id: adm_id,
                secret: adm_secret,
            },
            NewKeyResponse {
                id: api_id,
                secret: api_secret,
            },
            cfg.zone.clone(),
            cfg.env.clone(),
        )))
    })
}

pub(crate) fn delete_api_key(s: &Shared, id: &str) -> Result<(), GatewayError> {
    s.mutate_config("api_key.removed", |cfg| {
        let before = cfg.api_keys.len();
        cfg.api_keys.retain(|k| k.id != id);
        if cfg.api_keys.len() == before {
            return Err(GatewayError::NotFound(format!("AI 调用密钥 {id}")));
        }
        Ok(())
    })
}

pub(super) async fn add_api_key(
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

pub(super) async fn remove_api_key(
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

pub(super) async fn keypools(State(s): State<Arc<Shared>>) -> AdminResult<Vec<PoolStatus>> {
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

pub(super) async fn update_pool_key(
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
            "密钥内容不能为空；若仅修改备注或权重请省略 secret 字段",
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
        updated.ok_or_else(|| GatewayError::NotFound(format!("密钥 {plugin}/{pool}#{key_id}")))
    })?;
    s.rebuild_keypools_resetting(if rotated {
        Some((&plugin, &pool, key_id))
    } else {
        None
    })?;
    s.emit("keypool.changed", json!({"plugin": plugin, "pool": pool}));
    Ok(Json(json!({"ok": true, "rotated": rotated})))
}

pub(super) async fn add_pool_key(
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

pub(super) async fn remove_pool_key(
    State(s): State<Arc<Shared>>,
    Path((plugin, pool, key)): Path<(String, String, u64)>,
) -> AdminResult<Value> {
    let pool_emptied = s.mutate_config("keypool.changed", |cfg| {
        let is_empty = {
            let keys = &mut cfg
                .keypools
                .get_mut(&plugin)
                .and_then(|p| p.get_mut(&pool))
                .ok_or_else(|| GatewayError::NotFound(format!("密钥 {plugin}/{pool}")))?
                .keys;
            let before = keys.len();
            keys.retain(|k| k.id != key);
            if keys.len() == before {
                return Err(GatewayError::NotFound(format!("Key {key}")));
            }
            keys.is_empty()
        };
        if is_empty {
            let router_id = s.bus.active(zenpie_host::Slot::Router);
            provider_models::prune_unconfigured_pool_routes(
                cfg,
                router_id.as_ref().map(|r| r.plugin_id.as_str()),
                &plugin,
                &pool,
            );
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
pub(super) struct StrategyReq {
    strategy: Strategy,
}

pub(super) async fn set_strategy(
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
    provider: &str,
    function: &str,
    args: Value,
) -> Result<Value, AdminError> {
    let p = s.loader.plugin(plugin).await.map_err(|e| {
        AdminError::new(StatusCode::BAD_REQUEST, "plugin_unavailable", e.to_string())
    })?;
    let out = p
        .call(
            &s.call_ctx_for_scope(
                Duration::from_secs(if function == "finish" { 120 } else { 30 }),
                zenpie_x::proxy::ProxyScope::Inference {
                    agent_id: None,
                    plugin_id: plugin,
                    provider_id: Some(provider),
                },
            ),
            "provider",
            function,
            zenpie_x::json::to_vec(&args).unwrap_or_default(),
        )
        .await
        .map_err(|e| AdminError::new(StatusCode::BAD_GATEWAY, "plugin_error", e.to_string()))?;
    unwrap_result(out.value.unwrap_or(Value::Null))
        .map_err(|e| AdminError::new(StatusCode::BAD_GATEWAY, e.code.as_wit(), e.message))
}

pub(crate) fn generate_pkce_s256() -> Result<(String, String, String), AdminError> {
    let verifier = generate_secret("pkce").map_err(|e| {
        AdminError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "entropy_failed",
            e.to_string(),
        )
    })?;
    let state = generate_secret("st").map_err(|e| {
        AdminError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "entropy_failed",
            e.to_string(),
        )
    })?;
    let raw_digest = zenpie_x::crypto::sha256(verifier.as_bytes());
    let challenge = zenpie_x::base64::encode_url_no_pad(&raw_digest);
    Ok((state, verifier, challenge))
}

fn apply_host_pkce(value: &mut Value) -> Result<(), AdminError> {
    let Some(host_pkce) = value.get("host_pkce").cloned() else {
        return Ok(());
    };
    let (state, verifier, challenge) = generate_pkce_s256()?;
    let mut url = zenpie_x::url::Url::parse(
        host_pkce
            .get("authorization_url")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                AdminError::new(
                    StatusCode::BAD_GATEWAY,
                    "plugin_error",
                    "host_pkce 缺少 authorization_url",
                )
            })?,
    )
    .map_err(|e| AdminError::new(StatusCode::BAD_GATEWAY, "plugin_error", e.to_string()))?;
    let redirect_uri = host_pkce
        .get("redirect_uri")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            AdminError::new(
                StatusCode::BAD_GATEWAY,
                "plugin_error",
                "host_pkce 缺少 redirect_uri",
            )
        })?;
    url.query_pairs_mut()
        .append_pair("state", &state)
        .append_pair("code_challenge", &challenge)
        .append_pair("code_challenge_method", "S256")
        .append_pair("redirect_uri", redirect_uri);
    if let Some(obj) = value.as_object_mut() {
        obj.insert("auth_id".into(), json!(state));
        obj.insert("verification_uri".into(), json!(url.to_string()));
        obj.insert("host_code_verifier".into(), json!(verifier));
    }
    Ok(())
}

#[derive(Deserialize)]
pub(super) struct AuthorizeReq {
    #[deser(default)]
    method: String,
}

pub(super) async fn authorize(
    State(s): State<Arc<Shared>>,
    Path((plugin, provider)): Path<(String, String)>,
    Json(req): Json<AuthorizeReq>,
) -> AdminResult<Value> {
    let mut value = call_provider(
        &s,
        &plugin,
        &provider,
        "authorize",
        json!({"provider-id": provider, "method": req.method}),
    )
    .await?;
    apply_host_pkce(&mut value)?;
    if let Some(local_import) = value.get_mut("local_import").and_then(Value::as_object_mut) {
        let allowed = s
            .loader
            .capabilities(&plugin)
            .map(|caps| caps.local_import_paths)
            .unwrap_or_default();
        local_import.insert("allowed_paths".into(), json!(allowed));
    }
    Ok(Json(value))
}

#[derive(Deserialize)]
pub(super) struct FinishReq {
    auth_id: String,
    #[deser(default)]
    input: String,
    #[deser(default)]
    label: String,
}

pub(crate) async fn finish_provider_inner(
    s: &Arc<Shared>,
    plugin: &str,
    provider: &str,
    req: zenpie_api::ProviderFinishRequest,
) -> AdminResult<Value> {
    let cred = call_provider(
        s,
        plugin,
        provider,
        "finish",
        json!({
            "provider-id": provider,
            "auth-id": req.auth_id,
            "input": req.input,
        }),
    )
    .await?;
    let secret = zenpie_x::json::to_string(&cred).unwrap_or_default();
    let key = s.key.clone();
    let req_label = req.label.trim();
    let auto_label = cred
        .get("account_label")
        .or_else(|| cred.get("email"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.chars().take(80).collect::<String>());
    let label = if !req_label.is_empty() && req_label != "subscription" {
        req_label.to_string()
    } else if let Some(auto) = auto_label {
        auto
    } else if !req_label.is_empty() {
        req_label.to_string()
    } else {
        "subscription".to_string()
    };
    let plugin_s = plugin.to_string();
    let provider_s = provider.to_string();
    let id = s.mutate_config("keypool.changed", |cfg| {
        cfg.add_pool_key(
            &key,
            &plugin_s,
            &provider_s,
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

pub(super) async fn finish(
    State(s): State<Arc<Shared>>,
    Path((plugin, provider)): Path<(String, String)>,
    Json(req): Json<FinishReq>,
) -> AdminResult<Value> {
    finish_provider_inner(
        &s,
        &plugin,
        &provider,
        zenpie_api::ProviderFinishRequest {
            auth_id: req.auth_id,
            input: req.input,
            label: req.label,
        },
    )
    .await
}
