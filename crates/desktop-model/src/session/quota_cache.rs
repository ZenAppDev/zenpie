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
type QuotaEntryKey = (String, String);

fn last_quota_entries() -> &'static Mutex<BTreeMap<QuotaEntryKey, ProviderQuotaEntry>> {
    static CACHE: OnceLock<Mutex<BTreeMap<QuotaEntryKey, ProviderQuotaEntry>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(BTreeMap::new()))
}

fn non_empty_opt(raw: Option<&str>) -> Option<&str> {
    raw.map(str::trim).filter(|s| !s.is_empty())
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
    let bytes = trimmed.as_bytes();
    if bytes.len() < 19
        || bytes[4] != b'-'
        || bytes[7] != b'-'
        || bytes[13] != b':'
        || bytes[16] != b':'
    {
        return None;
    }
    let (year, month, day): (i64, u32, u32) = (
        trimmed.get(0..4)?.parse().ok()?,
        trimmed.get(5..7)?.parse().ok()?,
        trimmed.get(8..10)?.parse().ok()?,
    );
    let (hour, min, sec): (u64, u64, u64) = (
        trimmed.get(11..13)?.parse().ok()?,
        trimmed.get(14..16)?.parse().ok()?,
        trimmed.get(17..19)?.parse().ok()?,
    );
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || hour > 23 || min > 59 || sec > 60 {
        return None;
    }
    let (y, m) = if month <= 2 {
        (year - 1, month as i64 + 9)
    } else {
        (year, month as i64 - 3)
    };
    let (era, yoe) = (y.div_euclid(400), y.rem_euclid(400));
    let days =
        era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + (153 * m + 2) / 5 + day as i64 - 719_469;
    if days < 0 {
        return None;
    }
    let mut base = (days as u64) * 86_400 + hour * 3_600 + min * 60 + sec.min(59);
    let rest = &trimmed[19..];
    let tz_part = rest
        .strip_prefix('.')
        .map_or(rest, |s| s.trim_start_matches(|c: char| c.is_ascii_digit()));
    if let Some(sign) = tz_part.bytes().next().filter(|&b| matches!(b, b'+' | b'-')) {
        let digits = &tz_part[1..];
        let (hh, mm) = if let Some((h, m)) = digits.split_once(':') {
            (h.parse::<u64>().ok()?, m.parse::<u64>().ok()?)
        } else if digits.len() >= 4 {
            (
                digits[..2].parse::<u64>().ok()?,
                digits[2..4].parse::<u64>().ok()?,
            )
        } else {
            (0, 0)
        };
        let offset = hh * 3_600 + mm * 60;
        base = if sign == b'+' {
            base.saturating_sub(offset)
        } else {
            base.saturating_add(offset)
        };
    }
    Some(base)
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
            .get(&(entry.plugin_id.clone(), entry.provider_id.clone()))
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
            (entry.plugin_id.clone(), entry.provider_id.clone()),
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

struct QuotaInFlightGuard {
    in_flight: Arc<AtomicU64>,
    expected_gen: u64,
    workspace_gen: Arc<AtomicU64>,
    tx: UnboundedSender<Update>,
}

impl Drop for QuotaInFlightGuard {
    fn drop(&mut self) {
        if self.workspace_gen.load(Ordering::Acquire) == self.expected_gen {
            let _ = self.tx.send(Update::ProviderQuotasLoading(false));
        }
        let _ = self.in_flight.compare_exchange(
            self.expected_gen,
            0,
            Ordering::AcqRel,
            Ordering::Acquire,
        );
    }
}

pub fn spawn_quota_refresh(
    admin: AdminClient,
    tx: UnboundedSender<Update>,
    in_flight: Arc<AtomicU64>,
    stamp: QuotaFetchStamp,
    fence: (Arc<AtomicU64>, u64),
    force: bool,
    show_loading: bool,
) -> bool {
    let (workspace_gen, expected_gen) = fence;
    let last = stamp.lock().ok().and_then(|g| *g);
    if !should_fetch_quotas(last, Instant::now(), QUOTA_CACHE_TTL, force) {
        if show_loading && workspace_gen.load(Ordering::Acquire) == expected_gen {
            let _ = tx.send(Update::ProviderQuotasLoading(false));
        }
        return false;
    }
    if in_flight.swap(expected_gen, Ordering::AcqRel) == expected_gen && !force {
        return false;
    }
    if show_loading && workspace_gen.load(Ordering::Acquire) == expected_gen {
        let _ = tx.send(Update::ProviderQuotasLoading(true));
    }
    tokio::spawn(async move {
        let _guard = QuotaInFlightGuard {
            in_flight,
            expected_gen,
            workspace_gen: Arc::clone(&workspace_gen),
            tx: tx.clone(),
        };
        match admin.provider_quotas_configured_with_force(force).await {
            Ok(resp) if workspace_gen.load(Ordering::Acquire) == expected_gen => {
                let resp = reconcile_with_cache(resp, force);
                mark_quota_fetched(&stamp, Instant::now());
                let _ = tx.send(Update::ProviderQuotas(resp));
            }
            Err(e) if workspace_gen.load(Ordering::Acquire) == expected_gen => {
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
    plugin_id: String,
    provider_id: String,
) {
    let (workspace_gen, expected_gen) = fence;
    if workspace_gen.load(Ordering::Acquire) == expected_gen {
        let _ = tx.send(Update::ProviderQuotaRefreshing {
            plugin_id: plugin_id.clone(),
            provider_id: provider_id.clone(),
            loading: true,
        });
    }
    tokio::spawn(async move {
        let _guard = SingleQuotaGuard {
            plugin_id: plugin_id.clone(),
            provider_id: provider_id.clone(),
            expected_gen,
            workspace_gen: Arc::clone(&workspace_gen),
            tx: tx.clone(),
        };
        let req = RefreshProviderQuotaRequest {
            plugin_id: plugin_id.clone(),
            provider_id: provider_id.clone(),
        };
        match admin.refresh_provider_quota(&req).await {
            Ok(entry) if workspace_gen.load(Ordering::Acquire) == expected_gen => {
                let mut cache = last_quota_entries()
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner);
                let mut entry = entry;
                if let Some(old_quota) = cache
                    .get(&(entry.plugin_id.clone(), entry.provider_id.clone()))
                    .and_then(|o| o.quota.as_ref())
                    && let Some(new_quota) = entry.quota.as_mut()
                {
                    preserve_native_units(old_quota, new_quota);
                }
                cache.insert(
                    (entry.plugin_id.clone(), entry.provider_id.clone()),
                    entry.clone(),
                );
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
