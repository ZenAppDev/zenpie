use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use crate::client::AdminClient;
use zenpie_agent::LocalHost;
use zenpie_api::{
    InferenceModelItem, KeySummary, ModelPolicyDto, ModelProviderOrigin, PeerInfo, PluginState,
    ProviderModelFetchStatus, ProviderModelLimit, ProviderModelsResponse, normalize_effort_list,
};
use zenpie_decl::PageLayout;

use super::plugin_helpers::fetch_remote_node_skills_cached;
use super::types::Update;
use crate::agent_sync::AgentKeyStore;
use crate::federation::DesktopNodeRecord;
use crate::matrix::{Capability, Matrix};
use crate::shell::CapabilityPlugin;

pub(super) const BUILTIN_MCP_HUB_ID: &str = "mcp-hub";

fn peer_display_pairs(peers: &[PeerInfo]) -> Vec<(String, String)> {
    peers
        .iter()
        .map(|p| {
            let name = if p.name.is_empty() {
                p.id.clone()
            } else {
                p.name.clone()
            };
            (p.id.clone(), name)
        })
        .collect()
}

pub(super) async fn save_builtin_mcp_assignments(
    admin: &AdminClient,
    assignments: &[zenpie_decl::Assignment],
) -> Result<(), String> {
    let current = admin
        .settings(BUILTIN_MCP_HUB_ID, crate::matrix::MODULE)
        .await
        .map_err(|e| e.to_string())?;
    let peers = peer_display_pairs(&admin.peers().await.unwrap_or_default());
    let known =
        crate::matrix::rows_with_peers(Capability::Mcp, BUILTIN_MCP_HUB_ID, &current, &peers);
    let mut next = current;
    for assignment in assignments {
        if !known.iter().any(|r| r.assignment.id == assignment.id) {
            return Err(format!("条目 {} 不存在", assignment.id));
        }
        next = crate::matrix::upsert(&next, assignment);
    }
    admin
        .put_settings(BUILTIN_MCP_HUB_ID, crate::matrix::MODULE, &next)
        .await
        .map(|_| ())
        .map_err(|e| e.to_string())
}

pub(super) fn effective_skills_enabled(gateway_skills_enabled: bool, host: &LocalHost) -> bool {
    host.skills_enabled() || (!host.has_installed_skills_plugin() && gateway_skills_enabled)
}

pub(super) async fn snapshot(
    admin: &AdminClient,
    host: &LocalHost,
    matrix: &Matrix,
    managed_nodes: &[DesktopNodeRecord],
    remote_skills_cache: &tokio::sync::Mutex<
        std::collections::HashMap<String, Vec<crate::matrix::MatrixRow>>,
    >,
) -> Result<Update, String> {
    let status = admin.status().await.ok();
    let mcp_enabled = status.as_ref().is_some_and(|s| s.mcp_enabled);
    let skills_enabled =
        effective_skills_enabled(status.as_ref().is_some_and(|s| s.skills_enabled), host);
    let mut caps = Vec::new();
    for plugin in admin.plugins().await.map_err(|e| e.to_string())? {
        if !matches!(plugin.state, PluginState::Active { .. }) {
            continue;
        }
        let Some(ui) = plugin.ui.filter(|ui| ui.nav_slot == "capability") else {
            continue;
        };
        if let Some(slot) = plugin.slots.iter().find(|s| s.cardinality == "exclusive") {
            caps.push(CapabilityPlugin {
                label: ui.label.unwrap_or(plugin.name),
                plugin_id: plugin.id,
                slot: slot.slot.clone(),
                layout: PageLayout::MasterDetail,
            });
        }
    }
    if mcp_enabled && !caps.iter().any(|c| c.slot == "mcp") {
        caps.push(CapabilityPlugin {
            label: "MCP 工具".into(),
            plugin_id: BUILTIN_MCP_HUB_ID.into(),
            slot: "mcp".into(),
            layout: PageLayout::MasterDetail,
        });
    }
    if skills_enabled {
        let id = host
            .skills_hub()
            .unwrap_or_else(|| "skills-hub".to_string());
        caps.push(CapabilityPlugin {
            label: "技能库".into(),
            plugin_id: id,
            slot: "skills".into(),
            layout: PageLayout::MasterDetail,
        });
    }
    let agents = host.agent_ids();
    let mut rows = matrix.rows().await.map_err(|e| e.to_string())?;
    if mcp_enabled && !rows.iter().any(|r| r.capability == Capability::Mcp) {
        let settings = admin
            .settings(BUILTIN_MCP_HUB_ID, crate::matrix::MODULE)
            .await
            .unwrap_or_else(|_| serde_json::json!({}));
        let peers = peer_display_pairs(&admin.peers().await.unwrap_or_default());
        rows.extend(crate::matrix::rows_with_peers(
            Capability::Mcp,
            BUILTIN_MCP_HUB_ID,
            &settings,
            &peers,
        ));
    }
    if !skills_enabled {
        rows.retain(|r| r.capability != Capability::Skills);
    }
    let remote_skills = fetch_remote_node_skills_cached(managed_nodes, remote_skills_cache).await;
    rows.extend(remote_skills);
    Ok(Update::Snapshot(caps, rows, agents))
}

