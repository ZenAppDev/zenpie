use std::fmt;
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use bytes::{Bytes, BytesMut};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::time::Instant;

use crate::proxy::ResolvedProxy;
use crate::transport::{
    ConnectTarget, DnsPolicy, MaybeTlsStream, basic_proxy_auth_header, connect_stream,
    format_authority,
};
use crate::url::Url;

const MAX_RESPONSE_HEADER_BYTES: usize = 32 * 1024;
const MAX_CHUNK_SIZE_LINE_BYTES: usize = 1024;
const READ_BUF_BYTES: usize = 16 * 1024;

#[derive(Debug)]
pub enum OtaHttpError {
    Timeout(String),
    Transport(String),
    InvalidUrl(String),
    Protocol(String),
    TooLarge { limit: usize },
}

impl fmt::Display for OtaHttpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Timeout(v) => write!(f, "请求超时：{v}"),
            Self::Transport(v) => write!(f, "网络连接失败：{v}"),
            Self::InvalidUrl(v) => write!(f, "URL 不合法：{v}"),
            Self::Protocol(v) => write!(f, "响应协议错误：{v}"),
            Self::TooLarge { limit } => write!(f, "响应体超过大小上限 {limit} 字节"),
        }
    }
}

impl std::error::Error for OtaHttpError {}

#[derive(Clone)]
pub struct OtaHttpClient {
    tls: Arc<rustls::ClientConfig>,
    resolved_proxy: Option<ResolvedProxy>,
    connect_timeout: Duration,
    user_agent: String,
    redirect_limit: usize,
}

impl fmt::Debug for OtaHttpClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OtaHttpClient")
            .field("resolved_proxy", &self.resolved_proxy)
            .field("connect_timeout", &self.connect_timeout)
            .field("user_agent", &self.user_agent)
            .field("redirect_limit", &self.redirect_limit)
            .finish_non_exhaustive()
    }
}

pub struct OtaResponse {
    status: u16,
    headers: Vec<(String, String)>,
    content_length: Option<u64>,
    stream: MaybeTlsStream,
    buf: BytesMut,
    mode: BodyMode,
}

enum BodyMode {
    ContentLength(u64),
    CloseDelimited,
    Chunked(ChunkedState),
}

enum ChunkedState {
    SizeLine,
    Data(u64),
    DataCrlf,
    Done,
}

impl OtaHttpClient {
    pub fn new(
        tls: Arc<rustls::ClientConfig>,
        resolved_proxy: Option<ResolvedProxy>,
        connect_timeout: Duration,
        user_agent: String,
    ) -> Self {
        Self {
            tls,
            resolved_proxy,
            connect_timeout,
            user_agent,
            redirect_limit: 10,
        }
    }

