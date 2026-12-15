//! 用量与供应商配额的 60 秒桌面端缓存与定时后台刷新辅助模块。
//!
//! - 启动完成与每 60 秒后台静默刷新一次（`force = false`，命中网关 60 秒缓存，避免切换页面反复查上游）；
//! - 仅在缓存为空/过期（`>= 60s`）或用户点击手动刷新 / 增删密钥（`force = true`）时发起拉取；
//! - 并发单飞去重（`quota_in_flight`），避免重复请求叠加。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::sync::mpsc::UnboundedSender;

use super::Update;
use crate::client::AdminClient;

/// 桌面端供应商配额缓存有效期与后台自动刷新间隔（60 秒）。
pub(crate) const QUOTA_CACHE_TTL: Duration = Duration::from_secs(60);

/// 桌面端配额缓存有效期（秒，供 `LiveMatrix` Unix 时间戳判断）。
pub(crate) const QUOTA_CACHE_TTL_SECS: u64 = 60;

/// 共享的最近一次成功拉取配额时间槽位（切换工作区或重置缓存时清空）。
pub(super) type QuotaFetchStamp = Arc<Mutex<Option<Instant>>>;

/// 判断当前桌面端配额缓存是否仍处于 60 秒新鲜期内。
pub(super) fn is_quota_cache_fresh(
    last_fetched: Option<Instant>,
    now: Instant,
    ttl: Duration,
) -> bool {
    last_fetched.is_some_and(|ts| now.saturating_duration_since(ts) < ttl)
}

/// 判断是否应发起一次配额请求（`force = true` 时总是放行，否则仅在缓存为空或已过期时放行）。
pub(super) fn should_fetch_quotas(
    last_fetched: Option<Instant>,
    now: Instant,
    ttl: Duration,
    force: bool,
) -> bool {
    force || !is_quota_cache_fresh(last_fetched, now, ttl)
}

/// 记录最近一次成功拉取配额的时间戳。
pub(super) fn mark_quota_fetched(stamp: &QuotaFetchStamp, at: Instant) {
    if let Ok(mut guard) = stamp.lock() {
        *guard = Some(at);
    }
}

/// 清空配额缓存时间戳（切换工作区或凭据变更后立即失效）。
pub(super) fn invalidate_quota_stamp(stamp: &QuotaFetchStamp) {
    if let Ok(mut guard) = stamp.lock() {
        *guard = None;
    }
}

fn read_quota_stamp(stamp: &QuotaFetchStamp) -> Option<Instant> {
    stamp.lock().ok().and_then(|g| *g)
}

struct QuotaInFlightGuard {
    in_flight: Arc<AtomicBool>,
    loading_tx: Option<UnboundedSender<Update>>,
}

impl Drop for QuotaInFlightGuard {
    fn drop(&mut self) {
        if let Some(tx) = &self.loading_tx {
            let _ = tx.send(Update::ProviderQuotasLoading(false));
        }
        self.in_flight.store(false, Ordering::Release);
    }
}

/// 异步触发一次配额刷新（自动按 60 秒 TTL 与单飞标志防抖）。
///
/// 返回 `true` 表示确实派发了异步拉取；返回 `false` 表示命中缓存或已有请求在途。
pub(super) fn spawn_quota_refresh(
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
            loading_tx: show_loading.then(|| tx.clone()),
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
