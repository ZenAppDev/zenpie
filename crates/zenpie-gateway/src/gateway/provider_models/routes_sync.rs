use std::collections::BTreeSet;

use serde_json::{Map, Value, json};
use zenpie_api::{
    ModelWebSearchCapability, ProviderModelFetchStatus, ProviderModelItem, ProviderModelLimit,
    ProviderModelsEntry, ProviderModelsResponse,
};
use zenpie_core::config::{GatewayConfig, ModelSelectionMode, ProviderModelSelection};

use super::reasoning::{
    capabilities_disables_reasoning, clamp_model_limit, fallback_reasoning_efforts,
    is_canonical_effort, is_pure_passthrough_protocols, normalize_effort_list,
    reconcile_model_protocols,
};
use crate::gateway::{GatewayError, Shared};

pub(super) fn diff_model_ids(
    prev: &[ProviderModelItem],
    next: &[ProviderModelItem],
) -> (Vec<String>, Vec<String>) {
    let prev_set: BTreeSet<&str> = prev.iter().map(|m| m.id.as_str()).collect();
    let next_set: BTreeSet<&str> = next.iter().map(|m| m.id.as_str()).collect();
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
    let mut seen = BTreeSet::new();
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
                    reasoning_efforts = fallback_reasoning_efforts(&protocols, &capabilities);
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

fn router_settings_view(
    cfg: &GatewayConfig,
    router_plugin_id: Option<&str>,
) -> (Value, Option<String>) {
    if !cfg.router.is_empty() {
        return (cfg.router.to_legacy_value(), None);
    }
    if let Some(pid) = router_plugin_id.map(str::trim).filter(|s| !s.is_empty()) {
        let legacy = cfg.settings(pid, "default");
        if legacy.is_object() {
            return (legacy, Some(pid.to_string()));
        }
    }
    for (pid, modules) in &cfg.plugin_settings {
        if let Some(val) = modules.get("default")
            && val.get("routes").is_some_and(Value::is_array)
        {
            return (val.clone(), Some(pid.clone()));
        }
    }
    (Value::Object(Map::new()), None)
}

const ROUTER_SETTING_KEYS: [&str; 5] = [
    "routes",
    "aliases",
    "default_route",
    "disabled_direct_models",
    "auto_group_models",
];

pub(crate) fn store_router_config(
    cfg: &mut GatewayConfig,
    router_plugin_id: Option<&str>,
    router: zenpie_core::router::RouterConfig,
) {
    let view = router.to_legacy_value();
    cfg.router = router;
    mirror_router_settings(cfg, router_plugin_id, &view);
}

fn store_router_settings_view(
    cfg: &mut GatewayConfig,
    router_plugin_id: Option<&str>,
    origin: Option<&str>,
    settings: &Value,
) {
    cfg.router = zenpie_core::router::RouterConfig::from_legacy_value(settings);
    mirror_router_settings(cfg, origin.or(router_plugin_id), settings);
}

pub(crate) fn mirror_router_settings(
    cfg: &mut GatewayConfig,
    plugin_id: Option<&str>,
    settings: &Value,
) {
    let Some(pid) = plugin_id.map(str::trim).filter(|s| !s.is_empty()) else {
        return;
    };
    let Some(module) = cfg
        .plugin_settings
        .get_mut(pid)
        .and_then(|modules| modules.get_mut("default"))
    else {
        return;
    };
    let Some(obj) = module.as_object_mut() else {
        return;
    };
    for key in ROUTER_SETTING_KEYS {
        match settings.get(key) {
            Some(v) => {
                obj.insert(key.into(), v.clone());
            }
            None => {
                obj.remove(key);
            }
        }
    }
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
    let mut seen: BTreeSet<&'a str> = BTreeSet::new();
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

    // Without any explicit `recommended`/`is_latest = true` signal (e.g.
    // `tools-model-catalog` is not installed, unavailable, or missed newly
    // released models on a small provider), keep large uncurated catalogs empty
    // so users pick explicitly, while pre-selecting small focused chat catalogs
    // (e.g. DeepSeek, Ollama, custom endpoints) instead of leaving a newly
    // configured provider with 0 enabled models.
    //
    // Size guard is evaluated on the full deduplicated chat catalog:
    // - preferred pool (`non_dated` when present, otherwise `dated`) <= INITIAL_RECOMMENDED_CAP (8)
    // - total unique chat models including dated snapshots <= INITIAL_UNENRICHED_TOTAL_CAP (32)
    // Explicit `recommended`/`is_latest = false` models are always excluded so
    // all-`false` catalogs still stay empty while unenriched (`None`) models in
    // a small partially-enriched catalog can still be pre-enabled.
    let mut explicit_false_ids: BTreeSet<&str> = BTreeSet::new();
    for m in models {
        if model_recommended_flag(m) == Some(false) {
            let id = m.id.trim();
            if !id.is_empty() {
                explicit_false_ids.insert(id);
            }
        }
    }

    let mut seen_all: BTreeSet<&str> = BTreeSet::new();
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
    router_plugin_id: Option<&str>,
    plugin_id: &str,
    provider_id: &str,
) -> bool {
    let (settings, _) = router_settings_view(cfg, router_plugin_id);
    settings
        .get("routes")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|r| r.get("candidates").and_then(Value::as_array))
        .flatten()
        .any(|c| cand_str(c, "plugin") == plugin_id && cand_str(c, "provider") == provider_id)
}

