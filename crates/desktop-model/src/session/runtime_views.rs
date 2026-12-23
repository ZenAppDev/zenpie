mod bootstrap;

use std::collections::BTreeSet;
use std::path::Path;
use std::sync::{Mutex, OnceLock, PoisonError};

pub(crate) use self::bootstrap::{apply_bootstrap_dto, apply_monitor_dto};

use tokio::sync::mpsc::UnboundedSender;
use zenpie_agent::LocalHost;
use zenpie_api::{
    ModelPolicyDto, PluginState, ProviderDescriptorInfo, ProviderModelsResponse, RequestTrace,
    UsageSummaryQuery, UsageTracesQuery,
};

use super::models::{
    DetailedModelsQuery, append_peer_models_from_info, fetch_detailed_models,
    synthesize_detailed_models_for_router,
};
use super::views::{active_mcp_plugin_id, fetch_plugin_ui};
use super::{LiveOverview, Update};
use crate::client::{AdminClient, InstanceConfig, InstanceManager};
use crate::federation::{DesktopNodeRecord, TraceRow, trace_row};

const TRACE_ROWS: usize = 60;

const TRACE_LINK_LOOKUPS: usize = 20;

fn default_usage_summary_query() -> UsageSummaryQuery {
    UsageSummaryQuery {
        range: Some("today".into()),
        ..UsageSummaryQuery::default()
    }
}

fn active_usage_summary_slot() -> &'static Mutex<UsageSummaryQuery> {
    static SLOT: OnceLock<Mutex<UsageSummaryQuery>> = OnceLock::new();
    SLOT.get_or_init(|| Mutex::new(default_usage_summary_query()))
}

fn active_usage_traces_slot() -> &'static Mutex<Option<UsageTracesQuery>> {
    static SLOT: OnceLock<Mutex<Option<UsageTracesQuery>>> = OnceLock::new();
    SLOT.get_or_init(|| Mutex::new(None))
}

pub(super) fn set_active_usage_summary_query(mut query: UsageSummaryQuery) {
    if query
        .range
        .as_deref()
        .map(str::trim)
        .is_none_or(str::is_empty)
    {
        query.range = Some("today".into());
    }
    *active_usage_summary_slot()
        .lock()
        .unwrap_or_else(PoisonError::into_inner) = query;
}

pub(super) fn active_usage_summary_query() -> UsageSummaryQuery {
    active_usage_summary_slot()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
}

pub(super) fn has_active_trace_filter(q: &UsageTracesQuery) -> bool {
    let non_empty =
        |opt: &Option<String>| opt.as_deref().map(str::trim).is_some_and(|s| !s.is_empty());
    non_empty(&q.request_id)
        || q.offset.is_some_and(|v| v > 0)
        || non_empty(&q.kind)
        || non_empty(&q.purpose)
        || non_empty(&q.purpose_tag)
        || non_empty(&q.billing_mode)
        || non_empty(&q.agent)
        || non_empty(&q.provider)
        || non_empty(&q.model)
        || non_empty(&q.route)
        || non_empty(&q.key_id)
        || non_empty(&q.session_id)
        || non_empty(&q.status_class)
        || non_empty(&q.status)
        || non_empty(&q.search)
}

pub(super) fn set_active_usage_traces_query(query: Option<UsageTracesQuery>) {
    *active_usage_traces_slot()
        .lock()
        .unwrap_or_else(PoisonError::into_inner) = query;
}

pub(super) fn active_usage_traces_query() -> Option<UsageTracesQuery> {
    active_usage_traces_slot()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
}

pub(super) async fn fetch_filtered_traces(
    admin: &AdminClient,
    query: &UsageTracesQuery,
) -> Vec<TraceRow> {
    let Ok(resp) = admin.usage_traces_query(query).await else {
        return Vec::new();
    };
    let Some(items) = resp.get("items").and_then(serde_json::Value::as_array) else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|item| zenpie_x::json::from_value::<RequestTrace>(item.clone()).ok())
        .map(|entry| trace_row(&entry, &[]))
        .collect()
}

