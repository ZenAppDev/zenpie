use std::collections::BTreeSet;
use std::path::Path;

use tokio::sync::mpsc::UnboundedSender;
use zenpie_agent::LocalHost;
use zenpie_api::{PluginState, ProviderDescriptorInfo, WorkspaceBootstrapDto, WorkspaceMonitorDto};

use super::super::models::{
    DetailedModelsQuery, append_peer_models_from_info, fetch_detailed_models,
    synthesize_detailed_models_for_router,
};
use super::super::views::{active_mcp_plugin_id, rules_snapshot_from_dto};
use super::{build_live_overview, has_active_gateway_skills_plugin};
use crate::client::AdminClient;
use crate::federation::trace_row;
use crate::session::Update;

pub(crate) async fn apply_bootstrap_dto(
    admin: &AdminClient,
    local_host: Option<&LocalHost>,
    data_dir: &Path,
    dto: WorkspaceBootstrapDto,
    tx: &UnboundedSender<Update>,
) -> (u64, String, BTreeSet<String>) {
    let revision = dto.status.revision;
    let version = dto.status.version.clone();
    let active_gateway_skills = has_active_gateway_skills_plugin(&dto.plugins);
    let active_ids: BTreeSet<String> = dto
        .inflight
        .iter()
        .filter(|f| !f.phase.is_terminal() && !f.request_id.trim().is_empty())
        .map(|f| f.request_id.clone())
        .collect();
    let _ = tx.send(Update::InFlightSnapshot(dto.inflight));
    let inference_url = crate::federation::normalize_http_url(&dto.status.inference_addr);
    let _ = tx.send(Update::Overview(build_live_overview(
        dto.status,
        local_host,
        active_gateway_skills,
        &dto.keypools,
    )));
    let _ = tx.send(Update::KeyPools(dto.keypools));

    let descriptors: Vec<ProviderDescriptorInfo> = dto
        .providers
        .iter()
        .cloned()
        .map(ProviderDescriptorInfo::from)
        .collect();
    let custom_pid = dto
        .providers
        .iter()
        .find(|c| c.supports_custom_instances)
        .map(|c| c.plugin_id.clone())
        .or_else(|| {
            dto.plugins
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
    let _ = tx.send(Update::Providers(descriptors));
    let _ = tx.send(Update::ProviderCapabilities(dto.providers));
    let _ = tx.send(Update::ProviderModels(dto.provider_models.clone()));
    let _ = tx.send(Update::WebSearchPolicy(dto.web_search_policy));
    let _ = tx.send(Update::McpServers(dto.mcp_servers));
    let _ = tx.send(Update::ReflectedTools(dto.mcp_tools.tools));
    let active_mcp = active_mcp_plugin_id(&dto.plugins);
    let active_skills = local_host
        .and_then(|h| h.active_skills_plugin())
        .or_else(|| {
            dto.plugins
                .iter()
                .find(|p| {
                    matches!(p.state, PluginState::Active { .. })
                        && p.slots.iter().any(|s| s.slot == "skills")
                })
                .map(|p| p.id.clone())
        });
    let router_active = dto.plugins.iter().any(|p| {
        matches!(p.state, PluginState::Active { .. }) && p.slots.iter().any(|s| s.slot == "router")
    }) || dto
        .router_status
        .plugin_id
        .as_deref()
        .is_some_and(|s| !s.trim().is_empty());
    let _ = tx.send(Update::RouterConfig(dto.router_config.clone()));
    let _ = tx.send(Update::RouterStatus(dto.router_status));
    let _ = tx.send(Update::McpSettings(dto.mcp_settings));
    let router_settings = if dto
        .router_settings
        .as_object()
        .is_some_and(|o| !o.is_empty())
    {
        dto.router_settings
    } else {
        zenpie_x::json::to_value_direct(&dto.router_config).unwrap_or(serde_json::Value::Null)
    };
    let _ = tx.send(Update::RouterSettings(router_settings.clone()));
    if !dto.provider_std_settings.is_null() {
        let _ = tx.send(Update::ProviderStdSettings(dto.provider_std_settings));
    }
    let mut api_keys = dto.api_keys;
    if local_host.is_some() {
        let store = crate::agent_sync::AgentKeyStore::in_data_dir(data_dir);
        if let Ok(pruned) =
            crate::agent_sync::self_heal_duplicate_agent_api_keys(admin, &store, &api_keys).await
            && pruned > 0
            && let Ok(refreshed) = admin.api_keys().await
        {
            api_keys = refreshed;
        }
    }
    let _ = tx.send(Update::Peers(dto.peers.clone()));
    let _ = tx.send(Update::ApiKeys(api_keys.clone()));
    let _ = tx.send(Update::AdminKeys(dto.admin_keys));
    let _ = tx.send(Update::ZoneProfiles(dto.zone_profiles));
    let _ = tx.send(Update::ModelPolicy(dto.model_policy.clone()));
    let _ = tx.send(Update::NetworkConfig(dto.network_config));
    let _ = tx.send(Update::Logs(dto.logs));
    let _ = tx.send(Update::LogFiles(dto.log_files));
    if let Some(rules) = dto.agent_rules {
        let _ = tx.send(Update::GlobalRules(rules_snapshot_from_dto(rules)));
    }
    let _ = tx.send(Update::Pipeline(dto.pipeline));
    let active_proto_pid = dto
        .protocol
        .active_plugin
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != "builtin")
        .map(str::to_string);
    let _ = tx.send(Update::Protocol(dto.protocol));
    if let Some(stats) = dto.storage {
        let _ = tx.send(Update::Storage(stats));
    }
    if let Some(sync) = dto.sync {
        let _ = tx.send(Update::Sync(sync));
    }
    if super::active_usage_traces_query().is_none() {
        let traces = dto
            .traces
            .iter()
            .map(|entry| trace_row(entry, &[]))
            .collect();
        let _ = tx.send(Update::Traces(traces));
    }

    if let Ok(st) = zenpie_x::json::from_value_direct(dto.usage_status) {
        let _ = tx.send(Update::UsageStatus(st));
    }
    if let Ok(sum) = zenpie_x::json::from_value_direct(dto.usage_summary) {
        let _ = tx.send(Update::UsageSummary(sum));
    }
    if let Ok(budget) = zenpie_x::json::from_value_direct(dto.usage_budget) {
        let _ = tx.send(Update::UsageBudget(Some(budget)));
    }
    if let Ok(fm) = zenpie_x::json::from_value_direct(dto.flow_metrics) {
        let _ = tx.send(Update::FlowMetrics(fm));
    }

    let detailed_models = if local_host.is_some() {
        fetch_detailed_models(DetailedModelsQuery {
            admin,
            local_host,
            data_dir,
            inference_url: &inference_url,
            api_keys: &api_keys,
            peers: &dto.peers,
            provider_models: &dto.provider_models,
            router_settings: &router_settings,
            model_policy: &dto.model_policy,
            router_active,
        })
        .await
    } else {
        let mut out = synthesize_detailed_models_for_router(
            &dto.provider_models,
            &router_settings,
            &dto.model_policy,
            router_active,
        );
        append_peer_models_from_info(&mut out, &dto.peers);
        out
    };
    let _ = tx.send(Update::DetailedModels(detailed_models));

    let (mcp_meta, skills_meta, proto_meta, custom_presets) = tokio::join!(
        async {
            match active_mcp.as_deref() {
                Some(pid) => {
                    crate::session::plugin_ui::fetch_mcp_curated_meta(admin, local_host, pid).await
                }
                None => Default::default(),
            }
        },
        async {
            match active_skills.as_deref() {
                Some(pid) => {
                    crate::session::plugin_ui::fetch_skills_curated_meta(admin, local_host, pid)
                        .await
                }
                None => Default::default(),
            }
        },
        async {
            match active_proto_pid.as_deref() {
                Some(pid) => {
                    crate::session::plugin_ui::fetch_protocol_meta(
                        admin,
                        local_host,
                        pid,
                        &inference_url,
                    )
                    .await
                }
                None => (None, None),
            }
        },
        async {
            match custom_pid.as_deref() {
                Some(pid) => {
                    crate::session::plugin_ui::fetch_custom_provider_presets(admin, local_host, pid)
                        .await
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

    (revision, version, active_ids)
}

pub(crate) fn apply_monitor_dto(
    local_host: Option<&LocalHost>,
    dto: WorkspaceMonitorDto,
    tx: &UnboundedSender<Update>,
) -> BTreeSet<String> {
    let active_ids: BTreeSet<String> = dto
        .inflight
        .iter()
        .filter(|f| !f.phase.is_terminal() && !f.request_id.trim().is_empty())
        .map(|f| f.request_id.clone())
        .collect();
    let active_gateway_skills = dto.status.skills_enabled;
    let _ = tx.send(Update::Overview(build_live_overview(
        dto.status,
        local_host,
        active_gateway_skills,
        &dto.keypools,
    )));
    let _ = tx.send(Update::KeyPools(dto.keypools));
    let _ = tx.send(Update::Logs(dto.logs));
    let _ = tx.send(Update::InFlightSnapshot(dto.inflight));
    if super::active_usage_traces_query().is_none() {
        let traces = dto
            .traces
            .iter()
            .map(|entry| trace_row(entry, &[]))
            .collect();
        let _ = tx.send(Update::Traces(traces));
    }
    let _ = tx.send(Update::Pipeline(dto.pipeline));
    if let Ok(st) = zenpie_x::json::from_value_direct(dto.usage_status) {
        let _ = tx.send(Update::UsageStatus(st));
    }
    if let Ok(sum) = zenpie_x::json::from_value_direct(dto.usage_summary) {
        let _ = tx.send(Update::UsageSummary(sum));
    }
    if let Ok(budget) = zenpie_x::json::from_value_direct(dto.usage_budget) {
        let _ = tx.send(Update::UsageBudget(Some(budget)));
    }
    if let Ok(fm) = zenpie_x::json::from_value_direct(dto.flow_metrics) {
        let _ = tx.send(Update::FlowMetrics(fm));
    }
    active_ids
}
