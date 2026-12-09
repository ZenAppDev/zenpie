//! 跨设备配置与四维 Profile 私有 Git 同步协调器及管理 API（13-cross-device-sync.md、ADR-0007）。
//!
//! - 严格遵守单写者边界（11 规范 §2.2）：通过 `export_gateway_snapshot` / `import_gateway_snapshot`
//!   与 `Shared`（唯一 `gateway.json` 写者）交换规范 JSON；
//! - 严禁同步 `instance_id`、`trust-ledger.toml`、`master.key`、`admin_keys`、插件二进制或窗口像素坐标；
//! - 冲突时严格暂停，绝不静默覆写；遇到远端修改不同文件导致 non-fast-forward 时自动无冲突合并；
//! - 远端无头模式下自动原样保留仓库中已有的 `local/` 子树。

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;
use std::sync::Arc;

use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::routing::{get, post, put};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{Value, json};
use zenpie_api::{
    SyncConfigDto, SyncConfigUpdateResponse, SyncConflictItem, SyncGatewaySnapshot,
    SyncImportResult, SyncPullRequest, SyncPullResult, SyncPushRequest, SyncPushResult,
    SyncResolutionChoice, SyncResolveRequest, SyncStatus, paths,
};
use zenpie_core::Strategy;
use zenpie_core::config::{
    GatewayConfig, PeerRecord, PipelineConfigRecord, PoolSpec, ProtocolConfigRecord, StoredKey,
    ZoneProfileRecord,
};
use zenpie_host::Slot;
use zenpie_x::sync::{
    ConflictEntry, ConflictResolution, GitRunner, PathContext, SecretsEnvelope, SyncConfig,
    SyncError, SyncKey, SyncLock, SyncManifest, SyncState, canonical_json_bytes, compute_three_way,
    is_hard_excluded, normalize_lf, resolve_value_paths, sanitize_value_paths, sha256_hex,
};
use zenpie_x::{atomic_write, now_unix_secs};

use super::admin::AdminError;
use super::{GatewayError, Shared};

/// 管理面 `/api/v1/sync/*` 路由表（挂在 `require_admin` 鉴权层下）。
pub(crate) fn admin_routes() -> Router<Arc<Shared>> {
    Router::new()
        .route(paths::SYNC_STATUS, get(api_status))
        .route(paths::SYNC_CONFIG, put(api_put_config))
        .route(paths::SYNC_EXPORT, get(api_export))
        .route(paths::SYNC_IMPORT, post(api_import))
        .route(paths::SYNC_FETCH, post(api_fetch))
        .route(paths::SYNC_PULL, post(api_pull))
        .route(paths::SYNC_PUSH, post(api_push))
        .route(paths::SYNC_RESOLVE, post(api_resolve))
}

fn sync_err_to_admin(err: SyncError) -> AdminError {
    match err {
        SyncError::GitNotFound => AdminError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "git_not_found",
            err.to_string(),
        ),
        SyncError::Busy => AdminError::new(StatusCode::CONFLICT, "sync_busy", err.to_string()),
        SyncError::NotConfigured => AdminError::new(
            StatusCode::BAD_REQUEST,
            "sync_not_configured",
            err.to_string(),
        ),
        SyncError::HasConflicts(_) => {
            AdminError::new(StatusCode::CONFLICT, "sync_conflicts", err.to_string())
        }
        SyncError::DecryptFailed(_) => AdminError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "sync_decrypt_failed",
            err.to_string(),
        ),
        SyncError::UnmappedAbsolutePath(_) => AdminError::new(
            StatusCode::BAD_REQUEST,
            "unmapped_absolute_path",
            err.to_string(),
        ),
        SyncError::ExcludedPath(_) | SyncError::Invalid(_) => {
            AdminError::new(StatusCode::BAD_REQUEST, "invalid_input", err.to_string())
        }
        SyncError::NonFastForward => {
            AdminError::new(StatusCode::CONFLICT, "non_fast_forward", err.to_string())
        }
        SyncError::GitCommand { .. } | SyncError::Io(_) => AdminError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "sync_failed",
            err.to_string(),
        ),
        _ => AdminError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "sync_failed",
            err.to_string(),
        ),
    }
}

fn config_to_dto(cfg: &SyncConfig, key: Option<&SyncKey>) -> SyncConfigDto {
    SyncConfigDto {
        enabled: cfg.enabled,
        remote_url: cfg.remote_url.clone(),
        branch: cfg.branch.clone(),
        device_name: cfg.device_name.clone(),
        sync_secrets: cfg.sync_secrets,
        sync_peers_template: cfg.sync_peers_template,
        sync_desktop_prefs: cfg.sync_desktop_prefs,
        sync_agents_md: cfg.sync_agents_md,
        auto_fetch_interval_mins: cfg.auto_fetch_interval_mins,
        proxy: cfg.proxy.clone(),
        sync_key_phrase: None,
        generate_sync_key: false,
        has_sync_key: key.is_some(),
        sync_key_fingerprint: key.map(SyncKey::fingerprint),
    }
}

fn conflict_to_api(c: &ConflictEntry) -> SyncConflictItem {
    SyncConflictItem {
        path: c.path.clone(),
        base_hash: c.base_hash.clone(),
        local_hash: c.local_hash.clone(),
        remote_hash: c.remote_hash.clone(),
        local_preview: c.local_preview.clone(),
        remote_preview: c.remote_preview.clone(),
    }
}

fn load_sync_key(s: &Shared) -> Result<Option<SyncKey>, SyncError> {
    SyncKey::load_from_env_or_file(&s.dirs.sync_key_path()).map_err(SyncError::from)
}

fn build_git_runner(s: &Shared, cfg: &SyncConfig) -> Result<GitRunner, SyncError> {
    let token = std::env::var("ZENPIE_SYNC_GIT_TOKEN").ok();
    let net_cfg = zenpie_x::proxy::load_network_config(&s.dirs).unwrap_or_default();
    Ok(
        GitRunner::new(s.dirs.sync_empty_hooks_dir(), cfg.proxy.clone())?
            .with_network_config(net_cfg)
            .with_askpass_token(token),
    )
}

// ------------------------------------------------------------------ 规范快照导出 / 导入（单写者边界）

