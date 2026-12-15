//! 网关规范配置快照（`gateway/*`）导出与单写者安全导入实现。

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::sync::Arc;

use serde_json::{Value, json};
use zenpie_api::{PluginState, SyncGatewaySnapshot, SyncImportResult};
use zenpie_core::Strategy;
use zenpie_core::config::{
    GatewayConfig, ModelPolicyConfig, PeerRecord, PipelineConfigRecord, PoolSpec,
    ProtocolConfigRecord, ProviderModelSelection, StoredKey, WebSearchMode, ZoneProfileRecord,
};
use zenpie_core::router::RouterConfig;
use zenpie_host::{Candidate, Slot, TrustLedger, digest_dir, scan_root};
use zenpie_x::sync::{
    PathContext, SyncConfig, SyncError, canonical_json_bytes, is_hard_excluded, normalize_lf,
    resolve_value_paths, sanitize_value_paths,
};
use zenpie_x::{atomic_write, atomic_write_restricted};

use crate::gateway::{GatewayError, Shared};

/// 导出 `gateway/*` 规范快照（及可选内存凭据映射）；绝对过滤硬排除资产。
pub(crate) fn export_gateway_snapshot(
    s: &Shared,
    sync_cfg: &SyncConfig,
    include_secrets: bool,
) -> Result<SyncGatewaySnapshot, SyncError> {
    export_gateway_snapshot_with_pending(s, sync_cfg, include_secrets, &[])
}

