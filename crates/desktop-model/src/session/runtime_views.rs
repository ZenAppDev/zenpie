mod bootstrap;

use std::collections::BTreeSet;
use std::path::Path;
use std::sync::{Mutex, OnceLock, PoisonError};

pub(crate) use self::bootstrap::{apply_bootstrap_dto, apply_monitor_dto};

use tokio::sync::mpsc::UnboundedSender;
use zenpie_agent::LocalHost;
use zenpie_api::{PluginState, RequestTrace, UsageSummaryQuery, UsageTracesQuery};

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

pub(super) fn traces_have_forwarded_peer_hop(entries: &[RequestTrace]) -> bool {
    entries.iter().any(|e| {
        e.hops
            .iter()
            .any(|h| h.target == "peer" && h.status.is_some())
    })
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
    if !traces_have_forwarded_peer_hop(&entries) || nodes.is_empty() {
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
    if let Ok(dto) = admin
        .workspace_bootstrap(summary_query.range.as_deref(), summary_query.tz_offset_mins)
        .await
    {
        let _ = apply_bootstrap_dto(admin, local_host, data_dir, dto, tx).await;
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
    let dto = admin
        .workspace_monitor(summary_query.range.as_deref(), summary_query.tz_offset_mins)
        .await
        .ok()?;
    let need_peer_enrichment =
        traces_query.is_none() && !nodes.is_empty() && traces_have_forwarded_peer_hop(&dto.traces);
    let active_ids = apply_monitor_dto(local_host, dto, tx);
    if let Some(q) = traces_query.as_ref() {
        let _ = tx.send(Update::Traces(fetch_filtered_traces(admin, q).await));
    } else if need_peer_enrichment {
        let _ = tx.send(Update::Traces(federated_traces(admin, nodes).await));
    }
    Some(active_ids)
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
