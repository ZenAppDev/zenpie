//! 插件模型目录归一化与 `router-core` 自动发现路由增量同步/自愈。

use std::collections::BTreeSet;

use serde_json::{Map, Value, json};
use zenpie_api::{
    ModelWebSearchCapability, PluginState, ProviderModelFetchStatus, ProviderModelItem,
    ProviderModelLimit, ProviderModelsEntry, ProviderModelsResponse,
};
use zenpie_core::config::GatewayConfig;

use super::models_dev::ensure_capabilities_reasoning;
use super::reasoning::{
    OfflineReasoningProfile, capabilities_disables_reasoning, fallback_reasoning_efforts,
    is_canonical_effort, is_pure_passthrough_protocols, normalize_effort_list,
    offline_reasoning_profile, reconcile_model_protocols,
};
use super::store::ROUTER_CORE_ID;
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

/// 将 `provider.models` 返回的任意插件模型数组归一化为统一结构（兼容全部官方与社区插件）。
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
            .get("name")
            .or_else(|| obj.get("display_name"))
            .or_else(|| obj.get("displayName"))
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
        let limit = obj.get("limit").and_then(Value::as_object).and_then(|l| {
            let context = l.get("context").and_then(Value::as_u64).filter(|&v| v > 0);
            let raw_output = l.get("output").and_then(Value::as_u64).filter(|&v| v > 0);
            let output = raw_output.map(|o| context.map_or(o, |c| o.min(c)));
            (context.is_some() || output.is_some())
                .then_some(ProviderModelLimit { context, output })
        });
        let mut capabilities = obj.get("capabilities").cloned();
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
                // Tier 1: plugin-reported reasoning_efforts (obj["reasoning_efforts"] / obj["efforts"] / capabilities.reasoning_efforts)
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
                // Tier 2: maker-aligned offline matrix when plugin omitted reasoning_efforts
                // (also enriches capabilities.reasoning for known reasoning models lacking capabilities)
                if reasoning_efforts.is_empty() {
                    if let Some(OfflineReasoningProfile::Reasoning(efforts)) =
                        offline_reasoning_profile(id)
                    {
                        ensure_capabilities_reasoning(&mut capabilities, true);
                        reasoning_efforts = efforts;
                    } else {
                        reasoning_efforts = fallback_reasoning_efforts(
                            id,
                            &protocols,
                            preferred_api.as_deref(),
                            &supported_apis,
                            &capabilities,
                        );
                    }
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
        });
    }
    out
}

fn normalize_web_search_protocol(raw: &str) -> String {
    let trimmed = raw.trim().to_ascii_lowercase();
    match trimmed.as_str() {
        "anthropic" | "messages" | "claude" => "anthropic".to_string(),
        "openai_responses" | "openai-responses" | "responses" => "openai_responses".to_string(),
        "openai_chat" | "openai-chat" | "chat.completions" | "chat_completions" | "openai" => {
            "openai_chat".to_string()
        }
        "gemini" | "google" | "vertex" => "gemini".to_string(),
        _ => zenpie_core::router::normalize_protocol(&trimmed),
    }
}

