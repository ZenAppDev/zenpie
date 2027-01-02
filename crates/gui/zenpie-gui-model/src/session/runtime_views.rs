mod bootstrap;

use std::collections::HashSet;
use std::sync::{Mutex, OnceLock, PoisonError};

pub(crate) use self::bootstrap::{apply_bootstrap_dto, apply_monitor_dto};

use tokio::sync::mpsc::UnboundedSender;
use zenpie_api::{
    BudgetStatusDto, PluginState, RequestTrace, UsageSummaryDto, UsageSummaryQuery,
    UsageTracesQuery,
};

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

// Manual changes invalidate earlier requests immediately. Periodic refreshes may
// overlap, so only discard one after a newer response has actually been applied.
#[derive(Default)]
struct SummaryRequests {
    query: UsageSummaryQuery,
    issued: u64,
    applied: u64,
}

impl SummaryRequests {
    fn begin(&mut self, selection: Option<UsageSummaryQuery>) -> (u64, UsageSummaryQuery) {
        if let Some(query) = selection {
            self.query = query;
            self.applied = self.issued;
        }
        self.issued += 1;
        if self
            .query
            .range
            .as_deref()
            .is_none_or(|r| r.trim().is_empty())
        {
            self.query.range = Some("today".into());
        }
        let mut query = self.query.clone();
        query.tz_offset_mins.get_or_insert_with(desktop_offset);
        (self.issued, query)
    }

    fn accept(&mut self, request: u64, summary: &UsageSummaryDto) -> bool {
        if request <= self.applied
            || (!summary.range.is_empty() && self.query.range.as_deref() != Some(&summary.range))
        {
            return false;
        }
        self.applied = request;
        true
    }
}

pub(super) fn desktop_offset() -> i32 {
    zenpie_x::local_time::local_utc_offset_secs(zenpie_x::now_unix_secs() as i64) / 60
}

fn summary_requests() -> std::sync::MutexGuard<'static, SummaryRequests> {
    static SLOT: OnceLock<Mutex<SummaryRequests>> = OnceLock::new();
    SLOT.get_or_init(Default::default)
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

pub(super) fn begin_summary_query(
    selection: Option<UsageSummaryQuery>,
) -> (u64, UsageSummaryQuery) {
    summary_requests().begin(selection)
}

pub(super) fn publish_summary(
    request: u64,
    mut summary: UsageSummaryDto,
    budget: Option<BudgetStatusDto>,
    tx: &UnboundedSender<Update>,
) {
    let mut requests = summary_requests();
    if requests.accept(request, &summary) {
        // Older observers may omit the range. The accepted request identifies it.
        if summary.range.is_empty() {
            summary.range = requests.query.range.clone().unwrap_or_default();
        }
        let _ = tx.send(Update::UsageSummary(summary));
        if let Some(budget) = budget {
            let _ = tx.send(Update::UsageBudget(Some(budget)));
        }
    }
}

pub(super) fn invalidate_summary() {
    let mut requests = summary_requests();
    requests.applied = requests.issued;
}

fn active_usage_traces_slot() -> &'static Mutex<Option<UsageTracesQuery>> {
    static SLOT: OnceLock<Mutex<Option<UsageTracesQuery>>> = OnceLock::new();
    SLOT.get_or_init(|| Mutex::new(None))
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

pub(super) fn reset_active_usage_queries() {
    begin_summary_query(Some(default_usage_summary_query()));
    *active_usage_traces_slot()
        .lock()
        .unwrap_or_else(PoisonError::into_inner) = None;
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
    let Some(items) = resp.get("items").and_then(zenpie_x::json::Value::as_array) else {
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
        let client = AdminClient::for_remote(url.as_str(), key.as_str());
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
    active_gateway_skills: bool,
    pools: &[zenpie_api::PoolStatus],
) -> LiveOverview {
    status.skills_enabled = status.skills_enabled || active_gateway_skills;
    let key_count: usize = pools.iter().map(|p| p.keys.len()).sum();
    let healthy_keys: usize = pools
        .iter()
        .flat_map(|p| &p.keys)
        .filter(|k| k.health == "healthy")
        .count();
    LiveOverview {
        status,
        agent_count: 0,
        pool_count: pools.len(),
        key_count,
        healthy_keys,
    }
}

pub async fn push_runtime_views(admin: &AdminClient, tx: &UnboundedSender<Update>) {
    Box::pin(async move {
        let (request, summary_query) = begin_summary_query(None);
        let requested_at = std::time::Instant::now();
        if let Ok(dto) = admin
            .workspace_bootstrap(summary_query.range.as_deref(), summary_query.tz_offset_mins)
            .await
        {
            let _ = Box::pin(apply_bootstrap_dto(admin, dto, tx, request, requested_at)).await;
        }
    })
    .await
}

pub async fn push_monitor_views(
    admin: &AdminClient,
    nodes: &[DesktopNodeRecord],
    tx: &UnboundedSender<Update>,
) -> Option<HashSet<String>> {
    let (request, summary_query) = begin_summary_query(None);
    let traces_query = active_usage_traces_query();
    let requested_at = std::time::Instant::now();
    let dto = admin
        .workspace_monitor(summary_query.range.as_deref(), summary_query.tz_offset_mins)
        .await
        .ok()?;
    let need_peer_enrichment =
        traces_query.is_none() && !nodes.is_empty() && traces_have_forwarded_peer_hop(&dto.traces);
    let active_ids = apply_monitor_dto(dto, tx, request, requested_at);
    if let Some(q) = traces_query.as_ref() {
        let _ = tx.send(Update::Traces(fetch_filtered_traces(admin, q).await));
    } else if need_peer_enrichment {
        let _ = tx.send(Update::Traces(federated_traces(admin, nodes).await));
    }
    Some(active_ids)
}

pub async fn reconcile_inflight_snapshot(
    admin: &AdminClient,
    active_ids: &mut std::collections::HashSet<String>,
    tx: &UnboundedSender<Update>,
) {
    let requested_at = std::time::Instant::now();
    if let Ok(items) = admin.inflight_requests().await {
        active_ids.clear();
        active_ids.extend(
            items
                .iter()
                .filter(|f| !f.phase.is_terminal() && !f.request_id.trim().is_empty())
                .map(|f| f.request_id.clone()),
        );
        let _ = tx.send(Update::InFlightSnapshot {
            requested_at,
            items,
        });
    }
}

pub fn spawn_external_skills_scan(admin: &AdminClient, tx: &UnboundedSender<Update>) {
    let admin = admin.clone();
    let tx = tx.clone();
    let _ = tx.send(Update::ExternalSkillsLoading(true));
    tokio::spawn(async move {
        match admin.external_skills().await {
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
mod usage_tests {
    use super::*;

    #[test]
    fn late_refresh_cannot_replace_a_new_range_or_a_newer_refresh() {
        let mut requests = SummaryRequests::default();
        let today = UsageSummaryDto {
            range: "today".into(),
            ..Default::default()
        };
        let (first, query) = requests.begin(None);
        assert!(query.tz_offset_mins.is_some());
        let (week, _) = requests.begin(Some(UsageSummaryQuery {
            range: Some("7d".into()),
            ..Default::default()
        }));
        assert!(!requests.accept(first, &today));
        assert!(!requests.accept(week, &today));
        let (again, _) = requests.begin(Some(default_usage_summary_query()));
        assert!(!requests.accept(first, &today));
        let (refresh, _) = requests.begin(None);
        assert!(requests.accept(refresh, &today));
        assert!(!requests.accept(again, &today));
    }
}