pub(crate) fn apply_initial_catalog_policy(
    cfg: &mut GatewayConfig,
    router_plugin_id: Option<&str>,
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
        if has_existing_routes_for_provider(cfg, router_plugin_id, plugin_id, provider_id) {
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
    anonymous: &BTreeSet<(String, String)>,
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

fn cand_str<'a>(val: &'a Value, key: &str) -> &'a str {
    val.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default()
}

fn is_peer_candidate(val: &Value) -> bool {
    cand_str(val, "target") == "peer" || cand_str(val, "plugin") == "peer"
}

fn route_is_auto_discovered(route: &Value) -> bool {
    route
        .get("auto_discovered")
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

fn routes_array_mut(settings: &mut Value) -> Option<&mut Vec<Value>> {
    settings.as_object_mut()?.get_mut("routes")?.as_array_mut()
}

fn prune_legacy_auto_discovered_routes(router_settings: &mut Value) -> usize {
    let Some(obj) = router_settings.as_object_mut() else {
        return 0;
    };
    let Some(routes) = obj.get_mut("routes").and_then(Value::as_array_mut) else {
        return 0;
    };
    let mut removed = 0usize;
    let mut migrated_targets: std::collections::BTreeMap<String, String> =
        std::collections::BTreeMap::new();
    routes.retain(|route| {
        if !route_is_auto_discovered(route) {
            return true;
        }
        removed += 1;
        let route_name = cand_str(route, "name");
        if !route_name.is_empty()
            && let Some(first) = route
                .get("candidates")
                .and_then(Value::as_array)
                .and_then(|cands| cands.first())
        {
            let up_model = match cand_str(first, "model") {
                "" => route_name,
                m => m,
            };
            if is_peer_candidate(first) {
                let peer = match cand_str(first, "peer_id") {
                    "" => cand_str(first, "provider"),
                    p => p,
                };
                if !peer.is_empty() && !up_model.is_empty() {
                    migrated_targets.insert(route_name.to_string(), format!("{peer}/{up_model}"));
                }
            } else {
                let provider = cand_str(first, "provider");
                if !provider.is_empty() && !up_model.is_empty() {
                    migrated_targets
                        .insert(route_name.to_string(), format!("{provider}/{up_model}"));
                }
            }
        }
        false
    });
    if removed > 0 {
        if let Some(def) = obj
            .get("default_route")
            .and_then(Value::as_str)
            .map(str::trim)
            .map(str::to_string)
            && let Some(migrated) = migrated_targets.get(&def)
        {
            obj.insert("default_route".into(), json!(migrated));
        }
        if let Some(aliases) = obj.get_mut("aliases").and_then(Value::as_object_mut) {
            for target in aliases.values_mut() {
                if let Some(t) = target.as_str().map(str::trim)
                    && let Some(migrated) = migrated_targets.get(t)
                {
                    *target = json!(migrated);
                }
            }
        }
    }
    removed
}

pub(crate) fn prune_unconfigured_pool_routes(
    cfg: &mut GatewayConfig,
    router_plugin_id: Option<&str>,
    plugin_id: &str,
    pool_id: &str,
) -> usize {
    let (mut settings, origin) = router_settings_view(cfg, router_plugin_id);
    let Some(routes) = routes_array_mut(&mut settings) else {
        return 0;
    };
    let mut removed = 0usize;
    routes.retain_mut(|route| {
        if !route_is_auto_discovered(route) {
            return true;
        }
        let Some(cands) = route.get_mut("candidates").and_then(Value::as_array_mut) else {
            return true;
        };
        let before_cands = cands.len();
        cands.retain(|c| {
            let plugin = cand_str(c, "plugin");
            let provider = cand_str(c, "provider");
            let pool = match cand_str(c, "pool") {
                "" => provider,
                p => p,
            };
            !(plugin == plugin_id && (pool == pool_id || provider == pool_id))
        });
        if cands.is_empty() {
            removed += 1;
            false
        } else {
            if cands.len() != before_cands {
                removed += 1;
            }
            true
        }
    });
    if removed > 0 {
        store_router_settings_view(cfg, router_plugin_id, origin.as_deref(), &settings);
    }
    removed
}

fn prune_inactive_plugin_routes_in_settings(
    router_settings: &mut Value,
    protected_plugins: &BTreeSet<String>,
    explicitly_removed: &BTreeSet<String>,
    prune_unlisted_plugins: bool,
    prune_orphan_auto_when_empty: bool,
) -> usize {
    if !prune_unlisted_plugins && explicitly_removed.is_empty() && !prune_orphan_auto_when_empty {
        return 0;
    }
    let Some(obj) = router_settings.as_object_mut() else {
        return 0;
    };
    let Some(routes) = obj.get_mut("routes").and_then(Value::as_array_mut) else {
        return 0;
    };
    let mut removed = 0usize;
    let mut dropped_routes = BTreeSet::new();
    routes.retain_mut(|route| {
        let is_auto = route_is_auto_discovered(route);
        let route_name = cand_str(route, "name").to_string();
        let Some(cands) = route.get_mut("candidates").and_then(Value::as_array_mut) else {
            return true;
        };
        let before = cands.len();
        if before == 0 {
            return true;
        }
        cands.retain(|c| {
            if is_peer_candidate(c) {
                return true;
            }
            let plugin = cand_str(c, "plugin");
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
        let stripped = before.saturating_sub(cands.len());
        if cands.is_empty() {
            removed += stripped.max(1);
            if !route_name.is_empty() {
                dropped_routes.insert(route_name);
            }
            false
        } else {
            removed += stripped;
            true
        }
    });
    if !dropped_routes.is_empty() {
        let mut dropped_names = dropped_routes.clone();
        if let Some(aliases) = obj.get_mut("aliases").and_then(Value::as_object_mut) {
            aliases.retain(|alias, target| {
                let drop = target
                    .as_str()
                    .map(str::trim)
                    .is_some_and(|t| dropped_routes.contains(t));
                if drop {
                    dropped_names.insert(alias.clone());
                }
                !drop
            });
        }
        if obj
            .get("default_route")
            .and_then(Value::as_str)
            .map(str::trim)
            .is_some_and(|def| dropped_names.contains(def))
        {
            obj.remove("default_route");
        }
    }
    removed
}

pub(crate) fn prune_inactive_plugin_routes(
    cfg: &mut GatewayConfig,
    router_plugin_id: Option<&str>,
    protected_plugins: &BTreeSet<String>,
    explicitly_removed: &BTreeSet<String>,
    prune_unlisted_plugins: bool,
) -> usize {
    let (mut settings, origin) = router_settings_view(cfg, router_plugin_id);
    let removed = prune_inactive_plugin_routes_in_settings(
        &mut settings,
        protected_plugins,
        explicitly_removed,
        prune_unlisted_plugins,
        true,
    );
    if removed > 0 {
        store_router_settings_view(cfg, router_plugin_id, origin.as_deref(), &settings);
    }
    removed
}

pub(super) fn sync_routes_with_router_for_plugins(
    cfg: &mut GatewayConfig,
    router_plugin_id: Option<&str>,
    entries: &[ProviderModelsEntry],
    active_plugins: &BTreeSet<String>,
) -> (Vec<String>, usize) {
    let (added, pruned, _) =
        sync_routes_with_router_id(cfg, router_plugin_id, entries, Some(active_plugins));
    (added, pruned)
}

pub(super) fn sync_routes_with_router_id(
    cfg: &mut GatewayConfig,
    router_plugin_id: Option<&str>,
    _entries: &[ProviderModelsEntry],
    active_plugins: Option<&BTreeSet<String>>,
) -> (Vec<String>, usize, usize) {
    let (mut settings, origin) = router_settings_view(cfg, router_plugin_id);
    let empty_set = BTreeSet::new();
    let active_ref = active_plugins.unwrap_or(&empty_set);
    let mut pruned = prune_legacy_auto_discovered_routes(&mut settings);
    let mut protected_plugins = active_ref.clone();
    let enforce_active = active_plugins.is_some_and(|a| !a.is_empty());
    if enforce_active {
        protected_plugins.extend(cfg.active_plugins.iter().cloned());
    }
    pruned += prune_inactive_plugin_routes_in_settings(
        &mut settings,
        &protected_plugins,
        &BTreeSet::new(),
        enforce_active,
        false,
    );
    if pruned > 0 {
        store_router_settings_view(cfg, router_plugin_id, origin.as_deref(), &settings);
    }
    (Vec::new(), pruned, 0)
}

pub(crate) fn sync_cached_routes(s: &Shared) -> Result<Vec<String>, GatewayError> {
    let active_plugins = active_provider_plugins(s);
    let cfg = s.config();
    let snap = s.provider_models.snapshot_for_active_plugins(
        zenpie_x::now_unix_secs(),
        &cfg,
        &active_plugins,
    );
    sync_routes_for_entries(s, &snap.providers, &active_plugins)
}

pub(super) fn sync_routes_for_entries(
    s: &Shared,
    entries: &[ProviderModelsEntry],
    active_plugins: &BTreeSet<String>,
) -> Result<Vec<String>, GatewayError> {
    let Some(active_router) = s.bus.active(zenpie_host::Slot::Router) else {
        return Ok(Vec::new());
    };
    let router_id = active_router.plugin_id;
    let mut preview_cfg = (*s.config()).clone();
    let (preview_added, preview_pruned, preview_healed) = sync_routes_with_router_id(
        &mut preview_cfg,
        Some(&router_id),
        entries,
        Some(active_plugins),
    );
    if preview_added.is_empty() && preview_pruned == 0 && preview_healed == 0 {
        return Ok(Vec::new());
    }
    s.mutate_config("router.models_synced", |cfg| {
        let (added, _, _) =
            sync_routes_with_router_id(cfg, Some(&router_id), entries, Some(active_plugins));
        Ok(added)
    })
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

#[cfg(test)]
mod tests {
    use super::*;

    fn model(id: &str, protocols: &[&str], capabilities: Option<Value>) -> ProviderModelItem {
        ProviderModelItem {
            id: id.to_string(),
            name: id.to_string(),
            protocols: protocols.iter().map(|s| (*s).to_string()).collect(),
            capabilities,
            ..ProviderModelItem::default()
        }
    }

    #[test]
    fn small_unenriched_catalog_enables_non_dated_chat_models() {
        let models = vec![
            model(
                "deepseek-flash",
                &["openai", "anthropic"],
                Some(json!({ "reasoning": true })),
            ),
            model(
                "deepseek-v4-pro",
                &["openai", "anthropic"],
                Some(json!({ "reasoning": true })),
            ),
            model("deepseek-v4-pro-20260101", &["openai"], None),
            model("deepseek-embed", &["embeddings"], None),
        ];
        assert_eq!(
            select_initial_latest_models(&models),
            vec!["deepseek-flash".to_string(), "deepseek-v4-pro".to_string()]
        );
    }

    #[test]
    fn small_unenriched_catalog_with_only_dated_models_falls_back_to_dated() {
        let models = vec![model("custom-model-20260101", &["openai"], None)];
        assert_eq!(
            select_initial_latest_models(&models),
            vec!["custom-model-20260101".to_string()]
        );
    }

    #[test]
    fn small_unenriched_catalog_at_exact_cap_and_with_duplicates() {
        let mut models: Vec<ProviderModelItem> = (1..=INITIAL_RECOMMENDED_CAP)
            .map(|i| model(&format!("chat-{i}"), &["openai"], None))
            .collect();
        models.push(model(" chat-1 ", &["openai"], None));
        models.push(model("embed-1", &["embeddings"], None));
        assert_eq!(
            select_initial_latest_models(&models),
            (1..=INITIAL_RECOMMENDED_CAP)
                .map(|i| format!("chat-{i}"))
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn small_unenriched_catalog_with_dated_snapshots_enables_non_dated_and_guards_large_totals() {
        let mut models = vec![
            model("pro", &["openai"], None),
            model("flash", &["openai"], None),
            model("lite", &["openai"], None),
            model("coder", &["openai"], None),
        ];
        for month in 1..=6 {
            models.push(model(&format!("pro-20260{month}01"), &["openai"], None));
        }
        assert_eq!(
            select_initial_latest_models(&models),
            vec![
                "pro".to_string(),
                "flash".to_string(),
                "lite".to_string(),
                "coder".to_string(),
            ]
        );

        let only_dated_over_cap: Vec<ProviderModelItem> = (1..=INITIAL_RECOMMENDED_CAP + 1)
            .map(|i| model(&format!("m-{i}-20260101"), &["openai"], None))
            .collect();
        assert!(select_initial_latest_models(&only_dated_over_cap).is_empty());

        let mut total_over_cap = vec![model("alias-1", &["openai"], None)];
        for i in 1..=INITIAL_UNENRICHED_TOTAL_CAP {
            total_over_cap.push(model(&format!("snap-{i}-20260101"), &["openai"], None));
        }
        assert!(select_initial_latest_models(&total_over_cap).is_empty());
    }

    #[test]
    fn media_only_models_are_excluded_from_unenriched_chat_candidates() {
        let mut models: Vec<ProviderModelItem> = (1..=INITIAL_RECOMMENDED_CAP)
            .map(|i| model(&format!("chat-{i}"), &["openai"], None))
            .collect();
        models.push(model(
            "image-gen",
            &["openai"],
            Some(json!({ "output_modalities": ["image"] })),
        ));
        models.push(model(
            "video-gen",
            &["openai"],
            Some(json!({ "output": ["video"] })),
        ));
        assert_eq!(
            select_initial_latest_models(&models),
            (1..=INITIAL_RECOMMENDED_CAP)
                .map(|i| format!("chat-{i}"))
                .collect::<Vec<_>>()
        );

        let multimodal = vec![
            model(
                "omni-chat",
                &["openai"],
                Some(json!({ "output_modalities": ["text", "image"] })),
            ),
            model(
                "image-only",
                &["openai"],
                Some(json!({ "output_modalities": ["image"] })),
            ),
        ];
        assert_eq!(
            select_initial_latest_models(&multimodal),
            vec!["omni-chat".to_string()]
        );
    }

    #[test]
    fn large_unenriched_catalog_stays_empty() {
        let models: Vec<ProviderModelItem> = (0..=INITIAL_RECOMMENDED_CAP)
            .map(|i| model(&format!("vendor/model-{i}"), &["openai"], None))
            .collect();
        assert!(select_initial_latest_models(&models).is_empty());
    }

    #[test]
    fn explicit_false_recommendations_are_respected_even_for_small_catalog() {
        let models = vec![
            model(
                "gpt-3.5-turbo",
                &["openai"],
                Some(json!({ "recommended": false })),
            ),
            model("gpt-4", &["openai"], Some(json!({ "recommended": false }))),
            model("text-embedding-3-small", &["embeddings"], None),
        ];
        assert!(select_initial_latest_models(&models).is_empty());
    }

    #[test]
    fn mixed_false_and_unenriched_enables_new_models_only_in_small_catalog() {
        let small = vec![
            model(
                "deepseek-old",
                &["openai"],
                Some(json!({ "recommended": false })),
            ),
            model("deepseek-v4-pro", &["openai"], None),
            model("deepseek-v4-pro-20260101", &["openai"], None),
        ];
        assert_eq!(
            select_initial_latest_models(&small),
            vec!["deepseek-v4-pro".to_string()]
        );

        let mut large: Vec<ProviderModelItem> = (1..=INITIAL_RECOMMENDED_CAP + 2)
            .map(|i| {
                model(
                    &format!("agg/known-{i}"),
                    &["openai"],
                    Some(json!({ "recommended": false })),
                )
            })
            .collect();
        large.push(model("agg/unknown-beta", &["openai"], None));
        assert!(select_initial_latest_models(&large).is_empty());
    }

    #[test]
    fn recommended_null_falls_back_to_is_latest() {
        let models = vec![
            model(
                "m-null-true",
                &["openai"],
                Some(json!({ "recommended": null, "is_latest": true })),
            ),
            model(
                "m-false-true",
                &["openai"],
                Some(json!({ "recommended": false, "is_latest": true })),
            ),
            model("m-plain", &["openai"], None),
        ];
        assert_eq!(
            select_initial_latest_models(&models),
            vec!["m-null-true".to_string()]
        );
    }

    #[test]
    fn explicit_true_recommendations_prefer_non_dated_and_respect_cap() {
        let mut models: Vec<ProviderModelItem> = (1..=INITIAL_RECOMMENDED_CAP + 2)
            .map(|i| {
                model(
                    &format!("m{i}"),
                    &["openai"],
                    Some(json!({ "recommended": true })),
                )
            })
            .collect();
        models.push(model(
            "m1-20260101",
            &["openai"],
            Some(json!({ "recommended": true })),
        ));
        models.push(model(
            "m-false",
            &["openai"],
            Some(json!({ "recommended": false })),
        ));
        assert_eq!(
            select_initial_latest_models(&models),
            (1..=INITIAL_RECOMMENDED_CAP)
                .map(|i| format!("m{i}"))
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn apply_initial_catalog_policy_skips_empty_discovery_and_initializes_allowlist() {
        let mut cfg = GatewayConfig::default();
        let empty = vec![(
            "provider-deepseek".to_string(),
            "deepseek".to_string(),
            Vec::new(),
        )];
        assert_eq!(apply_initial_catalog_policy(&mut cfg, None, &empty), 0);
        assert!(!cfg.has_model_selection("provider-deepseek", "deepseek"));

        let discovered = vec![(
            "provider-deepseek".to_string(),
            "deepseek".to_string(),
            vec![
                model(
                    "deepseek-flash",
                    &["openai"],
                    Some(json!({ "reasoning": true })),
                ),
                model(
                    "deepseek-v4-pro",
                    &["openai"],
                    Some(json!({ "reasoning": true })),
                ),
            ],
        )];
        assert_eq!(apply_initial_catalog_policy(&mut cfg, None, &discovered), 1);
        let sel = cfg.model_selection("provider-deepseek", "deepseek");
        assert_eq!(sel.mode, ModelSelectionMode::Allowlist);
        assert_eq!(sel.enabled, vec!["deepseek-flash", "deepseek-v4-pro"]);

        // User manually disabling all models persists an empty Allowlist and must not be overwritten.
        cfg.set_model_selection(
            "provider-deepseek",
            "deepseek",
            ProviderModelSelection {
                mode: ModelSelectionMode::Allowlist,
                enabled: Vec::new(),
                disabled: Vec::new(),
            },
        );
        assert_eq!(apply_initial_catalog_policy(&mut cfg, None, &discovered), 0);
        let cleared = cfg.model_selection("provider-deepseek", "deepseek");
        assert_eq!(cleared.mode, ModelSelectionMode::Allowlist);
        assert!(cleared.enabled.is_empty());

        // Providers with existing router routes keep default selection untouched.
        cfg.router = zenpie_core::router::RouterConfig::from_legacy_value(&json!({
            "routes": [{
                "name": "existing-route",
                "candidates": [{
                    "plugin": "provider-routed",
                    "provider": "routed",
                    "model": "routed-1"
                }]
            }]
        }));
        let routed = vec![(
            "provider-routed".to_string(),
            "routed".to_string(),
            vec![model("routed-1", &["openai"], None)],
        )];
        assert_eq!(apply_initial_catalog_policy(&mut cfg, None, &routed), 0);
        assert!(!cfg.has_model_selection("provider-routed", "routed"));
    }
}