pub(super) fn parse_model_web_search_capability(
    raw: Option<&Value>,
) -> Option<ModelWebSearchCapability> {
    let obj = raw?.as_object()?;
    let mut protocols = Vec::new();
    if let Some(arr) = obj.get("protocols").and_then(Value::as_array) {
        for item in arr {
            if let Some(s) = item.as_str() {
                let norm = normalize_web_search_protocol(s);
                if !norm.is_empty() && !protocols.contains(&norm) {
                    protocols.push(norm);
                }
            }
        }
    }
    protocols.sort();
    let with_function_tools = obj
        .get("with_function_tools")
        .and_then(Value::as_bool)
        .unwrap_or_else(|| protocols.iter().any(|p| p != "gemini"));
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

pub(super) fn unwrap_plugin_result(raw: Value) -> Result<Value, (Option<String>, String)> {
    if let Some(ok) = raw.get("ok") {
        return Ok(ok.clone());
    }
    if let Some(err) = raw.get("err") {
        let code = err.get("code").and_then(Value::as_str).map(str::to_string);
        let msg = err
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("插件返回错误")
            .to_string();
        return Err((code, msg));
    }
    Ok(raw)
}

pub(super) fn classify_models_error(code: Option<&str>, message: &str) -> ProviderModelFetchStatus {
    match code {
        Some("unsupported") => ProviderModelFetchStatus::Unsupported,
        Some("invalid-input" | "not-found")
            if message.contains("KeyPool")
                || message.contains("尚未配置")
                || message.contains("未配置")
                || message.contains("尚未添加")
                || message.contains("没有可用密钥")
                || message.contains("为空") =>
        {
            ProviderModelFetchStatus::Unconfigured
        }
        _ => ProviderModelFetchStatus::Error,
    }
}

/// Option A 仅增量路由同步（纯函数）：
/// 仅把尚未存在于 `routes[].name` 且未与 `aliases` 冲突的新模型追加到 `router-core` 的 `routes` 数组，
/// 绝不修改或删除任何既有路由与用户自定义别名。返回本次新增的路由 ID 列表。
pub(crate) fn merge_discovered_models_into_router_settings(
    router_settings: &mut Value,
    plugin_id: &str,
    provider_id: &str,
    pool: &str,
    default_protocols: &[String],
    models: &[ProviderModelItem],
) -> Vec<String> {
    if models.is_empty() {
        return Vec::new();
    }
    if !router_settings.is_object() {
        *router_settings = Value::Object(Map::new());
    }
    let Some(obj) = router_settings.as_object_mut() else {
        return Vec::new();
    };
    let mut existing: BTreeSet<String> = BTreeSet::new();
    if let Some(routes) = obj.get("routes").and_then(Value::as_array) {
        for r in routes {
            if let Some(name) = r.get("name").and_then(Value::as_str) {
                existing.insert(name.to_string());
            }
        }
    }
    if let Some(aliases) = obj.get("aliases").and_then(Value::as_object) {
        for alias in aliases.keys() {
            existing.insert(alias.clone());
        }
    }
    let mut added = Vec::new();
    let mut new_routes = Vec::new();
    for m in models {
        if !m.enabled
            || m.id.trim().is_empty()
            || m.is_media_only_model()
            || !existing.insert(m.id.clone())
        {
            continue;
        }
        let mut protocols = if !m.protocols.is_empty() {
            m.protocols.clone()
        } else if !default_protocols.is_empty() {
            default_protocols.to_vec()
        } else {
            vec!["openai".into()]
        };
        reconcile_model_protocols(&mut protocols, &m.supported_apis, default_protocols);
        added.push(m.id.clone());
        new_routes.push(json!({
            "name": m.id,
            "strategy": "failover",
            "auto_discovered": true,
            "candidates": [{
                "target": "provider",
                "plugin": plugin_id,
                "provider": provider_id,
                "pool": pool,
                "model": m.id,
                "protocols": protocols,
            }],
        }));
    }
    if new_routes.is_empty() {
        return Vec::new();
    }
    let routes_entry = obj
        .entry("routes".to_string())
        .or_insert_with(|| Value::Array(Vec::new()));
    if !routes_entry.is_array() {
        *routes_entry = Value::Array(Vec::new());
    }
    if let Some(arr) = routes_entry.as_array_mut() {
        arr.extend(new_routes);
    }
    added
}

fn router_settings_view(cfg: &zenpie_core::config::GatewayConfig) -> Value {
    let mut base = match cfg.settings(ROUTER_CORE_ID, "default") {
        Value::Object(m) => m,
        _ => Map::new(),
    };
    if !cfg.router.is_empty()
        && let Value::Object(router_obj) = cfg.router.to_legacy_value()
    {
        for (k, v) in router_obj {
            base.insert(k, v);
        }
    }
    Value::Object(base)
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
    s.plugin_infos()
        .into_iter()
        .filter(|info| {
            matches!(info.state, PluginState::Active { .. })
                && info.slots.iter().any(|sl| sl.slot == "provider")
        })
        .map(|info| info.id)
        .collect()
}

pub(super) fn apply_visibility_and_configured_state(
    resp: &mut ProviderModelsResponse,
    cfg: &GatewayConfig,
    active_plugins: &BTreeSet<String>,
) {
    resp.providers.retain_mut(|entry| {
        if entry.status == ProviderModelFetchStatus::Unconfigured {
            entry.models.clear();
            entry.enabled_count = 0;
            return true;
        }
        if active_plugins.contains(&entry.plugin_id)
            && !has_configured_key(cfg, &entry.plugin_id, effective_entry_pool(entry))
        {
            return false;
        }
        let sel = cfg.model_selection(&entry.plugin_id, &entry.provider_id);
        entry.selection_mode = sel.mode.as_str().to_string();
        for m in &mut entry.models {
            m.enabled = sel.is_model_enabled(&m.id);
        }
        entry.enabled_count = entry.models.iter().filter(|m| m.enabled).count();
        true
    });
}

/// Remove stale `auto_discovered == true` route candidates/entries whose provider model is now
/// disabled in `GatewayConfig::model_visibility` or whose active provider plugin has no configured
/// keys. Never touches user-created routes!
pub(crate) fn prune_disabled_auto_discovered_routes_for_plugins(
    router_settings: &mut Value,
    cfg: &GatewayConfig,
    active_plugins: &BTreeSet<String>,
) -> usize {
    let Some(routes) = router_settings
        .as_object_mut()
        .and_then(|o| o.get_mut("routes"))
        .and_then(Value::as_array_mut)
    else {
        return 0;
    };
    let mut removed = 0usize;
    routes.retain_mut(|route| {
        let is_auto = route
            .get("auto_discovered")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if !is_auto {
            return true;
        }
        let route_name = route
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let Some(cands) = route.get_mut("candidates").and_then(Value::as_array_mut) else {
            return true;
        };
        cands.retain(|c| {
            let is_peer = c.get("target").and_then(Value::as_str) == Some("peer")
                || c.get("plugin").and_then(Value::as_str) == Some("peer");
            if is_peer {
                return true;
            }
            let plugin = c.get("plugin").and_then(Value::as_str).unwrap_or_default();
            let provider = c
                .get("provider")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let pool = c
                .get("pool")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(provider);
            let model = c
                .get("model")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or(&route_name);
            if plugin.is_empty() || provider.is_empty() {
                return true;
            }
            if active_plugins.contains(plugin) && !has_configured_key(cfg, plugin, pool) {
                return false;
            }
            cfg.is_model_enabled(plugin, provider, model)
        });
        if cands.is_empty() {
            removed += 1;
            false
        } else {
            true
        }
    });
    removed
}

/// 当某个供应商 KeyPool 清空最后一把密钥时，立即清理仅由自动发现生成的该池路由候选（不触碰用户手建路由）。
pub(crate) fn prune_unconfigured_pool_routes(
    cfg: &mut GatewayConfig,
    plugin_id: &str,
    pool_id: &str,
) -> usize {
    let mut settings = router_settings_view(cfg);
    let Some(routes) = settings
        .as_object_mut()
        .and_then(|o| o.get_mut("routes"))
        .and_then(Value::as_array_mut)
    else {
        return 0;
    };
    let mut removed = 0usize;
    routes.retain_mut(|route| {
        let is_auto = route
            .get("auto_discovered")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if !is_auto {
            return true;
        }
        let Some(cands) = route.get_mut("candidates").and_then(Value::as_array_mut) else {
            return true;
        };
        let before_cands = cands.len();
        cands.retain(|c| {
            let plugin = c.get("plugin").and_then(Value::as_str).unwrap_or_default();
            let provider = c
                .get("provider")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let pool = c
                .get("pool")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(provider);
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
        cfg.router = zenpie_core::router::RouterConfig::from_legacy_value(&settings);
        cfg.plugin_settings
            .entry(ROUTER_CORE_ID.to_string())
            .or_default()
            .insert("default".to_string(), settings);
    }
    removed
}

#[cfg(test)]
pub(super) fn sync_routes_with_config(
    cfg: &mut GatewayConfig,
    entries: &[ProviderModelsEntry],
) -> (Vec<String>, usize) {
    sync_routes_with_config_for_plugins(cfg, entries, &BTreeSet::new())
}

fn normalized_unique_protocols(raw: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for item in raw {
        let norm = crate::gateway::protocol::normalize_protocol(item);
        if !norm.is_empty() && !out.contains(&norm) {
            out.push(norm);
        }
    }
    out
}

fn candidate_effective_normalized_protocols(cand: &Value) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(arr) = cand.get("protocols").and_then(Value::as_array) {
        for v in arr.iter().filter_map(Value::as_str) {
            let norm = crate::gateway::protocol::normalize_protocol(v);
            if !norm.is_empty() && !out.contains(&norm) {
                out.push(norm);
            }
        }
    }
    if out.is_empty()
        && let Some(p) = cand.get("protocol").and_then(Value::as_str)
    {
        let norm = crate::gateway::protocol::normalize_protocol(p);
        if !norm.is_empty() {
            out.push(norm);
        }
    }
    if out.is_empty() {
        out.push("openai_chat".to_string());
    }
    out
}

/// Self-heal `auto_discovered == true` route candidates in place when the corresponding
/// provider model's normalized `protocols` changed (e.g. legacy `["openai"]` -> `["embeddings"]`).
/// Strictly leaves user-created routes (`auto_discovered == false` or absent) untouched.
fn heal_auto_discovered_route_protocols(
    router_settings: &mut Value,
    plugin_id: &str,
    provider_id: &str,
    default_protocols: &[String],
    models: &[ProviderModelItem],
) -> usize {
    let Some(routes) = router_settings
        .as_object_mut()
        .and_then(|o| o.get_mut("routes"))
        .and_then(Value::as_array_mut)
    else {
        return 0;
    };
    let mut updated = 0usize;
    for route in routes.iter_mut() {
        let is_auto = route
            .get("auto_discovered")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if !is_auto {
            continue;
        }
        let route_name = route
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let Some(cands) = route.get_mut("candidates").and_then(Value::as_array_mut) else {
            continue;
        };
        for cand in cands.iter_mut() {
            let is_peer = cand.get("target").and_then(Value::as_str) == Some("peer")
                || cand.get("plugin").and_then(Value::as_str) == Some("peer");
            if is_peer {
                continue;
            }
            let cand_plugin = cand
                .get("plugin")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let cand_provider = cand
                .get("provider")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if cand_provider != provider_id || (!cand_plugin.is_empty() && cand_plugin != plugin_id)
            {
                continue;
            }
            let cand_model = cand
                .get("model")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or(&route_name);
            let Some(m) = models
                .iter()
                .find(|item| item.enabled && item.id == cand_model)
            else {
                continue;
            };
            let mut desired = if !m.protocols.is_empty() {
                m.protocols.clone()
            } else if !default_protocols.is_empty() {
                default_protocols.to_vec()
            } else {
                vec!["openai".into()]
            };
            reconcile_model_protocols(&mut desired, &m.supported_apis, default_protocols);
            let mut desired_norm = normalized_unique_protocols(&desired);
            if desired_norm.is_empty() {
                desired_norm.push("openai_chat".to_string());
            }
            let current_norm = candidate_effective_normalized_protocols(cand);
            if current_norm != desired_norm
                && let Some(cand_obj) = cand.as_object_mut()
            {
                cand_obj.remove("protocol");
                cand_obj.insert("protocols".to_string(), json!(desired));
                updated += 1;
            }
        }
    }
    updated
}

pub(super) fn sync_routes_with_config_for_plugins(
    cfg: &mut GatewayConfig,
    entries: &[ProviderModelsEntry],
    active_plugins: &BTreeSet<String>,
) -> (Vec<String>, usize) {
    let (added, pruned, _) = sync_routes_with_config_detailed(cfg, entries, active_plugins);
    (added, pruned)
}

/// Remove stale `auto_discovered == true` route candidates for models that are now classified as
/// media-only (`image` / `video` without `text` output), keeping user-created routes untouched.
fn prune_media_only_auto_discovered_routes(
    router_settings: &mut Value,
    entries: &[ProviderModelsEntry],
) -> usize {
    let media_keys: BTreeSet<(&str, &str, &str)> = entries
        .iter()
        .flat_map(|e| {
            e.models
                .iter()
                .filter(|m| m.is_media_only_model())
                .map(move |m| (e.plugin_id.as_str(), e.provider_id.as_str(), m.id.as_str()))
        })
        .collect();
    if media_keys.is_empty() {
        return 0;
    }
    let Some(routes) = router_settings
        .as_object_mut()
        .and_then(|o| o.get_mut("routes"))
        .and_then(Value::as_array_mut)
    else {
        return 0;
    };
    let mut removed = 0usize;
    routes.retain_mut(|route| {
        if !route
            .get("auto_discovered")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            return true;
        }
        let route_name = route
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let Some(cands) = route.get_mut("candidates").and_then(Value::as_array_mut) else {
            return true;
        };
        let before = cands.len();
        cands.retain(|c| {
            let plugin = c.get("plugin").and_then(Value::as_str).unwrap_or_default();
            let provider = c
                .get("provider")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let model = c
                .get("model")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or(&route_name);
            !media_keys.contains(&(plugin, provider, model))
        });
        if cands.is_empty() {
            removed += 1;
            false
        } else {
            if cands.len() != before {
                removed += 1;
            }
            true
        }
    });
    removed
}

pub(super) fn sync_routes_with_config_detailed(
    cfg: &mut GatewayConfig,
    entries: &[ProviderModelsEntry],
    active_plugins: &BTreeSet<String>,
) -> (Vec<String>, usize, usize) {
    let mut settings = router_settings_view(cfg);
    let mut pruned =
        prune_disabled_auto_discovered_routes_for_plugins(&mut settings, cfg, active_plugins);
    pruned += prune_media_only_auto_discovered_routes(&mut settings, entries);
    let mut healed = 0usize;
    let mut added = Vec::new();
    for entry in entries.iter().filter(|e| {
        e.status == ProviderModelFetchStatus::Ok
            && !e.models.is_empty()
            && !(active_plugins.contains(&e.plugin_id)
                && !has_configured_key(cfg, &e.plugin_id, effective_entry_pool(e)))
    }) {
        let enabled_models: Vec<ProviderModelItem> = entry
            .models
            .iter()
            .filter(|m| cfg.is_model_enabled(&entry.plugin_id, &entry.provider_id, &m.id))
            .cloned()
            .map(|mut m| {
                m.enabled = true;
                m
            })
            .collect();
        healed += heal_auto_discovered_route_protocols(
            &mut settings,
            &entry.plugin_id,
            &entry.provider_id,
            &entry.protocols,
            &enabled_models,
        );
        added.extend(merge_discovered_models_into_router_settings(
            &mut settings,
            &entry.plugin_id,
            &entry.provider_id,
            &entry.pool,
            &entry.protocols,
            &enabled_models,
        ));
    }
    if pruned > 0 || !added.is_empty() || healed > 0 {
        cfg.router = zenpie_core::router::RouterConfig::from_legacy_value(&settings);
        cfg.plugin_settings
            .entry(ROUTER_CORE_ID.to_string())
            .or_default()
            .insert("default".to_string(), settings);
    }
    (added, pruned, healed)
}

pub(super) fn sync_routes_for_entries(
    s: &Shared,
    entries: &[ProviderModelsEntry],
    active_plugins: &BTreeSet<String>,
) -> Result<Vec<String>, GatewayError> {
    let mut preview_cfg = s.config();
    let (preview_added, preview_pruned, preview_healed) =
        sync_routes_with_config_detailed(&mut preview_cfg, entries, active_plugins);
    if preview_added.is_empty() && preview_pruned == 0 && preview_healed == 0 {
        return Ok(Vec::new());
    }
    s.mutate_config("router.models_synced", |cfg| {
        let (added, _, _) = sync_routes_with_config_detailed(cfg, entries, active_plugins);
        Ok(added)
    })
}

pub(crate) fn has_configured_key(
    cfg: &zenpie_core::config::GatewayConfig,
    plugin_id: &str,
    pool: &str,
) -> bool {
    cfg.keypools
        .get(plugin_id)
        .and_then(|pools| pools.get(pool))
        .is_some_and(|spec| !spec.keys.is_empty())
}
