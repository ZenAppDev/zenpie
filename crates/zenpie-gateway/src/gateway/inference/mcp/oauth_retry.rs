use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use futures_util::stream::{self, StreamExt};
use zenpie_api::NetworkZone;
use zenpie_decl::{Assignment, LoadMode, assignments_of};
use zenpie_host::Slot;
use zenpie_host::bus::PluginError;
use zenpie_x::json::{Value, json};

use super::CatalogEntry;
use super::peer_services::{PeerToolIndex, peer_ctx};
use super::progressive::progressive_resolve;
use crate::gateway::Shared;
use crate::gateway::inference::CONTROL_BUDGET;
use crate::gateway::inference::auth::Caller;
use crate::gateway::mcp_servers::oauth::{
    ensure_oauth_ready, mark_oauth_rejected_dead, parse_oauth_401_signal, try_refresh_after_401,
};
use crate::gateway::tools_reflect::{
    ReflectedTool, active_tools_plugins, available_media_models_for_caller, collect_plugin_tools,
};

const CATALOG_CACHE_TTL: Duration = Duration::from_secs(30);
const MAX_CATALOG_CACHE_ENTRIES: usize = 128;
const MAX_CONCURRENT_SERVER_DISCOVER: usize = 4;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct McpCatalogKey {
    mcp_epoch: u64,
    provider_models_epoch: u64,
    peers_epoch: u64,
    mcp_plugin: Option<(String, u64)>,
    tools_plugins: Vec<(String, u64)>,
    local_ok: bool,
    caller_key_id: String,
    agent: Option<String>,
    include_dynamic: bool,
    include_peers: bool,
    server_ids: Option<Vec<String>>,
    skip_reflected_and_peers: bool,
}

#[derive(Debug)]
struct CachedCatalog {
    entries: Arc<Vec<CatalogEntry>>,
    inserted_at: Instant,
}

#[derive(Debug, Default)]
pub(crate) struct McpCatalogCache {
    entries: BTreeMap<McpCatalogKey, CachedCatalog>,
}

impl McpCatalogCache {
    fn get(&mut self, key: &McpCatalogKey) -> Option<Arc<Vec<CatalogEntry>>> {
        let hit = self.entries.get(key)?;
        if hit.inserted_at.elapsed() < CATALOG_CACHE_TTL {
            return Some(Arc::clone(&hit.entries));
        }
        self.entries.remove(key);
        None
    }

    fn put(&mut self, key: McpCatalogKey, entries: Arc<Vec<CatalogEntry>>) {
        self.purge_expired();
        if self.entries.len() >= MAX_CATALOG_CACHE_ENTRIES
            && let Some(oldest) = self
                .entries
                .iter()
                .min_by_key(|(_, v)| v.inserted_at)
                .map(|(k, _)| k.clone())
        {
            self.entries.remove(&oldest);
        }
        self.entries.insert(
            key,
            CachedCatalog {
                entries,
                inserted_at: Instant::now(),
            },
        );
    }

    pub(crate) fn clear(&mut self) {
        self.entries.clear();
    }

    pub(crate) fn purge_expired(&mut self) {
        let now = Instant::now();
        self.entries
            .retain(|_, v| now.duration_since(v.inserted_at) < CATALOG_CACHE_TTL);
    }
}

pub(super) fn server_id_from_tool_id(tool_id: &str) -> Option<&str> {
    if tool_id.starts_with("tool:") || tool_id.starts_with("peer:") {
        return None;
    }
    let (sid, tool) = tool_id.split_once("::")?;
    (!sid.is_empty() && !tool.is_empty()).then_some(sid)
}

fn parse_pair(v: &Value, k1: &str, k2: &str) -> Option<(String, String)> {
    Some((
        v.get(k1)?.as_str()?.to_string(),
        v.get(k2)?.as_str()?.to_string(),
    ))
}

