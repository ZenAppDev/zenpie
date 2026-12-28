use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use tokio::sync::mpsc::UnboundedSender;
use zenpie_api::{
    ProviderQuotaEntry, ProviderQuotaResponse, ProviderQuotaSnapshot, ProviderQuotaStatus,
    ProviderQuotaWindow, RefreshProviderQuotaRequest,
};

use super::Update;
use crate::client::AdminClient;

pub const QUOTA_CACHE_TTL: Duration = Duration::from_secs(zenpie_api::PROVIDER_QUOTA_TTL_SECS);
pub type QuotaFetchStamp = Arc<Mutex<Option<Instant>>>;
pub type QuotaEntryKey = (Option<String>, String, String);

fn last_quota_entries() -> &'static Mutex<BTreeMap<QuotaEntryKey, ProviderQuotaEntry>> {
    static CACHE: OnceLock<Mutex<BTreeMap<QuotaEntryKey, ProviderQuotaEntry>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(BTreeMap::new()))
}

fn non_empty_opt(raw: Option<&str>) -> Option<&str> {
    raw.map(str::trim).filter(|s| !s.is_empty())
}

pub fn clear_quota_entries() {
    last_quota_entries()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clear();
}

fn parse_reset_unix_secs(raw: &str) -> Option<u64> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(num) = trimmed.parse::<u64>() {
        return Some(if num > 10_000_000_000 {
            num / 1000
        } else {
            num
        });
    }
    zenpie_x::local_time::parse_rfc3339_unix_secs(trimmed)
}

fn window_is_exhausted(w: &ProviderQuotaWindow) -> bool {
    w.usage_percent.is_some_and(|p| p >= 99.9)
        || matches!((w.used, w.limit), (Some(u), Some(l)) if l > 0.0 && u >= l)
}

fn has_future_reset(snap: &ProviderQuotaSnapshot, now_unix_secs: u64) -> bool {
    snap.windows.iter().any(|w| {
        window_is_exhausted(w)
            && w.resets_at
                .as_deref()
                .and_then(parse_reset_unix_secs)
                .is_some_and(|ts| ts > now_unix_secs)
    })
}

fn status_indicates_rest(raw: Option<&str>) -> bool {
    non_empty_opt(raw).is_some_and(|s| {
        let lower = s.to_ascii_lowercase();
        ["cooldown", "rest", "exhaust", "limit", "suspend"]
            .iter()
            .any(|k| lower.contains(k))
    })
}

fn snapshot_in_active_cooldown(snap: &ProviderQuotaSnapshot, now_unix_secs: u64) -> bool {
    has_future_reset(snap, now_unix_secs)
        || (snap.healthy == Some(false) && non_empty_opt(snap.warning.as_deref()).is_some())
        || status_indicates_rest(snap.account_status.as_deref())
}

fn preserve_native_units(prev: &ProviderQuotaSnapshot, next: &mut ProviderQuotaSnapshot) {
    macro_rules! fill_str {
        ($($f:ident),* $(,)?) => {
            $(if non_empty_opt(next.$f.as_deref()).is_none() { next.$f = prev.$f.clone(); })*
        };
    }
    fill_str!(currency, unit, plan, tier, label);
    for win in &mut next.windows {
        if non_empty_opt(win.unit.as_deref()).is_none()
            && let Some(prev_win) = prev.windows.iter().find(|p| p.name == win.name)
        {
            win.unit = prev_win.unit.clone();
        }
    }
}

fn snapshot_confirms_recovery(snap: &ProviderQuotaSnapshot) -> bool {
    snap.healthy != Some(false)
        && non_empty_opt(snap.warning.as_deref()).is_none()
        && !status_indicates_rest(snap.account_status.as_deref())
        && !snap.windows.is_empty()
        && snap.windows.iter().all(|w| !window_is_exhausted(w))
}

