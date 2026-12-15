//! Gateway / provider model catalog merging, `AgentModelDetail` metadata enrichment,
//! and nearest-tier reasoning effort reconciliation.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;
use zenpie_api::{
    InferenceModelItem, ModelPolicyDto, PoolStatus, ProviderModelFetchStatus, ProviderModelItem,
    ProviderModelsEntry, ProviderModelsResponse,
};

use super::protocols::{
    collect_known_pure_passthrough_ids, extract_json_protocols,
    is_inference_model_pure_passthrough, is_provider_entry_configured,
    is_pure_passthrough_protocols, provider_item_is_pure_passthrough,
};
use super::{AgentModelDetail, AgentSyncPolicy};

fn capabilities_supports_images(capabilities: &Option<Value>) -> Option<bool> {
    let caps = capabilities.as_ref()?.as_object()?;
    if let Some(img) = caps
        .get("input")
        .and_then(|i| i.get("image"))
        .and_then(Value::as_bool)
    {
        return Some(img);
    }
    if let Some(vision) = caps.get("vision").and_then(Value::as_bool) {
        return Some(vision);
    }
    if let Some(arr) = caps
        .get("modalities")
        .and_then(|m| m.get("input"))
        .and_then(Value::as_array)
    {
        return Some(arr.iter().any(|v| {
            v.as_str()
                .is_some_and(|s| s.trim().eq_ignore_ascii_case("image"))
        }));
    }
    None
}

/// 合并运行中网关 `/v1/models` 列表与活跃路由设置，输出去重且确定有序的 `gateway.models`。
///
/// - 若 `router_settings` 声明了 `default_route`，仅当其仍存在于活跃模型列表（或离线回退列表）时将其置顶
///   （绝不把已被停用的 `default_route` 重新塞回 `gateway.models`）；
/// - 自动剔除指向已有本地路由组名的冗余短别名（如 `aliases.default -> MiniMax-M4`、`aliases.minimax -> MiniMax-M4`），
///   避免把网关侧兼容别名当作假模型污染 Agent 模型选择器；指向远端联邦节点（`<peer_id>/<model>`）或独立目标的别名仍原样保留；
/// - 当 `/v1/models` 为空时，自动回退读取 `routes[].name`、非冗余 `aliases` 键与 `models[]`。
pub fn merge_gateway_models(
    live_models: &[String],
    router_settings: Option<&Value>,
) -> Vec<String> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    let mut push = |m: &str| {
        let trimmed = m.trim();
        if !trimmed.is_empty() && seen.insert(trimmed.to_string()) {
            out.push(trimmed.to_string());
        }
    };

    let passthrough_ids = collect_known_pure_passthrough_ids(router_settings, None);

    let default_route = router_settings
        .and_then(|s| s.get("default_route"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty() && !passthrough_ids.contains(*s));

    let mut route_names = BTreeSet::new();
    let mut redundant_aliases = BTreeSet::new();
    let mut fallback = Vec::new();
    if let Some(settings) = router_settings {
        for route in settings
            .get("routes")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            if let Some(name) = route
                .get("name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                route_names.insert(name.to_string());
                if !passthrough_ids.contains(name) {
                    fallback.push(name.to_string());
                }
            }
        }
        if let Some(aliases) = settings.get("aliases").and_then(Value::as_object) {
            let mut alias_pairs: Vec<(&str, Option<&str>)> = aliases
                .iter()
                .filter_map(|(k, v)| {
                    let key = k.trim();
                    (!key.is_empty()).then_some((key, v.as_str().map(str::trim)))
                })
                .collect();
            alias_pairs.sort_unstable_by_key(|(k, _)| *k);
            for (alias, target) in alias_pairs {
                if passthrough_ids.contains(alias)
                    || target.is_some_and(|t| passthrough_ids.contains(t))
                {
                    redundant_aliases.insert(alias.to_string());
                    continue;
                }
                let points_to_existing_route = target.is_some_and(|t| route_names.contains(t));
                if points_to_existing_route && default_route != Some(alias) {
                    redundant_aliases.insert(alias.to_string());
                    continue;
                }
                fallback.push(alias.to_string());
            }
        }
        for model in settings
            .get("models")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            if let Some(id) = model
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty() && !passthrough_ids.contains(*s))
            {
                fallback.push(id.to_string());
            }
        }
    }

    if let Some(def) = default_route
        && ((live_models.is_empty() && (fallback.is_empty() || fallback.iter().any(|m| m == def)))
            || live_models
                .iter()
                .any(|m| m.trim() == def && !passthrough_ids.contains(m.trim())))
    {
        push(def);
    }

    if !live_models.is_empty() {
        for m in live_models {
            let trimmed = m.trim();
            if redundant_aliases.contains(trimmed) || passthrough_ids.contains(trimmed) {
                continue;
            }
            push(trimmed);
        }
    } else {
        for m in &fallback {
            if !passthrough_ids.contains(m.as_str()) {
                push(m);
            }
        }
    }

    out
}