pub async fn federated_traces(admin: &AdminClient, nodes: &[DesktopNodeRecord]) -> Vec<TraceRow> {
    let entries: Vec<_> = admin
        .requests(None, TRACE_ROWS * 2)
        .await
        .unwrap_or_default()
        .into_iter()
        .filter(|t| t.via.is_empty())
        .take(TRACE_ROWS)
        .collect();
    let any_forwarded = entries.iter().any(|e| {
        e.hops
            .iter()
            .any(|h| h.target == "peer" && h.status.is_some())
    });
    if !any_forwarded || nodes.is_empty() {
        return entries.iter().map(|e| trace_row(e, &[])).collect();
    }
    let mut remotes = InstanceManager::new();
    for n in nodes {
        let (Some(url), Some(key)) = (&n.admin_url, &n.admin_key) else {
            continue;
        };
        let client = admin.with_shared_http(url.as_str(), key.as_str());
        remotes.register_managed(
            InstanceConfig {
                id: n.id.clone(),
                name: n.name.clone(),
                zone: n.zone,
                env: n.env.clone(),
                inference_url: n.inference_url.clone(),
                admin_url: n.admin_url.clone(),
                is_local: false,
            },
            client,
        );
    }
    let remotes = std::sync::Arc::new(remotes);
    let mut lookups = 0;
    let mut join_set = tokio::task::JoinSet::new();
    for (idx, e) in entries.iter().enumerate() {
        let forwarded = e
            .hops
            .iter()
            .any(|h| h.target == "peer" && h.status.is_some());
        if forwarded && lookups < TRACE_LINK_LOOKUPS {
            lookups += 1;
            let req_id = e.request_id.clone();
            let remotes = std::sync::Arc::clone(&remotes);
            join_set.spawn(async move { (idx, remotes.trace_request(&req_id).await) });
        }
    }
    let mut linked_by_idx: Vec<Vec<crate::client::NodeTrace>> = vec![Vec::new(); entries.len()];
    while let Some(res) = join_set.join_next().await {
        if let Ok((idx, linked)) = res
            && let Some(slot) = linked_by_idx.get_mut(idx)
        {
            *slot = linked;
        }
    }
    entries
        .iter()
        .zip(&linked_by_idx)
        .map(|(e, linked)| trace_row(e, linked))
        .collect()
}

pub async fn push_traces(
    admin: &AdminClient,
    nodes: &[DesktopNodeRecord],
    tx: &UnboundedSender<Update>,
) {
    let _ = tx.send(Update::Traces(federated_traces(admin, nodes).await));
}

fn has_active_gateway_skills_plugin(plugins: &[zenpie_api::PluginInfo]) -> bool {
    plugins.iter().any(|p| {
        matches!(p.state, PluginState::Active { .. }) && p.slots.iter().any(|s| s.slot == "skills")
    })
}

pub fn build_live_overview(
    mut status: super::GatewayStatus,
    local_host: Option<&LocalHost>,
    active_gateway_skills: bool,
    pools: &[zenpie_api::PoolStatus],
) -> LiveOverview {
    status.skills_enabled = match local_host {
        Some(h) => h.active_skills_plugin().is_some(),
        None => status.skills_enabled || active_gateway_skills,
    };
    let key_count: usize = pools.iter().map(|p| p.keys.len()).sum();
    let healthy_keys: usize = pools
        .iter()
        .flat_map(|p| &p.keys)
        .filter(|k| k.health == "healthy")
        .count();
    LiveOverview {
        status,
        agent_count: local_host
            .map(|h| h.detected_agent_ids().len())
            .unwrap_or(0),
        pool_count: pools.len(),
        key_count,
        healthy_keys,
    }
}

