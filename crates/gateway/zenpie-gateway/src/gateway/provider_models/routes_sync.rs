use std::collections::{BTreeSet, HashSet};

use zenpie_api::{
    ModelWebSearchCapability, ProviderModelFetchStatus, ProviderModelItem, ProviderModelLimit,
    ProviderModelsEntry, ProviderModelsResponse,
};
use zenpie_core::config::{GatewayConfig, ModelSelectionMode, ProviderModelSelection};
use zenpie_x::json::{Value, json};

use super::reasoning::{
    capabilities_disables_reasoning, clamp_model_limit, is_canonical_effort,
    is_pure_passthrough_protocols, normalize_effort_list, reconcile_model_protocols,
};
use crate::gateway::{GatewayError, Shared};

pub(super) fn diff_model_ids(
    prev: &[ProviderModelItem],
    next: &[ProviderModelItem],
) -> (Vec<String>, Vec<String>) {
    let prev_set: HashSet<&str> = prev.iter().map(|m| m.id.as_str()).collect();
    let next_set: HashSet<&str> = next.iter().map(|m| m.id.as_str()).collect();
    let added = next
        .iter()
        .filter(|m| !prev_set.contains(m.id.as_str()))
        .map(|m| m.id.clone())
        .collect();
    let removed = prev
        .iter()
        .filter(|m| !next_set.contains(m.id.as_str()))
        .map(|m| m.id.clone())
        .collect();
    (added, removed)
}

pub(crate) fn normalize_provider_models(
    raw: &Value,
    default_protocols: &[String],
) -> Vec<ProviderModelItem> {
    let Some(items) = raw
        .as_array()
        .or_else(|| raw.get("data").and_then(Value::as_array))
        .or_else(|| raw.get("models").and_then(Value::as_array))
    else {
        return Vec::new();
    };
    let mut seen = HashSet::new();
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let Some(obj) = item.as_object() else {
            if let Some(id) = item.as_str().map(str::trim).filter(|s| !s.is_empty())
                && seen.insert(id.to_string())
            {
                out.push(ProviderModelItem {
                    id: id.to_string(),
                    name: id.to_string(),
                    protocols: if default_protocols.is_empty() {
                        vec!["openai".into()]
                    } else {
                        default_protocols.to_vec()
                    },
                    ..ProviderModelItem::default()
                });
            }
            continue;
        };
        let Some(id) = obj
            .get("id")
            .or_else(|| obj.get("baseModelId"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        if !seen.insert(id.to_string()) {
            continue;
        }
        let name = obj
            .get("display_name")
            .or_else(|| obj.get("displayName"))
            .or_else(|| obj.get("name"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(id)
            .to_string();
        let owned_by = obj
            .get("owned_by")
            .or_else(|| obj.get("vendor"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let mut protocols: Vec<String> = obj
            .get("protocols")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(|p| p.trim().to_ascii_lowercase())
                    .filter(|p| !p.is_empty())
                    .collect()
            })
            .unwrap_or_default();
        if protocols.is_empty() {
            protocols = if default_protocols.is_empty() {
                vec!["openai".into()]
            } else {
                default_protocols.to_vec()
            };
        }
        let limit = clamp_model_limit(obj.get("limit").and_then(Value::as_object).map(|l| {
            ProviderModelLimit {
                context: l.get("context").and_then(Value::as_u64),
                output: l.get("output").and_then(Value::as_u64),
            }
        }));
        let mut capabilities = obj.get("capabilities").cloned();
        let top_pricing = obj
            .get("pricing")
            .or_else(|| obj.get("cost"))
            .and_then(zenpie_api::ModelPricing::from_json);
        let cap_pricing = capabilities
            .as_ref()
            .and_then(|c| c.get("pricing").or_else(|| c.get("cost")))
            .and_then(zenpie_api::ModelPricing::from_json);
        let merged_pricing = match (top_pricing, cap_pricing) {
            (Some(mut top), Some(cap)) => {
                top.merge_fallback(&cap);
                Some(if top.source.is_none() {
                    top.with_source("provider")
                } else {
                    top
                })
            }
            (Some(top), None) => Some(if top.source.is_none() {
                top.with_source("provider")
            } else {
                top
            }),
            (None, Some(cap)) => Some(if cap.source.is_none() {
                cap.with_source("provider")
            } else {
                cap
            }),
            (None, None) => None,
        };
        if let Some(pricing) = merged_pricing
            && let Ok(pricing_val) = zenpie_x::json::to_value(&pricing)
        {
            match &mut capabilities {
                Some(Value::Object(map)) => {
                    map.insert("pricing".into(), pricing_val);
                }
                _ => {
                    capabilities = Some(json!({ "pricing": pricing_val }));
                }
            }
        }
        let preferred_api = obj
            .get("preferred_api")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let supported_apis: Vec<String> = obj
            .get("supported_apis")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        reconcile_model_protocols(&mut protocols, &supported_apis, default_protocols);
        let (reasoning_efforts, default_reasoning_effort) =
            if capabilities_disables_reasoning(&capabilities)
                || is_pure_passthrough_protocols(&protocols)
            {
                (Vec::new(), None)
            } else {
                let raw_efforts: Vec<String> = obj
                    .get("reasoning_efforts")
                    .or_else(|| obj.get("efforts"))
                    .or_else(|| {
                        obj.get("capabilities")
                            .and_then(|c| c.get("reasoning_efforts"))
                    })
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(Value::as_str)
                            .map(str::to_string)
                            .collect()
                    })
                    .unwrap_or_default();
                let mut reasoning_efforts = normalize_effort_list(&raw_efforts);
                if reasoning_efforts.is_empty() {
                    reasoning_efforts.clear();
                }
                let default_reasoning_effort = if reasoning_efforts.is_empty() {
                    None
                } else {
                    obj.get("default_reasoning_effort")
                        .or_else(|| obj.get("default_effort"))
                        .and_then(Value::as_str)
                        .map(|s| s.trim().to_ascii_lowercase())
                        .filter(|s| !s.is_empty() && s != "default" && is_canonical_effort(s))
                };
                (reasoning_efforts, default_reasoning_effort)
            };
        let web_search = if is_pure_passthrough_protocols(&protocols) {
            None
        } else {
            parse_model_web_search_capability(
                obj.get("web_search")
                    .or_else(|| obj.get("capabilities").and_then(|c| c.get("web_search"))),
            )
        };
        let provider_slug = obj
            .get("provider_slug")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let provider_name = obj
            .get("provider_name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        out.push(ProviderModelItem {
            id: id.to_string(),
            name,
            owned_by,
            protocols,
            limit,
            capabilities,
            preferred_api,
            supported_apis,
            enabled: true,
            reasoning_efforts,
            default_reasoning_effort,
            web_search,
            provider_slug,
            provider_name,
        });
    }
    out
}