pub fn reconcile_quota_response(
    prev: &BTreeMap<QuotaEntryKey, ProviderQuotaEntry>,
    mut incoming: ProviderQuotaResponse,
    now_unix_secs: u64,
    force: bool,
) -> ProviderQuotaResponse {
    for entry in &mut incoming.entries {
        let Some(old_quota) = prev
            .get(&(
                entry.node_id.clone(),
                entry.plugin_id.clone(),
                entry.provider_id.clone(),
            ))
            .and_then(|o| o.quota.as_ref())
        else {
            continue;
        };
        match entry.quota.as_mut() {
            Some(new_quota) => {
                preserve_native_units(old_quota, new_quota);
                if !force
                    && snapshot_in_active_cooldown(old_quota, now_unix_secs)
                    && !snapshot_confirms_recovery(new_quota)
                {
                    if new_quota.healthy.is_none() || new_quota.healthy == Some(true) {
                        new_quota.healthy = old_quota.healthy;
                    }
                    if non_empty_opt(new_quota.warning.as_deref()).is_none() {
                        new_quota.warning = old_quota.warning.clone();
                    }
                    if non_empty_opt(new_quota.account_status.as_deref()).is_none() {
                        new_quota.account_status = old_quota.account_status.clone();
                    }
                    if new_quota.windows.is_empty() && has_future_reset(old_quota, now_unix_secs) {
                        new_quota.windows = old_quota.windows.clone();
                    }
                }
            }
            None if !force
                && (entry.status == ProviderQuotaStatus::Error
                    || snapshot_in_active_cooldown(old_quota, now_unix_secs)) =>
            {
                entry.quota = Some(old_quota.clone());
            }
            None => {}
        }
    }
    incoming
}

fn reconcile_with_cache(incoming: ProviderQuotaResponse, force: bool) -> ProviderQuotaResponse {
    let now = if incoming.fetched_at > 0 {
        incoming.fetched_at
    } else {
        zenpie_x::now_unix_secs()
    };
    let mut cache = last_quota_entries()
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let reconciled = reconcile_quota_response(&cache, incoming, now, force);
    for entry in &reconciled.entries {
        cache.insert(
            (
                entry.node_id.clone(),
                entry.plugin_id.clone(),
                entry.provider_id.clone(),
            ),
            entry.clone(),
        );
    }
    reconciled
}

pub fn is_quota_cache_fresh(last_fetched: Option<Instant>, now: Instant, ttl: Duration) -> bool {
    last_fetched.is_some_and(|ts| now.saturating_duration_since(ts) < ttl)
}

pub fn should_fetch_quotas(
    last_fetched: Option<Instant>,
    now: Instant,
    ttl: Duration,
    force: bool,
) -> bool {
    force || !is_quota_cache_fresh(last_fetched, now, ttl)
}

pub fn mark_quota_fetched(stamp: &QuotaFetchStamp, at: Instant) {
    if let Ok(mut guard) = stamp.lock() {
        *guard = Some(at);
    }
}

pub fn invalidate_quota_stamp(stamp: &QuotaFetchStamp) {
    if let Ok(mut guard) = stamp.lock() {
        *guard = None;
    }
}

static QUOTA_REQ_SEQ: AtomicU64 = AtomicU64::new(1);

struct QuotaInFlightGuard {
    in_flight: Arc<AtomicU64>,
    req_seq: u64,
    expected_gen: u64,
    workspace_gen: Arc<AtomicU64>,
    tx: UnboundedSender<Update>,
}