pub async fn push_runtime_views(
    admin: &AdminClient,
    local_host: Option<&LocalHost>,
    data_dir: &Path,
    tx: &UnboundedSender<Update>,
) {
    let summary_query = active_usage_summary_query();
    if let Ok(Some(dto)) = admin
        .workspace_bootstrap(summary_query.range.as_deref(), summary_query.tz_offset_mins)
        .await
    {
        let _ = apply_bootstrap_dto(admin, local_host, data_dir, dto, tx).await;
        return;
    }
    let (
        (pools_res, peers_res, logs_res, plugins_res, status_res, caps_res, pm_res),
        (
            ws_res,
            mcp_srv_res,
            mcp_tools_res,
            router_cfg_res,
            router_st_res,
            api_keys_res,
            admin_keys_res,
        ),
        (
            zones_res,
            model_pol_res,
            net_res,
            pipeline_res,
            proto_res,
            stats_res,
            sync_res,
            inflight_res,
        ),
    ) = tokio::join!(
        async {
            tokio::join!(
                admin.keypools(),
                admin.peers(),
                admin.logs(),
                admin.plugins(),
                admin.status(),
                admin.provider_capabilities(),
                admin.provider_models(),
            )
        },
        async {
            tokio::join!(
                admin.web_search_policy(),
                admin.mcp_servers(),
                admin.mcp_tools(),
                admin.router_config(),
                admin.router_status(),
                admin.api_keys(),
                admin.admin_keys(),
            )
        },
        async {
            tokio::join!(
                admin.zone_profiles(),
                admin.model_policy(),
                admin.network_config(),
                admin.pipeline(),
                admin.protocol(),
                admin.storage_stats(),
                admin.sync_status(),
                admin.inflight_requests(),
            )
        },
    );

    if let Ok(inflight) = inflight_res {
        let _ = tx.send(Update::InFlightSnapshot(inflight));
    }

    let pools = pools_res.unwrap_or_default();
    let peers = peers_res.unwrap_or_default();
    let logs = logs_res.unwrap_or_default();
    let plugins = plugins_res.unwrap_or_default();
    let active_gateway_skills = has_active_gateway_skills_plugin(&plugins);
    let mut inference_url: Option<String> = None;
    if let Ok(status) = status_res {
        inference_url = Some(crate::federation::normalize_http_url(
            &status.inference_addr,
        ));
        let _ = tx.send(Update::Overview(build_live_overview(
            status,
            local_host,
            active_gateway_skills,
            &pools,
        )));
    }
    let _ = tx.send(Update::KeyPools(pools));
    let mut custom_instances_pid: Option<String> = None;
    let mut listed_provider_plugins: BTreeSet<String> = BTreeSet::new();
    if let Ok(caps) = caps_res {
        for cap in &caps {
            listed_provider_plugins.insert(cap.plugin_id.clone());
        }
        custom_instances_pid = caps
            .iter()
            .find(|c| c.supports_custom_instances)
            .map(|c| c.plugin_id.clone());
        let descriptors: Vec<ProviderDescriptorInfo> = caps
            .iter()
            .cloned()
            .map(ProviderDescriptorInfo::from)
            .collect();
        let _ = tx.send(Update::Providers(descriptors));
        let _ = tx.send(Update::ProviderCapabilities(caps));
    } else if let Ok(providers) = admin.providers().await {
        let _ = tx.send(Update::Providers(providers));
    }
    let provider_models = match pm_res {
        Ok(models) => {
            let _ = tx.send(Update::ProviderModels(models.clone()));
            models
        }
        Err(_) => ProviderModelsResponse::default(),
    };
    if let Ok(policy) = ws_res {
        let _ = tx.send(Update::WebSearchPolicy(policy));
    }
    if let Ok(servers) = mcp_srv_res {
        let _ = tx.send(Update::McpServers(servers));
    }
    if let Ok(reflected) = mcp_tools_res {
        let _ = tx.send(Update::ReflectedTools(reflected.tools));
    }
    let active_mcp = active_mcp_plugin_id(&plugins);
    let active_skills = local_host
        .and_then(|h| h.active_skills_plugin())
        .or_else(|| {
            plugins
                .iter()
                .find(|p| {
                    matches!(p.state, PluginState::Active { .. })
                        && p.slots.iter().any(|s| s.slot == "skills")
                })
                .map(|p| p.id.clone())
        });
    let router_cfg_opt = router_cfg_res.ok();
    if let Some(router_cfg) = &router_cfg_opt {
        let _ = tx.send(Update::RouterConfig(router_cfg.clone()));
    }
    let status_router_pid = match router_st_res {
        Ok(router_status) => {
            let pid = router_status
                .plugin_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let _ = tx.send(Update::RouterStatus(router_status));
            pid
        }
        Err(_) => None,
    };
    let active_router_id = plugins
        .iter()
        .find(|p| {
            matches!(p.state, PluginState::Active { .. })
                && p.slots.iter().any(|s| s.slot == "router")
        })
        .map(|p| p.id.as_str())
        .or(status_router_pid.as_deref());
    let router_active = active_router_id.is_some();

    let (mcp_settings_res, router_settings_res) = tokio::join!(
        async {
            match active_mcp.as_deref() {
                Some(mcp_id) => Some(admin.settings(mcp_id, "default").await),
                None => None,
            }
        },
        async {
            match active_router_id {
                Some(active_router) => Some(admin.settings(active_router, "default").await),
                None => None,
            }
        },
    );
    match mcp_settings_res {
        Some(Ok(mcp_settings)) => {
            let _ = tx.send(Update::McpSettings(mcp_settings));
        }
        Some(Err(_)) => {}
        None => {
            let _ = tx.send(Update::McpSettings(serde_json::Value::Null));
        }
    }
    let router_settings = match router_settings_res {
        Some(Ok(val)) if val.as_object().is_some_and(|o| !o.is_empty()) => val,
        Some(Ok(val)) => router_cfg_opt
            .as_ref()
            .and_then(|c| zenpie_x::json::to_value(c).ok())
            .unwrap_or(val),
        Some(Err(_)) => router_cfg_opt
            .as_ref()
            .and_then(|c| zenpie_x::json::to_value(c).ok())
            .unwrap_or(serde_json::Value::Null),
        None => serde_json::Value::Null,
    };
    let _ = tx.send(Update::RouterSettings(router_settings.clone()));
    let mut custom_pid = custom_instances_pid.or_else(|| {
        plugins
            .iter()
            .find(|p| {
                matches!(p.state, PluginState::Active { .. })
                    && p.capabilities
                        .get("supports_custom_instances")
                        .and_then(serde_json::Value::as_bool)
                        == Some(true)
            })
            .map(|p| p.id.clone())
    });
    if custom_pid.is_none() {
        for p in plugins.iter().filter(|p| {
            matches!(p.state, PluginState::Active { .. })
                && p.slots.iter().any(|s| s.slot == "provider")
                && !listed_provider_plugins.contains(&p.id)
        }) {
            let (desc, status_view, _) = fetch_plugin_ui(admin, local_host, &p.id).await;
            if let Some(desc) = desc {
                let supports_custom = crate::hub::describe_supports_custom_instances(&desc);
                let _ = tx.send(Update::PluginUiLoaded {
                    plugin_id: p.id.clone(),
                    describe: Some(desc),
                    status_view,
                    error: None,
                });
                if supports_custom {
                    custom_pid = Some(p.id.clone());
                    break;
                }
            }
        }
    }
    if let Some(std_plugin_id) = custom_pid.as_deref()
        && let Ok(std_settings) = admin.settings(std_plugin_id, "default").await
    {
        let _ = tx.send(Update::ProviderStdSettings(std_settings));
    }
    let _ = tx.send(Update::Peers(peers.clone()));
    let api_keys = match api_keys_res {
        Ok(mut keys) => {
            if local_host.is_some() {
                let store = crate::agent_sync::AgentKeyStore::in_data_dir(data_dir);
                if let Ok(pruned) =
                    crate::agent_sync::self_heal_duplicate_agent_api_keys(admin, &store, &keys)
                        .await
                    && pruned > 0
                    && let Ok(refreshed) = admin.api_keys().await
                {
                    keys = refreshed;
                }
            }
            let _ = tx.send(Update::ApiKeys(keys.clone()));
            keys
        }
        Err(_) => Vec::new(),
    };
    if let Ok(keys) = admin_keys_res {
        let _ = tx.send(Update::AdminKeys(keys));
    }
    if let Ok(profiles) = zones_res {
        let _ = tx.send(Update::ZoneProfiles(profiles));
    }
    let model_policy = match model_pol_res {
        Ok(policy) => {
            let _ = tx.send(Update::ModelPolicy(policy.clone()));
            policy
        }
        Err(_) => ModelPolicyDto::default(),
    };
    let detailed_models = if let Some(inf_url) = inference_url.as_deref() {
        fetch_detailed_models(DetailedModelsQuery {
            admin,
            local_host,
            data_dir,
            inference_url: inf_url,
            api_keys: &api_keys,
            peers: &peers,
            provider_models: &provider_models,
            router_settings: &router_settings,
            model_policy: &model_policy,
            router_active,
        })
        .await
    } else {
        let mut out = synthesize_detailed_models_for_router(
            &provider_models,
            &router_settings,
            &model_policy,
            router_active,
        );
        append_peer_models_from_info(&mut out, &peers);
        out
    };
    let _ = tx.send(Update::DetailedModels(detailed_models));
    if let Ok(net_cfg) = net_res {
        let _ = tx.send(Update::NetworkConfig(net_cfg));
    }
    let _ = tx.send(Update::Logs(logs));
    if let Ok(pipeline) = pipeline_res {
        let _ = tx.send(Update::Pipeline(pipeline));
    }
    let active_proto_pid = match proto_res {
        Ok(protocol) => {
            let pid = protocol
                .active_plugin
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty() && *s != "builtin")
                .map(str::to_string);
            let _ = tx.send(Update::Protocol(protocol));
            pid
        }
        Err(_) => None,
    };
    let base_url_for_meta = inference_url.as_deref().unwrap_or("http://127.0.0.1:3625");

    let (mcp_meta, skills_meta, proto_meta, custom_presets) = tokio::join!(
        async {
            match active_mcp.as_deref() {
                Some(pid) => super::plugin_ui::fetch_mcp_curated_meta(admin, local_host, pid).await,
                None => Default::default(),
            }
        },
        async {
            match active_skills.as_deref() {
                Some(pid) => {
                    super::plugin_ui::fetch_skills_curated_meta(admin, local_host, pid).await
                }
                None => Default::default(),
            }
        },
        async {
            match active_proto_pid.as_deref() {
                Some(pid) => {
                    super::plugin_ui::fetch_protocol_meta(admin, local_host, pid, base_url_for_meta)
                        .await
                }
                None => (None, None),
            }
        },
        async {
            match custom_pid.as_deref() {
                Some(pid) => {
                    super::plugin_ui::fetch_custom_provider_presets(admin, local_host, pid).await
                }
                None => None,
            }
        }
    );
    let _ = tx.send(Update::McpCuratedMeta {
        plugin_id: active_mcp,
        meta: mcp_meta,
    });
    let _ = tx.send(Update::SkillsCuratedMeta {
        plugin_id: active_skills,
        meta: skills_meta,
    });
    let _ = tx.send(Update::ProtocolMeta {
        plugin_id: active_proto_pid,
        catalog: proto_meta.0,
        snippets: proto_meta.1,
    });
    let _ = tx.send(Update::CustomProviderPresets {
        plugin_id: custom_pid,
        meta: custom_presets,
    });

    if let Ok(stats) = stats_res {
        let _ = tx.send(Update::Storage(stats));
    }
    if let Ok(sync) = sync_res {
        let _ = tx.send(Update::Sync(sync));
    }

    let summary_query = active_usage_summary_query();
    let (usage_status_res, usage_summary_res, usage_budget_res, flow_metrics_res) = tokio::join!(
        admin.usage_status(),
        admin.usage_summary_query(&summary_query),
        admin.usage_budget(summary_query.tz_offset_mins),
        admin.usage_flow_metrics(90),
    );
    if let Ok(st) = usage_status_res {
        let _ = tx.send(Update::UsageStatus(st));
    }
    if let Ok(sum) = usage_summary_res {
        let _ = tx.send(Update::UsageSummary(sum));
    }
    if let Ok(budget) = usage_budget_res {
        let _ = tx.send(Update::UsageBudget(Some(budget)));
    }
    if let Ok(fm) = flow_metrics_res {
        let _ = tx.send(Update::FlowMetrics(fm));
    }
}