pub(super) fn parse_model_web_search_capability(
    raw: Option<&Value>,
) -> Option<ModelWebSearchCapability> {
    let obj = raw?.as_object()?;
    let mut protocols = obj
        .get("protocols")
        .and_then(Value::as_array)
        .map(|arr| {
            crate::gateway::protocol::normalize_protocol_list(arr.iter().filter_map(Value::as_str))
        })
        .unwrap_or_default();
    protocols.sort();
    let with_function_tools = obj
        .get("with_function_tools")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let mut quirks = Vec::new();
    if let Some(arr) = obj.get("quirks").and_then(Value::as_array) {
        for item in arr {
            if let Some(s) = item.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                let q = s.to_ascii_lowercase();
                if !quirks.contains(&q) {
                    quirks.push(q);
                }
            }
        }
    }
    quirks.sort();
    Some(ModelWebSearchCapability {
        protocols,
        with_function_tools,
        quirks,
    })
}

pub(super) fn classify_models_error(code: Option<&str>) -> ProviderModelFetchStatus {
    match code.map(str::trim) {
        Some("unsupported") => ProviderModelFetchStatus::Unsupported,
        Some("unconfigured" | "needs-reauth" | "auth-expired" | "invalid-input" | "not-found") => {
            ProviderModelFetchStatus::Unconfigured
        }
        _ => ProviderModelFetchStatus::Error,
    }
}

const ROUTER_SETTING_KEYS: [&str; 5] = [
    "routes",
    "aliases",
    "default_route",
    "disabled_direct_models",
    "auto_group_models",
];