fn opt_trimmed_str(v: &Value, k: &str) -> Option<String> {
    v.get(k)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn parse_plugin_tool_id(id: &str) -> Option<(String, String)> {
    let (plugin_id, tool_name) = id.strip_prefix("tool:")?.split_once("::")?;
    (!plugin_id.is_empty() && !tool_name.is_empty())
        .then(|| (plugin_id.to_string(), tool_name.to_string()))
}

fn configured_mcp_server_ids(s: &Shared) -> Vec<String> {
    let Some(plugin_id) = s.bus.active(Slot::Mcp).map(|r| r.plugin_id) else {
        return Vec::new();
    };
    s.config()
        .plugin_settings
        .get(&plugin_id)
        .and_then(|mods| mods.get("default"))
        .and_then(|v| v.get("servers"))
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|i| opt_trimmed_str(i, "id"))
                .collect()
        })
        .unwrap_or_default()
}

fn select_fanout_server_ids_from_settings(
    settings: &Value,
    agent: Option<&str>,
    include_dynamic: bool,
) -> Option<Vec<String>> {
    let servers = settings.get("servers")?.as_array()?;
    let assignments = assignments_of(settings);
    let mut seen = BTreeSet::new();
    let mut visible_ids = Vec::new();
    let mut rpc_count = 0usize;

    for server in servers {
        let Some(id) = opt_trimmed_str(server, "id") else {
            continue;
        };
        if !seen.insert(id.clone()) {
            continue;
        }
        let assignment = assignments
            .iter()
            .find(|a| a.id == id)
            .cloned()
            .unwrap_or_else(|| Assignment {
                id: id.clone(),
                label: id.clone(),
                ..Assignment::default()
            });
        if !assignment.visible_to(agent) {
            continue;
        }
        if include_dynamic || assignment.load_mode == LoadMode::Static {
            rpc_count += 1;
        }
        visible_ids.push(id);
    }

    (rpc_count > 1).then_some(visible_ids)
}

fn fanout_mcp_server_ids(
    s: &Shared,
    agent: Option<&str>,
    include_dynamic: bool,
) -> Option<Vec<String>> {
    let plugin_id = s.bus.active(Slot::Mcp).map(|r| r.plugin_id)?;
    let cfg = s.config();
    let settings = cfg
        .plugin_settings
        .get(&plugin_id)
        .and_then(|mods| mods.get("default"))?;
    select_fanout_server_ids_from_settings(settings, agent, include_dynamic)
}

fn infer_target_mcp_server<'a>(target: &str, server_ids: &'a [String]) -> Option<&'a str> {
    let mut cleaned = target.trim();
    if cleaned.is_empty() || cleaned.starts_with("tool:") || cleaned.starts_with("peer:") {
        return None;
    }
    for prefix in ["mcp__zenpie__", "zenpie__"] {
        if let Some(rest) = cleaned.strip_prefix(prefix) {
            cleaned = rest;
            break;
        }
    }
    let prefix = cleaned
        .split_once("::")
        .or_else(|| cleaned.split_once("__"))
        .map(|(head, _)| head)?;
    server_ids
        .iter()
        .find(|sid| sid.eq_ignore_ascii_case(prefix))
        .map(String::as_str)
}

fn build_catalog_key(
    s: &Shared,
    caller: &Caller,
    agent: Option<&str>,
    flags: (bool, bool, bool, bool),
    server_ids: Option<&[String]>,
) -> McpCatalogKey {
    let (local_ok, include_dynamic, include_peers, skip_reflected_and_peers) = flags;
    let mut tools_map: BTreeMap<String, u64> = s
        .bus
        .active_multi_generations(Slot::Tools)
        .into_iter()
        .collect();
    for id in active_tools_plugins(s) {
        tools_map.entry(id).or_insert(0);
    }
    McpCatalogKey {
        mcp_epoch: s.mcp_cache_epoch.load(Ordering::Acquire),
        provider_models_epoch: s.provider_models.epoch(),
        peers_epoch: s.peers.epoch(),
        mcp_plugin: s.bus.active(Slot::Mcp).map(|r| (r.plugin_id, r.generation)),
        tools_plugins: tools_map.into_iter().collect(),
        local_ok,
        caller_key_id: caller.key_id.clone(),
        agent: agent.map(str::to_string),
        include_dynamic,
        include_peers,
        server_ids: server_ids.map(|ids| ids.to_vec()),
        skip_reflected_and_peers,
    }
}

