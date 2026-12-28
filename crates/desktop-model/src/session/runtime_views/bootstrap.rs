use std::collections::BTreeSet;

use tokio::sync::mpsc::UnboundedSender;
use zenpie_api::{PluginState, ProviderDescriptorInfo, WorkspaceBootstrapDto, WorkspaceMonitorDto};

use super::super::views::{active_mcp_plugin_id, live_agent_row_from_dto, rules_snapshot_from_dto};
use super::{build_live_overview, has_active_gateway_skills_plugin};
use crate::client::AdminClient;
use crate::federation::trace_row;
use crate::session::Update;

struct BootstrapMetaTargets {
    active_mcp: Option<String>,
    active_skills: Option<String>,
    active_proto_pid: Option<String>,
    custom_pid: Option<String>,
    inference_url: String,
}

fn apply_bootstrap_sync(
    is_local: bool,
    dto: WorkspaceBootstrapDto,
    tx: &UnboundedSender<Update>,
) -> (u64, String, bool, BTreeSet<String>, BootstrapMetaTargets) {
    let revision = dto.status.revision;
    let version = dto.status.version.clone();
    let safe_mode = dto.status.safe_mode;
    let active_gateway_skills = has_active_gateway_skills_plugin(&dto.plugins);
    let active_ids: BTreeSet<String> = dto
        .inflight
        .iter()
        .filter(|f| !f.phase.is_terminal() && !f.request_id.trim().is_empty())
        .map(|f| f.request_id.clone())
        .collect();
    if !dto.agent_labels.is_empty() {
        crate::agent_labels::sync_from_api_entries(&dto.agent_labels);
    }
    if !dto.skill_meta.is_empty() {
        crate::skill_meta::sync_from_api_map(dto.skill_meta);
    }
    if !dto.catalog_icons.is_empty() {
        let _ = tx.send(Update::CatalogIcons(dto.catalog_icons));
    }
    if is_local {
        if let Some(ota) = dto.ota {
            let _ = tx.send(Update::Ota(crate::updater::ota_snapshot_from_dto(ota)));
        }
        if let Some(prefs_val) = dto.prefs
            && let Ok(prefs) = zenpie_x::json::from_value(prefs_val)
        {
            let _ = tx.send(Update::DesktopPrefs(prefs));
        }
        if let Some(autostart) = dto.autostart {
            let _ = tx.send(Update::Autostart(autostart));
        }
        if let Some(cli) = dto.cli_install {
            let _ = tx.send(Update::CliInstallInfo(cli));
        }
    }
    let _ = tx.send(Update::InFlightSnapshot(dto.inflight));
    let inference_url = crate::federation::normalize_http_url(&dto.status.inference_addr);
    let _ = tx.send(Update::Overview(build_live_overview(
        dto.status,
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
                            .and_then(zenpie_x::json::Value::as_bool)
                            == Some(true)
                })
                .map(|p| p.id.clone())
        });
    let _ = tx.send(Update::Providers(descriptors));
    let _ = tx.send(Update::ProviderCapabilities(dto.providers));
    let _ = tx.send(Update::ProviderModels(dto.provider_models));
    let _ = tx.send(Update::WebSearchPolicy(dto.web_search_policy));
    let _ = tx.send(Update::McpServers(dto.mcp_servers));
    let _ = tx.send(Update::ReflectedTools(dto.mcp_tools.tools));
    let active_mcp = active_mcp_plugin_id(&dto.plugins);
    let active_skills = dto
        .plugins
        .iter()
        .find(|p| {
            matches!(p.state, PluginState::Active { .. })
                && p.slots.iter().any(|s| s.slot == "skills")
        })
        .map(|p| p.id.clone());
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
        zenpie_x::json::to_value_direct(&dto.router_config).unwrap_or(zenpie_x::json::Value::Null)
    };
    let _ = tx.send(Update::RouterSettings(router_settings));
    if !dto.provider_std_settings.is_null() {
        let _ = tx.send(Update::ProviderStdSettings(dto.provider_std_settings));
    }
    let _ = tx.send(Update::Peers(dto.peers));
    let _ = tx.send(Update::ApiKeys(dto.api_keys));
    let _ = tx.send(Update::AdminKeys(dto.admin_keys));
    let _ = tx.send(Update::ZoneProfiles(dto.zone_profiles));
    let _ = tx.send(Update::ModelPolicy(dto.model_policy));
    let _ = tx.send(Update::NetworkConfig(dto.network_config));
    let _ = tx.send(Update::Logs(dto.logs));
    let _ = tx.send(Update::LogFiles(dto.log_files));
    if let Some(rules) = dto.agent_rules {
        let _ = tx.send(Update::GlobalRules(rules_snapshot_from_dto(rules)));
    }
    let rows: Vec<_> = dto
        .agents
        .into_iter()
        .map(live_agent_row_from_dto)
        .collect();
    if !rows.is_empty() {
        crate::agent_labels::sync_from_live_agent_rows(&rows);
    }
    let _ = tx.send(Update::Agents(rows));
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
    let _ = tx.send(Update::DetailedModels(dto.detailed_models));
    (
        revision,
        version,
        safe_mode,
        active_ids,
        BootstrapMetaTargets {
            active_mcp,
            active_skills,
            active_proto_pid,
            custom_pid,
            inference_url,
        },
    )
}