pub(crate) fn mirror_router_settings(
    cfg: &mut GatewayConfig,
    router_plugin_id: Option<&str>,
    settings: &Value,
) {
    let Some(pid) = router_plugin_id.map(str::trim).filter(|s| !s.is_empty()) else {
        return;
    };
    let Some(src) = settings.as_object() else {
        return;
    };
    let entry = cfg
        .plugin_settings
        .entry(pid.to_string())
        .or_default()
        .entry("default".into())
        .or_insert_with(|| Value::Object(zenpie_x::json::Map::new()));
    if !entry.is_object() {
        *entry = Value::Object(zenpie_x::json::Map::new());
    }
    if let Some(dst) = entry.as_object_mut() {
        for key in ROUTER_SETTING_KEYS {
            if let Some(val) = src.get(key) {
                dst.insert(key.into(), val.clone());
            } else {
                dst.remove(key);
            }
        }
    }
}

pub(crate) fn store_router_config(
    cfg: &mut GatewayConfig,
    router_plugin_id: Option<&str>,
    router: zenpie_core::router::RouterConfig,
) {
    let view = router.to_legacy_value();
    cfg.router = router;
    mirror_router_settings(cfg, router_plugin_id, &view);
}

pub(crate) fn effective_entry_pool(entry: &ProviderModelsEntry) -> &str {
    let pool = entry.pool.trim();
    if pool.is_empty() {
        entry.provider_id.as_str()
    } else {
        pool
    }
}

pub(crate) fn active_provider_plugins(s: &Shared) -> BTreeSet<String> {
    s.active_slot_plugin_ids(zenpie_host::Slot::Provider)
        .into_iter()
        .collect()
}

pub(crate) fn protected_provider_plugins(
    s: &Shared,
    cfg: &GatewayConfig,
    extra_removed: &BTreeSet<String>,
) -> BTreeSet<String> {
    let mut protected = active_provider_plugins(s);
    protected.extend(s.enabled_slot_plugin_ids(zenpie_host::Slot::Provider));
    protected.extend(cfg.active_plugins.iter().cloned());
    for removed in extra_removed {
        protected.remove(removed);
    }
    protected
}

const INITIAL_RECOMMENDED_CAP: usize = 8;
const INITIAL_UNENRICHED_TOTAL_CAP: usize = INITIAL_RECOMMENDED_CAP * 4;

fn is_dated_snapshot_id(id: &str) -> bool {
    let lower = id.trim().to_ascii_lowercase();
    let bytes = lower.as_bytes();
    if bytes.len() >= 9
        && bytes[bytes.len() - 9] == b'-'
        && bytes[bytes.len() - 8..].starts_with(b"20")
        && bytes[bytes.len() - 8..].iter().all(u8::is_ascii_digit)
    {
        return true;
    }
    if bytes.len() >= 11
        && bytes[bytes.len() - 11] == b'-'
        && bytes[bytes.len() - 10..].starts_with(b"20")
        && bytes[bytes.len() - 6] == b'-'
        && bytes[bytes.len() - 3] == b'-'
        && bytes[bytes.len() - 10..bytes.len() - 6]
            .iter()
            .all(u8::is_ascii_digit)
        && bytes[bytes.len() - 5..bytes.len() - 3]
            .iter()
            .all(u8::is_ascii_digit)
        && bytes[bytes.len() - 2..].iter().all(u8::is_ascii_digit)
    {
        return true;
    }
    if let Some(pos) = lower.rfind("-preview-") {
        let tail = &bytes[pos + "-preview-".len()..];
        if tail.len() >= 5
            && tail[..2].iter().all(u8::is_ascii_digit)
            && tail[2] == b'-'
            && tail[3..5].iter().all(u8::is_ascii_digit)
        {
            return true;
        }
    }
    false
}

fn model_recommended_flag(item: &ProviderModelItem) -> Option<bool> {
    item.capabilities.as_ref().and_then(|c| {
        c.get("recommended")
            .and_then(Value::as_bool)
            .or_else(|| c.get("is_latest").and_then(Value::as_bool))
    })
}

fn is_initial_chat_candidate(item: &ProviderModelItem) -> bool {
    !item.id.trim().is_empty()
        && !is_pure_passthrough_protocols(&item.protocols)
        && !item.is_media_only_model()
}

