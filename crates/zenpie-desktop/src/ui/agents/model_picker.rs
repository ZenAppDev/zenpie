//! Model picker entry resolution, provider disambiguation, and adaptive thinking-effort reconciliation.

use std::collections::{BTreeMap, BTreeSet};

use zenpie_api::{InferenceModelItem, ModelPolicyDto, PoolStatus, ProviderModelsResponse};

use super::canonical_agent_id;
use crate::agent_sync::{
    AgentSyncPolicy, available_agent_models_with_keypools, is_provider_entry_configured,
    reconcile_effort_for_model,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ModelPickerEntry {
    /// Selectable model ID (`claude-sonnet-4` or unambiguous `{provider_id}/{model_id}`).
    pub(super) id: String,
    /// Display model name without redundant provider prefix when qualified.
    pub(super) display_model: String,
    /// Primary provider ID for filtering (e.g., `anthropic`, `zenmux-builder`).
    pub(super) provider_id: String,
    /// Human-readable provider origin label (e.g., `Anthropic`, `ZenMux Builder`).
    pub(super) provider_label: String,
    /// Native context window before policy capping.
    pub(super) native_context: Option<u64>,
    /// Effective context window after applying `model_policy.cap_context(...)`.
    pub(super) effective_context: Option<u64>,
    /// Whether `effective_context < native_context`.
    pub(super) context_capped: bool,
    /// Exact plugin-reported thinking effort levels (empty for non-reasoning models).
    pub(super) reasoning_efforts: Vec<String>,
}

impl ModelPickerEntry {
    pub(super) fn inline_label(&self) -> String {
        if self.provider_label.is_empty() {
            self.display_model.clone()
        } else {
            format!("{} · {}", self.display_model, self.provider_label)
        }
    }

    /// Whether a saved model ID (bare or `{provider_id}/{display_model}`) refers to this entry.
    pub(super) fn matches_model_id(&self, raw: &str) -> bool {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return false;
        }
        self.id == trimmed
            || (!self.provider_id.is_empty()
                && format!("{}/{}", self.provider_id, self.display_model) == trimmed)
    }
}

/// Build model picker entries from `detailed_models` + `provider_models`, keeping only enabled
/// models from configured providers, attaching provider origin, context limits, and plugin
/// `reasoning_efforts`, and qualifying `{provider_id}/{model_id}` only on multi-provider collisions.
#[cfg(test)]
pub(super) fn build_model_picker_entries_with_keypools(
    detailed_models: &[InferenceModelItem],
    provider_models: &ProviderModelsResponse,
    router_settings: &serde_json::Value,
    model_policy: &ModelPolicyDto,
    agent_id: &str,
    keypools: Option<&[PoolStatus]>,
) -> Vec<ModelPickerEntry> {
    build_model_picker_entries_for_router(
        detailed_models,
        provider_models,
        router_settings,
        model_policy,
        agent_id,
        keypools,
        true,
    )
}

