//! 模型目录聚合（`/v1/models`、`/v1beta/models`、`/v1/federation/catalog`）与管线响应头辅助。

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use axum::Json;
use axum::extract::{RawQuery, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};
use zenpie_api::{
    FEDERATION_PROTOCOL_VERSION, FederationCatalog, FederationMcpService, FederationMcpTool,
    FederationModel, McpServerToolInfo, ModelProviderOrigin, NetworkZone, PeerHealth,
    ProviderModelFetchStatus, ProviderModelLimit, federation_headers,
};
use zenpie_host::bus::{ErrorCode, PluginError};

use super::InboundProtocol;
use super::auth::{
    Caller, attach_request_id, authenticate, authenticate_for, check_federation_headers,
    check_federation_headers_for, pipeline_error_for,
};
use super::mcp::local_mcp_catalog;
use super::route_resolve::ask_router;
use super::sanitize_query_api_key;
use crate::gateway::Shared;
use crate::gateway::pipeline::PipelineResponse;
use crate::gateway::protocol::{normalize_protocol, same_protocol};
use crate::gateway::provider_models::{
    active_provider_plugins, has_configured_key, normalize_effort_list,
};

/// 路由返回的一条本节点自有模型及其支持的协议与供应商元数据。
#[derive(Debug, Clone)]
struct LocalModelEntry {
    id: String,
    protocols: Vec<String>,
    allow_protocol_translation: bool,
    providers: Vec<ModelProviderOrigin>,
    limit: Option<ProviderModelLimit>,
    reasoning_efforts: Vec<String>,
    default_reasoning_effort: Option<String>,
}

fn default_protocols() -> Vec<String> {
    zenpie_core::router::CHAT_PROTOCOLS
        .iter()
        .map(|s| (*s).to_string())
        .collect()
}

/// Determine whether a route candidate targeting `(plugin, provider, pool)` comes from an
/// unconfigured active provider plugin and therefore must not leak into model catalogs.
///
/// Preserves explicit manual user aliases to a plugin that has no configured pools yet (such as
/// pre-login OAuth aliases where `route_name != up_model` and `auto_discovered == false`), while
/// strictly excluding auto-discovered routes, bare model routes (`route_name == up_model`), and
/// unconfigured sibling variants of a plugin that already has another configured pool (e.g.
/// unconfigured `glm-bigmodel` Pay-As-You-Go alongside configured `glm-bigmodel-coding`).
pub(super) struct CandidateOriginCheck<'a> {
    pub(super) plugin: &'a str,
    pub(super) provider: &'a str,
    pub(super) pool: &'a str,
    pub(super) auto_discovered: bool,
    pub(super) route_name: &'a str,
    pub(super) up_model: &'a str,
}

pub(super) fn is_unconfigured_provider_candidate(
    cfg: &zenpie_core::config::GatewayConfig,
    active_plugins: &BTreeSet<String>,
    pm_snap: &zenpie_api::ProviderModelsResponse,
    cand: CandidateOriginCheck<'_>,
) -> bool {
    let CandidateOriginCheck {
        plugin,
        provider,
        pool,
        auto_discovered,
        route_name,
        up_model,
    } = cand;
    if plugin.is_empty() || provider.is_empty() || !active_plugins.contains(plugin) {
        return false;
    }
    let effective_pool = if pool.trim().is_empty() {
        provider
    } else {
        pool.trim()
    };
    if has_configured_key(cfg, plugin, effective_pool) {
        return false;
    }
    if auto_discovered || route_name == up_model {
        return true;
    }
    let sibling_pool_configured = cfg
        .keypools
        .get(plugin)
        .is_some_and(|pools| pools.values().any(|p| !p.keys.is_empty()));
    if sibling_pool_configured {
        return true;
    }
    pm_snap.providers.iter().any(|e| {
        e.plugin_id == plugin
            && e.provider_id == provider
            && e.status == ProviderModelFetchStatus::Unconfigured
    })
}