fn pick_preferred_model_ids<'a>(
    models: impl IntoIterator<Item = &'a ProviderModelItem>,
) -> Vec<String> {
    let mut seen: HashSet<&'a str> = HashSet::new();
    let mut non_dated: Vec<String> = Vec::new();
    let mut dated: Vec<String> = Vec::new();
    for m in models {
        let id = m.id.trim();
        if id.is_empty() || !seen.insert(id) {
            continue;
        }
        if is_dated_snapshot_id(id) {
            dated.push(id.to_string());
        } else {
            non_dated.push(id.to_string());
        }
    }
    let mut picked = if !non_dated.is_empty() {
        non_dated
    } else {
        dated
    };
    picked.truncate(INITIAL_RECOMMENDED_CAP);
    picked
}

pub(crate) fn select_initial_latest_models(models: &[ProviderModelItem]) -> Vec<String> {
    if models
        .iter()
        .any(|m| model_recommended_flag(m) == Some(true))
    {
        return pick_preferred_model_ids(
            models
                .iter()
                .filter(|m| model_recommended_flag(m) == Some(true)),
        );
    }

    let mut explicit_false_ids: HashSet<&str> = HashSet::new();
    for m in models {
        if model_recommended_flag(m) == Some(false) {
            let id = m.id.trim();
            if !id.is_empty() {
                explicit_false_ids.insert(id);
            }
        }
    }

    let mut seen_all: HashSet<&str> = HashSet::new();
    let mut all_non_dated_count = 0usize;
    let mut all_dated_count = 0usize;
    let mut unenriched_non_dated: Vec<String> = Vec::new();
    let mut unenriched_dated: Vec<String> = Vec::new();

    for m in models {
        if !is_initial_chat_candidate(m) {
            continue;
        }
        let id = m.id.trim();
        if !seen_all.insert(id) {
            continue;
        }
        let dated = is_dated_snapshot_id(id);
        if dated {
            all_dated_count += 1;
        } else {
            all_non_dated_count += 1;
        }
        if !explicit_false_ids.contains(id) {
            if dated {
                unenriched_dated.push(id.to_string());
            } else {
                unenriched_non_dated.push(id.to_string());
            }
        }
    }

    let total_unique = all_non_dated_count + all_dated_count;
    let preferred_unique = if all_non_dated_count > 0 {
        all_non_dated_count
    } else {
        all_dated_count
    };
    if total_unique == 0
        || preferred_unique > INITIAL_RECOMMENDED_CAP
        || total_unique > INITIAL_UNENRICHED_TOTAL_CAP
    {
        return Vec::new();
    }

    let mut picked = if !unenriched_non_dated.is_empty() {
        unenriched_non_dated
    } else {
        unenriched_dated
    };
    picked.truncate(INITIAL_RECOMMENDED_CAP);
    picked
}

fn has_existing_routes_for_provider(
    cfg: &GatewayConfig,
    plugin_id: &str,
    provider_id: &str,
) -> bool {
    cfg.router
        .routes
        .iter()
        .flat_map(|r| &r.candidates)
        .any(|c| {
            c.plugin.as_deref().map(str::trim) == Some(plugin_id)
                && c.provider.as_deref().map(str::trim) == Some(provider_id)
        })
}

pub(crate) fn apply_initial_catalog_policy(
    cfg: &mut GatewayConfig,
    _router_plugin_id: Option<&str>,
    newly_discovered: &[(String, String, Vec<ProviderModelItem>)],
) -> usize {
    let mut updated = 0usize;
    for (plugin_id, provider_id, models) in newly_discovered {
        if models.is_empty() {
            continue;
        }
        if cfg.has_model_selection(plugin_id, provider_id) {
            continue;
        }
        if has_existing_routes_for_provider(cfg, plugin_id, provider_id) {
            continue;
        }
        let enabled = select_initial_latest_models(models);
        cfg.set_model_selection(
            plugin_id,
            provider_id,
            ProviderModelSelection {
                mode: ModelSelectionMode::Allowlist,
                enabled,
                disabled: Vec::new(),
            },
        );
        updated += 1;
    }
    updated
}

