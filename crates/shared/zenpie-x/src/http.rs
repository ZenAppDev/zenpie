use std::fmt;
use std::future::Future;
use std::net::{IpAddr, SocketAddr};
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
use rustls::pki_types::ServerName;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use tokio_rustls::client::TlsStream;

pub use crate::url::Url;
pub use http::Method as HttpMethod;

use crate::proxy::ResolvedProxy;

const MAX_CONNECT_HEADER_BYTES: usize = 16 * 1024;
const DEFAULT_POOL_IDLE_TIMEOUT: Duration = Duration::from_secs(90);
const DEFAULT_POOL_MAX_IDLE_PER_HOST: usize = 32;

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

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

pub trait DnsResolver: fmt::Debug + Send + Sync + 'static {
    fn resolve(&self, host: &str) -> BoxFuture<'static, Result<Vec<SocketAddr>, String>>;
}

pub enum MaybeTlsStream {
    Plain(TcpStream),
    Tls(Box<TlsStream<TcpStream>>),
}

impl AsyncRead for MaybeTlsStream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            Self::Plain(s) => Pin::new(s).poll_read(cx, buf),
            Self::Tls(s) => Pin::new(s.as_mut()).poll_read(cx, buf),
        }
    }
}

impl AsyncWrite for MaybeTlsStream {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        match self.get_mut() {
            Self::Plain(s) => Pin::new(s).poll_write(cx, buf),
            Self::Tls(s) => Pin::new(s.as_mut()).poll_write(cx, buf),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            Self::Plain(s) => Pin::new(s).poll_flush(cx),
            Self::Tls(s) => Pin::new(s.as_mut()).poll_flush(cx),
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            Self::Plain(s) => Pin::new(s).poll_shutdown(cx),
            Self::Tls(s) => Pin::new(s.as_mut()).poll_shutdown(cx),
        }
    }
}

pub struct HttpStream {
    io: TokioIo<MaybeTlsStream>,
    is_proxied_http: bool,
    negotiated_h2: bool,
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
        let conn = Connected::new().proxy(self.is_proxied_http);
        if self.negotiated_h2 {
            conn.negotiated_h2()
        } else {
            conn
        }
    }
}

#[derive(Clone)]
struct HttpConnector {
    tls: Arc<rustls::ClientConfig>,
    connect_timeout: Duration,
    resolved_proxy: Option<ResolvedProxy>,
    dns: Option<Arc<dyn DnsResolver>>,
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
            .field("has_dns", &self.dns.is_some())
            .finish()
    }
}

async fn connect_tcp_direct(
    host: &str,
    port: u16,
    dns: Option<&Arc<dyn DnsResolver>>,
    deadline: tokio::time::Instant,
) -> Result<TcpStream, HttpError> {
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    let addrs: Vec<SocketAddr> = if let Ok(ip) = bare.parse::<IpAddr>() {
        if let Some(resolver) = dns {
            let resolved = tokio::time::timeout_at(deadline, resolver.resolve(bare))
                .await
                .map_err(|_| HttpError::Timeout(format!("DNS resolve {bare}:{port}")))?
                .map_err(HttpError::Connect)?;
            resolved
                .into_iter()
                .map(|a| SocketAddr::new(a.ip(), port))
                .collect()
        } else {
            vec![SocketAddr::new(ip, port)]
        }
    } else if let Some(resolver) = dns {
        let resolved = tokio::time::timeout_at(deadline, resolver.resolve(bare))
            .await
            .map_err(|_| HttpError::Timeout(format!("DNS resolve {bare}:{port}")))?
            .map_err(HttpError::Connect)?;
        resolved
            .into_iter()
            .map(|a| SocketAddr::new(a.ip(), port))
            .collect()
    } else {
        tokio::time::timeout_at(deadline, tokio::net::lookup_host((bare, port)))
            .await
            .map_err(|_| HttpError::Timeout(format!("DNS resolve {bare}:{port}")))?
            .map_err(|e| HttpError::Connect(e.to_string()))?
            .collect()
    };
    if addrs.is_empty() {
        return Err(HttpError::Connect(format!(
            "no addresses resolved for {bare}"
        )));
    }
    let mut last_err = None;
    for addr in addrs {
        match tokio::time::timeout_at(deadline, TcpStream::connect(addr)).await {
            Ok(Ok(stream)) => {
                let _ = stream.set_nodelay(true);
                return Ok(stream);
            }
            Ok(Err(e)) => last_err = Some(HttpError::Connect(e.to_string())),
            Err(_) => return Err(HttpError::Timeout(format!("connect {addr}"))),
        }
    }
    Err(last_err.unwrap_or_else(|| HttpError::Connect(format!("failed to connect {bare}:{port}"))))
}