async fn fetch_bootstrap_curated_meta(
    admin: &AdminClient,
    targets: BootstrapMetaTargets,
    tx: &UnboundedSender<Update>,
) {
    let BootstrapMetaTargets {
        active_mcp,
        active_skills,
        active_proto_pid,
        custom_pid,
        inference_url,
    } = targets;
    let (mcp_meta, skills_meta, proto_meta, custom_presets) = tokio::join!(
        async {
            match active_mcp.as_deref() {
                Some(pid) => crate::session::plugin_ui::fetch_mcp_curated_meta(admin, pid).await,
                None => Default::default(),
            }
        },
        async {
            match active_skills.as_deref() {
                Some(pid) => crate::session::plugin_ui::fetch_skills_curated_meta(admin, pid).await,
                None => Default::default(),
            }
        },
        async {
            match active_proto_pid.as_deref() {
                Some(pid) => {
                    crate::session::plugin_ui::fetch_protocol_meta(admin, pid, &inference_url).await
                }
                None => (None, None),
            }
        },
        async {
            match custom_pid.as_deref() {
                Some(pid) => {
                    crate::session::plugin_ui::fetch_custom_provider_presets(admin, pid).await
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
}

pub(crate) async fn apply_bootstrap_dto(
    admin: &AdminClient,
    dto: WorkspaceBootstrapDto,
    tx: &UnboundedSender<Update>,
) -> (u64, String, bool, BTreeSet<String>) {
    let (revision, version, safe_mode, active_ids, targets) =
        apply_bootstrap_sync(admin.is_local(), dto, tx);
    fetch_bootstrap_curated_meta(admin, targets, tx).await;
    (revision, version, safe_mode, active_ids)
}

pub(crate) fn apply_monitor_dto(
    is_local: bool,
    dto: WorkspaceMonitorDto,
    tx: &UnboundedSender<Update>,
) -> BTreeSet<String> {
    let active_ids: BTreeSet<String> = dto
        .inflight
        .iter()
        .filter(|f| !f.phase.is_terminal() && !f.request_id.trim().is_empty())
        .map(|f| f.request_id.clone())
        .collect();
    if is_local && let Some(ota) = dto.ota {
        let _ = tx.send(Update::Ota(crate::updater::ota_snapshot_from_dto(ota)));
    }
    let rows: Vec<_> = dto
        .agents
        .into_iter()
        .map(live_agent_row_from_dto)
        .collect();
    if !rows.is_empty() {
        crate::agent_labels::sync_from_live_agent_rows(&rows);
    }
    let _ = tx.send(Update::Agents(rows));
    let active_gateway_skills = dto.status.skills_enabled;
    let _ = tx.send(Update::Overview(build_live_overview(
        dto.status,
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