/// 导出 `gateway/*` 规范快照（及可选内存凭据映射）；绝对过滤硬排除资产。
pub(crate) fn export_gateway_snapshot(
    s: &Shared,
    sync_cfg: &SyncConfig,
    include_secrets: bool,
) -> Result<SyncGatewaySnapshot, SyncError> {
    let cfg = s.config();
    let infos = s.plugin_infos();
    let path_ctx = PathContext::current(&s.dirs, None);

    let mut files: BTreeMap<String, String> = BTreeMap::new();

    // 1. gateway/plugin-sources.toml
    let sources_path = s.dirs.plugin_sources_read_path();
    if let Ok(raw) = fs::read_to_string(&sources_path) {
        let normalized = String::from_utf8_lossy(&normalize_lf(&raw)).into_owned();
        files.insert("gateway/plugin-sources.toml".into(), normalized);
    }

    // 2. gateway/plugins-desired.json（仅期望清单，不含二进制与 trust-ledger）
    let active_set: BTreeSet<&str> = cfg.active_plugins.iter().map(String::as_str).collect();
    let mut desired: Vec<Value> = Vec::new();
    let mut seen_ids: BTreeSet<String> = BTreeSet::new();
    for info in &infos {
        seen_ids.insert(info.id.clone());
        desired.push(json!({
            "id": info.id,
            "version": info.version,
            "source": info.source,
            "active": active_set.contains(info.id.as_str()),
        }));
    }
    for id in &cfg.active_plugins {
        if !seen_ids.contains(id) {
            desired.push(json!({
                "id": id,
                "version": "",
                "source": "",
                "active": true,
            }));
        }
    }
    desired.sort_by(|a, b| {
        a["id"]
            .as_str()
            .unwrap_or_default()
            .cmp(b["id"].as_str().unwrap_or_default())
    });
    let desired_val =
        sanitize_value_paths(&json!({"schema_version": 1, "plugins": desired}), &path_ctx)?;
    files.insert(
        "gateway/plugins-desired.json".into(),
        String::from_utf8_lossy(&canonical_json_bytes(&desired_val)).into_owned(),
    );

    // 分类收集各业务域 plugin_settings
    let mut slot_by_plugin: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for info in &infos {
        slot_by_plugin.insert(
            info.id.clone(),
            info.slots.iter().map(|sl| sl.slot.clone()).collect(),
        );
    }
    let mut router_settings = BTreeMap::new();
    let mut provider_settings = BTreeMap::new();
    let mut mcp_settings = BTreeMap::new();
    let mut pipeline_settings = BTreeMap::new();
    let mut protocol_settings = BTreeMap::new();

    for (pid, mods) in &cfg.plugin_settings {
        let slots = slot_by_plugin.get(pid);
        let is_router = slots.is_some_and(|v| v.iter().any(|x| x == Slot::Router.as_str()))
            || pid.contains("router");
        let is_mcp =
            slots.is_some_and(|v| v.iter().any(|x| x == Slot::Mcp.as_str())) || pid.contains("mcp");
        let is_protocol = slots.is_some_and(|v| v.iter().any(|x| x == Slot::Protocol.as_str()))
            || pid.starts_with("protocol-");
        let is_pipeline = slots.is_some_and(|v| {
            v.iter()
                .any(|x| x == Slot::Middleware.as_str() || x == Slot::Observer.as_str())
        }) || pid.starts_with("middleware-")
            || pid.starts_with("observer-");

        if is_router {
            router_settings.insert(pid.clone(), mods.clone());
        } else if is_mcp {
            mcp_settings.insert(pid.clone(), mods.clone());
        } else if is_protocol {
            protocol_settings.insert(pid.clone(), mods.clone());
        } else if is_pipeline {
            pipeline_settings.insert(pid.clone(), mods.clone());
        } else {
            provider_settings.insert(pid.clone(), mods.clone());
        }
    }

    // 3. gateway/router.json（含 router 设置与安全域 Profile）
    let router_val = sanitize_value_paths(
        &json!({
            "schema_version": 1,
            "settings": router_settings,
            "zone_profiles": cfg.zone_profiles,
        }),
        &path_ctx,
    )?;
    files.insert(
        "gateway/router.json".into(),
        String::from_utf8_lossy(&canonical_json_bytes(&router_val)).into_owned(),
    );

    // 4. gateway/providers.json（供应商设置 + KeyPool 拓扑结构，严禁导出密文/明文 secret）
    let mut pools_topology: BTreeMap<String, BTreeMap<String, Value>> = BTreeMap::new();
    for (plugin_id, pools) in &cfg.keypools {
        let mut per_plugin = BTreeMap::new();
        for (pool_id, spec) in pools {
            let keys: Vec<Value> = spec
                .keys
                .iter()
                .map(|k| {
                    json!({
                        "id": k.id,
                        "label": k.label,
                        "weight": k.weight,
                        "priority": k.priority,
                    })
                })
                .collect();
            per_plugin.insert(
                pool_id.clone(),
                json!({
                    "strategy": spec.strategy,
                    "keys": keys,
                }),
            );
        }
        pools_topology.insert(plugin_id.clone(), per_plugin);
    }
    let providers_val = sanitize_value_paths(
        &json!({
            "schema_version": 1,
            "settings": provider_settings,
            "keypools": pools_topology,
            "granted_hosts": cfg.granted_hosts,
        }),
        &path_ctx,
    )?;
    files.insert(
        "gateway/providers.json".into(),
        String::from_utf8_lossy(&canonical_json_bytes(&providers_val)).into_owned(),
    );

    // 5. gateway/mcp.json（MCP 上游、WebSearch 搜索源与三维分配矩阵）
    let mcp_val = sanitize_value_paths(
        &json!({
            "schema_version": 1,
            "settings": mcp_settings,
        }),
        &path_ctx,
    )?;
    files.insert(
        "gateway/mcp.json".into(),
        String::from_utf8_lossy(&canonical_json_bytes(&mcp_val)).into_owned(),
    );

    // 6. gateway/pipeline.json（中间件/观察者编排与插件设置，12 规范 §5.1 + 13 规范 §3）
    if !pipeline_settings.is_empty() || !cfg.pipeline.is_empty() {
        let pipeline_val = sanitize_value_paths(
            &json!({
                "schema_version": 1,
                "pipeline": cfg.pipeline,
                "settings": pipeline_settings,
            }),
            &path_ctx,
        )?;
        files.insert(
            "gateway/pipeline.json".into(),
            String::from_utf8_lossy(&canonical_json_bytes(&pipeline_val)).into_owned(),
        );
    }

    // 6b. gateway/protocol.json（独占 protocol 槽位配置与插件设置，14 规范 §7.1）
    if !protocol_settings.is_empty() || !cfg.protocol.is_default() {
        let protocol_val = sanitize_value_paths(
            &json!({
                "schema_version": 1,
                "protocol": cfg.protocol,
                "settings": protocol_settings,
            }),
            &path_ctx,
        )?;
        files.insert(
            "gateway/protocol.json".into(),
            String::from_utf8_lossy(&canonical_json_bytes(&protocol_val)).into_owned(),
        );
    }

    // 7. gateway/peers-template.json（默认关闭；仅导出非敏感模板，绝不含 api_key）
    if sync_cfg.sync_peers_template {
        let peers_tpl: Vec<Value> = cfg
            .peers
            .iter()
            .map(|p| {
                json!({
                    "id": p.id,
                    "name": p.name,
                    "zone": p.zone,
                    "env": p.env,
                    "inference_url": p.inference_url,
                    "admin_url": p.admin_url,
                    "proxy": p.proxy,
                    "allow_insecure_http": p.allow_insecure_http,
                    "enabled": p.enabled,
                })
            })
            .collect();
        let peers_val =
            sanitize_value_paths(&json!({"schema_version": 1, "peers": peers_tpl}), &path_ctx)?;
        files.insert(
            "gateway/peers-template.json".into(),
            String::from_utf8_lossy(&canonical_json_bytes(&peers_val)).into_owned(),
        );
    }

    // 8. 可选内存凭据映射（绝不落临时文件；调用方负责用 SyncKey 加密）
    let mut secrets = BTreeMap::new();
    if include_secrets {
        for (plugin_id, pools) in &cfg.keypools {
            for pool_id in pools.keys() {
                let plain_keys = cfg
                    .pool_keys(&s.key, plugin_id, pool_id)
                    .map_err(|e| SyncError::DecryptFailed(e.to_string()))?;
                for pk in plain_keys {
                    secrets.insert(
                        format!("keypools/{plugin_id}/{pool_id}/key-{}", pk.id),
                        pk.secret,
                    );
                }
            }
        }
        if sync_cfg.sync_peers_template {
            for peer in &cfg.peers {
                if let Ok(plain) = cfg.peer_api_key(&s.key, &peer.id) {
                    secrets.insert(format!("peers/{}/api_key", peer.id), plain);
                }
            }
        }
    }

    Ok(SyncGatewaySnapshot { files, secrets })
}