    pub async fn get(
        &self,
        url: &str,
        extra_headers: &[(&str, &str)],
        timeout: Option<Duration>,
    ) -> Result<OtaResponse, OtaHttpError> {
        let mut current_url =
            Url::parse(url).map_err(|e| OtaHttpError::InvalidUrl(e.to_string()))?;
        let mut headers: Vec<(String, String)> = extra_headers
            .iter()
            .map(|(name, value)| ((*name).to_string(), (*value).to_string()))
            .collect();
        if !headers
            .iter()
            .any(|(name, _)| name.eq_ignore_ascii_case("user-agent"))
        {
            headers.push(("user-agent".to_string(), self.user_agent.clone()));
        }
        let deadline = timeout.map(|d| Instant::now() + d);

        for hop in 0..=self.redirect_limit {
            let (is_tls, default_port) = match current_url.scheme() {
                "https" => (true, 443u16),
                "http" => (false, 80u16),
                other => {
                    return Err(OtaHttpError::InvalidUrl(format!(
                        "unsupported scheme {other}"
                    )));
                }
            };
            let host = current_url
                .host_str()
                .ok_or_else(|| OtaHttpError::InvalidUrl("missing host".into()))?
                .to_string();
            let port = current_url.port_or_known_default().unwrap_or(default_port);
            let effective_connect_timeout = match deadline {
                Some(dl) => {
                    let rem = dl.saturating_duration_since(Instant::now());
                    if rem.is_zero() {
                        return Err(OtaHttpError::Timeout("connect".into()));
                    }
                    rem.min(self.connect_timeout)
                }
                None => self.connect_timeout,
            };
            let (mut stream, is_proxied_http) = connect_stream(
                ConnectTarget {
                    host: &host,
                    port,
                    is_tls,
                    tunnel_plain_http: false,
                },
                self.resolved_proxy.as_ref(),
                DnsPolicy::Unrestricted,
                &self.tls,
                effective_connect_timeout,
            )
            .await
            .map_err(|e| match e {
                crate::transport::TransportError::Timeout(m) => OtaHttpError::Timeout(m),
                crate::transport::TransportError::InvalidUrl(m) => OtaHttpError::InvalidUrl(m),
                other => OtaHttpError::Transport(other.to_string()),
            })?;

            let request_target = if is_proxied_http {
                current_url
                    .as_str()
                    .split('#')
                    .next()
                    .unwrap_or(current_url.as_str())
                    .to_string()
            } else {
                let mut target = current_url.path().to_string();
                if target.is_empty() {
                    target.push('/');
                }
                if let Some(query) = current_url.query() {
                    target.push('?');
                    target.push_str(query);
                }
                target
            };
            let host_header = if port != default_port {
                format_authority(&host, port)
            } else if host.contains(':') && !host.starts_with('[') {
                format!("[{host}]")
            } else {
                host.clone()
            };

            validate_header_token(&request_target, "request target", true)?;
            validate_header_token(&host_header, "Host", false)?;

            let mut req = format!(
                "GET {request_target} HTTP/1.1\r\nHost: {host_header}\r\nConnection: close\r\n"
            );
            for (name, value) in &headers {
                validate_header_name(name)?;
                validate_header_token(value, name, false)?;
                req.push_str(name);
                req.push_str(": ");
                req.push_str(value);
                req.push_str("\r\n");
            }
            if is_proxied_http && let Some(auth) = self.proxy_auth_for(&current_url) {
                validate_header_token(&auth, "Proxy-Authorization", false)?;
                req.push_str("Proxy-Authorization: ");
                req.push_str(&auth);
                req.push_str("\r\n");
            }
            req.push_str("\r\n");

            apply_deadline(deadline, "write request", async {
                stream
                    .write_all(req.as_bytes())
                    .await
                    .map_err(|e| OtaHttpError::Transport(e.to_string()))?;
                stream
                    .flush()
                    .await
                    .map_err(|e| OtaHttpError::Transport(e.to_string()))
            })
            .await?;

            let mut raw = BytesMut::new();
            let (status, response_headers) =
                read_final_response_head(&mut stream, &mut raw, deadline).await?;
            let buf = raw;
            let header_value = |name: &str| {
                response_headers
                    .iter()
                    .find(|(n, _)| n.eq_ignore_ascii_case(name))
                    .map(|(_, v)| v.as_str())
            };

            if matches!(status, 301 | 302 | 303 | 307 | 308)
                && let Some(location) = header_value("location")
            {
                if hop == self.redirect_limit {
                    return Err(OtaHttpError::Protocol("too many redirects".into()));
                }
                let next_url = current_url
                    .join(location.trim())
                    .map_err(|e| OtaHttpError::InvalidUrl(e.to_string()))?;
                let same_origin = next_url.scheme() == current_url.scheme()
                    && next_url.host_str() == current_url.host_str()
                    && next_url.port_or_known_default() == current_url.port_or_known_default();
                if !same_origin {
                    headers.retain(|(name, _)| {
                        !matches!(
                            name.to_ascii_lowercase().as_str(),
                            "authorization" | "cookie" | "proxy-authorization"
                        )
                    });
                }
                current_url = next_url;
                continue;
            }

            let chunked = response_headers
                .iter()
                .filter(|(n, _)| n.eq_ignore_ascii_case("transfer-encoding"))
                .any(|(_, v)| v.to_ascii_lowercase().contains("chunked"));
            let parsed_length = parse_content_length(&response_headers)?;
            let (mode, content_length) = if matches!(status, 204 | 304) {
                (BodyMode::ContentLength(0), Some(0))
            } else if chunked {
                (BodyMode::Chunked(ChunkedState::SizeLine), None)
            } else if let Some(len) = parsed_length {
                (BodyMode::ContentLength(len), Some(len))
            } else {
                (BodyMode::CloseDelimited, None)
            };
            return Ok(OtaResponse {
                status,
                headers: response_headers,
                content_length,
                stream,
                buf,
                mode,
            });
        }
        Err(OtaHttpError::Protocol("too many redirects".into()))
    }

