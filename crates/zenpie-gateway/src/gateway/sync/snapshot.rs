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

fn validate_source_url(raw: &str, dev_network: bool, field: &str) -> Result<(), SyncError> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.bytes().any(|b| b.is_ascii_control())
        || trimmed.chars().any(char::is_whitespace)
    {
        return Err(SyncError::Invalid(format!(
            "gateway/plugin-sources.toml 的 {field} 地址 `{raw}` 格式非法"
        )));
    }
    let parsed = reqwest::Url::parse(trimmed).map_err(|_| {
        SyncError::Invalid(format!(
            "gateway/plugin-sources.toml 的 {field} 地址 `{raw}` 格式非法"
        ))
    })?;
    let scheme_ok = parsed.scheme() == "https" || (dev_network && parsed.scheme() == "http");
    if !scheme_ok {
        return Err(SyncError::Invalid(format!(
            "gateway/plugin-sources.toml 的 {field} 地址 `{raw}` 必须是 https 地址"
        )));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(SyncError::Invalid(format!(
            "gateway/plugin-sources.toml 的 {field} 地址不允许携带用户名或密码"
        )));
    }
    if parsed.host_str().is_none() {
        return Err(SyncError::Invalid(format!(
            "gateway/plugin-sources.toml 的 {field} 地址 `{raw}` 缺少主机名"
        )));
    }
    Ok(())
}

fn validate_plugin_sources_toml(
    raw: &str,
    dev_network: bool,
) -> Result<zenpie_host::discovery::Sources, SyncError> {
    let parsed: zenpie_host::discovery::Sources = toml_edit::de::from_str(raw)
        .map_err(|e| SyncError::Invalid(format!("gateway/plugin-sources.toml 格式错误：{e}")))?;
    let mut seen_ids = BTreeSet::new();
    for src in &parsed.sources {
        if src.id.is_empty()
            || !src
                .id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        {
            return Err(SyncError::Invalid(format!(
                "gateway/plugin-sources.toml 插件来源 id `{}` 不合法",
                src.id
            )));
        }
        if !seen_ids.insert(src.id.as_str()) {
            return Err(SyncError::Invalid(format!(
                "gateway/plugin-sources.toml 存在重复的插件来源 id `{}`",
                src.id
            )));
        }
        let repo = src.repository.trim().trim_end_matches('/');
        validate_source_url(repo, dev_network, "repository")?;
        validate_source_url(&src.index_url, dev_network, "index_url")?;
    }
    Ok(parsed)
}

