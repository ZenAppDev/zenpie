//! 进程内 Fake 上游（docs/architecture/05-e2e-testing.md 的「写测试的规则」一节）。
//!
//! [`FakeHttp`] 直接实现宿主的 [`HttpTransport`]，按 URL 返回脚本化响应并记录每个请求；
//! 用于验证插件经宿主发出的请求（白名单、请求头、请求体）与 `BodyHandle` 流式路径，零真实网络。

use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use bytes::Bytes;
use zenpie_host::bus::{BoxFuture, PluginError};
use zenpie_host::wasm::{Body, HttpTransport, InboundResponse, OutboundRequest};

/// 一条脚本化响应。
#[derive(Debug, Clone)]
pub struct FakeResponse {
    /// 状态码。
    pub status: u16,
    /// 响应头。
    pub headers: Vec<(String, Vec<u8>)>,
    /// 响应体分块（逐块交付，模拟网络分片）。
    pub chunks: Vec<Bytes>,
    /// 每块之间的间隔。
    pub chunk_delay: Duration,
    /// 返回响应头之前的等待（模拟非流式上游生成完整回复才回头）。
    pub head_delay: Duration,
}

impl FakeResponse {
    /// 单块 200 响应。
    pub fn ok(body: impl Into<Bytes>) -> Self {
        Self::status(200, body)
    }

    /// 指定状态码的单块响应。
    pub fn status(status: u16, body: impl Into<Bytes>) -> Self {
        Self {
            status,
            headers: Vec::new(),
            chunks: vec![body.into()],
            chunk_delay: Duration::ZERO,
            head_delay: Duration::ZERO,
        }
    }

    /// 多块流式响应（如 SSE）。
    pub fn stream(chunks: Vec<Bytes>, delay: Duration) -> Self {
        Self {
            status: 200,
            headers: vec![("content-type".into(), b"text/event-stream".to_vec())],
            chunks,
            chunk_delay: delay,
            head_delay: Duration::ZERO,
        }
    }

    /// 等 `delay` 之后才返回响应头。
    pub fn with_head_delay(mut self, delay: Duration) -> Self {
        self.head_delay = delay;
        self
    }
}

/// 被记录下来的一次请求。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordedRequest {
    /// 方法。
    pub method: String,
    /// URL。
    pub url: String,
    /// 请求头。
    pub headers: Vec<(String, Vec<u8>)>,
    /// 请求体。
    pub body: Vec<u8>,
}

impl RecordedRequest {
    /// 按名字取请求头（UTF-8 有损）。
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

/// 进程内 Fake HTTP 上游。
#[derive(Debug, Clone, Default)]
pub struct FakeHttp {
    inner: Arc<Mutex<Inner>>,
}

impl FakeHttp {
    /// 新建。
    pub fn new() -> Self {
        Self::default()
    }

    /// 为某个 URL 追加一次性响应（先进先出）。
    pub fn respond_once(&self, url: &str, resp: FakeResponse) {
        self.lock()
            .routes
            .entry(url.to_string())
            .or_default()
            .push_back(resp);
    }

    /// 为某个 URL 设置一次性响应耗尽后的固定响应。
    pub fn respond_always(&self, url: &str, resp: FakeResponse) {
        self.lock().fallback.insert(url.to_string(), resp);
    }

    /// 已记录的请求。
    pub fn recorded(&self) -> Vec<RecordedRequest> {
        self.lock().recorded.clone()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// 作为宿主服务注入。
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