/// 无活跃路由插件时的回退目录：仅输出已配置供应商下已启用的 `{provider_id}/{model_id}` 直连名称，
/// 严格排除纯透传与纯媒体模型，与网关 `/v1/models` 无路由时的真实返回保持一致。
fn direct_provider_models(
    provider_models: &ProviderModelsResponse,
    keypools: Option<&[PoolStatus]>,
) -> Vec<String> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for entry in &provider_models.providers {
        if !is_provider_entry_configured(entry, keypools) {
            continue;
        }
        for item in &entry.models {
            if !item.enabled
                || item.id.trim().is_empty()
                || item.is_media_only_model()
                || provider_item_is_pure_passthrough(entry, item)
            {
                continue;
            }
            let qualified = format!("{}/{}", entry.provider_id, item.id.trim());
            if seen.insert(qualified.clone()) {
                out.push(qualified);
            }
        }
    }
    out
}

/// 合并实时 `/v1/models` 结果（区分明确成功返回空列表 vs 网络/未鉴权回退）与过滤后的路由/供应商目录。
#[cfg(test)]
pub(super) fn merge_live_or_fallback_models(
    live_models: Option<&[String]>,
    router_settings: Option<&Value>,
    provider_models: Option<&ProviderModelsResponse>,
) -> Vec<String> {
    merge_live_or_fallback_models_with_plugins(
        live_models,
        router_settings,
        provider_models,
        None,
        None,
    )
}

/// 同 [`merge_live_or_fallback_models`]，额外结合活跃 `provider` 插件集合与实时 `keypools`
/// 拦截已卸载/已停用/未配置供应商遗留的陈旧路由（同时保留联邦 `peer` 与正常活跃路线）。
pub(super) fn merge_live_or_fallback_models_with_plugins(
    live_models: Option<&[String]>,
    router_settings: Option<&Value>,
    provider_models: Option<&ProviderModelsResponse>,
    keypools: Option<&[PoolStatus]>,
    active_provider_plugins: Option<&BTreeSet<String>>,
) -> Vec<String> {
    let inactive_routes = router_settings
        .map(|router| {
            collect_inactive_route_ids(router, provider_models, keypools, active_provider_plugins)
        })
        .unwrap_or_default();
    if let Some(live) = live_models {
        let passthrough_ids = collect_known_pure_passthrough_ids(router_settings, provider_models);
        let filtered_live: Vec<String> = live
            .iter()
            .filter(|id| {
                let trimmed = id.trim();
                !passthrough_ids.contains(trimmed) && !inactive_routes.contains(trimmed)
            })
            .cloned()
            .collect();
        if filtered_live.is_empty() {
            return Vec::new();
        }
        return merge_gateway_models(&filtered_live, router_settings);
    }
    if let Some(pm) = provider_models {
        if let Some(router) = router_settings {
            let (_, filtered) =
                available_agent_models_with_context(router, pm, keypools, active_provider_plugins);
            return filtered;
        }
        return direct_provider_models(pm, keypools);
    }
    let fallback = merge_gateway_models(&[], router_settings);
    if inactive_routes.is_empty() {
        fallback
    } else {
        fallback
            .into_iter()
            .filter(|id| !inactive_routes.contains(id.trim()))
            .collect()
    }
}

/// 应用单个 Agent 指定的默认模型：若已配置非空 `default_model`，将其置顶到模型列表第 0 项
/// （如原列表不存在则前置追加），使所有 Agent 插件（OpenCode / Claude / Codex / Pi / Dsh / Zed）
/// 自动将该模型写入各自的默认模型字段，且不影响网关全局 `default_route`。
pub fn apply_agent_default_model(
    mut models: Vec<String>,
    default_model: Option<&str>,
) -> Vec<String> {
    let Some(preferred) = default_model.map(str::trim).filter(|s| !s.is_empty()) else {
        return models;
    };
    if let Some(pos) = models.iter().position(|m| m == preferred) {
        if pos > 0 {
            let item = models.remove(pos);
            models.insert(0, item);
        }
    } else {
        models.insert(0, preferred.to_string());
    }
    models
}

/// 聚合可供桌面端「Agent 接入」选择的 ZenPie 模型列表，返回 `(网关默认模型, 去重有序候选模型列表)`。
///
/// 排序优先级：`router-core` 的 `default_route` > 活跃 `routes[].name` > 非冗余别名（如对等联邦节点别名）
/// > 已配置供应商目录中已启用的模型；严格剔除已停用模型、未配置供应商对应的陈旧路由以及指向本机既有路由的冗余别名。
pub fn available_agent_models(
    router_settings: &Value,
    provider_models: &ProviderModelsResponse,
) -> (Option<String>, Vec<String>) {
    available_agent_models_with_keypools(router_settings, provider_models, None)
}

