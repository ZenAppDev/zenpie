use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::Notify;
use zenpie_api::{
    PROVIDER_QUOTA_TTL_SECS, ProviderQuotaEntry, ProviderQuotaResponse, ProviderQuotaStatus,
    RemoteQuotaNodeStatus,
};
use zenpie_x::{SingleFlight, now_unix_secs};

use super::providers::fetch_providers_quota;
use crate::gateway::{Shared, lock, shutdown_signal};

const QUOTA_BACKGROUND_ACTIVE_WINDOW_SECS: u64 = 5 * 60;
const QUOTA_FORCE_MIN_INTERVAL_SECS: u64 = 15;
const QUOTA_RATE_LIMIT_MIN_HOLD_SECS: u64 = 60;
const QUOTA_RATE_LIMIT_MAX_BACKOFF_STEPS: u32 = 4;

pub(crate) type QuotaProviderKey = (String, String);

type QuotaFetchFuture<'a> = std::pin::Pin<
    Box<dyn std::future::Future<Output = (ProviderQuotaEntry, Option<Option<u64>>)> + Send + 'a>,
>;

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
pub(crate) struct CachedRemoteQuota {
    pub(crate) cached_at: u64,
    pub(crate) fetched_at: u64,
    pub(crate) entries: Vec<ProviderQuotaEntry>,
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
    remotes: Mutex<BTreeMap<String, CachedRemoteQuota>>,
    backoffs: Mutex<BTreeMap<QuotaProviderKey, QuotaBackoff>>,
    last_accessed_secs: AtomicU64,
    generation: AtomicU64,
    remote_generation: AtomicU64,
    wake: Notify,
    flights: SingleFlight<ProviderQuotaResponse>,
    single_flights: SingleFlight<ProviderQuotaEntry>,
    remote_flights: SingleFlight<(Vec<ProviderQuotaEntry>, RemoteQuotaNodeStatus)>,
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
            remotes: Mutex::new(BTreeMap::new()),
            backoffs: Mutex::new(BTreeMap::new()),
            last_accessed_secs: AtomicU64::new(0),
            generation: AtomicU64::new(0),
            remote_generation: AtomicU64::new(0),
            wake: Notify::new(),
            flights: SingleFlight::default(),
            single_flights: SingleFlight::default(),
            remote_flights: SingleFlight::default(),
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
        self.remote_generation.fetch_add(1, Ordering::AcqRel);
        *lock(&self.configured) = None;
        *lock(&self.all) = None;
        lock(&self.remotes).clear();
        self.notify_activity();
    }

    pub(crate) fn invalidate_remote(&self, node_id: &str) {
        self.remote_generation.fetch_add(1, Ordering::AcqRel);
        lock(&self.remotes).remove(node_id);
    }

    pub(crate) fn remote_generation(&self) -> u64 {
        self.remote_generation.load(Ordering::Acquire)
    }

    pub(crate) fn get_remote_fresh(&self, node_id: &str, now: u64) -> Option<CachedRemoteQuota> {
        let guard = lock(&self.remotes);
        let entry = guard.get(node_id)?;
        if now.saturating_sub(entry.cached_at) < self.ttl_secs {
            Some(entry.clone())
        } else {
            None
        }
    }

    pub(crate) fn get_remote_stale(&self, node_id: &str) -> Option<CachedRemoteQuota> {
        lock(&self.remotes).get(node_id).cloned()
    }

    #[cfg(test)]
    pub(crate) fn seed_local_for_test(
        &self,
        configured_only: bool,
        now: u64,
        response: ProviderQuotaResponse,
    ) {
        *lock(self.slot(configured_only)) = Some(CachedQuota {
            cached_at: now,
            ttl_secs: self.ttl_secs,
            response,
        });
    }

    pub(crate) fn store_remote_if_gen(
        &self,
        node_id: &str,
        cached_at: u64,
        fetched_at: u64,
        entries: Vec<ProviderQuotaEntry>,
        expected_gen: u64,
    ) {
        if self.remote_generation.load(Ordering::Acquire) != expected_gen {
            return;
        }
        let mut guard = lock(&self.remotes);
        if self.remote_generation.load(Ordering::Acquire) != expected_gen {
            return;
        }
        guard.insert(
            node_id.to_string(),
            CachedRemoteQuota {
                cached_at,
                fetched_at,
                entries,
            },
        );
    }

    pub(crate) fn merge_remote_single(
        &self,
        node_id: &str,
        entry: &ProviderQuotaEntry,
        now: u64,
        expected_gen: u64,
    ) {
        if self.remote_generation.load(Ordering::Acquire) != expected_gen {
            return;
        }
        let mut guard = lock(&self.remotes);
        if self.remote_generation.load(Ordering::Acquire) != expected_gen {
            return;
        }
        let Some(cached) = guard.get_mut(node_id) else {
            return;
        };
        if matches!(
            entry.status,
            ProviderQuotaStatus::Ok | ProviderQuotaStatus::Error
        ) {
            if let Some(existing) = cached
                .entries
                .iter_mut()
                .find(|e| e.plugin_id == entry.plugin_id && e.provider_id == entry.provider_id)
            {
                *existing = entry.clone();
            } else {
                cached.entries.push(entry.clone());
                cached.entries.sort_by(|a, b| {
                    a.plugin_id
                        .cmp(&b.plugin_id)
                        .then_with(|| a.provider_id.cmp(&b.provider_id))
                });
            }
        } else {
            cached.entries.retain(|e| {
                !(e.plugin_id == entry.plugin_id && e.provider_id == entry.provider_id)
            });
        }
        cached.fetched_at = cached.fetched_at.max(now);
    }

    pub(crate) async fn run_remote_flight<F, Fut>(
        &self,
        node_id: &str,
        fetch: F,
    ) -> Result<(Vec<ProviderQuotaEntry>, RemoteQuotaNodeStatus), String>
    where
        F: FnOnce() -> Fut,
        Fut: std::future::Future<Output = (Vec<ProviderQuotaEntry>, RemoteQuotaNodeStatus)>,
    {
        let key = format!("quota:remote:{node_id}");
        self.remote_flights
            .run_str(&key, async { Ok(fetch().await) })
            .await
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

    fn merge_single_into_slot(&self, configured_only: bool, entry: &ProviderQuotaEntry, now: u64) {
        let mut guard = lock(self.slot(configured_only));
        let Some(cached) = guard.as_mut() else {
            return;
        };
        if let Some(existing) = cached
            .response
            .entries
            .iter_mut()
            .find(|e| e.plugin_id == entry.plugin_id && e.provider_id == entry.provider_id)
        {
            *existing = entry.clone();
        } else if !configured_only || entry.status != ProviderQuotaStatus::Unsupported {
            cached.response.entries.push(entry.clone());
            cached.response.entries.sort_by(|a, b| {
                a.plugin_id
                    .cmp(&b.plugin_id)
                    .then_with(|| a.provider_id.cmp(&b.provider_id))
            });
        }
        cached.response.fetched_at = cached.response.fetched_at.max(now);
    }

    pub(crate) async fn refresh_single<F, Fut>(
        &self,
        plugin_id: &str,
        provider_id: &str,
        now: u64,
        fetch: F,
    ) -> ProviderQuotaEntry
    where
        F: FnOnce() -> Fut,
        Fut: std::future::Future<Output = (ProviderQuotaEntry, Option<Option<u64>>)> + Send,
    {
        self.refresh_single_dyn(plugin_id, provider_id, now, Box::pin(fetch()))
            .await
    }

    async fn refresh_single_dyn(
        &self,
        plugin_id: &str,
        provider_id: &str,
        now: u64,
        fetch: QuotaFetchFuture<'_>,
    ) -> ProviderQuotaEntry {
        self.last_accessed_secs.store(now, Ordering::Relaxed);
        self.wake.notify_one();
        let key: QuotaProviderKey = (plugin_id.to_string(), provider_id.to_string());
        let flight_key = format!("quota:single:{plugin_id}/{provider_id}");
        let res = self
            .single_flights
            .run_str(&flight_key, async {
                let start_gen = self.generation.load(Ordering::Acquire);
                if let Some(backoff) = lock(&self.backoffs).get_mut(&key) {
                    backoff.until = 0;
                }
                let (mut entry, rate_limited) = fetch.await;
                if entry.fetched_at == 0 {
                    entry.fetched_at = now;
                }
                let fetched_for_backoff = QuotaFetch {
                    response: ProviderQuotaResponse {
                        fetched_at: entry.fetched_at,
                        entries: vec![entry.clone()],
                        remote_nodes: Vec::new(),
                    },
                    rate_limited: rate_limited
                        .map(|retry_after_ms| RateLimitedQuota {
                            key: key.clone(),
                            retry_after_ms,
                            entry: entry.clone(),
                        })
                        .into_iter()
                        .collect(),
                };
                let _ = self.remember_rate_limits(&fetched_for_backoff, entry.fetched_at);
                if self.generation.load(Ordering::Acquire) == start_gen {
                    self.merge_single_into_slot(true, &entry, entry.fetched_at);
                    self.merge_single_into_slot(false, &entry, entry.fetched_at);
                }
                Ok(entry)
            })
            .await;
        match res {
            Ok(entry) => entry,
            Err(msg) => ProviderQuotaEntry {
                plugin_id: plugin_id.to_string(),
                provider_id: provider_id.to_string(),
                label: provider_id.to_string(),
                quota_pool: None,
                status: ProviderQuotaStatus::Error,
                quota: None,
                message: Some(msg),
                latency_ms: 0,
                fetched_at: now,
                node_id: None,
                node_name: None,
                node_zone: None,
            },
        }
    }

    pub(crate) async fn get_or_fetch<F, Fut>(
        &self,
        configured_only: bool,
        force: bool,
        now: u64,
        fetch: F,
    ) -> ProviderQuotaResponse
    where
        F: FnOnce(BTreeMap<QuotaProviderKey, ProviderQuotaEntry>) -> Fut + Send,
        Fut: std::future::Future<Output = QuotaFetch> + Send,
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
        F: FnOnce(BTreeMap<QuotaProviderKey, ProviderQuotaEntry>) -> Fut + Send,
        Fut: std::future::Future<Output = QuotaFetch> + Send,
    {
        let mut fetch = Some(fetch);
        let mut boxed = move |held: BTreeMap<QuotaProviderKey, ProviderQuotaEntry>| -> std::pin::Pin<
            Box<dyn std::future::Future<Output = QuotaFetch> + Send + '_>,
        > {
            let fut = fetch.take().expect("called once")(held);
            Box::pin(fut)
        };
        self.fetch_via_flight_dyn(configured_only, force, now, &mut boxed)
            .await
    }

    async fn fetch_via_flight_dyn<'a>(
        &self,
        configured_only: bool,
        force: bool,
        now: u64,
        fetch: &mut (
                 dyn FnMut(
            BTreeMap<QuotaProviderKey, ProviderQuotaEntry>,
        ) -> std::pin::Pin<
            Box<dyn std::future::Future<Output = QuotaFetch> + Send + 'a>,
        > + Send
             ),
    ) -> ProviderQuotaResponse {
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
                remote_nodes: Vec::new(),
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
                    Some(Duration::ZERO)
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
    s.active_slot_plugin_ids(zenpie_host::Slot::Provider)
        .into_iter()
        .any(|id| {
            cfg.keypools
                .get(&id)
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