pub(super) fn apply_visibility_and_configured_state_with_anonymous(
    resp: &mut ProviderModelsResponse,
    cfg: &GatewayConfig,
    active_plugins: &BTreeSet<String>,
    anonymous: &HashSet<(String, String)>,
) {
    resp.providers.retain_mut(|entry| {
        if entry.status == ProviderModelFetchStatus::Unconfigured {
            entry.models.clear();
            entry.enabled_count = 0;
            return true;
        }
        let allows_anonymous =
            anonymous.contains(&(entry.plugin_id.clone(), entry.provider_id.clone()));
        if !active_plugins.is_empty()
            && (!active_plugins.contains(&entry.plugin_id)
                || !is_provider_configured(
                    cfg,
                    &entry.plugin_id,
                    effective_entry_pool(entry),
                    allows_anonymous,
                ))
        {
            return false;
        }
        let custom_models = cfg.provider_custom_models(&entry.plugin_id, &entry.provider_id);
        for custom_id in &custom_models {
            if !entry.models.iter().any(|m| &m.id == custom_id) {
                entry.models.push(ProviderModelItem {
                    id: custom_id.clone(),
                    name: custom_id.clone(),
                    protocols: if entry.protocols.is_empty() {
                        vec!["openai".into()]
                    } else {
                        entry.protocols.clone()
                    },
                    ..ProviderModelItem::default()
                });
            }
        }
        entry.custom_models = custom_models;
        let sel = cfg.model_selection(&entry.plugin_id, &entry.provider_id);
        entry.selection_mode = sel.mode.as_str().to_string();
        entry.preferred_protocol =
            cfg.provider_preferred_protocol(&entry.plugin_id, &entry.provider_id);
        for m in &mut entry.models {
            m.enabled = sel.is_model_enabled(&m.id);
        }
        entry.enabled_count = entry.models.iter().filter(|m| m.enabled).count();
        true
    });
}

pub(crate) fn prune_unconfigured_pool_routes(
    cfg: &mut GatewayConfig,
    _router_plugin_id: Option<&str>,
    plugin_id: &str,
    pool_id: &str,
) -> usize {
    let mut removed = 0usize;
    cfg.router.routes.retain_mut(|route| {
        if !route.auto_discovered {
            return true;
        }
        let before = route.candidates.len();
        route.candidates.retain(|c| {
            let plugin = c.plugin.as_deref().map(str::trim).unwrap_or_default();
            let provider = c.provider.as_deref().map(str::trim).unwrap_or_default();
            let pool = c
                .pool
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(provider);
            !(plugin == plugin_id && (pool == pool_id || provider == pool_id))
        });
        if route.candidates.is_empty() {
            removed += 1;
            false
        } else {
            if route.candidates.len() != before {
                removed += 1;
            }
            true
        }
    });
    removed
}

fn prune_inactive_plugin_routes_in_config(
    router: &mut zenpie_core::router::RouterConfig,
    protected_plugins: &BTreeSet<String>,
    explicitly_removed: &BTreeSet<String>,
    prune_unlisted_plugins: bool,
    prune_orphan_auto_when_empty: bool,
) -> usize {
    if !prune_unlisted_plugins && explicitly_removed.is_empty() && !prune_orphan_auto_when_empty {
        return 0;
    }
    let mut removed = 0usize;
    let mut dropped_routes = HashSet::new();
    router.routes.retain_mut(|route| {
        let before = route.candidates.len();
        if before == 0 {
            return true;
        }
        let is_auto = route.auto_discovered;
        route.candidates.retain(|c| {
            if c.is_peer() || c.plugin.as_deref().map(str::trim) == Some("peer") {
                return true;
            }
            let plugin = c.plugin.as_deref().map(str::trim).unwrap_or_default();
            if plugin.is_empty() {
                return true;
            }
            if explicitly_removed.contains(plugin) {
                return false;
            }
            if protected_plugins.contains(plugin) {
                return true;
            }
            if prune_unlisted_plugins {
                return false;
            }
            !(prune_orphan_auto_when_empty && is_auto)
        });
        let stripped = before.saturating_sub(route.candidates.len());
        if route.candidates.is_empty() {
            removed += stripped.max(1);
            let name = route.name.trim();
            if !name.is_empty() {
                dropped_routes.insert(name.to_string());
            }
            false
        } else {
            removed += stripped;
            true
        }
    });
    if !dropped_routes.is_empty() {
        let mut dropped_names = dropped_routes.clone();
        router.aliases.retain(|alias, target| {
            let drop = dropped_routes.contains(target.trim());
            if drop {
                dropped_names.insert(alias.clone());
            }
            !drop
        });
        if router
            .default_route
            .as_deref()
            .map(str::trim)
            .is_some_and(|def| dropped_names.contains(def))
        {
            router.default_route = None;
        }
    }
    removed
}