pub async fn push_monitor_views(
    admin: &AdminClient,
    local_host: Option<&LocalHost>,
    nodes: &[DesktopNodeRecord],
    tx: &UnboundedSender<Update>,
) -> Option<BTreeSet<String>> {
    let summary_query = active_usage_summary_query();
    let traces_query = active_usage_traces_query();
    if traces_query.is_none()
        && nodes.is_empty()
        && let Ok(Some(dto)) = admin
            .workspace_monitor(summary_query.range.as_deref(), summary_query.tz_offset_mins)
            .await
    {
        return Some(apply_monitor_dto(local_host, dto, tx));
    }
    let (
        pools,
        logs,
        status,
        remote_plugins,
        pipeline,
        traces,
        inflight_res,
        usage_status_res,
        usage_summary_res,
        usage_budget_res,
        flow_metrics_res,
    ) = tokio::join!(
        admin.keypools(),
        admin.logs(),
        admin.status(),
        async {
            if local_host.is_none() {
                admin.plugins().await.ok()
            } else {
                None
            }
        },
        admin.pipeline(),
        async {
            match traces_query.as_ref() {
                Some(q) => fetch_filtered_traces(admin, q).await,
                None => federated_traces(admin, nodes).await,
            }
        },
        admin.inflight_requests(),
        admin.usage_status(),
        admin.usage_summary_query(&summary_query),
        admin.usage_budget(summary_query.tz_offset_mins),
        admin.usage_flow_metrics(90),
    );
    let active_gateway_skills = remote_plugins
        .as_deref()
        .is_some_and(has_active_gateway_skills_plugin);
    if let Ok(pools) = pools {
        if let Ok(status) = status {
            let _ = tx.send(Update::Overview(build_live_overview(
                status,
                local_host,
                active_gateway_skills,
                &pools,
            )));
        }
        let _ = tx.send(Update::KeyPools(pools));
    }
    if let Ok(logs) = logs {
        let _ = tx.send(Update::Logs(logs));
    }
    let active_ids = if let Ok(inflight) = inflight_res {
        let ids: BTreeSet<String> = inflight
            .iter()
            .filter(|f| !f.phase.is_terminal() && !f.request_id.trim().is_empty())
            .map(|f| f.request_id.clone())
            .collect();
        let _ = tx.send(Update::InFlightSnapshot(inflight));
        Some(ids)
    } else {
        None
    };
    let _ = tx.send(Update::Traces(traces));
    if let Ok(pipeline) = pipeline {
        let _ = tx.send(Update::Pipeline(pipeline));
    }
    if let Ok(st) = usage_status_res {
        let _ = tx.send(Update::UsageStatus(st));
    }
    if let Ok(sum) = usage_summary_res {
        let _ = tx.send(Update::UsageSummary(sum));
    }
    if let Ok(budget) = usage_budget_res {
        let _ = tx.send(Update::UsageBudget(Some(budget)));
    }
    if let Ok(fm) = flow_metrics_res {
        let _ = tx.send(Update::FlowMetrics(fm));
    }
    active_ids
}

