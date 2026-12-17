use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::Notify;
use zenpie_api::{PluginState, ProviderQuotaResponse};
use zenpie_x::{SingleFlight, now_unix_secs};

use super::providers::fetch_providers_quota;
use crate::gateway::{Shared, lock, shutdown_signal};

pub(crate) const QUOTA_CACHE_TTL_SECS: u64 = 60;
const QUOTA_BACKGROUND_ACTIVE_WINDOW_SECS: u64 = 5 * 60;

#[derive(Debug, Clone)]
struct CachedQuota {
    cached_at: u64,
    response: ProviderQuotaResponse,
}

#[derive(Debug)]
pub(crate) struct ProviderQuotaCache {
    ttl_secs: u64,
    configured: Mutex<Option<CachedQuota>>,
    all: Mutex<Option<CachedQuota>>,
    last_accessed_secs: AtomicU64,
    generation: AtomicU64,
    wake: Notify,
    flights: SingleFlight<ProviderQuotaResponse>,
}

impl Default for ProviderQuotaCache {
    fn default() -> Self {
        Self::new(QUOTA_CACHE_TTL_SECS)
    }
}

impl ProviderQuotaCache {
    pub(crate) fn new(ttl_secs: u64) -> Self {
        Self {
            ttl_secs,
            configured: Mutex::new(None),
            all: Mutex::new(None),
            last_accessed_secs: AtomicU64::new(0),
            generation: AtomicU64::new(0),
            wake: Notify::new(),
            flights: SingleFlight::default(),
        }
    }

    fn slot(&self, configured_only: bool) -> &Mutex<Option<CachedQuota>> {
        if configured_only {
            &self.configured
        } else {
            &self.all
        }
    }

    pub(crate) fn notify_activity(&self) {
        self.wake.notify_one();
    }

    pub(crate) fn invalidate(&self) {
        self.generation.fetch_add(1, Ordering::AcqRel);
        *lock(&self.configured) = None;
        *lock(&self.all) = None;
        self.notify_activity();
    }

    pub(crate) fn get_fresh(
        &self,
        configured_only: bool,
        now: u64,
    ) -> Option<ProviderQuotaResponse> {
        let guard = lock(self.slot(configured_only));
        let entry = guard.as_ref()?;
        if now.saturating_sub(entry.cached_at) < self.ttl_secs {
            Some(entry.response.clone())
        } else {
            None
        }
    }

    fn store_if_gen(
        &self,
        configured_only: bool,
        mut response: ProviderQuotaResponse,
        now: u64,
        expected_gen: u64,
    ) {
        if self.generation.load(Ordering::Acquire) != expected_gen {
            return;
        }
        if response.fetched_at == 0 {
            response.fetched_at = now;
        }
        let mut slot = lock(self.slot(configured_only));
        if self.generation.load(Ordering::Acquire) != expected_gen {
            return;
        }
        *slot = Some(CachedQuota {
            cached_at: now,
            response,
        });
    }

    pub(crate) async fn get_or_fetch<F, Fut>(
        &self,
        configured_only: bool,
        force: bool,
        now: u64,
        fetch: F,
    ) -> ProviderQuotaResponse
    where
        F: FnOnce() -> Fut,
        Fut: std::future::Future<Output = ProviderQuotaResponse>,
    {
        self.last_accessed_secs.store(now, Ordering::Relaxed);
        self.wake.notify_one();
        self.fetch_via_flight(configured_only, force, now, fetch)
            .await
    }

    async fn fetch_via_flight<F, Fut>(
        &self,
        configured_only: bool,
        force: bool,
        now: u64,
        fetch: F,
    ) -> ProviderQuotaResponse
    where
        F: FnOnce() -> Fut,
        Fut: std::future::Future<Output = ProviderQuotaResponse>,
    {
        if !force && let Some(cached) = self.get_fresh(configured_only, now) {
            return cached;
        }
        let flight_key = match (configured_only, force) {
            (true, false) => "quota:configured",
            (false, false) => "quota:all",
            (true, true) => "quota:configured:force",
            (false, true) => "quota:all:force",
        };
        let res = self
            .flights
            .run_str(flight_key, async {
                if !force && let Some(cached) = self.get_fresh(configured_only, now) {
                    return Ok(cached);
                }
                let start_gen = self.generation.load(Ordering::Acquire);
                let fresh = fetch().await;
                let store_ts = if fresh.fetched_at > 0 {
                    fresh.fetched_at
                } else {
                    now
                };
                self.store_if_gen(configured_only, fresh.clone(), store_ts, start_gen);
                Ok(fresh)
            })
            .await;
        match res {
            Ok(resp) => resp,
            Err(_) => ProviderQuotaResponse {
                fetched_at: now,
                entries: Vec::new(),
            },
        }
    }

    pub(crate) fn should_background_refresh(&self, now: u64) -> bool {
        let last_access = self.last_accessed_secs.load(Ordering::Relaxed);
        if last_access == 0 || now.saturating_sub(last_access) > QUOTA_BACKGROUND_ACTIVE_WINDOW_SECS
        {
            return false;
        }
        self.get_fresh(true, now).is_none()
    }

    fn next_background_delay(&self, now: u64) -> Option<Duration> {
        let last_access = self.last_accessed_secs.load(Ordering::Relaxed);
        if last_access == 0 || now.saturating_sub(last_access) > QUOTA_BACKGROUND_ACTIVE_WINDOW_SECS
        {
            return None;
        }
        let ttl = self.ttl_secs.max(1);
        let guard = lock(&self.configured);
        match guard.as_ref() {
            Some(entry) => {
                let age = now.saturating_sub(entry.cached_at);
                if age >= ttl {
                    Some(Duration::from_secs(ttl))
                } else {
                    Some(Duration::from_secs(ttl - age))
                }
            }
            None => Some(Duration::from_secs(ttl)),
        }
    }
}