async fn connect_via_http_tunnel(
    proxy: &Url,
    target_host: &str,
    target_port: u16,
    tls: &Arc<rustls::ClientConfig>,
    deadline: tokio::time::Instant,
) -> Result<MaybeTlsStream, HttpError> {
    let proxy_host = proxy
        .host_str()
        .ok_or_else(|| HttpError::Proxy("proxy url missing host".into()))?;
    let proxy_port = proxy
        .port_or_known_default()
        .ok_or_else(|| HttpError::Proxy("proxy url missing port".into()))?;
    let tcp = connect_tcp_direct(proxy_host, proxy_port, None, deadline).await?;
    let mut stream = if proxy.scheme() == "https" {
        wrap_tls(tcp, proxy_host, tls, deadline).await?.0
    } else {
        MaybeTlsStream::Plain(tcp)
    };
    let authority = format_authority(target_host, target_port);
    let mut req = format!("CONNECT {authority} HTTP/1.1\r\nHost: {authority}\r\n");
    if let Some(auth) = basic_proxy_auth_header(proxy) {
        req.push_str(&format!("Proxy-Authorization: {auth}\r\n"));
    }
    req.push_str("\r\n");
    tokio::time::timeout_at(deadline, stream.write_all(req.as_bytes()))
        .await
        .map_err(|_| HttpError::Timeout("proxy CONNECT write".into()))?
        .map_err(|e| HttpError::Proxy(e.to_string()))?;
    let mut header_buf = Vec::with_capacity(256);
    let mut byte = [0u8; 1];
    loop {
        let n = tokio::time::timeout_at(deadline, stream.read(&mut byte))
            .await
            .map_err(|_| HttpError::Timeout("proxy CONNECT read".into()))?
            .map_err(|e| HttpError::Proxy(e.to_string()))?;
        if n == 0 {
            return Err(HttpError::Proxy(
                "proxy closed connection during CONNECT".into(),
            ));
        }
        header_buf.push(byte[0]);
        if header_buf.ends_with(b"\r\n\r\n") {
            break;
        }
        if header_buf.len() >= MAX_CONNECT_HEADER_BYTES {
            return Err(HttpError::Proxy(
                "proxy CONNECT response headers too large".into(),
            ));
        }
    }
    let text = String::from_utf8_lossy(&header_buf);
    let status_code = text
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .unwrap_or("");
    if status_code != "200" {
        let first = text
            .lines()
            .next()
            .unwrap_or("proxy rejected CONNECT")
            .trim();
        return Err(HttpError::Proxy(format!("CONNECT failed: {first}")));
    }
    Ok(stream)
}