pub async fn reconcile_inflight_snapshot(
    admin: &AdminClient,
    active_ids: &mut std::collections::BTreeSet<String>,
    tx: &UnboundedSender<Update>,
) {
    if let Ok(items) = admin.inflight_requests().await {
        active_ids.clear();
        active_ids.extend(
            items
                .iter()
                .filter(|f| !f.phase.is_terminal() && !f.request_id.trim().is_empty())
                .map(|f| f.request_id.clone()),
        );
        let _ = tx.send(Update::InFlightSnapshot(items));
    }
}

pub fn spawn_external_skills_scan(host: &std::sync::Arc<LocalHost>, tx: &UnboundedSender<Update>) {
    let host = std::sync::Arc::clone(host);
    let tx = tx.clone();
    let _ = tx.send(Update::ExternalSkillsLoading(true));
    tokio::spawn(async move {
        let res = tokio::task::spawn_blocking(move || host.scan_external_skills())
            .await
            .map_err(|e| e.to_string())
            .and_then(|r| r.map_err(|e| e.to_string()));
        match res {
            Ok(skills) => {
                let _ = tx.send(Update::ExternalSkills(skills));
            }
            Err(e) => {
                tracing::warn!(error = %e, "scan external global skills failed");
            }
        }
        let _ = tx.send(Update::ExternalSkillsLoading(false));
    });
}