fn parse_discover_response(bytes: &[u8]) -> (Vec<Value>, Vec<(String, Option<String>)>) {
    match zenpie_x::json::from_slice::<Value>(bytes).unwrap_or(Value::Null) {
        Value::Array(items) => (items, Vec::new()),
        Value::Object(mut obj) => {
            let take_arr = |m: &mut zenpie_x::json::Map<String, Value>, k: &str| match m.remove(k) {
                Some(Value::Array(a)) => a,
                _ => Vec::new(),
            };
            let items = take_arr(&mut obj, "items");
            let expired = take_arr(&mut obj, "auth_expired")
                .into_iter()
                .filter_map(|i| {
                    Some((
                        opt_trimmed_str(&i, "server_id")?,
                        opt_trimmed_str(&i, "stale_hash"),
                    ))
                })
                .collect();
            (items, expired)
        }
        _ => (Vec::new(), Vec::new()),
    }
}

fn build_discover_payload(ctx_base: &Value, retry_ids: Option<&[String]>) -> Vec<u8> {
    let mut ctx = ctx_base.clone();
    if let Some(obj) = ctx.as_object_mut() {
        if let Some(ids) = retry_ids {
            obj.insert("server_ids".into(), json!(ids));
            obj.insert("skip_reflected_and_peers".into(), json!(true));
        }
        obj.insert("now_unix_secs".into(), json!(zenpie_x::now_unix_secs()));
        obj.insert("structured_response".into(), json!(true));
    }
    zenpie_x::json::to_vec(&json!({"ctx": ctx})).unwrap_or_default()
}

async fn discover_catalog_with_oauth_retry(
    s: &Shared,
    ctx_base: Value,
    server_id_hint: Option<&str>,
) -> Result<Vec<Value>, PluginError> {
    let bytes = invoke_mcp_bus_with_oauth_retry(
        s,
        "discover-catalog",
        &build_discover_payload(&ctx_base, None),
        server_id_hint,
    )
    .await?;
    let (mut items, auth_expired) = parse_discover_response(&bytes);
    if auth_expired.is_empty() {
        return Ok(items);
    }
    let mut seen = BTreeSet::new();
    let mut refreshed_ids = Vec::new();
    for (sid, stale_hash) in auth_expired {
        if seen.insert(sid.clone()) && try_refresh_after_401(s, &sid, stale_hash.as_deref()).await {
            refreshed_ids.push(sid);
        }
    }
    if refreshed_ids.is_empty() {
        return Ok(items);
    }
    s.invalidate_mcp_catalog_cache();
    let retry_payload = build_discover_payload(&ctx_base, Some(&refreshed_ids));
    if let Ok(retry_bytes) = s
        .bus
        .invoke(
            &s.mcp_call_ctx(CONTROL_BUDGET),
            Slot::Mcp,
            "discover-catalog",
            &retry_payload,
        )
        .await
    {
        let (retry_items, still_expired) = parse_discover_response(&retry_bytes);
        items.retain(|v| {
            let matches_refreshed_id = v.get("id").and_then(Value::as_str).is_some_and(|id| {
                refreshed_ids.iter().any(|sid| {
                    id == sid
                        || id
                            .strip_prefix(sid.as_str())
                            .is_some_and(|rest| rest.starts_with("::"))
                })
            });
            let matches_refreshed_srv = v
                .get("server_id")
                .and_then(Value::as_str)
                .is_some_and(|srv| refreshed_ids.iter().any(|sid| sid == srv));
            !(matches_refreshed_id || matches_refreshed_srv)
        });
        let mut existing_ids: BTreeSet<String> = items
            .iter()
            .filter_map(|v| v.get("id").and_then(Value::as_str).map(str::to_string))
            .collect();
        for item in retry_items {
            let id_key = item.get("id").and_then(Value::as_str).map(str::to_string);
            if id_key
                .as_ref()
                .is_none_or(|k| existing_ids.insert(k.clone()))
            {
                items.push(item);
            }
        }
        for (sid, stale_hash) in still_expired {
            mark_oauth_rejected_dead(s, &sid, stale_hash.as_deref()).await;
        }
    }
    Ok(items)
}

