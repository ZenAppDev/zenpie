use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use bytes::Bytes;
use http::header::{
    AUTHORIZATION, CONTENT_LENGTH, CONTENT_TYPE, COOKIE, LOCATION, PROXY_AUTHORIZATION, USER_AGENT,
};
use http::{HeaderMap, HeaderName, HeaderValue, Method, Request, StatusCode, Uri};
use http_body::Body as _;
use http_body_util::{BodyExt, Full};
use hyper::body::Incoming;
use hyper_util::client::legacy::Client as HyperClient;
use hyper_util::client::legacy::connect::{Connected, Connection};
use hyper_util::rt::{TokioExecutor, TokioIo};

pub use crate::transport::{DnsPolicy, MaybeTlsStream};
pub use crate::url::Url;
pub use http::Method as HttpMethod;

use crate::proxy::ResolvedProxy;
use crate::transport::{ConnectTarget, TransportError, basic_proxy_auth_header};

const DEFAULT_POOL_IDLE_TIMEOUT: Duration = Duration::from_secs(90);
const DEFAULT_POOL_MAX_IDLE_PER_HOST: usize = 32;

#[derive(Debug)]
pub enum HttpError {
    Timeout(String),
    Connect(String),
    Status { status: StatusCode, url: String },
    InvalidUrl(String),
    InvalidHeader(String),
    Proxy(String),
    Body(String),
    Other(String),
}

impl HttpError {
    pub fn is_timeout(&self) -> bool {
        matches!(self, Self::Timeout(_))
    }

    pub fn is_connect(&self) -> bool {
        matches!(self, Self::Connect(_) | Self::Proxy(_))
    }

    pub fn without_url(self) -> Self {
        match self {
            Self::Status { status, .. } => Self::Status {
                status,
                url: String::new(),
            },
            Self::Timeout(_) => Self::Timeout("request timed out".into()),
            other => other,
        }
    }
}

impl fmt::Display for HttpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Timeout(msg) => write!(f, "request timeout: {msg}"),
            Self::Connect(msg) => write!(f, "connection error: {msg}"),
            Self::Status { status, url } => write!(f, "HTTP {status} for {url}"),
            Self::InvalidUrl(msg) => write!(f, "invalid url: {msg}"),
            Self::InvalidHeader(msg) => write!(f, "invalid header: {msg}"),
            Self::Proxy(msg) => write!(f, "proxy error: {msg}"),
            Self::Body(msg) => write!(f, "body error: {msg}"),
            Self::Other(msg) => f.write_str(msg),
        }
    }
}

impl std::error::Error for HttpError {}

impl From<TransportError> for HttpError {
    fn from(err: TransportError) -> Self {
        match err {
            TransportError::Timeout(msg) => Self::Timeout(msg),
            TransportError::Connect(msg) => Self::Connect(msg),
            TransportError::InvalidUrl(msg) => Self::InvalidUrl(msg),
            TransportError::Proxy(msg) => Self::Proxy(msg),
        }
    }
}

pub struct HttpStream {
    io: TokioIo<MaybeTlsStream>,
    is_proxied_http: bool,
}

impl hyper::rt::Read for HttpStream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: hyper::rt::ReadBufCursor<'_>,
    ) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.io).poll_read(cx, buf)
    }
}

impl hyper::rt::Write for HttpStream {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        Pin::new(&mut self.io).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.io).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.io).poll_shutdown(cx)
    }
}

impl Connection for HttpStream {
    fn connected(&self) -> Connected {
        Connected::new().proxy(self.is_proxied_http)
    }
}

#[derive(Clone)]
struct HttpConnector {
    tls: Arc<rustls::ClientConfig>,
    connect_timeout: Duration,
    resolved_proxy: Option<ResolvedProxy>,
    dns: DnsPolicy,
}

impl fmt::Debug for HttpConnector {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HttpConnector")
            .field("connect_timeout", &self.connect_timeout)
            .field(
                "has_proxy",
                &self
                    .resolved_proxy
                    .as_ref()
                    .is_some_and(ResolvedProxy::has_proxy),
            )
            .field("dns", &self.dns)
            .finish()
    }
}

impl tower::Service<Uri> for HttpConnector {
    type Response = HttpStream;
    type Error = HttpError;
    type Future =
        Pin<Box<dyn Future<Output = Result<Self::Response, Self::Error>> + Send + 'static>>;

    fn poll_ready(&mut self, _cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        Poll::Ready(Ok(()))
    }

