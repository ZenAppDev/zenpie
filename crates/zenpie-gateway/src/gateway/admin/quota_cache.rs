//! 供应商配额服务端 60 秒 TTL 缓存、Single-Flight 并发去重与事件驱动活跃窗口保鲜。
//!
//! - 默认 `GET /api/v1/providers/quota` 与 `?configured_only=true` 优先命中 60 秒缓存，避免每次切页或打开托盘小窗重复打上游；
//! - 显式传入 `?force=true` 绕过缓存强制刷新（仍受 Single-Flight 并发合并保护）；
//! - KeyPool 凭据增删改、OAuth 完成或插件启停重载时主动失效缓存；
//! - 仅在客户端配额访问后的 5 分钟活跃窗口内且存在已配密钥的活跃供应商时按精确 TTL 定时保鲜，其余时间纯事件挂起（零空闲轮询与出站请求）。

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::Notify;
use zenpie_api::{PluginState, ProviderQuotaResponse};
use zenpie_x::{SingleFlight, now_unix_secs};

use super::providers::fetch_providers_quota;
use crate::gateway::{Shared, lock, shutdown_signal};

/// 供应商配额缓存默认 Fresh TTL（60 秒）。
pub(crate) const QUOTA_CACHE_TTL_SECS: u64 = 60;
/// 最近一次客户端配额访问后的后台保鲜活跃窗口（5 分钟；超时后挂起等待新访问事件，零空闲轮询）。
const QUOTA_BACKGROUND_ACTIVE_WINDOW_SECS: u64 = 5 * 60;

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

    /// 唤醒后台配额保鲜任务（供应商插件启用/导入或密钥池变更时触发）。
    pub(crate) fn notify_activity(&self) {
        self.wake.notify_one();
    }

    /// 凭据池或插件生命周期变更时清空配额缓存，并递增代际号防止在途旧请求回填污染缓存。
    pub(crate) fn invalidate(&self) {
        self.generation.fetch_add(1, Ordering::AcqRel);
        *lock(&self.configured) = None;
        *lock(&self.all) = None;
        self.notify_activity();
    }

    /// 仅在缓存未过期时读取快照（不触发上游拉取）。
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

    /// 后台保鲜判断：仅当已有客户端在活跃窗口内访问过配额且缓存过期时返回 `true`。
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
                    // 缓存已过期但未被刷新覆盖时按完整 TTL 退避，绝不以 1 Hz 自旋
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

/// 网关后台事件驱动配额保鲜任务：
/// - 无已配密钥的活跃供应商、未收到客户端配额查询或离开 5 分钟活跃窗口后立即挂起（零定时轮询、零上游请求）；
/// - 处于活跃窗口内且存在已配置供应商时精确等待至当前缓存 TTL 过期再经 Single-Flight 合并刷新。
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

    #[tokio::test]
    async fn next_background_delay_backs_off_to_ttl_when_expired_and_parks_outside_window() {
        let cache = ProviderQuotaCache::new(60);
        // Never accessed -> park (None).
        assert_eq!(cache.next_background_delay(1_000), None);

        let _ = cache
            .get_or_fetch(true, false, 1_000, || async { sample_resp(1_000, 0) })
            .await;
        // Fresh within 60s TTL -> exact remaining seconds.
        assert_eq!(
            cache.next_background_delay(1_025),
            Some(Duration::from_secs(35))
        );
        // Expired within 5m active window (e.g. skipped refresh) -> back off full TTL (60s), never 1s.
        assert_eq!(
            cache.next_background_delay(1_060),
            Some(Duration::from_secs(60))
        );
        assert_eq!(
            cache.next_background_delay(1_200),
            Some(Duration::from_secs(60))
        );
        // Outside 5m active window -> park (None).
        assert_eq!(cache.next_background_delay(1_301), None);
    }
}