/// 与 [`available_agent_models`] 相同，支持附加实时 `keypools` 快照进一步拦截未配置凭据的供应商。
pub(crate) fn available_agent_models_with_keypools(
    router_settings: &Value,
    provider_models: &ProviderModelsResponse,
    keypools: Option<&[PoolStatus]>,
) -> (Option<String>, Vec<String>) {
    available_agent_models_with_context(router_settings, provider_models, keypools, None)
}

/// 识别 `router_settings` 中所有候选均指向已卸载/已停用/未配置供应商插件（或纯透传/停用模型）的失活路由及别名。
pub(super) fn collect_inactive_route_ids(
    router_settings: &Value,
    provider_models: Option<&ProviderModelsResponse>,
    keypools: Option<&[PoolStatus]>,
    active_provider_plugins: Option<&BTreeSet<String>>,
) -> BTreeSet<String> {
    if provider_models.is_none() && keypools.is_none() && active_provider_plugins.is_none() {
        return BTreeSet::new();
    }
    let empty_pm = ProviderModelsResponse::default();
    let pm = provider_models.unwrap_or(&empty_pm);
    let (_, _, inactive) =
        evaluate_router_models(router_settings, pm, keypools, active_provider_plugins);
    inactive
}

pub(crate) fn available_agent_models_with_context(
    router_settings: &Value,
    provider_models: &ProviderModelsResponse,
    keypools: Option<&[PoolStatus]>,
    active_provider_plugins: Option<&BTreeSet<String>>,
) -> (Option<String>, Vec<String>) {
    let (default_route, models, _) = evaluate_router_models(
        router_settings,
        provider_models,
        keypools,
        active_provider_plugins,
    );
    (default_route, models)
}