    fn proxy_auth_for(&self, target: &Url) -> Option<String> {
        self.resolved_proxy
            .as_ref()?
            .raw_proxy_for_url(target.as_str())
            .and_then(|raw| Url::parse(raw).ok())
            .filter(|u| matches!(u.scheme(), "http" | "https"))
            .and_then(|u| basic_proxy_auth_header(&u))
    }
}

impl OtaResponse {
    pub fn status(&self) -> u16 {
        self.status
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    pub fn content_length(&self) -> Option<u64> {
        self.content_length
    }

    pub async fn chunk(&mut self, idle_timeout: Duration) -> Result<Option<Bytes>, OtaHttpError> {
        loop {
            match &mut self.mode {
                BodyMode::ContentLength(rem) => {
                    if *rem == 0 {
                        return Ok(None);
                    }
                    if !self.buf.is_empty() {
                        let take = (self.buf.len() as u64).min(*rem) as usize;
                        let out = self.buf.split_to(take).freeze();
                        *rem -= take as u64;
                        return Ok(Some(out));
                    }
                    let n = read_more_idle(
                        &mut self.stream,
                        &mut self.buf,
                        idle_timeout,
                        "reading response body",
                    )
                    .await?;
                    if n == 0 {
                        return Err(OtaHttpError::Protocol("unexpected EOF".into()));
                    }
                }
                BodyMode::CloseDelimited => {
                    if !self.buf.is_empty() {
                        let out = self.buf.split().freeze();
                        return Ok(Some(out));
                    }
                    let n = read_more_idle(
                        &mut self.stream,
                        &mut self.buf,
                        idle_timeout,
                        "reading response body",
                    )
                    .await?;
                    if n == 0 {
                        return Ok(None);
                    }
                }
                BodyMode::Chunked(state) => match state {
                    ChunkedState::Done => return Ok(None),
                    ChunkedState::SizeLine => {
                        let Some(line_end) = find_crlf(&self.buf) else {
                            if self.buf.len() > MAX_CHUNK_SIZE_LINE_BYTES {
                                return Err(OtaHttpError::Protocol(
                                    "chunk size line too long".into(),
                                ));
                            }
                            let n = read_more_idle(
                                &mut self.stream,
                                &mut self.buf,
                                idle_timeout,
                                "reading chunk header",
                            )
                            .await?;
                            if n == 0 {
                                return Err(OtaHttpError::Protocol(
                                    "unexpected EOF in chunked body".into(),
                                ));
                            }
                            continue;
                        };
                        if line_end > MAX_CHUNK_SIZE_LINE_BYTES {
                            return Err(OtaHttpError::Protocol("chunk size line too long".into()));
                        }
                        let line = self.buf.split_to(line_end + 2);
                        let size_text = std::str::from_utf8(&line[..line_end])
                            .map_err(|_| OtaHttpError::Protocol("invalid chunk size".into()))?;
                        let size_text = size_text.split(';').next().unwrap_or("").trim();
                        if size_text.is_empty() || !size_text.bytes().all(|b| b.is_ascii_hexdigit())
                        {
                            return Err(OtaHttpError::Protocol("invalid chunk size".into()));
                        }
                        let size = u64::from_str_radix(size_text, 16)
                            .map_err(|_| OtaHttpError::Protocol("invalid chunk size".into()))?;
                        if size == 0 {
                            *state = ChunkedState::Done;
                            return Ok(None);
                        }
                        *state = ChunkedState::Data(size);
                    }
                    ChunkedState::Data(rem) => {
                        if *rem == 0 {
                            *state = ChunkedState::DataCrlf;
                            continue;
                        }
                        if !self.buf.is_empty() {
                            let take = (self.buf.len() as u64).min(*rem) as usize;
                            let out = self.buf.split_to(take).freeze();
                            *rem -= take as u64;
                            if *rem == 0 {
                                *state = ChunkedState::DataCrlf;
                            }
                            return Ok(Some(out));
                        }
                        let n = read_more_idle(
                            &mut self.stream,
                            &mut self.buf,
                            idle_timeout,
                            "reading response body",
                        )
                        .await?;
                        if n == 0 {
                            return Err(OtaHttpError::Protocol(
                                "unexpected EOF in chunked body".into(),
                            ));
                        }
                    }
                    ChunkedState::DataCrlf => {
                        if self.buf.len() < 2 {
                            let n = read_more_idle(
                                &mut self.stream,
                                &mut self.buf,
                                idle_timeout,
                                "reading chunk terminator",
                            )
                            .await?;
                            if n == 0 {
                                return Err(OtaHttpError::Protocol(
                                    "unexpected EOF in chunked body".into(),
                                ));
                            }
                            continue;
                        }
                        let terminator = self.buf.split_to(2);
                        if &terminator[..] != b"\r\n" {
                            return Err(OtaHttpError::Protocol("invalid chunk terminator".into()));
                        }
                        *state = ChunkedState::SizeLine;
                    }
                },
            }
        }
    }

    pub async fn read_bounded_bytes(
        mut self,
        max_bytes: usize,
        idle_timeout: Duration,
    ) -> Result<Vec<u8>, OtaHttpError> {
        if self.content_length.is_some_and(|n| n > max_bytes as u64) {
            return Err(OtaHttpError::TooLarge { limit: max_bytes });
        }
        let mut out = Vec::new();
        while let Some(chunk) = self.chunk(idle_timeout).await? {
            if out.len().saturating_add(chunk.len()) > max_bytes {
                return Err(OtaHttpError::TooLarge { limit: max_bytes });
            }
            out.extend_from_slice(&chunk);
        }
        Ok(out)
    }

    pub async fn read_bounded_prefix(
        mut self,
        max_bytes: usize,
        idle_timeout: Duration,
    ) -> Vec<u8> {
        let mut out = Vec::new();
        while out.len() < max_bytes {
            match self.chunk(idle_timeout).await {
                Ok(Some(chunk)) => {
                    let take = (max_bytes - out.len()).min(chunk.len());
                    out.extend_from_slice(&chunk[..take]);
                }
                _ => break,
            }
        }
        out
    }
}

async fn apply_deadline<T>(
    deadline: Option<Instant>,
    what: &str,
    fut: impl Future<Output = Result<T, OtaHttpError>>,
) -> Result<T, OtaHttpError> {
    match deadline {
        Some(dl) => match tokio::time::timeout_at(dl, fut).await {
            Ok(res) => res,
            Err(_) => Err(OtaHttpError::Timeout(what.to_string())),
        },
        None => fut.await,
    }
}

async fn read_more(stream: &mut MaybeTlsStream, buf: &mut BytesMut) -> Result<usize, OtaHttpError> {
    buf.reserve(READ_BUF_BYTES);
    stream
        .read_buf(buf)
        .await
        .map_err(|e| OtaHttpError::Transport(e.to_string()))
}

async fn read_more_idle(
    stream: &mut MaybeTlsStream,
    buf: &mut BytesMut,
    idle_timeout: Duration,
    what: &str,
) -> Result<usize, OtaHttpError> {
    match tokio::time::timeout(idle_timeout, read_more(stream, buf)).await {
        Ok(res) => res,
        Err(_) => Err(OtaHttpError::Timeout(what.to_string())),
    }
}

async fn read_more_deadline(
    stream: &mut MaybeTlsStream,
    buf: &mut BytesMut,
    deadline: Option<Instant>,
) -> Result<usize, OtaHttpError> {
    match deadline {
        Some(dl) => match tokio::time::timeout_at(dl, read_more(stream, buf)).await {
            Ok(res) => res,
            Err(_) => Err(OtaHttpError::Timeout("read response headers".into())),
        },
        None => read_more(stream, buf).await,
    }
}

fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n")
}

