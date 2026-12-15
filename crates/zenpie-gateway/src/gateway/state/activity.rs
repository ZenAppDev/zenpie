//! 网关真实业务活跃度追踪（供空闲自动重启更新与健康诊断判断「网关是否真正在工作」）。
//!
//! - 推理面中间件（[`track_inference_activity`]）：覆盖全部推理接口、`/mcp`（含握手与工具调用）、
//!   `/v1/media/*` 与零拷贝视频流 `/v1/videos/*/content`，并通过 [`TrackedStream`] 在整个流式响应体
//!   存活期间维持活跃计数；跳过 `/healthz` 与 `/` 探针，避免健康检查干扰空闲计时。
//! - 管理面中间件（[`track_admin_activity`]）：仅记录写操作（非 `GET`/`HEAD`/`OPTIONS` 且非 `/shutdown`），
//!   桌面端与托盘只读轮询（`/status`、`/events`、`/requests/inflight`、`/usage/*`、`/providers/quotas`）
//!   绝不重置空闲计时器。

use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use axum::body::{Body, BodyDataStream, Bytes};
use axum::extract::{Request, State};
use axum::http::Method;
use axum::middleware::Next;
use axum::response::Response;
use futures_util::Stream;

use super::Shared;

impl Shared {
    /// 当前正在处理的活跃业务请求数（覆盖推理、MCP、媒体流、流式响应体与管理写操作）。
    pub fn active_requests(&self) -> u64 {
        self.activity
            .active_count()
            .max(self.inflight.active_count() as u64)
    }

    /// 距离最近一次真实业务活动的连续空闲秒数（存在活跃请求时恒为 `0`）。
    pub fn idle_secs(&self) -> u64 {
        if self.active_requests() > 0 {
            0
        } else {
            self.activity.idle_secs()
        }
    }

    /// 判断网关当前是否无在途请求且已连续空闲至少 `grace`。
    pub fn is_idle_for(&self, grace: Duration) -> bool {
        self.active_requests() == 0 && self.activity.idle_duration() >= grace
    }

    /// 订阅网关优雅停机信号（供无头 `zenpie serve` 后台协程感知停机退出）。
    pub fn subscribe_shutdown(&self) -> tokio::sync::watch::Receiver<bool> {
        self.shutdown.subscribe()
    }
}

/// 网关级纯内存活跃度追踪器（无锁原子计数 + 单调时钟）。
#[derive(Debug)]
pub(crate) struct GatewayActivity {
    origin: Instant,
    active: AtomicU64,
    last_activity_ms: AtomicU64,
}

impl Default for GatewayActivity {
    fn default() -> Self {
        Self::new(Instant::now())
    }
}

impl GatewayActivity {
    pub(crate) fn new(origin: Instant) -> Self {
        Self {
            origin,
            active: AtomicU64::new(0),
            last_activity_ms: AtomicU64::new(0),
        }
    }

    fn now_elapsed_ms(&self) -> u64 {
        u64::try_from(self.origin.elapsed().as_millis()).unwrap_or(u64::MAX)
    }

    /// 登记一次瞬态活动并更新最近活跃时间戳（适用于非 HTTP 写动作或测试）。
    pub(crate) fn touch(&self) {
        self.last_activity_ms
            .store(self.now_elapsed_ms(), Ordering::Release);
    }

    /// 进入一个活跃请求作用域，返回 RAII 守卫；离开或流式响应体 drop 时自动递减并刷新最近活跃时间。
    pub(crate) fn enter(self: &Arc<Self>) -> ActivityGuard {
        self.active.fetch_add(1, Ordering::AcqRel);
        self.touch();
        ActivityGuard {
            tracker: Arc::clone(self),
        }
    }

    /// 当前活跃请求数。
    pub(crate) fn active_count(&self) -> u64 {
        self.active.load(Ordering::Acquire)
    }

    /// 距离最近一次活跃的连续空闲时长（有活跃请求时恒为 `Duration::ZERO`）。
    pub(crate) fn idle_duration(&self) -> Duration {
        if self.active_count() > 0 {
            return Duration::ZERO;
        }
        let now = self.now_elapsed_ms();
        let last = self.last_activity_ms.load(Ordering::Acquire);
        Duration::from_millis(now.saturating_sub(last))
    }

    /// 距离最近一次活跃的连续空闲秒数（有活跃请求时为 `0`）。
    pub(crate) fn idle_secs(&self) -> u64 {
        self.idle_duration().as_secs()
    }