    fn call(&mut self, dst: Uri) -> Self::Future {
        let tls = Arc::clone(&self.tls);
        let connect_timeout = self.connect_timeout;
        let resolved_proxy = self.resolved_proxy.clone();
        let dns = self.dns;
        Box::pin(async move {
            let scheme = dst.scheme_str().unwrap_or("http");
            let is_tls = match scheme {
                "https" => true,
                "http" => false,
                other => {
                    return Err(HttpError::InvalidUrl(format!(
                        "unsupported scheme: {other}"
                    )));
                }
            };
            let host = dst
                .host()
                .ok_or_else(|| HttpError::InvalidUrl("missing host".into()))?;
            let port = dst.port_u16().unwrap_or(if is_tls { 443 } else { 80 });
            let (stream, is_proxied_http) = crate::transport::connect_stream(
                ConnectTarget {
                    host,
                    port,
                    is_tls,
                    tunnel_plain_http: false,
                },
                resolved_proxy.as_ref(),
                dns,
                &tls,
                connect_timeout,
            )
            .await?;
            Ok(HttpStream {
                io: TokioIo::new(stream),
                is_proxied_http,
            })
        })
    }
}

pub struct ClientBuilder {
    tls: Option<Arc<rustls::ClientConfig>>,
    connect_timeout: Duration,
    timeout: Option<Duration>,
    pool_idle_timeout: Duration,
    pool_max_idle_per_host: usize,
    user_agent: Option<String>,
    redirect_limit: usize,
    resolved_proxy: Option<ResolvedProxy>,
    dns: DnsPolicy,
}

impl Default for ClientBuilder {
    fn default() -> Self {
        Self::new()
    }
}

impl ClientBuilder {
    pub fn new() -> Self {
        Self {
            tls: None,
            connect_timeout: Duration::from_secs(10),
            timeout: None,
            pool_idle_timeout: DEFAULT_POOL_IDLE_TIMEOUT,
            pool_max_idle_per_host: DEFAULT_POOL_MAX_IDLE_PER_HOST,
            user_agent: None,
            redirect_limit: 10,
            resolved_proxy: None,
            dns: DnsPolicy::Unrestricted,
        }
    }

    pub fn use_preconfigured_tls(mut self, tls: Arc<rustls::ClientConfig>) -> Self {
        self.tls = Some(tls);
        self
    }

    pub fn connect_timeout(mut self, timeout: Duration) -> Self {
        self.connect_timeout = timeout;
        self
    }

    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = Some(timeout);
        self
    }

    pub fn pool_idle_timeout(mut self, timeout: Duration) -> Self {
        self.pool_idle_timeout = timeout;
        self
    }

    pub fn pool_max_idle_per_host(mut self, max: usize) -> Self {
        self.pool_max_idle_per_host = max;
        self
    }

    pub fn user_agent(mut self, ua: impl Into<String>) -> Self {
        self.user_agent = Some(ua.into());
        self
    }

    pub fn redirect_limit(mut self, limit: usize) -> Self {
        self.redirect_limit = limit;
        self
    }

    pub fn no_proxy(mut self) -> Self {
        self.resolved_proxy = Some(ResolvedProxy::direct());
        self
    }

    pub fn resolved_proxy(mut self, proxy: ResolvedProxy) -> Self {
        self.resolved_proxy = Some(proxy);
        self
    }

    pub fn dns_policy(mut self, policy: DnsPolicy) -> Self {
        self.dns = policy;
        self
    }

    pub fn build(self) -> Result<Client, HttpError> {
        let tls = match self.tls {
            Some(cfg) => cfg,
            None => {
                crate::tls::default_client_config().map_err(|e| HttpError::Other(e.to_string()))?
            }
        };
        let connector = HttpConnector {
            tls,
            connect_timeout: self.connect_timeout,
            resolved_proxy: self.resolved_proxy.clone(),
            dns: self.dns,
        };
        let hyper = HyperClient::builder(TokioExecutor::new())
            .pool_idle_timeout(self.pool_idle_timeout)
            .pool_max_idle_per_host(self.pool_max_idle_per_host)
            .build(connector);
        Ok(Client {
            inner: Arc::new(ClientInner {
                hyper,
                default_timeout: self.timeout,
                user_agent: self.user_agent,
                redirect_limit: self.redirect_limit,
                resolved_proxy: self.resolved_proxy,
            }),
        })
    }
}

struct ClientInner {
    hyper: HyperClient<HttpConnector, Full<Bytes>>,
    default_timeout: Option<Duration>,
    user_agent: Option<String>,
    redirect_limit: usize,
    resolved_proxy: Option<ResolvedProxy>,
}