pub(super) async fn local_mcp_catalog_scoped(
    s: &Shared,
    caller: Option<&Caller>,
    agent: Option<&str>,
    include_dynamic: bool,
    peers: Value,
    server_ids: Option<Vec<String>>,
    skip_reflected_and_peers: bool,
) -> Result<Vec<CatalogEntry>, PluginError> {
    let available_media_models = if skip_reflected_and_peers {
        Vec::new()
    } else {
        available_media_models_for_caller(s, caller)
    };
    let reflected = if skip_reflected_and_peers {
        Vec::new()
    } else {
        let tools_ctx = json!({
            "agent": agent,
            "caller_key_id": caller.map(|c| c.key_id.as_str()),
            "available_media_models": available_media_models,
        });
        collect_plugin_tools(s, &tools_ctx).await
    };

    if s.bus.active(Slot::Mcp).is_none() {
        return Ok(reflected
            .into_iter()
            .map(|t| CatalogEntry {
                id: t.tool_id,
                name: t.name.clone(),
                title: t.title,
                description: t.description,
                load_mode: LoadMode::Static,
                schema: t.input_schema,
                annotations: t.annotations,
                keywords: t.keywords,
                placeholder: false,
                plugin_tool: Some((t.plugin_id, t.name)),
                peer: None,
            })
            .collect());
    }

    let reflected_index: BTreeMap<(&str, &str), &ReflectedTool> = reflected
        .iter()
        .map(|t| ((t.plugin_id.as_str(), t.name.as_str()), t))
        .collect();
    let plugin_tools_json: Vec<Value> = reflected
        .iter()
        .map(ReflectedTool::to_mcp_ctx_value)
        .collect();
    let raw_items = if server_ids.is_none()
        && let Some(fanout_ids) = fanout_mcp_server_ids(s, agent, include_dynamic)
    {
        discover_catalog_fanout(
            s,
            agent,
            include_dynamic,
            fanout_ids,
            skip_reflected_and_peers,
            peers,
            plugin_tools_json,
            available_media_models,
        )
        .await?
    } else {
        let mut ctx = json!({
            "agent": agent,
            "include_dynamic": include_dynamic,
            "peers": peers,
            "plugin_tools": plugin_tools_json,
            "available_media_models": available_media_models,
        });
        let server_hint = server_ids
            .as_deref()
            .filter(|ids| ids.len() == 1)
            .map(|ids| ids[0].as_str());
        if let Some(ref ids) = server_ids {
            ctx["server_ids"] = json!(ids);
        }
        if skip_reflected_and_peers {
            ctx["skip_reflected_and_peers"] = json!(true);
        }
        discover_catalog_with_oauth_retry(s, ctx, server_hint).await?
    };

    let mut out = Vec::new();
    for t in raw_items {
        let Some(id) = t.get("id").and_then(Value::as_str) else {
            continue;
        };
        let declared = t
            .get("plugin_tool")
            .and_then(|p| parse_pair(p, "plugin_id", "tool"))
            .or_else(|| parse_plugin_tool_id(id));
        let verified = match &declared {
            Some(key) => match reflected_index.get(&(key.0.as_str(), key.1.as_str())) {
                Some(&meta) => Some(meta),
                None => {
                    tracing::warn!(plugin = %key.0, tool = %key.1, "mcp 插件回传了未下发的 Slot::Tools 工具，已丢弃");
                    continue;
                }
            },
            None => None,
        };
        let keywords: Vec<String> = t
            .get("keywords")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(str::trim)
                    .filter(|k| !k.is_empty())
                    .map(str::to_string)
                    .collect()
            })
            .filter(|v: &Vec<String>| !v.is_empty())
            .or_else(|| verified.map(|r| r.keywords.clone()))
            .unwrap_or_default();
        out.push(CatalogEntry {
            id: id.to_string(),
            name: t["name"].as_str().unwrap_or(id).to_string(),
            title: opt_trimmed_str(&t, "title").or_else(|| verified.and_then(|r| r.title.clone())),
            description: t
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            load_mode: zenpie_x::json::from_value(
                t.get("load_mode").cloned().unwrap_or(Value::Null),
            )
            .unwrap_or_default(),
            schema: verified
                .and_then(|r| r.input_schema.as_ref())
                .filter(|sc| super::has_populated_schema(sc))
                .cloned()
                .or_else(|| t.get("input_schema").filter(|v| !v.is_null()).cloned())
                .or_else(|| verified.and_then(|r| r.input_schema.clone())),
            annotations: t
                .get("annotations")
                .filter(|v| !v.is_null())
                .cloned()
                .or_else(|| verified.and_then(|r| r.annotations.clone())),
            keywords,
            placeholder: t
                .get("placeholder")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            plugin_tool: declared,
            peer: t.get("peer").and_then(|p| parse_pair(p, "id", "tool")),
        });
    }
    Ok(out)
}