pub(crate) fn prune_inactive_plugin_routes(
    cfg: &mut GatewayConfig,
    _router_plugin_id: Option<&str>,
    protected_plugins: &BTreeSet<String>,
    explicitly_removed: &BTreeSet<String>,
    prune_unlisted_plugins: bool,
) -> usize {
    prune_inactive_plugin_routes_in_config(
        &mut cfg.router,
        protected_plugins,
        explicitly_removed,
        prune_unlisted_plugins,
        true,
    )
}

pub(super) fn sync_routes_with_router_for_plugins(
    cfg: &mut GatewayConfig,
    router_plugin_id: Option<&str>,
    active_plugins: &BTreeSet<String>,
) -> usize {
    sync_routes_with_router_id(cfg, router_plugin_id, Some(active_plugins))
}

pub(super) fn sync_routes_with_router_id(
    cfg: &mut GatewayConfig,
    _router_plugin_id: Option<&str>,
    active_plugins: Option<&BTreeSet<String>>,
) -> usize {
    let empty_set = BTreeSet::new();
    let active_ref = active_plugins.unwrap_or(&empty_set);
    let mut protected_plugins = active_ref.clone();
    let enforce_active = active_plugins.is_some_and(|a| !a.is_empty());
    if enforce_active {
        protected_plugins.extend(cfg.active_plugins.iter().cloned());
    }
    prune_inactive_plugin_routes_in_config(
        &mut cfg.router,
        &protected_plugins,
        &BTreeSet::new(),
        enforce_active,
        false,
    )
}

pub(crate) fn sync_cached_routes(s: &Shared) -> Result<Vec<String>, GatewayError> {
    let active_plugins = active_provider_plugins(s);
    sync_routes_for_entries(s, &active_plugins)
}

pub(super) fn sync_routes_for_entries(
    s: &Shared,
    active_plugins: &BTreeSet<String>,
) -> Result<Vec<String>, GatewayError> {
    let Some(active_router) = s.bus.active(zenpie_host::Slot::Router) else {
        return Ok(Vec::new());
    };
    let router_id = active_router.plugin_id;
    let mut preview_cfg = (*s.config()).clone();
    let pruned =
        sync_routes_with_router_id(&mut preview_cfg, Some(&router_id), Some(active_plugins));
    let preview_snapshot = preview_cfg.clone();
    let healed = crate::gateway::state::heal_legacy_prefixed_candidates(
        &mut preview_cfg.router,
        &preview_snapshot,
        &s.provider_models,
    );
    if pruned == 0 && healed == 0 {
        return Ok(Vec::new());
    }
    let mut edit = s.begin_config_edit("router.models_synced");
    sync_routes_with_router_id(&mut edit.config, Some(&router_id), Some(active_plugins));
    let cfg_snapshot = edit.config.clone();
    let healed = crate::gateway::state::heal_legacy_prefixed_candidates(
        &mut edit.config.router,
        &cfg_snapshot,
        &s.provider_models,
    );
    if healed > 0 {
        let view = edit.config.router.to_legacy_value();
        mirror_router_settings(&mut edit.config, Some(&router_id), &view);
    }
    edit.commit()?;
    Ok(Vec::new())
}

pub(crate) fn allows_anonymous_auth(auth: &[String]) -> bool {
    auth.iter().any(|a| a.trim().eq_ignore_ascii_case("none"))
}

pub(crate) fn is_provider_configured(
    cfg: &zenpie_core::config::GatewayConfig,
    plugin_id: &str,
    pool: &str,
    allows_anonymous: bool,
) -> bool {
    allows_anonymous || has_configured_key(cfg, plugin_id, pool)
}

pub(crate) fn has_configured_key(
    cfg: &zenpie_core::config::GatewayConfig,
    plugin_id: &str,
    pool: &str,
) -> bool {
    cfg.has_pool_keys(plugin_id, pool)
}