impl fmt::Debug for ClientInner {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Client")
            .field("redirect_limit", &self.redirect_limit)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Debug)]
pub struct Client {
    inner: Arc<ClientInner>,
}

pub trait IntoUrl {
    fn into_url(self) -> Result<Url, HttpError>;
}

impl IntoUrl for &str {
    fn into_url(self) -> Result<Url, HttpError> {
        Url::parse(self).map_err(|e| HttpError::InvalidUrl(e.to_string()))
    }
}

impl IntoUrl for String {
    fn into_url(self) -> Result<Url, HttpError> {
        Url::parse(&self).map_err(|e| HttpError::InvalidUrl(e.to_string()))
    }
}

impl IntoUrl for &String {
    fn into_url(self) -> Result<Url, HttpError> {
        Url::parse(self).map_err(|e| HttpError::InvalidUrl(e.to_string()))
    }
}

impl IntoUrl for Url {
    fn into_url(self) -> Result<Url, HttpError> {
        Ok(self)
    }
}

impl IntoUrl for &Url {
    fn into_url(self) -> Result<Url, HttpError> {
        Ok(self.clone())
    }
}

impl Client {
    pub fn builder() -> ClientBuilder {
        ClientBuilder::new()
    }

    pub fn request(&self, method: Method, url: impl IntoUrl) -> RequestBuilder {
        RequestBuilder {
            client: self.clone(),
            method,
            url: url.into_url(),
            headers: HeaderMap::new(),
            body: Bytes::new(),
            timeout: self.inner.default_timeout,
            header_err: None,
        }
    }

    pub fn get(&self, url: impl IntoUrl) -> RequestBuilder {
        self.request(Method::GET, url)
    }

    pub fn post(&self, url: impl IntoUrl) -> RequestBuilder {
        self.request(Method::POST, url)
    }
}

pub struct RequestBuilder {
    client: Client,
    method: Method,
    url: Result<Url, HttpError>,
    headers: HeaderMap,
    body: Bytes,
    timeout: Option<Duration>,
    header_err: Option<HttpError>,
}

impl RequestBuilder {
    pub fn header<K, V>(mut self, key: K, value: V) -> Self
    where
        K: TryInto<HeaderName>,
        K::Error: fmt::Display,
        V: TryInto<HeaderValue>,
        V::Error: fmt::Display,
    {
        if self.header_err.is_none() {
            match (key.try_into(), value.try_into()) {
                (Ok(name), Ok(val)) => {
                    self.headers.append(name, val);
                }
                (Err(e), _) => self.header_err = Some(HttpError::InvalidHeader(e.to_string())),
                (_, Err(e)) => self.header_err = Some(HttpError::InvalidHeader(e.to_string())),
            }
        }
        self
    }