#[cfg(test)]
mod tests {
    use zenpie_api::{NetworkZone, Status as GatewayStatus, WebSearchMode};

    use super::build_live_overview;

    #[test]
    fn build_live_overview_remote_skills_follows_remote_server_state() {
        let base_status = |skills_enabled: bool| GatewayStatus {
            version: "0.1.0".into(),
            instance_id: "inst_remote".into(),
            zone: NetworkZone::Intranet,
            federation_protocol_version: 1,
            inference_addr: "10.0.0.2:3625".into(),
            admin_addr: "10.0.0.2:3626".into(),
            uptime_secs: 10,
            safe_mode: false,
            revision: 1,
            mcp_enabled: false,
            skills_enabled,
            router_enabled: false,
            web_search_mode: WebSearchMode::Off,
            active_requests: 0,
            idle_secs: 0,
        };

        let ov_disabled = build_live_overview(base_status(false), None, false, &[]);
        assert!(
            !ov_disabled.status.skills_enabled,
            "remote server without skills plugin must not force skills_enabled = true"
        );

        let ov_plugin = build_live_overview(base_status(false), None, true, &[]);
        assert!(ov_plugin.status.skills_enabled);

        let ov_status = build_live_overview(base_status(true), None, false, &[]);
        assert!(ov_status.status.skills_enabled);
    }
}
