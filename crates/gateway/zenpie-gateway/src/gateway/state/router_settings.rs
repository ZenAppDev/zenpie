use std::collections::{BTreeSet, HashMap, HashSet};

use zenpie_api::ProviderModelFetchStatus;
use zenpie_core::config::GatewayConfig;
use zenpie_core::router::{
    RouteCandidateConfig, RouteGroupConfig, is_chat_protocol, is_passthrough_only_protocol,
    normalize_protocol,
};
use zenpie_host::Slot;
use zenpie_host::bus::SlotBus;
use zenpie_x::json::{Value, json};

use super::Shared;
use crate::gateway::provider_models::{ProviderModelsStore, effective_entry_pool};

fn legacy_router_config(val: &Value) -> zenpie_core::router::RouterConfig {
    let mut router = zenpie_core::router::RouterConfig::from_legacy_value(val);
    for route in &mut router.routes {
        route.allow_cross_zone_fallback = false;
        for cand in &mut route.candidates {
            cand.allow_cross_zone_fallback = None;
        }
    }
    router
}

fn strip_legacy_cross_zone_fallback_json(val: &mut Value) {
    let Some(routes) = val.get_mut("routes").and_then(Value::as_array_mut) else {
        return;
    };
    for route in routes {
        let Some(route_obj) = route.as_object_mut() else {
            continue;
        };
        route_obj.remove("allow_cross_zone_fallback");
        if let Some(cands) = route_obj
            .get_mut("candidates")
            .and_then(Value::as_array_mut)
        {
            for cand in cands {
                if let Some(cand_obj) = cand.as_object_mut() {
                    cand_obj.remove("allow_cross_zone_fallback");
                }
            }
        }
    }
}

/// Safely heal pre-#320 legacy local route candidates whose `model` was saved
/// with a redundant `<provider>/` prefix (e.g. `tencent-intranet/gpt-6.3-astra`),
/// using the live provider catalog as ground truth.
///
/// Only mutates a candidate when all conditions hold:
/// 1. It is a local provider candidate with legacy markers (`target.is_none()` and `plugin.is_none()`).
/// 2. `provider = Some(p)` and `model` starts with `"{p}/"` with a non-empty suffix `rest`.
/// 3. `model` itself does NOT exist in provider `p`'s catalog/custom models, while `rest` DOES.
///
/// When healed, sets `target = Some("provider")` and `plugin = Some(plugin_id)` so subsequent
/// loads/saves never re-enter this legacy path.
pub(crate) fn heal_legacy_prefixed_candidates(
    router: &mut zenpie_core::router::RouterConfig,
    cfg: &GatewayConfig,
    provider_models: &ProviderModelsStore,
) -> usize {
    let mut healed = 0usize;
    for route in &mut router.routes {
        for cand in &mut route.candidates {
            if cand.is_peer() || cand.target.is_some() || cand.plugin.is_some() {
                continue;
            }
            let Some(provider) = cand.provider.as_deref() else {
                continue;
            };
            let prefix = format!("{provider}/");
            let Some(rest) = cand
                .model
                .strip_prefix(&prefix)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            if provider_models
                .resolve_catalog_model_plugin(cfg, provider, &cand.model)
                .is_some()
            {
                continue;
            }
            if let Some(plugin_id) =
                provider_models.resolve_catalog_model_plugin(cfg, provider, rest)
            {
                cand.model = rest.to_string();
                cand.target = Some("provider".to_string());
                cand.plugin = Some(plugin_id);
                healed += 1;
            }
        }
    }
    healed
}

pub(crate) fn effective_router_config(s: &Shared) -> zenpie_core::router::RouterConfig {
    let cfg = s.config();
    if !cfg.router.is_empty() {
        let mut router = cfg.router.clone();
        router.normalize();
        heal_legacy_prefixed_candidates(&mut router, &cfg, &s.provider_models);
        return router;
    }
    if let Some(active) = s.bus.active(Slot::Router) {
        let mut router = legacy_router_config(&cfg.settings(&active.plugin_id, "default"));
        heal_legacy_prefixed_candidates(&mut router, &cfg, &s.provider_models);
        return router;
    }
    if let Some(pid) = s.installed_slot_plugin_id(Slot::Router) {
        let mut router = legacy_router_config(&cfg.settings(&pid, "default"));
        heal_legacy_prefixed_candidates(&mut router, &cfg, &s.provider_models);
        return router;
    }
    zenpie_core::router::RouterConfig::default()
}

pub(crate) fn synthesize_router_settings(
    cfg: &GatewayConfig,
    bus: &SlotBus,
    plugin_id: &str,
    module_id: &str,
) -> Value {
    synthesize_router_settings_inner(cfg, bus, None, plugin_id, module_id, false)
}

pub(super) fn synthesize_router_settings_for_runtime(
    cfg: &GatewayConfig,
    bus: &SlotBus,
    provider_models: Option<&ProviderModelsStore>,
    plugin_id: &str,
    module_id: &str,
) -> Value {
    synthesize_router_settings_inner(cfg, bus, provider_models, plugin_id, module_id, true)
}

