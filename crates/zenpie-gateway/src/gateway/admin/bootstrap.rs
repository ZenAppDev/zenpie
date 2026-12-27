use std::sync::Arc;

use crate::gateway::Query;
use axum::extract::State;
use deser::Deserialize;
use zenpie_api::{PluginState, UsageSummaryQuery, WorkspaceBootstrapDto, WorkspaceMonitorDto};
use zenpie_host::Slot;
use zenpie_x::json::Value;

use super::config_routes::{
    get_model_policy, get_network, get_pipeline, get_protocol, get_router, get_web_search_policy,
    list_log_files, list_zone_profiles, logs, requests_inflight, router_status,
    storage_stats_cached,
};
use super::keys::{keypools, list_admin_keys, list_api_keys};
use super::providers::list_providers;
use crate::gateway::Json;
use crate::gateway::{
    Shared, mcp_servers, pipeline, provider_models, remote_agent, sync, tools_reflect,
};

#[derive(Debug, Default, Deserialize)]
pub(super) struct WorkspaceQuery {
    #[deser(default)]
    range: Option<String>,
    #[deser(default)]
    tz_offset_mins: Option<i32>,
}

fn active_slot_plugin_id(plugins: &[zenpie_api::PluginInfo], slot_name: &str) -> Option<String> {
    plugins
        .iter()
        .find(|p| {
            matches!(p.state, PluginState::Active { .. })
                && p.slots.iter().any(|sl| sl.slot == slot_name)
        })
        .map(|p| p.id.clone())
}

pub(super) async fn workspace_bootstrap(
    State(s): State<Arc<Shared>>,
    Query(q): Query<WorkspaceQuery>,
) -> Json<WorkspaceBootstrapDto> {
    let mut status = s.status_snapshot();
    let plugins = s.plugin_infos();
    status.skills_enabled = status.skills_enabled
        || plugins.iter().any(|p| {
            matches!(p.state, PluginState::Active { .. })
                && p.slots.iter().any(|sl| sl.slot == "skills")
        });
    let active_mcp = active_slot_plugin_id(&plugins, "mcp");
    let active_router = active_slot_plugin_id(&plugins, "router")
        .or_else(|| s.bus.active(Slot::Router).map(|r| r.plugin_id));
    let summary_query = UsageSummaryQuery {
        range: q.range.or_else(|| Some("today".into())),
        tz_offset_mins: q.tz_offset_mins,
        ..UsageSummaryQuery::default()
    };

    let (
        (keypools_res, providers_val, pm_val, ws_val, mcp_srv_res, mcp_tools_val),
        (router_cfg_val, router_st_val, api_keys_val, admin_keys_val, zones_val, model_pol_val),
        (net_res, pipeline_val, protocol_val, storage_val, sync_res, inflight_val),
        (logs_val, log_files_val, agent_rules_res, agent_policies_res, traces_val),
        (usage_status, usage_summary, usage_budget, flow_metrics),
    ) = tokio::join!(
        async {
            let active = provider_models::active_provider_plugins(&s);
            let cfg = s.config();
            let pm = s.provider_models.snapshot_for_active_plugins(
                zenpie_x::now_unix_secs(),
                &cfg,
                &active,
            );
            tokio::join!(
                keypools(State(Arc::clone(&s))),
                list_providers(State(Arc::clone(&s))),
                async { pm },
                get_web_search_policy(State(Arc::clone(&s))),
                mcp_servers::list_servers(State(Arc::clone(&s))),
                tools_reflect::list_reflected_tools(State(Arc::clone(&s))),
            )
        },
        async {
            tokio::join!(
                get_router(State(Arc::clone(&s))),
                router_status(State(Arc::clone(&s))),
                list_api_keys(State(Arc::clone(&s))),
                list_admin_keys(State(Arc::clone(&s))),
                list_zone_profiles(State(Arc::clone(&s))),
                get_model_policy(State(Arc::clone(&s))),
            )
        },
        async {
            tokio::join!(
                get_network(State(Arc::clone(&s))),
                get_pipeline(State(Arc::clone(&s))),
                get_protocol(State(Arc::clone(&s))),
                storage_stats_cached(&s),
                sync::sync_status(&s),
                requests_inflight(State(Arc::clone(&s))),
            )
        },
        async {
            tokio::join!(
                logs(State(Arc::clone(&s))),
                list_log_files(State(Arc::clone(&s))),
                remote_agent::get_agent_rules(State(Arc::clone(&s))),
                remote_agent::get_agent_policies(State(Arc::clone(&s))),
                async {
                    let mut list =
                        pipeline::usage_plugin::usage_list_request_traces(&s, None, 120).await;
                    list.retain(|t| t.via.is_empty());
                    list.truncate(60);
                    list
                },
            )
        },
        async {
            tokio::join!(
                pipeline::usage_plugin::usage_status(&s),
                pipeline::usage_plugin::usage_summary(&s, summary_query),
                pipeline::usage_plugin::usage_budget(&s, q.tz_offset_mins),
                pipeline::usage_plugin::usage_flow_metrics(&s, Some(90)),
            )
        },
    );

    let cfg = s.config();
    let mcp_settings = active_mcp
        .as_deref()
        .map(|id| crate::gateway::state::synthesize_router_settings(&cfg, &s.bus, id, "default"))
        .unwrap_or(Value::Null);
    let router_settings = active_router
        .as_deref()
        .map(|id| crate::gateway::state::synthesize_router_settings(&cfg, &s.bus, id, "default"))
        .unwrap_or(Value::Null);
    let custom_pid = providers_val
        .0
        .iter()
        .find(|c| c.supports_custom_instances)
        .map(|c| c.plugin_id.as_str())
        .or_else(|| {
            plugins
                .iter()
                .find(|p| {
                    matches!(p.state, PluginState::Active { .. })
                        && p.capabilities
                            .get("supports_custom_instances")
                            .and_then(Value::as_bool)
                            == Some(true)
                })
                .map(|p| p.id.as_str())
        });
    let provider_std_settings = custom_pid
        .map(|id| crate::gateway::state::synthesize_router_settings(&cfg, &s.bus, id, "default"))
        .unwrap_or(Value::Null);

    Json(WorkspaceBootstrapDto {
        status,
        plugins,
        keypools: keypools_res.map(|j| j.0).unwrap_or_default(),
        peers: s.list_peers(),
        providers: providers_val.0,
        provider_models: pm_val,
        web_search_policy: ws_val.0,
        mcp_servers: mcp_srv_res.map(|j| j.0).unwrap_or_default(),
        mcp_tools: mcp_tools_val.0,
        router_config: router_cfg_val.0,
        router_status: router_st_val.0,
        api_keys: api_keys_val.0,
        admin_keys: admin_keys_val.0,
        zone_profiles: zones_val.0,
        model_policy: model_pol_val.0,
        network_config: net_res.map(|j| j.0).unwrap_or_default(),
        pipeline: pipeline_val.0,
        protocol: protocol_val.0,
        storage: Some(storage_val),
        sync: sync_res.ok(),
        inflight: inflight_val.0,
        logs: logs_val.0,
        log_files: log_files_val.0,
        agent_rules: agent_rules_res.ok().map(|j| j.0),
        agent_policies: agent_policies_res.ok().map(|j| j.0),
        mcp_settings,
        router_settings,
        provider_std_settings,
        usage_status,
        usage_summary,
        usage_budget,
        flow_metrics,
        traces: traces_val,
        detailed_models: super::build_detailed_models(&s).await,
        agents: crate::gateway::agents::build_agent_rows(&s),
        agent_labels: crate::gateway::agents::build_agent_labels(&s),
        skill_meta: crate::gateway::matrix::load_skill_meta_from_disk(&s),
        ota: Some(s.ota.snapshot()),
        prefs: Some(crate::gateway::prefs::load_prefs_value(&s)),
        autostart: s.local_host_enabled.then(|| {
            zenpie_x::autostart::is_enabled(
                &crate::gateway::system::autostart_config_for_current_exe(),
            )
            .unwrap_or(false)
        }),
        cli_install: s
            .local_host_enabled
            .then(|| crate::gateway::system::cli_install::inspect(&s.dirs)),
        skills_count: crate::gateway::matrix::load_skill_meta_from_disk(&s).len(),
        catalog_icons: crate::gateway::lock(&s.catalog_icons_cache).clone(),
    })
}

