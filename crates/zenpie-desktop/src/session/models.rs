//! `/v1/models` 详细模型元数据获取与本地合成（无 `#[allow]` 结构体参数封装）。

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use crate::client::AdminClient;
use zenpie_agent::LocalHost;
use zenpie_api::{
    InferenceModelItem, KeySummary, ModelPolicyDto, ModelProviderOrigin, ProviderModelFetchStatus,
    ProviderModelLimit, ProviderModelsResponse, normalize_effort_list,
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

    let effective_router = if router_active {
        router_settings
    } else {
        &serde_json::Value::Null
    };
    let mut route_candidates: BTreeMap<String, Vec<(String, String, String)>> = BTreeMap::new();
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
        return out;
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

        out.push(InferenceModelItem {
            id,
            owned_by,
            zone: None,
            env: None,
            translated: false,
            protocols,
            providers,
            reasoning_efforts: normalize_effort_list(&efforts),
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
    pub(super) provider_models: &'a ProviderModelsResponse,
    pub(super) router_settings: &'a serde_json::Value,
    pub(super) model_policy: &'a ModelPolicyDto,
    pub(super) router_active: bool,
}

/// 在本机工作区优先复用已缓存的无限制 AI 调用密钥读取 `/v1/models`，否则或远程工作区下走本地合成。
pub(super) async fn fetch_detailed_models(q: DetailedModelsQuery<'_>) -> Vec<InferenceModelItem> {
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
            for agent_id in candidate_agents {
                if per_agent_caps.contains_key(&agent_id) {
                    continue;
                }
                if let Some((key_id, secret)) = all_keys.get(&agent_id)
                    && keys_snapshot.iter().any(|k| {
                        k.id == *key_id
                            && k.allowed_zones.is_empty()
                            && k.allowed_envs.is_empty()
                            && k.profile.is_none()
                    })
                {
                    return Some(secret.clone());
                }
            }
            None
        })
        .await
        .ok()
        .flatten();

        if let Some(secret) = cached_secret
            && let Ok(mut items) = q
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
            return items;
        }
    }

    synthesize_detailed_models_for_router(
        q.provider_models,
        q.router_settings,
        q.model_policy,
        q.router_active,
    )
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use zenpie_api::{
        ModelPolicyDto, ProviderModelFetchStatus, ProviderModelItem, ProviderModelsEntry,
        ProviderModelsResponse,
    };

    use super::synthesize_detailed_models_for_router;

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
}