impl Drop for QuotaInFlightGuard {
    fn drop(&mut self) {
        if self
            .in_flight
            .compare_exchange(self.req_seq, 0, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
            && self.workspace_gen.load(Ordering::Acquire) == self.expected_gen
        {
            let _ = self.tx.send(Update::ProviderQuotasLoading(false));
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub fn spawn_quota_refresh(
    admin: AdminClient,
    tx: UnboundedSender<Update>,
    in_flight: Arc<AtomicU64>,
    stamp: QuotaFetchStamp,
    fence: (Arc<AtomicU64>, u64),
    force: bool,
    show_loading: bool,
    include_remotes: bool,
) -> bool {
    let (workspace_gen, expected_gen) = fence;
    let last = stamp.lock().ok().and_then(|g| *g);
    if !should_fetch_quotas(last, Instant::now(), QUOTA_CACHE_TTL, force) {
        if show_loading && workspace_gen.load(Ordering::Acquire) == expected_gen {
            let _ = tx.send(Update::ProviderQuotasLoading(false));
        }
        return false;
    }
    let req_seq = QUOTA_REQ_SEQ.fetch_add(1, Ordering::Relaxed);
    if !force {
        if in_flight
            .compare_exchange(0, req_seq, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return false;
        }
    } else {
        in_flight.store(req_seq, Ordering::Release);
    }
    if show_loading && workspace_gen.load(Ordering::Acquire) == expected_gen {
        let _ = tx.send(Update::ProviderQuotasLoading(true));
    }
    tokio::spawn(async move {
        let _guard = QuotaInFlightGuard {
            in_flight: Arc::clone(&in_flight),
            req_seq,
            expected_gen,
            workspace_gen: Arc::clone(&workspace_gen),
            tx: tx.clone(),
        };
        match admin
            .provider_quotas_configured_with_options(force, include_remotes)
            .await
        {
            Ok(resp)
                if workspace_gen.load(Ordering::Acquire) == expected_gen
                    && in_flight.load(Ordering::Acquire) == req_seq =>
            {
                let resp = reconcile_with_cache(resp, force);
                mark_quota_fetched(&stamp, Instant::now());
                let _ = tx.send(Update::ProviderQuotas(resp));
            }
            Err(e)
                if workspace_gen.load(Ordering::Acquire) == expected_gen
                    && in_flight.load(Ordering::Acquire) == req_seq =>
            {
                if force {
                    let _ = tx.send(Update::Error(format!("查询供应商配额失败：{e}")));
                } else {
                    tracing::debug!(error = %e, "background provider quota refresh failed");
                }
            }
            _ => {}
        }
    });
    true
}

struct SingleQuotaGuard {
    node_id: Option<String>,
    plugin_id: String,
    provider_id: String,
    expected_gen: u64,
    workspace_gen: Arc<AtomicU64>,
    tx: UnboundedSender<Update>,
}

impl Drop for SingleQuotaGuard {
    fn drop(&mut self) {
        if self.workspace_gen.load(Ordering::Acquire) == self.expected_gen {
            let _ = self.tx.send(Update::ProviderQuotaRefreshing {
                node_id: self.node_id.clone(),
                plugin_id: self.plugin_id.clone(),
                provider_id: self.provider_id.clone(),
                loading: false,
            });
        }
    }
}

pub fn spawn_single_quota_refresh(
    admin: AdminClient,
    tx: UnboundedSender<Update>,
    fence: (Arc<AtomicU64>, u64),
    node_id: Option<String>,
    plugin_id: String,
    provider_id: String,
) {
    let (workspace_gen, expected_gen) = fence;
    if workspace_gen.load(Ordering::Acquire) == expected_gen {
        let _ = tx.send(Update::ProviderQuotaRefreshing {
            node_id: node_id.clone(),
            plugin_id: plugin_id.clone(),
            provider_id: provider_id.clone(),
            loading: true,
        });
    }
    tokio::spawn(async move {
        let _guard = SingleQuotaGuard {
            node_id: node_id.clone(),
            plugin_id: plugin_id.clone(),
            provider_id: provider_id.clone(),
            expected_gen,
            workspace_gen: Arc::clone(&workspace_gen),
            tx: tx.clone(),
        };
        let req = RefreshProviderQuotaRequest {
            plugin_id: plugin_id.clone(),
            provider_id: provider_id.clone(),
            node_id,
        };
        match admin.refresh_provider_quota(&req).await {
            Ok(entry) if workspace_gen.load(Ordering::Acquire) == expected_gen => {
                let mut cache = last_quota_entries()
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner);
                let mut entry = entry;
                let key = (
                    entry.node_id.clone(),
                    entry.plugin_id.clone(),
                    entry.provider_id.clone(),
                );
                if let Some(old_quota) = cache.get(&key).and_then(|o| o.quota.as_ref())
                    && let Some(new_quota) = entry.quota.as_mut()
                {
                    preserve_native_units(old_quota, new_quota);
                }
                cache.insert(key, entry.clone());
                drop(cache);
                let _ = tx.send(Update::ProviderQuotaEntryUpdated(entry));
            }
            Err(e) if workspace_gen.load(Ordering::Acquire) == expected_gen => {
                let _ = tx.send(Update::Error(format!("刷新 {provider_id} 额度失败：{e}")));
            }
            _ => {}
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_entry(
        node_id: Option<&str>,
        unit: Option<&str>,
        currency: Option<&str>,
        warning: Option<&str>,
        healthy: Option<bool>,
    ) -> ProviderQuotaEntry {
        ProviderQuotaEntry {
            node_id: node_id.map(str::to_string),
            node_name: node_id.map(|n| format!("Node {n}")),
            plugin_id: "provider-openai".into(),
            provider_id: "openai".into(),
            label: "OpenAI".into(),
            status: ProviderQuotaStatus::Ok,
            fetched_at: 1_700_000_000,
            quota: Some(ProviderQuotaSnapshot {
                unit: unit.map(str::to_string),
                currency: currency.map(str::to_string),
                warning: warning.map(str::to_string),
                healthy,
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    #[test]
    fn reconcile_isolates_identical_provider_across_local_and_remote_nodes() {
        let mut prev = BTreeMap::new();
        prev.insert(
            (None, "provider-openai".into(), "openai".into()),
            make_entry(
                None,
                Some("USD"),
                Some("$"),
                Some("local cooldown"),
                Some(false),
            ),
        );
        prev.insert(
            (Some("hk".into()), "provider-openai".into(), "openai".into()),
            make_entry(Some("hk"), Some("CNY"), Some("¥"), None, Some(true)),
        );

        let incoming = ProviderQuotaResponse {
            fetched_at: 1_700_000_060,
            entries: vec![
                make_entry(None, None, None, None, Some(true)),
                make_entry(Some("hk"), None, None, None, Some(true)),
                make_entry(Some("us"), None, None, None, Some(true)),
            ],
            remote_nodes: Vec::new(),
        };

        let reconciled = reconcile_quota_response(&prev, incoming, 1_700_000_060, false);
        assert_eq!(reconciled.entries.len(), 3);

        // Local entry preserves local unit/currency and active cooldown warning.
        let local_q = reconciled.entries[0]
            .quota
            .as_ref()
            .expect("local quota present");
        assert_eq!(local_q.unit.as_deref(), Some("USD"));
        assert_eq!(local_q.currency.as_deref(), Some("$"));
        assert_eq!(local_q.warning.as_deref(), Some("local cooldown"));
        assert_eq!(local_q.healthy, Some(false));

        // HK remote entry preserves HK unit/currency and is NOT polluted by local cooldown.
        let hk_q = reconciled.entries[1]
            .quota
            .as_ref()
            .expect("hk quota present");
        assert_eq!(hk_q.unit.as_deref(), Some("CNY"));
        assert_eq!(hk_q.currency.as_deref(), Some("¥"));
        assert_eq!(hk_q.warning, None);
        assert_eq!(hk_q.healthy, Some(true));

        // US remote entry has no prior cache entry, so it stays clean.
        let us_q = reconciled.entries[2]
            .quota
            .as_ref()
            .expect("us quota present");
        assert_eq!(us_q.unit, None);
        assert_eq!(us_q.currency, None);
        assert_eq!(us_q.warning, None);
    }
}
