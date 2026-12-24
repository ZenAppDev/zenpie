use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;
use std::sync::Arc;

use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use zenpie_api::{PluginState, SyncGatewaySnapshot, SyncImportResult};
use zenpie_core::Strategy;
use zenpie_core::config::{
    GatewayConfig, ModelPolicyConfig, PeerRecord, PipelineConfigRecord, ProtocolConfigRecord,
    ProviderModelSelection, StoredKey, WebSearchMode, ZoneProfileRecord,
};
use zenpie_core::router::RouterConfig;
use zenpie_host::{Candidate, Slot, TrustLedger, digest_dir, scan_root};
use zenpie_x::sync::{
    PathContext, SyncConfig, SyncError, canonical_json_bytes, is_hard_excluded, normalize_lf,
    resolve_value_paths, sanitize_value_paths,
};
use zenpie_x::{atomic_write, atomic_write_restricted};

use super::install::auto_install_pending_plugins;
use crate::gateway::{GatewayError, Shared};

fn put_json(
    files: &mut BTreeMap<String, String>,
    ctx: &PathContext,
    rel: &str,
    val: Value,
) -> Result<(), SyncError> {
    let clean = sanitize_value_paths(&val, ctx)?;
    files.insert(
        rel.into(),
        String::from_utf8_lossy(&canonical_json_bytes(&clean)).into_owned(),
    );
    Ok(())
}

fn parse_field<T: DeserializeOwned>(
    doc: Option<&Value>,
    file: &str,
    field: &str,
) -> Result<Option<T>, SyncError> {
    match doc.and_then(|v| v.get(field)) {
        Some(fv) if !fv.is_null() => zenpie_x::json::from_value(fv.clone())
            .map(Some)
            .map_err(|e| SyncError::Invalid(format!("{file} 中 {field} 字段非法：{e}"))),
        _ => Ok(None),
    }
}

fn seal_keypool_secret(
    s: &Shared,
    plugin_id: &str,
    pool_id: &str,
    id: u64,
    plain: &str,
) -> Result<String, GatewayError> {
    let ctx = zenpie_core::config::key_context(plugin_id, pool_id, id);
    s.key
        .seal(&ctx, plain.as_bytes())
        .map_err(|e| GatewayError::Config(e.to_string()))
}

fn read_str(v: &Value, k: &str, fallback: &str) -> String {
    v.get(k)
        .and_then(Value::as_str)
        .unwrap_or(fallback)
        .to_string()
}

fn opt_str(v: &Value, k: &str) -> Option<String> {
    v.get(k).and_then(Value::as_str).map(str::to_string)
}

fn write_restricted_pretty(path: &Path, val: &impl serde::Serialize) -> Result<(), SyncError> {
    let bytes =
        zenpie_x::json::to_vec_pretty(val).map_err(|e| SyncError::Invalid(e.to_string()))?;
    atomic_write_restricted(path, &bytes).map_err(|e| SyncError::Io(e.to_string()))
}

