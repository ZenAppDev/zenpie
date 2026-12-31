use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{RawQuery, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use zenpie_api::{
    FEDERATION_PROTOCOL_VERSION, FederationCatalog, FederationMcpService, FederationMcpTool,
    FederationModel, McpServerToolInfo, ModelProviderOrigin, NetworkZone, PeerHealth,
    ProviderModelFetchStatus, ProviderModelItem, ProviderModelLimit, ProviderQuotaEntry,
    ProviderQuotaStatus, RefreshProviderQuotaRequest, federation_headers,
};
use zenpie_core::config::{GatewayConfig, ModelPolicyConfig};
use zenpie_core::router::RouteGroupConfig;
use zenpie_host::bus::{ErrorCode, PluginError};
use zenpie_x::json::{Map, Value, json};

use super::InboundProtocol;
use super::auth::{
    Caller, FederationContext, attach_request_id, authenticate, authenticate_for,
    check_federation_headers, check_federation_headers_for, pipeline_error_for,
};
use super::mcp::{CatalogEntry, local_mcp_catalog};
use super::route_resolve::ask_router;
use super::sanitize_query_api_key;
use crate::gateway::pipeline::PipelineResponse;
use crate::gateway::protocol::{normalize_protocol_list, same_protocol};
use crate::gateway::provider_models::{
    active_provider_plugins, has_configured_key, normalize_effort_list,
};
use crate::gateway::{Json, Query, Shared};

#[derive(Debug, Clone)]
struct LocalModelEntry {
    id: String,
    display_name: Option<String>,
    protocols: Vec<String>,
    allow_protocol_translation: bool,
    providers: Vec<ModelProviderOrigin>,
    has_peer: bool,
    limit: Option<ProviderModelLimit>,
    reasoning_efforts: Vec<String>,
    default_reasoning_effort: Option<String>,
}

struct RawOrigin {
    plugin: String,
    provider: String,
    pool: String,
    up_model: String,
}

fn non_empty_or<'a>(s: &'a str, fallback: &'a str) -> &'a str {
    let t = s.trim();
    if t.is_empty() { fallback } else { t }
}

fn default_protocols() -> Vec<String> {
    zenpie_core::router::CHAT_PROTOCOLS
        .iter()
        .map(|s| (*s).to_string())
        .collect()
}

fn merge_meta(
    dst_limit: &mut Option<ProviderModelLimit>,
    dst_efforts: &mut Vec<String>,
    dst_default: &mut Option<String>,
    limit: Option<&ProviderModelLimit>,
    efforts: &[String],
    default: Option<&String>,
) {
    if dst_limit.is_none() && limit.is_some() {
        *dst_limit = limit.cloned();
    }
    dst_efforts.extend(efforts.iter().cloned());
    if dst_default.is_none() && default.is_some() {
        *dst_default = default.cloned();
    }
}

fn push_unique_origin(
    list: &mut Vec<ModelProviderOrigin>,
    plugin: &str,
    provider: &str,
    label: &str,
) {
    let origin = ModelProviderOrigin {
        plugin: plugin.to_string(),
        provider: provider.to_string(),
        label: label.to_string(),
    };
    if !list.contains(&origin) {
        list.push(origin);
    }
}

fn is_unconfigured_provider_candidate(
    cfg: &GatewayConfig,
    active_plugins: &BTreeSet<String>,
    pm_by_key: &std::collections::HashMap<(&str, &str), &zenpie_api::ProviderModelsEntry>,
    target: (&str, &str, &str),
    auto_discovered: bool,
    route_name: &str,
    up_model: &str,
) -> bool {
    let (plugin, provider, pool) = target;
    if plugin.is_empty() || provider.is_empty() || !active_plugins.contains(plugin) {
        return false;
    }
    if has_configured_key(cfg, plugin, non_empty_or(pool, provider)) {
        return false;
    }
    let pm_entry = pm_by_key.get(&(plugin, provider)).copied();
    if pm_entry.is_some_and(crate::gateway::provider_models::entry_has_usable_models) {
        return false;
    }
    if auto_discovered
        || route_name == up_model
        || cfg
            .keypools
            .get(plugin)
            .is_some_and(|pools| pools.values().any(|p| !p.keys.is_empty()))
    {
        return true;
    }
    pm_entry.is_some_and(|e| e.status == ProviderModelFetchStatus::Unconfigured)
}

fn extract_raw_origins(
    m: &Value,
    exact_route: Option<&RouteGroupConfig>,
    id: &str,
) -> (Vec<RawOrigin>, bool) {
    let mut raw_origins: Vec<RawOrigin> = m
        .get("origins")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|o| {
                    let provider = o.get("provider")?.as_str()?.trim();
                    if provider.is_empty() {
                        return None;
                    }
                    let plugin = o
                        .get("plugin")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .trim();
                    let up_model = o
                        .get("model")
                        .and_then(Value::as_str)
                        .map_or(id, |s| non_empty_or(s, id));
                    let pool = o
                        .get("pool")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                        .or_else(|| {
                            exact_route.and_then(|r| {
                                r.candidates
                                    .iter()
                                    .find(|c| {
                                        !c.is_peer()
                                            && c.provider.as_deref() == Some(provider)
                                            && (plugin.is_empty()
                                                || c.plugin.as_deref() == Some(plugin))
                                    })
                                    .and_then(|c| c.pool.clone())
                                    .filter(|s| !s.trim().is_empty())
                            })
                        })
                        .unwrap_or_else(|| provider.to_string());
                    Some(RawOrigin {
                        plugin: plugin.to_string(),
                        provider: provider.to_string(),
                        pool,
                        up_model: up_model.to_string(),
                    })
                })
                .collect()
        })
        .unwrap_or_default();

    let mut has_peer = m
        .get("has_peer_candidates")
        .and_then(Value::as_bool)
        .unwrap_or(false)
        || exact_route.is_some_and(|r| r.candidates.iter().any(|c| c.enabled && c.is_peer()));

    if raw_origins.is_empty()
        && let Some(route) = exact_route
    {
        for c in route.candidates.iter().filter(|c| c.enabled) {
            if c.is_peer() {
                has_peer = true;
                continue;
            }
            let provider = c.provider.as_deref().unwrap_or_default().trim();
            if provider.is_empty() {
                continue;
            }
            let plugin = c.plugin.as_deref().unwrap_or_default().trim();
            let pool = non_empty_or(c.pool.as_deref().unwrap_or_default(), provider);
            let up_model = non_empty_or(&c.model, id);
            raw_origins.push(RawOrigin {
                plugin: plugin.to_string(),
                provider: provider.to_string(),
                pool: pool.to_string(),
                up_model: up_model.to_string(),
            });
        }
    }
    (raw_origins, has_peer)
}