fn synthesize_auto_group_routes(
    cfg: &GatewayConfig,
    bus: &SlotBus,
    provider_models: &ProviderModelsStore,
) -> Vec<RouteGroupConfig> {
    if !cfg.router.auto_group_models {
        return Vec::new();
    }
    let active_plugins: BTreeSet<String> = bus.active_multi(Slot::Provider).into_iter().collect();
    if active_plugins.is_empty() {
        return Vec::new();
    }
    let taken_names: HashSet<&str> = cfg
        .router
        .routes
        .iter()
        .map(|r| r.name.as_str())
        .chain(cfg.router.aliases.keys().map(String::as_str))
        .collect();
    let snap = provider_models.snapshot_for_active_plugins(
        zenpie_x::now_unix_secs(),
        cfg,
        &active_plugins,
    );
    let mut grouped: HashMap<String, Vec<RouteCandidateConfig>> = HashMap::new();
    for entry in &snap.providers {
        if entry.status == ProviderModelFetchStatus::Unconfigured {
            continue;
        }
        let pool = effective_entry_pool(entry).to_string();
        for item in &entry.models {
            if !item.enabled || item.is_media_only_model() {
                continue;
            }
            let src_protos = if item.protocols.is_empty() {
                &entry.protocols
            } else {
                &item.protocols
            };
            if !src_protos.is_empty()
                && src_protos
                    .iter()
                    .all(|p| is_passthrough_only_protocol(&normalize_protocol(p)))
            {
                continue;
            }
            let mut chat_protos = Vec::new();
            for p in src_protos {
                let norm = normalize_protocol(p);
                if is_chat_protocol(&norm) && !chat_protos.contains(&norm) {
                    chat_protos.push(norm);
                }
            }
            if chat_protos.is_empty() {
                continue;
            }
            let list = grouped.entry(item.id.clone()).or_default();
            if list.iter().any(|c| {
                c.plugin.as_deref() == Some(entry.plugin_id.as_str())
                    && c.provider.as_deref() == Some(entry.provider_id.as_str())
            }) {
                continue;
            }
            list.push(RouteCandidateConfig {
                enabled: true,
                target: Some("provider".into()),
                plugin: Some(entry.plugin_id.clone()),
                provider: Some(entry.provider_id.clone()),
                pool: Some(pool.clone()),
                model: item.id.clone(),
                protocols: chat_protos,
                allow_protocol_translation: Some(true),
                ..RouteCandidateConfig::default()
            });
        }
    }
    let mut out = Vec::new();
    let mut groups: Vec<(String, Vec<RouteCandidateConfig>)> = grouped.into_iter().collect();
    zenpie_x::sort::sort_by(&mut groups, |a, b| a.0.cmp(&b.0));
    for (model_id, mut candidates) in groups {
        if candidates.len() < 2 {
            continue;
        }
        let route_name = format!("auto/{model_id}");
        if taken_names.contains(route_name.as_str())
            || cfg.router.is_direct_model_disabled(&route_name)
        {
            continue;
        }
        zenpie_x::sort::sort_by(&mut candidates, |a, b| {
            a.plugin
                .cmp(&b.plugin)
                .then_with(|| a.provider.cmp(&b.provider))
        });
        out.push(RouteGroupConfig {
            enabled: true,
            name: route_name,
            strategy: "failover".into(),
            allow_protocol_translation: true,
            auto_discovered: true,
            candidates,
            ..RouteGroupConfig::default()
        });
    }
    out
}

fn synthesize_router_settings_inner(
    cfg: &GatewayConfig,
    bus: &SlotBus,
    provider_models: Option<&ProviderModelsStore>,
    plugin_id: &str,
    module_id: &str,
    filter_disabled_candidates: bool,
) -> Value {
    let mut base = cfg.settings(plugin_id, module_id);
    if module_id != "default" {
        return base;
    }
    let is_active_router = bus
        .active(Slot::Router)
        .is_some_and(|route| route.plugin_id == plugin_id);
    if !is_active_router {
        return base;
    }
    if cfg.router.is_empty() {
        strip_legacy_cross_zone_fallback_json(&mut base);
        return base;
    }
    let mut out = match base {
        Value::Object(m) => m,
        _ => zenpie_x::json::Map::new(),
    };
    let mut normalized_router = cfg.router.clone();
    normalized_router.normalize();
    if let Some(pm) = provider_models {
        heal_legacy_prefixed_candidates(&mut normalized_router, cfg, pm);
    }
    let routes_val = if filter_disabled_candidates {
        let mut active_routes: Vec<_> = normalized_router
            .routes
            .iter()
            .filter(|r| r.enabled)
            .cloned()
            .map(|mut r| {
                r.candidates.retain(|c| c.enabled);
                r
            })
            .collect();
        if let Some(pm) = provider_models {
            active_routes.extend(synthesize_auto_group_routes(cfg, bus, pm));
        }
        zenpie_x::json::to_value(&active_routes).unwrap_or_else(|_| json!([]))
    } else {
        zenpie_x::json::to_value(&normalized_router.routes).unwrap_or_else(|_| json!([]))
    };
    out.insert("routes".into(), routes_val);
    out.insert(
        "aliases".into(),
        zenpie_x::json::to_value(&cfg.router.aliases).unwrap_or_else(|_| json!({})),
    );
    if cfg.router.auto_group_models {
        out.insert("auto_group_models".into(), json!(true));
    } else {
        out.remove("auto_group_models");
    }
    let effective_default = cfg.router.default_route.as_deref().filter(|def| {
        if !filter_disabled_candidates {
            return true;
        }
        if cfg.router.is_direct_model_disabled(def) {
            return false;
        }
        !cfg.router
            .routes
            .iter()
            .any(|r| r.name == *def && !r.enabled)
    });
    match effective_default {
        Some(def) => {
            out.insert("default_route".into(), json!(def));
        }
        None => {
            out.remove("default_route");
        }
    }
    if !cfg.router.disabled_direct_models.is_empty() {
        out.insert(
            "disabled_direct_models".into(),
            zenpie_x::json::to_value(&cfg.router.disabled_direct_models)
                .unwrap_or_else(|_| json!([])),
        );
    } else {
        out.remove("disabled_direct_models");
    }
    Value::Object(out)
}
