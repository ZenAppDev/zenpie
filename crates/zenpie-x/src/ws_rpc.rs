use std::io::{Read, Write};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use flate2::Compression;
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use futures_util::{SinkExt, StreamExt};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::client::ClientRequestBuilder;
use tokio_tungstenite::tungstenite::http::Uri;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
use tokio_tungstenite::tungstenite::{Error as WsError, Message};
use tokio_tungstenite::{Connector, MaybeTlsStream, WebSocketStream, client_async_tls_with_config};
use zenpie_api::{
    ADMIN_HEADER, ApiError, WS_ENVELOPE_GZIP, WS_ENVELOPE_RAW, WS_MAX_FRAME_BYTES, WsClientFrame,
    WsServerFrame, decode_ws_server_frame, encode_ws_client_frame, paths,
};

const MIN_COMPRESS_BYTES: usize = 1024;
const MAX_CONNECT_HEADER_BYTES: usize = 16 * 1024;

static WS_TLS_CONFIG: OnceLock<Result<Arc<rustls::ClientConfig>, String>> = OnceLock::new();

pub type AdminWsStream = WebSocketStream<MaybeTlsStream<TcpStream>>;

#[derive(Debug)]
pub enum WsDialError {
    Auth {
        status: u16,
        code: String,
        message: String,
    },
    HandshakeStatus(u16),
    Transport(String),
}

impl std::fmt::Display for WsDialError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Auth { message, .. } => f.write_str(message),
            Self::HandshakeStatus(status) => write!(f, "WebSocket 握手失败（HTTP {status}）"),
            Self::Transport(msg) => f.write_str(msg),
        }
    }
}

impl std::error::Error for WsDialError {}

pub fn pack_wire(raw: Vec<u8>) -> Vec<u8> {
    if raw.len() >= MIN_COMPRESS_BYTES {
        let mut encoder = GzEncoder::new(Vec::with_capacity(raw.len() / 2), Compression::fast());
        if encoder.write_all(&raw).is_ok()
            && let Ok(compressed) = encoder.finish()
            && compressed.len() + 1 < raw.len()
        {
            let mut out = Vec::with_capacity(1 + compressed.len());
            out.push(WS_ENVELOPE_GZIP);
            out.extend_from_slice(&compressed);
            return out;
        }
    }
    let mut out = Vec::with_capacity(1 + raw.len());
    out.push(WS_ENVELOPE_RAW);
    out.extend_from_slice(&raw);
    out
}

pub fn unpack_wire(data: &[u8]) -> Result<Vec<u8>, String> {
    let (&flag, payload) = data
        .split_first()
        .ok_or_else(|| "empty ws frame".to_string())?;
    match flag {
        WS_ENVELOPE_RAW => Ok(payload.to_vec()),
        WS_ENVELOPE_GZIP => {
            let limit = u64::try_from(WS_MAX_FRAME_BYTES).unwrap_or(u64::MAX);
            let mut decoder = GzDecoder::new(payload).take(limit.saturating_add(1));
            let mut decoded = Vec::with_capacity(payload.len().saturating_mul(2).min(64 * 1024));
            decoder
                .read_to_end(&mut decoded)
                .map_err(|e| format!("gzip decode failed: {e}"))?;
            if decoded.len() > WS_MAX_FRAME_BYTES {
                return Err("decompressed frame exceeds limit".to_string());
            }
            Ok(decoded)
        }
        _ => Err(format!("unknown ws envelope flag: {flag}")),
    }
}

fn ws_tls_config() -> Result<Arc<rustls::ClientConfig>, WsDialError> {
    let cached = WS_TLS_CONFIG.get_or_init(|| {
        crate::tls::client_config_http1_with_options(true, true, &[], false)
            .map(Arc::new)
            .map_err(|e| e.to_string())
    });
    match cached {
        Ok(cfg) => Ok(Arc::clone(cfg)),
        Err(msg) => Err(WsDialError::Transport(msg.clone())),
    }
}

