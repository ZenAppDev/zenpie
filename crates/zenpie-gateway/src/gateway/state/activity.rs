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
    pub fn active_requests(&self) -> u64 {
        self.activity
            .active_count()
            .max(self.inflight.active_count() as u64)
    }

    pub fn idle_secs(&self) -> u64 {
        if self.active_requests() > 0 {
            0
        } else {
            self.activity.idle_secs()
        }
    }

    pub fn is_idle_for(&self, grace: Duration) -> bool {
        self.active_requests() == 0 && self.activity.idle_duration() >= grace
    }

    pub fn subscribe_shutdown(&self) -> tokio::sync::watch::Receiver<bool> {
        self.shutdown.subscribe()
    }
}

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

    pub(crate) fn touch(&self) {
        self.last_activity_ms
            .store(self.now_elapsed_ms(), Ordering::Release);
    }

    pub(crate) fn enter(self: &Arc<Self>) -> ActivityGuard {
        self.active.fetch_add(1, Ordering::AcqRel);
        self.touch();
        ActivityGuard {
            tracker: Arc::clone(self),
        }
    }

    pub(crate) fn active_count(&self) -> u64 {
        self.active.load(Ordering::Acquire)
    }

    pub(crate) fn idle_duration(&self) -> Duration {
        if self.active_count() > 0 {
            return Duration::ZERO;
        }
        let now = self.now_elapsed_ms();
        let last = self.last_activity_ms.load(Ordering::Acquire);
        Duration::from_millis(now.saturating_sub(last))
    }

    pub(crate) fn idle_secs(&self) -> u64 {
        self.idle_duration().as_secs()
    }
}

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
