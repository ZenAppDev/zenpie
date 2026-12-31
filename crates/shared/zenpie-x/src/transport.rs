use std::fmt;
use std::net::{IpAddr, SocketAddr};
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use rustls::pki_types::ServerName;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use tokio_rustls::client::TlsStream;

use crate::proxy::ResolvedProxy;
use crate::url::Url;

const MAX_CONNECT_HEADER_BYTES: usize = 16 * 1024;

#[derive(Debug, Clone, Copy, Default)]
pub enum DnsPolicy {
    #[default]
    Unrestricted,
    Filter(fn(IpAddr) -> bool),
}

#[derive(Debug)]
pub enum TransportError {
    Timeout(String),
    Connect(String),
    InvalidUrl(String),
    Proxy(String),
}

impl fmt::Display for TransportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Timeout(msg) => write!(f, "request timeout: {msg}"),
            Self::Connect(msg) => write!(f, "connection error: {msg}"),
            Self::InvalidUrl(msg) => write!(f, "invalid url: {msg}"),
            Self::Proxy(msg) => write!(f, "proxy error: {msg}"),
        }
    }
}

impl std::error::Error for TransportError {}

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

fn ip_blocked(ip: IpAddr) -> TransportError {
    TransportError::Connect(format!("destination IP blocked by DNS policy: {ip}"))
}

async fn connect_tcp_direct(
    host: &str,
    port: u16,
    dns: DnsPolicy,
    deadline: tokio::time::Instant,
) -> Result<TcpStream, TransportError> {
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    let addrs: Vec<SocketAddr> = if let Ok(ip) = bare.parse::<IpAddr>() {
        if let DnsPolicy::Filter(allow) = dns
            && !allow(ip)
        {
            return Err(ip_blocked(ip));
        }
        vec![SocketAddr::new(ip, port)]
    } else {
        let resolved = tokio::time::timeout_at(deadline, tokio::net::lookup_host((bare, port)))
            .await
            .map_err(|_| TransportError::Timeout(format!("DNS resolve {bare}:{port}")))?
            .map_err(|e| TransportError::Connect(e.to_string()))?;
        let mut addrs: Vec<SocketAddr> = resolved.collect();
        if let DnsPolicy::Filter(allow) = dns {
            addrs.retain(|a| allow(a.ip()));
            if addrs.is_empty() {
                return Err(TransportError::Connect(format!(
                    "no allowed addresses resolved for {bare}"
                )));
            }
        }
        if addrs.is_empty() {
            return Err(TransportError::Connect(format!(
                "no addresses resolved for {bare}"
            )));
        }
        addrs
    };
    let mut last_err = None;
    for addr in addrs {
        match tokio::time::timeout_at(deadline, TcpStream::connect(addr)).await {
            Ok(Ok(stream)) => {
                let _ = stream.set_nodelay(true);
                return Ok(stream);
            }
            Ok(Err(e)) => last_err = Some(TransportError::Connect(e.to_string())),
            Err(_) => return Err(TransportError::Timeout(format!("connect {addr}"))),
        }
    }
    Err(last_err
        .unwrap_or_else(|| TransportError::Connect(format!("failed to connect {bare}:{port}"))))
}