fn evaluate_router_models(
    router_settings: &Value,
    provider_models: &ProviderModelsResponse,
    keypools: Option<&[PoolStatus]>,
    active_provider_plugins: Option<&BTreeSet<String>>,
) -> (Option<String>, Vec<String>, BTreeSet<String>) {
    let raw_default = router_settings
        .get("default_route")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);

    let has_catalog = !provider_models.providers.is_empty();
    let mut entries_by_pair: BTreeMap<(&str, &str), &ProviderModelsEntry> = BTreeMap::new();
    let mut entries_by_provider: BTreeMap<&str, Vec<&ProviderModelsEntry>> = BTreeMap::new();
    let mut known_model_enabled: BTreeMap<&str, bool> = BTreeMap::new();

    for entry in &provider_models.providers {
        if active_provider_plugins.is_some_and(|active| !active.contains(&entry.plugin_id)) {
            continue;
        }
        entries_by_pair.insert(
            (entry.plugin_id.as_str(), entry.provider_id.as_str()),
            entry,
        );
        entries_by_provider
            .entry(entry.provider_id.as_str())
            .or_default()
            .push(entry);
        let configured = is_provider_entry_configured(entry, keypools);
        for item in &entry.models {
            let id = item.id.trim();
            if id.is_empty() {
                continue;
            }
            let active =
                configured && item.enabled && !provider_item_is_pure_passthrough(entry, item);
            let slot = known_model_enabled.entry(id).or_insert(false);
            if active {
                *slot = true;
            }
        }
    }

    let provider_prefixed_model_active = |target: &str| -> Option<bool> {
        let (prefix, rest) = target.split_once('/')?;
        let entries = entries_by_provider.get(prefix)?;
        Some(entries.iter().any(|entry| {
            is_provider_entry_configured(entry, keypools)
                && entry.models.iter().any(|m| {
                    m.id.trim() == rest && m.enabled && !provider_item_is_pure_passthrough(entry, m)
                })
        }))
    };

    let candidate_is_active = |cand: &Value, route_name: &str, auto_discovered: bool| -> bool {
        let explicit_protos = extract_json_protocols(cand);
        if is_pure_passthrough_protocols(&explicit_protos) {
            return false;
        }
        let is_peer = cand.get("target").and_then(Value::as_str) == Some("peer")
            || cand.get("plugin").and_then(Value::as_str) == Some("peer");
        if is_peer {
            return true;
        }
        let plugin = cand
            .get("plugin")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim();
        let provider = cand
            .get("provider")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim();
        if provider.is_empty() {
            return false;
        }
        if !plugin.is_empty()
            && active_provider_plugins.is_some_and(|active| !active.contains(plugin))
        {
            return false;
        }
        let up_model = cand
            .get("model")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(route_name);

        let matched_entry: Option<&ProviderModelsEntry> = if !plugin.is_empty() {
            entries_by_pair.get(&(plugin, provider)).copied()
        } else {
            entries_by_provider
                .get(provider)
                .and_then(|list| list.first().copied())
        };

        if let Some(entry) = matched_entry {
            if !is_provider_entry_configured(entry, keypools) {
                return false;
            }
            if let Some(item) = entry.models.iter().find(|m| m.id.trim() == up_model) {
                if !item.enabled {
                    return false;
                }
                if explicit_protos.is_empty() && provider_item_is_pure_passthrough(entry, item) {
                    return false;
                }
                return true;
            }
            if entry.selection_mode.eq_ignore_ascii_case("allowlist") {
                return false;
            }
            if auto_discovered
                && entry.status == ProviderModelFetchStatus::Ok
                && !entry.models.is_empty()
            {
                return false;
            }
            if explicit_protos.is_empty() && is_pure_passthrough_protocols(&entry.protocols) {
                return false;
            }
            return true;
        }

        if has_catalog {
            return false;
        }
        if let Some(pools) = keypools
            && !plugin.is_empty()
        {
            let pool = cand
                .get("pool")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(provider);
            return pools.iter().any(|kp| {
                kp.plugin == plugin
                    && (kp.pool == pool || kp.pool == provider)
                    && !kp.keys.is_empty()
            });
        }
        !(auto_discovered && !plugin.is_empty())
    };

    let mut all_route_names = BTreeSet::new();
    let mut active_route_names = BTreeSet::new();
    let mut inactive_route_names = BTreeSet::new();
    let mut active_routes = Vec::new();
    let mut redundant_aliases = BTreeSet::new();
    let mut active_aliases = Vec::new();

    if let Some(obj) = router_settings.as_object() {
        for route in obj
            .get("routes")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let Some(name) = route.get("name").and_then(Value::as_str).map(str::trim) else {
                continue;
            };
            if name.is_empty() {
                continue;
            }
            all_route_names.insert(name.to_string());
            let auto_discovered = route
                .get("auto_discovered")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let is_active = match route.get("candidates").and_then(Value::as_array) {
                Some(cands) if !cands.is_empty() => cands
                    .iter()
                    .any(|c| candidate_is_active(c, name, auto_discovered)),
                _ => {
                    let route_protos = extract_json_protocols(route);
                    !is_pure_passthrough_protocols(&route_protos)
                        && known_model_enabled.get(name).copied().unwrap_or(true)
                }
            };
            if is_active {
                active_route_names.insert(name.to_string());
                active_routes.push(name.to_string());
            } else {
                inactive_route_names.insert(name.to_string());
            }
        }
        if let Some(aliases) = obj.get("aliases").and_then(Value::as_object) {
            let mut pairs: Vec<(&str, Option<&str>)> = aliases
                .iter()
                .filter_map(|(k, v)| {
                    let alias = k.trim();
                    (!alias.is_empty()).then_some((alias, v.as_str().map(str::trim)))
                })
                .collect();
            pairs.sort_unstable_by_key(|(k, _)| *k);
            for (alias, target) in pairs {
                let target_is_local_route = target.is_some_and(|t| all_route_names.contains(t));
                if target_is_local_route {
                    if target.is_some_and(|t| inactive_route_names.contains(t)) {
                        inactive_route_names.insert(alias.to_string());
                    }
                    redundant_aliases.insert(alias.to_string());
                    continue;
                }
                let target_disabled = target.is_some_and(|t| {
                    if let Some(&enabled) = known_model_enabled.get(t) {
                        return !enabled;
                    }
                    provider_prefixed_model_active(t).is_some_and(|active| !active)
                });
                if target_disabled {
                    inactive_route_names.insert(alias.to_string());
                    redundant_aliases.insert(alias.to_string());
                    continue;
                }
                active_aliases.push(alias.to_string());
            }
        }
    }

    let default_is_active = |def: &str| -> bool {
        if all_route_names.contains(def) {
            return active_route_names.contains(def);
        }
        if let Some(&enabled) = known_model_enabled.get(def) {
            return enabled;
        }
        if let Some(active) = provider_prefixed_model_active(def) {
            return active;
        }
        !has_catalog || active_aliases.iter().any(|a| a == def)
    };

    let gateway_default = raw_default.filter(|def| default_is_active(def));

    let mut seen = BTreeSet::new();
    let mut models = Vec::new();
    let mut push = |raw: &str| {
        let trimmed = raw.trim();
        if !trimmed.is_empty() && seen.insert(trimmed.to_string()) {
            models.push(trimmed.to_string());
        }
    };

    if let Some(def) = gateway_default.as_deref() {
        push(def);
    }
    for name in &active_routes {
        push(name);
    }
    for alias in &active_aliases {
        push(alias);
    }

    for entry in &provider_models.providers {
        if active_provider_plugins.is_some_and(|active| !active.contains(&entry.plugin_id))
            || !is_provider_entry_configured(entry, keypools)
        {
            continue;
        }
        for item in &entry.models {
            if !item.enabled || provider_item_is_pure_passthrough(entry, item) {
                continue;
            }
            let id = item.id.trim();
            if !id.is_empty() && !redundant_aliases.contains(id) {
                push(id);
            }
        }
    }

    (gateway_default, models, inactive_route_names)
}