/// Synthesize detailed `/v1/models`-equivalent model items locally when no unrestricted cached
/// inference API key is available yet, honoring enabled filters, provider attribution,
/// `{provider_id}/{model_id}` collision disambiguation, reasoning efforts, and global context cap.
pub(super) fn synthesize_detailed_models(
    provider_models: &ProviderModelsResponse,
    router_settings: &serde_json::Value,
    model_policy: &ModelPolicyDto,
) -> Vec<InferenceModelItem> {
    let mut pm_by_provider_model: BTreeMap<
        (&str, &str),
        (&str, &str, &str, &zenpie_api::ProviderModelItem),
    > = BTreeMap::new();
    let mut pm_by_bare: BTreeMap<&str, Vec<(&str, &str, &str, &zenpie_api::ProviderModelItem)>> =
        BTreeMap::new();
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
            if !item.enabled || item.id.trim().is_empty() {
                continue;
            }
            let mid = item.id.as_str();
            *enabled_provider_count.entry(mid).or_insert(0) += 1;
            pm_by_provider_model.insert(
                (entry.provider_id.as_str(), mid),
                (
                    entry.plugin_id.as_str(),
                    entry.provider_id.as_str(),
                    lbl,
                    item,
                ),
            );
            pm_by_bare.entry(mid).or_default().push((
                entry.plugin_id.as_str(),
                entry.provider_id.as_str(),
                lbl,
                item,
            ));
        }
    }

    let mut route_candidates: BTreeMap<String, Vec<(String, String, String)>> = BTreeMap::new();
    if let Some(routes) = router_settings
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

    let (_, ordered_ids) =
        crate::agent_sync::available_agent_models(router_settings, provider_models);
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();

    for id in ordered_ids {
        let id = id.trim().to_string();
        if id.is_empty() || !seen.insert(id.clone()) {
            continue;
        }
        let mut providers = Vec::new();
        let mut efforts = Vec::new();
        let mut default_effort: Option<String> = None;
        let mut limit: Option<ProviderModelLimit> = None;

        if let Some((prefix, rest)) = id.split_once('/')
            && let Some((plugin, prov, lbl, item)) = pm_by_provider_model.get(&(prefix, rest))
        {
            providers.push(ModelProviderOrigin {
                plugin: (*plugin).to_string(),
                provider: (*prov).to_string(),
                label: (*lbl).to_string(),
            });
            efforts.extend(item.reasoning_efforts.iter().cloned());
            default_effort = item.default_reasoning_effort.clone();
            limit = cap_limit(item.limit.as_ref());
        } else if let Some(cands) = route_candidates.get(&id) {
            for (plugin, prov, up_model) in cands {
                if let Some((pm_plugin, pm_prov, lbl, item)) =
                    pm_by_provider_model.get(&(prov.as_str(), up_model.as_str()))
                {
                    let origin = ModelProviderOrigin {
                        plugin: if plugin.is_empty() {
                            (*pm_plugin).to_string()
                        } else {
                            plugin.clone()
                        },
                        provider: (*pm_prov).to_string(),
                        label: (*lbl).to_string(),
                    };
                    if !providers.contains(&origin) {
                        providers.push(origin);
                    }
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
            for (plugin, prov, lbl, item) in matches {
                let origin = ModelProviderOrigin {
                    plugin: (*plugin).to_string(),
                    provider: (*prov).to_string(),
                    label: (*lbl).to_string(),
                };
                if !providers.contains(&origin) {
                    providers.push(origin);
                }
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
            providers,
            reasoning_efforts: normalize_effort_list(&efforts),
            default_reasoning_effort: default_effort,
            limit,
            ..InferenceModelItem::default()
        });
    }

    // Disambiguate colliding enabled models exposed by 2+ providers (`{provider_id}/{model_id}`).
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
            if !item.enabled || item.id.trim().is_empty() {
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
                providers: vec![ModelProviderOrigin {
                    plugin: entry.plugin_id.clone(),
                    provider: entry.provider_id.clone(),
                    label: lbl.clone(),
                }],
                reasoning_efforts: normalize_effort_list(&item.reasoning_efforts),
                default_reasoning_effort: item.default_reasoning_effort.clone(),
                limit: cap_limit(item.limit.as_ref()),
                ..InferenceModelItem::default()
            });
        }
    }

    out
}