fn find_crlf(buf: &[u8]) -> Option<usize> {
    buf.windows(2).position(|w| w == b"\r\n")
}

fn parse_status_line(line: &str) -> Result<u16, OtaHttpError> {
    let mut parts = line.split_whitespace();
    let version = parts.next().unwrap_or("");
    if !version.starts_with("HTTP/1.") {
        return Err(OtaHttpError::Protocol("unsupported HTTP version".into()));
    }
    let code = parts.next().unwrap_or("");
    code.parse::<u16>()
        .map_err(|_| OtaHttpError::Protocol("invalid HTTP status".into()))
}

const MAX_INTERIM_RESPONSES: usize = 8;

async fn read_final_response_head(
    stream: &mut MaybeTlsStream,
    raw: &mut BytesMut,
    deadline: Option<Instant>,
) -> Result<(u16, Vec<(String, String)>), OtaHttpError> {
    for _ in 0..=MAX_INTERIM_RESPONSES {
        let header_end = loop {
            if let Some(pos) = find_header_end(raw) {
                break pos;
            }
            if raw.len() > MAX_RESPONSE_HEADER_BYTES {
                return Err(OtaHttpError::Protocol("response headers too large".into()));
            }
            let n = read_more_deadline(stream, raw, deadline).await?;
            if n == 0 {
                return Err(OtaHttpError::Protocol(
                    "unexpected EOF in response headers".into(),
                ));
            }
        };
        if header_end + 4 > MAX_RESPONSE_HEADER_BYTES {
            return Err(OtaHttpError::Protocol("response headers too large".into()));
        }
        let header_block = raw.split_to(header_end + 4);
        let header_text = String::from_utf8_lossy(&header_block[..header_end]);
        let mut lines = header_text.split("\r\n");
        let status = parse_status_line(lines.next().unwrap_or(""))?;
        let mut response_headers: Vec<(String, String)> = Vec::new();
        for line in lines {
            if line.is_empty() {
                continue;
            }
            let (name, value) = line
                .split_once(':')
                .ok_or_else(|| OtaHttpError::Protocol("malformed response header".into()))?;
            response_headers.push((name.trim().to_ascii_lowercase(), value.trim().to_string()));
        }
        if (100..200).contains(&status) && status != 101 {
            continue;
        }
        return Ok((status, response_headers));
    }
    Err(OtaHttpError::Protocol("too many interim responses".into()))
}