    #[cfg(test)]
    pub(crate) fn rewind_for_test(&self, age: Duration) {
        let now = self.now_elapsed_ms();
        let delta = u64::try_from(age.as_millis()).unwrap_or(u64::MAX);
        self.last_activity_ms
            .store(now.saturating_sub(delta), Ordering::Release);
    }
}

/// 活跃请求 RAII 守卫：无论正常结束、报错还是客户端提前断流取消，均精确释放计数并刷新最近活跃时间。
pub(crate) struct ActivityGuard {
    tracker: Arc<GatewayActivity>,
}

impl Drop for ActivityGuard {
    fn drop(&mut self) {
        self.tracker.touch();
        let _ = self
            .tracker
            .active
            .try_update(Ordering::AcqRel, Ordering::Acquire, |n| {
                Some(n.saturating_sub(1))
            });
    }
}

struct TrackedStream {
    inner: BodyDataStream,
    _guard: ActivityGuard,
}

impl Stream for TrackedStream {
    type Item = Result<Bytes, axum::Error>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        Pin::new(&mut self.inner).poll_next(cx)
    }
}

/// 推理面活跃度中间件：完整覆盖流式响应体生命周期，跳过 `/healthz` 与 `/` 探针。
pub(crate) async fn track_inference_activity(
    State(shared): State<Arc<Shared>>,
    req: Request,
    next: Next,
) -> Response {
    let path = req.uri().path();
    if path == "/healthz" || path == "/" {
        return next.run(req).await;
    }
    let guard = shared.activity.enter();
    let resp = next.run(req).await;
    resp.map(|body| {
        Body::from_stream(TrackedStream {
            inner: body.into_data_stream(),
            _guard: guard,
        })
    })
}