/// 将规范 `gateway/*` 快照与已解密内存凭据导入本机 `zenpied`（严守单写者边界，保留本机 `instance_id` / `admin_keys` / `api_keys`）。
pub(crate) async fn import_gateway_snapshot(
    s: &Arc<Shared>,
    snapshot: &SyncGatewaySnapshot,
) -> Result<SyncImportResult, SyncError> {
    for rel in snapshot.files.keys() {
        if !rel.starts_with("gateway/") || is_hard_excluded(rel) {
            return Err(SyncError::ExcludedPath(rel.clone()));
        }
    }
    let path_ctx = PathContext::current(&s.dirs, None);
    let mut applied_files = Vec::new();
    let mut pending_install_plugins = Vec::new();
    let mut imported_secrets = 0usize;

    // 1. plugin-sources.toml（独立配置文件）
    if let Some(sources_toml) = snapshot.files.get("gateway/plugin-sources.toml") {
        atomic_write(&s.dirs.plugin_sources_path(), &normalize_lf(sources_toml))
            .map_err(|e| SyncError::Io(e.to_string()))?;
        applied_files.push("gateway/plugin-sources.toml".into());
    }

    // 预先解析所有 JSON，任一非法直接 fail-closed 拒绝，不落半截配置
    let parse_resolved = |rel: &str| -> Result<Option<Value>, SyncError> {
        let Some(raw) = snapshot.files.get(rel) else {
            return Ok(None);
        };
        let v: Value = serde_json::from_str(raw)
            .map_err(|e| SyncError::Invalid(format!("{rel} 不是合法 JSON：{e}")))?;
        Ok(Some(resolve_value_paths(&v, &path_ctx)?))
    };

    let desired_val = parse_resolved("gateway/plugins-desired.json")?;
    let router_val = parse_resolved("gateway/router.json")?;
    let providers_val = parse_resolved("gateway/providers.json")?;
    let mcp_val = parse_resolved("gateway/mcp.json")?;
    let pipeline_val = parse_resolved("gateway/pipeline.json")?;
    let parsed_pipeline: Option<PipelineConfigRecord> = match pipeline_val
        .as_ref()
        .and_then(|v| v.get("pipeline"))
    {
        Some(pv) => {
            let rec: PipelineConfigRecord = serde_json::from_value(pv.clone()).map_err(|e| {
                SyncError::Invalid(format!("gateway/pipeline.json 中 pipeline 字段非法：{e}"))
            })?;
            rec.validate()
                .map_err(|e| SyncError::Invalid(format!("gateway/pipeline.json 校验失败：{e}")))?;
            Some(rec)
        }
        None => None,
    };
    let protocol_val = parse_resolved("gateway/protocol.json")?;
    let parsed_protocol: Option<ProtocolConfigRecord> = match protocol_val
        .as_ref()
        .and_then(|v| v.get("protocol"))
    {
        Some(pv) => {
            let rec: ProtocolConfigRecord = serde_json::from_value(pv.clone()).map_err(|e| {
                SyncError::Invalid(format!("gateway/protocol.json 中 protocol 字段非法：{e}"))
            })?;
            rec.validate()
                .map_err(|e| SyncError::Invalid(format!("gateway/protocol.json 校验失败：{e}")))?;
            Some(rec)
        }
        None => None,
    };
    let peers_val = parse_resolved("gateway/peers-template.json")?;

    let installed_ids: BTreeSet<String> = s.plugin_infos().into_iter().map(|p| p.id).collect();

    s.mutate_config("sync.imported", |cfg| {
        // 2. router.json
        if let Some(v) = &router_val {
            merge_plugin_settings(cfg, v.get("settings"));
            if let Some(zps) = v.get("zone_profiles")
                && let Ok(parsed) = serde_json::from_value::<Vec<ZoneProfileRecord>>(zps.clone())
            {
                cfg.zone_profiles = parsed;
            }
            applied_files.push("gateway/router.json".into());
        }

        // 3. mcp.json
        if let Some(v) = &mcp_val {
            merge_plugin_settings(cfg, v.get("settings"));
            applied_files.push("gateway/mcp.json".into());
        }

        // 4. pipeline.json（含 middleware.* / observer.* 编排与插件设置）
        if let Some(v) = &pipeline_val {
            merge_plugin_settings(cfg, v.get("settings"));
            if let Some(rec) = &parsed_pipeline {
                cfg.pipeline = rec.clone();
            }
            applied_files.push("gateway/pipeline.json".into());
        }

        // 4b. protocol.json（含 protocol 转换配置与插件设置）
        if let Some(v) = &protocol_val {
            merge_plugin_settings(cfg, v.get("settings"));
            if let Some(rec) = &parsed_protocol {
                cfg.protocol = rec.clone();
            }
            applied_files.push("gateway/protocol.json".into());
        }

        // 5. providers.json + 可选 KeyPool 凭据用本机 MasterKey 重封装
        if let Some(v) = &providers_val {
            merge_plugin_settings(cfg, v.get("settings"));
            if let Some(grants) = v.get("granted_hosts").and_then(Value::as_object) {
                for (pid, arr) in grants {
                    let list: Vec<String> = arr
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect();
                    cfg.granted_hosts.insert(pid.clone(), list);
                }
            }
            if let Some(pools_obj) = v.get("keypools").and_then(Value::as_object) {
                for (plugin_id, pools_map) in pools_obj {
                    let Some(pools_map) = pools_map.as_object() else {
                        continue;
                    };
                    for (pool_id, spec_val) in pools_map {
                        let strategy: Strategy = spec_val
                            .get("strategy")
                            .cloned()
                            .and_then(|sv| serde_json::from_value(sv).ok())
                            .unwrap_or_default();
                        let entry = cfg
                            .keypools
                            .entry(plugin_id.clone())
                            .or_default()
                            .entry(pool_id.clone())
                            .or_insert_with(PoolSpec::default);
                        entry.strategy = strategy;

                        let existing_by_id: BTreeMap<u64, StoredKey> =
                            entry.keys.iter().map(|k| (k.id, k.clone())).collect();
                        let mut next_keys = Vec::new();
                        for k_val in spec_val
                            .get("keys")
                            .and_then(Value::as_array)
                            .into_iter()
                            .flatten()
                        {
                            let id = k_val.get("id").and_then(Value::as_u64).unwrap_or(0);
                            if id == 0 {
                                continue;
                            }
                            let label = k_val
                                .get("label")
                                .and_then(Value::as_str)
                                .unwrap_or_default()
                                .to_string();
                            let weight = k_val
                                .get("weight")
                                .and_then(Value::as_u64)
                                .unwrap_or(1)
                                .max(1) as u32;
                            let priority =
                                k_val.get("priority").and_then(Value::as_u64).unwrap_or(0) as u32;
                            let secret_path = format!("keypools/{plugin_id}/{pool_id}/key-{id}");
                            if let Some(plain_secret) = snapshot.secrets.get(&secret_path) {
                                let ctx = zenpie_core::config::key_context(plugin_id, pool_id, id);
                                let sealed = s
                                    .key
                                    .seal(&ctx, plain_secret.as_bytes())
                                    .map_err(|e| GatewayError::Config(e.to_string()))?;
                                next_keys.push(StoredKey {
                                    id,
                                    label,
                                    secret: sealed,
                                    weight,
                                    priority,
                                });
                                imported_secrets += 1;
                            } else if let Some(prev) = existing_by_id.get(&id) {
                                // 未同步密文时保留本机既有密文，只同步元数据与权重
                                next_keys.push(StoredKey {
                                    id,
                                    label,
                                    secret: prev.secret.clone(),
                                    weight,
                                    priority,
                                });
                            }
                        }
                        if !next_keys.is_empty() {
                            entry.keys = next_keys;
                        }
                    }
                }
            }
            applied_files.push("gateway/providers.json".into());
        }

        // 6. peers-template.json
        if let Some(v) = &peers_val {
            for p_val in v
                .get("peers")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                let Some(id) = p_val.get("id").and_then(Value::as_str) else {
                    continue;
                };
                let secret_key = format!("peers/{id}/api_key");
                let sealed_api_key = if let Some(plain) = snapshot.secrets.get(&secret_key) {
                    imported_secrets += 1;
                    Some(
                        GatewayConfig::seal_peer_api_key(&s.key, id, plain)
                            .map_err(|e| GatewayError::Config(e.to_string()))?,
                    )
                } else {
                    cfg.peers
                        .iter()
                        .find(|p| p.id == id)
                        .map(|p| p.api_key.clone())
                };
                let Some(api_key) = sealed_api_key else {
                    continue;
                };
                let rec = PeerRecord {
                    id: id.to_string(),
                    name: p_val
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or(id)
                        .to_string(),
                    zone: p_val
                        .get("zone")
                        .and_then(Value::as_str)
                        .unwrap_or("external")
                        .to_string(),
                    env: p_val.get("env").and_then(Value::as_str).map(str::to_string),
                    inference_url: p_val
                        .get("inference_url")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string(),
                    admin_url: p_val
                        .get("admin_url")
                        .and_then(Value::as_str)
                        .map(str::to_string),
                    api_key,
                    proxy: p_val
                        .get("proxy")
                        .and_then(Value::as_str)
                        .map(str::to_string),
                    extra_roots: Vec::new(),
                    allow_insecure_http: p_val
                        .get("allow_insecure_http")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                    enabled: p_val
                        .get("enabled")
                        .and_then(Value::as_bool)
                        .unwrap_or(true),
                };
                if let Some(slot) = cfg.peers.iter_mut().find(|p| p.id == id) {
                    *slot = rec;
                } else {
                    cfg.peers.push(rec);
                }
            }
            applied_files.push("gateway/peers-template.json".into());
        }

        // 7. plugins-desired.json（安全红线：不绕过 trust-ledger！已装插件加入 active_plugins 后由 Stage 2 停在 PendingConfirmation；未装插件记入 pending_install_plugins）
        if let Some(v) = &desired_val {
            for item in v
                .get("plugins")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                let Some(id) = item.get("id").and_then(Value::as_str) else {
                    continue;
                };
                let active = item.get("active").and_then(Value::as_bool).unwrap_or(false);
                if active {
                    if !cfg.active_plugins.iter().any(|p| p == id) {
                        cfg.active_plugins.push(id.to_string());
                    }
                    if !installed_ids.contains(id) {
                        pending_install_plugins.push(id.to_string());
                    }
                }
            }
            cfg.active_plugins.sort();
            cfg.active_plugins.dedup();
            applied_files.push("gateway/plugins-desired.json".into());
        }

        Ok(())
    })
    .map_err(|e| SyncError::Invalid(e.to_string()))?;

    s.rebuild_keypools()
        .map_err(|e| SyncError::Invalid(e.to_string()))?;
    s.refresh_plugins()
        .await
        .map_err(|e| SyncError::Invalid(e.to_string()))?;
    if parsed_pipeline.is_some() {
        s.pipeline.reconcile_observers(s).await;
        s.emit("pipeline.updated", json!({"source": "sync"}));
    }

    Ok(SyncImportResult {
        applied_files,
        pending_install_plugins,
        imported_secrets,
    })
}

