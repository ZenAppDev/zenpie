use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::Notify;
use zenpie_api::{
    PROVIDER_QUOTA_TTL_SECS, PluginState, ProviderQuotaEntry, ProviderQuotaResponse,
    ProviderQuotaStatus,
};
use zenpie_x::{SingleFlight, now_unix_secs};

use super::providers::fetch_providers_quota;
use crate::gateway::{Shared, lock, shutdown_signal};

const QUOTA_BACKGROUND_ACTIVE_WINDOW_SECS: u64 = 5 * 60;
const QUOTA_FORCE_MIN_INTERVAL_SECS: u64 = 15;
const QUOTA_RATE_LIMIT_MIN_HOLD_SECS: u64 = 60;
const QUOTA_RATE_LIMIT_MAX_BACKOFF_STEPS: u32 = 4;

pub(crate) type QuotaProviderKey = (String, String);

#[derive(Debug, Clone)]
pub(crate) struct RateLimitedQuota {
    pub key: QuotaProviderKey,
    pub retry_after_ms: Option<u64>,
    pub entry: ProviderQuotaEntry,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct QuotaFetch {
    pub response: ProviderQuotaResponse,
    pub rate_limited: Vec<RateLimitedQuota>,
}

#[derive(Debug, Clone)]
struct CachedQuota {
    cached_at: u64,
    ttl_secs: u64,
    response: ProviderQuotaResponse,
}

#[derive(Debug, Clone)]
struct QuotaBackoff {
    until: u64,
    misses: u32,
    entry: ProviderQuotaEntry,
}

#[derive(Debug)]
pub(crate) struct ProviderQuotaCache {
    ttl_secs: u64,
    configured: Mutex<Option<CachedQuota>>,
    all: Mutex<Option<CachedQuota>>,
    backoffs: Mutex<BTreeMap<QuotaProviderKey, QuotaBackoff>>,
    last_accessed_secs: AtomicU64,
    generation: AtomicU64,
    wake: Notify,
    flights: SingleFlight<ProviderQuotaResponse>,
}

impl Default for ProviderQuotaCache {
    fn default() -> Self {
        Self::new(PROVIDER_QUOTA_TTL_SECS)
    }
}

impl ProviderQuotaCache {
    pub(crate) fn new(ttl_secs: u64) -> Self {
        Self {
            ttl_secs,
            configured: Mutex::new(None),
            all: Mutex::new(None),
            backoffs: Mutex::new(BTreeMap::new()),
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
        if now.saturating_sub(entry.cached_at) < entry.ttl_secs {
            Some(entry.response.clone())
        } else {
            None
        }
    }

    fn get_recent(&self, configured_only: bool, now: u64) -> Option<ProviderQuotaResponse> {
        let guard = lock(self.slot(configured_only));
        let entry = guard.as_ref()?;
        (now.saturating_sub(entry.cached_at) < QUOTA_FORCE_MIN_INTERVAL_SECS)
            .then(|| entry.response.clone())
    }

    fn cached_answer(
        &self,
        configured_only: bool,
        force: bool,
        now: u64,
    ) -> Option<ProviderQuotaResponse> {
        if force {
            self.get_recent(configured_only, now)
        } else {
            self.get_fresh(configured_only, now)
        }
    }

    fn held_providers(&self, now: u64) -> BTreeMap<QuotaProviderKey, ProviderQuotaEntry> {
        lock(&self.backoffs)
            .iter()
            .filter(|(_, backoff)| backoff.until > now)
            .map(|(key, backoff)| (key.clone(), backoff.entry.clone()))
            .collect()
    }

    fn remember_rate_limits(&self, fetched: &QuotaFetch, now: u64) -> Option<u64> {
        let mut backoffs = lock(&self.backoffs);
        if fetched.rate_limited.is_empty() && backoffs.is_empty() {
            return None;
        }
        for entry in &fetched.response.entries {
            if entry.status != ProviderQuotaStatus::Error {
                backoffs.remove(&(entry.plugin_id.clone(), entry.provider_id.clone()));
            }
        }
        let mut shortest_hold: Option<u64> = None;
        for limited in &fetched.rate_limited {
            let misses = backoffs
                .get(&limited.key)
                .map_or(1, |backoff| backoff.misses.saturating_add(1));
            let base = limited
                .retry_after_ms
                .map_or(0, |ms| ms / 1000)
                .max(QUOTA_RATE_LIMIT_MIN_HOLD_SECS);
            let hold_secs = base.saturating_mul(
                1_u64
                    << misses
                        .saturating_sub(1)
                        .min(QUOTA_RATE_LIMIT_MAX_BACKOFF_STEPS),
            );
            tracing::warn!(
                plugin = %limited.key.0,
                provider = %limited.key.1,
                hold_secs,
                misses,
                retry_after_ms = ?limited.retry_after_ms,
                "provider quota endpoint rate limited; backing off"
            );
            backoffs.insert(
                limited.key.clone(),
                QuotaBackoff {
                    until: now.saturating_add(hold_secs),
                    misses,
                    entry: limited.entry.clone(),
                },
            );
            shortest_hold = Some(shortest_hold.map_or(hold_secs, |hold| hold.min(hold_secs)));
        }
        shortest_hold
    }

    fn store_if_gen(
        &self,
        configured_only: bool,
        mut response: ProviderQuotaResponse,
        now: u64,
        expected_gen: u64,
        ttl_secs: u64,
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
            ttl_secs,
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
        F: FnOnce(BTreeMap<QuotaProviderKey, ProviderQuotaEntry>) -> Fut,
        Fut: std::future::Future<Output = QuotaFetch>,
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
        F: FnOnce(BTreeMap<QuotaProviderKey, ProviderQuotaEntry>) -> Fut,
        Fut: std::future::Future<Output = QuotaFetch>,
    {
        if let Some(cached) = self.cached_answer(configured_only, force, now) {
            return cached;
        }
        let flight_key = if configured_only {
            "quota:configured"
        } else {
            "quota:all"
        };
        let res = self
            .flights
            .run_str(flight_key, async {
                if let Some(cached) = self.cached_answer(configured_only, force, now) {
                    return Ok(cached);
                }
                let start_gen = self.generation.load(Ordering::Acquire);
                let fetched = fetch(self.held_providers(now)).await;
                let hold_secs = self.remember_rate_limits(&fetched, now);
                let mut response = fetched.response;
                if response.fetched_at == 0 {
                    response.fetched_at = now;
                }
                let ttl_secs = hold_secs.map_or(self.ttl_secs, |hold| self.ttl_secs.min(hold));
                self.store_if_gen(
                    configured_only,
                    response.clone(),
                    response.fetched_at,
                    start_gen,
                    ttl_secs,
                );
                Ok(response)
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
        let guard = lock(&self.configured);
        match guard.as_ref() {
            Some(entry) => {
                let age = now.saturating_sub(entry.cached_at);
                if age >= entry.ttl_secs {
                    Some(Duration::from_secs(entry.ttl_secs))
                } else {
                    Some(Duration::from_secs(entry.ttl_secs - age))
                }
            }
            None => Some(Duration::from_secs(self.ttl_secs)),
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
            .fetch_via_flight(true, false, now, |held| {
                fetch_providers_quota(&s, true, held)
            })
            .await;
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    fn fetched(ts: u64, count: usize) -> QuotaFetch {
        QuotaFetch {
            response: ProviderQuotaResponse {
                fetched_at: ts,
                entries: (0..count)
                    .map(|i| ProviderQuotaEntry {
                        plugin_id: "provider-alpha".into(),
                        provider_id: format!("p{i}"),
                        label: format!("Provider {i}"),
                        quota_pool: None,
                        status: ProviderQuotaStatus::Ok,
                        quota: None,
                        message: None,
                        latency_ms: 10,
                    })
                    .collect(),
            },
            rate_limited: Vec::new(),
        }
    }

    #[tokio::test]
    async fn quota_cache_serves_within_ttl_bypasses_on_force_after_min_interval_and_expires() {
        let cache = ProviderQuotaCache::new(60);
        let hits = Arc::new(AtomicUsize::new(0));

        assert!(!cache.should_background_refresh(1_000));

        let r1 = cache
            .get_or_fetch(true, false, 1_000, {
                let hits = Arc::clone(&hits);
                move |_| {
                    hits.fetch_add(1, Ordering::SeqCst);
                    async move { fetched(1_000, 1) }
                }
            })
            .await;
        assert_eq!(r1.fetched_at, 1_000);
        assert_eq!(hits.load(Ordering::SeqCst), 1);

        let r2 = cache
            .get_or_fetch(true, false, 1_059, {
                let hits = Arc::clone(&hits);
                move |_| {
                    hits.fetch_add(1, Ordering::SeqCst);
                    async move { fetched(1_059, 2) }
                }
            })
            .await;
        assert_eq!(r2.fetched_at, 1_000);
        assert_eq!(r2.entries.len(), 1);
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        assert!(!cache.should_background_refresh(1_059));

        let r3 = cache
            .get_or_fetch(true, true, 1_010, {
                let hits = Arc::clone(&hits);
                move |_| {
                    hits.fetch_add(1, Ordering::SeqCst);
                    async move { fetched(1_010, 3) }
                }
            })
            .await;
        assert_eq!(r3.fetched_at, 1_000);
        assert_eq!(r3.entries.len(), 1);
        assert_eq!(hits.load(Ordering::SeqCst), 1);

        let r4 = cache
            .get_or_fetch(true, true, 1_030, {
                let hits = Arc::clone(&hits);
                move |_| {
                    hits.fetch_add(1, Ordering::SeqCst);
                    async move { fetched(1_030, 3) }
                }
            })
            .await;
        assert_eq!(r4.fetched_at, 1_030);
        assert_eq!(r4.entries.len(), 3);
        assert_eq!(hits.load(Ordering::SeqCst), 2);

        assert!(cache.should_background_refresh(1_090));
        let r5 = cache
            .get_or_fetch(true, false, 1_090, {
                let hits = Arc::clone(&hits);
                move |_| {
                    hits.fetch_add(1, Ordering::SeqCst);
                    async move { fetched(1_090, 4) }
                }
            })
            .await;
        assert_eq!(r5.fetched_at, 1_090);
        assert_eq!(hits.load(Ordering::SeqCst), 3);

        cache.invalidate();
        assert!(cache.get_fresh(true, 1_091).is_none());
        let _ = cache
            .get_or_fetch(true, false, 1_091, {
                let hits = Arc::clone(&hits);
                move |_| {
                    hits.fetch_add(1, Ordering::SeqCst);
                    async move { fetched(1_091, 5) }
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
            .get_or_fetch(true, false, 1_000, |_| async { fetched(1_000, 0) })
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