pub(super) async fn catalog_scoped(
    s: &Shared,
    caller: &Caller,
    agent: Option<&str>,
    include_dynamic: bool,
    include_peers: bool,
    server_ids: Option<Vec<String>>,
    skip_reflected_and_peers: bool,
) -> Result<Arc<Vec<CatalogEntry>>, PluginError> {
    let cfg = s.config();
    let local_ok = caller.allows_zone_env(NetworkZone::parse_lossy(&cfg.zone), cfg.env.as_deref());
    let key = build_catalog_key(
        s,
        caller,
        agent,
        (
            local_ok,
            include_dynamic,
            include_peers,
            skip_reflected_and_peers,
        ),
        server_ids.as_deref(),
    );
    let cached = crate::gateway::lock(&s.mcp_catalog_cache).get(&key);
    if let Some(cached) = cached {
        return Ok(cached);
    }
    let (peers, index) = if include_peers && !skip_reflected_and_peers {
        peer_ctx(s, caller)
    } else {
        (json!([]), PeerToolIndex::new())
    };
    if !local_ok && index.is_empty() {
        return Ok(Arc::new(Vec::new()));
    }
    let entries = local_mcp_catalog_scoped(
        s,
        Some(caller),
        agent,
        include_dynamic,
        peers,
        server_ids,
        skip_reflected_and_peers,
    )
    .await?;
    let filtered = Arc::new(
        entries
            .into_iter()
            .filter_map(|mut e| match e.peer.clone() {
                None => local_ok.then_some(e),
                Some(pk) => match index.get(&pk) {
                    Some((real_peer_id, schema)) => {
                        e.peer = Some((real_peer_id.clone(), pk.1));
                        if e.schema.is_none() {
                            e.schema = schema.clone().or_else(|| Some(json!({"type": "object"})));
                        }
                        Some(e)
                    }
                    None => {
                        tracing::warn!(peer = %pk.0, tool = %pk.1, "mcp 插件回传了未下发的对等节点工具，已丢弃");
                        None
                    }
                },
            })
            .collect(),
    );
    crate::gateway::lock(&s.mcp_catalog_cache).put(key, Arc::clone(&filtered));
    Ok(filtered)
}

async fn resolve_from_catalog(
    s: &Shared,
    entries: &[CatalogEntry],
    target: &str,
) -> Option<CatalogEntry> {
    if entries.iter().all(|e| !e.placeholder) {
        return progressive_resolve(s, entries, target).await.cloned();
    }
    let filtered: Vec<CatalogEntry> = entries.iter().filter(|e| !e.placeholder).cloned().collect();
    progressive_resolve(s, &filtered, target).await.cloned()
}