fn merge_plugin_settings(cfg: &mut GatewayConfig, settings_val: Option<&Value>) {
    let Some(obj) = settings_val.and_then(Value::as_object) else {
        return;
    };
    for (plugin_id, mods_val) in obj {
        let Some(mods_obj) = mods_val.as_object() else {
            continue;
        };
        let entry = cfg.plugin_settings.entry(plugin_id.clone()).or_default();
        for (mod_id, val) in mods_obj {
            entry.insert(mod_id.clone(), val.clone());
        }
    }
}

// ------------------------------------------------------------------ 本机 local/* 规范导出/导入（严格不触碰原生 Agent 文件）

/// 导出本机 `local/profiles/*`、`local/agents-md/*` 与跨设备 `local/desktop-prefs.json`（硬排除窗口坐标）。
fn export_local_files(
    s: &Shared,
    sync_cfg: &SyncConfig,
    path_ctx: &PathContext,
) -> Result<BTreeMap<String, Vec<u8>>, SyncError> {
    let mut files = BTreeMap::new();
    let profiles_dir = s.dirs.profiles_dir();
    if profiles_dir.is_dir() {
        let global_path = profiles_dir.join("global.json");
        if global_path.is_file() {
            let raw = fs::read_to_string(&global_path).map_err(|e| SyncError::Io(e.to_string()))?;
            let val: Value = serde_json::from_str(&raw)
                .map_err(|e| SyncError::Invalid(format!("global.json 格式错误：{e}")))?;
            let clean = sanitize_value_paths(&val, path_ctx)?;
            files.insert(
                "local/profiles/global.json".into(),
                canonical_json_bytes(&clean),
            );
        }
        let projects_dir = profiles_dir.join("projects");
        if projects_dir.is_dir() {
            let mut entries: Vec<_> = fs::read_dir(&projects_dir)
                .map_err(|e| SyncError::Io(e.to_string()))?
                .flatten()
                .collect();
            entries.sort_by_key(|e| e.file_name());
            for entry in entries {
                let p = entry.path();
                if p.extension().and_then(|x| x.to_str()) != Some("json") {
                    continue;
                }
                let Some(fname) = p.file_name().and_then(|x| x.to_str()) else {
                    continue;
                };
                let raw = fs::read_to_string(&p).map_err(|e| SyncError::Io(e.to_string()))?;
                let val: Value = serde_json::from_str(&raw)
                    .map_err(|e| SyncError::Invalid(format!("{fname} 格式错误：{e}")))?;
                let clean = sanitize_value_paths(&val, path_ctx)?;
                files.insert(
                    format!("local/profiles/projects/{fname}"),
                    canonical_json_bytes(&clean),
                );
            }
        }
    }

    // 受管 AGENTS.md 全局与模板指令规则（13 规范 §3.1，统一 LF 换行；绝不直接读取/改写原生 Agent 文件）
    if sync_cfg.sync_agents_md {
        let global_agents = s.dirs.global_agents_md_path();
        if global_agents
            .symlink_metadata()
            .is_ok_and(|m| m.file_type().is_file())
        {
            let raw =
                fs::read_to_string(&global_agents).map_err(|e| SyncError::Io(e.to_string()))?;
            if !raw.trim().is_empty() {
                files.insert("local/agents-md/AGENTS.md".into(), normalize_lf(&raw));
            }
        }
        let agents_md_dir = s.dirs.agents_md_dir();
        if agents_md_dir.is_dir() {
            let mut entries: Vec<_> = fs::read_dir(&agents_md_dir)
                .map_err(|e| SyncError::Io(e.to_string()))?
                .flatten()
                .collect();
            entries.sort_by_key(|e| e.file_name());
            for entry in entries {
                if !entry.file_type().is_ok_and(|ft| ft.is_file()) {
                    continue;
                }
                let p = entry.path();
                let Some(fname) = p.file_name().and_then(|x| x.to_str()) else {
                    continue;
                };
                if !fname.ends_with(".md")
                    || fname.eq_ignore_ascii_case("AGENTS.md")
                    || fname.contains('/')
                    || fname.contains('\\')
                    || fname.contains("..")
                {
                    continue;
                }
                let raw = fs::read_to_string(&p).map_err(|e| SyncError::Io(e.to_string()))?;
                if !raw.trim().is_empty() {
                    files.insert(format!("local/agents-md/{fname}"), normalize_lf(&raw));
                }
            }
        }
    }

    // 跨设备桌面偏好（硬排除窗口坐标 { x, y, width, height }，13 规范 §3.2）
    if sync_cfg.sync_desktop_prefs {
        let desktop_path = s.dirs.desktop_config_path();
        if let Ok(raw) = fs::read_to_string(&desktop_path)
            && let Ok(Value::Object(map)) = serde_json::from_str::<Value>(&raw)
        {
            let mut safe = serde_json::Map::new();
            for key in ["theme", "sidebar_collapsed", "last_page", "preferred_scope"] {
                if let Some(v) = map.get(key) {
                    safe.insert(key.to_string(), v.clone());
                }
            }
            if !safe.is_empty() {
                files.insert(
                    "local/desktop-prefs.json".into(),
                    canonical_json_bytes(&Value::Object(safe)),
                );
            }
        }
    }
    Ok(files)
}

/// 导入 `local/*` 到 `~/.zenpie/config/`；若更新了 Profile 或 `AGENTS.md`，仅返回受影响 Agent id 列表标记为 `PendingSync`，
/// 绝不直接修改 `~/.claude` / `~/.codex` 等原生配置文件（13 规范 §3.2 / §6.2 / `E2E-SYNC-005`）。
fn import_local_files(
    s: &Shared,
    local_updates: &BTreeMap<String, Vec<u8>>,
    path_ctx: &PathContext,
) -> Result<(Vec<String>, Vec<String>), SyncError> {
    let mut applied = Vec::new();
    let mut pending_agents: BTreeSet<String> = BTreeSet::new();

    for (rel, bytes) in local_updates {
        if !rel.starts_with("local/") || is_hard_excluded(rel) {
            continue;
        }
        if rel == "local/profiles/global.json" {
            let val: Value = serde_json::from_slice(bytes)
                .map_err(|e| SyncError::Invalid(format!("{rel} 不是合法 JSON：{e}")))?;
            let resolved = resolve_value_paths(&val, path_ctx)?;
            let dest = s.dirs.profiles_dir().join("global.json");
            atomic_write(&dest, &canonical_json_bytes(&resolved))
                .map_err(|e| SyncError::Io(e.to_string()))?;
            collect_profile_agents(&resolved, &mut pending_agents);
            applied.push(rel.clone());
        } else if let Some(fname) = rel.strip_prefix("local/profiles/projects/") {
            if !fname.ends_with(".json") || fname.contains('/') || fname.contains("..") {
                return Err(SyncError::ExcludedPath(rel.clone()));
            }
            let val: Value = serde_json::from_slice(bytes)
                .map_err(|e| SyncError::Invalid(format!("{rel} 不是合法 JSON：{e}")))?;
            let resolved = resolve_value_paths(&val, path_ctx)?;
            let dest = s.dirs.profiles_dir().join("projects").join(fname);
            atomic_write(&dest, &canonical_json_bytes(&resolved))
                .map_err(|e| SyncError::Io(e.to_string()))?;
            collect_profile_agents(&resolved, &mut pending_agents);
            applied.push(rel.clone());
        } else if rel == "local/agents-md/AGENTS.md" {
            let text = std::str::from_utf8(bytes)
                .map_err(|e| SyncError::Invalid(format!("{rel} 不是有效 UTF-8 文本：{e}")))?;
            atomic_write(&s.dirs.global_agents_md_path(), &normalize_lf(text))
                .map_err(|e| SyncError::Io(e.to_string()))?;
            collect_installed_or_default_agents(s, &mut pending_agents);
            applied.push(rel.clone());
        } else if let Some(fname) = rel.strip_prefix("local/agents-md/") {
            if fname.is_empty()
                || !fname.ends_with(".md")
                || fname.eq_ignore_ascii_case("AGENTS.md")
                || fname.contains('/')
                || fname.contains('\\')
                || fname.contains("..")
            {
                return Err(SyncError::ExcludedPath(rel.clone()));
            }
            let text = std::str::from_utf8(bytes)
                .map_err(|e| SyncError::Invalid(format!("{rel} 不是有效 UTF-8 文本：{e}")))?;
            atomic_write(&s.dirs.agents_md_dir().join(fname), &normalize_lf(text))
                .map_err(|e| SyncError::Io(e.to_string()))?;
            collect_installed_or_default_agents(s, &mut pending_agents);
            applied.push(rel.clone());
        } else if rel == "local/desktop-prefs.json" {
            let val: Value = serde_json::from_slice(bytes)
                .map_err(|e| SyncError::Invalid(format!("{rel} 不是合法 JSON：{e}")))?;
            // 仅合并非坐标跨设备字段，保留本机窗口坐标不动
            let desktop_path = s.dirs.desktop_config_path();
            let mut current = fs::read_to_string(&desktop_path)
                .ok()
                .and_then(|t| serde_json::from_str::<Value>(&t).ok())
                .and_then(|v| v.as_object().cloned())
                .unwrap_or_default();
            if let Some(src) = val.as_object() {
                for key in ["theme", "sidebar_collapsed", "last_page", "preferred_scope"] {
                    if let Some(v) = src.get(key) {
                        current.insert(key.to_string(), v.clone());
                    }
                }
            }
            atomic_write(
                &desktop_path,
                &canonical_json_bytes(&Value::Object(current)),
            )
            .map_err(|e| SyncError::Io(e.to_string()))?;
            applied.push(rel.clone());
        }
    }
    Ok((applied, pending_agents.into_iter().collect()))
}