fn format_model_display_name(
    model_id: &str,
    provider_id: Option<&str>,
    provider_label: Option<&str>,
    item: Option<&ProviderModelItem>,
) -> Option<String> {
    let label = provider_label.map(str::trim).filter(|s| !s.is_empty())?;
    let base = provider_id.map_or(model_id, |pid| {
        crate::model_names::bare_id(model_id, pid.trim())
    });
    let title = crate::model_names::agent_title(base, item, label);
    Some(format!("{title} ({label})"))
}

fn min_positive(a: Option<u64>, b: Option<u64>) -> Option<u64> {
    match (a.filter(|&v| v > 0), b.filter(|&v| v > 0)) {
        (Some(x), Some(y)) => Some(x.min(y)),
        (Some(x), None) => Some(x),
        (None, Some(y)) => Some(y),
        (None, None) => None,
    }
}

/// Apply universal `min(cap, real_limit)` clamping to a model's context window and max output
/// tokens for an optional `agent_id`.
///
/// Rules (all providers, all models):
/// - `effective_context = min(native_context, policy_cap)`: never inflates a smaller model and
///   never fabricates a context limit when `native_context` is `None`.
/// - `effective_output = min(native_output, effective_context, policy_cap)`: never inflates a
///   smaller real max-output limit and guarantees `max_output_tokens <= context_window` and
///   `max_output_tokens <= policy_cap`.
pub fn cap_model_limits(
    model_policy: Option<&ModelPolicyDto>,
    agent_id: Option<&str>,
    native_ctx: Option<u64>,
    native_out: Option<u64>,
) -> (Option<u64>, Option<u64>) {
    let policy_cap = model_policy.and_then(|p| p.effective_context_cap(agent_id));
    let native_ctx = native_ctx.filter(|&v| v > 0);
    let native_out = native_out.filter(|&v| v > 0);
    let effective_ctx = match (native_ctx, policy_cap) {
        (Some(n), Some(c)) => Some(n.min(c)),
        (Some(n), None) => Some(n),
        (None, _) => None,
    };
    let output_bound = min_positive(effective_ctx, policy_cap);
    let effective_out = match (native_out, output_bound) {
        (Some(out), Some(bound)) => Some(out.min(bound)),
        (Some(out), None) => Some(out),
        (None, _) => None,
    };
    (effective_ctx, effective_out)
}