/// 导出 `gateway/*` 规范快照，并将尚未在本机确认的远端 `pending_agent_active` 保留在期望清单中。
pub(crate) fn export_gateway_snapshot_with_pending(
    s: &Shared,
    sync_cfg: &SyncConfig,
    include_secrets: bool,
    pending_agent_active: &[String],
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
    let agent_active_path = s.dirs.data.join("agent-active.json");
    let mut agent_active_set: BTreeSet<String> = match fs::read_to_string(&agent_active_path) {
        Ok(raw) => serde_json::from_str::<BTreeSet<String>>(&raw)
            .map_err(|e| SyncError::Invalid(format!("agent-active.json 格式错误：{e}")))?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => BTreeSet::new(),
        Err(e) => return Err(SyncError::Io(e.to_string())),
    };
    for id in pending_agent_active {
        let trimmed = id.trim();
        if !trimmed.is_empty() {
            agent_active_set.insert(trimmed.to_string());
        }
    }
    let agent_active: Vec<String> = agent_active_set.into_iter().collect();
    let desired_val = sanitize_value_paths(
        &json!({
            "schema_version": 1,
            "plugins": desired,
            "agent_active": agent_active,
        }),
        &path_ctx,
    )?;
    files.insert(
        "gateway/plugins-desired.json".into(),
        String::from_utf8_lossy(&canonical_json_bytes(&desired_val)).into_owned(),
    );

    // 分类收集各业务域 plugin_settings：优先运行时已加载槽位，缺省时从磁盘清单解析，不按插件 ID 猜测
    let mut slot_by_plugin: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for info in &infos {
        slot_by_plugin.insert(
            info.id.clone(),
            info.slots.iter().map(|sl| sl.slot.clone()).collect(),
        );
    }
    let missing_any = cfg
        .plugin_settings
        .keys()
        .any(|pid| !slot_by_plugin.contains_key(pid));
    if missing_any {
        let disk_scan = scan_root(&s.dirs.plugins(), &zenpie_host::HostPolicy::default());
        for cand in disk_scan.plugins {
            slot_by_plugin
                .entry(cand.manifest.id.clone())
                .or_insert_with(|| {
                    cand.manifest
                        .modules
                        .iter()
                        .map(|m| m.slot.as_str().to_string())
                        .collect()
                });
        }
    }
    let mut router_settings = BTreeMap::new();
    let mut provider_settings = BTreeMap::new();
    let mut mcp_settings = BTreeMap::new();
    let mut pipeline_settings = BTreeMap::new();
    let mut protocol_settings = BTreeMap::new();

    for (pid, mods) in &cfg.plugin_settings {
        let slots = slot_by_plugin.get(pid);
        let is_router = slots.is_some_and(|v| v.iter().any(|x| x == Slot::Router.as_str()));
        let is_mcp = slots.is_some_and(|v| v.iter().any(|x| x == Slot::Mcp.as_str()));
        let is_protocol = slots.is_some_and(|v| v.iter().any(|x| x == Slot::Protocol.as_str()));
        let is_pipeline = slots.is_some_and(|v| {
            v.iter()
                .any(|x| x == Slot::Middleware.as_str() || x == Slot::Observer.as_str())
        });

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

    // 3. gateway/router.json（含内建路由规则、router 插件设置与安全域 Profile）
    let router_val = sanitize_value_paths(
        &json!({
            "schema_version": 1,
            "router": cfg.router,
            "settings": router_settings,
            "zone_profiles": cfg.zone_profiles,
        }),
        &path_ctx,
    )?;
    files.insert(
        "gateway/router.json".into(),
        String::from_utf8_lossy(&canonical_json_bytes(&router_val)).into_owned(),
    );

    // 3b. gateway/policy.json（全局/按 Agent 模型策略与推理期联网搜索策略）
    let policy_val = sanitize_value_paths(
        &json!({
            "schema_version": 1,
            "model_policy": cfg.model_policy,
            "web_search_mode": cfg.web_search_mode,
            "provider_web_search_modes": cfg.provider_web_search_modes,
        }),
        &path_ctx,
    )?;
    files.insert(
        "gateway/policy.json".into(),
        String::from_utf8_lossy(&canonical_json_bytes(&policy_val)).into_owned(),
    );

    // 4. gateway/providers.json（供应商设置 + KeyPool 拓扑结构 + 模型可见性，严禁导出密文/明文 secret）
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
            "model_visibility": cfg.model_visibility,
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

    // 6. gateway/pipeline.json（中间件/观察者编排与插件设置，10-middleware-and-observer.md + 11-cross-device-sync.md 的「规则」一节）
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

    // 6b. gateway/protocol.json（独占 protocol 槽位配置与插件设置，12-protocol-translation.md）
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
            let desktop_nodes_path = s.dirs.data.join("desktop-nodes.json");
            for (id, plain) in read_desktop_node_admin_keys(&desktop_nodes_path)? {
                secrets.insert(format!("desktop_nodes/{id}/admin_key"), plain);
            }
        }
    }

    Ok(SyncGatewaySnapshot { files, secrets })
}

pub(super) fn read_desktop_node_admin_keys(
    path: &std::path::Path,
) -> Result<BTreeMap<String, String>, SyncError> {
    let mut out = BTreeMap::new();
    if !path.is_file() {
        return Ok(out);
    }
    let raw = fs::read_to_string(path).map_err(|e| SyncError::Io(e.to_string()))?;
    let items = serde_json::from_str::<Value>(&raw)
        .map_err(|e| SyncError::Invalid(format!("desktop-nodes.json 格式错误：{e}")))?;
    if let Some(arr) = items.as_array() {
        for item in arr {
            if let (Some(id), Some(plain)) = (
                item.get("id").and_then(Value::as_str),
                item.get("admin_key").and_then(Value::as_str),
            ) && !id.trim().is_empty()
                && !plain.trim().is_empty()
            {
                out.insert(id.to_string(), plain.to_string());
            }
        }
    }
    Ok(out)
}