fn collect_installed_or_default_agents(s: &Shared, out: &mut BTreeSet<String>) {
    let mut found = false;
    if let Ok(entries) = fs::read_dir(s.dirs.plugins()) {
        for entry in entries.flatten() {
            let p = entry.path();
            if !p.is_dir() || !p.join("plugin.toml").is_file() {
                continue;
            }
            if let Some(name) = p.file_name().and_then(|n| n.to_str())
                && let Some(agent_id) = name.strip_prefix("agent-")
                && !agent_id.is_empty()
            {
                out.insert(agent_id.to_string());
                found = true;
            }
        }
    }
    if !found {
        for default_agent in ["claude", "codex"] {
            out.insert(default_agent.to_string());
        }
    }
}

fn collect_profile_agents(profile: &Value, out: &mut BTreeSet<String>) {
    if let Some(arr) = profile.get("agents").and_then(Value::as_array) {
        for a in arr {
            if let Some(id) = a.as_str()
                && !id.trim().is_empty()
            {
                out.insert(id.to_string());
            }
        }
    }
    if out.is_empty() {
        // 默认通知常见受管 Agent 待审阅 SyncPlan Diff
        for default_agent in ["claude", "codex"] {
            out.insert(default_agent.to_string());
        }
    }
}

// ------------------------------------------------------------------ 完整同步协调流程（Status / Fetch / Pull / Push / Resolve）

/// 组装本机全部受管文件（`gateway/*` + 可选 `local/*` + 可选 E2EE `secrets/secrets.enc.json`）。
fn build_local_tree(
    s: &Shared,
    sync_cfg: &SyncConfig,
    sync_key: Option<&SyncKey>,
    existing_remote_secrets: Option<&SecretsEnvelope>,
    include_local_domain: bool,
) -> Result<BTreeMap<String, Vec<u8>>, SyncError> {
    let path_ctx = PathContext::current(&s.dirs, None);
    let gw = export_gateway_snapshot(s, sync_cfg, sync_cfg.sync_secrets)?;
    let mut tree: BTreeMap<String, Vec<u8>> = gw
        .files
        .into_iter()
        .map(|(k, v)| (k, normalize_lf(&v)))
        .collect();

    if include_local_domain {
        let local = export_local_files(s, sync_cfg, &path_ctx)?;
        tree.extend(local);
    }

    if sync_cfg.sync_secrets {
        let key = sync_key.ok_or_else(|| {
            SyncError::DecryptFailed(
                "已开启凭据同步（sync_secrets = true），但本机未配置 SyncKey".into(),
            )
        })?;
        let envelope = SecretsEnvelope::seal_map(key, &gw.secrets, existing_remote_secrets)?;
        let val = serde_json::to_value(&envelope).map_err(|e| SyncError::Invalid(e.to_string()))?;
        tree.insert(
            "secrets/secrets.enc.json".into(),
            canonical_json_bytes(&val),
        );
    }

    Ok(tree)
}

fn parse_remote_secrets(
    remote: &BTreeMap<String, Vec<u8>>,
) -> Result<Option<SecretsEnvelope>, SyncError> {
    let Some(raw) = remote.get("secrets/secrets.enc.json") else {
        return Ok(None);
    };
    let env: SecretsEnvelope = serde_json::from_slice(raw)
        .map_err(|e| SyncError::DecryptFailed(format!("secrets/secrets.enc.json 格式损坏：{e}")))?;
    Ok(Some(env))
}

fn verify_and_open_remote_secrets(
    remote: &BTreeMap<String, Vec<u8>>,
    sync_cfg: &SyncConfig,
    sync_key: Option<&SyncKey>,
) -> Result<BTreeMap<String, String>, SyncError> {
    let Some(env) = parse_remote_secrets(remote)? else {
        return Ok(BTreeMap::new());
    };
    if !sync_cfg.sync_secrets {
        return Ok(BTreeMap::new());
    }
    let key = sync_key.ok_or_else(|| {
        SyncError::DecryptFailed("远端包含加密凭据且本机已开启 sync_secrets，但缺少 SyncKey".into())
    })?;
    if let Some(raw_manifest) = remote.get("manifest.json")
        && let Ok(manifest) = serde_json::from_slice::<SyncManifest>(raw_manifest)
        && let Some(expected_fp) = manifest.sync_key_fingerprint.as_deref()
    {
        key.verify_fingerprint(expected_fp)?;
    }
    env.open_map(key).map_err(SyncError::from)
}

fn has_local_domain_data(s: &Shared, sync_cfg: &SyncConfig) -> bool {
    s.dirs.profiles_dir().is_dir()
        || (sync_cfg.sync_desktop_prefs && s.dirs.desktop_config_path().is_file())
        || (sync_cfg.sync_agents_md
            && (s.dirs.global_agents_md_path().is_file() || s.dirs.agents_md_dir().is_dir()))
}

fn remote_has_enabled_local_domain(
    remote: &BTreeMap<String, Vec<u8>>,
    sync_cfg: &SyncConfig,
) -> bool {
    remote.keys().any(|k| {
        k.starts_with("local/profiles/")
            || (sync_cfg.sync_desktop_prefs && k == "local/desktop-prefs.json")
            || (sync_cfg.sync_agents_md && k.starts_with("local/agents-md/"))
    })
}

fn is_empty_default_local_file(rel: &str, bytes: &[u8]) -> bool {
    let Ok(v) = serde_json::from_slice::<Value>(bytes) else {
        return false;
    };
    let empty_obj = |k: &str| {
        v.get(k)
            .and_then(Value::as_object)
            .is_none_or(|m| m.is_empty())
    };
    let empty_arr = |k: &str| {
        v.get(k)
            .and_then(Value::as_array)
            .is_none_or(|a| a.is_empty())
    };
    match rel {
        "gateway/router.json" => empty_obj("settings") && empty_arr("zone_profiles"),
        "gateway/mcp.json" => empty_obj("settings"),
        "gateway/pipeline.json" => empty_obj("settings"),
        "gateway/providers.json" => {
            empty_obj("settings") && empty_obj("keypools") && empty_obj("granted_hosts")
        }
        "gateway/plugins-desired.json" => {
            v.get("plugins")
                .and_then(Value::as_array)
                .is_none_or(|arr| {
                    arr.iter()
                        .all(|p| !p.get("active").and_then(Value::as_bool).unwrap_or(false))
                })
        }
        "gateway/peers-template.json" => empty_arr("peers"),
        "secrets/secrets.enc.json" => empty_obj("entries"),
        _ => false,
    }
}

/// 首次接入已有仓库（`last_synced_commit.is_none()`）时，将本机仍处于“空白默认态”的文件视作与基线一致，
/// 避免新设备首次拉取把空配置误报为三方并发冲突；但若本机确有用户改动，仍严格保留冲突保护。
fn effective_base_hashes(
    state: &SyncState,
    local_files: &BTreeMap<String, Vec<u8>>,
) -> BTreeMap<String, String> {
    let mut base = state.base_hashes.clone();
    if state.last_synced_commit.is_none() {
        for (rel, bytes) in local_files {
            if !base.contains_key(rel) && is_empty_default_local_file(rel, bytes) {
                base.insert(rel.clone(), sha256_hex(bytes));
            }
        }
    }
    base
}

