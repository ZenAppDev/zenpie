//! 网关规范配置快照（`gateway/*`）导出与单写者安全导入实现。

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::sync::Arc;

use serde_json::{Value, json};
use zenpie_api::{SyncGatewaySnapshot, SyncImportResult};
use zenpie_core::Strategy;
use zenpie_core::config::{
    GatewayConfig, PeerRecord, PipelineConfigRecord, PoolSpec, ProtocolConfigRecord, StoredKey,
    ZoneProfileRecord,
};
use zenpie_host::Slot;
use zenpie_x::atomic_write;
use zenpie_x::sync::{
    PathContext, SyncConfig, SyncError, canonical_json_bytes, is_hard_excluded, normalize_lf,
    resolve_value_paths, sanitize_value_paths,
};

use crate::gateway::{GatewayError, Shared};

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
    let sources_path = s.dirs.plugin_sources_path();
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
