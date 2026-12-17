//! Model picker entry resolution, provider disambiguation, and adaptive thinking-effort reconciliation.

use std::collections::{BTreeMap, BTreeSet};

use zenpie_api::{InferenceModelItem, ModelPolicyDto, PoolStatus, ProviderModelsResponse};

use super::canonical_agent_id;
use crate::agent_sync::{
    AgentSyncPolicy, available_agent_models_with_keypools, is_provider_entry_configured,
    reconcile_effort_for_model,
};
use crate::model_names::{agent_title, bare_id};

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

    fn bare_model_id(&self) -> &str {
        bare_id(&self.id, &self.provider_id)
    }

    /// Match saved IDs independently of the human-readable title.
    pub(super) fn matches_model_id(&self, raw: &str) -> bool {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return false;
        }
        self.id == trimmed
            || (!self.provider_id.is_empty()
                && trimmed
                    .strip_prefix(self.provider_id.as_str())
                    .and_then(|rest| rest.strip_prefix('/'))
                    == Some(self.bare_model_id()))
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
    let mut configured_provider_labels: BTreeMap<&str, &str> = BTreeMap::new();
    let mut configured_provider_entries: BTreeMap<&str, &zenpie_api::ProviderModelsEntry> =
        BTreeMap::new();
    let mut known_providers: BTreeSet<&str> = BTreeSet::new();
    let mut known_model_enabled: BTreeMap<&str, bool> = BTreeMap::new();
    let mut bare_provider_count: BTreeMap<&str, usize> = BTreeMap::new();
    let mut pm_by_pair: BTreeMap<(&str, &str), (&str, &zenpie_api::ProviderModelItem)> =
        BTreeMap::new();
    let mut pm_by_bare: BTreeMap<&str, Vec<(&str, &str, &zenpie_api::ProviderModelItem)>> =
        BTreeMap::new();

    for prov in &provider_models.providers {
        let pid = prov.provider_id.as_str();
        known_providers.insert(pid);
        let configured = is_provider_entry_configured(prov, keypools);
        let lbl = if prov.label.trim().is_empty() {
            pid
        } else {
            prov.label.as_str()
        };
        if configured {
            configured_provider_labels.insert(pid, lbl);
            configured_provider_entries.insert(pid, prov);
        }
        for m in &prov.models {
            let mid = m.id.trim();
            if mid.is_empty() {
                continue;
            }
            let active = configured
                && m.enabled
                && !crate::agent_sync::provider_item_is_pure_passthrough(prov, m);
            let slot = known_model_enabled.entry(mid).or_insert(false);
            if active {
                *slot = true;
            }
            if !active {
                continue;
            }
            *bare_provider_count.entry(mid).or_insert(0) += 1;
            pm_by_pair.insert((pid, mid), (lbl, m));
            pm_by_bare.entry(mid).or_default().push((pid, lbl, m));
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

    let router_routes = extract_router_routes(effective_router);
    let disabled_direct_models = extract_disabled_direct_models(effective_router);
    let disabled_route_names = extract_disabled_route_names(effective_router);
    let peer_detailed_by_pair: BTreeMap<(&str, &str), &InferenceModelItem> = detailed_models
        .iter()
        .filter_map(|item| {
            let peer = item.owned_by.strip_prefix("peer:")?;
            let bare = bare_id(item.id.trim(), peer);
            (!bare.is_empty()).then_some(((peer, bare), item))
        })
        .collect();

    let route_candidate_is_active = |c: &RouteCandidateMeta| -> bool {
        if c.is_peer {
            true
        } else {
            !c.provider.is_empty() && origin_is_active(&c.provider, &c.up_model)
        }
    };

    let derive_route_meta = |rm: &RouteMeta| -> Option<DerivedRouteMeta> {
        let active_cands: Vec<&RouteCandidateMeta> = rm
            .candidates
            .iter()
            .filter(|c| route_candidate_is_active(c))
            .collect();
        if active_cands.is_empty() {
            return None;
        }
        let primary_provider_id = active_cands
            .first()
            .map(|c| {
                if c.is_peer {
                    if c.provider.is_empty() {
                        String::new()
                    } else {
                        format!("peer:{}", c.provider)
                    }
                } else {
                    c.provider.clone()
                }
            })
            .unwrap_or_default();
        let mut labels: Vec<String> = Vec::new();
        let mut native_ctx: Option<u64> = None;
        let mut raw_efforts: Vec<String> = Vec::new();
        for cand in &active_cands {
            let lbl = if cand.is_peer {
                if cand.provider.is_empty() {
                    "远程服务器".to_string()
                } else {
                    format!("远程服务器 {}", cand.provider)
                }
            } else {
                configured_provider_labels
                    .get(cand.provider.as_str())
                    .copied()
                    .unwrap_or(cand.provider.as_str())
                    .to_string()
            };
            if !lbl.is_empty() && !labels.contains(&lbl) {
                labels.push(lbl);
            }
            if cand.is_peer {
                if let Some(peer_item) =
                    peer_detailed_by_pair.get(&(cand.provider.as_str(), cand.up_model.as_str()))
                {
                    if native_ctx.is_none() {
                        native_ctx = peer_item.limit.as_ref().and_then(|l| l.context);
                    }
                    raw_efforts.extend(peer_item.reasoning_efforts.iter().cloned());
                }
            } else if let Some((_, pm_item)) =
                pm_by_pair.get(&(cand.provider.as_str(), cand.up_model.as_str()))
            {
                if native_ctx.is_none() {
                    native_ctx = pm_item.limit.as_ref().and_then(|l| l.context);
                }
                raw_efforts.extend(pm_item.reasoning_efforts.iter().cloned());
            }
        }
        let provider_label = if labels.is_empty() {
            "自定义路线".to_string()
        } else {
            labels.join(" → ")
        };
        let is_multi_provider = active_cands.len() > 1 || labels.len() > 1;
        let efforts = if !rm.explicit_efforts.is_empty() {
            rm.explicit_efforts.clone()
        } else {
            zenpie_api::normalize_effort_list(&raw_efforts)
        };
        let native_ctx = rm.max_context_tokens.or(native_ctx);
        Some(DerivedRouteMeta {
            provider_id: primary_provider_id,
            provider_label,
            is_multi_provider,
            native_ctx,
            efforts,
            display_name: rm.display_name.clone(),
        })
    };

    let mut entries = Vec::new();
    let mut seen_ids: BTreeSet<String> = BTreeSet::new();
    let mut seen_provider_models: BTreeSet<(String, String)> = BTreeSet::new();

    let make_ctx = |native: Option<u64>| -> (Option<u64>, bool) {
        let eff = model_policy.cap_context(Some(agent_id), native);
        let capped = matches!((native, eff), (Some(n), Some(e)) if e < n);
        (eff, capped)
    };

    for item in detailed_models {
        let raw_id = item.id.trim();
        if raw_id.is_empty()
            || disabled_route_names.contains(raw_id)
            || disabled_direct_models.contains(raw_id)
            || crate::agent_sync::is_inference_model_pure_passthrough(item, &passthrough_ids)
        {
            continue;
        }

        // Remote server models are surfaced under their remote server label.
        if let Some(peer) = item.owned_by.strip_prefix("peer:") {
            if seen_ids.contains(raw_id) {
                continue;
            }
            seen_ids.insert(raw_id.to_owned());
            let display_model = agent_title(bare_id(raw_id, peer), None, "");
            let native_ctx = item.limit.as_ref().and_then(|l| l.context);
            let (effective_context, context_capped) = make_ctx(native_ctx);
            entries.push(ModelPickerEntry {
                id: raw_id.to_owned(),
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

        let route_meta = router_routes.get(raw_id);
        let mut is_multi_provider = false;
        let (provider_id, provider_label, bare): (String, String, &str) =
            if !item.providers.is_empty() {
                let active_origins: Vec<&zenpie_api::ModelProviderOrigin> = item
                    .providers
                    .iter()
                    .filter(|o| {
                        if o.plugin == "peer" || o.provider.starts_with("peer:") {
                            return true;
                        }
                        let bare = bare_id(raw_id, &o.provider);
                        if origin_is_active(&o.provider, bare) {
                            return true;
                        }
                        route_meta.is_some_and(|rm| {
                            rm.candidates.iter().any(|c| {
                                !c.is_peer
                                    && c.provider == o.provider
                                    && origin_is_active(&c.provider, &c.up_model)
                            })
                        })
                    })
                    .collect();
                if active_origins.is_empty() {
                    if let Some(dm) = route_meta.and_then(derive_route_meta) {
                        is_multi_provider = dm.is_multi_provider;
                        (dm.provider_id, dm.provider_label, raw_id)
                    } else {
                        continue;
                    }
                } else {
                    is_multi_provider = active_origins.len() > 1
                        || route_meta.is_some_and(|rm| rm.candidates.iter().any(|c| c.is_peer));
                    let pid = active_origins[0].provider.as_str();
                    let labels: Vec<&str> = active_origins
                        .iter()
                        .map(|o| {
                            if o.label.trim().is_empty() {
                                configured_provider_labels
                                    .get(o.provider.as_str())
                                    .copied()
                                    .unwrap_or(o.provider.as_str())
                            } else {
                                o.label.as_str()
                            }
                        })
                        .collect();
                    let disp = bare_id(raw_id, pid);
                    (pid.to_owned(), labels.join(" → "), disp)
                }
            } else if let Some(matches) = pm_by_bare.get(raw_id)
                && let Some(&(pid, lbl, _)) = matches.first()
            {
                (pid.to_owned(), lbl.to_owned(), raw_id)
            } else if let Some((prefix, rest)) = raw_id.split_once('/')
                && let Some(&(lbl, _)) = pm_by_pair.get(&(prefix, rest))
            {
                (prefix.to_owned(), lbl.to_owned(), rest)
            } else if let Some(dm) = route_meta.and_then(derive_route_meta) {
                is_multi_provider = dm.is_multi_provider;
                (dm.provider_id, dm.provider_label, raw_id)
            } else if has_catalog && known_model_enabled.get(raw_id) == Some(&false) {
                continue;
            } else if has_catalog
                && let Some((prefix, rest)) = raw_id.split_once('/')
                && known_providers.contains(prefix)
                && !origin_is_active(prefix, rest)
            {
                continue;
            } else if !item.owned_by.trim().is_empty()
                && item.owned_by != "zenpie"
                && (!has_catalog || configured_provider_labels.contains_key(item.owned_by.as_str()))
            {
                let lbl = configured_provider_labels
                    .get(item.owned_by.as_str())
                    .copied()
                    .unwrap_or(item.owned_by.as_str());
                (item.owned_by.clone(), lbl.to_owned(), raw_id)
            } else {
                if has_catalog {
                    continue;
                }
                (String::new(), String::new(), raw_id)
            };

        let collided = bare_provider_count.get(bare).copied().unwrap_or(0) > 1;

        let effective_id = if !is_multi_provider && !provider_id.is_empty() {
            if !seen_provider_models.insert((provider_id.clone(), bare.to_owned())) {
                continue;
            }
            if !router_active || collided {
                format!("{provider_id}/{bare}")
            } else {
                raw_id.to_owned()
            }
        } else if !router_active && !raw_id.contains('/') {
            continue;
        } else {
            raw_id.to_owned()
        };

        if !seen_ids.insert(effective_id.clone()) {
            continue;
        }

        let exact_pm = pm_by_pair.get(&(provider_id.as_str(), bare));
        let mut native_ctx = exact_pm
            .and_then(|(_, pm_item)| pm_item.limit.as_ref().and_then(|l| l.context))
            .or_else(|| {
                if exact_pm.is_none() {
                    pm_by_bare
                        .get(bare)
                        .and_then(|matches| matches.first())
                        .and_then(|(_, _, pm_item)| pm_item.limit.as_ref().and_then(|l| l.context))
                } else {
                    None
                }
            })
            .or_else(|| item.limit.as_ref().and_then(|l| l.context));
        let mut efforts = zenpie_api::normalize_effort_list(&item.reasoning_efforts);
        if let Some((_, pm_item)) = exact_pm {
            if native_ctx.is_none() {
                native_ctx = pm_item.limit.as_ref().and_then(|l| l.context);
            }
            if efforts.is_empty() {
                efforts = zenpie_api::normalize_effort_list(&pm_item.reasoning_efforts);
            }
        } else if (native_ctx.is_none() || efforts.is_empty())
            && let Some(matches) = pm_by_bare.get(bare)
            && let Some((_, _, pm_item)) = matches.first()
        {
            if native_ctx.is_none() {
                native_ctx = pm_item.limit.as_ref().and_then(|l| l.context);
            }
            if efforts.is_empty() {
                efforts = zenpie_api::normalize_effort_list(&pm_item.reasoning_efforts);
            }
        }
        if (native_ctx.is_none() || efforts.is_empty())
            && let Some(dm) = route_meta.and_then(derive_route_meta)
        {
            if native_ctx.is_none() {
                native_ctx = dm.native_ctx;
            }
            if efforts.is_empty() {
                efforts = dm.efforts;
            }
        }

        if let Some(explicit_ctx) = route_meta.and_then(|rm| rm.max_context_tokens) {
            native_ctx = Some(explicit_ctx);
        }
        let (effective_context, context_capped) = make_ctx(native_ctx);
        let display_model = route_meta
            .and_then(|rm| rm.display_name.clone())
            .unwrap_or_else(|| agent_title(bare, exact_pm.map(|(_, m)| *m), &provider_label));
        entries.push(ModelPickerEntry {
            id: effective_id,
            display_model,
            provider_id,
            provider_label,
            native_context: native_ctx,
            effective_context,
            context_capped,
            reasoning_efforts: efforts,
        });
    }

    for prov in &provider_models.providers {
        if !is_provider_entry_configured(prov, keypools) {
            continue;
        }
        let pid = prov.provider_id.as_str();
        let lbl = if prov.label.trim().is_empty() {
            pid
        } else {
            prov.label.as_str()
        };
        for m in &prov.models {
            let bare = m.id.trim();
            if !m.enabled
                || bare.is_empty()
                || crate::agent_sync::provider_item_is_pure_passthrough(prov, m)
            {
                continue;
            }
            if seen_provider_models.contains(&(pid.to_owned(), bare.to_owned())) {
                continue;
            }
            let candidate_id = format!("{pid}/{bare}");
            if disabled_direct_models.contains(&candidate_id) {
                continue;
            }
            if seen_ids.insert(candidate_id.clone()) {
                seen_provider_models.insert((pid.to_owned(), bare.to_owned()));
                let native_ctx = m.limit.as_ref().and_then(|l| l.context);
                let (effective_context, context_capped) = make_ctx(native_ctx);
                entries.push(ModelPickerEntry {
                    id: candidate_id,
                    display_model: agent_title(bare, Some(m), lbl),
                    provider_id: pid.to_owned(),
                    provider_label: lbl.to_owned(),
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
                    .any(|e| e.matches_model_id(&id) || e.bare_model_id() == id);
            if already_represented {
                continue;
            }
            if seen_ids.insert(id.clone()) {
                if let Some(dm) = router_routes.get(id.as_str()).and_then(derive_route_meta) {
                    let (effective_context, context_capped) = make_ctx(dm.native_ctx);
                    entries.push(ModelPickerEntry {
                        id: id.clone(),
                        display_model: dm.display_name.unwrap_or(id),
                        provider_id: dm.provider_id,
                        provider_label: dm.provider_label,
                        native_context: dm.native_ctx,
                        effective_context,
                        context_capped,
                        reasoning_efforts: dm.efforts,
                    });
                    continue;
                }
                let explicit_efforts = router_routes
                    .get(id.as_str())
                    .map(|rm| rm.explicit_efforts.clone())
                    .unwrap_or_default();
                let (provider_id, provider_label, display_model) = if let Some((prefix, rest)) =
                    id.split_once('/')
                    && let Some(&lbl) = configured_provider_labels.get(prefix)
                {
                    (prefix.to_owned(), lbl.to_owned(), rest.to_owned())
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
                    reasoning_efforts: explicit_efforts,
                });
            }
        }
    }

    entries
}

struct DerivedRouteMeta {
    provider_id: String,
    provider_label: String,
    is_multi_provider: bool,
    native_ctx: Option<u64>,
    efforts: Vec<String>,
    display_name: Option<String>,
}

struct RouteCandidateMeta {
    is_peer: bool,
    provider: String,
    up_model: String,
}

struct RouteMeta {
    candidates: Vec<RouteCandidateMeta>,
    explicit_efforts: Vec<String>,
    display_name: Option<String>,
    max_context_tokens: Option<u64>,
}

fn extract_disabled_direct_models(router_settings: &serde_json::Value) -> BTreeSet<String> {
    router_settings
        .get("disabled_direct_models")
        .and_then(serde_json::Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

fn extract_disabled_route_names(router_settings: &serde_json::Value) -> BTreeSet<String> {
    router_settings
        .get("routes")
        .and_then(serde_json::Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter(|r| r.get("enabled").and_then(serde_json::Value::as_bool) == Some(false))
                .filter_map(|r| r.get("name").and_then(serde_json::Value::as_str))
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

fn extract_router_routes(router_settings: &serde_json::Value) -> BTreeMap<String, RouteMeta> {
    let mut routes = BTreeMap::new();
    let Some(arr) = router_settings
        .get("routes")
        .and_then(serde_json::Value::as_array)
    else {
        return routes;
    };
    for r in arr {
        if r.get("enabled").and_then(serde_json::Value::as_bool) == Some(false) {
            continue;
        }
        let Some(name) = r
            .get("name")
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let raw_explicit: Vec<String> = r
            .get("reasoning_efforts")
            .and_then(serde_json::Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|v| v.as_str().map(str::to_string))
            .collect();
        let explicit_efforts = zenpie_api::normalize_effort_list(&raw_explicit);
        let candidates: Vec<RouteCandidateMeta> = r
            .get("candidates")
            .and_then(serde_json::Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|c| {
                if c.get("enabled").and_then(serde_json::Value::as_bool) == Some(false) {
                    return None;
                }
                let is_peer = c.get("target").and_then(serde_json::Value::as_str) == Some("peer")
                    || c.get("plugin").and_then(serde_json::Value::as_str) == Some("peer")
                    || c.get("peer_id")
                        .and_then(serde_json::Value::as_str)
                        .is_some_and(|s| !s.trim().is_empty());
                let provider = if is_peer {
                    c.get("peer_id")
                        .and_then(serde_json::Value::as_str)
                        .or_else(|| c.get("provider").and_then(serde_json::Value::as_str))
                        .unwrap_or_default()
                        .trim()
                        .to_string()
                } else {
                    c.get("provider")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or_default()
                        .trim()
                        .to_string()
                };
                if !is_peer && provider.is_empty() {
                    return None;
                }
                let up_model = c
                    .get("model")
                    .and_then(serde_json::Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(name)
                    .to_string();
                Some(RouteCandidateMeta {
                    is_peer,
                    provider,
                    up_model,
                })
            })
            .collect();
        let display_name = r
            .get("display_name")
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let max_context_tokens = r
            .get("max_context_tokens")
            .and_then(serde_json::Value::as_u64)
            .filter(|&v| v > 0);
        routes.insert(
            name.to_string(),
            RouteMeta {
                candidates,
                explicit_efforts,
                display_name,
                max_context_tokens,
            },
        );
    }
    routes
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
        .or_else(|| entries.iter().find(|e| e.bare_model_id() == trimmed))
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
