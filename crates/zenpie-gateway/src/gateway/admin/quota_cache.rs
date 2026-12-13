//! 供应商配额服务端 60 秒 TTL 缓存、Single-Flight 并发去重与后台定时刷新循环。
//!
//! - 默认 `GET /api/v1/providers/quota` 与 `?configured_only=true` 优先命中 60 秒缓存，避免每次切页或打开托盘小窗重复打上游；
//! - 显式传入 `?force=true` 绕过缓存强制刷新（仍受 Single-Flight 并发合并保护）；
//! - KeyPool 凭据增删改、OAuth 完成或插件启停重载时主动失效缓存；
//! - 仅在至少发生过一次配额查询后由 60 秒后台循环保鲜，无头空闲节点零额外 Wasm 编译与出站请求。

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use zenpie_api::{PluginState, ProviderQuotaResponse};
use zenpie_x::{SingleFlight, now_unix_secs};

use super::providers::fetch_providers_quota;
use crate::gateway::{Shared, shutdown_signal};

/// 供应商配额缓存默认 Fresh TTL（60 秒）。
pub(crate) const QUOTA_CACHE_TTL_SECS: u64 = 60;
/// 后台配额保鲜轮询间隔（60 秒）。
const QUOTA_BACKGROUND_INTERVAL: Duration = Duration::from_secs(QUOTA_CACHE_TTL_SECS);
/// 最近一次配额访问后的后台保鲜活跃窗口（24 小时）。
const QUOTA_BACKGROUND_ACTIVE_WINDOW_SECS: u64 = 24 * 60 * 60;

#[derive(Debug, Clone)]
struct CachedQuota {
    cached_at: u64,
    response: ProviderQuotaResponse,
}

/// 网关级供应商配额 60 秒 TTL 缓存与 Single-Flight 去重器。
#[derive(Debug)]
pub(crate) struct ProviderQuotaCache {
    ttl_secs: u64,
    configured: Mutex<Option<CachedQuota>>,
    all: Mutex<Option<CachedQuota>>,
    last_accessed_secs: AtomicU64,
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

    /// 凭据池或插件生命周期变更时清空配额缓存。
    pub(crate) fn invalidate(&self) {
        *self
            .configured
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = None;
        *self.all.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }

    /// 仅在缓存未过期时读取快照（不触发上游拉取）。
    pub(crate) fn get_fresh(
        &self,
        configured_only: bool,
        now: u64,
    ) -> Option<ProviderQuotaResponse> {
        let guard = self
            .slot(configured_only)
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let entry = guard.as_ref()?;
        if now.saturating_sub(entry.cached_at) < self.ttl_secs {
            Some(entry.response.clone())
        } else {
            None
        }
    }

    /// 写入最新快照。
    pub(crate) fn store(
        &self,
        configured_only: bool,
        mut response: ProviderQuotaResponse,
        now: u64,
    ) {
        if response.fetched_at == 0 {
            response.fetched_at = now;
        }
        *self
            .slot(configured_only)
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(CachedQuota {
            cached_at: now,
            response,
        });
    }

    /// 命中 60 秒缓存直接返回；过期或 `force == true` 时经 Single-Flight 拉取并回填缓存。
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
                let fresh = fetch().await;
                let store_ts = if fresh.fetched_at > 0 {
                    fresh.fetched_at
                } else {
                    now
                };
                self.store(configured_only, fresh.clone(), store_ts);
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

    /// 后台定时保鲜判断：仅当已有客户端访问过配额且缓存过期时返回 `true`。
    pub(crate) fn should_background_refresh(&self, now: u64) -> bool {
        let last_access = self.last_accessed_secs.load(Ordering::Relaxed);
        if last_access == 0 || now.saturating_sub(last_access) > QUOTA_BACKGROUND_ACTIVE_WINDOW_SECS
        {
            return false;
        }
        self.get_fresh(true, now).is_none()
    }
}

/// 网关后台 60 秒配额保鲜循环：仅在配额被访问过且存在已配密钥的活跃 provider 时刷新，空闲无头节点零开销。
pub(crate) async fn background_quota_refresh_loop(s: Arc<Shared>) {
    let stop = shutdown_signal(Arc::clone(&s));
    tokio::pin!(stop);

    let mut tick = tokio::time::interval_at(
        tokio::time::Instant::now() + QUOTA_BACKGROUND_INTERVAL,
        QUOTA_BACKGROUND_INTERVAL,
    );
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            () = &mut stop => break,
            _ = tick.tick() => {
                let now = now_unix_secs();
                if !s.quota_cache.should_background_refresh(now) {
                    continue;
                }
                let cfg = s.config();
                let has_configured_active_provider = s.plugin_infos().into_iter().any(|info| {
                    matches!(info.state, PluginState::Active { .. })
                        && info.slots.iter().any(|sl| sl.slot == "provider")
                        && cfg.keypools.get(&info.id).is_some_and(|pools| {
                            pools.values().any(|pool| !pool.keys.is_empty())
                        })
                });
                if !has_configured_active_provider {
                    continue;
                }
                let fresh = fetch_providers_quota(&s, true).await;
                let store_ts = if fresh.fetched_at > 0 { fresh.fetched_at } else { now };
                s.quota_cache.store(true, fresh, store_ts);
            }
        }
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

        // 1. Initial cold fetch hits upstream once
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

        // 2. Subsequent reads within 60s hit cache without calling fetch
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

        // 3. Explicit force=true bypasses 60s TTL and refreshes cache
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

        // 4. After 60s TTL elapses, background refresh is due and next read refreshes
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

        // 5. Invalidate forces immediate refetch even within TTL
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
}