/// 收集本节点自有模型、支持协议、供应商来源与能力元数据（过滤停用模型与未配置供应商，不含任何 Peer 模型，
/// 用于 `/v1/models`、`/v1beta/models` 与 `/v1/federation/catalog`）。
async fn local_models(s: &Shared, caller: &Caller, agent: Option<&str>) -> Vec<LocalModelEntry> {
    let cfg = s.config();
    let active_plugins = active_provider_plugins(s);
    let has_gateway_plugins = !s.plugin_infos().is_empty();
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
    let mut model_meta: BTreeMap<(&str, &str, &str), &zenpie_api::ProviderModelItem> =
        BTreeMap::new();
    let mut model_id_index: BTreeMap<
        &str,
        Vec<(&str, &str, &str, &zenpie_api::ProviderModelItem)>,
    > = BTreeMap::new();
    for entry in &pm_snap.providers {
        if entry.status == ProviderModelFetchStatus::Unconfigured {
            continue;
        }
        let lbl = if entry.label.trim().is_empty() {
            entry.provider_id.as_str()
        } else {
            entry.label.as_str()
        };
        provider_labels.insert((entry.plugin_id.as_str(), entry.provider_id.as_str()), lbl);
        provider_only_labels
            .entry(entry.provider_id.as_str())
            .or_insert(lbl);
        provider_only_plugins
            .entry(entry.provider_id.as_str())
            .or_insert(entry.plugin_id.as_str());
        for item in &entry.models {
            model_meta.insert(
                (
                    entry.plugin_id.as_str(),
                    entry.provider_id.as_str(),
                    item.id.as_str(),
                ),
                item,
            );
            model_id_index.entry(item.id.as_str()).or_default().push((
                entry.plugin_id.as_str(),
                entry.provider_id.as_str(),
                lbl,
                item,
            ));
        }
    }

    let mut out: Vec<LocalModelEntry> = Vec::new();
    let mut seen_ids: BTreeSet<String> = BTreeSet::new();
    let mut bare_providers: BTreeMap<String, BTreeSet<(String, String)>> = BTreeMap::new();

    if let Ok(Value::Array(items)) =
        ask_router(s, json!({"op": "list-models", "agent": agent})).await
    {
        for m in &items {
            let Some(id) = m.get("id").and_then(Value::as_str).or_else(|| m.as_str()) else {
                continue;
            };
            if !caller.models.is_empty() && !caller.models.iter().any(|allowed| allowed == id) {
                continue;
            }
            let protocols: Vec<String> = m
                .get("protocols")
                .and_then(Value::as_array)
                .map(|arr| normalize_protocol_list(arr.iter().filter_map(Value::as_str)))
                .filter(|v: &Vec<String>| !v.is_empty())
                .unwrap_or_else(default_protocols);
            let pure_passthrough = is_pure_passthrough_slice(&protocols);
            let allow_protocol_translation = !pure_passthrough
                && m.get("allow_protocol_translation")
                    .and_then(Value::as_bool)
                    .unwrap_or(true);
            let exact_route = router_cfg.resolve_route_exact(id);
            let route_auto_discovered = exact_route.as_ref().is_some_and(|r| r.auto_discovered);
            let mut raw_origins: Vec<(String, String, String, String)> = m
                .get("origins")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|o| {
                            let provider = o.get("provider")?.as_str()?.trim().to_string();
                            if provider.is_empty() {
                                return None;
                            }
                            let plugin = o
                                .get("plugin")
                                .and_then(Value::as_str)
                                .unwrap_or_default()
                                .trim()
                                .to_string();
                            let up_model = o
                                .get("model")
                                .and_then(Value::as_str)
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .unwrap_or(id)
                                .to_string();
                            let pool = o
                                .get("pool")
                                .and_then(Value::as_str)
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .map(str::to_string)
                                .or_else(|| {
                                    exact_route.as_ref().and_then(|r| {
                                        r.candidates
                                            .iter()
                                            .find(|c| {
                                                !c.is_peer()
                                                    && c.provider.as_deref()
                                                        == Some(provider.as_str())
                                                    && (plugin.is_empty()
                                                        || c.plugin.as_deref()
                                                            == Some(plugin.as_str()))
                                            })
                                            .and_then(|c| c.pool.clone())
                                            .filter(|s| !s.trim().is_empty())
                                    })
                                })
                                .unwrap_or_else(|| provider.clone());
                            Some((plugin, provider, pool, up_model))
                        })
                        .collect()
                })
                .unwrap_or_default();
            let mut has_peer_candidates = m
                .get("has_peer_candidates")
                .and_then(Value::as_bool)
                .unwrap_or(false)
                || exact_route
                    .as_ref()
                    .is_some_and(|r| r.candidates.iter().any(|c| c.enabled && c.is_peer()));
            if raw_origins.is_empty()
                && let Some(route) = &exact_route
            {
                for c in route.candidates.iter().filter(|c| c.enabled) {
                    if c.is_peer() {
                        has_peer_candidates = true;
                        continue;
                    }
                    let plugin = c.plugin.as_deref().unwrap_or_default().trim().to_string();
                    let provider = c.provider.as_deref().unwrap_or_default().trim().to_string();
                    let pool = c
                        .pool
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .unwrap_or(&provider)
                        .to_string();
                    let up_model = if c.model.trim().is_empty() {
                        id.to_string()
                    } else {
                        c.model.trim().to_string()
                    };
                    if !provider.is_empty() {
                        raw_origins.push((plugin, provider, pool, up_model));
                    }
                }
            }

            let mut enabled_providers: Vec<ModelProviderOrigin> = Vec::new();
            let mut merged_limit: Option<ProviderModelLimit> = None;
            let mut merged_efforts: Vec<String> = Vec::new();
            let mut default_effort: Option<String> = None;

            if !raw_origins.is_empty() {
                for (plugin, provider, pool, up_model) in &raw_origins {
                    let eff_plugin: &str = if !plugin.is_empty() {
                        plugin.as_str()
                    } else {
                        provider_only_plugins
                            .get(provider.as_str())
                            .copied()
                            .unwrap_or_default()
                    };
                    if has_gateway_plugins
                        && !eff_plugin.is_empty()
                        && !live_provider_plugins.contains(eff_plugin)
                    {
                        continue;
                    }
                    if !eff_plugin.is_empty()
                        && !provider.is_empty()
                        && !cfg.is_model_enabled(eff_plugin, provider, up_model)
                    {
                        continue;
                    }
                    if is_unconfigured_provider_candidate(
                        &cfg,
                        &active_plugins,
                        &pm_snap,
                        CandidateOriginCheck {
                            plugin: eff_plugin,
                            provider,
                            pool,
                            auto_discovered: route_auto_discovered,
                            route_name: id,
                            up_model,
                        },
                    ) {
                        continue;
                    }
                    if let Some(meta) =
                        model_meta.get(&(eff_plugin, provider.as_str(), up_model.as_str()))
                    {
                        if meta.is_media_only_model() {
                            continue;
                        }
                        if merged_limit.is_none() && meta.limit.is_some() {
                            merged_limit = meta.limit.clone();
                        }
                        merged_efforts.extend(meta.reasoning_efforts.iter().cloned());
                        if default_effort.is_none() && meta.default_reasoning_effort.is_some() {
                            default_effort = meta.default_reasoning_effort.clone();
                        }
                    }
                    let label = provider_labels
                        .get(&(eff_plugin, provider.as_str()))
                        .or_else(|| provider_only_labels.get(provider.as_str()))
                        .copied()
                        .unwrap_or(provider.as_str())
                        .to_string();
                    let origin = ModelProviderOrigin {
                        plugin: eff_plugin.to_string(),
                        provider: provider.clone(),
                        label,
                    };
                    if !enabled_providers.contains(&origin) {
                        enabled_providers.push(origin);
                    }
                    bare_providers
                        .entry(up_model.clone())
                        .or_default()
                        .insert((eff_plugin.to_string(), provider.clone()));
                }
                if enabled_providers.is_empty() && !has_peer_candidates {
                    continue;
                }
            } else if !has_peer_candidates && let Some(matches) = model_id_index.get(id) {
                let any_enabled = matches
                    .iter()
                    .any(|(_, _, _, item)| item.enabled && !item.is_media_only_model());
                if !any_enabled {
                    continue;
                }
                for &(plugin, provider, label, item) in matches {
                    if !item.enabled || item.is_media_only_model() {
                        continue;
                    }
                    let origin = ModelProviderOrigin {
                        plugin: plugin.to_string(),
                        provider: provider.to_string(),
                        label: label.to_string(),
                    };
                    if !enabled_providers.contains(&origin) {
                        enabled_providers.push(origin);
                    }
                    bare_providers
                        .entry(id.to_string())
                        .or_default()
                        .insert((plugin.to_string(), provider.to_string()));
                    if merged_limit.is_none() && item.limit.is_some() {
                        merged_limit = item.limit.clone();
                    }
                    merged_efforts.extend(item.reasoning_efforts.iter().cloned());
                    if default_effort.is_none() && item.default_reasoning_effort.is_some() {
                        default_effort = item.default_reasoning_effort.clone();
                    }
                }
            }

            if let Some(route) = &exact_route {
                for c in route.candidates.iter().filter(|c| c.enabled) {
                    if !c.is_peer() {
                        continue;
                    }
                    let Some(peer_id) = c.resolved_peer_id() else {
                        continue;
                    };
                    let peer_allowed = cfg.peers.iter().find(|p| p.id == peer_id).is_none_or(|p| {
                        p.enabled
                            && caller.allows_zone_env(
                                NetworkZone::parse_lossy(&p.zone),
                                p.env.as_deref(),
                            )
                    });
                    if !peer_allowed {
                        continue;
                    }
                    let up_model = if c.model.trim().is_empty() {
                        id
                    } else {
                        c.model.trim()
                    };
                    if let Some((health, cat)) = peer_catalogs.get(peer_id)
                        && *health != PeerHealth::Unreachable
                        && let Some(pm) = cat.models.iter().find(|m| m.id == up_model)
                    {
                        if merged_limit.is_none() && pm.limit.is_some() {
                            merged_limit = pm.limit.clone();
                        }
                        merged_efforts.extend(pm.reasoning_efforts.iter().cloned());
                        if default_effort.is_none() && pm.default_reasoning_effort.is_some() {
                            default_effort = pm.default_reasoning_effort.clone();
                        }
                    }
                }
            }

            let reasoning_efforts = if pure_passthrough {
                default_effort = None;
                Vec::new()
            } else if let Some(explicit) = exact_route
                .as_ref()
                .map(|r| normalize_effort_list(&r.reasoning_efforts))
                .filter(|v| !v.is_empty())
            {
                default_effort = default_effort
                    .filter(|def| explicit.iter().any(|e| e.eq_ignore_ascii_case(def)));
                explicit
            } else {
                normalize_effort_list(&merged_efforts)
            };
            if let Some(explicit_ctx) = exact_route
                .as_ref()
                .and_then(|r| r.max_context_tokens)
                .filter(|&v| v > 0)
            {
                let out_cap = merged_limit
                    .as_ref()
                    .and_then(|l| l.output)
                    .map(|o| o.min(explicit_ctx));
                merged_limit = Some(ProviderModelLimit {
                    context: Some(explicit_ctx),
                    output: out_cap,
                });
            }
            if seen_ids.insert(id.to_string()) {
                out.push(LocalModelEntry {
                    id: id.to_string(),
                    protocols,
                    allow_protocol_translation,
                    providers: enabled_providers,
                    limit: merged_limit,
                    reasoning_efforts,
                    default_reasoning_effort: default_effort,
                });
            }
        }
    }

    // Disambiguate colliding enabled models via `{provider_id}/{model_id}` whenever
    // 2+ configured enabled providers expose the same bare model ID, or when an enabled configured
    // provider is not yet covered by a bare route candidate.
    let mut enabled_provider_count: BTreeMap<&str, usize> = BTreeMap::new();
    for entry in &pm_snap.providers {
        if entry.status != ProviderModelFetchStatus::Ok {
            continue;
        }
        for item in &entry.models {
            if item.enabled && !item.id.trim().is_empty() && !item.is_media_only_model() {
                *enabled_provider_count.entry(item.id.as_str()).or_insert(0) += 1;
            }
        }
    }
    for entry in &pm_snap.providers {
        if entry.status != ProviderModelFetchStatus::Ok {
            continue;
        }
        let label = if entry.label.trim().is_empty() {
            entry.provider_id.as_str()
        } else {
            entry.label.as_str()
        };
        for item in &entry.models {
            if !item.enabled || item.id.trim().is_empty() || item.is_media_only_model() {
                continue;
            }
            let collides = enabled_provider_count
                .get(item.id.as_str())
                .copied()
                .unwrap_or(0)
                >= 2;
            let already_on_bare = bare_providers.get(&item.id).is_some_and(|set| {
                set.iter()
                    .any(|(pl, pr)| pl == &entry.plugin_id && pr == &entry.provider_id)
            });
            if already_on_bare && !collides {
                continue;
            }
            let qualified = format!("{}/{}", entry.provider_id, item.id);
            if !caller.models.is_empty()
                && !caller
                    .models
                    .iter()
                    .any(|allowed| allowed == &qualified || allowed == &item.id)
            {
                continue;
            }
            if !seen_ids.insert(qualified.clone()) {
                continue;
            }
            let mut protocols = normalize_protocol_list(item.protocols.iter().map(String::as_str));
            if protocols.is_empty() {
                protocols = normalize_protocol_list(entry.protocols.iter().map(String::as_str));
            }
            if protocols.is_empty() {
                protocols.push("openai_chat".to_string());
            }
            let pure_passthrough = is_pure_passthrough_slice(&protocols);
            out.push(LocalModelEntry {
                id: qualified,
                protocols,
                allow_protocol_translation: !pure_passthrough,
                providers: vec![ModelProviderOrigin {
                    plugin: entry.plugin_id.clone(),
                    provider: entry.provider_id.clone(),
                    label: label.to_string(),
                }],
                limit: item.limit.clone(),
                reasoning_efforts: if pure_passthrough {
                    Vec::new()
                } else {
                    item.reasoning_efforts.clone()
                },
                default_reasoning_effort: if pure_passthrough {
                    None
                } else {
                    item.default_reasoning_effort.clone()
                },
            });
        }
    }

    out
}