/// 管理面写操作活跃度中间件：只读轮询（`GET`/`HEAD`/`OPTIONS`）与 `/shutdown` 不重置空闲计时。
pub(crate) async fn track_admin_activity(
    State(shared): State<Arc<Shared>>,
    req: Request,
    next: Next,
) -> Response {
    let is_read_only = matches!(*req.method(), Method::GET | Method::HEAD | Method::OPTIONS);
    if is_read_only || req.uri().path() == zenpie_api::paths::SHUTDOWN {
        return next.run(req).await;
    }
    let _guard = shared.activity.enter();
    next.run(req).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn activity_guard_tracks_inflight_and_resets_idle_on_enter_and_drop() {
        let origin = Instant::now() - Duration::from_secs(120);
        let tracker = Arc::new(GatewayActivity::new(origin));
        assert_eq!(tracker.active_count(), 0);
        assert!(tracker.idle_secs() >= 119);

        let g1 = tracker.enter();
        assert_eq!(tracker.active_count(), 1);
        assert_eq!(tracker.idle_secs(), 0);

        let g2 = tracker.enter();
        assert_eq!(tracker.active_count(), 2);
        assert_eq!(tracker.idle_secs(), 0);

        drop(g1);
        assert_eq!(tracker.active_count(), 1);
        assert_eq!(tracker.idle_secs(), 0);

        drop(g2);
        assert_eq!(tracker.active_count(), 0);
        assert!(
            tracker.idle_secs() < 5,
            "dropping last guard must refresh last_activity_ms so idle_secs restarts near 0"
        );
    }

    #[tokio::test]
    async fn streaming_response_holds_active_until_closed_and_readonly_status_preserves_idle() {
        use std::net::SocketAddr;

        use axum::Router;
        use axum::routing::get;
        use zenpie_api::{ADMIN_HEADER, Status as ApiStatus, paths};
        use zenpie_host::wasm::HttpPolicy;
        use zenpie_x::dirs::Dirs;

        use crate::gateway::{GatewayOptions, start};

        let tmp = tempfile::tempdir().expect("tempdir");
        let dirs = Dirs::under(tmp.path());
        let mut opts = GatewayOptions::local(dirs);
        opts.inference_addr = SocketAddr::from(([127, 0, 0, 1], 0));
        opts.admin_addr = SocketAddr::from(([127, 0, 0, 1], 0));
        opts.http_policy = HttpPolicy::permissive_for_tests();
        opts.bootstrap_admin_key = Some("zpa_test_activity_admin".into());
        opts.ipc = false;

        let gw = start(opts).await.expect("start gw");
        let shared = Arc::clone(&gw.shared);
        let admin_base = format!("http://{}", gw.admin_addr);
        let inf_base = format!("http://{}", gw.inference_addr);
        let client = zenpie_core::net::http_client(&zenpie_core::net::NetConfig {
            no_proxy: true,
            ..zenpie_core::net::NetConfig::default()
        })
        .expect("http client");

        // Wait briefly so origin elapsed > 0, then verify read-only GET /status & /healthz
        // never reset idle_secs once elapsed advances.
        tokio::time::sleep(Duration::from_millis(1200)).await;
        shared.activity.rewind_for_test(Duration::from_secs(120));
        let st1_bytes = client
            .get(format!("{admin_base}{}", paths::STATUS))
            .header(ADMIN_HEADER, "zpa_test_activity_admin")
            .send()
            .await
            .expect("status 1")
            .bytes()
            .await
            .expect("status 1 bytes");
        let st1: ApiStatus = serde_json::from_slice(&st1_bytes).expect("decode status 1");
        assert_eq!(st1.active_requests, 0);
        assert!(
            st1.idle_secs >= 1,
            "read-only GET /api/v1/status must not reset idle_secs: {st1:?}"
        );
        let prev_idle = st1.idle_secs;

        let _ = client
            .get(format!("{inf_base}/healthz"))
            .send()
            .await
            .expect("healthz");
        let st2_bytes = client
            .get(format!("{admin_base}{}", paths::STATUS))
            .header(ADMIN_HEADER, "zpa_test_activity_admin")
            .send()
            .await
            .expect("status 2")
            .bytes()
            .await
            .expect("status 2 bytes");
        let st2: ApiStatus = serde_json::from_slice(&st2_bytes).expect("decode status 2");
        assert!(
            st2.idle_secs >= prev_idle,
            "/healthz and GET /status must not reset idle_secs ({} < {prev_idle})",
            st2.idle_secs
        );

        // Mutating admin POST resets idle_secs.
        let _ = client
            .post(format!("{admin_base}{}", paths::STORAGE_CLEAR_CACHE))
            .header(ADMIN_HEADER, "zpa_test_activity_admin")
            .send()
            .await
            .expect("clear cache");
        let st3_bytes = client
            .get(format!("{admin_base}{}", paths::STATUS))
            .header(ADMIN_HEADER, "zpa_test_activity_admin")
            .send()
            .await
            .expect("status 3")
            .bytes()
            .await
            .expect("status 3 bytes");
        let st3: ApiStatus = serde_json::from_slice(&st3_bytes).expect("decode status 3");
        assert_eq!(st3.active_requests, 0);
        assert_eq!(st3.idle_secs, 0, "mutating POST must reset idle_secs to 0");

        // Test TrackedStream middleware holds active_requests == 1 across an open streaming body.
        let (chunk_tx, chunk_rx) = tokio::sync::mpsc::channel::<Result<Bytes, std::io::Error>>(2);
        let stream_rx = std::sync::Mutex::new(Some(chunk_rx));
        let app = Router::new()
            .route(
                "/v1/stream",
                get({
                    let stream_rx = Arc::new(stream_rx);
                    move || {
                        let stream_rx = Arc::clone(&stream_rx);
                        async move {
                            let rx = stream_rx.lock().expect("rx").take().expect("once");
                            let stream = futures_util::stream::unfold(rx, |mut rx| async move {
                                rx.recv().await.map(|item| (item, rx))
                            });
                            Body::from_stream(stream)
                        }
                    }
                }),
            )
            .layer(axum::middleware::from_fn_with_state(
                Arc::clone(&shared),
                track_inference_activity,
            ))
            .with_state(Arc::clone(&shared));

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("addr");
        let srv = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        chunk_tx
            .send(Ok(Bytes::from_static(b"chunk-1")))
            .await
            .expect("send chunk 1");
        let mut resp = client
            .get(format!("http://{addr}/v1/stream"))
            .send()
            .await
            .expect("get stream");
        let first = resp.chunk().await.expect("chunk 1").expect("bytes");
        assert_eq!(&first[..], b"chunk-1");
        assert_eq!(
            shared.active_requests(),
            1,
            "open streaming body must keep active_requests == 1"
        );
        assert_eq!(shared.idle_secs(), 0);
        assert!(!shared.is_idle_for(Duration::ZERO));

        // Finish stream -> active_requests drops back to 0.
        drop(chunk_tx);
        while let Some(_next) = resp.chunk().await.expect("drain") {}
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(shared.active_requests(), 0);

        srv.abort();
        gw.shutdown();
        gw.wait().await;
    }
}