fn parse_content_length(headers: &[(String, String)]) -> Result<Option<u64>, OtaHttpError> {
    let mut resolved: Option<u64> = None;
    for (name, value) in headers {
        if !name.eq_ignore_ascii_case("content-length") {
            continue;
        }
        for part in value.split(',') {
            let trimmed = part.trim();
            if trimmed.is_empty() || !trimmed.bytes().all(|b| b.is_ascii_digit()) {
                return Err(OtaHttpError::Protocol(
                    "invalid content-length header".into(),
                ));
            }
            let parsed = trimmed
                .parse::<u64>()
                .map_err(|_| OtaHttpError::Protocol("invalid content-length header".into()))?;
            match resolved {
                Some(prev) if prev != parsed => {
                    return Err(OtaHttpError::Protocol(
                        "conflicting content-length headers".into(),
                    ));
                }
                None => resolved = Some(parsed),
                Some(_) => {}
            }
        }
    }
    Ok(resolved)
}

fn validate_header_name(name: &str) -> Result<(), OtaHttpError> {
    if name.is_empty()
        || !name.bytes().all(|b| {
            b.is_ascii_alphanumeric()
                || matches!(
                    b,
                    b'!' | b'#'
                        | b'$'
                        | b'%'
                        | b'&'
                        | b'\''
                        | b'*'
                        | b'+'
                        | b'-'
                        | b'.'
                        | b'^'
                        | b'_'
                        | b'`'
                        | b'|'
                        | b'~'
                )
        })
    {
        return Err(OtaHttpError::Protocol(format!(
            "invalid request header name `{name}`"
        )));
    }
    Ok(())
}

fn validate_header_token(value: &str, what: &str, reject_space: bool) -> Result<(), OtaHttpError> {
    let invalid = value.bytes().any(|b| {
        if reject_space {
            b <= 0x20 || b == 0x7f
        } else {
            (b < 0x20 && b != b'\t') || b == 0x7f
        }
    });
    if invalid {
        let msg = format!("invalid control character in {what}");
        return Err(if reject_space {
            OtaHttpError::InvalidUrl(msg)
        } else {
            OtaHttpError::Protocol(msg)
        });
    }
    Ok(())
}
