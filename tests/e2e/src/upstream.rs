//! 真实 HTTP 的 Fake 上游（docs/architecture/05-e2e-testing.md 的「写测试的规则」一节）：`axum` 监听 `127.0.0.1:0`。
//!
//! - `base_url()` 注入被测配置；
//! - `recorded()` 记录路径、请求头与请求体（核验鉴权、Key 轮换与脱敏）；
//! - 按「方法 + 路径」排队的脚本化响应（先进先出，耗尽后用固定响应），支持分块延迟的流式正文。

use std::collections::{BTreeMap, VecDeque};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::extract::{Request, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;

/// 一条脚本化响应。
#[derive(Debug, Clone)]
pub struct Reply {
    /// 状态码。
    pub status: u16,
    /// 响应头。
    pub headers: Vec<(String, String)>,
    /// 正文分块。
    pub chunks: Vec<Bytes>,
    /// 分块间隔。
    pub delay: Duration,
    /// 发送状态码与响应头前的等待时长（模拟上游 TTFB 与超时）。
    pub head_delay: Duration,
}

impl Reply {
    /// JSON 响应。
    pub fn json(status: u16, v: &serde_json::Value) -> Self {
        Self {
            status,
            headers: vec![("content-type".into(), "application/json".into())],
            chunks: vec![Bytes::from(serde_json::to_vec(v).unwrap_or_default())],
            delay: Duration::ZERO,
            head_delay: Duration::ZERO,
        }
    }

    /// SSE 流。
    pub fn sse(events: &[&str], delay: Duration) -> Self {
        Self {
            status: 200,
            headers: vec![("content-type".into(), "text/event-stream".into())],
            chunks: events
                .iter()
                .map(|e| Bytes::from(format!("data: {e}\n\n")))
                .collect(),
            delay,
            head_delay: Duration::ZERO,
        }
    }

    /// 二进制正文。
    pub fn bytes(status: u16, body: impl Into<Bytes>) -> Self {
        Self {
            status,
            headers: vec![("content-type".into(), "application/octet-stream".into())],
            chunks: vec![body.into()],
            delay: Duration::ZERO,
            head_delay: Duration::ZERO,
        }
    }

    /// 附加响应头。
    #[must_use]
    pub fn header(mut self, k: &str, v: &str) -> Self {
        self.headers.push((k.into(), v.into()));
        self
    }

    /// 在发送响应状态码与响应头之前等待指定时长（模拟上游计算 TTFB 与超时）。
    #[must_use]
    pub fn with_head_delay(mut self, delay: Duration) -> Self {
        self.head_delay = delay;
        self
    }
}

/// 被记录的请求。
#[derive(Debug, Clone)]
pub struct Seen {
    /// 方法。
    pub method: String,
    /// 路径（含查询串）。
    pub path: String,
    /// 请求头。
    pub headers: HeaderMap,
    /// 正文。
    pub body: Bytes,
}

impl Seen {
    /// 取请求头。
    pub fn header(&self, name: &str) -> Option<String> {
        self.headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .map(str::to_string)
    }

    /// 正文 JSON。
    pub fn json(&self) -> serde_json::Value {
        serde_json::from_slice(&self.body).unwrap_or(serde_json::Value::Null)
    }
}

/// 动态处理器：根据请求生成响应（如 MCP JSON-RPC 按 method 回包）。
pub type Handler = Arc<dyn Fn(&Seen) -> Option<Reply> + Send + Sync>;

#[derive(Default)]
struct Inner {
    queued: BTreeMap<String, VecDeque<Reply>>,
    fixed: BTreeMap<String, Reply>,
    handlers: BTreeMap<String, Handler>,
    seen: Vec<Seen>,
}

/// Fake 上游服务。
#[derive(Clone)]
pub struct Upstream {
    addr: SocketAddr,
    inner: Arc<Mutex<Inner>>,
    tls: bool,
    _task: Arc<tokio::task::JoinHandle<()>>,
}

impl std::fmt::Debug for Upstream {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Upstream")
            .field("addr", &self.addr)
            .finish()
    }
}

fn key(method: &str, path: &str) -> String {
    format!("{} {}", method.to_ascii_uppercase(), path)
}

