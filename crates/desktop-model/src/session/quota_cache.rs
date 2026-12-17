






use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::sync::mpsc::UnboundedSender;

use super::Update;
use crate::client::AdminClient;


pub const QUOTA_CACHE_TTL: Duration = Duration::from_secs(60);


pub const QUOTA_CACHE_TTL_SECS: u64 = 60;


pub type QuotaFetchStamp = Arc<Mutex<Option<Instant>>>;


pub fn is_quota_cache_fresh(
    last_fetched: Option<Instant>,
    now: Instant,
    ttl: Duration,
) -> bool {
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

fn read_quota_stamp(stamp: &QuotaFetchStamp) -> Option<Instant> {
    stamp.lock().ok().and_then(|g| *g)
}

struct QuotaInFlightGuard {
    in_flight: Arc<AtomicBool>,
    tx: UnboundedSender<Update>,
}

impl Drop for QuotaInFlightGuard {
    fn drop(&mut self) {
        let _ = self.tx.send(Update::ProviderQuotasLoading(false));
        self.in_flight.store(false, Ordering::Release);
    }
}




pub fn spawn_quota_refresh(
    admin: AdminClient,
    tx: UnboundedSender<Update>,
    in_flight: Arc<AtomicBool>,
    stamp: QuotaFetchStamp,
    force: bool,
    show_loading: bool,
) -> bool {
    let now = Instant::now();
    if !should_fetch_quotas(read_quota_stamp(&stamp), now, QUOTA_CACHE_TTL, force) {
        if show_loading {
            let _ = tx.send(Update::ProviderQuotasLoading(false));
        }
        return false;
    }
    if in_flight.swap(true, Ordering::AcqRel) {
        return false;
    }
    if show_loading {
        let _ = tx.send(Update::ProviderQuotasLoading(true));
    }
    tokio::spawn(async move {
        let _guard = QuotaInFlightGuard {
            in_flight,
            tx: tx.clone(),
        };
        match admin.provider_quotas_configured_with_force(force).await {
            Ok(resp) => {
                mark_quota_fetched(&stamp, Instant::now());
                let _ = tx.send(Update::ProviderQuotas(resp));
            }
            Err(e) => {
                if force {
                    let _ = tx.send(Update::Error(format!("查询供应商配额失败：{e}")));
                } else {
                    tracing::debug!(error = %e, "background provider quota refresh failed");
                }
            }
        }
    });
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quota_cache_respects_sixty_second_ttl_and_force_bypass() {
        let t0 = Instant::now();
        assert!(
            should_fetch_quotas(None, t0, QUOTA_CACHE_TTL, false),
            "empty cache must fetch immediately"
        );
        assert!(
            !should_fetch_quotas(
                Some(t0),
                t0 + Duration::from_secs(10),
                QUOTA_CACHE_TTL,
                false
            ),
            "fresh cache (<60s) must skip automatic refetch on page visit"
        );
        assert!(
            !should_fetch_quotas(
                Some(t0),
                t0 + Duration::from_secs(59),
                QUOTA_CACHE_TTL,
                false
            ),
            "59s elapsed is still fresh"
        );
        assert!(
            should_fetch_quotas(
                Some(t0),
                t0 + Duration::from_secs(60),
                QUOTA_CACHE_TTL,
                false
            ),
            "60s elapsed must refresh"
        );
        assert!(
            should_fetch_quotas(Some(t0), t0 + Duration::from_secs(5), QUOTA_CACHE_TTL, true),
            "manual force=true must bypass fresh cache"
        );
    }

    #[test]
    fn quota_stamp_mark_and_invalidate_roundtrip() {
        let stamp: QuotaFetchStamp = Arc::new(Mutex::new(None));
        assert!(read_quota_stamp(&stamp).is_none());
        let now = Instant::now();
        mark_quota_fetched(&stamp, now);
        assert_eq!(read_quota_stamp(&stamp), Some(now));
        invalidate_quota_stamp(&stamp);
        assert!(read_quota_stamp(&stamp).is_none());
    }
}