fn has_configured_active_provider(s: &Shared) -> bool {
    let cfg = s.config();
    s.plugin_infos().into_iter().any(|info| {
        matches!(info.state, PluginState::Active { .. })
            && info.slots.iter().any(|sl| sl.slot == "provider")
            && cfg
                .keypools
                .get(&info.id)
                .is_some_and(|pools| pools.values().any(|pool| !pool.keys.is_empty()))
    })
}

pub(crate) async fn background_quota_refresh_loop(s: Arc<Shared>) {
    let stop = shutdown_signal(Arc::clone(&s));
    tokio::pin!(stop);

    loop {
        let notified = s.quota_cache.wake.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();

        if !has_configured_active_provider(&s) {
            tokio::select! {
                () = &mut stop => break,
                () = &mut notified => continue,
            }
        }
        let now = now_unix_secs();
        let Some(delay) = s.quota_cache.next_background_delay(now) else {
            tokio::select! {
                () = &mut stop => break,
                () = &mut notified => continue,
            }
        };

        let woke_early = tokio::select! {
            () = &mut stop => break,
            () = tokio::time::sleep(delay) => false,
            () = &mut notified => true,
        };
        if woke_early {
            continue;
        }

        let now = now_unix_secs();
        if !s.quota_cache.should_background_refresh(now) || !has_configured_active_provider(&s) {
            continue;
        }
        let _ = s
            .quota_cache
            .fetch_via_flight(true, false, now, || fetch_providers_quota(&s, true))
            .await;
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    fn sample_resp(ts: u64, count: usize) -> ProviderQuotaResponse {
        ProviderQuotaResponse {
            fetched_at: ts,
            entries: (0..count)
                .map(|i| zenpie_api::ProviderQuotaEntry {
                    plugin_id: "provider-alpha".into(),
                    provider_id: format!("p{i}"),
                    label: format!("Provider {i}"),
                    quota_pool: None,
                    status: zenpie_api::ProviderQuotaStatus::Ok,
                    quota: None,
                    message: None,
                    latency_ms: 10,
                })
                .collect(),
        }
    }

    #[tokio::test]
    async fn quota_cache_serves_within_60s_ttl_bypasses_on_force_and_expires() {
        let cache = ProviderQuotaCache::new(60);
        let hits = Arc::new(AtomicUsize::new(0));

        assert!(!cache.should_background_refresh(1_000));

        let r1 = cache
            .get_or_fetch(true, false, 1_000, || {
                let hits = Arc::clone(&hits);
                async move {
                    hits.fetch_add(1, Ordering::SeqCst);
                    sample_resp(1_000, 1)
                }
            })
            .await;
        assert_eq!(r1.fetched_at, 1_000);
        assert_eq!(hits.load(Ordering::SeqCst), 1);

        let r2 = cache
            .get_or_fetch(true, false, 1_059, || {
                let hits = Arc::clone(&hits);
                async move {
                    hits.fetch_add(1, Ordering::SeqCst);
                    sample_resp(1_059, 2)
                }
            })
            .await;
        assert_eq!(r2.fetched_at, 1_000);
        assert_eq!(r2.entries.len(), 1);
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        assert!(!cache.should_background_refresh(1_059));

        let r3 = cache
            .get_or_fetch(true, true, 1_030, || {
                let hits = Arc::clone(&hits);
                async move {
                    hits.fetch_add(1, Ordering::SeqCst);
                    sample_resp(1_030, 3)
                }
            })
            .await;
        assert_eq!(r3.fetched_at, 1_030);
        assert_eq!(r3.entries.len(), 3);
        assert_eq!(hits.load(Ordering::SeqCst), 2);

        assert!(cache.should_background_refresh(1_090));
        let r4 = cache
            .get_or_fetch(true, false, 1_090, || {
                let hits = Arc::clone(&hits);
                async move {
                    hits.fetch_add(1, Ordering::SeqCst);
                    sample_resp(1_090, 4)
                }
            })
            .await;
        assert_eq!(r4.fetched_at, 1_090);
        assert_eq!(hits.load(Ordering::SeqCst), 3);

        cache.invalidate();
        assert!(cache.get_fresh(true, 1_091).is_none());
        let _ = cache
            .get_or_fetch(true, false, 1_091, || {
                let hits = Arc::clone(&hits);
                async move {
                    hits.fetch_add(1, Ordering::SeqCst);
                    sample_resp(1_091, 5)
                }
            })
            .await;
        assert_eq!(hits.load(Ordering::SeqCst), 4);
    }

    #[tokio::test]
    async fn next_background_delay_backs_off_to_ttl_when_expired_and_parks_outside_window() {
        let cache = ProviderQuotaCache::new(60);
        assert_eq!(cache.next_background_delay(1_000), None);

        let _ = cache
            .get_or_fetch(true, false, 1_000, || async { sample_resp(1_000, 0) })
            .await;
        assert_eq!(
            cache.next_background_delay(1_025),
            Some(Duration::from_secs(35))
        );
        assert_eq!(
            cache.next_background_delay(1_060),
            Some(Duration::from_secs(60))
        );
        assert_eq!(
            cache.next_background_delay(1_200),
            Some(Duration::from_secs(60))
        );
        assert_eq!(cache.next_background_delay(1_301), None);
    }
}
