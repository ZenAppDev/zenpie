use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use bytes::Bytes;
use zenpie_host::bus::{BoxFuture, PluginError};
use zenpie_host::wasm::{Body, HttpTransport, InboundResponse, OutboundRequest};

#[derive(Debug, Clone)]
pub struct FakeResponse {
    pub status: u16,
    pub headers: Vec<(String, Vec<u8>)>,
    pub chunks: Vec<Bytes>,
    pub chunk_delay: Duration,
    pub head_delay: Duration,
}

impl FakeResponse {
    pub fn ok(body: impl Into<Bytes>) -> Self {
        Self::status(200, body)
    }

    pub fn status(status: u16, body: impl Into<Bytes>) -> Self {
        Self {
            status,
            headers: Vec::new(),
            chunks: vec![body.into()],
            chunk_delay: Duration::ZERO,
            head_delay: Duration::ZERO,
        }
    }

    pub fn stream(chunks: Vec<Bytes>, delay: Duration) -> Self {
        Self {
            status: 200,
            headers: vec![("content-type".into(), b"text/event-stream".to_vec())],
            chunks,
            chunk_delay: delay,
            head_delay: Duration::ZERO,
        }
    }

    pub fn with_head_delay(mut self, delay: Duration) -> Self {
        self.head_delay = delay;
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordedRequest {
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, Vec<u8>)>,
    pub body: Vec<u8>,
}

impl RecordedRequest {
    pub fn header(&self, name: &str) -> Option<String> {
        self.headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| String::from_utf8_lossy(v).into_owned())
    }
}

#[derive(Debug, Default)]
struct Inner {
    routes: BTreeMap<String, VecDeque<FakeResponse>>,
    fallback: BTreeMap<String, FakeResponse>,
    recorded: Vec<RecordedRequest>,
}

#[derive(Debug, Clone, Default)]
pub struct FakeHttp {
    inner: Arc<Mutex<Inner>>,
}

impl FakeHttp {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn respond_once(&self, url: &str, resp: FakeResponse) {
        self.lock()
            .routes
            .entry(url.to_string())
            .or_default()
            .push_back(resp);
    }

    pub fn respond_always(&self, url: &str, resp: FakeResponse) {
        self.lock().fallback.insert(url.to_string(), resp);
    }

    pub fn recorded(&self) -> Vec<RecordedRequest> {
        self.lock().recorded.clone()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn transport(&self) -> Arc<dyn HttpTransport> {
        Arc::new(self.clone())
    }
}

impl HttpTransport for FakeHttp {
    fn send(
        &self,
        req: OutboundRequest,
    ) -> BoxFuture<'static, Result<InboundResponse, PluginError>> {
        let this = self.clone();
        Box::pin(async move {
            let body = match req.body {
                Some(b) => b.collect().await?,
                None => Vec::new(),
            };
            let resp = {
                let mut inner = this.lock();
                inner.recorded.push(RecordedRequest {
                    method: req.method.clone(),
                    url: req.url.clone(),
                    headers: req.headers.clone(),
                    body,
                });
                let once = inner.routes.get_mut(&req.url).and_then(VecDeque::pop_front);
                once.or_else(|| inner.fallback.get(&req.url).cloned())
            };
            let resp = resp.unwrap_or_else(|| FakeResponse::status(404, "no fake route"));
            if !resp.head_delay.is_zero() {
                tokio::time::sleep(resp.head_delay).await;
            }
            let (tx, body) = Body::channel(4);
            let chunks = resp.chunks;
            let delay = resp.chunk_delay;
            tokio::spawn(async move {
                for c in chunks {
                    if !delay.is_zero() {
                        tokio::time::sleep(delay).await;
                    }
                    if tx.send(Ok(c)).await.is_err() {
                        return;
                    }
                }
            });
            Ok(InboundResponse {
                status: resp.status,
                headers: resp.headers,
                body,
            })
        })
    }
}
