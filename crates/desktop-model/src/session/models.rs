use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use crate::client::AdminClient;
use zenpie_agent::LocalHost;
use zenpie_api::{
    InferenceModelItem, KeySummary, ModelPolicyDto, ModelProviderOrigin, PeerHealth, PeerInfo,
    ProviderModelFetchStatus, ProviderModelLimit, ProviderModelsResponse, normalize_effort_list,
};

use crate::agent_sync::AgentKeyStore;

pub fn synthesize_detailed_models_for_router(
    provider_models: &ProviderModelsResponse,
    router_settings: &serde_json::Value,
    model_policy: &ModelPolicyDto,
    router_active: bool,
) -> Vec<InferenceModelItem> {
    let cap_limit = |lim: Option<&ProviderModelLimit>| -> Option<ProviderModelLimit> {
        let lim = lim?;
        let (context, output) =
            crate::agent_sync::cap_model_limits(Some(model_policy), None, lim.context, lim.output);
        if context.is_none() && output.is_none() {
            None
        } else {
            Some(ProviderModelLimit { context, output })
        }
    };

    let disabled_direct: BTreeSet<String> = router_settings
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
        .unwrap_or_default();

    if !router_active {
        let mut seen = BTreeSet::new();
        let mut out = Vec::new();
        for entry in &provider_models.providers {
            if entry.status == ProviderModelFetchStatus::Unconfigured
                || (entry.status != ProviderModelFetchStatus::Ok && entry.models.is_empty())
            {
                continue;
            }
            let lbl = if entry.label.trim().is_empty() {
                entry.provider_id.clone()
            } else {
                entry.label.clone()
            };
            for item in &entry.models {
                if !item.enabled
                    || item.id.trim().is_empty()
                    || item.is_media_only_model()
                    || crate::agent_sync::provider_item_is_pure_passthrough(entry, item)
                {
                    continue;
                }
                let qualified = format!("{}/{}", entry.provider_id, item.id.trim());
                if disabled_direct.contains(&qualified) || !seen.insert(qualified.clone()) {
                    continue;
                }
                out.push(InferenceModelItem {
                    id: qualified,
                    owned_by: lbl.clone(),
                    zone: None,
                    env: None,
                    translated: false,
                    protocols: crate::agent_sync::provider_item_effective_protocols(entry, item),
                    providers: vec![ModelProviderOrigin {
                        plugin: entry.plugin_id.clone(),
                        provider: entry.provider_id.clone(),
                        label: lbl.clone(),
                    }],
                    reasoning_efforts: normalize_effort_list(&item.reasoning_efforts),
                    default_reasoning_effort: item.default_reasoning_effort.clone(),
                    limit: cap_limit(item.limit.as_ref()),
                });
            }
        }
        return out;
    }

    type PmRef<'a> = (
        &'a zenpie_api::ProviderModelsEntry,
        &'a str,
        &'a zenpie_api::ProviderModelItem,
    );
    let mut pm_by_provider_model: BTreeMap<(&str, &str), PmRef<'_>> = BTreeMap::new();
    let mut pm_by_bare: BTreeMap<&str, Vec<PmRef<'_>>> = BTreeMap::new();
    let mut enabled_provider_count: BTreeMap<&str, usize> = BTreeMap::new();
    let has_catalog = !provider_models.providers.is_empty();

    for entry in &provider_models.providers {
        if entry.status == ProviderModelFetchStatus::Unconfigured
            || (entry.status != ProviderModelFetchStatus::Ok && entry.models.is_empty())
        {
            continue;
        }
        let lbl = if entry.label.trim().is_empty() {
            entry.provider_id.as_str()
        } else {
            entry.label.as_str()
        };
        for item in &entry.models {
            if !item.enabled
                || item.id.trim().is_empty()
                || crate::agent_sync::provider_item_is_pure_passthrough(entry, item)
            {
                continue;
            }
            let mid = item.id.as_str();
            *enabled_provider_count.entry(mid).or_insert(0) += 1;
            pm_by_provider_model.insert((entry.provider_id.as_str(), mid), (entry, lbl, item));
            pm_by_bare.entry(mid).or_default().push((entry, lbl, item));
        }
    }

    let effective_router = router_settings;
    let mut route_candidates: BTreeMap<String, Vec<(String, String, String)>> = BTreeMap::new();
    let mut route_explicit_efforts: BTreeMap<String, Vec<String>> = BTreeMap::new();
    if let Some(routes) = effective_router
        .get("routes")
        .and_then(serde_json::Value::as_array)
    {
        for r in routes {
            let Some(name) = r
                .get("name")
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
            else {
                continue;
            };
            if name.is_empty() {
                continue;
            }
            let raw_explicit: Vec<String> = r
                .get("reasoning_efforts")
                .and_then(serde_json::Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect();
            let norm_explicit = normalize_effort_list(&raw_explicit);
            if !norm_explicit.is_empty() {
                route_explicit_efforts.insert(name.to_string(), norm_explicit);
            }
            let cands: Vec<(String, String, String)> = r
                .get("candidates")
                .and_then(serde_json::Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|c| {
                    let prov = c
                        .get("provider")
                        .and_then(serde_json::Value::as_str)?
                        .trim();
                    if prov.is_empty() {
                        return None;
                    }
                    let plugin = c
                        .get("plugin")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or_default()
                        .trim();
                    let up_model = c
                        .get("model")
                        .and_then(serde_json::Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .unwrap_or(name);
                    Some((plugin.to_string(), prov.to_string(), up_model.to_string()))
                })
                .collect();
            if !cands.is_empty() {
                route_candidates.insert(name.to_string(), cands);
            }
        }
    }

    let (_, ordered_ids) =
        crate::agent_sync::available_agent_models(effective_router, provider_models);
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();

    for id in ordered_ids {
        let id = id.trim().to_string();
        if id.is_empty() || !seen.insert(id.clone()) {
            continue;
        }
        let mut providers = Vec::new();
        let mut protocols = Vec::new();
        let mut efforts = Vec::new();
        let mut default_effort: Option<String> = None;
        let mut limit: Option<ProviderModelLimit> = None;
        let mut push_protos = |entry: &zenpie_api::ProviderModelsEntry,
                               item: &zenpie_api::ProviderModelItem| {
            for proto in crate::agent_sync::provider_item_effective_protocols(entry, item) {
                if !protocols.contains(&proto) {
                    protocols.push(proto);
                }
            }
        };

        if let Some((prefix, rest)) = id.split_once('/')
            && let Some((pm_entry, lbl, item)) = pm_by_provider_model.get(&(prefix, rest))
        {
            providers.push(ModelProviderOrigin {
                plugin: pm_entry.plugin_id.clone(),
                provider: pm_entry.provider_id.clone(),
                label: (*lbl).to_string(),
            });
            push_protos(pm_entry, item);
            efforts.extend(item.reasoning_efforts.iter().cloned());
            default_effort = item.default_reasoning_effort.clone();
            limit = cap_limit(item.limit.as_ref());
        } else if let Some(cands) = route_candidates.get(&id) {
            for (plugin, prov, up_model) in cands {
                if let Some((pm_entry, lbl, item)) =
                    pm_by_provider_model.get(&(prov.as_str(), up_model.as_str()))
                {
                    let origin = ModelProviderOrigin {
                        plugin: if plugin.is_empty() {
                            pm_entry.plugin_id.clone()
                        } else {
                            plugin.clone()
                        },
                        provider: pm_entry.provider_id.clone(),
                        label: (*lbl).to_string(),
                    };
                    if !providers.contains(&origin) {
                        providers.push(origin);
                    }
                    push_protos(pm_entry, item);
                    if limit.is_none() {
                        limit = cap_limit(item.limit.as_ref());
                    }
                    efforts.extend(item.reasoning_efforts.iter().cloned());
                    if default_effort.is_none() {
                        default_effort = item.default_reasoning_effort.clone();
                    }
                } else if !has_catalog {
                    let origin = ModelProviderOrigin {
                        plugin: plugin.clone(),
                        provider: prov.clone(),
                        label: prov.clone(),
                    };
                    if !providers.contains(&origin) {
                        providers.push(origin);
                    }
                }
            }
            if has_catalog && providers.is_empty() {
                continue;
            }
        } else if let Some(matches) = pm_by_bare.get(id.as_str()) {
            for (pm_entry, lbl, item) in matches {
                let origin = ModelProviderOrigin {
                    plugin: pm_entry.plugin_id.clone(),
                    provider: pm_entry.provider_id.clone(),
                    label: (*lbl).to_string(),
                };
                if !providers.contains(&origin) {
                    providers.push(origin);
                }
                push_protos(pm_entry, item);
                if limit.is_none() {
                    limit = cap_limit(item.limit.as_ref());
                }
                efforts.extend(item.reasoning_efforts.iter().cloned());
                if default_effort.is_none() {
                    default_effort = item.default_reasoning_effort.clone();
                }
            }
        }

        let owned_by = if providers.len() == 1 {
            if !providers[0].label.is_empty() {
                providers[0].label.clone()
            } else {
                providers[0].provider.clone()
            }
        } else {
            "zenpie".to_string()
        };

        let final_efforts = route_explicit_efforts
            .get(&id)
            .cloned()
            .unwrap_or_else(|| normalize_effort_list(&efforts));
        if let Some(def) = &default_effort
            && !final_efforts.is_empty()
            && !final_efforts.iter().any(|e| e.eq_ignore_ascii_case(def))
        {
            default_effort = None;
        }
        out.push(InferenceModelItem {
            id,
            owned_by,
            zone: None,
            env: None,
            translated: false,
            protocols,
            providers,
            reasoning_efforts: final_efforts,
            default_reasoning_effort: default_effort,
            limit,
        });
    }

    for entry in &provider_models.providers {
        if entry.status == ProviderModelFetchStatus::Unconfigured
            || (entry.status != ProviderModelFetchStatus::Ok && entry.models.is_empty())
        {
            continue;
        }
        let lbl = if entry.label.trim().is_empty() {
            entry.provider_id.clone()
        } else {
            entry.label.clone()
        };
        for item in &entry.models {
            if !item.enabled
                || item.id.trim().is_empty()
                || crate::agent_sync::provider_item_is_pure_passthrough(entry, item)
            {
                continue;
            }
            if enabled_provider_count
                .get(item.id.as_str())
                .copied()
                .unwrap_or(0)
                < 2
            {
                continue;
            }
            let qualified = format!("{}/{}", entry.provider_id, item.id);
            if !seen.insert(qualified.clone()) {
                continue;
            }
            out.push(InferenceModelItem {
                id: qualified,
                owned_by: lbl.clone(),
                zone: None,
                env: None,
                translated: false,
                protocols: crate::agent_sync::provider_item_effective_protocols(entry, item),
                providers: vec![ModelProviderOrigin {
                    plugin: entry.plugin_id.clone(),
                    provider: entry.provider_id.clone(),
                    label: lbl.clone(),
                }],
                reasoning_efforts: normalize_effort_list(&item.reasoning_efforts),
                default_reasoning_effort: item.default_reasoning_effort.clone(),
                limit: cap_limit(item.limit.as_ref()),
            });
        }
    }

    out
}

pub struct DetailedModelsQuery<'a> {
    pub admin: &'a AdminClient,
    pub local_host: Option<&'a LocalHost>,
    pub data_dir: &'a Path,
    pub inference_url: &'a str,
    pub api_keys: &'a [KeySummary],
    pub peers: &'a [PeerInfo],
    pub provider_models: &'a ProviderModelsResponse,
    pub router_settings: &'a serde_json::Value,
    pub model_policy: &'a ModelPolicyDto,
    pub router_active: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum CachedModelsSecret {
    Uncapped(String),

    PeerOnlyFallback(String),
}

fn select_cached_models_secret(
    candidate_agents: &[String],
    all_keys: &BTreeMap<String, (String, String)>,
    keys_snapshot: &[KeySummary],
    per_agent_caps: &BTreeMap<String, u64>,
) -> Option<CachedModelsSecret> {
    let is_unrestricted = |key_id: &str| {
        keys_snapshot.iter().any(|k| {
            k.id == key_id
                && k.allowed_zones.is_empty()
                && k.allowed_envs.is_empty()
                && k.profile.is_none()
        })
    };

    for agent_id in candidate_agents {
        if per_agent_caps.contains_key(agent_id) {
            continue;
        }
        if let Some((key_id, secret)) = all_keys.get(agent_id)
            && is_unrestricted(key_id)
        {
            return Some(CachedModelsSecret::Uncapped(secret.clone()));
        }
    }

    for (agent_id, (key_id, secret)) in all_keys {
        if per_agent_caps.contains_key(agent_id) {
            continue;
        }
        if is_unrestricted(key_id) {
            return Some(CachedModelsSecret::Uncapped(secret.clone()));
        }
    }

    for agent_id in candidate_agents {
        if let Some((key_id, secret)) = all_keys.get(agent_id)
            && is_unrestricted(key_id)
        {
            return Some(CachedModelsSecret::PeerOnlyFallback(secret.clone()));
        }
    }
    for (key_id, secret) in all_keys.values() {
        if is_unrestricted(key_id) {
            return Some(CachedModelsSecret::PeerOnlyFallback(secret.clone()));
        }
    }
    None
}

pub fn append_peer_models_from_info(out: &mut Vec<InferenceModelItem>, peers: &[PeerInfo]) {
    let mut seen: BTreeSet<String> = out.iter().map(|m| m.id.clone()).collect();
    for peer in peers {
        if !peer.enabled
            || matches!(peer.health, PeerHealth::Unreachable | PeerHealth::Probing)
            || peer.models.is_empty()
        {
            continue;
        }
        let prefix = format!("{}/", peer.id);
        let owner = format!("peer:{}", peer.id);
        for m in &peer.models {
            let raw = m.id.trim();
            if raw.is_empty() {
                continue;
            }
            let qualified = if raw.starts_with(&prefix) {
                raw.to_string()
            } else {
                format!("{}/{raw}", peer.id)
            };
            if !seen.insert(qualified.clone()) {
                continue;
            }
            out.push(InferenceModelItem {
                id: qualified,
                owned_by: owner.clone(),
                zone: Some(peer.zone.as_str().to_string()),
                env: peer.env.clone(),
                translated: false,
                protocols: m.protocols.clone(),
                providers: Vec::new(),
                reasoning_efforts: normalize_effort_list(&m.reasoning_efforts),
                default_reasoning_effort: m.default_reasoning_effort.clone(),
                limit: m.limit.clone(),
            });
        }
    }
}

fn merge_peer_models_from_inference(
    out: &mut Vec<InferenceModelItem>,
    inference_items: Vec<InferenceModelItem>,
) {
    let mut seen: BTreeSet<String> = out.iter().map(|m| m.id.clone()).collect();
    for mut item in inference_items {
        if !item.owned_by.starts_with("peer:") {
            continue;
        }
        if !seen.insert(item.id.clone()) {
            continue;
        }
        item.reasoning_efforts = normalize_effort_list(&item.reasoning_efforts);
        out.push(item);
    }
}

pub async fn fetch_detailed_models(q: DetailedModelsQuery<'_>) -> Vec<InferenceModelItem> {
    let mut peer_fallback_secret: Option<String> = None;

    if let Some(host) = q.local_host {
        let mut candidate_agents = vec!["desktop".to_string()];
        for id in host.agent_ids() {
            if !candidate_agents.contains(&id) {
                candidate_agents.push(id);
            }
        }
        let store = AgentKeyStore::in_data_dir(q.data_dir);
        let keys_snapshot = q.api_keys.to_vec();
        let per_agent_caps = q.model_policy.per_agent_max_context_tokens.clone();
        let cached_secret = tokio::task::spawn_blocking(move || {
            let all_keys = store.load_all().ok()?;
            select_cached_models_secret(
                &candidate_agents,
                &all_keys,
                &keys_snapshot,
                &per_agent_caps,
            )
        })
        .await
        .ok()
        .flatten();

        match cached_secret {
            Some(CachedModelsSecret::Uncapped(secret)) => {
                if let Ok(mut items) = q
                    .admin
                    .inference_models_detailed(q.inference_url, &secret)
                    .await
                {
                    for item in &mut items {
                        item.reasoning_efforts = normalize_effort_list(&item.reasoning_efforts);
                        if let Some(lim) = &mut item.limit {
                            let (context, output) = crate::agent_sync::cap_model_limits(
                                Some(q.model_policy),
                                None,
                                lim.context,
                                lim.output,
                            );
                            lim.context = context;
                            lim.output = output;
                        }
                    }
                    append_peer_models_from_info(&mut items, q.peers);
                    return items;
                }
            }
            Some(CachedModelsSecret::PeerOnlyFallback(secret)) => {
                peer_fallback_secret = Some(secret);
            }
            None => {}
        }
    }

    let mut out = synthesize_detailed_models_for_router(
        q.provider_models,
        q.router_settings,
        q.model_policy,
        q.router_active,
    );
    if let Some(secret) = peer_fallback_secret
        && let Ok(items) = q
            .admin
            .inference_models_detailed(q.inference_url, &secret)
            .await
    {
        merge_peer_models_from_inference(&mut out, items);
    }
    append_peer_models_from_info(&mut out, q.peers);
    out
}