fn filter_remote_for_scope(
    remote: &BTreeMap<String, Vec<u8>>,
    include_local: bool,
    sync_cfg: &SyncConfig,
) -> BTreeMap<String, Vec<u8>> {
    remote
        .iter()
        .filter(|(k, _)| {
            if k.as_str() == "manifest.json" {
                return false;
            }
            if k.starts_with("local/") && !include_local {
                return false;
            }
            if k.as_str() == "local/desktop-prefs.json" && !sync_cfg.sync_desktop_prefs {
                return false;
            }
            if k.starts_with("local/agents-md/") && !sync_cfg.sync_agents_md {
                return false;
            }
            if k.as_str() == "gateway/peers-template.json" && !sync_cfg.sync_peers_template {
                return false;
            }
            if k.starts_with("secrets/") && !sync_cfg.sync_secrets {
                return false;
            }
            true
        })
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect()
}

/// 读取当前同步状态（不发起网络请求，首帧零阻塞）。
pub(crate) fn sync_status(s: &Shared) -> Result<SyncStatus, SyncError> {
    let cfg = SyncConfig::load(&s.dirs.sync_config_path())?;
    let state = SyncState::load(&s.dirs.sync_state_path());
    let key = load_sync_key(s).ok().flatten();
    let runner = build_git_runner(s, &cfg)?;
    let (git_available, git_version) = match runner.check_available() {
        Ok(v) => (true, Some(v)),
        Err(_) => (false, None),
    };

    let (local_ahead, remote_ahead, converged, conflicts) = if cfg.enabled {
        let remote_full = state
            .last_remote_commit
            .as_deref()
            .and_then(|c| runner.read_tree(&s.dirs.sync_repo_dir(), c).ok())
            .unwrap_or_default();
        let include_local =
            has_local_domain_data(s, &cfg) || remote_has_enabled_local_domain(&remote_full, &cfg);
        let existing_secrets = parse_remote_secrets(&remote_full).ok().flatten();
        let local_files = build_local_tree(
            s,
            &cfg,
            key.as_ref(),
            existing_secrets.as_ref(),
            include_local,
        )
        .unwrap_or_default();
        let remote_scoped = filter_remote_for_scope(&remote_full, include_local, &cfg);
        let eff_base = effective_base_hashes(&state, &local_files);
        let plan = compute_three_way(&eff_base, &local_files, &remote_scoped, &state.resolutions);
        let conflicts = plan.conflicts.iter().map(conflict_to_api).collect();
        (
            plan.local_ahead,
            plan.remote_ahead,
            plan.converged,
            conflicts,
        )
    } else {
        (
            Vec::new(),
            Vec::new(),
            Vec::new(),
            state
                .pending_conflicts
                .iter()
                .map(conflict_to_api)
                .collect(),
        )
    };

    Ok(SyncStatus {
        enabled: cfg.enabled,
        git_available,
        git_version,
        config: config_to_dto(&cfg, key.as_ref()),
        last_synced_commit: state.last_synced_commit,
        last_synced_at: state.last_synced_at,
        last_remote_commit: state.last_remote_commit,
        local_ahead,
        remote_ahead,
        converged,
        conflicts,
        pending_install_plugins: state.pending_install_plugins,
        pending_sync_agents: state.pending_sync_agents,
    })
}

/// 更新 `config/sync.toml` 与可选 `SyncKey`。
pub(crate) fn update_sync_config(
    s: &Shared,
    req: SyncConfigDto,
) -> Result<SyncConfigUpdateResponse, SyncError> {
    let mut cfg = SyncConfig::load(&s.dirs.sync_config_path())?;
    let prev_remote = cfg.remote_url.clone();
    let prev_branch = cfg.branch.clone();
    cfg.enabled = req.enabled;
    cfg.remote_url = req.remote_url.trim().to_string();
    if !req.branch.trim().is_empty() {
        cfg.branch = req.branch.trim().to_string();
    }
    if !req.device_name.trim().is_empty() {
        cfg.device_name = req.device_name.trim().to_string();
    }
    cfg.sync_secrets = req.sync_secrets;
    cfg.sync_peers_template = req.sync_peers_template;
    cfg.sync_desktop_prefs = req.sync_desktop_prefs;
    cfg.sync_agents_md = req.sync_agents_md;
    cfg.auto_fetch_interval_mins = req.auto_fetch_interval_mins;
    let proxy = req.proxy.trim();
    cfg.proxy = if proxy.is_empty() {
        "inherit".into()
    } else {
        proxy.to_string()
    };
    cfg.validate()?;

    let mut generated_sync_key = None;
    let mut active_key = load_sync_key(s)?;
    if let Some(phrase) = req
        .sync_key_phrase
        .as_deref()
        .filter(|p| !p.trim().is_empty())
    {
        let parsed = SyncKey::from_recovery_phrase(phrase)?;
        parsed.save_to_file(&s.dirs.sync_key_path())?;
        active_key = Some(parsed);
    } else if req.generate_sync_key {
        let fresh = SyncKey::generate()?;
        fresh.save_to_file(&s.dirs.sync_key_path())?;
        generated_sync_key = Some(fresh.to_recovery_phrase());
        active_key = Some(fresh);
    }

    cfg.save(&s.dirs.sync_config_path())?;
    // 切换仓库地址、分支或解绑清空仓库时，清理旧仓的基线哈希与残留冲突，避免跨仓误报三方冲突
    if prev_remote != cfg.remote_url || prev_branch != cfg.branch {
        let mut state = SyncState::load(&s.dirs.sync_state_path());
        state.last_synced_commit = None;
        state.last_synced_at = None;
        state.last_remote_commit = None;
        state.base_hashes.clear();
        state.pending_conflicts.clear();
        state.resolutions.clear();
        let _ = state.save(&s.dirs.sync_state_path());
    }
    s.emit("sync.status_changed", json!({"what": "config.updated"}));
    Ok(SyncConfigUpdateResponse {
        config: config_to_dto(&cfg, active_key.as_ref()),
        generated_sync_key,
    })
}

/// 只读 `git fetch` 并刷新三方哈希差异，绝不改写任何本地配置文件。
pub(crate) fn sync_fetch(s: &Shared) -> Result<SyncStatus, SyncError> {
    let _lock = SyncLock::try_acquire(&s.dirs.sync_lock_path())?;
    let cfg = SyncConfig::load(&s.dirs.sync_config_path())?;
    if !cfg.enabled || cfg.remote_url.trim().is_empty() {
        return Err(SyncError::NotConfigured);
    }
    let runner = build_git_runner(s, &cfg)?;
    let _ = runner.check_available()?;
    let repo_dir = s.dirs.sync_repo_dir();
    runner.ensure_worktree(&repo_dir, &cfg.remote_url, &cfg.branch)?;
    let remote_commit = runner.fetch(&repo_dir, &cfg.branch)?;

    let mut state = SyncState::load(&s.dirs.sync_state_path());
    state.last_remote_commit = remote_commit.clone();

    let key = load_sync_key(s)?;
    let remote_full = match &remote_commit {
        Some(c) => runner.read_tree(&repo_dir, c)?,
        None => BTreeMap::new(),
    };
    let include_local =
        has_local_domain_data(s, &cfg) || remote_has_enabled_local_domain(&remote_full, &cfg);
    let existing_secrets = parse_remote_secrets(&remote_full).ok().flatten();
    let local_files = build_local_tree(
        s,
        &cfg,
        key.as_ref(),
        existing_secrets.as_ref(),
        include_local,
    )?;
    let remote_scoped = filter_remote_for_scope(&remote_full, include_local, &cfg);
    let eff_base = effective_base_hashes(&state, &local_files);
    let plan = compute_three_way(&eff_base, &local_files, &remote_scoped, &state.resolutions);
    state.pending_conflicts = plan.conflicts;
    state.save(&s.dirs.sync_state_path())?;

    s.emit("sync.status_changed", json!({"what": "fetched"}));
    sync_status(s)
}