async fn handle(State(inner): State<Arc<Mutex<Inner>>>, req: Request) -> Response {
    let method = req.method().to_string();
    let path = req
        .uri()
        .path_and_query()
        .map_or_else(|| req.uri().path().to_string(), |p| p.as_str().to_string());
    let plain_path = req.uri().path().to_string();
    let headers = req.headers().clone();
    let body = axum::body::to_bytes(req.into_body(), 16 << 20)
        .await
        .unwrap_or_default();
    let seen = Seen {
        method: method.clone(),
        path,
        headers,
        body,
    };
    let reply = {
        let mut g = inner.lock().unwrap_or_else(PoisonError::into_inner);
        g.seen.push(seen.clone());
        let k = key(&method, &plain_path);
        let handler = g.handlers.get(&k).cloned();
        let queued = g.queued.get_mut(&k).and_then(VecDeque::pop_front);
        let fixed = g.fixed.get(&k).cloned();
        drop(g);
        queued.or_else(|| handler.and_then(|h| h(&seen))).or(fixed)
    };
    let Some(reply) = reply else {
        return Response::builder()
            .status(StatusCode::NOT_FOUND)
            .body(Body::from("no fake route"))
            .unwrap_or_default();
    };
    if !reply.head_delay.is_zero() {
        tokio::time::sleep(reply.head_delay).await;
    }
    let mut builder = Response::builder().status(reply.status);
    for (k, v) in &reply.headers {
        builder = builder.header(k, v);
    }
    let chunks = reply.chunks.clone();
    let delay = reply.delay;
    let stream = futures_util::stream::unfold(chunks.into_iter(), move |mut it| async move {
        let next = it.next()?;
        if !delay.is_zero() {
            tokio::time::sleep(delay).await;
        }
        Some((Ok::<_, std::io::Error>(next), it))
    });
    builder.body(Body::from_stream(stream)).unwrap_or_default()
}

/// TLS 监听：握手失败的连接直接丢弃，继续等下一个。
struct TlsListener {
    tcp: tokio::net::TcpListener,
    acceptor: tokio_rustls::TlsAcceptor,
}

impl axum::serve::Listener for TlsListener {
    type Io = tokio_rustls::server::TlsStream<tokio::net::TcpStream>;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        loop {
            let Ok((tcp, addr)) = self.tcp.accept().await else {
                continue;
            };
            if let Ok(tls) = self.acceptor.accept(tcp).await {
                return (tls, addr);
            }
        }
    }

    fn local_addr(&self) -> std::io::Result<Self::Addr> {
        self.tcp.local_addr()
    }
}

impl Upstream {
    fn router(inner: &Arc<Mutex<Inner>>) -> axum::Router {
        axum::Router::new()
            .fallback(handle)
            .with_state(Arc::clone(inner))
    }

    /// 启动（明文 HTTP）。
    pub async fn start() -> Self {
        let inner = Arc::new(Mutex::new(Inner::default()));
        let app = Self::router(&inner);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("addr");
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Self {
            addr,
            inner,
            tls: false,
            _task: Arc::new(task),
        }
    }

    /// 启动 HTTPS（测试 CA 签发、SAN `localhost`；被测方需信任 [`crate::netfakes::test_ca_pem`]）。
    pub async fn start_tls() -> Self {
        let inner = Arc::new(Mutex::new(Inner::default()));
        let app = Self::router(&inner);
        let tcp = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = tcp.local_addr().expect("addr");
        let listener = TlsListener {
            tcp,
            acceptor: crate::netfakes::tls_acceptor(),
        };
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Self {
            addr,
            inner,
            tls: true,
            _task: Arc::new(task),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// `http://127.0.0.1:<port>`；HTTPS 模式为 `https://localhost:<port>`（证书 SAN）。
    pub fn base_url(&self) -> String {
        if self.tls {
            format!("https://localhost:{}", self.addr.port())
        } else {
            format!("http://{}", self.addr)
        }
    }

    /// 排队一次性响应。
    pub fn once(&self, method: &str, path: &str, reply: Reply) {
        self.lock()
            .queued
            .entry(key(method, path))
            .or_default()
            .push_back(reply);
    }

    /// 固定响应（队列耗尽后使用）。
    pub fn always(&self, method: &str, path: &str, reply: Reply) {
        self.lock().fixed.insert(key(method, path), reply);
    }

    /// 动态处理器。
    pub fn handler(
        &self,
        method: &str,
        path: &str,
        h: impl Fn(&Seen) -> Option<Reply> + Send + Sync + 'static,
    ) {
        self.lock().handlers.insert(key(method, path), Arc::new(h));
    }

    /// 已记录的请求。
    pub fn recorded(&self) -> Vec<Seen> {
        self.lock().seen.clone()
    }

    /// 命中某路径的请求。
    pub fn hits(&self, path_prefix: &str) -> Vec<Seen> {
        self.recorded()
            .into_iter()
            .filter(|s| s.path.starts_with(path_prefix))
            .collect()
    }
}