async fn connect_via_http_tunnel(
    proxy: &Url,
    target_host: &str,
    target_port: u16,
    tls: &Arc<rustls::ClientConfig>,
    deadline: tokio::time::Instant,
) -> Result<MaybeTlsStream, TransportError> {
    let proxy_host = proxy
        .host_str()
        .ok_or_else(|| TransportError::Proxy("proxy url missing host".into()))?;
    let proxy_port = proxy
        .port_or_known_default()
        .ok_or_else(|| TransportError::Proxy("proxy url missing port".into()))?;
    let tcp = connect_tcp_direct(proxy_host, proxy_port, DnsPolicy::Unrestricted, deadline).await?;
    let mut stream = if proxy.scheme() == "https" {
        wrap_tls(tcp, proxy_host, tls, deadline).await?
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
        .map_err(|_| TransportError::Timeout("proxy CONNECT write".into()))?
        .map_err(|e| TransportError::Proxy(e.to_string()))?;
    let mut header_buf = Vec::with_capacity(256);
    let mut byte = [0u8; 1];
    loop {
        let n = tokio::time::timeout_at(deadline, stream.read(&mut byte))
            .await
            .map_err(|_| TransportError::Timeout("proxy CONNECT read".into()))?
            .map_err(|e| TransportError::Proxy(e.to_string()))?;
        if n == 0 {
            return Err(TransportError::Proxy(
                "proxy closed connection during CONNECT".into(),
            ));
        }
        header_buf.push(byte[0]);
        if header_buf.ends_with(b"\r\n\r\n") {
            break;
        }
        if header_buf.len() >= MAX_CONNECT_HEADER_BYTES {
            return Err(TransportError::Proxy(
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
        return Err(TransportError::Proxy(format!("CONNECT failed: {first}")));
    }
    Ok(stream)
}

async fn connect_via_socks5(
    proxy: &Url,
    target_host: &str,
    target_port: u16,
    resolve_locally: bool,
    dns: DnsPolicy,
    deadline: tokio::time::Instant,
) -> Result<TcpStream, TransportError> {
    let proxy_host = proxy
        .host_str()
        .ok_or_else(|| TransportError::Proxy("socks5 proxy missing host".into()))?;
    let proxy_port = proxy.port_or_known_default().unwrap_or(1080);
    let mut stream =
        connect_tcp_direct(proxy_host, proxy_port, DnsPolicy::Unrestricted, deadline).await?;
    let has_auth = !proxy.username().is_empty() || proxy.password().is_some();
    let greeting: &[u8] = if has_auth {
        &[0x05, 0x02, 0x00, 0x02]
    } else {
        &[0x05, 0x01, 0x00]
    };
    tokio::time::timeout_at(deadline, stream.write_all(greeting))
        .await
        .map_err(|_| TransportError::Timeout("socks5 greeting write".into()))?
        .map_err(|e| TransportError::Proxy(e.to_string()))?;
    let mut choice = [0u8; 2];
    tokio::time::timeout_at(deadline, stream.read_exact(&mut choice))
        .await
        .map_err(|_| TransportError::Timeout("socks5 greeting read".into()))?
        .map_err(|e| TransportError::Proxy(e.to_string()))?;
    if choice[0] != 0x05 {
        return Err(TransportError::Proxy("invalid socks5 version".into()));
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
                return Err(TransportError::Proxy("socks5 credentials too long".into()));
            }
            let mut auth_req = Vec::with_capacity(3 + ub.len() + pb.len());
            auth_req.push(0x01);
            auth_req.push(ub.len() as u8);
            auth_req.extend_from_slice(ub);
            auth_req.push(pb.len() as u8);
            auth_req.extend_from_slice(pb);
            tokio::time::timeout_at(deadline, stream.write_all(&auth_req))
                .await
                .map_err(|_| TransportError::Timeout("socks5 auth write".into()))?
                .map_err(|e| TransportError::Proxy(e.to_string()))?;
            let mut auth_resp = [0u8; 2];
            tokio::time::timeout_at(deadline, stream.read_exact(&mut auth_resp))
                .await
                .map_err(|_| TransportError::Timeout("socks5 auth read".into()))?
                .map_err(|e| TransportError::Proxy(e.to_string()))?;
            if auth_resp[1] != 0x00 {
                return Err(TransportError::Proxy("socks5 authentication failed".into()));
            }
        }
        _ => {
            return Err(TransportError::Proxy(
                "socks5 no acceptable auth method".into(),
            ));
        }
    }

    let bare_host = target_host.trim_start_matches('[').trim_end_matches(']');
    let mut req = Vec::with_capacity(32);
    req.extend_from_slice(&[0x05, 0x01, 0x00]);
    if let Ok(ip) = bare_host.parse::<IpAddr>() {
        if let DnsPolicy::Filter(allow) = dns
            && !allow(ip)
        {
            return Err(ip_blocked(ip));
        }
        push_socks_ip(&mut req, ip);
    } else if resolve_locally || matches!(dns, DnsPolicy::Filter(_)) {
        let resolved =
            tokio::time::timeout_at(deadline, tokio::net::lookup_host((bare_host, target_port)))
                .await
                .map_err(|_| TransportError::Timeout(format!("DNS resolve {bare_host}")))?
                .map_err(|e| TransportError::Connect(e.to_string()))?;
        let mut addrs: Vec<SocketAddr> = resolved.collect();
        if let DnsPolicy::Filter(allow) = dns {
            addrs.retain(|a| allow(a.ip()));
            if addrs.is_empty() {
                return Err(TransportError::Connect(format!(
                    "no allowed addresses resolved for {bare_host}"
                )));
            }
        }
        let ip = addrs.first().map(SocketAddr::ip).ok_or_else(|| {
            TransportError::Connect(format!("no addresses resolved for {bare_host}"))
        })?;
        push_socks_ip(&mut req, ip);
    } else {
        let hb = bare_host.as_bytes();
        if hb.len() > 255 {
            return Err(TransportError::Proxy("socks5 domain too long".into()));
        }
        req.push(0x03);
        req.push(hb.len() as u8);
        req.extend_from_slice(hb);
    }
    req.extend_from_slice(&target_port.to_be_bytes());
    tokio::time::timeout_at(deadline, stream.write_all(&req))
        .await
        .map_err(|_| TransportError::Timeout("socks5 connect write".into()))?
        .map_err(|e| TransportError::Proxy(e.to_string()))?;
    let mut hdr = [0u8; 4];
    tokio::time::timeout_at(deadline, stream.read_exact(&mut hdr))
        .await
        .map_err(|_| TransportError::Timeout("socks5 connect read".into()))?
        .map_err(|e| TransportError::Proxy(e.to_string()))?;
    if hdr[0] != 0x05 || hdr[1] != 0x00 {
        return Err(TransportError::Proxy(format!(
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
                .map_err(|_| TransportError::Timeout("socks5 addr len read".into()))?
                .map_err(|e| TransportError::Proxy(e.to_string()))?;
            usize::from(len[0]) + 2
        }
        _ => return Err(TransportError::Proxy("invalid socks5 atyp".into())),
    };
    let mut discard = vec![0u8; discard_len];
    tokio::time::timeout_at(deadline, stream.read_exact(&mut discard))
        .await
        .map_err(|_| TransportError::Timeout("socks5 bound addr read".into()))?
        .map_err(|e| TransportError::Proxy(e.to_string()))?;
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
) -> Result<MaybeTlsStream, TransportError> {
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    let server_name = ServerName::try_from(bare.to_string())
        .map_err(|_| TransportError::InvalidUrl(format!("invalid TLS server name: {bare}")))?;
    let connector = TlsConnector::from(Arc::clone(tls));
    let tls_stream = tokio::time::timeout_at(deadline, connector.connect(server_name, tcp))
        .await
        .map_err(|_| TransportError::Timeout(format!("TLS handshake {bare}")))?
        .map_err(|e| TransportError::Connect(format!("TLS handshake failed: {e}")))?;
    Ok(MaybeTlsStream::Tls(Box::new(tls_stream)))
}

async fn wrap_tls_over_stream(
    stream: MaybeTlsStream,
    host: &str,
    tls: &Arc<rustls::ClientConfig>,
    deadline: tokio::time::Instant,
) -> Result<MaybeTlsStream, TransportError> {
    match stream {
        MaybeTlsStream::Plain(tcp) => wrap_tls(tcp, host, tls, deadline).await,
        MaybeTlsStream::Tls(_) => Err(TransportError::Proxy(
            "nested TLS over HTTPS proxy not supported".into(),
        )),
    }
}

pub(crate) struct ConnectTarget<'a> {
    pub(crate) host: &'a str,
    pub(crate) port: u16,
    pub(crate) is_tls: bool,
    pub(crate) tunnel_plain_http: bool,
}

pub(crate) async fn connect_stream(
    target: ConnectTarget<'_>,
    resolved_proxy: Option<&ResolvedProxy>,
    dns: DnsPolicy,
    tls: &Arc<rustls::ClientConfig>,
    connect_timeout: Duration,
) -> Result<(MaybeTlsStream, bool), TransportError> {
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
        let proxy = Url::parse(proxy_str).map_err(|e| TransportError::Proxy(e.to_string()))?;
        match proxy.scheme() {
            "http" | "https" if !is_tls && !tunnel_plain_http => {
                let proxy_host = proxy
                    .host_str()
                    .ok_or_else(|| TransportError::Proxy("proxy url missing host".into()))?;
                let proxy_port = proxy.port_or_known_default().unwrap_or(80);
                let tcp =
                    connect_tcp_direct(proxy_host, proxy_port, DnsPolicy::Unrestricted, deadline)
                        .await?;
                let stream = if proxy.scheme() == "https" {
                    wrap_tls(tcp, proxy_host, tls, deadline).await?
                } else {
                    MaybeTlsStream::Plain(tcp)
                };
                return Ok((stream, true));
            }
            "http" | "https" => {
                let tunneled = connect_via_http_tunnel(&proxy, host, port, tls, deadline).await?;
                let stream = if is_tls {
                    wrap_tls_over_stream(tunneled, host, tls, deadline).await?
                } else {
                    tunneled
                };
                return Ok((stream, false));
            }
            "socks5" | "socks5h" => {
                let resolve_locally = proxy.scheme() == "socks5";
                let tcp =
                    connect_via_socks5(&proxy, host, port, resolve_locally, dns, deadline).await?;
                let stream = if is_tls {
                    wrap_tls(tcp, host, tls, deadline).await?
                } else {
                    MaybeTlsStream::Plain(tcp)
                };
                return Ok((stream, false));
            }
            other => {
                return Err(TransportError::Proxy(format!(
                    "unsupported proxy scheme: {other}"
                )));
            }
        }
    }
    let tcp = connect_tcp_direct(host, port, dns, deadline).await?;
    let stream = if is_tls {
        wrap_tls(tcp, host, tls, deadline).await?
    } else {
        MaybeTlsStream::Plain(tcp)
    };
    Ok((stream, false))
}

pub(crate) async fn connect_tunnel_stream(
    host: &str,
    port: u16,
    is_tls: bool,
    resolved_proxy: Option<&ResolvedProxy>,
    tls: &Arc<rustls::ClientConfig>,
    connect_timeout: Duration,
) -> Result<MaybeTlsStream, TransportError> {
    let (stream, _) = connect_stream(
        ConnectTarget {
            host,
            port,
            is_tls,
            tunnel_plain_http: true,
        },
        resolved_proxy,
        DnsPolicy::Unrestricted,
        tls,
        connect_timeout,
    )
    .await?;
    Ok(stream)
}

pub(crate) fn format_authority(host: &str, port: u16) -> String {
    if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    }
}

pub(crate) fn basic_proxy_auth_header(proxy: &Url) -> Option<String> {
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