/// 同 [`build_model_picker_entries_with_keypools`]，显式感知核心路由组件是否处于运行中；
/// 当 `router_active == false` 时仅产出 `{provider_id}/{model_id}` 直连条目并忽略 `router_settings`。
pub(super) fn build_model_picker_entries_for_router(
    detailed_models: &[InferenceModelItem],
    provider_models: &ProviderModelsResponse,
    router_settings: &serde_json::Value,
    model_policy: &ModelPolicyDto,
    agent_id: &str,
    keypools: Option<&[PoolStatus]>,
    router_active: bool,
) -> Vec<ModelPickerEntry> {
    let effective_router = if router_active {
        router_settings
    } else {
        &serde_json::Value::Null
    };
    let passthrough_ids = crate::agent_sync::collect_known_pure_passthrough_ids(
        Some(effective_router),
        Some(provider_models),
    );
    let has_catalog = !provider_models.providers.is_empty();
    let mut configured_provider_labels: BTreeMap<String, String> = BTreeMap::new();
    let mut configured_provider_entries: BTreeMap<String, &zenpie_api::ProviderModelsEntry> =
        BTreeMap::new();
    let mut known_providers: BTreeSet<String> = BTreeSet::new();
    let mut known_model_enabled: BTreeMap<String, bool> = BTreeMap::new();
    let mut bare_provider_count: BTreeMap<String, usize> = BTreeMap::new();
    let mut pm_by_pair: BTreeMap<(String, String), (String, &zenpie_api::ProviderModelItem)> =
        BTreeMap::new();
    let mut pm_by_bare: BTreeMap<String, Vec<(String, String, &zenpie_api::ProviderModelItem)>> =
        BTreeMap::new();

    for prov in &provider_models.providers {
        known_providers.insert(prov.provider_id.clone());
        let configured = is_provider_entry_configured(prov, keypools);
        let lbl = if prov.label.trim().is_empty() {
            prov.provider_id.clone()
        } else {
            prov.label.clone()
        };
        if configured {
            configured_provider_labels.insert(prov.provider_id.clone(), lbl.clone());
            configured_provider_entries.insert(prov.provider_id.clone(), prov);
        }
        for m in &prov.models {
            let mid = m.id.trim().to_string();
            if mid.is_empty() {
                continue;
            }
            let active = configured
                && m.enabled
                && !crate::agent_sync::provider_item_is_pure_passthrough(prov, m);
            let slot = known_model_enabled.entry(mid.clone()).or_insert(false);
            if active {
                *slot = true;
            }
            if !active {
                continue;
            }
            *bare_provider_count.entry(mid.clone()).or_insert(0) += 1;
            pm_by_pair.insert((prov.provider_id.clone(), mid.clone()), (lbl.clone(), m));
            pm_by_bare
                .entry(mid)
                .or_default()
                .push((prov.provider_id.clone(), lbl.clone(), m));
        }
    }

    let origin_is_active = |provider_id: &str, model_id: &str| -> bool {
        if !has_catalog {
            return true;
        }
        let Some(prov) = configured_provider_entries.get(provider_id) else {
            return false;
        };
        if let Some(item) = prov.models.iter().find(|m| m.id.trim() == model_id) {
            return item.enabled
                && !crate::agent_sync::provider_item_is_pure_passthrough(prov, item);
        }
        !prov.selection_mode.eq_ignore_ascii_case("allowlist")
            && !crate::agent_sync::is_pure_passthrough_protocols(&prov.protocols)
    };

    let mut entries = Vec::new();
    let mut seen_ids = BTreeSet::new();
    let mut seen_provider_models: BTreeSet<(String, String)> = BTreeSet::new();

    let make_ctx = |native: Option<u64>| -> (Option<u64>, bool) {
        let eff = model_policy.cap_context(Some(agent_id), native);
        let capped = matches!((native, eff), (Some(n), Some(e)) if e < n);
        (eff, capped)
    };

    for item in detailed_models {
        let raw_id = item.id.trim().to_string();
        if raw_id.is_empty()
            || crate::agent_sync::is_inference_model_pure_passthrough(item, &passthrough_ids)
        {
            continue;
        }

        // Remote server models are surfaced under their remote server label.
        if let Some(peer) = item.owned_by.strip_prefix("peer:") {
            if !seen_ids.insert(raw_id.clone()) {
                continue;
            }
            let display_model = raw_id
                .strip_prefix(&format!("{peer}/"))
                .filter(|r| !r.is_empty())
                .unwrap_or(&raw_id)
                .to_string();
            let native_ctx = item.limit.as_ref().and_then(|l| l.context);
            let (effective_context, context_capped) = make_ctx(native_ctx);
            entries.push(ModelPickerEntry {
                id: raw_id,
                display_model,
                provider_id: item.owned_by.clone(),
                provider_label: format!("远程服务器 {peer}"),
                native_context: native_ctx,
                effective_context,
                context_capped,
                reasoning_efforts: zenpie_api::normalize_effort_list(&item.reasoning_efforts),
            });
            continue;
        }

        let mut is_multi_provider = false;
        let (provider_id, provider_label, display_model) = if !item.providers.is_empty() {
            let active_origins: Vec<&zenpie_api::ModelProviderOrigin> = item
                .providers
                .iter()
                .filter(|o| {
                    let bare = raw_id
                        .strip_prefix(&format!("{}/", o.provider))
                        .filter(|r| !r.is_empty())
                        .unwrap_or(&raw_id);
                    origin_is_active(&o.provider, bare)
                })
                .collect();
            if active_origins.is_empty() {
                continue;
            }
            is_multi_provider = active_origins.len() > 1;
            let pid = active_origins[0].provider.clone();
            let labels: Vec<String> = active_origins
                .iter()
                .map(|o| {
                    if o.label.trim().is_empty() {
                        configured_provider_labels
                            .get(&o.provider)
                            .cloned()
                            .unwrap_or_else(|| o.provider.clone())
                    } else {
                        o.label.clone()
                    }
                })
                .collect();
            let disp = raw_id
                .strip_prefix(&format!("{pid}/"))
                .filter(|r| !r.is_empty())
                .unwrap_or(&raw_id)
                .to_string();
            (pid, labels.join(" → "), disp)
        } else if let Some(matches) = pm_by_bare.get(&raw_id)
            && let Some((pid, lbl, _)) = matches.first()
        {
            (pid.clone(), lbl.clone(), raw_id.clone())
        } else if let Some((prefix, rest)) = raw_id.split_once('/')
            && let Some((lbl, _)) = pm_by_pair.get(&(prefix.to_string(), rest.to_string()))
        {
            (prefix.to_string(), lbl.clone(), rest.to_string())
        } else if has_catalog && known_model_enabled.get(&raw_id) == Some(&false) {
            continue;
        } else if has_catalog
            && let Some((prefix, rest)) = raw_id.split_once('/')
            && known_providers.contains(prefix)
            && !origin_is_active(prefix, rest)
        {
            continue;
        } else if !item.owned_by.trim().is_empty()
            && item.owned_by != "zenpie"
            && (!has_catalog || configured_provider_labels.contains_key(&item.owned_by))
        {
            let lbl = configured_provider_labels
                .get(&item.owned_by)
                .cloned()
                .unwrap_or_else(|| item.owned_by.clone());
            (item.owned_by.clone(), lbl, raw_id.clone())
        } else {
            if has_catalog {
                continue;
            }
            (String::new(), String::new(), raw_id.clone())
        };

        let collided = bare_provider_count
            .get(&display_model)
            .copied()
            .unwrap_or(0)
            > 1;

        let effective_id = if !is_multi_provider && !provider_id.is_empty() {
            let key = (provider_id.clone(), display_model.clone());
            if !seen_provider_models.insert(key) {
                continue;
            }
            if !router_active || collided {
                format!("{provider_id}/{display_model}")
            } else {
                raw_id.clone()
            }
        } else if !router_active && !raw_id.contains('/') {
            continue;
        } else {
            raw_id.clone()
        };

        if !seen_ids.insert(effective_id.clone()) {
            continue;
        }

        let exact_pm = pm_by_pair.get(&(provider_id.clone(), display_model.clone()));
        let mut native_ctx = exact_pm
            .and_then(|(_, pm_item)| pm_item.limit.as_ref().and_then(|l| l.context))
            .or_else(|| {
                if exact_pm.is_none() {
                    pm_by_bare
                        .get(&display_model)
                        .and_then(|matches| matches.first())
                        .and_then(|(_, _, pm_item)| pm_item.limit.as_ref().and_then(|l| l.context))
                } else {
                    None
                }
            })
            .or_else(|| item.limit.as_ref().and_then(|l| l.context));
        let mut efforts = item.reasoning_efforts.clone();
        if let Some((_, pm_item)) = exact_pm {
            if native_ctx.is_none() {
                native_ctx = pm_item.limit.as_ref().and_then(|l| l.context);
            }
            if efforts.is_empty() {
                efforts = pm_item.reasoning_efforts.clone();
            }
        } else if (native_ctx.is_none() || efforts.is_empty())
            && let Some(matches) = pm_by_bare.get(&display_model)
            && let Some((_, _, pm_item)) = matches.first()
        {
            if native_ctx.is_none() {
                native_ctx = pm_item.limit.as_ref().and_then(|l| l.context);
            }
            if efforts.is_empty() {
                efforts = pm_item.reasoning_efforts.clone();
            }
        }

        let (effective_context, context_capped) = make_ctx(native_ctx);
        entries.push(ModelPickerEntry {
            id: effective_id,
            display_model,
            provider_id,
            provider_label,
            native_context: native_ctx,
            effective_context,
            context_capped,
            reasoning_efforts: zenpie_api::normalize_effort_list(&efforts),
        });
    }

    for prov in &provider_models.providers {
        if !is_provider_entry_configured(prov, keypools) {
            continue;
        }
        let lbl = if prov.label.trim().is_empty() {
            prov.provider_id.clone()
        } else {
            prov.label.clone()
        };
        for m in &prov.models {
            if !m.enabled
                || m.id.trim().is_empty()
                || crate::agent_sync::provider_item_is_pure_passthrough(prov, m)
            {
                continue;
            }
            let bare = m.id.trim().to_string();
            let pair_key = (prov.provider_id.clone(), bare.clone());
            if seen_provider_models.contains(&pair_key) {
                continue;
            }
            let collided = bare_provider_count.get(&bare).copied().unwrap_or(0) > 1;
            let qualified = format!("{}/{bare}", prov.provider_id);
            let candidate_id = if !router_active || collided || seen_ids.contains(&bare) {
                qualified
            } else {
                bare.clone()
            };
            if seen_ids.insert(candidate_id.clone()) {
                seen_provider_models.insert(pair_key);
                let native_ctx = m.limit.as_ref().and_then(|l| l.context);
                let (effective_context, context_capped) = make_ctx(native_ctx);
                entries.push(ModelPickerEntry {
                    id: candidate_id,
                    display_model: bare,
                    provider_id: prov.provider_id.clone(),
                    provider_label: lbl.clone(),
                    native_context: native_ctx,
                    effective_context,
                    context_capped,
                    reasoning_efforts: zenpie_api::normalize_effort_list(&m.reasoning_efforts),
                });
            }
        }
    }

    if router_active {
        let (_, fallback_ids) =
            available_agent_models_with_keypools(effective_router, provider_models, keypools);
        for id in fallback_ids {
            let already_represented = seen_ids.contains(&id)
                || entries
                    .iter()
                    .any(|e| e.matches_model_id(&id) || e.display_model == id);
            if already_represented {
                continue;
            }
            if seen_ids.insert(id.clone()) {
                let (provider_id, provider_label, display_model) = if let Some((prefix, rest)) =
                    id.split_once('/')
                    && let Some(lbl) = configured_provider_labels.get(prefix)
                {
                    (prefix.to_string(), lbl.clone(), rest.to_string())
                } else {
                    (String::new(), "自定义路线".into(), id.clone())
                };
                entries.push(ModelPickerEntry {
                    id,
                    display_model,
                    provider_id,
                    provider_label,
                    native_context: None,
                    effective_context: None,
                    context_capped: false,
                    reasoning_efforts: Vec::new(),
                });
            }
        }
    }

    entries
}