/// 为有序 `models` 列表组装富元数据 `gateway.model_details`（供应商展示名、裁剪后上下文上限、输出上限、思考强度）。
///
/// 优先使用运行中网关 `/v1/models` 返回的富条目，结合 `router_settings` 与 `provider_models` 交叉校验，
/// 并在全部路径上统一按 [`cap_model_limits`] 遵循“谁小为准”（绝不放大更小的真实模型上限，且保证输出上限不超过上下文或策略上限）。
pub fn build_agent_model_details(
    models: &[String],
    live_items: &[InferenceModelItem],
    provider_models: Option<&ProviderModelsResponse>,
    router_settings: Option<&Value>,
    model_policy: Option<&ModelPolicyDto>,
    agent_id: Option<&str>,
) -> Vec<AgentModelDetail> {
    let passthrough_ids = collect_known_pure_passthrough_ids(router_settings, provider_models);
    let inactive_routes = router_settings
        .map(|router| collect_inactive_route_ids(router, provider_models, None, None))
        .unwrap_or_default();
    let has_catalog = provider_models.is_some_and(|pm| !pm.providers.is_empty());
    let live_by_id: BTreeMap<&str, &InferenceModelItem> = live_items
        .iter()
        .map(|item| (item.id.as_str(), item))
        .collect();

    let mut provider_labels: BTreeMap<&str, String> = BTreeMap::new();
    let mut pm_by_provider_model: BTreeMap<(&str, &str), (&str, &str, &ProviderModelItem)> =
        BTreeMap::new();
    let mut pm_by_bare: BTreeMap<&str, Vec<(&str, &str, &ProviderModelItem)>> = BTreeMap::new();
    if let Some(pm) = provider_models {
        for entry in &pm.providers {
            if entry.status == ProviderModelFetchStatus::Unconfigured {
                continue;
            }
            let lbl = if entry.label.trim().is_empty() {
                entry.provider_id.clone()
            } else {
                entry.label.clone()
            };
            provider_labels
                .entry(entry.provider_id.as_str())
                .or_insert_with(|| lbl.clone());
            for item in &entry.models {
                if !item.enabled || provider_item_is_pure_passthrough(entry, item) {
                    continue;
                }
                pm_by_provider_model.insert(
                    (entry.provider_id.as_str(), item.id.as_str()),
                    (entry.provider_id.as_str(), entry.label.as_str(), item),
                );
                pm_by_bare.entry(item.id.as_str()).or_default().push((
                    entry.provider_id.as_str(),
                    entry.label.as_str(),
                    item,
                ));
            }
        }
    }

    let mut route_candidates: BTreeMap<String, Vec<(String, String)>> = BTreeMap::new();
    if let Some(routes) = router_settings
        .and_then(|s| s.get("routes"))
        .and_then(Value::as_array)
    {
        for r in routes {
            let Some(name) = r.get("name").and_then(Value::as_str).map(str::trim) else {
                continue;
            };
            if name.is_empty() {
                continue;
            }
            let cands: Vec<(String, String)> = r
                .get("candidates")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|c| {
                    let prov = c.get("provider").and_then(Value::as_str)?.trim();
                    if prov.is_empty() || (has_catalog && !provider_labels.contains_key(prov)) {
                        return None;
                    }
                    let up = c
                        .get("model")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .unwrap_or(name);
                    Some((prov.to_string(), up.to_string()))
                })
                .collect();
            if !cands.is_empty() {
                route_candidates.insert(name.to_string(), cands);
            }
        }
    }

    let apply_limits =
        |native_ctx: Option<u64>, native_out: Option<u64>| -> (Option<u64>, Option<u64>) {
            cap_model_limits(model_policy, agent_id, native_ctx, native_out)
        };

    let detail_from_catalog_item = |model_id: &str,
                                    prov_id: &str,
                                    lbl_raw: &str,
                                    item: &ProviderModelItem|
     -> AgentModelDetail {
        let lbl = if lbl_raw.trim().is_empty() {
            prov_id.to_string()
        } else {
            lbl_raw.to_string()
        };
        let display_name =
            format_model_display_name(model_id, Some(prov_id), Some(&lbl), Some(item));
        let (max_tokens, max_output_tokens) = apply_limits(
            item.limit.as_ref().and_then(|l| l.context),
            item.limit.as_ref().and_then(|l| l.output),
        );
        AgentModelDetail {
            id: model_id.to_string(),
            display_name,
            provider: Some(prov_id.to_string()),
            provider_label: Some(lbl),
            max_tokens,
            max_output_tokens,
            reasoning_efforts: zenpie_api::normalize_effort_list(&item.reasoning_efforts),
            supports_images: capabilities_supports_images(&item.capabilities),
        }
    };

    let mut details: Vec<_> = models
        .iter()
        .filter(|raw| {
            let id = raw.trim();
            if id.is_empty() || inactive_routes.contains(id) {
                return false;
            }
            if let Some(live) = live_by_id.get(id) {
                return !is_inference_model_pure_passthrough(live, &passthrough_ids);
            }
            !passthrough_ids.contains(id)
        })
        .map(|id| {
            let id = id.trim();
            if let Some(live) = live_by_id.get(id) {
                let (provider, provider_label) = if !live.providers.is_empty() {
                    let first_prov = live.providers[0].provider.clone();
                    let labels: Vec<String> = live
                        .providers
                        .iter()
                        .map(|p| {
                            if !p.label.trim().is_empty() {
                                p.label.clone()
                            } else {
                                p.provider.clone()
                            }
                        })
                        .collect();
                    (Some(first_prov), Some(labels.join(" → ")))
                } else if let Some(peer) = live.owned_by.strip_prefix("peer:") {
                    (Some(live.owned_by.clone()), Some(format!("Peer: {peer}")))
                } else if !live.owned_by.is_empty() && live.owned_by != "zenpie" {
                    (Some(live.owned_by.clone()), Some(live.owned_by.clone()))
                } else {
                    (None, None)
                };
                let mut native_ctx = live.limit.as_ref().and_then(|l| l.context);
                let mut max_output = live.limit.as_ref().and_then(|l| l.output);
                let mut catalog_items: Vec<&ProviderModelItem> = Vec::new();
                for p in &live.providers {
                    let up_id = id.strip_prefix(&format!("{}/", p.provider)).unwrap_or(id);
                    if let Some((_, _, item)) = pm_by_provider_model
                        .get(&(p.provider.as_str(), up_id))
                        .or_else(|| pm_by_provider_model.get(&(p.provider.as_str(), id)))
                    {
                        catalog_items.push(*item);
                    }
                }
                if catalog_items.is_empty() {
                    if let Some((prefix, rest)) = id.split_once('/')
                        && let Some((_, _, item)) = pm_by_provider_model.get(&(prefix, rest))
                    {
                        catalog_items.push(*item);
                    } else if let Some(matches) = pm_by_bare.get(id) {
                        for (_, _, item) in matches {
                            catalog_items.push(*item);
                        }
                    }
                }
                if let Some(primary) = catalog_items.first() {
                    native_ctx =
                        min_positive(native_ctx, primary.limit.as_ref().and_then(|l| l.context));
                    max_output =
                        min_positive(max_output, primary.limit.as_ref().and_then(|l| l.output));
                }
                let (max_tokens, max_output_tokens) = apply_limits(native_ctx, max_output);
                let mut reasoning_efforts =
                    zenpie_api::normalize_effort_list(&live.reasoning_efforts);
                if reasoning_efforts.is_empty() {
                    let mut fallback_efforts = Vec::new();
                    for item in &catalog_items {
                        fallback_efforts.extend(item.reasoning_efforts.iter().cloned());
                    }
                    reasoning_efforts = zenpie_api::normalize_effort_list(&fallback_efforts);
                }
                let named_item = provider.as_deref().and_then(|pid| {
                    let bare = crate::model_names::bare_id(id, pid);
                    pm_by_provider_model.get(&(pid, bare)).map(|(_, _, m)| *m)
                });
                let display_name = format_model_display_name(
                    id,
                    provider.as_deref(),
                    provider_label.as_deref(),
                    named_item,
                );
                let supports_images = catalog_items
                    .iter()
                    .find_map(|item| capabilities_supports_images(&item.capabilities));
                return AgentModelDetail {
                    id: id.to_string(),
                    display_name,
                    provider,
                    provider_label,
                    max_tokens,
                    max_output_tokens,
                    reasoning_efforts,
                    supports_images,
                };
            }

            // Fallback: inspect provider-qualified `{provider_id}/{model_id}` in provider_models
            if let Some((prefix, rest)) = id.split_once('/')
                && let Some((prov_id, lbl_raw, item)) = pm_by_provider_model.get(&(prefix, rest))
            {
                return detail_from_catalog_item(id, prov_id, lbl_raw, item);
            }

            // Fallback: router_settings candidates -> provider_models lookup
            if let Some(cands) = route_candidates.get(id) {
                let first_prov = cands[0].0.clone();
                let mut labels = Vec::new();
                let mut native_ctx = None;
                let mut max_output = None;
                let mut efforts = Vec::new();
                let mut supports_images: Option<bool> = None;
                for (prov, up_model) in cands {
                    let lbl = provider_labels
                        .get(prov.as_str())
                        .cloned()
                        .unwrap_or_else(|| prov.clone());
                    if !labels.contains(&lbl) {
                        labels.push(lbl);
                    }
                    if let Some((_, _, item)) =
                        pm_by_provider_model.get(&(prov.as_str(), up_model.as_str()))
                    {
                        if native_ctx.is_none() {
                            native_ctx = item.limit.as_ref().and_then(|l| l.context);
                        }
                        if max_output.is_none() {
                            max_output = item.limit.as_ref().and_then(|l| l.output);
                        }
                        for e in &item.reasoning_efforts {
                            if !efforts.contains(e) {
                                efforts.push(e.clone());
                            }
                        }
                        match capabilities_supports_images(&item.capabilities) {
                            Some(true) => supports_images = Some(true),
                            Some(false) if supports_images.is_none() => {
                                supports_images = Some(false);
                            }
                            _ => {}
                        }
                    }
                }
                let combined_label = labels.join(" → ");
                let named_item = pm_by_provider_model
                    .get(&(first_prov.as_str(), cands[0].1.as_str()))
                    .map(|(_, _, m)| *m);
                let display_name = format_model_display_name(
                    id,
                    Some(&first_prov),
                    Some(&combined_label),
                    named_item,
                );
                let (max_tokens, max_output_tokens) = apply_limits(native_ctx, max_output);
                return AgentModelDetail {
                    id: id.to_string(),
                    display_name,
                    provider: Some(first_prov),
                    provider_label: Some(combined_label),
                    max_tokens,
                    max_output_tokens,
                    reasoning_efforts: zenpie_api::normalize_effort_list(&efforts),
                    supports_images,
                };
            }

            // Fallback: bare model ID in provider_models
            if let Some(matches) = pm_by_bare.get(id)
                && let Some((prov_id, lbl_raw, item)) = matches.first()
            {
                return detail_from_catalog_item(id, prov_id, lbl_raw, item);
            }

            AgentModelDetail {
                id: id.to_string(),
                ..AgentModelDetail::default()
            }
        })
        .collect();

    // 同一来源可能同时提供点号与连字符两种 ID。重名时保留完整 ID，便于在工具中区分。
    let mut names = BTreeMap::new();
    for detail in &details {
        if let Some(name) = &detail.display_name {
            *names.entry(name.clone()).or_insert(0) += 1;
        }
    }
    for detail in &mut details {
        if let Some(name) = &mut detail.display_name
            && names[name] > 1
        {
            *name = format!("{name} [{}]", detail.id);
        }
    }
    details
}