async fn connect_via_socks5(
    proxy: &Url,
    target_host: &str,
    target_port: u16,
    resolve_locally: bool,
    dns: Option<&Arc<dyn DnsResolver>>,
    deadline: tokio::time::Instant,
) -> Result<TcpStream, HttpError> {
    let proxy_host = proxy
        .host_str()
        .ok_or_else(|| HttpError::Proxy("socks5 proxy missing host".into()))?;
    let proxy_port = proxy.port_or_known_default().unwrap_or(1080);
    let mut stream = connect_tcp_direct(proxy_host, proxy_port, None, deadline).await?;
    let has_auth = !proxy.username().is_empty() || proxy.password().is_some();
    let greeting: &[u8] = if has_auth {
        &[0x05, 0x02, 0x00, 0x02]
    } else {
        &[0x05, 0x01, 0x00]
    };
    tokio::time::timeout_at(deadline, stream.write_all(greeting))
        .await
        .map_err(|_| HttpError::Timeout("socks5 greeting write".into()))?
        .map_err(|e| HttpError::Proxy(e.to_string()))?;
    let mut choice = [0u8; 2];
    tokio::time::timeout_at(deadline, stream.read_exact(&mut choice))
        .await
        .map_err(|_| HttpError::Timeout("socks5 greeting read".into()))?
        .map_err(|e| HttpError::Proxy(e.to_string()))?;
    if choice[0] != 0x05 {
        return Err(HttpError::Proxy("invalid socks5 version".into()));
    }
    match choice[1] {
        0x00 => {}
        0x02 if has_auth => {
            let user = percent_encoding::percent_decode_str(proxy.username()).decode_utf8_lossy();
            let pass = percent_encoding::percent_decode_str(proxy.password().unwrap_or_default())
                .decode_utf8_lossy();
            let ub = user.as_bytes();
            let pb = pass.as_bytes();
            if ub.len() > 255 || pb.len() > 255 {
                return Err(HttpError::Proxy("socks5 credentials too long".into()));
            }
            let mut auth_req = Vec::with_capacity(3 + ub.len() + pb.len());
            auth_req.push(0x01);
            auth_req.push(ub.len() as u8);
            auth_req.extend_from_slice(ub);
            auth_req.push(pb.len() as u8);
            auth_req.extend_from_slice(pb);
            tokio::time::timeout_at(deadline, stream.write_all(&auth_req))
                .await
                .map_err(|_| HttpError::Timeout("socks5 auth write".into()))?
                .map_err(|e| HttpError::Proxy(e.to_string()))?;
            let mut auth_resp = [0u8; 2];
            tokio::time::timeout_at(deadline, stream.read_exact(&mut auth_resp))
                .await
                .map_err(|_| HttpError::Timeout("socks5 auth read".into()))?
                .map_err(|e| HttpError::Proxy(e.to_string()))?;
            if auth_resp[1] != 0x00 {
                return Err(HttpError::Proxy("socks5 authentication failed".into()));
            }
        }
        _ => return Err(HttpError::Proxy("socks5 no acceptable auth method".into())),
    }

    let bare_host = target_host.trim_start_matches('[').trim_end_matches(']');
    let mut req = Vec::with_capacity(32);
    req.extend_from_slice(&[0x05, 0x01, 0x00]);
    if let Ok(ip) = bare_host.parse::<IpAddr>() {
        if let Some(resolver) = dns {
            let _ = tokio::time::timeout_at(deadline, resolver.resolve(bare_host))
                .await
                .map_err(|_| HttpError::Timeout(format!("DNS resolve {bare_host}")))?
                .map_err(HttpError::Connect)?;
        }
        push_socks_ip(&mut req, ip);
    } else if resolve_locally || dns.is_some() {
        let ip = if let Some(resolver) = dns {
            let addrs = tokio::time::timeout_at(deadline, resolver.resolve(bare_host))
                .await
                .map_err(|_| HttpError::Timeout(format!("DNS resolve {bare_host}")))?
                .map_err(HttpError::Connect)?;
            addrs.first().map(SocketAddr::ip).ok_or_else(|| {
                HttpError::Connect(format!("no addresses resolved for {bare_host}"))
            })?
        } else {
            tokio::time::timeout_at(deadline, tokio::net::lookup_host((bare_host, target_port)))
                .await
                .map_err(|_| HttpError::Timeout(format!("DNS resolve {bare_host}")))?
                .map_err(|e| HttpError::Connect(e.to_string()))?
                .next()
                .map(|a| a.ip())
                .ok_or_else(|| {
                    HttpError::Connect(format!("no addresses resolved for {bare_host}"))
                })?
        };
        push_socks_ip(&mut req, ip);
    } else {
        let hb = bare_host.as_bytes();
        if hb.len() > 255 {
            return Err(HttpError::Proxy("socks5 domain too long".into()));
        }
        req.push(0x03);
        req.push(hb.len() as u8);
        req.extend_from_slice(hb);
    }
    req.extend_from_slice(&target_port.to_be_bytes());
    tokio::time::timeout_at(deadline, stream.write_all(&req))
        .await
        .map_err(|_| HttpError::Timeout("socks5 connect write".into()))?
        .map_err(|e| HttpError::Proxy(e.to_string()))?;
    let mut hdr = [0u8; 4];
    tokio::time::timeout_at(deadline, stream.read_exact(&mut hdr))
        .await
        .map_err(|_| HttpError::Timeout("socks5 connect read".into()))?
        .map_err(|e| HttpError::Proxy(e.to_string()))?;
    if hdr[0] != 0x05 || hdr[1] != 0x00 {
        return Err(HttpError::Proxy(format!(
            "socks5 connect failed (code {})",
            hdr[1]
        )));
    }
    let discard_len = match hdr[3] {
        0x01 => 4 + 2,
        0x04 => 16 + 2,
        0x03 => {
            let mut len = [0u8; 1];
            tokio::time::timeout_at(deadline, stream.read_exact(&mut len))
                .await
                .map_err(|_| HttpError::Timeout("socks5 addr len read".into()))?
                .map_err(|e| HttpError::Proxy(e.to_string()))?;
            usize::from(len[0]) + 2
        }
        _ => return Err(HttpError::Proxy("invalid socks5 atyp".into())),
    };
    let mut discard = vec![0u8; discard_len];
    tokio::time::timeout_at(deadline, stream.read_exact(&mut discard))
        .await
        .map_err(|_| HttpError::Timeout("socks5 bound addr read".into()))?
        .map_err(|e| HttpError::Proxy(e.to_string()))?;
    Ok(stream)
}