/// 预览或应用无冲突的远端变更（`apply = false` 仅预览，`apply = true` 导入并更新基线）。
pub(crate) async fn sync_pull(s: &Arc<Shared>, apply: bool) -> Result<SyncPullResult, SyncError> {
    let _lock = SyncLock::try_acquire(&s.dirs.sync_lock_path())?;
    let cfg = SyncConfig::load(&s.dirs.sync_config_path())?;
    if !cfg.enabled || cfg.remote_url.trim().is_empty() {
        return Err(SyncError::NotConfigured);
    }
    let runner = build_git_runner(s, &cfg)?;
    let _ = runner.check_available()?;
    let repo_dir = s.dirs.sync_repo_dir();
    runner.ensure_worktree(&repo_dir, &cfg.remote_url, &cfg.branch)?;
    let remote_commit = runner.fetch(&repo_dir, &cfg.branch)?;
    let remote_full = match &remote_commit {
        Some(c) => runner.read_tree(&repo_dir, c)?,
        None => BTreeMap::new(),
    };

    let key = load_sync_key(s)?;
    let include_local =
        has_local_domain_data(s, &cfg) || remote_has_enabled_local_domain(&remote_full, &cfg);
    let existing_secrets = parse_remote_secrets(&remote_full)?;
    let local_files = build_local_tree(
        s,
        &cfg,
        key.as_ref(),
        existing_secrets.as_ref(),
        include_local,
    )?;
    let remote_scoped = filter_remote_for_scope(&remote_full, include_local, &cfg);

    let mut state = SyncState::load(&s.dirs.sync_state_path());
    state.last_remote_commit = remote_commit.clone();

    // 在应用任何变更前优先校验 SyncKey 指纹与密文完整性（严格 fail-closed，13 规范 §4.2）
    let decrypted_secrets = if apply {
        verify_and_open_remote_secrets(&remote_full, &cfg, key.as_ref())?
    } else {
        BTreeMap::new()
    };

    let eff_base = effective_base_hashes(&state, &local_files);
    let plan = compute_three_way(&eff_base, &local_files, &remote_scoped, &state.resolutions);
    if !plan.conflicts.is_empty() {
        state.pending_conflicts = plan.conflicts.clone();
        state.save(&s.dirs.sync_state_path())?;
        return Ok(SyncPullResult {
            applied: false,
            commit: remote_commit,
            applied_files: Vec::new(),
            remote_ahead: plan.remote_ahead,
            conflicts: plan.conflicts.iter().map(conflict_to_api).collect(),
            pending_install_plugins: state.pending_install_plugins,
            pending_sync_agents: state.pending_sync_agents,
        });
    }

    if !apply {
        state.pending_conflicts.clear();
        state.save(&s.dirs.sync_state_path())?;
        return Ok(SyncPullResult {
            applied: false,
            commit: remote_commit,
            applied_files: Vec::new(),
            remote_ahead: plan.remote_ahead,
            conflicts: Vec::new(),
            pending_install_plugins: state.pending_install_plugins,
            pending_sync_agents: state.pending_sync_agents,
        });
    }

    let mut gw_files = BTreeMap::new();
    let mut local_updates = BTreeMap::new();
    for path in &plan.remote_ahead {
        if let Some(bytes) = remote_scoped.get(path) {
            if path.starts_with("gateway/") {
                gw_files.insert(path.clone(), String::from_utf8_lossy(bytes).into_owned());
            } else if path.starts_with("local/") {
                local_updates.insert(path.clone(), bytes.clone());
            }
        }
    }

    let mut applied_files = Vec::new();
    let mut pending_install_plugins = Vec::new();
    if !gw_files.is_empty() || !decrypted_secrets.is_empty() {
        let imp = import_gateway_snapshot(
            s,
            &SyncGatewaySnapshot {
                files: gw_files,
                secrets: decrypted_secrets,
            },
        )
        .await?;
        applied_files.extend(imp.applied_files);
        pending_install_plugins = imp.pending_install_plugins;
    }

    let path_ctx = PathContext::current(&s.dirs, None);
    let (local_applied, pending_sync_agents) = import_local_files(s, &local_updates, &path_ctx)?;
    applied_files.extend(local_applied);
    if remote_scoped.contains_key("secrets/secrets.enc.json")
        && plan
            .remote_ahead
            .iter()
            .any(|p| p == "secrets/secrets.enc.json")
    {
        applied_files.push("secrets/secrets.enc.json".into());
    }

    // 更新基线哈希：被采纳的 remote_ahead 与已收敛的 converged 推进到远端哈希
    for path in plan.remote_ahead.iter().chain(plan.converged.iter()) {
        if let Some(bytes) = remote_scoped.get(path) {
            state.base_hashes.insert(path.clone(), sha256_hex(bytes));
        } else {
            state.base_hashes.remove(path);
        }
        state.resolutions.remove(path);
    }
    state.pending_conflicts.clear();
    state.last_synced_commit = remote_commit.clone();
    state.last_synced_at = Some(now_unix_secs());
    state.pending_install_plugins = pending_install_plugins.clone();
    if !pending_sync_agents.is_empty() {
        let mut merged: BTreeSet<String> = state.pending_sync_agents.into_iter().collect();
        merged.extend(pending_sync_agents.clone());
        state.pending_sync_agents = merged.into_iter().collect();
    }
    state.save(&s.dirs.sync_state_path())?;
    s.emit("sync.status_changed", json!({"what": "pulled"}));

    Ok(SyncPullResult {
        applied: true,
        commit: remote_commit,
        applied_files,
        remote_ahead: plan.remote_ahead,
        conflicts: Vec::new(),
        pending_install_plugins,
        pending_sync_agents: state.pending_sync_agents,
    })
}

/// 规范导出并推送本地变更至远端仓库；遇非快进并发修改不同文件时自动无冲突合并，同文件冲突立即暂停。
pub(crate) async fn sync_push(
    s: &Arc<Shared>,
    message: Option<&str>,
) -> Result<SyncPushResult, SyncError> {
    let _lock = SyncLock::try_acquire(&s.dirs.sync_lock_path())?;
    let cfg = SyncConfig::load(&s.dirs.sync_config_path())?;
    if !cfg.enabled || cfg.remote_url.trim().is_empty() {
        return Err(SyncError::NotConfigured);
    }
    let runner = build_git_runner(s, &cfg)?;
    let _ = runner.check_available()?;
    let repo_dir = s.dirs.sync_repo_dir();
    runner.ensure_worktree(&repo_dir, &cfg.remote_url, &cfg.branch)?;

    let key = load_sync_key(s)?;
    let include_local = has_local_domain_data(s, &cfg);
    let mut state = SyncState::load(&s.dirs.sync_state_path());

    for _attempt in 0..3 {
        let remote_commit = runner.fetch(&repo_dir, &cfg.branch)?;
        state.last_remote_commit = remote_commit.clone();
        let remote_full = match &remote_commit {
            Some(c) => runner.read_tree(&repo_dir, c)?,
            None => BTreeMap::new(),
        };
        let existing_secrets = parse_remote_secrets(&remote_full)?;
        let local_files = build_local_tree(
            s,
            &cfg,
            key.as_ref(),
            existing_secrets.as_ref(),
            include_local,
        )?;
        let remote_scoped = filter_remote_for_scope(&remote_full, include_local, &cfg);
        let eff_base = effective_base_hashes(&state, &local_files);
        let plan = compute_three_way(&eff_base, &local_files, &remote_scoped, &state.resolutions);

        if !plan.conflicts.is_empty() {
            state.pending_conflicts = plan.conflicts.clone();
            state.save(&s.dirs.sync_state_path())?;
            return Ok(SyncPushResult {
                pushed: false,
                commit: remote_commit,
                pushed_files: Vec::new(),
                auto_merged_remote_files: Vec::new(),
                conflicts: plan.conflicts.iter().map(conflict_to_api).collect(),
            });
        }

        // 若远端在其他互不冲突的文件上领先，先安全合并导入本机，再合并进本次提交（13 规范 §6.2）
        let mut auto_merged = Vec::new();
        if !plan.remote_ahead.is_empty() {
            let decrypted = verify_and_open_remote_secrets(&remote_full, &cfg, key.as_ref())?;
            let mut gw_in = BTreeMap::new();
            let mut local_in = BTreeMap::new();
            for p in &plan.remote_ahead {
                if let Some(b) = remote_scoped.get(p) {
                    if p.starts_with("gateway/") {
                        gw_in.insert(p.clone(), String::from_utf8_lossy(b).into_owned());
                    } else if p.starts_with("local/") {
                        local_in.insert(p.clone(), b.clone());
                    }
                }
            }
            if !gw_in.is_empty() || !decrypted.is_empty() {
                let _ = import_gateway_snapshot(
                    s,
                    &SyncGatewaySnapshot {
                        files: gw_in,
                        secrets: decrypted,
                    },
                )
                .await?;
            }
            if !local_in.is_empty() {
                let path_ctx = PathContext::current(&s.dirs, None);
                let _ = import_local_files(s, &local_in, &path_ctx)?;
            }
            auto_merged = plan.remote_ahead.clone();
        }

        // 构造待写入仓库的完整合并视图：保留远端非本机管辖子树（例如无头模式保留 local/）
        let mut merged_files = remote_full.clone();
        let mut deleted_paths = Vec::new();
        for path in &plan.local_ahead {
            if let Some(bytes) = local_files.get(path) {
                merged_files.insert(path.clone(), bytes.clone());
            } else {
                merged_files.remove(path);
                deleted_paths.push(path.clone());
            }
        }
        // 若远端为空仓或首次推送，确保所有当前 local_files 都包含在内
        if remote_commit.is_none() {
            for (k, v) in &local_files {
                merged_files.insert(k.clone(), v.clone());
            }
        }

        // 只有在有本机领先文件或首次初始化仓时才写 manifest 并提交推送
        if plan.local_ahead.is_empty() && remote_commit.is_some() {
            for (k, v) in &remote_scoped {
                state.base_hashes.insert(k.clone(), sha256_hex(v));
            }
            state.pending_conflicts.clear();
            state.resolutions.clear();
            state.last_synced_commit = remote_commit.clone();
            state.last_synced_at = Some(now_unix_secs());
            state.save(&s.dirs.sync_state_path())?;
            return Ok(SyncPushResult {
                pushed: false,
                commit: remote_commit,
                pushed_files: Vec::new(),
                auto_merged_remote_files: auto_merged,
                conflicts: Vec::new(),
            });
        }

        let manifest = SyncManifest {
            schema_version: 1,
            format: "zenpie-sync".into(),
            sync_key_fingerprint: cfg
                .sync_secrets
                .then(|| key.as_ref().map(SyncKey::fingerprint))
                .flatten(),
            last_device: cfg.device_name.clone(),
            updated_at: now_unix_secs(),
        };
        let manifest_val =
            serde_json::to_value(&manifest).map_err(|e| SyncError::Invalid(e.to_string()))?;
        merged_files.insert("manifest.json".into(), canonical_json_bytes(&manifest_val));

        let commit_msg = message
            .filter(|m| !m.trim().is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| format!("sync: update from {}", cfg.device_name));

        match runner.commit_and_push(
            &repo_dir,
            &cfg.branch,
            remote_commit.as_deref(),
            &merged_files,
            &deleted_paths,
            &commit_msg,
        ) {
            Ok(new_commit) => {
                // 更新基线哈希（只记录受管域）
                let final_scoped = filter_remote_for_scope(&merged_files, include_local, &cfg);
                state.base_hashes = final_scoped
                    .iter()
                    .map(|(k, v)| (k.clone(), sha256_hex(v)))
                    .collect();
                state.pending_conflicts.clear();
                state.resolutions.clear();
                state.last_synced_commit = Some(new_commit.clone());
                state.last_remote_commit = Some(new_commit.clone());
                state.last_synced_at = Some(now_unix_secs());
                state.save(&s.dirs.sync_state_path())?;
                s.emit(
                    "sync.status_changed",
                    json!({"what": "pushed", "commit": new_commit}),
                );
                return Ok(SyncPushResult {
                    pushed: true,
                    commit: Some(new_commit),
                    pushed_files: plan.local_ahead,
                    auto_merged_remote_files: auto_merged,
                    conflicts: Vec::new(),
                });
            }
            Err(SyncError::NonFastForward) => {
                // 并发推送碰撞：自动循环重拉并重跑三方判定
                continue;
            }
            Err(e) => return Err(e),
        }
    }

    Err(SyncError::NonFastForward)
}