/// Return the highest active thinking effort level supported by a model.
///
/// Ranking: `max` > `xhigh` > `high` > `medium` > `low` > `minimal`, ignoring `off` / `none`.
/// Falls back to the last non-off custom token when no standard tier is present.
pub fn highest_supported_effort(efforts: &[String]) -> Option<&str> {
    const RANKED: [&str; 6] = ["max", "xhigh", "high", "medium", "low", "minimal"];
    for target in RANKED {
        if let Some(found) = efforts
            .iter()
            .find(|e| e.trim().eq_ignore_ascii_case(target))
        {
            return Some(found.trim());
        }
    }
    efforts.iter().rev().map(|e| e.trim()).find(|e| {
        !e.is_empty()
            && !e.eq_ignore_ascii_case("off")
            && !e.eq_ignore_ascii_case("none")
            && !e.eq_ignore_ascii_case("default")
    })
}

/// Clamp `desired` effort onto the nearest supported level in `efforts`.
fn clamp_effort_nearest(desired: &str, efforts: &[String]) -> Option<String> {
    zenpie_api::clamp_effort(desired, efforts)
}

/// Reconcile a saved thinking effort against a target model's supported `efforts`.
///
/// - Non-reasoning model (`efforts.is_empty()`): returns `None`.
/// - Explicit choice: exact match -> `"off"`/`"none"` equivalence -> nearest supported effort
///   (tie-breaks to the lower level) instead of silently jumping to the highest tier.
/// - Missing (`None`, blank, or `"default"`) or unrecognized custom token: defaults to
///   [`highest_supported_effort`].
pub fn reconcile_effort_for_model(current: Option<&str>, efforts: &[String]) -> Option<String> {
    resolve_effective_agent_effort(current, None, efforts)
}