fn push_socks_ip(buf: &mut Vec<u8>, ip: IpAddr) {
    match ip {
        IpAddr::V4(v4) => {
            buf.push(0x01);
            buf.extend_from_slice(&v4.octets());
        }
        IpAddr::V6(v6) => {
            buf.push(0x04);
            buf.extend_from_slice(&v6.octets());
        }
    }
}

async fn wrap_tls(
    tcp: TcpStream,
    host: &str,
    tls: &Arc<rustls::ClientConfig>,
    deadline: tokio::time::Instant,
) -> Result<(MaybeTlsStream, bool), HttpError> {
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    let server_name = ServerName::try_from(bare.to_string())
        .map_err(|_| HttpError::InvalidUrl(format!("invalid TLS server name: {bare}")))?;
    let connector = TlsConnector::from(Arc::clone(tls));
    let tls_stream = tokio::time::timeout_at(deadline, connector.connect(server_name, tcp))
        .await
        .map_err(|_| HttpError::Timeout(format!("TLS handshake {bare}")))?
        .map_err(|e| HttpError::Connect(format!("TLS handshake failed: {e}")))?;
    let h2 = tls_stream.get_ref().1.alpn_protocol() == Some(b"h2");
    Ok((MaybeTlsStream::Tls(Box::new(tls_stream)), h2))
}

async fn wrap_tls_over_stream(
    stream: MaybeTlsStream,
    host: &str,
    tls: &Arc<rustls::ClientConfig>,
    deadline: tokio::time::Instant,
) -> Result<(MaybeTlsStream, bool), HttpError> {
    match stream {
        MaybeTlsStream::Plain(tcp) => wrap_tls(tcp, host, tls, deadline).await,
        MaybeTlsStream::Tls(_) => Err(HttpError::Proxy(
            "nested TLS over HTTPS proxy not supported".into(),
        )),
    }
}

struct ConnectTarget<'a> {
    host: &'a str,
    port: u16,
    is_tls: bool,
    tunnel_plain_http: bool,
}

async fn connect_stream_inner(
    target: ConnectTarget<'_>,
    resolved_proxy: Option<&ResolvedProxy>,
    dns: Option<&Arc<dyn DnsResolver>>,
    tls: &Arc<rustls::ClientConfig>,
    connect_timeout: Duration,
) -> Result<(MaybeTlsStream, bool, bool), HttpError> {
    let ConnectTarget {
        host,
        port,
        is_tls,
        tunnel_plain_http,
    } = target;
    let deadline = tokio::time::Instant::now() + connect_timeout;
    let target_url = format!(
        "{}://{}/",
        if is_tls { "https" } else { "http" },
        format_authority(host, port)
    );
    let raw_proxy = resolved_proxy.and_then(|p| p.raw_proxy_for_url(&target_url));
    if let Some(proxy_str) = raw_proxy {
        let proxy = Url::parse(proxy_str).map_err(|e| HttpError::Proxy(e.to_string()))?;
        match proxy.scheme() {
            "http" | "https" if !is_tls && !tunnel_plain_http => {
                let proxy_host = proxy
                    .host_str()
                    .ok_or_else(|| HttpError::Proxy("proxy url missing host".into()))?;
                let proxy_port = proxy.port_or_known_default().unwrap_or(80);
                let tcp = connect_tcp_direct(proxy_host, proxy_port, None, deadline).await?;
                let (stream, h2) = if proxy.scheme() == "https" {
                    wrap_tls(tcp, proxy_host, tls, deadline).await?
                } else {
                    (MaybeTlsStream::Plain(tcp), false)
                };
                return Ok((stream, true, h2));
            }
            "http" | "https" => {
                let tunneled = connect_via_http_tunnel(&proxy, host, port, tls, deadline).await?;
                let (stream, h2) = if is_tls {
                    wrap_tls_over_stream(tunneled, host, tls, deadline).await?
                } else {
                    (tunneled, false)
                };
                return Ok((stream, false, h2));
            }
            "socks5" | "socks5h" => {
                let resolve_locally = proxy.scheme() == "socks5";
                let tcp =
                    connect_via_socks5(&proxy, host, port, resolve_locally, dns, deadline).await?;
                let (stream, h2) = if is_tls {
                    wrap_tls(tcp, host, tls, deadline).await?
                } else {
                    (MaybeTlsStream::Plain(tcp), false)
                };
                return Ok((stream, false, h2));
            }
            other => {
                return Err(HttpError::Proxy(format!(
                    "unsupported proxy scheme: {other}"
                )));
            }
        }
    }
    let tcp = connect_tcp_direct(host, port, dns, deadline).await?;
    let (stream, h2) = if is_tls {
        wrap_tls(tcp, host, tls, deadline).await?
    } else {
        (MaybeTlsStream::Plain(tcp), false)
    };
    Ok((stream, false, h2))
}

