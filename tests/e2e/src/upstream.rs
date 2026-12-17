use std::collections::{BTreeMap, VecDeque};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::extract::{Request, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;

#[derive(Debug, Clone)]
pub struct Reply {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub chunks: Vec<Bytes>,
    pub delay: Duration,
    pub head_delay: Duration,
}

impl Reply {
    pub fn json(status: u16, v: &serde_json::Value) -> Self {
        Self {
            status,
            headers: vec![("content-type".into(), "application/json".into())],
            chunks: vec![Bytes::from(serde_json::to_vec(v).unwrap_or_default())],
            delay: Duration::ZERO,
            head_delay: Duration::ZERO,
        }
    }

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

    pub fn bytes(status: u16, body: impl Into<Bytes>) -> Self {
        Self {
            status,
            headers: vec![("content-type".into(), "application/octet-stream".into())],
            chunks: vec![body.into()],
            delay: Duration::ZERO,
            head_delay: Duration::ZERO,
        }
    }

    #[must_use]
    pub fn header(mut self, k: &str, v: &str) -> Self {
        self.headers.push((k.into(), v.into()));
        self
    }

    #[must_use]
    pub fn with_head_delay(mut self, delay: Duration) -> Self {
        self.head_delay = delay;
        self
    }
}

#[derive(Debug, Clone)]
pub struct Seen {
    pub method: String,
    pub path: String,
    pub headers: HeaderMap,
    pub body: Bytes,
}

impl Seen {
    pub fn header(&self, name: &str) -> Option<String> {
        self.headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .map(str::to_string)
    }

    pub fn json(&self) -> serde_json::Value {
        serde_json::from_slice(&self.body).unwrap_or(serde_json::Value::Null)
    }
}

pub type Handler = Arc<dyn Fn(&Seen) -> Option<Reply> + Send + Sync>;

#[derive(Default)]
struct Inner {
    queued: BTreeMap<String, VecDeque<Reply>>,
    fixed: BTreeMap<String, Reply>,
    handlers: BTreeMap<String, Handler>,
    seen: Vec<Seen>,
}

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

    pub fn base_url(&self) -> String {
        if self.tls {
            format!("https://localhost:{}", self.addr.port())
        } else {
            format!("http://{}", self.addr)
        }
    }

    pub fn once(&self, method: &str, path: &str, reply: Reply) {
        self.lock()
            .queued
            .entry(key(method, path))
            .or_default()
            .push_back(reply);
    }

    pub fn always(&self, method: &str, path: &str, reply: Reply) {
        self.lock().fixed.insert(key(method, path), reply);
    }

    pub fn handler(
        &self,
        method: &str,
        path: &str,
        h: impl Fn(&Seen) -> Option<Reply> + Send + Sync + 'static,
    ) {
        self.lock().handlers.insert(key(method, path), Arc::new(h));
    }

    pub fn recorded(&self) -> Vec<Seen> {
        self.lock().seen.clone()
    }

    pub fn hits(&self, path_prefix: &str) -> Vec<Seen> {
        self.recorded()
            .into_iter()
            .filter(|s| s.path.starts_with(path_prefix))
            .collect()
    }
}
