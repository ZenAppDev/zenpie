//! `/v1/models` 详细模型元数据获取与本地合成（无 `#[allow]` 结构体参数封装）。

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use crate::client::AdminClient;
use zenpie_agent::LocalHost;
use zenpie_api::{
    InferenceModelItem, KeySummary, ModelPolicyDto, ModelProviderOrigin, PeerHealth, PeerInfo,
    ProviderModelFetchStatus, ProviderModelLimit, ProviderModelsResponse, normalize_effort_list,
};

use crate::agent_sync::AgentKeyStore;

/// 本地合成 `/v1/models` 详细模型列表，支持启用筛选、供应商归属、同名冲突消歧、思考强度与上下文上限。
#[cfg(test)]
pub(super) fn synthesize_detailed_models(
    provider_models: &ProviderModelsResponse,
    router_settings: &serde_json::Value,
    model_policy: &ModelPolicyDto,
) -> Vec<InferenceModelItem> {
    synthesize_detailed_models_for_router(provider_models, router_settings, model_policy, true)
}

/// 按当前是否存在活跃路由插件合成详细模型列表：
/// - `router_active == true`：融合路由组、别名与单供应商裸模型名；
/// - `router_active == false`：严格忽略路由配置并仅生成 `{provider_id}/{model_id}` 直连名称，与实时 `/v1/models` 一致。
pub(super) fn synthesize_detailed_models_for_router(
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

pub(super) struct DetailedModelsQuery<'a> {
    pub(super) admin: &'a AdminClient,
    pub(super) local_host: Option<&'a LocalHost>,
    pub(super) data_dir: &'a Path,
    pub(super) inference_url: &'a str,
    pub(super) api_keys: &'a [KeySummary],
    pub(super) peers: &'a [PeerInfo],
    pub(super) provider_models: &'a ProviderModelsResponse,
    pub(super) router_settings: &'a serde_json::Value,
    pub(super) model_policy: &'a ModelPolicyDto,
    pub(super) router_active: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum CachedModelsSecret {
    /// 未命中 `per_agent_max_context_tokens` 的无限制密钥，可直接拉取完整 `/v1/models`。
    Uncapped(String),
    /// 仅命中带按 Agent 上下文上限的无限制密钥：本地模型走合成（保留全局窗口上限），
    /// 同时复用该密钥从 `/v1/models` 补充远程服务器（`peer:*`）模型目录。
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

    // 1) 优先按活跃 Agent 顺序找未配置按 Agent 上下文上限的无限制密钥。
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

    // 2) 再检查本地缓存里的其余无限制密钥（例如已停用 Agent 插件留下的有效无限制密钥），
    //    避免停用某 Agent 后退回不含远程服务器模型的本地合成。
    for (agent_id, (key_id, secret)) in all_keys {
        if per_agent_caps.contains_key(agent_id) {
            continue;
        }
        if is_unrestricted(key_id) {
            return Some(CachedModelsSecret::Uncapped(secret.clone()));
        }
    }

    // 3) 若所有可用无限制密钥都配置了按 Agent 上下文上限，仍保留一把密钥用于从 `/v1/models`
    //    补充远程服务器 `peer:*` 模型（本地模型继续由合成器按全局策略生成）。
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

/// 将 `GET /api/v1/peers` 已携带的远程服务器模型补充进 `detailed_models`（按 `id` 去重）。
pub(super) fn append_peer_models_from_info(out: &mut Vec<InferenceModelItem>, peers: &[PeerInfo]) {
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

/// 在本机工作区优先复用已缓存的无限制 AI 调用密钥读取 `/v1/models`，否则或远程工作区下走本地合成。
pub(super) async fn fetch_detailed_models(q: DetailedModelsQuery<'_>) -> Vec<InferenceModelItem> {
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

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use serde_json::json;
    use zenpie_api::{
        FederationModel, InferenceModelItem, KeySummary, ModelPolicyDto, NetworkZone, PeerHealth,
        PeerInfo, ProviderModelFetchStatus, ProviderModelItem, ProviderModelsEntry,
        ProviderModelsResponse,
    };

    use super::{
        CachedModelsSecret, append_peer_models_from_info, merge_peer_models_from_inference,
        select_cached_models_secret, synthesize_detailed_models_for_router,
    };

    fn unrestricted_key(id: &str) -> KeySummary {
        KeySummary {
            id: id.into(),
            label: id.into(),
            agent: None,
            allowed_zones: Vec::new(),
            allowed_envs: Vec::new(),
            profile: None,
            created_at: 0,
        }
    }

    #[test]
    fn select_cached_models_secret_uses_inactive_uncapped_key_and_falls_back_to_capped_key_for_peers()
     {
        let candidates = vec!["desktop".to_string(), "pi".to_string()];
        let keys_snapshot = vec![unrestricted_key("k_pi"), unrestricted_key("k_zed")];
        let mut per_agent_caps = BTreeMap::new();
        per_agent_caps.insert("pi".to_string(), 512_000);

        // 活跃 Agent (pi) 配置了单 Agent 上下文上限，但缓存里仍有已停用 Agent (zed) 的无限制密钥：
        // 应选中 zed 的无限制密钥，避免退回无远程服务器模型的本地合成。
        let mut all_keys = BTreeMap::new();
        all_keys.insert("pi".to_string(), ("k_pi".to_string(), "sec_pi".to_string()));
        all_keys.insert(
            "zed".to_string(),
            ("k_zed".to_string(), "sec_zed".to_string()),
        );
        assert_eq!(
            select_cached_models_secret(&candidates, &all_keys, &keys_snapshot, &per_agent_caps),
            Some(CachedModelsSecret::Uncapped("sec_zed".to_string()))
        );

        // 仅剩带 per_agent 上限的 pi 密钥时：返回 PeerOnlyFallback，
        // 让本地模型继续走合成（保留全局窗口上限），同时补齐 `/v1/models` 中的远程服务器模型。
        all_keys.remove("zed");
        assert_eq!(
            select_cached_models_secret(&candidates, &all_keys, &keys_snapshot, &per_agent_caps),
            Some(CachedModelsSecret::PeerOnlyFallback("sec_pi".to_string()))
        );

        // 受安全域限制的密钥绝不被选中。
        let restricted_keys = vec![KeySummary {
            allowed_zones: vec![NetworkZone::Local],
            ..unrestricted_key("k_pi")
        }];
        assert_eq!(
            select_cached_models_secret(&candidates, &all_keys, &restricted_keys, &per_agent_caps),
            None
        );
    }

    #[test]
    fn merge_peer_models_and_append_from_peer_info_keep_local_models_and_dedupe_peers() {
        let mut out = vec![InferenceModelItem {
            id: "gpt-6.3-astra".into(),
            owned_by: "ZenMux".into(),
            ..InferenceModelItem::default()
        }];
        merge_peer_models_from_inference(
            &mut out,
            vec![
                InferenceModelItem {
                    id: "local-should-not-override".into(),
                    owned_by: "ZenMux".into(),
                    ..InferenceModelItem::default()
                },
                InferenceModelItem {
                    id: "vm-us-0-5/gpt-6.3-astra".into(),
                    owned_by: "peer:vm-us-0-5".into(),
                    protocols: vec!["openai_responses".into()],
                    ..InferenceModelItem::default()
                },
            ],
        );
        assert_eq!(
            out.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            vec!["gpt-6.3-astra", "vm-us-0-5/gpt-6.3-astra"]
        );

        let peers = vec![
            PeerInfo {
                id: "vm-us-0-5".into(),
                name: "vm-us-0-5".into(),
                zone: NetworkZone::External,
                enabled: true,
                health: PeerHealth::Online,
                models: vec![
                    FederationModel {
                        id: "gpt-6.3-astra".into(),
                        protocols: vec!["openai_responses".into()],
                        health: "healthy".into(),
                        upstream_summary: None,
                        ..FederationModel::default()
                    },
                    FederationModel {
                        id: "openai/gpt-6.3-astra".into(),
                        protocols: vec!["openai_chat".into()],
                        health: "healthy".into(),
                        upstream_summary: None,
                        ..FederationModel::default()
                    },
                ],
                ..PeerInfo::default()
            },
            PeerInfo {
                id: "offline-peer".into(),
                name: "offline-peer".into(),
                zone: NetworkZone::External,
                enabled: true,
                health: PeerHealth::Unreachable,
                models: vec![FederationModel {
                    id: "hidden-model".into(),
                    protocols: vec!["openai_chat".into()],
                    health: "healthy".into(),
                    upstream_summary: None,
                    ..FederationModel::default()
                }],
                ..PeerInfo::default()
            },
        ];
        append_peer_models_from_info(&mut out, &peers);
        assert_eq!(
            out.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            vec![
                "gpt-6.3-astra",
                "vm-us-0-5/gpt-6.3-astra",
                "vm-us-0-5/openai/gpt-6.3-astra"
            ]
        );
    }

    #[test]
    fn inactive_router_synthesis_emits_only_provider_qualified_models_without_bare_routes() {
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
        let stale_router = json!({
            "default_route": "mimo-v2.6-pro",
            "routes": [{
                "name": "mimo-v2.6-pro",
                "candidates": [{"plugin": "provider-mimo", "provider": "mimo", "model": "mimo-v2.6-pro"}]
            }]
        });

        let out = synthesize_detailed_models_for_router(
            &pm,
            &stale_router,
            &ModelPolicyDto::default(),
            false,
        );
        let ids: Vec<&str> = out.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, vec!["mimo/mimo-v2.6-pro"]);
    }

    #[test]
    fn peer_info_and_route_synthesis_preserve_reasoning_efforts_and_limits() {
        let pm = ProviderModelsResponse {
            providers: vec![ProviderModelsEntry {
                plugin_id: "provider-std".into(),
                provider_id: "openai".into(),
                label: "OpenAI".into(),
                status: ProviderModelFetchStatus::Ok,
                models: vec![ProviderModelItem {
                    id: "gpt-5".into(),
                    name: "GPT-5".into(),
                    enabled: true,
                    protocols: vec!["openai_responses".into()],
                    reasoning_efforts: vec![
                        "low".into(),
                        "medium".into(),
                        "high".into(),
                        "xhigh".into(),
                    ],
                    default_reasoning_effort: Some("xhigh".into()),
                    ..ProviderModelItem::default()
                }],
                ..ProviderModelsEntry::default()
            }],
            ..ProviderModelsResponse::default()
        };
        let router = json!({
            "routes": [{
                "name": "coding-capped",
                "reasoning_efforts": ["low", "medium"],
                "candidates": [{"plugin": "provider-std", "provider": "openai", "model": "gpt-5"}]
            }]
        });

        let mut out = super::synthesize_detailed_models(&pm, &router, &ModelPolicyDto::default());
        let coding = out
            .iter()
            .find(|m| m.id == "coding-capped")
            .expect("coding-capped route");
        assert_eq!(coding.reasoning_efforts, vec!["low", "medium"]);
        assert_eq!(coding.default_reasoning_effort, None);

        let peers = vec![PeerInfo {
            id: "cloud-hk".into(),
            name: "香港服务器".into(),
            zone: NetworkZone::External,
            enabled: true,
            health: PeerHealth::Online,
            models: vec![FederationModel {
                id: "o3-remote".into(),
                protocols: vec!["openai_chat".into()],
                health: "healthy".into(),
                reasoning_efforts: vec!["high".into(), "low".into()],
                default_reasoning_effort: Some("high".into()),
                limit: Some(zenpie_api::ProviderModelLimit {
                    context: Some(200_000),
                    output: Some(64_000),
                }),
                ..FederationModel::default()
            }],
            ..PeerInfo::default()
        }];
        append_peer_models_from_info(&mut out, &peers);
        let peer_item = out
            .iter()
            .find(|m| m.id == "cloud-hk/o3-remote")
            .expect("peer model appended");
        assert_eq!(peer_item.reasoning_efforts, vec!["low", "high"]);
        assert_eq!(peer_item.default_reasoning_effort.as_deref(), Some("high"));
        assert_eq!(
            peer_item.limit.as_ref().and_then(|l| l.context),
            Some(200_000)
        );
    }
}