pub(super) async fn resolve_tool_entry_for_call(
    s: &Shared,
    caller: &Caller,
    agent: Option<&str>,
    include_peers: bool,
    target: &str,
) -> Result<Option<CatalogEntry>, PluginError> {
    if s.bus.active(Slot::Mcp).is_some() {
        let server_ids = configured_mcp_server_ids(s);
        let (sids, peers, skip) = match infer_target_mcp_server(target, &server_ids) {
            Some(sid) => (vec![sid.to_string()], false, true),
            None => (Vec::new(), include_peers, false),
        };
        let scoped = catalog_scoped(s, caller, agent, true, peers, Some(sids), skip).await?;
        if let Some(found) = resolve_from_catalog(s, &scoped, target).await {
            return Ok(Some(found));
        }
    }
    let entries = catalog_scoped(s, caller, agent, true, include_peers, None, false).await?;
    Ok(resolve_from_catalog(s, &entries, target).await)
}

pub(super) async fn invoke_mcp_bus_with_oauth_retry(
    s: &Shared,
    method: &str,
    payload: &[u8],
    server_id_hint: Option<&str>,
) -> Result<Vec<u8>, PluginError> {
    ensure_oauth_ready(s, server_id_hint).await;
    let err = match s
        .bus
        .invoke(&s.mcp_call_ctx(CONTROL_BUDGET), Slot::Mcp, method, payload)
        .await
        .map_err(|e| e.into_plugin_error())
    {
        Ok(bytes) => return Ok(bytes),
        Err(e) => e,
    };
    let Some((server_id, stale_hash)) = parse_oauth_401_signal(&err) else {
        return Err(err);
    };
    if !try_refresh_after_401(s, &server_id, stale_hash.as_deref()).await {
        return Err(err);
    }
    s.invalidate_mcp_catalog_cache();
    let retry = s
        .bus
        .invoke(&s.mcp_call_ctx(CONTROL_BUDGET), Slot::Mcp, method, payload)
        .await
        .map_err(|e| e.into_plugin_error());
    if let Err(ref retry_err) = retry
        && let Some((sid2, stale_hash2)) = parse_oauth_401_signal(retry_err)
    {
        mark_oauth_rejected_dead(s, &sid2, stale_hash2.as_deref()).await;
    }
    retry
}