pub(crate) async fn connect_tunnel_stream(
    host: &str,
    port: u16,
    is_tls: bool,
    resolved_proxy: Option<&ResolvedProxy>,
    tls: &Arc<rustls::ClientConfig>,
    connect_timeout: Duration,
) -> Result<MaybeTlsStream, HttpError> {
    let (stream, _, _) = connect_stream_inner(
        ConnectTarget {
            host,
            port,
            is_tls,
            tunnel_plain_http: true,
        },
        resolved_proxy,
        None,
        tls,
        connect_timeout,
    )
    .await?;
    Ok(stream)
}

impl tower::Service<Uri> for HttpConnector {
    type Response = HttpStream;
    type Error = HttpError;
    type Future = BoxFuture<'static, Result<Self::Response, Self::Error>>;

    fn poll_ready(&mut self, _cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        Poll::Ready(Ok(()))
    }

    fn call(&mut self, dst: Uri) -> Self::Future {
        let tls = Arc::clone(&self.tls);
        let connect_timeout = self.connect_timeout;
        let resolved_proxy = self.resolved_proxy.clone();
        let dns = self.dns.clone();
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
            let (stream, is_proxied_http, negotiated_h2) = connect_stream_inner(
                ConnectTarget {
                    host,
                    port,
                    is_tls,
                    tunnel_plain_http: false,
                },
                resolved_proxy.as_ref(),
                dns.as_ref(),
                &tls,
                connect_timeout,
            )
            .await?;
            Ok(HttpStream {
                io: TokioIo::new(stream),
                is_proxied_http,
                negotiated_h2,
            })
        })
    }
}

fn format_authority(host: &str, port: u16) -> String {
    if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    }
}

fn basic_proxy_auth_header(proxy: &Url) -> Option<String> {
    if proxy.username().is_empty() && proxy.password().is_none() {
        return None;
    }
    let user = percent_encoding::percent_decode_str(proxy.username()).decode_utf8_lossy();
    let pass = percent_encoding::percent_decode_str(proxy.password().unwrap_or_default())
        .decode_utf8_lossy();
    let creds = format!("{user}:{pass}");
    Some(format!(
        "Basic {}",
        crate::base64::encode_standard(creds.as_bytes())
    ))
}

pub struct ClientBuilder {
    tls: Option<rustls::ClientConfig>,
    connect_timeout: Duration,
    timeout: Option<Duration>,
    pool_idle_timeout: Duration,
    pool_max_idle_per_host: usize,
    user_agent: Option<String>,
    redirect_limit: usize,
    resolved_proxy: Option<ResolvedProxy>,
    dns: Option<Arc<dyn DnsResolver>>,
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
            dns: None,
        }
    }

    pub fn use_preconfigured_tls(mut self, tls: rustls::ClientConfig) -> Self {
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

    pub fn dns_resolver(mut self, resolver: Arc<dyn DnsResolver>) -> Self {
        self.dns = Some(resolver);
        self
    }

    pub fn build(self) -> Result<Client, HttpError> {
        let tls = match self.tls {
            Some(cfg) => Arc::new(cfg),
            None => crate::tls::shared_client_config(true, true)
                .map_err(|e| HttpError::Other(e.to_string()))?,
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
        let tls = crate::tls::client_config_with_options(false, false, &[], false).expect("tls");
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