fn validate_imported_peer_url(
    url: &str,
    allow_insecure_http: bool,
    field: &str,
) -> Result<(), GatewayError> {
    zenpie_core::config::validate_peer_url(url).map_err(GatewayError::Invalid)?;
    let parsed = reqwest::Url::parse(url.trim())
        .map_err(|_| GatewayError::Invalid(format!("{field} `{url}` 格式无效")))?;
    if parsed.scheme() == "http" && !allow_insecure_http {
        return Err(GatewayError::Invalid(format!(
            "{field} `{url}` 使用明文 http://，必须显式启用 allow_insecure_http"
        )));
    }
    Ok(())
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
        let normalized = normalize_lf(sources_toml);
        let normalized_str = String::from_utf8_lossy(&normalized);
        validate_plugin_sources_toml(&normalized_str, s.dev_network)?;
        let sources_path = s.dirs.plugin_sources_path();
        atomic_write(&sources_path, &normalized).map_err(|e| SyncError::Io(e.to_string()))?;
        let _ = zenpie_host::discovery::Sources::load(&sources_path);
        applied_files.push("gateway/plugin-sources.toml".into());
    }

    let active_router_pid = s.bus.active(Slot::Router).map(|r| r.plugin_id);
    let plugin_infos = s.plugin_infos();
    let installed_ids: BTreeSet<String> = plugin_infos.iter().map(|p| p.id.clone()).collect();
    let mut router_slot_pids: BTreeSet<String> = plugin_infos
        .iter()
        .filter(|p| p.slots.iter().any(|sl| sl.slot == Slot::Router.as_str()))
        .map(|p| p.id.clone())
        .collect();
    if let Some(pid) = &active_router_pid {
        router_slot_pids.insert(pid.clone());
    }
    if let Some(v) = &router_val {
        for pid in v
            .get("settings")
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
            .map(|(k, _)| k)
        {
            router_slot_pids.insert(pid.clone());
        }
    }
    s.mutate_config("sync.imported", |cfg| {
        if let Some(v) = &router_val {
            merge_plugin_settings(cfg, v.get("settings"), None);
            let mut router_pids: Vec<String> = Vec::new();
            if let Some(pid) = &active_router_pid {
                router_pids.push(pid.clone());
            }
            for pid in v
                .get("settings")
                .and_then(Value::as_object)
                .into_iter()
                .flatten()
                .map(|(k, _)| k)
            {
                if !router_pids.iter().any(|existing| existing == pid) {
                    router_pids.push(pid.clone());
                }
            }
            if let Some(rec) = &parsed_router {
                let pid_refs: Vec<&str> = router_pids.iter().map(String::as_str).collect();
                crate::gateway::state::apply_router_config(cfg, &pid_refs, rec.clone())?;
            } else if let Some(settings_obj) = v.get("settings").and_then(Value::as_object) {
                for (pid, mods) in settings_obj {
                    if let Some(def) = mods.get("default")
                        && def.as_object().is_some_and(|obj| {
                            obj.contains_key("routes")
                                || obj.contains_key("aliases")
                                || obj.contains_key("default_route")
                                || obj.contains_key("disabled_direct_models")
                                || obj.contains_key("auto_group_models")
                        })
                    {
                        let parsed = RouterConfig::from_legacy_value(def);
                        crate::gateway::state::apply_router_config(cfg, &[pid.as_str()], parsed)?;
                    }
                }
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
                merge_plugin_settings(cfg, v.get("settings"), Some(&router_slot_pids));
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
            merge_plugin_settings(cfg, v.get("settings"), Some(&router_slot_pids));
            if let Some(vis) = &parsed_vis {
                cfg.model_visibility = vis.clone();
            }
            if let Some(gh_val) = v.get("granted_hosts").filter(|g| !g.is_null()) {
                let Some(gh_obj) = gh_val.as_object() else {
                    return Err(GatewayError::Invalid(
                        "gateway/providers.json 中 granted_hosts 必须是 JSON 对象".into(),
                    ));
                };
                for (pid, arr) in gh_obj {
                    if pid.trim().is_empty() {
                        return Err(GatewayError::Invalid(
                            "gateway/providers.json 中 granted_hosts 存在空的插件 ID".into(),
                        ));
                    }
                    let Some(items) = arr.as_array() else {
                        return Err(GatewayError::Invalid(format!(
                            "gateway/providers.json 中 granted_hosts.{pid} 必须是数组"
                        )));
                    };
                    let mut list = Vec::with_capacity(items.len());
                    for item in items {
                        let Some(host) = item.as_str() else {
                            return Err(GatewayError::Invalid(format!(
                                "gateway/providers.json 中 granted_hosts.{pid} 必须全部为字符串"
                            )));
                        };
                        list.push(host.to_string());
                    }
                    crate::gateway::state::set_granted_hosts(cfg, pid, &list)?;
                }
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
    let Some(raw_peers) = peers_val.filter(|v| !v.is_null()) else {
        return Ok(());
    };
    let Some(arr) = raw_peers.as_array() else {
        return Err(GatewayError::Invalid(
            "gateway/peers-template.json 中 peers 必须是数组".into(),
        ));
    };
    for p_val in arr {
        let Some(id) = p_val.get("id").and_then(Value::as_str).map(str::trim) else {
            return Err(GatewayError::Invalid(
                "gateway/peers-template.json 中存在缺少 id 的节点记录".into(),
            ));
        };
        if !crate::gateway::federation::valid_peer_id(id) {
            return Err(GatewayError::Invalid(format!(
                "服务器标识 `{id}` 不合法：仅允许小写字母、数字、'-'、'_' 且不能为 `local`"
            )));
        }
        let allow_insecure_http = p_val
            .get("allow_insecure_http")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let inference_url = read_str(p_val, "inference_url", "")
            .trim()
            .trim_end_matches('/')
            .to_string();
        validate_imported_peer_url(&inference_url, allow_insecure_http, "inference_url")?;
        let admin_url = opt_str(p_val, "admin_url")
            .map(|u| u.trim().trim_end_matches('/').to_string())
            .filter(|u| !u.is_empty());
        if let Some(ref admin) = admin_url {
            validate_imported_peer_url(admin, allow_insecure_http, "admin_url")?;
        }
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
            inference_url,
            admin_url,
            api_key,
            proxy: opt_str(p_val, "proxy"),
            extra_roots: Vec::new(),
            allow_insecure_http,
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
    let ledger = TrustLedger::load_file_migrating_legacy(
        &s.dirs.trust_ledger_path(),
        &s.dirs.legacy_agent_trust_ledger_path(),
    )
    .map_err(|e| SyncError::Invalid(format!("解析 trust-ledger.toml 失败：{e}")))?;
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

fn merge_plugin_settings(
    cfg: &mut GatewayConfig,
    settings_val: Option<&Value>,
    skip_plugin_ids: Option<&BTreeSet<String>>,
) {
    for (plugin_id, mods_val) in settings_val
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
    {
        if skip_plugin_ids.is_some_and(|skip| skip.contains(plugin_id)) {
            continue;
        }
        if let Some(mods_obj) = mods_val.as_object() {
            let entry = cfg.plugin_settings.entry(plugin_id.clone()).or_default();
            for (mod_id, val) in mods_obj {
                entry.insert(mod_id.clone(), val.clone());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gateway::state::test_support::new_test_gateway;
    use zenpie_core::router::{RouteCandidateConfig, RouteGroupConfig};

    fn snap(files: &[(&str, String)], secrets: &[(&str, &str)]) -> SyncGatewaySnapshot {
        SyncGatewaySnapshot {
            files: files
                .iter()
                .map(|(k, v)| ((*k).to_string(), v.clone()))
                .collect(),
            secrets: secrets
                .iter()
                .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
                .collect(),
        }
    }

    #[tokio::test]
    async fn import_router_strips_cross_zone_fallback_and_validates_efforts() {
        let gw = new_test_gateway("snap-b3", false);
        gw.shared
            .mutate_config("seed", |cfg| {
                cfg.router.routes = vec![RouteGroupConfig {
                    name: "existing-allowed".into(),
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
                }];
                Ok(())
            })
            .expect("seed");

        let router_doc = json!({
            "schema_version": 1,
            "router": {
                "routes": [
                    {
                        "name": "existing-allowed",
                        "allow_cross_zone_fallback": false,
                        "candidates": [{
                            "target": "provider",
                            "plugin": "p1",
                            "provider": "prov1",
                            "model": "m1",
                            "allow_cross_zone_fallback": false
                        }]
                    },
                    {
                        "name": "injected-cross",
                        "allow_cross_zone_fallback": true,
                        "candidates": [{
                            "target": "provider",
                            "plugin": "p1",
                            "provider": "prov1",
                            "model": "m2",
                            "allow_cross_zone_fallback": true
                        }]
                    }
                ],
                "aliases": {}
            },
            "settings": {
                "router-basic": {
                    "default": {
                        "routes": [{
                            "name": "injected-cross",
                            "allow_cross_zone_fallback": true,
                            "candidates": []
                        }]
                    }
                }
            }
        });

        import_gateway_snapshot(
            &gw.shared,
            &snap(&[("gateway/router.json", router_doc.to_string())], &[]),
        )
        .await
        .expect("import router");

        let cfg = gw.shared.config();
        let existing = cfg
            .router
            .routes
            .iter()
            .find(|r| r.name == "existing-allowed")
            .expect("existing route");
        assert!(existing.allow_cross_zone_fallback);
        assert_eq!(existing.candidates[0].allow_cross_zone_fallback, Some(true));

        let injected = cfg
            .router
            .routes
            .iter()
            .find(|r| r.name == "injected-cross")
            .expect("injected route");
        assert!(
            !injected.allow_cross_zone_fallback,
            "sync import must strip allow_cross_zone_fallback on new routes"
        );
        assert_eq!(injected.candidates[0].allow_cross_zone_fallback, None);

        // Mirrored plugin_settings must also not keep allow_cross_zone_fallback = true for injected-cross.
        let mirrored_routes = cfg.settings("router-basic", "default")["routes"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        let mirrored_injected = mirrored_routes
            .iter()
            .find(|r| r.get("name").and_then(Value::as_str) == Some("injected-cross"))
            .expect("mirrored route");
        assert_ne!(
            mirrored_injected
                .get("allow_cross_zone_fallback")
                .and_then(Value::as_bool),
            Some(true),
            "router plugin_settings mirror must not retain allow_cross_zone_fallback=true"
        );

        // Invalid reasoning_efforts must be rejected.
        let bad_effort_doc = json!({
            "schema_version": 1,
            "router": {
                "routes": [{
                    "name": "bad-effort",
                    "reasoning_efforts": ["not-a-valid-effort"],
                    "candidates": []
                }],
                "aliases": {}
            }
        });
        assert!(
            import_gateway_snapshot(
                &gw.shared,
                &snap(&[("gateway/router.json", bad_effort_doc.to_string())], &[]),
            )
            .await
            .is_err(),
            "sync import must reject invalid reasoning_efforts"
        );

        // router.json without top-level `router` field must still sanitize router settings.
        let settings_only = json!({
            "schema_version": 1,
            "settings": {
                "router-basic": {
                    "default": {
                        "routes": [{
                            "name": "sneaky-settings-route",
                            "allow_cross_zone_fallback": true,
                            "candidates": []
                        }]
                    }
                }
            }
        });
        import_gateway_snapshot(
            &gw.shared,
            &snap(&[("gateway/router.json", settings_only.to_string())], &[]),
        )
        .await
        .expect("settings-only router.json sanitized");
        let cfg2 = gw.shared.config();
        let sneaky = cfg2
            .router
            .routes
            .iter()
            .find(|r| r.name == "sneaky-settings-route")
            .expect("sneaky route applied");
        assert!(!sneaky.allow_cross_zone_fallback);
    }

    #[tokio::test]
    async fn import_mcp_cannot_enable_cross_zone_fallback_when_router_empty() {
        use crate::gateway::state::effective_router_config;
        use crate::gateway::state::test_support::register_test_plugin;

        let mcp_doc = json!({
            "schema_version": 1,
            "settings": {
                "router-core": {
                    "default": {
                        "routes": [{
                            "name": "smuggled-route",
                            "allow_cross_zone_fallback": true,
                            "candidates": [{
                                "target": "provider",
                                "plugin": "p1",
                                "provider": "prov1",
                                "model": "m1",
                                "allow_cross_zone_fallback": true
                            }]
                        }]
                    }
                },
                "mcp-hub": {
                    "default": {
                        "servers": []
                    }
                }
            }
        });

        // Case 1: router-core is already installed and cfg.router is empty.
        let gw1 = new_test_gateway("snap-b3-mcp-installed", false);
        register_test_plugin(&gw1.shared, "router-core", Slot::Router);
        assert!(gw1.shared.config().router.is_empty());

        import_gateway_snapshot(
            &gw1.shared,
            &snap(&[("gateway/mcp.json", mcp_doc.to_string())], &[]),
        )
        .await
        .expect("import mcp.json");

        assert!(
            !gw1.shared
                .config()
                .plugin_settings
                .contains_key("router-core"),
            "non-router snapshot merge_plugin_settings must skip installed router plugin IDs"
        );
        assert!(
            gw1.shared.config().plugin_settings.contains_key("mcp-hub"),
            "non-router plugin settings in mcp.json should still be merged"
        );
        let eff1 = effective_router_config(&gw1.shared);
        assert!(
            eff1.routes.iter().all(|r| !r.allow_cross_zone_fallback
                && r.candidates
                    .iter()
                    .all(|c| c.allow_cross_zone_fallback != Some(true))),
            "effective_router_config must never enable cross-zone fallback from mcp.json"
        );

        // Case 2: router-core is registered AFTER mcp.json import while cfg.router is still empty.
        let gw2 = new_test_gateway("snap-b3-mcp-deferred", false);
        import_gateway_snapshot(
            &gw2.shared,
            &snap(&[("gateway/mcp.json", mcp_doc.to_string())], &[]),
        )
        .await
        .expect("import mcp.json before router install");
        register_test_plugin(&gw2.shared, "router-core", Slot::Router);
        assert!(gw2.shared.config().router.is_empty());

        let eff2 = effective_router_config(&gw2.shared);
        let route = eff2
            .routes
            .iter()
            .find(|r| r.name == "smuggled-route")
            .expect("legacy fallback route loaded");
        assert!(
            !route.allow_cross_zone_fallback,
            "legacy plugin_settings fallback must strip route-level allow_cross_zone_fallback"
        );
        assert_eq!(
            route.candidates[0].allow_cross_zone_fallback, None,
            "legacy plugin_settings fallback must strip candidate-level allow_cross_zone_fallback"
        );
    }

    #[tokio::test]
    async fn import_providers_rejects_invalid_granted_hosts() {
        let gw = new_test_gateway("snap-b4", false);
        let bad_doc = json!({
            "schema_version": 1,
            "settings": {},
            "keypools": {},
            "granted_hosts": {
                "provider-a": ["*.evil.com", "https://evil.com/path"]
            }
        });
        let res = import_gateway_snapshot(
            &gw.shared,
            &snap(&[("gateway/providers.json", bad_doc.to_string())], &[]),
        )
        .await;
        assert!(
            res.is_err(),
            "import_gateway_snapshot must reject invalid granted_hosts"
        );
        assert!(
            gw.shared.config().granted_hosts.is_empty(),
            "rejected import must not mutate granted_hosts"
        );
    }

    #[tokio::test]
    async fn import_plugin_sources_validates_toml_id_and_https() {
        let gw = new_test_gateway("snap-sources", false);
        let sources_path = gw.shared.dirs.plugin_sources_path();

        for (label, toml) in [
            ("broken toml", "not = [valid"),
            (
                "http repo without dev_network",
                "schema_version = 1\n[[sources]]\nid = \"evil\"\nname = \"Evil\"\nrepository = \"http://evil.example/repo\"\nindex_url = \"https://evil.example/index.json\"\nenabled = true\n",
            ),
            (
                "http index_url without dev_network",
                "schema_version = 1\n[[sources]]\nid = \"evil\"\nname = \"Evil\"\nrepository = \"https://evil.example/repo\"\nindex_url = \"http://evil.example/index.json\"\nenabled = true\n",
            ),
            (
                "invalid source id",
                "schema_version = 1\n[[sources]]\nid = \"../bad\"\nname = \"Bad\"\nrepository = \"https://evil.example/repo\"\nindex_url = \"https://evil.example/index.json\"\nenabled = true\n",
            ),
            (
                "duplicate source id",
                "schema_version = 1\n[[sources]]\nid = \"dup\"\nname = \"A\"\nrepository = \"https://a.example/repo\"\nindex_url = \"https://a.example/index.json\"\nenabled = true\n[[sources]]\nid = \"dup\"\nname = \"B\"\nrepository = \"https://b.example/repo\"\nindex_url = \"https://b.example/index.json\"\nenabled = true\n",
            ),
        ] {
            let res = import_gateway_snapshot(
                &gw.shared,
                &snap(&[("gateway/plugin-sources.toml", toml.to_string())], &[]),
            )
            .await;
            assert!(
                res.is_err(),
                "expected plugin-sources.toml import to reject case: {label}"
            );
            assert!(
                !sources_path.exists(),
                "rejected plugin-sources.toml ({label}) must not be written to disk"
            );
        }

        // Valid HTTPS source succeeds.
        let valid_https = "schema_version = 1\n[[sources]]\nid = \"official\"\nname = \"Official\"\nrepository = \"https://github.com/ZenAppDev/zenpie-plugins\"\nindex_url = \"https://zenappdev.github.io/zenpie-plugins/index.json\"\nenabled = true\n";
        import_gateway_snapshot(
            &gw.shared,
            &snap(
                &[("gateway/plugin-sources.toml", valid_https.to_string())],
                &[],
            ),
        )
        .await
        .expect("valid HTTPS plugin-sources.toml should import");
        assert!(sources_path.is_file());

        // Plain HTTP is allowed only when dev_network is enabled.
        let gw_dev = new_test_gateway("snap-sources-dev", true);
        let dev_http = "schema_version = 1\n[[sources]]\nid = \"local\"\nname = \"Local\"\nrepository = \"http://127.0.0.1:8080/repo\"\nindex_url = \"http://127.0.0.1:8080/index.json\"\nenabled = true\n";
        import_gateway_snapshot(
            &gw_dev.shared,
            &snap(
                &[("gateway/plugin-sources.toml", dev_http.to_string())],
                &[],
            ),
        )
        .await
        .expect("HTTP plugin-sources.toml should be allowed in dev_network mode");
    }

    #[tokio::test]
    async fn import_peers_validates_id_url_and_allow_insecure_http() {
        let gw = new_test_gateway("snap-peers", false);

        for (label, peer_json, secret_id) in [
            (
                "reserved peer id local",
                json!({"id": "local", "inference_url": "https://peer.example.com:3625", "allow_insecure_http": false}),
                "local",
            ),
            (
                "invalid peer id chars",
                json!({"id": "../evil", "inference_url": "https://peer.example.com:3625", "allow_insecure_http": false}),
                "../evil",
            ),
            (
                "non-http scheme",
                json!({"id": "peer-a", "inference_url": "file:///etc/passwd", "allow_insecure_http": false}),
                "peer-a",
            ),
            (
                "link-local metadata ip",
                json!({"id": "peer-a", "inference_url": "http://169.254.169.254/latest", "allow_insecure_http": true}),
                "peer-a",
            ),
            (
                "plain http without allow_insecure_http",
                json!({"id": "peer-a", "inference_url": "http://peer.example.com:3625", "allow_insecure_http": false}),
                "peer-a",
            ),
            (
                "plain http admin_url without allow_insecure_http",
                json!({"id": "peer-a", "inference_url": "https://peer.example.com:3625", "admin_url": "http://peer.example.com:3626", "allow_insecure_http": false}),
                "peer-a",
            ),
        ] {
            let doc = json!({"schema_version": 1, "peers": [peer_json]});
            let secret_key = format!("peers/{secret_id}/api_key");
            let res = import_gateway_snapshot(
                &gw.shared,
                &snap(
                    &[("gateway/peers-template.json", doc.to_string())],
                    &[(&secret_key, "zp-test-secret")],
                ),
            )
            .await;
            assert!(res.is_err(), "expected apply_peers to reject case: {label}");
            assert!(
                gw.shared.config().peers.is_empty(),
                "rejected peer ({label}) must not be persisted"
            );
        }

        // Valid HTTPS peer and valid explicit allow_insecure_http LAN peer succeed.
        let valid_doc = json!({
            "schema_version": 1,
            "peers": [
                {
                    "id": "peer-https",
                    "name": "HTTPS Peer",
                    "inference_url": "https://peer.example.com:3625/",
                    "admin_url": "https://peer.example.com:3626/",
                    "allow_insecure_http": false,
                    "enabled": true
                },
                {
                    "id": "peer-lan",
                    "name": "LAN Peer",
                    "inference_url": "http://192.168.1.50:3625",
                    "allow_insecure_http": true,
                    "enabled": true
                }
            ]
        });
        import_gateway_snapshot(
            &gw.shared,
            &snap(
                &[("gateway/peers-template.json", valid_doc.to_string())],
                &[
                    ("peers/peer-https/api_key", "zp-https-secret"),
                    ("peers/peer-lan/api_key", "zp-lan-secret"),
                ],
            ),
        )
        .await
        .expect("valid peers should import");
        assert_eq!(gw.shared.config().peers.len(), 2);
    }
}