pub(crate) fn export_gateway_snapshot_with_pending(
    s: &Shared,
    sync_cfg: &SyncConfig,
    include_secrets: bool,
    pending_agent_active: &[String],
) -> Result<SyncGatewaySnapshot, SyncError> {
    let cfg = s.config();
    let infos = s.plugin_infos();
    let path_ctx = PathContext::current(&s.dirs, None);
    let mut files = BTreeMap::new();

    let sources_path = s.dirs.plugin_sources_path();
    if sources_path.is_file() {
        let _ = zenpie_host::discovery::Sources::load(&sources_path);
    }
    if let Ok(raw) = fs::read_to_string(&sources_path) {
        files.insert(
            "gateway/plugin-sources.toml".into(),
            String::from_utf8_lossy(&normalize_lf(&raw)).into_owned(),
        );
    }

    let active_set: BTreeSet<&str> = cfg.active_plugins.iter().map(String::as_str).collect();
    let mut seen_ids: BTreeSet<&str> = BTreeSet::new();
    let mut desired: Vec<Value> = infos
        .iter()
        .map(|info| {
            seen_ids.insert(&info.id);
            json!({
                "id": info.id,
                "version": info.version,
                "source": info.source,
                "active": active_set.contains(info.id.as_str()),
            })
        })
        .collect();
    for id in &cfg.active_plugins {
        if !seen_ids.contains(id.as_str()) {
            desired.push(json!({"id": id, "version": "", "source": "", "active": true}));
        }
    }
    desired.sort_by(|a, b| a["id"].as_str().cmp(&b["id"].as_str()));

    let mut agent_active: BTreeSet<String> =
        match fs::read_to_string(s.dirs.data.join("agent-active.json")) {
            Ok(raw) => zenpie_x::json::from_str(&raw)
                .map_err(|e| SyncError::Invalid(format!("agent-active.json 格式错误：{e}")))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => BTreeSet::new(),
            Err(e) => return Err(SyncError::Io(e.to_string())),
        };
    agent_active.extend(
        pending_agent_active
            .iter()
            .map(|id| id.trim())
            .filter(|id| !id.is_empty())
            .map(str::to_string),
    );
    put_json(
        &mut files,
        &path_ctx,
        "gateway/plugins-desired.json",
        json!({"schema_version": 1, "plugins": desired, "agent_active": agent_active}),
    )?;

    let mut slot_by_plugin: BTreeMap<String, Vec<String>> = infos
        .iter()
        .map(|i| {
            (
                i.id.clone(),
                i.slots.iter().map(|sl| sl.slot.clone()).collect(),
            )
        })
        .collect();
    if cfg
        .plugin_settings
        .keys()
        .any(|pid| !slot_by_plugin.contains_key(pid))
    {
        for cand in scan_root(&s.dirs.plugins(), &zenpie_host::HostPolicy::default()).plugins {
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

    let (mut router_s, mut provider_s, mut mcp_s, mut pipeline_s, mut protocol_s) = (
        BTreeMap::new(),
        BTreeMap::new(),
        BTreeMap::new(),
        BTreeMap::new(),
        BTreeMap::new(),
    );
    for (pid, mods) in &cfg.plugin_settings {
        let has = |sl: Slot| {
            slot_by_plugin
                .get(pid)
                .is_some_and(|v| v.iter().any(|x| x == sl.as_str()))
        };
        let target = if has(Slot::Router) {
            &mut router_s
        } else if has(Slot::Mcp) {
            &mut mcp_s
        } else if has(Slot::Protocol) {
            &mut protocol_s
        } else if has(Slot::Middleware) || has(Slot::Observer) {
            &mut pipeline_s
        } else {
            &mut provider_s
        };
        target.insert(pid.clone(), mods.clone());
    }

    put_json(
        &mut files,
        &path_ctx,
        "gateway/router.json",
        json!({"schema_version": 1, "router": cfg.router, "settings": router_s, "zone_profiles": cfg.zone_profiles}),
    )?;
    put_json(
        &mut files,
        &path_ctx,
        "gateway/policy.json",
        json!({
            "schema_version": 1,
            "model_policy": cfg.model_policy,
            "web_search_mode": cfg.web_search_mode,
            "provider_web_search_modes": cfg.provider_web_search_modes,
        }),
    )?;

    let keypools: BTreeMap<_, _> = cfg
        .keypools
        .iter()
        .map(|(plugin_id, pools)| {
            let per_plugin: BTreeMap<_, _> = pools
                .iter()
                .map(|(pool_id, spec)| {
                    let keys: Vec<Value> = spec
                        .keys
                        .iter()
                        .map(|k| json!({"id": k.id, "label": k.label, "weight": k.weight, "priority": k.priority}))
                        .collect();
                    (pool_id.clone(), json!({"strategy": spec.strategy, "keys": keys}))
                })
                .collect();
            (plugin_id.clone(), per_plugin)
        })
        .collect();
    put_json(
        &mut files,
        &path_ctx,
        "gateway/providers.json",
        json!({
            "schema_version": 1,
            "settings": provider_s,
            "keypools": keypools,
            "granted_hosts": cfg.granted_hosts,
            "model_visibility": cfg.model_visibility,
        }),
    )?;
    put_json(
        &mut files,
        &path_ctx,
        "gateway/mcp.json",
        json!({"schema_version": 1, "settings": mcp_s}),
    )?;
    if !pipeline_s.is_empty() || !cfg.pipeline.is_empty() {
        put_json(
            &mut files,
            &path_ctx,
            "gateway/pipeline.json",
            json!({"schema_version": 1, "pipeline": cfg.pipeline, "settings": pipeline_s}),
        )?;
    }
    if !protocol_s.is_empty() || !cfg.protocol.is_default() {
        put_json(
            &mut files,
            &path_ctx,
            "gateway/protocol.json",
            json!({"schema_version": 1, "protocol": cfg.protocol, "settings": protocol_s}),
        )?;
    }
    if sync_cfg.sync_peers_template {
        let peers_tpl: Vec<Value> = cfg
            .peers
            .iter()
            .map(|p| {
                json!({
                    "id": p.id, "name": p.name, "zone": p.zone, "env": p.env,
                    "inference_url": p.inference_url, "admin_url": p.admin_url,
                    "proxy": p.proxy, "allow_insecure_http": p.allow_insecure_http,
                    "enabled": p.enabled,
                })
            })
            .collect();
        put_json(
            &mut files,
            &path_ctx,
            "gateway/peers-template.json",
            json!({"schema_version": 1, "peers": peers_tpl}),
        )?;
    }

    let mut secrets = BTreeMap::new();
    if include_secrets {
        for (plugin_id, pools) in &cfg.keypools {
            for pool_id in pools.keys() {
                for pk in cfg
                    .pool_keys(&s.key, plugin_id, pool_id)
                    .map_err(|e| SyncError::DecryptFailed(e.to_string()))?
                {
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
            for (id, plain) in
                read_desktop_node_admin_keys(&s.dirs.data.join("desktop-nodes.json"))?
            {
                secrets.insert(format!("desktop_nodes/{id}/admin_key"), plain);
            }
        }
    }

    Ok(SyncGatewaySnapshot { files, secrets })
}

pub(super) fn read_desktop_node_admin_keys(
    path: &Path,
) -> Result<BTreeMap<String, String>, SyncError> {
    let mut out = BTreeMap::new();
    if !path.is_file() {
        return Ok(out);
    }
    let raw = fs::read_to_string(path).map_err(|e| SyncError::Io(e.to_string()))?;
    let items: Value = zenpie_x::json::from_str(&raw)
        .map_err(|e| SyncError::Invalid(format!("desktop-nodes.json 格式错误：{e}")))?;
    for item in items.as_array().into_iter().flatten() {
        if let (Some(id), Some(plain)) = (
            item.get("id").and_then(Value::as_str),
            item.get("admin_key").and_then(Value::as_str),
        ) && !id.trim().is_empty()
            && !plain.trim().is_empty()
        {
            out.insert(id.to_string(), plain.to_string());
        }
    }
    Ok(out)
}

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
    let parse_resolved = |rel: &str| -> Result<Option<Value>, SyncError> {
        let Some(raw) = snapshot.files.get(rel) else {
            return Ok(None);
        };
        let v: Value = zenpie_x::json::from_str(raw)
            .map_err(|e| SyncError::Invalid(format!("{rel} 不是合法 JSON：{e}")))?;
        Ok(Some(resolve_value_paths(&v, &path_ctx)?))
    };

    let desired_val = parse_resolved("gateway/plugins-desired.json")?;
    let router_val = parse_resolved("gateway/router.json")?;
    let policy_val = parse_resolved("gateway/policy.json")?;
    let providers_val = parse_resolved("gateway/providers.json")?;
    let mcp_val = parse_resolved("gateway/mcp.json")?;
    let pipeline_val = parse_resolved("gateway/pipeline.json")?;
    let protocol_val = parse_resolved("gateway/protocol.json")?;
    let peers_val = parse_resolved("gateway/peers-template.json")?;

    let parsed_router: Option<RouterConfig> =
        parse_field(router_val.as_ref(), "gateway/router.json", "router")?;
    let parsed_model_policy: Option<ModelPolicyConfig> = parse_field::<ModelPolicyConfig>(
        policy_val.as_ref(),
        "gateway/policy.json",
        "model_policy",
    )?
    .map(|p| p.normalized());
    let parsed_ws_mode: Option<WebSearchMode> = parse_field(
        policy_val.as_ref(),
        "gateway/policy.json",
        "web_search_mode",
    )?;
    let parsed_provider_ws: Option<BTreeMap<String, WebSearchMode>> = parse_field(
        policy_val.as_ref(),
        "gateway/policy.json",
        "provider_web_search_modes",
    )?;
    let parsed_vis: Option<BTreeMap<String, ProviderModelSelection>> =
        parse_field::<BTreeMap<String, ProviderModelSelection>>(
            providers_val.as_ref(),
            "gateway/providers.json",
            "model_visibility",
        )?
        .map(|m| {
            m.into_iter()
                .filter_map(|(k, sel)| {
                    let norm = sel.normalized();
                    (!norm.is_default()).then_some((k, norm))
                })
                .collect()
        });
    let parsed_agent_active: Option<Vec<String>> = parse_field(
        desired_val.as_ref(),
        "gateway/plugins-desired.json",
        "agent_active",
    )?;
    let parsed_pipeline: Option<PipelineConfigRecord> =
        parse_field(pipeline_val.as_ref(), "gateway/pipeline.json", "pipeline")?;
    if let Some(rec) = &parsed_pipeline {
        rec.validate()
            .map_err(|e| SyncError::Invalid(format!("gateway/pipeline.json 校验失败：{e}")))?;
    }
    let parsed_protocol: Option<ProtocolConfigRecord> =
        parse_field(protocol_val.as_ref(), "gateway/protocol.json", "protocol")?;
    if let Some(rec) = &parsed_protocol {
        rec.validate()
            .map_err(|e| SyncError::Invalid(format!("gateway/protocol.json 校验失败：{e}")))?;
    }

    let mut applied_files = Vec::new();
    let mut pending_install_plugins = Vec::new();
    let mut imported_secrets = 0usize;

    if let Some(sources_toml) = snapshot.files.get("gateway/plugin-sources.toml") {
        let sources_path = s.dirs.plugin_sources_path();
        atomic_write(&sources_path, &normalize_lf(sources_toml))
            .map_err(|e| SyncError::Io(e.to_string()))?;
        let _ = zenpie_host::discovery::Sources::load(&sources_path);
        applied_files.push("gateway/plugin-sources.toml".into());
    }

    let installed_ids: BTreeSet<String> = s.plugin_infos().into_iter().map(|p| p.id).collect();
    s.mutate_config("sync.imported", |cfg| {
        if let Some(v) = &router_val {
            merge_plugin_settings(cfg, v.get("settings"));
            if let Some(rec) = &parsed_router {
                cfg.router = rec.clone();
            }
            if let Some(Ok(parsed)) = v
                .get("zone_profiles")
                .map(|z| zenpie_x::json::from_value::<Vec<ZoneProfileRecord>>(z.clone()))
            {
                cfg.zone_profiles = parsed;
            }
            applied_files.push("gateway/router.json".into());
        }
        if policy_val.is_some() {
            if let Some(mp) = &parsed_model_policy {
                cfg.model_policy = mp.clone();
            }
            if let Some(ws) = parsed_ws_mode {
                cfg.web_search_mode = ws;
            }
            if let Some(pws) = &parsed_provider_ws {
                cfg.provider_web_search_modes = pws.clone();
            }
            applied_files.push("gateway/policy.json".into());
        }
        for (doc, file) in [
            (&mcp_val, "gateway/mcp.json"),
            (&pipeline_val, "gateway/pipeline.json"),
            (&protocol_val, "gateway/protocol.json"),
        ] {
            if let Some(v) = doc {
                merge_plugin_settings(cfg, v.get("settings"));
                applied_files.push(file.into());
            }
        }
        if let Some(rec) = &parsed_pipeline {
            cfg.pipeline = rec.clone();
        }
        if let Some(rec) = &parsed_protocol {
            cfg.protocol = rec.clone();
        }
        if let Some(v) = &providers_val {
            merge_plugin_settings(cfg, v.get("settings"));
            if let Some(vis) = &parsed_vis {
                cfg.model_visibility = vis.clone();
            }
            for (pid, arr) in v
                .get("granted_hosts")
                .and_then(Value::as_object)
                .into_iter()
                .flatten()
            {
                let list = arr
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect();
                cfg.granted_hosts.insert(pid.clone(), list);
            }
            apply_keypools(
                s,
                cfg,
                v.get("keypools"),
                &snapshot.secrets,
                &mut imported_secrets,
            )?;
            applied_files.push("gateway/providers.json".into());
        } else if !snapshot.secrets.is_empty() {
            for (plugin_id, pools_map) in &mut cfg.keypools {
                for (pool_id, spec) in pools_map {
                    for stored in &mut spec.keys {
                        let key = format!("keypools/{plugin_id}/{pool_id}/key-{}", stored.id);
                        if let Some(plain) = snapshot.secrets.get(&key) {
                            stored.secret =
                                seal_keypool_secret(s, plugin_id, pool_id, stored.id, plain)?;
                            imported_secrets += 1;
                        }
                    }
                }
            }
        }
        if let Some(v) = &peers_val {
            apply_peers(
                s,
                cfg,
                v.get("peers"),
                &snapshot.secrets,
                &mut imported_secrets,
            )?;
            applied_files.push("gateway/peers-template.json".into());
        } else if !snapshot.secrets.is_empty() {
            for peer in &mut cfg.peers {
                if let Some(plain) = snapshot.secrets.get(&format!("peers/{}/api_key", peer.id)) {
                    peer.api_key = GatewayConfig::seal_peer_api_key(&s.key, &peer.id, plain)
                        .map_err(|e| GatewayError::Config(e.to_string()))?;
                    imported_secrets += 1;
                }
            }
        }
        if let Some(v) = &desired_val {
            for item in v
                .get("plugins")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                if let Some(id) = item.get("id").and_then(Value::as_str)
                    && item.get("active").and_then(Value::as_bool).unwrap_or(false)
                {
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

    if let Some(ids) = &parsed_agent_active {
        let trusted = trusted_local_plugin_ids(s)?;
        let mut next_active = BTreeSet::new();
        for id in ids.iter().map(|i| i.trim()).filter(|i| !i.is_empty()) {
            if trusted.contains(id) {
                next_active.insert(id.to_string());
            } else {
                pending_install_plugins.push(id.to_string());
            }
        }
        let path = s.dirs.data.join("agent-active.json");
        if !next_active.is_empty() || path.is_file() {
            write_restricted_pretty(&path, &next_active)?;
        }
    }

    imported_secrets += import_desktop_node_keys(s, &snapshot.secrets)?;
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
            .filter(|i| i.get("active").and_then(Value::as_bool).unwrap_or(false))
            .filter_map(|i| i.get("id").and_then(Value::as_str))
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
    auto_install_pending_plugins(s, &mut pending_install_plugins).await;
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

fn apply_keypools(
    s: &Shared,
    cfg: &mut GatewayConfig,
    pools_val: Option<&Value>,
    secrets: &BTreeMap<String, String>,
    imported_secrets: &mut usize,
) -> Result<(), GatewayError> {
    for (plugin_id, pools_map) in pools_val.and_then(Value::as_object).into_iter().flatten() {
        let Some(pools_map) = pools_map.as_object() else {
            continue;
        };
        for (pool_id, spec_val) in pools_map {
            let entry = cfg
                .keypools
                .entry(plugin_id.clone())
                .or_default()
                .entry(pool_id.clone())
                .or_default();
            entry.strategy = spec_val
                .get("strategy")
                .cloned()
                .and_then(|sv| zenpie_x::json::from_value::<Strategy>(sv).ok())
                .unwrap_or_default();
            let existing: BTreeMap<u64, String> = entry
                .keys
                .iter()
                .map(|k| (k.id, k.secret.clone()))
                .collect();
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
                let secret = if let Some(plain) =
                    secrets.get(&format!("keypools/{plugin_id}/{pool_id}/key-{id}"))
                {
                    *imported_secrets += 1;
                    seal_keypool_secret(s, plugin_id, pool_id, id, plain)?
                } else if let Some(prev) = existing.get(&id) {
                    prev.clone()
                } else {
                    continue;
                };
                next_keys.push(StoredKey {
                    id,
                    label: read_str(k_val, "label", ""),
                    secret,
                    weight: k_val
                        .get("weight")
                        .and_then(Value::as_u64)
                        .unwrap_or(1)
                        .max(1) as u32,
                    priority: k_val.get("priority").and_then(Value::as_u64).unwrap_or(0) as u32,
                });
            }
            if !next_keys.is_empty() {
                entry.keys = next_keys;
            }
        }
    }
    Ok(())
}

fn apply_peers(
    s: &Shared,
    cfg: &mut GatewayConfig,
    peers_val: Option<&Value>,
    secrets: &BTreeMap<String, String>,
    imported_secrets: &mut usize,
) -> Result<(), GatewayError> {
    for p_val in peers_val.and_then(Value::as_array).into_iter().flatten() {
        let Some(id) = p_val.get("id").and_then(Value::as_str) else {
            continue;
        };
        let api_key = if let Some(plain) = secrets.get(&format!("peers/{id}/api_key")) {
            *imported_secrets += 1;
            GatewayConfig::seal_peer_api_key(&s.key, id, plain)
                .map_err(|e| GatewayError::Config(e.to_string()))?
        } else if let Some(prev) = cfg.peers.iter().find(|p| p.id == id) {
            prev.api_key.clone()
        } else {
            continue;
        };
        let rec = PeerRecord {
            id: id.to_string(),
            name: read_str(p_val, "name", id),
            zone: read_str(p_val, "zone", "external"),
            env: opt_str(p_val, "env"),
            inference_url: read_str(p_val, "inference_url", ""),
            admin_url: opt_str(p_val, "admin_url"),
            api_key,
            proxy: opt_str(p_val, "proxy"),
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
    Ok(())
}

fn import_desktop_node_keys(
    s: &Shared,
    secrets: &BTreeMap<String, String>,
) -> Result<usize, SyncError> {
    let keys: BTreeMap<&str, &str> = secrets
        .iter()
        .filter_map(|(k, v)| {
            let id = k
                .strip_prefix("desktop_nodes/")?
                .strip_suffix("/admin_key")?;
            (!id.trim().is_empty()).then_some((id, v.as_str()))
        })
        .collect();
    if keys.is_empty() {
        return Ok(0);
    }
    let path = s.dirs.data.join("desktop-nodes.json");
    if !path.is_file() {
        return Ok(0);
    }
    let raw = fs::read_to_string(&path).map_err(|e| SyncError::Io(e.to_string()))?;
    let mut val: Value = zenpie_x::json::from_str(&raw)
        .map_err(|e| SyncError::Invalid(format!("desktop-nodes.json 格式错误：{e}")))?;
    let mut count = 0usize;
    if let Some(arr) = val.as_array_mut() {
        for obj in arr.iter_mut().filter_map(Value::as_object_mut) {
            if let Some(id) = obj.get("id").and_then(Value::as_str)
                && let Some(&plain) = keys.get(id)
            {
                obj.insert("admin_key".into(), json!(plain));
                count += 1;
            }
        }
        if count > 0 {
            write_restricted_pretty(&path, &val)?;
        }
    }
    Ok(count)
}

fn trusted_local_plugin_ids(s: &Shared) -> Result<BTreeSet<String>, SyncError> {
    let ledger = match fs::read_to_string(s.dirs.data.join("agent-trust-ledger.toml")) {
        Ok(text) => TrustLedger::from_toml(&text)
            .map_err(|e| SyncError::Invalid(format!("解析 agent-trust-ledger.toml 失败：{e}")))?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => TrustLedger::new(),
        Err(e) => return Err(SyncError::Io(e.to_string())),
    };
    let mut trusted = BTreeSet::new();
    for dir in scan_root(&s.dirs.plugins(), &s.host_policy).plugins {
        if !dir
            .manifest
            .modules
            .iter()
            .any(|m| !m.slot.runs_in_gateway())
        {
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
    for (plugin_id, mods_val) in settings_val
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
    {
        if let Some(mods_obj) = mods_val.as_object() {
            let entry = cfg.plugin_settings.entry(plugin_id.clone()).or_default();
            for (mod_id, val) in mods_obj {
                entry.insert(mod_id.clone(), val.clone());
            }
        }
    }
}
