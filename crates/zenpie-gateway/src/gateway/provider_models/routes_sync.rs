//! 插件模型目录归一化与 `Slot::Router` 自动发现路由增量同步/自愈。

use std::collections::BTreeSet;

use serde_json::{Map, Value, json};
use zenpie_api::{
    ModelWebSearchCapability, PluginState, ProviderModelFetchStatus, ProviderModelItem,
    ProviderModelLimit, ProviderModelsEntry, ProviderModelsResponse,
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
        let limit = clamp_model_limit(obj.get("limit").and_then(Value::as_object).map(|l| {
            ProviderModelLimit {
                context: l.get("context").and_then(Value::as_u64),
                output: l.get("output").and_then(Value::as_u64),
            }
        }));
        let capabilities = obj.get("capabilities").cloned();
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
                // 通用降级：未安装目录插件且供应商未明确给出档位时，仅按 capabilities.reasoning 推导默认档位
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

pub(super) fn parse_model_web_search_capability(
    raw: Option<&Value>,
) -> Option<ModelWebSearchCapability> {
    let obj = raw?.as_object()?;
    let mut protocols = Vec::new();
    if let Some(arr) = obj.get("protocols").and_then(Value::as_array) {
        for item in arr {
            if let Some(s) = item.as_str() {
                let norm = zenpie_x::protocol::normalize_protocol(s);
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

/// Option A 仅增量路由同步（纯函数）：
/// 仅把尚未存在于 `routes[].name` 且未与 `aliases` 冲突的新模型追加到 `Slot::Router` 插件的 `routes` 数组，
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

fn router_settings_view(cfg: &GatewayConfig, router_plugin_id: Option<&str>) -> Value {
    if !cfg.router.is_empty() {
        return cfg.router.to_legacy_value();
    }
    if let Some(pid) = router_plugin_id.map(str::trim).filter(|s| !s.is_empty()) {
        let legacy = cfg.settings(pid, "default");
        if legacy.is_object() {
            return legacy;
        }
    }
    for modules in cfg.plugin_settings.values() {
        if let Some(val) = modules.get("default")
            && val.get("routes").is_some_and(Value::is_array)
        {
            return val.clone();
        }
    }
    Value::Object(Map::new())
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

/// 计算磁盘路由与模型缓存中应受保护的 provider 插件集合：
/// `active_providers ∪ installed_enabled_providers ∪ cfg.active_plugins` 减去 `extra_removed`。
///
/// 保护处于 `PendingConfirmation` / `Failed` / `Quarantined` / 热更新自动回滚中
/// 以及跨设备同步尚未安装的已启用插件，避免误删用户路由与模型缓存。
pub(crate) fn protected_provider_plugins(
    s: &Shared,
    cfg: &GatewayConfig,
    extra_removed: &BTreeSet<String>,
) -> BTreeSet<String> {
    let mut protected = active_provider_plugins(s);
    for info in s.plugin_infos() {
        if info.enabled && info.slots.iter().any(|sl| sl.slot == "provider") {
            protected.insert(info.id);
        }
    }
    protected.extend(cfg.active_plugins.iter().cloned());
    for removed in extra_removed {
        protected.remove(removed);
    }
    protected
}

/// 首次发现新供应商时最多预选的最新代推荐模型数（其余交由用户在模型页自主勾选，绝不默认全开）。
const INITIAL_RECOMMENDED_CAP: usize = 8;

/// 判断模型 ID 是否带有日期快照后缀（如 `-20250514`、`-2025-04-14`、`-preview-04-17`）。
fn is_dated_snapshot_id(id: &str) -> bool {
    let lower = id.trim().to_ascii_lowercase();
    let bytes = lower.as_bytes();
    // 末尾 `-20YYYYMMDD`（8 位数字）或 `-20YY-MM-DD`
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

fn is_model_recommended(item: &ProviderModelItem) -> bool {
    item.capabilities
        .as_ref()
        .and_then(|c| {
            c.get("recommended")
                .or_else(|| c.get("is_latest"))
                .and_then(Value::as_bool)
        })
        .unwrap_or(false)
}

/// 从新发现的供应商目录中挑选最新代推荐模型作为初始白名单；若无明确推荐标记则返回空集合交由用户自选。
pub(crate) fn select_initial_latest_models(models: &[ProviderModelItem]) -> Vec<String> {
    let mut non_dated: Vec<String> = Vec::new();
    let mut dated: Vec<String> = Vec::new();
    for m in models {
        let id = m.id.trim();
        if id.is_empty() || !is_model_recommended(m) {
            continue;
        }
        if is_dated_snapshot_id(id) {
            if !dated.iter().any(|x| x == id) {
                dated.push(id.to_string());
            }
        } else if !non_dated.iter().any(|x| x == id) {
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

fn has_existing_routes_for_provider(
    cfg: &GatewayConfig,
    router_plugin_id: Option<&str>,
    plugin_id: &str,
    provider_id: &str,
) -> bool {
    router_settings_view(cfg, router_plugin_id)
        .get("routes")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|r| r.get("candidates").and_then(Value::as_array))
        .flatten()
        .any(|c| cand_str(c, "plugin") == plugin_id && cand_str(c, "provider") == provider_id)
}

/// 针对所有首次发现模型列表的新供应商写入 `Allowlist` 策略（无论模型数量多少，绝不默认 `All` 全开）：
/// - 优先预选标记为 `recommended == true`（且非过期日期快照）的最新代模型；
/// - 若无明确推荐模型，则写入空 `Allowlist` 交由用户在模型页自主挑选；
/// - 已有显式 `model_visibility` 规则或已有路由候选项的存量供应商不受影响。
pub(crate) fn apply_initial_catalog_policy(
    cfg: &mut GatewayConfig,
    router_plugin_id: Option<&str>,
    newly_discovered: &[(String, String, Vec<ProviderModelItem>)],
) -> usize {
    let mut updated = 0usize;
    for (plugin_id, provider_id, models) in newly_discovered {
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
        if !active_plugins.is_empty()
            && (!active_plugins.contains(&entry.plugin_id)
                || !has_configured_key(cfg, &entry.plugin_id, effective_entry_pool(entry)))
        {
            return false;
        }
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

/// Remove stale `auto_discovered == true` route candidates/entries whose provider model is now
/// disabled in `GatewayConfig::model_visibility` or whose active provider plugin has no configured
/// keys. Never touches user-created routes!
pub(crate) fn prune_disabled_auto_discovered_routes_for_plugins(
    router_settings: &mut Value,
    cfg: &GatewayConfig,
    active_plugins: &BTreeSet<String>,
) -> usize {
    let Some(routes) = routes_array_mut(router_settings) else {
        return 0;
    };
    let mut removed = 0usize;
    routes.retain_mut(|route| {
        if !route_is_auto_discovered(route) {
            return true;
        }
        let route_name = cand_str(route, "name").to_string();
        let Some(cands) = route.get_mut("candidates").and_then(Value::as_array_mut) else {
            return true;
        };
        cands.retain(|c| {
            if is_peer_candidate(c) {
                return true;
            }
            let plugin = cand_str(c, "plugin");
            let provider = cand_str(c, "provider");
            if plugin.is_empty() || provider.is_empty() {
                return true;
            }
            let pool = match cand_str(c, "pool") {
                "" => provider,
                p => p,
            };
            let model = match cand_str(c, "model") {
                "" => route_name.as_str(),
                m => m,
            };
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
    let mut settings = router_settings_view(cfg, None);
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
        cfg.router = zenpie_core::router::RouterConfig::from_legacy_value(&settings);
    }
    removed
}

/// 清理指向已卸载或已停用 provider 插件的路由候选项：
/// 保留 `protected_plugins`（活跃或已启用插件）与 `peer` 候选，删除候选清空的路由与指向该路由的冗余别名，
/// 并在 `default_route` 失效时自动清空，避免卸载供应商后继续暴露或 502 失败。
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

/// 针对 `GatewayConfig::router` 执行失活/已卸载 provider 插件路由清理并返回清理条目数。
pub(crate) fn prune_inactive_plugin_routes(
    cfg: &mut GatewayConfig,
    router_plugin_id: Option<&str>,
    protected_plugins: &BTreeSet<String>,
    explicitly_removed: &BTreeSet<String>,
    prune_unlisted_plugins: bool,
) -> usize {
    let mut settings = router_settings_view(cfg, router_plugin_id);
    let removed = prune_inactive_plugin_routes_in_settings(
        &mut settings,
        protected_plugins,
        explicitly_removed,
        prune_unlisted_plugins,
        true,
    );
    if removed > 0 {
        cfg.router = zenpie_core::router::RouterConfig::from_legacy_value(&settings);
    }
    removed
}

#[cfg(test)]
pub(super) fn sync_routes_with_config(
    cfg: &mut GatewayConfig,
    entries: &[ProviderModelsEntry],
) -> (Vec<String>, usize) {
    sync_routes_with_router_for_plugins(cfg, None, entries, &BTreeSet::new())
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
    let Some(routes) = routes_array_mut(router_settings) else {
        return 0;
    };
    let mut updated = 0usize;
    for route in routes.iter_mut() {
        if !route_is_auto_discovered(route) {
            continue;
        }
        let route_name = cand_str(route, "name").to_string();
        let Some(cands) = route.get_mut("candidates").and_then(Value::as_array_mut) else {
            continue;
        };
        for cand in cands.iter_mut() {
            if is_peer_candidate(cand) {
                continue;
            }
            let cand_plugin = cand_str(cand, "plugin");
            let cand_provider = cand_str(cand, "provider");
            if cand_provider != provider_id || (!cand_plugin.is_empty() && cand_plugin != plugin_id)
            {
                continue;
            }
            let cand_model = match cand_str(cand, "model") {
                "" => route_name.as_str(),
                m => m,
            };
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
    let Some(routes) = routes_array_mut(router_settings) else {
        return 0;
    };
    let mut removed = 0usize;
    routes.retain_mut(|route| {
        if !route_is_auto_discovered(route) {
            return true;
        }
        let route_name = cand_str(route, "name").to_string();
        let Some(cands) = route.get_mut("candidates").and_then(Value::as_array_mut) else {
            return true;
        };
        let before = cands.len();
        cands.retain(|c| {
            let plugin = cand_str(c, "plugin");
            let provider = cand_str(c, "provider");
            let model = match cand_str(c, "model") {
                "" => route_name.as_str(),
                m => m,
            };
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

fn prioritize_preferred_protocol(protocols: &mut [String], preferred: Option<&str>) {
    let Some(pref) = preferred else {
        return;
    };
    if let Some(pos) = protocols
        .iter()
        .position(|p| crate::gateway::protocol::same_protocol(p, pref))
        && pos > 0
    {
        protocols[..=pos].rotate_right(1);
    }
}

pub(super) fn sync_routes_with_router_id(
    cfg: &mut GatewayConfig,
    router_plugin_id: Option<&str>,
    entries: &[ProviderModelsEntry],
    active_plugins: Option<&BTreeSet<String>>,
) -> (Vec<String>, usize, usize) {
    let mut settings = router_settings_view(cfg, router_plugin_id);
    let empty_set = BTreeSet::new();
    let active_ref = active_plugins.unwrap_or(&empty_set);
    let mut pruned =
        prune_disabled_auto_discovered_routes_for_plugins(&mut settings, cfg, active_ref);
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
    pruned += prune_media_only_auto_discovered_routes(&mut settings, entries);
    let mut healed = 0usize;
    let mut added = Vec::new();
    for entry in entries.iter().filter(|e| {
        e.status == ProviderModelFetchStatus::Ok
            && !e.models.is_empty()
            && active_plugins.is_none_or(|active| {
                active.is_empty()
                    || (active.contains(&e.plugin_id)
                        && has_configured_key(cfg, &e.plugin_id, effective_entry_pool(e)))
            })
    }) {
        let preferred = cfg.provider_preferred_protocol(&entry.plugin_id, &entry.provider_id);
        let mut default_protocols = entry.protocols.clone();
        prioritize_preferred_protocol(&mut default_protocols, preferred.as_deref());
        let enabled_models: Vec<ProviderModelItem> = entry
            .models
            .iter()
            .filter(|m| cfg.is_model_enabled(&entry.plugin_id, &entry.provider_id, &m.id))
            .cloned()
            .map(|mut m| {
                m.enabled = true;
                prioritize_preferred_protocol(&mut m.protocols, preferred.as_deref());
                m
            })
            .collect();
        healed += heal_auto_discovered_route_protocols(
            &mut settings,
            &entry.plugin_id,
            &entry.provider_id,
            &default_protocols,
            &enabled_models,
        );
        added.extend(merge_discovered_models_into_router_settings(
            &mut settings,
            &entry.plugin_id,
            &entry.provider_id,
            &entry.pool,
            &default_protocols,
            &enabled_models,
        ));
    }
    if pruned > 0 || !added.is_empty() || healed > 0 {
        cfg.router = zenpie_core::router::RouterConfig::from_legacy_value(&settings);
    }
    (added, pruned, healed)
}

/// 基于当前本地模型目录缓存重新同步自动发现路由（例如更新 `provider_protocols` 偏好后立即生效）。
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