    pub fn body(mut self, body: impl Into<Bytes>) -> Self {
        self.body = body.into();
        self
    }

    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = Some(timeout);
        self
    }

    pub async fn send(self) -> Result<Response, HttpError> {
        if let Some(err) = self.header_err {
            return Err(err);
        }
        let mut current_url = self.url?;
        let mut method = self.method;
        let mut headers = self.headers;
        let mut body = self.body;
        if !headers.contains_key(USER_AGENT)
            && let Some(ua) = &self.client.inner.user_agent
            && let Ok(val) = HeaderValue::from_str(ua)
        {
            headers.insert(USER_AGENT, val);
        }
        let deadline = self.timeout.map(|d| tokio::time::Instant::now() + d);
        let max_redirects = self.client.inner.redirect_limit;

        for hop in 0..=max_redirects {
            let uri: Uri = current_url
                .as_str()
                .parse()
                .map_err(|e| HttpError::InvalidUrl(format!("{e}")))?;
            let mut req_builder = Request::builder().method(method.clone()).uri(uri);
            let proxy_auth = (current_url.scheme() == "http")
                .then(|| {
                    self.client
                        .inner
                        .resolved_proxy
                        .as_ref()
                        .and_then(|p| p.raw_proxy_for_url(current_url.as_str()))
                        .and_then(|raw| Url::parse(raw).ok())
                        .filter(|u| matches!(u.scheme(), "http" | "https"))
                        .and_then(|u| basic_proxy_auth_header(&u))
                        .and_then(|auth| HeaderValue::from_str(&auth).ok())
                })
                .flatten();
            for (name, val) in &headers {
                if proxy_auth.is_some() && name == PROXY_AUTHORIZATION {
                    continue;
                }
                req_builder = req_builder.header(name, val);
            }
            if let Some(val) = proxy_auth {
                req_builder = req_builder.header(PROXY_AUTHORIZATION, val);
            }
            let req = req_builder
                .body(Full::new(body.clone()))
                .map_err(|e| HttpError::Other(e.to_string()))?;

            let fut = self.client.inner.hyper.request(req);
            let res = if let Some(dl) = deadline {
                tokio::time::timeout_at(dl, fut)
                    .await
                    .map_err(|_| HttpError::Timeout(current_url.as_str().to_string()))?
            } else {
                fut.await
            };
            let resp = res.map_err(|e| {
                if e.is_connect() {
                    HttpError::Connect(e.to_string())
                } else {
                    HttpError::Other(e.to_string())
                }
            })?;
            let status = resp.status();
            if max_redirects > 0
                && matches!(
                    status,
                    StatusCode::MOVED_PERMANENTLY
                        | StatusCode::FOUND
                        | StatusCode::SEE_OTHER
                        | StatusCode::TEMPORARY_REDIRECT
                        | StatusCode::PERMANENT_REDIRECT
                )
                && let Some(loc) = resp.headers().get(LOCATION).and_then(|v| v.to_str().ok())
            {
                if hop == max_redirects {
                    return Err(HttpError::Other("too many redirects".into()));
                }
                let next_url = current_url
                    .join(loc.trim())
                    .map_err(|e| HttpError::InvalidUrl(e.to_string()))?;
                let same_origin = next_url.scheme() == current_url.scheme()
                    && next_url.host_str() == current_url.host_str()
                    && next_url.port_or_known_default() == current_url.port_or_known_default();
                if !same_origin {
                    headers.remove(AUTHORIZATION);
                    headers.remove(COOKIE);
                    headers.remove(PROXY_AUTHORIZATION);
                }
                if status == StatusCode::SEE_OTHER
                    || (matches!(status, StatusCode::MOVED_PERMANENTLY | StatusCode::FOUND)
                        && method == Method::POST)
                {
                    method = Method::GET;
                    body = Bytes::new();
                    headers.remove(CONTENT_TYPE);
                    headers.remove(CONTENT_LENGTH);
                }
                current_url = next_url;
                continue;
            }
            let (parts, incoming) = resp.into_parts();
            return Ok(Response {
                status: parts.status,
                headers: parts.headers,
                url: current_url,
                body: incoming,
                deadline,
            });
        }
        Err(HttpError::Other("too many redirects".into()))
    }
}

pub struct Response {
    status: StatusCode,
    headers: HeaderMap,
    url: Url,
    body: Incoming,
    deadline: Option<tokio::time::Instant>,
}

impl Response {
    pub fn status(&self) -> StatusCode {
        self.status
    }

    pub fn headers(&self) -> &HeaderMap {
        &self.headers
    }

    pub fn content_length(&self) -> Option<u64> {
        self.body.size_hint().exact().or_else(|| {
            self.headers
                .get(CONTENT_LENGTH)
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.trim().parse().ok())
        })
    }

    pub fn error_for_status(self) -> Result<Self, HttpError> {
        if self.status.is_client_error() || self.status.is_server_error() {
            Err(HttpError::Status {
                status: self.status,
                url: self.url.to_string(),
            })
        } else {
            Ok(self)
        }
    }

    pub async fn chunk(&mut self) -> Result<Option<Bytes>, HttpError> {
        loop {
            let next = if let Some(dl) = self.deadline {
                tokio::time::timeout_at(dl, self.body.frame())
                    .await
                    .map_err(|_| HttpError::Timeout("reading response chunk".into()))?
            } else {
                self.body.frame().await
            };
            match next {
                None => return Ok(None),
                Some(Err(e)) => return Err(HttpError::Body(e.to_string())),
                Some(Ok(frame)) => {
                    if let Ok(data) = frame.into_data()
                        && !data.is_empty()
                    {
                        return Ok(Some(data));
                    }
                }
            }
        }
    }

    pub async fn bytes(mut self) -> Result<Bytes, HttpError> {
        let mut out = Vec::new();
        while let Some(chunk) = self.chunk().await? {
            out.extend_from_slice(&chunk);
        }
        Ok(Bytes::from(out))
    }

    pub async fn text(self) -> Result<String, HttpError> {
        let bytes = self.bytes().await?;
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    }
}

#[derive(Debug)]
pub enum BoundedReadError {
    TooLarge { limit: usize },
    Http(HttpError),
}

impl fmt::Display for BoundedReadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooLarge { limit } => write!(f, "响应体超过大小上限 {limit} 字节"),
            Self::Http(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for BoundedReadError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::TooLarge { .. } => None,
            Self::Http(e) => Some(e),
        }
    }
}