pub fn admin_ws_url(base: &str) -> Result<String, WsDialError> {
    let trimmed = base.trim().trim_end_matches('/');
    let ws_base = if let Some(rest) = trimmed.strip_prefix("https://") {
        format!("wss://{rest}")
    } else if let Some(rest) = trimmed.strip_prefix("http://") {
        format!("ws://{rest}")
    } else if trimmed.starts_with("wss://") || trimmed.starts_with("ws://") {
        trimmed.to_string()
    } else if !trimmed.is_empty() && !trimmed.contains("://") {
        format!("ws://{trimmed}")
    } else {
        return Err(WsDialError::Transport(format!("无效的服务地址：{trimmed}")));
    };
    Ok(format!("{ws_base}{}", paths::WS))
}

async fn connect_via_http_proxy(
    proxy_url: &str,
    target_host: &str,
    target_port: u16,
) -> Result<TcpStream, WsDialError> {
    let parsed = reqwest::Url::parse(proxy_url)
        .map_err(|e| WsDialError::Transport(format!("代理地址不合法：{e}")))?;
    let proxy_host = parsed
        .host_str()
        .ok_or_else(|| WsDialError::Transport("代理地址缺少主机名".into()))?
        .trim_start_matches('[')
        .trim_end_matches(']');
    let proxy_port = parsed.port_or_known_default().unwrap_or(80);
    let mut stream = TcpStream::connect((proxy_host, proxy_port))
        .await
        .map_err(|e| WsDialError::Transport(e.to_string()))?;
    let _ = stream.set_nodelay(true);
    let mut req = format!(
        "CONNECT {target_host}:{target_port} HTTP/1.1\r\nHost: {target_host}:{target_port}\r\n"
    );
    if !parsed.username().is_empty() || parsed.password().is_some() {
        let creds = format!(
            "{}:{}",
            parsed.username(),
            parsed.password().unwrap_or_default()
        );
        let encoded = crate::base64::encode_standard(creds.as_bytes());
        req.push_str(&format!("Proxy-Authorization: Basic {encoded}\r\n"));
    }
    req.push_str("\r\n");
    stream
        .write_all(req.as_bytes())
        .await
        .map_err(|e| WsDialError::Transport(e.to_string()))?;
    let mut header_buf = Vec::with_capacity(256);
    let mut byte = [0u8; 1];
    loop {
        let n = stream
            .read(&mut byte)
            .await
            .map_err(|e| WsDialError::Transport(e.to_string()))?;
        if n == 0 {
            return Err(WsDialError::Transport("代理连接提前关闭".into()));
        }
        header_buf.push(byte[0]);
        if header_buf.ends_with(b"\r\n\r\n") {
            break;
        }
        if header_buf.len() >= MAX_CONNECT_HEADER_BYTES {
            return Err(WsDialError::Transport("代理响应头过大".into()));
        }
    }
    let header_text = String::from_utf8_lossy(&header_buf);
    let status_ok = header_text
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .is_some_and(|code| code == "200");
    if !status_ok {
        let first = header_text.lines().next().unwrap_or("代理拒绝连接").trim();
        return Err(WsDialError::Transport(format!("代理隧道建立失败：{first}")));
    }
    Ok(stream)
}

async fn connect_tcp(uri: &Uri, use_proxy: bool) -> Result<TcpStream, WsDialError> {
    let is_tls = match uri.scheme_str() {
        Some("wss") => true,
        Some("ws") => false,
        _ => return Err(WsDialError::Transport("不支持的 WebSocket 协议".into())),
    };
    let host = uri
        .host()
        .ok_or_else(|| WsDialError::Transport("服务地址缺少主机名".into()))?;
    let port = uri.port_u16().unwrap_or(if is_tls { 443 } else { 80 });
    if use_proxy {
        let target_http = format!("{}://{host}:{port}/", if is_tls { "https" } else { "http" });
        let resolved = crate::proxy::resolve_proxy(&crate::proxy::NetworkConfig::default(), None);
        if let Some(proxy_url) = resolved.raw_proxy_for_url(&target_http)
            && proxy_url.starts_with("http://")
        {
            return connect_via_http_proxy(proxy_url, host, port).await;
        }
    }
    let bare_host = host.trim_start_matches('[').trim_end_matches(']');
    let stream = TcpStream::connect((bare_host, port))
        .await
        .map_err(|e| WsDialError::Transport(e.to_string()))?;
    let _ = stream.set_nodelay(true);
    Ok(stream)
}