/// Resolve the effective thinking effort for an agent against a model's real supported `efforts`.
///
/// Precedence:
/// 1. Explicit per-agent `policy_effort` (clamped to the nearest level in `efforts`)
/// 2. Gateway `gateway_effort` (`model_policy.reasoning_effort_for_agent`, clamped to nearest)
/// 3. Highest supported effort for the model ([`highest_supported_effort`])
///
/// Always returns `None` when `efforts` is empty (non-reasoning model).
pub fn resolve_effective_agent_effort(
    policy_effort: Option<&str>,
    gateway_effort: Option<&str>,
    efforts: &[String],
) -> Option<String> {
    if efforts.is_empty() {
        return None;
    }
    for candidate in [policy_effort, gateway_effort] {
        if let Some(cur) = candidate
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("default"))
            && let Some(clamped) = clamp_effort_nearest(cur, efforts)
        {
            return Some(clamped);
        }
    }
    highest_supported_effort(efforts).map(ToString::to_string)
}

/// Resolve the active model's effective thinking effort to emit in `plan-sync`.
///
/// Inspects the active (index 0) model's real `reasoning_efforts` from `model_details`:
/// - Non-reasoning or unknown active model (`reasoning_efforts.is_empty()`): returns `None`.
/// - Reasoning active model: follows explicit `policy.reasoning_effort` -> gateway `model_policy`
///   -> [`highest_supported_effort`] by default.
pub fn resolve_sync_reasoning_effort(
    model_details: &[AgentModelDetail],
    policy: &AgentSyncPolicy,
    model_policy: Option<&ModelPolicyDto>,
    agent_id: &str,
) -> Option<String> {
    let active_efforts = model_details
        .first()
        .map(|d| d.reasoning_efforts.as_slice())
        .unwrap_or(&[]);
    let gateway_effort = model_policy.and_then(|p| p.reasoning_effort_for_agent(Some(agent_id)));
    resolve_effective_agent_effort(
        policy.reasoning_effort.as_deref(),
        gateway_effort,
        active_efforts,
    )
}

#[cfg(test)]
mod inactive_router_tests {
    use zenpie_api::{
        ProviderModelFetchStatus, ProviderModelItem, ProviderModelsEntry, ProviderModelsResponse,
    };

    use super::merge_live_or_fallback_models;

    #[test]
    fn fallback_without_router_settings_emits_provider_qualified_models() {
        let pm = ProviderModelsResponse {
            providers: vec![ProviderModelsEntry {
                plugin_id: "provider-mimo".into(),
                provider_id: "mimo".into(),
                label: "Xiaomi MiMo".into(),
                status: ProviderModelFetchStatus::Ok,
                models: vec![ProviderModelItem {
                    id: "mimo-v2.6-pro".into(),
                    name: "MiMo V2.6 Pro".into(),
                    enabled: true,
                    protocols: vec!["openai_chat".into()],
                    ..ProviderModelItem::default()
                }],
                ..ProviderModelsEntry::default()
            }],
            ..ProviderModelsResponse::default()
        };
        let models = merge_live_or_fallback_models(None, None, Some(&pm));
        assert_eq!(models, vec!["mimo/mimo-v2.6-pro"]);
    }
}