/// Streams a `Response` into memory up to `max_bytes`, failing early on `Content-Length`
/// or as soon as received chunks exceed `max_bytes`.
pub async fn read_bounded_bytes(
    mut resp: Response,
    max_bytes: usize,
) -> Result<Vec<u8>, BoundedReadError> {
    if resp.content_length().is_some_and(|n| n > max_bytes as u64) {
        return Err(BoundedReadError::TooLarge { limit: max_bytes });
    }
    let initial_cap = resp
        .content_length()
        .and_then(|n| usize::try_from(n).ok())
        .map_or(0, |n| n.min(max_bytes).min(64 * 1024));
    let mut out = Vec::with_capacity(initial_cap);
    while let Some(chunk) = resp.chunk().await.map_err(BoundedReadError::Http)? {
        if out.len().saturating_add(chunk.len()) > max_bytes {
            return Err(BoundedReadError::TooLarge { limit: max_bytes });
        }
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}

/// Streams at most `max_bytes` from `resp` for diagnostics/error snippets, stopping cleanly once
/// `max_bytes` are read without failing on oversized bodies.
pub async fn read_bounded_prefix(mut resp: Response, max_bytes: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(max_bytes.min(4096));
    while out.len() < max_bytes {
        match resp.chunk().await {
            Ok(Some(chunk)) => {
                let take = (max_bytes - out.len()).min(chunk.len());
                out.extend_from_slice(&chunk[..take]);
                if take < chunk.len() {
                    break;
                }
            }
            Ok(None) | Err(_) => break,
        }
    }
    out
}

#[cfg(test)]
mod bounded_tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    fn test_client() -> Client {
        let tls = crate::tls::shared_client_config(crate::tls::RootPolicy::Empty).expect("tls");
        Client::builder()
            .use_preconfigured_tls(tls)
            .no_proxy()
            .build()
            .expect("client")
    }

    #[tokio::test]
    async fn read_bounded_bytes_enforces_limit_for_chunked_and_content_length() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("addr");
        let server = tokio::spawn(async move {
            for _ in 0..3 {
                if let Ok((mut sock, _)) = listener.accept().await {
                    let mut req = [0u8; 512];
                    let n = sock.read(&mut req).await.unwrap_or(0);
                    let req_str = String::from_utf8_lossy(&req[..n]);
                    if req_str.starts_with("GET /ok ") {
                        let _ = sock
                            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhello")
                            .await;
                    } else if req_str.starts_with("GET /chunked ") {
                        let _ = sock
                            .write_all(
                                b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n6\r\n123456\r\n6\r\n789012\r\n0\r\n\r\n",
                            )
                            .await;
                    } else {
                        let _ = sock
                            .write_all(
                                b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\n12345678901234567890",
                            )
                            .await;
                    }
                }
            }
        });

        let client = test_client();

        let resp_ok = client
            .get(format!("http://{addr}/ok"))
            .send()
            .await
            .expect("ok send");
        assert_eq!(
            read_bounded_bytes(resp_ok, 10).await.expect("fits"),
            b"hello"
        );

        let resp_chunked = client
            .get(format!("http://{addr}/chunked"))
            .send()
            .await
            .expect("chunked send");
        assert!(matches!(
            read_bounded_bytes(resp_chunked, 10).await,
            Err(BoundedReadError::TooLarge { limit: 10 })
        ));

        let resp_big = client
            .get(format!("http://{addr}/big"))
            .send()
            .await
            .expect("big send");
        assert!(matches!(
            read_bounded_bytes(resp_big, 10).await,
            Err(BoundedReadError::TooLarge { limit: 10 })
        ));

        server.abort();
    }

    #[tokio::test]
    async fn read_bounded_prefix_caps_output_at_limit() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("addr");
        let server = tokio::spawn(async move {
            if let Ok((mut sock, _)) = listener.accept().await {
                let mut req = [0u8; 512];
                let _ = sock.read(&mut req).await;
                let body = "x".repeat(4096);
                let resp = format!(
                    "HTTP/1.1 500 Internal Server Error\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                );
                let _ = sock.write_all(resp.as_bytes()).await;
            }
        });

        let client = test_client();
        let resp = client
            .get(format!("http://{addr}/err"))
            .send()
            .await
            .expect("err send");
        let prefix = read_bounded_prefix(resp, 32).await;
        assert_eq!(prefix.len(), 32);
        assert!(prefix.iter().all(|&b| b == b'x'));
        server.abort();
    }
}