pub(super) fn normalize_protocol_list<'a>(iter: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let mut out = Vec::new();
    for raw in iter {
        let norm = normalize_protocol(raw);
        if !norm.is_empty() && !out.contains(&norm) {
            out.push(norm);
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

fn sanitize_federation_endpoint(raw: &str) -> Option<String> {
    let mut parsed = reqwest::Url::parse(raw.trim()).ok()?;
    let _ = parsed.set_username("");
    let _ = parsed.set_password(None);
    parsed.set_query(None);
    parsed.set_fragment(None);
    Some(parsed.to_string())
}

fn strip_service_bracket_prefix(desc: &str, label: &str) -> String {
    let trimmed = desc.trim();
    let prefix = format!("[{label}]");
    trimmed
        .strip_prefix(&prefix)
        .map(str::trim)
        .unwrap_or(trimmed)
        .to_string()
}

fn build_federation_mcp_catalog(
    s: &Shared,
    cfg: &zenpie_core::config::GatewayConfig,
    entries: Vec<super::mcp::CatalogEntry>,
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
            let Some(id) = item
                .get("id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|v| !v.is_empty())
            else {
                continue;
            };
            let label = item
                .get("label")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .unwrap_or(id)
                .to_string();
            let endpoint = item
                .get("url")
                .and_then(Value::as_str)
                .and_then(sanitize_federation_endpoint);
            server_meta.insert(id.to_string(), (label, endpoint));
        }
    }

    let plugin_labels: BTreeMap<String, String> = s
        .plugin_infos()
        .into_iter()
        .map(|p| {
            let lbl = if p.name.trim().is_empty() {
                p.id.clone()
            } else {
                p.name.trim().to_string()
            };
            (p.id, lbl)
        })
        .collect();

    let mut local_tools: Vec<FederationMcpTool> = Vec::new();
    let mut services: Vec<FederationMcpService> = Vec::new();
    let mut svc_index: BTreeMap<String, usize> = BTreeMap::new();

    for e in entries
        .into_iter()
        .filter(|e| !e.placeholder && e.peer.is_none())
    {
        let (service_id, service_label, service_endpoint, raw_tool_name) =
            if let Some((plugin_id, tool_name)) = &e.plugin_tool {
                let sid = format!("tool:{plugin_id}");
                let lbl = plugin_labels
                    .get(plugin_id)
                    .cloned()
                    .unwrap_or_else(|| plugin_id.clone());
                (sid, lbl, None, tool_name.clone())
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

        let idx = if let Some(&i) = svc_index.get(&service_id) {
            i
        } else {
            let i = services.len();
            services.push(FederationMcpService {
                id: service_id.clone(),
                label: service_label.clone(),
                endpoint: service_endpoint,
                tool_count: 0,
                tools: Vec::new(),
            });
            svc_index.insert(service_id.clone(), i);
            i
        };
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

/// `GET /v1/federation/catalog`：只导出本节点自有模型与自有 MCP 工具（`origin = local`），绝不二次转售其他 Peer。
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
    let local_zone = NetworkZone::parse_lossy(&cfg.zone);

    let local_models = local_models(&s, &caller, effective_agent)
        .await
        .into_iter()
        .map(|m| FederationModel {
            id: m.id,
            protocols: m.protocols,
            health: "healthy".into(),
            upstream_summary: None,
            reasoning_efforts: m.reasoning_efforts,
            default_reasoning_effort: m.default_reasoning_effort,
            limit: m.limit,
        })
        .collect();

    // 只导出自有工具：不向 mcp 插件下发任何 Peer（非传递单跳），并展开全部已启用服务以按服务维度聚合
    let (local_tools, local_services) =
        match local_mcp_catalog(&s, Some(&caller), effective_agent, true, json!([])).await {
            Ok(entries) => build_federation_mcp_catalog(&s, &cfg, entries),
            Err(_) => (Vec::new(), Vec::new()),
        };

    let cat = FederationCatalog {
        protocol_version: FEDERATION_PROTOCOL_VERSION,
        instance_id: s.instance_id().to_string(),
        name: cfg.env.clone().unwrap_or_else(|| "zenpie".into()),
        zone: local_zone,
        env: cfg.env.clone(),
        revision: s.revision(),
        capabilities: vec!["inference".into(), "mcp".into(), "catalog".into()],
        models: local_models,
        mcp_tools: local_tools,
        mcp_services: local_services,
    };
    attach_request_id(Json(cat).into_response(), &fed.request_id)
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
    let effective_agent = caller.agent.as_deref().or(fed.agent_hint.as_deref());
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
    let mut data: Vec<Value> = Vec::new();
    if caller.allows_zone_env(local_zone, cfg.env.as_deref()) {
        for m in local_models(&s, &caller, effective_agent).await {
            let native = supports_any(&m.protocols, &["openai_chat", "openai_responses"]);
            let translated = !native
                && reachable_via_translation(
                    &m.protocols,
                    m.allow_protocol_translation,
                    &openai_targets,
                );
            let owned_by = if m.providers.len() == 1 {
                if !m.providers[0].label.is_empty() {
                    m.providers[0].label.as_str()
                } else {
                    m.providers[0].provider.as_str()
                }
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
                item["providers"] =
                    serde_json::to_value(&m.providers).unwrap_or(Value::Array(vec![]));
            }
            if !m.reasoning_efforts.is_empty() {
                item["reasoning_efforts"] = json!(m.reasoning_efforts);
            }
            if let Some(def) = &m.default_reasoning_effort {
                item["default_reasoning_effort"] = json!(def);
            }
            if let Some(lim) = &m.limit
                && let Some(lim_val) = format_capped_limit(&cfg.model_policy, effective_agent, lim)
            {
                item["limit"] = lim_val;
            }
            if translated {
                item["translated"] = Value::Bool(true);
            }
            data.push(item);
        }
    }
    if !fed.no_peer_forward {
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
            for m in &cat.models {
                let norm_protos = normalize_protocol_list(m.protocols.iter().map(String::as_str));
                let pure_passthrough = is_pure_passthrough_slice(&norm_protos);
                let native = norm_protos.is_empty()
                    || supports_any(&norm_protos, &["openai_chat", "openai_responses"]);
                let translated =
                    !native && reachable_via_translation(&norm_protos, true, &openai_targets);
                let qualified = format!("{}/{}", peer.id, m.id);
                if !caller.models.is_empty()
                    && !caller
                        .models
                        .iter()
                        .any(|allowed| allowed == &qualified || allowed == &m.id)
                {
                    continue;
                }
                let mut item = json!({
                    "id": qualified,
                    "object": "model",
                    "owned_by": format!("peer:{}", peer.id),
                    "zone": pzone.as_str(),
                    "env": peer.env,
                });
                if !norm_protos.is_empty() {
                    item["protocols"] = json!(norm_protos);
                }
                if !pure_passthrough {
                    let efforts = normalize_effort_list(&m.reasoning_efforts);
                    if !efforts.is_empty() {
                        item["reasoning_efforts"] = json!(efforts);
                    }
                    if let Some(def) = m
                        .default_reasoning_effort
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .filter(|d| {
                            efforts.is_empty() || efforts.iter().any(|e| e.eq_ignore_ascii_case(d))
                        })
                    {
                        item["default_reasoning_effort"] = json!(def);
                    }
                }
                if let Some(lim) = &m.limit
                    && let Some(lim_val) =
                        format_capped_limit(&cfg.model_policy, effective_agent, lim)
                {
                    item["limit"] = lim_val;
                }
                if translated {
                    item["translated"] = Value::Bool(true);
                }
                data.push(item);
            }
        }
    }
    attach_request_id(
        Json(json!({"object": "list", "data": data})).into_response(),
        &fed.request_id,
    )
}

fn format_capped_limit(
    policy: &zenpie_core::config::ModelPolicyConfig,
    agent: Option<&str>,
    lim: &ProviderModelLimit,
) -> Option<Value> {
    let effective_cap = policy.effective_context_cap(agent);
    let capped_ctx = policy.cap_context(agent, lim.context);
    let out_ceiling = match (capped_ctx, effective_cap) {
        (Some(c), Some(cap)) => Some(c.min(cap)),
        (Some(c), None) => Some(c),
        (None, Some(cap)) => Some(cap),
        (None, None) => None,
    };
    let capped_out = match (lim.output, out_ceiling) {
        (Some(o), Some(ceil)) => Some(o.min(ceil)),
        (Some(o), None) => Some(o),
        (None, _) => None,
    };
    if capped_ctx.is_none() && capped_out.is_none() {
        return None;
    }
    let mut lim_obj = serde_json::Map::new();
    if let Some(ctx) = capped_ctx {
        lim_obj.insert("context".into(), json!(ctx));
    }
    if let Some(out_tok) = capped_out {
        lim_obj.insert("output".into(), json!(out_tok));
    }
    Some(Value::Object(lim_obj))
}

/// `GET /v1beta/models`：原生模型目录（鉴权头由协议表动态驱动，线缆格式优先委托 `Slot::Protocol` `format-models-catalog`）。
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
    let effective_agent = caller.agent.as_deref().or(fed.agent_hint.as_deref());
    let cfg = s.config();
    let local_zone = NetworkZone::parse_lossy(&cfg.zone);
    let gemini_targets = s.protocol.translatable_targets(&s, "gemini").await;
    let mut model_ids: Vec<String> = Vec::new();
    if caller.allows_zone_env(local_zone, cfg.env.as_deref()) {
        for m in local_models(&s, &caller, effective_agent).await {
            let native = supports_any(&m.protocols, &["gemini"]);
            let translated = !native
                && reachable_via_translation(
                    &m.protocols,
                    m.allow_protocol_translation,
                    &gemini_targets,
                );
            if native || translated {
                model_ids.push(m.id);
            }
        }
    }
    if !fed.no_peer_forward {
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
            for m in &cat.models {
                let norm_protos = normalize_protocol_list(m.protocols.iter().map(String::as_str));
                let native = norm_protos.is_empty() || supports_any(&norm_protos, &["gemini"]);
                let translated =
                    !native && reachable_via_translation(&norm_protos, true, &gemini_targets);
                if !native && !translated {
                    continue;
                }
                let qualified = format!("{}/{}", peer.id, m.id);
                if !caller.models.is_empty()
                    && !caller
                        .models
                        .iter()
                        .any(|allowed| allowed == &qualified || allowed == &m.id)
                {
                    continue;
                }
                model_ids.push(qualified);
            }
        }
    }
    let payload = match s
        .protocol
        .format_models_catalog(&s, "gemini", &model_ids)
        .await
    {
        Some(v) => v,
        None => {
            let items: Vec<Value> = model_ids
                .iter()
                .map(|id| {
                    json!({
                        "name": format!("models/{id}"),
                        "baseModelId": id,
                        "displayName": id,
                        "supportedGenerationMethods": ["generateContent", "streamGenerateContent"],
                    })
                })
                .collect();
            json!({"models": items})
        }
    };
    attach_request_id(Json(payload).into_response(), &fed.request_id)
}

pub(super) fn plugin_error_pipeline(
    protocol: &InboundProtocol,
    e: &PluginError,
) -> PipelineResponse {
    let status = match e.code {
        ErrorCode::QuotaExhausted => StatusCode::TOO_MANY_REQUESTS,
        ErrorCode::Unauthorized | ErrorCode::NeedsReauth | ErrorCode::AuthExpired => {
            StatusCode::BAD_GATEWAY
        }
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