/// 将规范 `gateway/*` 快照与已解密内存凭据导入本机 `zenpie` 网关（严守单写者边界，保留本机 `instance_id` / `admin_keys` / `api_keys`）。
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

    // 预先解析所有 JSON，任一非法直接 fail-closed 拒绝，不落半截配置（含 plugin-sources.toml）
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
    let parsed_router: Option<RouterConfig> =
        match router_val.as_ref().and_then(|v| v.get("router")) {
            Some(rv) if !rv.is_null() => {
                let rec: RouterConfig = serde_json::from_value(rv.clone()).map_err(|e| {
                    SyncError::Invalid(format!("gateway/router.json 中 router 字段非法：{e}"))
                })?;
                Some(rec)
            }
            _ => None,
        };
    let policy_val = parse_resolved("gateway/policy.json")?;
    let parsed_model_policy: Option<ModelPolicyConfig> =
        match policy_val.as_ref().and_then(|v| v.get("model_policy")) {
            Some(mv) if !mv.is_null() => {
                let rec: ModelPolicyConfig = serde_json::from_value(mv.clone()).map_err(|e| {
                    SyncError::Invalid(format!("gateway/policy.json 中 model_policy 字段非法：{e}"))
                })?;
                Some(rec.normalized())
            }
            _ => None,
        };
    let parsed_web_search_mode: Option<WebSearchMode> =
        match policy_val.as_ref().and_then(|v| v.get("web_search_mode")) {
            Some(wv) if !wv.is_null() => {
                let mode: WebSearchMode = serde_json::from_value(wv.clone()).map_err(|e| {
                    SyncError::Invalid(format!(
                        "gateway/policy.json 中 web_search_mode 字段非法：{e}"
                    ))
                })?;
                Some(mode)
            }
            _ => None,
        };
    let parsed_provider_ws_modes: Option<BTreeMap<String, WebSearchMode>> = match policy_val
        .as_ref()
        .and_then(|v| v.get("provider_web_search_modes"))
    {
        Some(pv) if !pv.is_null() => {
            let modes: BTreeMap<String, WebSearchMode> = serde_json::from_value(pv.clone())
                .map_err(|e| {
                    SyncError::Invalid(format!(
                        "gateway/policy.json 中 provider_web_search_modes 字段非法：{e}"
                    ))
                })?;
            Some(modes)
        }
        _ => None,
    };
    let providers_val = parse_resolved("gateway/providers.json")?;
    let parsed_model_visibility: Option<BTreeMap<String, ProviderModelSelection>> =
        match providers_val
            .as_ref()
            .and_then(|v| v.get("model_visibility"))
        {
            Some(vv) if !vv.is_null() => {
                let raw_map: BTreeMap<String, ProviderModelSelection> =
                    serde_json::from_value(vv.clone()).map_err(|e| {
                        SyncError::Invalid(format!(
                            "gateway/providers.json 中 model_visibility 字段非法：{e}"
                        ))
                    })?;
                let normalized = raw_map
                    .into_iter()
                    .filter_map(|(k, sel)| {
                        let norm = sel.normalized();
                        (!norm.is_default()).then_some((k, norm))
                    })
                    .collect();
                Some(normalized)
            }
            _ => None,
        };
    let parsed_agent_active: Option<Vec<String>> =
        match desired_val.as_ref().and_then(|v| v.get("agent_active")) {
            Some(av) if !av.is_null() => {
                let ids: Vec<String> = serde_json::from_value(av.clone()).map_err(|e| {
                    SyncError::Invalid(format!(
                        "gateway/plugins-desired.json 中 agent_active 字段非法：{e}"
                    ))
                })?;
                Some(ids)
            }
            _ => None,
        };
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

    // 全部 JSON 校验通过后再落盘独立配置文件 plugin-sources.toml（保持 fail-closed）
    if let Some(sources_toml) = snapshot.files.get("gateway/plugin-sources.toml") {
        atomic_write(&s.dirs.plugin_sources_path(), &normalize_lf(sources_toml))
            .map_err(|e| SyncError::Io(e.to_string()))?;
        applied_files.push("gateway/plugin-sources.toml".into());
    }

    let installed_ids: BTreeSet<String> = s.plugin_infos().into_iter().map(|p| p.id).collect();

    s.mutate_config("sync.imported", |cfg| {
        // 2. router.json
        if let Some(v) = &router_val {
            merge_plugin_settings(cfg, v.get("settings"));
            if let Some(rec) = &parsed_router {
                cfg.router = rec.clone();
            }
            if let Some(zps) = v.get("zone_profiles")
                && let Ok(parsed) = serde_json::from_value::<Vec<ZoneProfileRecord>>(zps.clone())
            {
                cfg.zone_profiles = parsed;
            }
            applied_files.push("gateway/router.json".into());
        }

        // 2b. policy.json
        if policy_val.is_some() {
            if let Some(mp) = &parsed_model_policy {
                cfg.model_policy = mp.clone();
            }
            if let Some(ws) = parsed_web_search_mode {
                cfg.web_search_mode = ws;
            }
            if let Some(pws) = &parsed_provider_ws_modes {
                cfg.provider_web_search_modes = pws.clone();
            }
            applied_files.push("gateway/policy.json".into());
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
            if let Some(vis) = &parsed_model_visibility {
                cfg.model_visibility = vis.clone();
            }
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
        } else if !snapshot.secrets.is_empty() {
            // 仅同步 secrets.enc.json（如密钥轮换或 OAuth 刷新）时直接用本机 MasterKey 原地更新既有 KeyPool 密文
            for (plugin_id, pools_map) in &mut cfg.keypools {
                for (pool_id, spec) in pools_map {
                    for stored in &mut spec.keys {
                        let secret_path =
                            format!("keypools/{plugin_id}/{pool_id}/key-{}", stored.id);
                        if let Some(plain_secret) = snapshot.secrets.get(&secret_path) {
                            let ctx =
                                zenpie_core::config::key_context(plugin_id, pool_id, stored.id);
                            stored.secret = s
                                .key
                                .seal(&ctx, plain_secret.as_bytes())
                                .map_err(|e| GatewayError::Config(e.to_string()))?;
                            imported_secrets += 1;
                        }
                    }
                }
            }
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
        } else if !snapshot.secrets.is_empty() {
            // 仅同步 secrets.enc.json 时原地更新既有 Peer 的 API Key 密文
            for peer in &mut cfg.peers {
                let secret_key = format!("peers/{}/api_key", peer.id);
                if let Some(plain) = snapshot.secrets.get(&secret_key) {
                    peer.api_key = GatewayConfig::seal_peer_api_key(&s.key, &peer.id, plain)
                        .map_err(|e| GatewayError::Config(e.to_string()))?;
                    imported_secrets += 1;
                }
            }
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

    // 本机 Agent / Skills 插件激活清单（绝不绕过 agent-trust-ledger.toml：仅已安装且受信任者写入 agent-active.json，其余加入 pending_install_plugins）
    if let Some(agent_active_ids) = &parsed_agent_active {
        let trusted_local = trusted_local_plugin_ids(s)?;
        let mut next_active = BTreeSet::new();
        for raw_id in agent_active_ids {
            let id = raw_id.trim();
            if id.is_empty() {
                continue;
            }
            if trusted_local.contains(id) {
                next_active.insert(id.to_string());
            } else {
                pending_install_plugins.push(id.to_string());
            }
        }
        let agent_active_path = s.dirs.data.join("agent-active.json");
        if !next_active.is_empty() || agent_active_path.is_file() {
            let bytes = serde_json::to_vec_pretty(&next_active)
                .map_err(|e| SyncError::Invalid(e.to_string()))?;
            atomic_write_restricted(&agent_active_path, &bytes)
                .map_err(|e| SyncError::Io(e.to_string()))?;
        }
    }

    // 将同步解密的桌面端远程服务器管理密钥直接写回 desktop-nodes.json（0600 普通文件，零 OS 钥匙串）
    let mut imported_desktop_keys: BTreeMap<String, String> = BTreeMap::new();
    for (secret_path, plain) in &snapshot.secrets {
        if let Some(node_id) = secret_path
            .strip_prefix("desktop_nodes/")
            .and_then(|r| r.strip_suffix("/admin_key"))
            && !node_id.trim().is_empty()
        {
            imported_desktop_keys.insert(node_id.to_string(), plain.clone());
        }
    }
    if !imported_desktop_keys.is_empty() {
        let nodes_path = s.dirs.data.join("desktop-nodes.json");
        if nodes_path.is_file() {
            let raw = fs::read_to_string(&nodes_path).map_err(|e| SyncError::Io(e.to_string()))?;
            let mut val: Value = serde_json::from_str(&raw)
                .map_err(|e| SyncError::Invalid(format!("desktop-nodes.json 格式错误：{e}")))?;
            if let Some(arr) = val.as_array_mut() {
                let mut changed = false;
                for item in arr.iter_mut() {
                    if let Some(obj) = item.as_object_mut()
                        && let Some(id) = obj.get("id").and_then(Value::as_str)
                        && let Some(plain) = imported_desktop_keys.get(id)
                    {
                        obj.insert("admin_key".into(), json!(plain));
                        imported_secrets += 1;
                        changed = true;
                    }
                }
                if changed {
                    let bytes = serde_json::to_vec_pretty(&val)
                        .map_err(|e| SyncError::Invalid(e.to_string()))?;
                    atomic_write_restricted(&nodes_path, &bytes)
                        .map_err(|e| SyncError::Io(e.to_string()))?;
                }
            }
        }
    }

    s.rebuild_keypools()
        .map_err(|e| SyncError::Invalid(e.to_string()))?;
    s.refresh_plugins()
        .await
        .map_err(|e| SyncError::Invalid(e.to_string()))?;
    if let Some(v) = &desired_val {
        let active_desired: BTreeSet<&str> = v
            .get("plugins")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter(|item| item.get("active").and_then(Value::as_bool).unwrap_or(false))
            .filter_map(|item| item.get("id").and_then(Value::as_str))
            .collect();
        for info in s.plugin_infos() {
            if active_desired.contains(info.id.as_str())
                && matches!(
                    info.state,
                    PluginState::PendingConfirmation { .. } | PluginState::Rejected { .. }
                )
            {
                pending_install_plugins.push(info.id);
            }
        }
    }
    pending_install_plugins.sort();
    pending_install_plugins.dedup();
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

fn trusted_local_plugin_ids(s: &Shared) -> Result<BTreeSet<String>, SyncError> {
    let ledger_path = s.dirs.data.join("agent-trust-ledger.toml");
    let ledger = match fs::read_to_string(&ledger_path) {
        Ok(text) => TrustLedger::from_toml(&text)
            .map_err(|e| SyncError::Invalid(format!("解析 agent-trust-ledger.toml 失败：{e}")))?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => TrustLedger::new(),
        Err(e) => return Err(SyncError::Io(e.to_string())),
    };
    let scan = scan_root(&s.dirs.plugins(), &s.host_policy);
    let mut trusted = BTreeSet::new();
    for dir in scan.plugins {
        let is_local = dir
            .manifest
            .modules
            .iter()
            .any(|m| !m.slot.runs_in_gateway());
        if !is_local {
            continue;
        }
        let Ok(sha256) = digest_dir(&dir.path, &dir.manifest) else {
            continue;
        };
        let source = crate::gateway::discovery::installed_source(&s.dirs, &dir.manifest.id)
            .unwrap_or_else(|| dir.manifest.repository.clone());
        let candidate = Candidate {
            manifest: dir.manifest,
            sha256,
            source,
        };
        if ledger.evaluate(&candidate).is_empty() {
            trusted.insert(candidate.manifest.id);
        }
    }
    Ok(trusted)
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