async fn local_models(s: &Shared, caller: &Caller, agent: Option<&str>) -> Vec<LocalModelEntry> {
    let cfg = s.config();
    let active_plugins = active_provider_plugins(s);
    let has_gateway_plugins = s.has_any_plugins();
    let mut live_provider_plugins = active_plugins.clone();
    live_provider_plugins.extend(s.bus.active_multi(zenpie_host::Slot::Provider));
    let pm_snap = s.provider_models.snapshot_for_active_plugins(
        zenpie_x::now_unix_secs(),
        &cfg,
        &active_plugins,
    );
    let router_cfg = crate::gateway::state::effective_router_config(s);
    let peer_catalogs = s.peers.catalogs();

    let mut provider_labels: BTreeMap<(&str, &str), &str> = BTreeMap::new();
    let mut provider_only_labels: BTreeMap<&str, &str> = BTreeMap::new();
    let mut provider_only_plugins: BTreeMap<&str, &str> = BTreeMap::new();
    let mut pm_by_key: std::collections::HashMap<(&str, &str), &zenpie_api::ProviderModelsEntry> =
        std::collections::HashMap::with_capacity(pm_snap.providers.len());
    let disabled_routes: std::collections::HashSet<&str> = router_cfg
        .routes
        .iter()
        .filter(|r| !r.enabled)
        .map(|r| r.name.as_str())
        .collect();
    let mut model_meta: BTreeMap<(&str, &str, &str), &ProviderModelItem> = BTreeMap::new();
    let mut model_id_index: BTreeMap<&str, Vec<(&str, &str, &str, &ProviderModelItem)>> =
        BTreeMap::new();
    for entry in &pm_snap.providers {
        pm_by_key.insert((&entry.plugin_id, &entry.provider_id), entry);
        if entry.status == ProviderModelFetchStatus::Unconfigured {
            continue;
        }
        let lbl = non_empty_or(&entry.label, &entry.provider_id);
        provider_labels.insert((&entry.plugin_id, &entry.provider_id), lbl);
        provider_only_labels
            .entry(&entry.provider_id)
            .or_insert(lbl);
        provider_only_plugins
            .entry(&entry.provider_id)
            .or_insert(&entry.plugin_id);
        for item in &entry.models {
            model_meta.insert((&entry.plugin_id, &entry.provider_id, &item.id), item);
            model_id_index.entry(&item.id).or_default().push((
                &entry.plugin_id,
                &entry.provider_id,
                lbl,
                item,
            ));
        }
    }

    let mut out = Vec::new();
    let mut seen_ids = BTreeSet::new();

    if let Ok(Value::Array(items)) =
        ask_router(s, json!({"op": "list-models", "agent": agent})).await
    {
        for m in &items {
            let Some(id) = m.get("id").and_then(Value::as_str).or_else(|| m.as_str()) else {
                continue;
            };
            if disabled_routes.contains(id) || !caller.allows_model(id, id) {
                continue;
            }
            let protocols = m
                .get("protocols")
                .and_then(Value::as_array)
                .map(|arr| normalize_protocol_list(arr.iter().filter_map(Value::as_str)))
                .filter(|v| !v.is_empty())
                .unwrap_or_else(default_protocols);
            let pure_passthrough = is_pure_passthrough_slice(&protocols);
            let allow_protocol_translation = !pure_passthrough
                && m.get("allow_protocol_translation")
                    .and_then(Value::as_bool)
                    .unwrap_or(true);
            let exact_route = router_cfg.resolve_route_exact(id);
            let route_auto = exact_route.as_ref().is_some_and(|r| r.auto_discovered);
            let (raw_origins, has_peer_candidates) =
                extract_raw_origins(m, exact_route.as_deref(), id);

            let mut enabled_providers = Vec::new();
            let mut merged_display_name: Option<String> = exact_route
                .as_ref()
                .and_then(|r| r.display_name.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let mut merged_limit = None;
            let mut merged_efforts = Vec::new();
            let mut default_effort = None;

            if !raw_origins.is_empty() {
                for o in &raw_origins {
                    let eff_plugin = if o.plugin.is_empty() {
                        provider_only_plugins
                            .get(o.provider.as_str())
                            .copied()
                            .unwrap_or_default()
                    } else {
                        &o.plugin
                    };
                    if (has_gateway_plugins
                        && !eff_plugin.is_empty()
                        && !live_provider_plugins.contains(eff_plugin))
                        || (!eff_plugin.is_empty()
                            && !cfg.is_model_enabled(eff_plugin, &o.provider, &o.up_model))
                        || (!s.provider_models.is_anonymous(eff_plugin, &o.provider)
                            && is_unconfigured_provider_candidate(
                                &cfg,
                                &active_plugins,
                                &pm_by_key,
                                (eff_plugin, &o.provider, &o.pool),
                                route_auto,
                                id,
                                &o.up_model,
                            ))
                    {
                        continue;
                    }
                    if let Some(meta) =
                        model_meta.get(&(eff_plugin, o.provider.as_str(), o.up_model.as_str()))
                    {
                        if meta.is_media_only_model() {
                            continue;
                        }
                        merge_meta(
                            &mut merged_limit,
                            &mut merged_efforts,
                            &mut default_effort,
                            meta.limit.as_ref(),
                            &meta.reasoning_efforts,
                            meta.default_reasoning_effort.as_ref(),
                        );
                    }
                    let label = provider_labels
                        .get(&(eff_plugin, o.provider.as_str()))
                        .or_else(|| provider_only_labels.get(o.provider.as_str()))
                        .copied()
                        .unwrap_or(&o.provider);
                    if merged_display_name.is_none()
                        && let Some(meta) =
                            model_meta.get(&(eff_plugin, o.provider.as_str(), o.up_model.as_str()))
                    {
                        let title =
                            zenpie_api::model_names::agent_title(&o.up_model, Some(meta), label);
                        if !title.trim().is_empty() && title != id {
                            merged_display_name = Some(title);
                        }
                    }
                    push_unique_origin(&mut enabled_providers, eff_plugin, &o.provider, label);
                }
                if enabled_providers.is_empty() && !has_peer_candidates {
                    continue;
                }
            } else if !has_peer_candidates && let Some(matches) = model_id_index.get(id) {
                if !matches
                    .iter()
                    .any(|(_, _, _, item)| item.enabled && !item.is_media_only_model())
                {
                    continue;
                }
                for &(plugin, provider, label, item) in matches {
                    if !item.enabled || item.is_media_only_model() {
                        continue;
                    }
                    push_unique_origin(&mut enabled_providers, plugin, provider, label);
                    merge_meta(
                        &mut merged_limit,
                        &mut merged_efforts,
                        &mut default_effort,
                        item.limit.as_ref(),
                        &item.reasoning_efforts,
                        item.default_reasoning_effort.as_ref(),
                    );
                }
            }

            let mut has_visible_peer = false;
            if let Some(route) = &exact_route {
                for c in route.candidates.iter().filter(|c| c.enabled && c.is_peer()) {
                    let Some(peer_id) = c.resolved_peer_id() else {
                        continue;
                    };
                    let allowed = cfg.peers.iter().find(|p| p.id == peer_id).is_some_and(|p| {
                        p.enabled
                            && caller.allows_zone_env(
                                NetworkZone::parse_lossy(&p.zone),
                                p.env.as_deref(),
                            )
                    });
                    if !allowed {
                        continue;
                    }
                    has_visible_peer = true;
                    let up_model = non_empty_or(&c.model, id);
                    if let Some((health, cat)) = peer_catalogs.get(peer_id)
                        && *health != PeerHealth::Unreachable
                        && let Some(pm) = cat.models.iter().find(|m| m.id == up_model)
                    {
                        merge_meta(
                            &mut merged_limit,
                            &mut merged_efforts,
                            &mut default_effort,
                            pm.limit.as_ref(),
                            &pm.reasoning_efforts,
                            pm.default_reasoning_effort.as_ref(),
                        );
                    }
                }
            }
            if enabled_providers.is_empty()
                && has_peer_candidates
                && exact_route.is_some()
                && !has_visible_peer
            {
                continue;
            }

            let reasoning_efforts = if pure_passthrough {
                default_effort = None;
                Vec::new()
            } else if let Some(explicit) = exact_route
                .as_ref()
                .map(|r| normalize_effort_list(&r.reasoning_efforts))
                .filter(|v| !v.is_empty())
            {
                default_effort =
                    default_effort.filter(|d| explicit.iter().any(|e| e.eq_ignore_ascii_case(d)));
                explicit
            } else {
                normalize_effort_list(&merged_efforts)
            };
            if let Some(ctx) = exact_route
                .as_ref()
                .and_then(|r| r.max_context_tokens)
                .filter(|&v| v > 0)
            {
                merged_limit = Some(ProviderModelLimit {
                    context: Some(ctx),
                    output: merged_limit.and_then(|l| l.output).map(|o| o.min(ctx)),
                });
            }
            if seen_ids.insert(id.to_string()) {
                out.push(LocalModelEntry {
                    id: id.to_string(),
                    display_name: merged_display_name,
                    protocols,
                    allow_protocol_translation,
                    providers: enabled_providers,
                    has_peer: has_visible_peer || has_peer_candidates,
                    limit: merged_limit,
                    reasoning_efforts,
                    default_reasoning_effort: default_effort,
                });
            }
        }
    }

    for entry in pm_snap
        .providers
        .iter()
        .filter(|e| crate::gateway::provider_models::entry_has_usable_models(e))
    {
        let label = non_empty_or(&entry.label, &entry.provider_id);
        for item in entry
            .models
            .iter()
            .filter(|i| i.enabled && !i.id.trim().is_empty() && !i.is_media_only_model())
        {
            let qualified = format!("{}/{}", entry.provider_id, item.id);
            if router_cfg.is_direct_model_disabled(&qualified)
                || !caller.allows_model(&qualified, &item.id)
                || !seen_ids.insert(qualified.clone())
            {
                continue;
            }
            let mut protocols = normalize_protocol_list(item.protocols.iter().map(String::as_str));
            if protocols.is_empty() {
                protocols = normalize_protocol_list(entry.protocols.iter().map(String::as_str));
            }
            if protocols.is_empty() {
                protocols.push("openai_chat".to_string());
            }
            let pure = is_pure_passthrough_slice(&protocols);
            let title = zenpie_api::model_names::agent_title(&item.id, Some(item), label);
            let display_name = (!title.trim().is_empty() && title != qualified).then_some(title);
            out.push(LocalModelEntry {
                id: qualified,
                display_name,
                protocols,
                allow_protocol_translation: !pure,
                providers: vec![ModelProviderOrigin {
                    plugin: entry.plugin_id.clone(),
                    provider: entry.provider_id.clone(),
                    label: label.to_string(),
                }],
                has_peer: false,
                limit: item.limit.clone(),
                reasoning_efforts: if pure {
                    Vec::new()
                } else {
                    item.reasoning_efforts.clone()
                },
                default_reasoning_effort: if pure {
                    None
                } else {
                    item.default_reasoning_effort.clone()
                },
            });
        }
    }
    out
}

pub(super) fn is_pure_passthrough_slice(protocols: &[String]) -> bool {
    !protocols.is_empty()
        && protocols
            .iter()
            .all(|p| zenpie_core::router::is_passthrough_only_protocol(p))
}

pub(super) fn supports_any(declared: &[String], targets: &[&str]) -> bool {
    declared
        .iter()
        .any(|p| targets.iter().any(|t| same_protocol(p, t)))
}

fn reachable_via_translation(
    declared: &[String],
    allow_translation: bool,
    translatable: &[String],
) -> bool {
    allow_translation
        && !translatable.is_empty()
        && !is_pure_passthrough_slice(declared)
        && declared
            .iter()
            .any(|p| translatable.iter().any(|t| same_protocol(p, t)))
}

fn proto_reach(
    protocols: &[String],
    allow_translation: bool,
    native_targets: &[&str],
    translatable: &[String],
    empty_is_native: bool,
) -> (bool, bool) {
    let native =
        (empty_is_native && protocols.is_empty()) || supports_any(protocols, native_targets);
    let translated =
        !native && reachable_via_translation(protocols, allow_translation, translatable);
    (native, translated)
}

type PeerModelVisitor<'a> = &'a mut dyn FnMut(
    NetworkZone,
    &zenpie_core::config::PeerRecord,
    &FederationModel,
    String,
    Vec<String>,
);

fn for_each_visible_peer_model(
    s: &Shared,
    cfg: &GatewayConfig,
    caller: &Caller,
    fed: &FederationContext,
    f: PeerModelVisitor<'_>,
) {
    if fed.no_peer_forward {
        return;
    }
    let catalogs = s.peers.catalogs();
    for peer in cfg.peers.iter().filter(|p| p.enabled) {
        let pzone = NetworkZone::parse_lossy(&peer.zone);
        if !caller.allows_zone_env(pzone, peer.env.as_deref()) {
            continue;
        }
        let Some((health, cat)) = catalogs.get(&peer.id) else {
            continue;
        };
        if *health == PeerHealth::Unreachable {
            continue;
        }
        let prefix = format!("{}/", peer.id);
        for m in &cat.models {
            let qualified = if m.id.starts_with(&prefix) {
                m.id.clone()
            } else {
                format!("{prefix}{}", m.id)
            };
            if cfg.router.is_direct_model_disabled(&qualified)
                || !caller.allows_model(&qualified, &m.id)
            {
                continue;
            }
            let protos = normalize_protocol_list(m.protocols.iter().map(String::as_str));
            f(pzone, peer, m, qualified, protos);
        }
    }
}

fn sanitize_federation_endpoint(raw: &str) -> Option<String> {
    let mut parsed = zenpie_x::url::Url::parse(raw.trim()).ok()?;
    let _ = parsed.set_username("");
    let _ = parsed.set_password(None);
    parsed.set_query(None);
    parsed.set_fragment(None);
    Some(parsed.to_string())
}

fn strip_service_bracket_prefix(desc: &str, label: &str) -> String {
    let t = desc.trim();
    t.strip_prefix(&format!("[{label}]"))
        .map_or(t, str::trim)
        .to_string()
}

fn build_federation_mcp_catalog(
    s: &Shared,
    cfg: &GatewayConfig,
    entries: Vec<CatalogEntry>,
) -> (Vec<FederationMcpTool>, Vec<FederationMcpService>) {
    let mut server_meta: BTreeMap<String, (String, Option<String>)> = BTreeMap::new();
    if let Some(mcp_pid) = crate::gateway::mcp_servers::find_mcp_plugin_id_readonly(s, cfg) {
        let settings = cfg.settings(&mcp_pid, crate::gateway::mcp_servers::MODULE);
        for item in settings
            .get("servers")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            if let Some(id) = item
                .get("id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|v| !v.is_empty())
            {
                let label = item
                    .get("label")
                    .and_then(Value::as_str)
                    .map_or(id, |v| non_empty_or(v, id))
                    .to_string();
                let ep = item
                    .get("url")
                    .and_then(Value::as_str)
                    .and_then(sanitize_federation_endpoint);
                server_meta.insert(id.to_string(), (label, ep));
            }
        }
    }

    let mut plugin_ids = s.active_slot_plugin_ids(zenpie_host::Slot::Tools);
    plugin_ids.sort();
    plugin_ids.dedup();
    let plugin_labels: BTreeMap<String, String> = s
        .plugin_display_meta_map(&plugin_ids)
        .into_iter()
        .map(|(id, (name, _))| {
            let lbl = non_empty_or(&name, &id).to_string();
            (id, lbl)
        })
        .collect();

    let mut local_tools = Vec::new();
    let mut services: Vec<FederationMcpService> = Vec::new();
    let mut svc_index: BTreeMap<String, usize> = BTreeMap::new();

    for e in entries
        .into_iter()
        .filter(|e| !e.placeholder && e.peer.is_none())
    {
        let (service_id, service_label, service_endpoint, raw_tool_name) =
            if let Some((plugin_id, tool_name)) = &e.plugin_tool {
                let lbl = plugin_labels
                    .get(plugin_id)
                    .cloned()
                    .unwrap_or_else(|| plugin_id.clone());
                (format!("tool:{plugin_id}"), lbl, None, tool_name.clone())
            } else if let Some((srv_id, tool_name)) = e.id.split_once("::") {
                let (lbl, ep) = match server_meta.get(srv_id) {
                    Some((l, ep)) => (l.clone(), ep.clone()),
                    None => {
                        let inferred = e
                            .description
                            .trim()
                            .strip_prefix('[')
                            .and_then(|r| r.split_once(']').map(|(b, _)| b.trim()))
                            .filter(|s| !s.is_empty())
                            .unwrap_or(srv_id)
                            .to_string();
                        (inferred, None)
                    }
                };
                (srv_id.to_string(), lbl, ep, tool_name.to_string())
            } else {
                (e.id.clone(), e.name.clone(), None, e.name.clone())
            };

        let idx = *svc_index.entry(service_id.clone()).or_insert_with(|| {
            let i = services.len();
            services.push(FederationMcpService {
                id: service_id.clone(),
                label: service_label,
                endpoint: service_endpoint,
                tool_count: 0,
                tools: Vec::new(),
            });
            i
        });
        let svc = &mut services[idx];
        svc.tool_count += 1;
        svc.tools.push(McpServerToolInfo {
            name: raw_tool_name,
            title: e.title,
            description: strip_service_bracket_prefix(&e.description, &svc.label),
        });
        local_tools.push(FederationMcpTool {
            id: e.id,
            name: e.name,
            description: e.description,
            suggested_load_mode: e.load_mode,
            input_schema: e.schema,
            service_id: Some(service_id),
        });
    }
    (local_tools, services)
}

pub(super) async fn federation_catalog(
    State(s): State<Arc<Shared>>,
    headers: HeaderMap,
) -> Response {
    let caller = match authenticate(&s, &headers) {
        Ok(c) => c,
        Err(r) => return r,
    };
    let fed = match check_federation_headers(&s, &headers) {
        Ok(f) => f,
        Err(r) => return r,
    };
    let effective_agent = caller.agent.as_deref().or(fed.agent_hint.as_deref());
    let cfg = s.config();
    let models = local_models(&s, &caller, effective_agent)
        .await
        .into_iter()
        .map(|m| FederationModel {
            id: m.id,
            display_name: m.display_name,
            protocols: m.protocols,
            health: "healthy".into(),
            upstream_summary: None,
            reasoning_efforts: m.reasoning_efforts,
            default_reasoning_effort: m.default_reasoning_effort,
            limit: m.limit,
        })
        .collect();
    let (mcp_tools, mcp_services) =
        match local_mcp_catalog(&s, Some(&caller), effective_agent, true, json!([])).await {
            Ok(entries) => build_federation_mcp_catalog(&s, &cfg, entries),
            Err(_) => (Vec::new(), Vec::new()),
        };
    let cat = FederationCatalog {
        protocol_version: FEDERATION_PROTOCOL_VERSION,
        instance_id: s.instance_id().to_string(),
        name: cfg.env.clone().unwrap_or_else(|| "zenpie".into()),
        zone: NetworkZone::parse_lossy(&cfg.zone),
        env: cfg.env.clone(),
        revision: s.revision(),
        capabilities: vec![
            "inference".into(),
            "mcp".into(),
            "catalog".into(),
            "quota".into(),
        ],
        models,
        mcp_tools,
        mcp_services,
    };
    attach_request_id(Json(cat).into_response(), &fed.request_id)
}

#[derive(Debug, Deserialize, Default)]
pub(super) struct FederationQuotaQuery {
    #[serde(default)]
    force: bool,
}

fn sanitize_federation_quota_entry(mut entry: ProviderQuotaEntry) -> ProviderQuotaEntry {
    if let Some(q) = entry.quota.as_mut() {
        q.raw = None;
    }
    entry.node_id = None;
    entry.node_name = None;
    entry.node_zone = None;
    entry
}

pub(super) async fn federation_quota(
    State(s): State<Arc<Shared>>,
    headers: HeaderMap,
    Query(q): Query<FederationQuotaQuery>,
) -> Response {
    let _caller = match authenticate(&s, &headers) {
        Ok(c) => c,
        Err(r) => return r,
    };
    let fed = match check_federation_headers(&s, &headers) {
        Ok(f) => f,
        Err(r) => return r,
    };
    let now = zenpie_x::now_unix_secs();
    let mut resp = s
        .quota_cache
        .get_or_fetch(true, q.force, now, |held| {
            crate::gateway::admin::fetch_providers_quota(&s, true, held)
        })
        .await;
    resp.entries = resp
        .entries
        .into_iter()
        .filter(|e| {
            matches!(
                e.status,
                ProviderQuotaStatus::Ok | ProviderQuotaStatus::Error
            )
        })
        .map(sanitize_federation_quota_entry)
        .collect();
    resp.remote_nodes = Vec::new();
    attach_request_id(Json(resp).into_response(), &fed.request_id)
}

pub(super) async fn federation_quota_refresh(
    State(s): State<Arc<Shared>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let _caller = match authenticate(&s, &headers) {
        Ok(c) => c,
        Err(r) => return r,
    };
    let fed = match check_federation_headers(&s, &headers) {
        Ok(f) => f,
        Err(r) => return r,
    };
    let req: RefreshProviderQuotaRequest = match zenpie_x::json::from_slice(&body) {
        Ok(r) => r,
        Err(e) => {
            return attach_request_id(
                super::auth::error(
                    StatusCode::BAD_REQUEST,
                    "invalid_request",
                    format!("请求体 JSON 格式错误：{e}"),
                ),
                &fed.request_id,
            );
        }
    };
    let plugin_id = req.plugin_id.trim().to_string();
    let provider_id = req.provider_id.trim().to_string();
    if plugin_id.is_empty() || provider_id.is_empty() {
        return attach_request_id(
            super::auth::error(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "plugin_id 与 provider_id 不能为空",
            ),
            &fed.request_id,
        );
    }
    let now = zenpie_x::now_unix_secs();
    let entry = s
        .quota_cache
        .refresh_single(&plugin_id, &provider_id, now, || {
            crate::gateway::admin::fetch_single_provider_quota(&s, &plugin_id, &provider_id)
        })
        .await;
    let sanitized = sanitize_federation_quota_entry(entry);
    attach_request_id(Json(sanitized).into_response(), &fed.request_id)
}

fn attach_limit_and_translated(
    item: &mut Value,
    policy: &ModelPolicyConfig,
    agent: Option<&str>,
    limit: Option<&ProviderModelLimit>,
    translated: bool,
) {
    if let Some(lim) = limit
        && let Some(lim_val) = format_capped_limit(policy, agent, lim)
    {
        item["limit"] = lim_val;
    }
    if translated {
        item["translated"] = Value::Bool(true);
    }
}

pub(super) async fn models(State(s): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    let caller = match authenticate(&s, &headers) {
        Ok(c) => c,
        Err(r) => return r,
    };
    let fed = match check_federation_headers(&s, &headers) {
        Ok(f) => f,
        Err(r) => return r,
    };
    let agent = caller.agent.as_deref().or(fed.agent_hint.as_deref());
    let cfg = s.config();
    let local_zone = NetworkZone::parse_lossy(&cfg.zone);
    let mut openai_targets = s.protocol.translatable_targets(&s, "openai_chat").await;
    for t in s
        .protocol
        .translatable_targets(&s, "openai_responses")
        .await
    {
        if !openai_targets.contains(&t) {
            openai_targets.push(t);
        }
    }
    let openai_native = &["openai_chat", "openai_responses"];
    let mut data = Vec::new();
    if caller.allows_zone_env(local_zone, cfg.env.as_deref()) {
        for m in local_models(&s, &caller, agent).await {
            let (_, translated) = proto_reach(
                &m.protocols,
                m.allow_protocol_translation,
                openai_native,
                &openai_targets,
                false,
            );
            let owned_by = if m.providers.len() == 1 && !m.has_peer {
                non_empty_or(&m.providers[0].label, &m.providers[0].provider)
            } else {
                "zenpie"
            };
            let mut item = json!({
                "id": m.id,
                "object": "model",
                "owned_by": owned_by,
                "zone": local_zone.as_str(),
            });
            if !m.protocols.is_empty() {
                item["protocols"] = json!(m.protocols);
            }
            if !m.providers.is_empty() {
                item["providers"] = zenpie_x::json::to_value(&m.providers).unwrap_or(json!([]));
            }
            if !m.reasoning_efforts.is_empty() {
                item["reasoning_efforts"] = json!(m.reasoning_efforts);
            }
            if let Some(def) = &m.default_reasoning_effort {
                item["default_reasoning_effort"] = json!(def);
            }
            attach_limit_and_translated(
                &mut item,
                &cfg.model_policy,
                agent,
                m.limit.as_ref(),
                translated,
            );
            data.push(item);
        }
    }
    for_each_visible_peer_model(
        &s,
        &cfg,
        &caller,
        &fed,
        &mut |pzone, peer, m, qualified, protos| {
            let (_, translated) = proto_reach(&protos, true, openai_native, &openai_targets, true);
            let mut item = json!({
                "id": qualified,
                "object": "model",
                "owned_by": format!("peer:{}", peer.id),
                "zone": pzone.as_str(),
                "env": peer.env,
            });
            if !protos.is_empty() {
                item["protocols"] = json!(protos);
            }
            if !is_pure_passthrough_slice(&protos) {
                let efforts = normalize_effort_list(&m.reasoning_efforts);
                if !efforts.is_empty() {
                    item["reasoning_efforts"] = json!(efforts);
                }
                if let Some(def) = m
                    .default_reasoning_effort
                    .as_deref()
                    .map(str::trim)
                    .filter(|d| !d.is_empty())
                    .filter(|d| {
                        efforts.is_empty() || efforts.iter().any(|e| e.eq_ignore_ascii_case(d))
                    })
                {
                    item["default_reasoning_effort"] = json!(def);
                }
            }
            attach_limit_and_translated(
                &mut item,
                &cfg.model_policy,
                agent,
                m.limit.as_ref(),
                translated,
            );
            data.push(item);
        },
    );
    attach_request_id(
        Json(json!({"object": "list", "data": data})).into_response(),
        &fed.request_id,
    )
}

fn min_opt(a: Option<u64>, b: Option<u64>) -> Option<u64> {
    match (a, b) {
        (Some(x), Some(y)) => Some(x.min(y)),
        (Some(x), None) | (None, Some(x)) => Some(x),
        (None, None) => None,
    }
}

fn format_capped_limit(
    policy: &ModelPolicyConfig,
    agent: Option<&str>,
    lim: &ProviderModelLimit,
) -> Option<Value> {
    let capped_ctx = policy.cap_context(agent, lim.context);
    let out_ceil = min_opt(capped_ctx, policy.effective_context_cap(agent));
    let capped_out = lim.output.map(|o| out_ceil.map_or(o, |c| o.min(c)));
    if capped_ctx.is_none() && capped_out.is_none() {
        return None;
    }
    let mut obj = Map::new();
    if let Some(ctx) = capped_ctx {
        obj.insert("context".into(), json!(ctx));
    }
    if let Some(out) = capped_out {
        obj.insert("output".into(), json!(out));
    }
    Some(Value::Object(obj))
}

pub(super) async fn gemini_models(
    State(s): State<Arc<Shared>>,
    headers: HeaderMap,
    RawQuery(raw_query): RawQuery,
) -> Response {
    let (_, query_key) = sanitize_query_api_key(raw_query.as_deref());
    let gemini_proto = s.protocol.compiled_table(&s).await.inbound_by_id("gemini");
    let caller = match authenticate_for(&s, &headers, query_key.as_deref(), &gemini_proto) {
        Ok(c) => c,
        Err(r) => return r,
    };
    let fed = match check_federation_headers_for(&s, &headers, &gemini_proto) {
        Ok(f) => f,
        Err(r) => return r,
    };
    let agent = caller.agent.as_deref().or(fed.agent_hint.as_deref());
    let cfg = s.config();
    let local_zone = NetworkZone::parse_lossy(&cfg.zone);
    let gemini_targets = s.protocol.translatable_targets(&s, "gemini").await;
    let gemini_native = &["gemini"];
    let mut model_ids = Vec::new();
    if caller.allows_zone_env(local_zone, cfg.env.as_deref()) {
        for m in local_models(&s, &caller, agent).await {
            let (native, translated) = proto_reach(
                &m.protocols,
                m.allow_protocol_translation,
                gemini_native,
                &gemini_targets,
                false,
            );
            if native || translated {
                model_ids.push(m.id);
            }
        }
    }
    for_each_visible_peer_model(
        &s,
        &cfg,
        &caller,
        &fed,
        &mut |_, _, _, qualified, protos| {
            let (native, translated) =
                proto_reach(&protos, true, gemini_native, &gemini_targets, true);
            if native || translated {
                model_ids.push(qualified);
            }
        },
    );
    let payload = match s
        .protocol
        .format_models_catalog(&s, "gemini", &model_ids)
        .await
    {
        Some(v) => v,
        None => json!({
            "models": model_ids.iter().map(|id| json!({
                "name": format!("models/{id}"),
                "baseModelId": id,
                "displayName": id,
                "supportedGenerationMethods": ["generateContent", "streamGenerateContent"],
            })).collect::<Vec<_>>()
        }),
    };
    attach_request_id(Json(payload).into_response(), &fed.request_id)
}

pub(super) fn plugin_error_pipeline(
    protocol: &InboundProtocol,
    e: &PluginError,
) -> PipelineResponse {
    let status = match e.code {
        ErrorCode::QuotaExhausted => StatusCode::TOO_MANY_REQUESTS,
        ErrorCode::InvalidInput => StatusCode::BAD_REQUEST,
        ErrorCode::Timeout => StatusCode::GATEWAY_TIMEOUT,
        ErrorCode::Unsupported => StatusCode::SERVICE_UNAVAILABLE,
        ErrorCode::CapabilityDenied => StatusCode::FORBIDDEN,
        _ => StatusCode::BAD_GATEWAY,
    };
    let mut resp = pipeline_error_for(protocol, status, e.code.as_wit(), e.message.clone());
    if let Some(ms) = e.retry_after_ms
        && let Ok(v) = HeaderValue::from_str(&ms.div_ceil(1000).to_string())
    {
        resp.headers.insert("retry-after", v);
    }
    resp
}

pub(super) fn attach_pipeline_request_id(
    mut resp: PipelineResponse,
    request_id: &str,
) -> PipelineResponse {
    if let Ok(v) = HeaderValue::from_str(request_id) {
        resp.headers
            .insert(HeaderName::from_static(federation_headers::REQUEST_ID), v);
    }
    resp
}

pub(super) fn attach_pipeline_exhausted(mut resp: PipelineResponse) -> PipelineResponse {
    resp.headers.insert(
        HeaderName::from_static(federation_headers::EXHAUSTED),
        HeaderValue::from_static("true"),
    );
    resp
}

pub(crate) async fn detailed_models_for_admin(
    s: &Shared,
    agent: Option<&str>,
) -> Vec<zenpie_api::InferenceModelItem> {
    let caller = Caller {
        key_id: String::new(),
        agent: agent.map(str::to_string),
        models: Vec::new(),
        allowed_zones: Vec::new(),
        allowed_envs: Vec::new(),
        profile: None,
    };
    let cfg = s.config();
    let local_zone = NetworkZone::parse_lossy(&cfg.zone);
    let mut openai_targets = s.protocol.translatable_targets(s, "openai_chat").await;
    for t in s.protocol.translatable_targets(s, "openai_responses").await {
        if !openai_targets.contains(&t) {
            openai_targets.push(t);
        }
    }
    let openai_native = &["openai_chat", "openai_responses"];
    let cap_limit = |lim: Option<&ProviderModelLimit>| -> Option<ProviderModelLimit> {
        let lim = lim?;
        let capped_ctx = cfg.model_policy.cap_context(agent, lim.context);
        let out_ceil = min_opt(capped_ctx, cfg.model_policy.effective_context_cap(agent));
        let capped_out = lim.output.map(|o| out_ceil.map_or(o, |c| o.min(c)));
        if capped_ctx.is_none() && capped_out.is_none() {
            None
        } else {
            Some(ProviderModelLimit {
                context: capped_ctx,
                output: capped_out,
            })
        }
    };
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    for m in local_models(s, &caller, agent).await {
        let (_, translated) = proto_reach(
            &m.protocols,
            m.allow_protocol_translation,
            openai_native,
            &openai_targets,
            false,
        );
        let owned_by = if m.providers.len() == 1 && !m.has_peer {
            non_empty_or(&m.providers[0].label, &m.providers[0].provider).to_string()
        } else {
            "zenpie".to_string()
        };
        if seen.insert(m.id.clone()) {
            out.push(zenpie_api::InferenceModelItem {
                id: m.id,
                display_name: m.display_name,
                owned_by,
                zone: Some(local_zone.as_str().to_string()),
                env: cfg.env.clone(),
                translated,
                protocols: m.protocols,
                providers: m.providers,
                reasoning_efforts: m.reasoning_efforts,
                default_reasoning_effort: m.default_reasoning_effort,
                limit: cap_limit(m.limit.as_ref()),
            });
        }
    }
    for peer in s.list_peers() {
        if !peer.enabled
            || matches!(peer.health, PeerHealth::Unreachable | PeerHealth::Probing)
            || peer.models.is_empty()
        {
            continue;
        }
        let prefix = format!("{}/", peer.id);
        let owner = format!("peer:{}", peer.id);
        for m in peer.models {
            let raw = m.id.trim();
            if raw.is_empty() {
                continue;
            }
            let qualified = if raw.starts_with(&prefix) {
                raw.to_string()
            } else {
                format!("{}/{raw}", peer.id)
            };
            if cfg.router.is_direct_model_disabled(&qualified) || !seen.insert(qualified.clone()) {
                continue;
            }
            let protos = normalize_protocol_list(m.protocols.iter().map(String::as_str));
            let (_, translated) = proto_reach(&protos, true, openai_native, &openai_targets, true);
            let efforts = normalize_effort_list(&m.reasoning_efforts);
            let default_effort = m.default_reasoning_effort.filter(|d| {
                !d.trim().is_empty()
                    && (efforts.is_empty() || efforts.iter().any(|e| e.eq_ignore_ascii_case(d)))
            });
            out.push(zenpie_api::InferenceModelItem {
                id: qualified,
                display_name: m.display_name.clone(),
                owned_by: owner.clone(),
                zone: Some(peer.zone.as_str().to_string()),
                env: peer.env.clone(),
                translated,
                protocols: protos,
                providers: Vec::new(),
                reasoning_efforts: efforts,
                default_reasoning_effort: default_effort,
                limit: cap_limit(m.limit.as_ref()),
            });
        }
    }
    out
}