fn map_ws_err(err: WsError) -> WsDialError {
    match err {
        WsError::Http(resp) => {
            let status = resp.status().as_u16();
            if status == 401 {
                let api_err = resp
                    .body()
                    .as_deref()
                    .and_then(|b| crate::json::from_slice::<ApiError>(b).ok());
                return WsDialError::Auth {
                    status,
                    code: api_err
                        .as_ref()
                        .map_or_else(|| "unauthorized".into(), |e| e.code.clone()),
                    message: api_err.map_or_else(|| "缺少管理密钥或密钥无效".into(), |e| e.message),
                };
            }
            WsDialError::HandshakeStatus(status)
        }
        other => WsDialError::Transport(other.to_string()),
    }
}

pub async fn dial_admin_ws(
    base: &str,
    admin_key: &str,
    use_proxy: bool,
    timeout: Duration,
) -> Result<AdminWsStream, WsDialError> {
    let url = admin_ws_url(base)?;
    let uri: Uri = url
        .parse()
        .map_err(|e| WsDialError::Transport(format!("无效的服务地址：{e}")))?;
    let req = ClientRequestBuilder::new(uri.clone()).with_header(ADMIN_HEADER, admin_key);
    let ws_cfg = WebSocketConfig::default()
        .max_message_size(Some(WS_MAX_FRAME_BYTES))
        .max_frame_size(Some(WS_MAX_FRAME_BYTES));
    let connector = Connector::Rustls(ws_tls_config()?);
    tokio::time::timeout(timeout, async move {
        let tcp = connect_tcp(&uri, use_proxy).await?;
        let (stream, _) = client_async_tls_with_config(req, tcp, Some(ws_cfg), Some(connector))
            .await
            .map_err(map_ws_err)?;
        Ok(stream)
    })
    .await
    .map_err(|_| WsDialError::Transport("连接管理 WebSocket 超时".into()))?
}

pub async fn oneshot_rpc(
    base: &str,
    admin_key: &str,
    use_proxy: bool,
    method: &str,
    path: &str,
    body: Vec<u8>,
    timeout: Duration,
) -> Result<(u16, Vec<u8>), WsDialError> {
    tokio::time::timeout(timeout, async move {
        let mut ws = dial_admin_ws(base, admin_key, use_proxy, timeout).await?;
        let req_raw = encode_ws_client_frame(&WsClientFrame::Request {
            id: 1,
            method: method.to_string(),
            path: path.to_string(),
            body,
        });
        ws.send(Message::Binary(pack_wire(req_raw).into()))
            .await
            .map_err(|e| WsDialError::Transport(e.to_string()))?;
        while let Some(frame) = ws.next().await {
            match frame {
                Ok(Message::Binary(bytes)) => {
                    let raw = unpack_wire(&bytes).map_err(WsDialError::Transport)?;
                    match decode_ws_server_frame(&raw).map_err(WsDialError::Transport)? {
                        WsServerFrame::Response {
                            id: 1,
                            status,
                            body,
                        } => {
                            let _ = ws.close(None).await;
                            return Ok((status, body));
                        }
                        WsServerFrame::Response { .. } | WsServerFrame::Event { .. } => continue,
                    }
                }
                Ok(Message::Ping(payload)) => {
                    let _ = ws.send(Message::Pong(payload)).await;
                }
                Ok(Message::Pong(_) | Message::Frame(_)) => continue,
                Ok(Message::Close(_)) => {
                    return Err(WsDialError::Transport("WebSocket 连接已断开".into()));
                }
                Ok(Message::Text(_)) => {
                    return Err(WsDialError::Transport("WebSocket 收到非预期文本帧".into()));
                }
                Err(e) => return Err(WsDialError::Transport(e.to_string())),
            }
        }
        Err(WsDialError::Transport("WebSocket 连接已断开".into()))
    })
    .await
    .map_err(|_| WsDialError::Transport("请求超时".into()))?
}