pub(super) struct DetailedModelsFetchCtx<'a> {
    pub(super) admin: &'a AdminClient,
    pub(super) host: &'a LocalHost,
    pub(super) data_dir: &'a Path,
    pub(super) inference_url: &'a str,
    pub(super) api_keys: &'a [KeySummary],
    pub(super) provider_models: &'a ProviderModelsResponse,
    pub(super) router_settings: &'a serde_json::Value,
    pub(super) model_policy: &'a ModelPolicyDto,
}

/// Fetch live `/v1/models` detailed metadata using an existing cached unrestricted API key when
/// available (without minting new keys), falling back to local synthesis from gateway snapshots.
pub(super) async fn fetch_detailed_models(
    ctx: DetailedModelsFetchCtx<'_>,
) -> Vec<InferenceModelItem> {
    let DetailedModelsFetchCtx {
        admin,
        host,
        data_dir,
        inference_url,
        api_keys,
        provider_models,
        router_settings,
        model_policy,
    } = ctx;
    let mut candidate_agents = vec!["desktop".to_string()];
    for id in host.agent_ids() {
        if !candidate_agents.contains(&id) {
            candidate_agents.push(id);
        }
    }
    let store = AgentKeyStore::in_data_dir(data_dir);
    let keys_snapshot = api_keys.to_vec();
    let per_agent_caps = model_policy.per_agent_max_context_tokens.clone();
    let cached_secret = tokio::task::spawn_blocking(move || {
        for agent_id in candidate_agents {
            if per_agent_caps.contains_key(&agent_id) {
                // Skip keys that carry an agent-specific context cap so global catalog isn't narrowed.
                continue;
            }
            if let Ok(Some((key_id, secret))) = store.get(&agent_id)
                && keys_snapshot.iter().any(|k| {
                    k.id == key_id
                        && k.allowed_zones.is_empty()
                        && k.allowed_envs.is_empty()
                        && k.profile.is_none()
                })
            {
                return Some(secret);
            }
        }
        None
    })
    .await
    .ok()
    .flatten();

    if let Some(secret) = cached_secret
        && let Ok(mut items) = admin
            .inference_models_detailed(inference_url, &secret)
            .await
    {
        for item in &mut items {
            item.reasoning_efforts = normalize_effort_list(&item.reasoning_efforts);
            if let Some(lim) = &mut item.limit {
                let (context, output) = crate::agent_sync::cap_model_limits(
                    Some(model_policy),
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

    synthesize_detailed_models(provider_models, router_settings, model_policy)
}