/// Resolve a tool's active model metadata (provider origin + real plugin `reasoning_efforts`).
pub(super) fn resolve_model_entry<'a>(
    model_id: &str,
    entries: &'a [ModelPickerEntry],
) -> Option<&'a ModelPickerEntry> {
    let trimmed = model_id.trim();
    if trimmed.is_empty() {
        return None;
    }
    entries
        .iter()
        .find(|e| e.id == trimmed)
        .or_else(|| entries.iter().find(|e| e.matches_model_id(trimmed)))
        .or_else(|| entries.iter().find(|e| e.display_model == trimmed))
}

/// Compute updated `(AgentSyncPolicy, ModelPolicyDto)` when switching an agent's default model.
pub(super) fn apply_agent_model_choice(
    plugin_id: &str,
    current_policy: &AgentSyncPolicy,
    current_model_policy: &ModelPolicyDto,
    gateway_default: Option<&str>,
    entries: &[ModelPickerEntry],
    choice: Option<String>,
) -> (AgentSyncPolicy, ModelPolicyDto) {
    let mut next_policy = current_policy.clone();
    next_policy.default_model = choice
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let agent_id = canonical_agent_id(plugin_id);
    let effective_model = next_policy
        .default_model
        .as_deref()
        .or_else(|| gateway_default.map(str::trim).filter(|s| !s.is_empty()));
    let target_efforts: &[String] = effective_model
        .and_then(|mid| resolve_model_entry(mid, entries))
        .map(|entry| entry.reasoning_efforts.as_slice())
        .unwrap_or(&[]);

    let prior_effort = current_policy
        .reasoning_effort
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| current_model_policy.reasoning_effort_for_agent(Some(&agent_id)));

    let reconciled = reconcile_effort_for_model(prior_effort, target_efforts);
    next_policy.reasoning_effort = reconciled.clone();

    let mut next_mp = current_model_policy.clone();
    match reconciled {
        Some(val) => {
            next_mp.per_agent_reasoning_effort.insert(agent_id, val);
        }
        None => {
            next_mp.per_agent_reasoning_effort.remove(&agent_id);
        }
    }
    (next_policy, next_mp)
}