/// 逐项记录冲突裁决（`keep_local` / `accept_remote`），严禁盲目全覆盖。
pub(crate) async fn sync_resolve(
    s: &Arc<Shared>,
    path: &str,
    choice: SyncResolutionChoice,
) -> Result<SyncStatus, SyncError> {
    let _lock = SyncLock::try_acquire(&s.dirs.sync_lock_path())?;
    let trimmed = path.trim();
    if trimmed.is_empty() || is_hard_excluded(trimmed) {
        return Err(SyncError::ExcludedPath(trimmed.to_string()));
    }
    let mut state = SyncState::load(&s.dirs.sync_state_path());
    if !state.pending_conflicts.iter().any(|c| c.path == trimmed) {
        return Err(SyncError::Invalid(format!(
            "路径 `{trimmed}` 不在当前待裁决冲突列表中"
        )));
    }
    let res = match choice {
        SyncResolutionChoice::AcceptRemote => ConflictResolution::AcceptRemote,
        SyncResolutionChoice::KeepLocal | _ => ConflictResolution::KeepLocal,
    };
    state.resolutions.insert(trimmed.to_string(), res);
    state.pending_conflicts.retain(|c| c.path != trimmed);
    state.save(&s.dirs.sync_state_path())?;
    s.emit(
        "sync.status_changed",
        json!({"what": "resolved", "path": trimmed}),
    );
    sync_status(s)
}

// ------------------------------------------------------------------ Axum HTTP 处理器

async fn api_status(State(s): State<Arc<Shared>>) -> Result<Json<SyncStatus>, AdminError> {
    sync_status(&s).map(Json).map_err(sync_err_to_admin)
}

async fn api_put_config(
    State(s): State<Arc<Shared>>,
    Json(req): Json<SyncConfigDto>,
) -> Result<Json<SyncConfigUpdateResponse>, AdminError> {
    update_sync_config(&s, req)
        .map(Json)
        .map_err(sync_err_to_admin)
}

#[derive(Deserialize, Default)]
struct ExportQuery {
    #[serde(default)]
    include_secrets: bool,
}

async fn api_export(
    State(s): State<Arc<Shared>>,
    Query(q): Query<ExportQuery>,
) -> Result<Json<SyncGatewaySnapshot>, AdminError> {
    let cfg = SyncConfig::load(&s.dirs.sync_config_path()).map_err(sync_err_to_admin)?;
    export_gateway_snapshot(&s, &cfg, q.include_secrets)
        .map(Json)
        .map_err(sync_err_to_admin)
}

async fn api_import(
    State(s): State<Arc<Shared>>,
    Json(req): Json<SyncGatewaySnapshot>,
) -> Result<Json<SyncImportResult>, AdminError> {
    import_gateway_snapshot(&s, &req)
        .await
        .map(Json)
        .map_err(sync_err_to_admin)
}

async fn api_fetch(State(s): State<Arc<Shared>>) -> Result<Json<SyncStatus>, AdminError> {
    sync_fetch(&s).map(Json).map_err(sync_err_to_admin)
}

async fn api_pull(
    State(s): State<Arc<Shared>>,
    Json(req): Json<SyncPullRequest>,
) -> Result<Json<SyncPullResult>, AdminError> {
    sync_pull(&s, req.apply)
        .await
        .map(Json)
        .map_err(sync_err_to_admin)
}

async fn api_push(
    State(s): State<Arc<Shared>>,
    Json(req): Json<SyncPushRequest>,
) -> Result<Json<SyncPushResult>, AdminError> {
    sync_push(&s, req.message.as_deref())
        .await
        .map(Json)
        .map_err(sync_err_to_admin)
}

async fn api_resolve(
    State(s): State<Arc<Shared>>,
    Json(req): Json<SyncResolveRequest>,
) -> Result<Json<SyncStatus>, AdminError> {
    sync_resolve(&s, &req.path, req.choice)
        .await
        .map(Json)
        .map_err(sync_err_to_admin)
}

/// 后台周期性只读 `git fetch` 轮询（仅提示，绝不静默改写本地配置，13 规范 §1.2 红线 6）。
pub(crate) async fn background_fetch_loop(s: Arc<Shared>) {
    let stop = super::shutdown_signal(Arc::clone(&s));
    tokio::pin!(stop);
    let mut tick = tokio::time::interval(std::time::Duration::from_secs(60));
    tick.tick().await;
    let mut elapsed_mins: u32 = 0;
    loop {
        tokio::select! {
            () = &mut stop => break,
            _ = tick.tick() => {
                let Ok(cfg) = SyncConfig::load(&s.dirs.sync_config_path()) else {
                    continue;
                };
                if !cfg.enabled || cfg.remote_url.trim().is_empty() || cfg.auto_fetch_interval_mins == 0 {
                    elapsed_mins = 0;
                    continue;
                }
                elapsed_mins = elapsed_mins.saturating_add(1);
                if elapsed_mins >= cfg.auto_fetch_interval_mins {
                    elapsed_mins = 0;
                    let shared = Arc::clone(&s);
                    let _ = tokio::task::spawn_blocking(move || sync_fetch(&shared)).await;
                }
            }
        }
    }
}

/// 供单元测试检查默认配置目录的空检查辅助。
#[allow(dead_code)]
pub(crate) fn is_valid_profile_dir(path: &Path) -> bool {
    path.is_dir()
}