#[allow(clippy::too_many_arguments)]
async fn discover_catalog_fanout(
    s: &Shared,
    agent: Option<&str>,
    include_dynamic: bool,
    server_ids: Vec<String>,
    skip_reflected_and_peers: bool,
    peers: Value,
    plugin_tools_json: Vec<Value>,
    available_media_models: Vec<Value>,
) -> Result<Vec<Value>, PluginError> {
    let needs_extras = !skip_reflected_and_peers
        && (!plugin_tools_json.is_empty() || peers.as_array().is_some_and(|a| !a.is_empty()));

    let servers_fut = stream::iter(server_ids.into_iter().enumerate().map(
        |(idx, sid)| async move {
            let per_server_ctx = json!({
                "agent": agent,
                "include_dynamic": include_dynamic,
                "peers": [],
                "plugin_tools": [],
                "available_media_models": [],
                "server_ids": [sid],
                "skip_reflected_and_peers": true,
            });
            let res = discover_catalog_with_oauth_retry(s, per_server_ctx, Some(&sid)).await;
            (idx, sid, res)
        },
    ))
    .buffer_unordered(MAX_CONCURRENT_SERVER_DISCOVER)
    .collect::<Vec<_>>();

    let extras_fut = async {
        if !needs_extras {
            return None;
        }
        let extras_ctx = json!({
            "agent": agent,
            "include_dynamic": include_dynamic,
            "peers": peers,
            "plugin_tools": plugin_tools_json,
            "available_media_models": available_media_models,
            "server_ids": [],
        });
        Some(discover_catalog_with_oauth_retry(s, extras_ctx, None).await)
    };

    let (mut server_results, extras_res) = tokio::join!(servers_fut, extras_fut);
    server_results.sort_by_key(|(idx, _, _)| *idx);

    let mut merged = Vec::new();
    let mut any_ok = false;
    let mut first_err: Option<PluginError> = None;

    for (_, sid, res) in server_results {
        match res {
            Ok(items) => {
                any_ok = true;
                merged.extend(items);
            }
            Err(err) => {
                tracing::warn!(server = %sid, error = %err, "MCP 服务目录探测失败，已跳过");
                first_err.get_or_insert(err);
            }
        }
    }

    if let Some(res) = extras_res {
        match res {
            Ok(items) => {
                any_ok = true;
                merged.extend(items);
            }
            Err(err) => {
                tracing::warn!(error = %err, "MCP 本地工具与对等节点目录探测失败，已跳过");
                first_err.get_or_insert(err);
            }
        }
    }

    if !any_ok && let Some(err) = first_err {
        return Err(err);
    }
    Ok(merged)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fanout_skips_when_all_dynamic_and_not_expanding_dynamic() {
        let settings = json!({
            "servers": [
                {"id": "context7"},
                {"id": "exa"},
                {"id": "firecrawl"}
            ],
            "assignments": [
                {"id": "context7", "enabled": true, "load_mode": "dynamic", "targets": {"mode": "global"}},
                {"id": "exa", "enabled": true, "load_mode": "dynamic", "targets": {"mode": "global"}},
                {"id": "firecrawl", "enabled": true, "load_mode": "dynamic", "targets": {"mode": "global"}}
            ]
        });
        assert_eq!(
            select_fanout_server_ids_from_settings(&settings, Some("opencode"), false),
            None
        );
        assert_eq!(
            select_fanout_server_ids_from_settings(&settings, Some("opencode"), true),
            Some(vec![
                "context7".to_string(),
                "exa".to_string(),
                "firecrawl".to_string()
            ])
        );
    }

    #[test]
    fn fanout_excludes_disabled_and_non_matching_agent_servers() {
        let settings = json!({
            "servers": [
                {"id": "context7"},
                {"id": "github"},
                {"id": "claude-only"},
                {"id": "exa"}
            ],
            "assignments": [
                {"id": "context7", "enabled": true, "load_mode": "dynamic", "targets": {"mode": "global"}},
                {"id": "github", "enabled": false, "load_mode": "dynamic", "targets": {"mode": "global"}},
                {"id": "claude-only", "enabled": true, "load_mode": "dynamic", "targets": {"mode": "specific", "agents": ["claude"]}},
                {"id": "exa", "enabled": true, "load_mode": "dynamic", "targets": {"mode": "global"}}
            ]
        });
        assert_eq!(
            select_fanout_server_ids_from_settings(&settings, Some("opencode"), true),
            Some(vec!["context7".to_string(), "exa".to_string()])
        );
        assert_eq!(
            select_fanout_server_ids_from_settings(&settings, Some("claude"), true),
            Some(vec![
                "context7".to_string(),
                "claude-only".to_string(),
                "exa".to_string()
            ])
        );
    }

    #[test]
    fn fanout_triggers_for_multiple_static_servers_even_without_dynamic() {
        let settings = json!({
            "servers": [
                {"id": "s1"},
                {"id": "s2"},
                {"id": "d1"}
            ],
            "assignments": [
                {"id": "s1", "enabled": true, "load_mode": "static", "targets": {"mode": "global"}},
                {"id": "d1", "enabled": true, "load_mode": "dynamic", "targets": {"mode": "global"}}
            ]
        });
        // s2 has no explicit assignment -> defaults to enabled + global + static
        assert_eq!(
            select_fanout_server_ids_from_settings(&settings, None, false),
            Some(vec!["s1".to_string(), "s2".to_string(), "d1".to_string()])
        );
    }

    #[test]
    fn fanout_returns_none_for_single_rpc_server() {
        let settings = json!({
            "servers": [
                {"id": "only-one"},
                {"id": "disabled-one"}
            ],
            "assignments": [
                {"id": "only-one", "enabled": true, "load_mode": "dynamic", "targets": {"mode": "global"}},
                {"id": "disabled-one", "enabled": false, "load_mode": "dynamic", "targets": {"mode": "global"}}
            ]
        });
        assert_eq!(
            select_fanout_server_ids_from_settings(&settings, Some("opencode"), true),
            None
        );
    }
}