pub(super) async fn workspace_monitor(
    State(s): State<Arc<Shared>>,
    Query(q): Query<WorkspaceQuery>,
) -> Json<WorkspaceMonitorDto> {
    let mut status = s.status_snapshot();
    status.skills_enabled = status.skills_enabled || s.has_active_slot(Slot::Skills);
    let summary_query = UsageSummaryQuery {
        range: q.range.or_else(|| Some("today".into())),
        tz_offset_mins: q.tz_offset_mins,
        ..UsageSummaryQuery::default()
    };
    let (
        keypools_res,
        logs_val,
        pipeline_val,
        inflight_val,
        traces_val,
        usage_status,
        usage_summary,
        usage_budget,
        flow_metrics,
    ) = tokio::join!(
        keypools(State(Arc::clone(&s))),
        logs(State(Arc::clone(&s))),
        get_pipeline(State(Arc::clone(&s))),
        requests_inflight(State(Arc::clone(&s))),
        async {
            let mut list = pipeline::usage_plugin::usage_list_request_traces(&s, None, 120).await;
            list.retain(|t| t.via.is_empty());
            list.truncate(60);
            list
        },
        pipeline::usage_plugin::usage_status(&s),
        pipeline::usage_plugin::usage_summary(&s, summary_query),
        pipeline::usage_plugin::usage_budget(&s, q.tz_offset_mins),
        pipeline::usage_plugin::usage_flow_metrics(&s, Some(90)),
    );
    Json(WorkspaceMonitorDto {
        status,
        keypools: keypools_res.map(|j| j.0).unwrap_or_default(),
        logs: logs_val.0,
        pipeline: pipeline_val.0,
        inflight: inflight_val.0,
        traces: traces_val,
        usage_status,
        usage_summary,
        usage_budget,
        flow_metrics,
        agents: crate::gateway::agents::build_agent_rows(&s),
        ota: Some(s.ota.snapshot()),
        skills_count: crate::gateway::matrix::load_skill_meta_from_disk(&s).len(),
    })
}
