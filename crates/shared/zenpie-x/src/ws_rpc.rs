use std::io::{Read, Write};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use bytes::{Buf, BytesMut};
use flate2::Compression;
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadHalf, WriteHalf};
use zenpie_api::{
    ADMIN_HEADER, ApiError, WS_ENVELOPE_GZIP, WS_ENVELOPE_RAW, WS_MAX_FRAME_BYTES, WsClientFrame,
    WsServerFrame, decode_ws_server_frame, encode_ws_auth_subprotocol, encode_ws_client_frame,
    paths,
};

use crate::http::MaybeTlsStream;
use crate::url::Url;

const MIN_COMPRESS_BYTES: usize = 1024;
const MAX_HANDSHAKE_HEADER_BYTES: usize = 16 * 1024;

static WS_TLS_CONFIG: OnceLock<Result<Arc<rustls::ClientConfig>, String>> = OnceLock::new();

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WsMessage {
    Text(String),
    Binary(Vec<u8>),
    Ping(Vec<u8>),
    Pong(Vec<u8>),
    Close,
}

pub type AdminWsStream = WsStream<MaybeTlsStream>;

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

pub struct WsReader<R> {
    io: R,
    buf: BytesMut,
    max_frame_bytes: usize,
    expect_masked: bool,
    frag_opcode: Option<u8>,
    frag_buf: Vec<u8>,
}

pub struct WsWriter<W> {
    io: W,
    mask_outgoing: bool,
}

pub struct WsStream<S> {
    reader: WsReader<ReadHalf<S>>,
    writer: WsWriter<WriteHalf<S>>,
}

impl<S: AsyncRead + AsyncWrite + Unpin> WsStream<S> {
    pub fn client(io: S, initial_buf: BytesMut, max_frame_bytes: usize) -> Self {
        let (r, w) = tokio::io::split(io);
        Self {
            reader: WsReader {
                io: r,
                buf: initial_buf,
                max_frame_bytes,
                expect_masked: false,
                frag_opcode: None,
                frag_buf: Vec::new(),
            },
            writer: WsWriter {
                io: w,
                mask_outgoing: true,
            },
        }
    }

    pub fn server(io: S, max_frame_bytes: usize) -> Self {
        let (r, w) = tokio::io::split(io);
        Self {
            reader: WsReader {
                io: r,
                buf: BytesMut::new(),
                max_frame_bytes,
                expect_masked: true,
                frag_opcode: None,
                frag_buf: Vec::new(),
            },
            writer: WsWriter {
                io: w,
                mask_outgoing: false,
            },
        }
    }

    pub fn split(self) -> (WsWriter<WriteHalf<S>>, WsReader<ReadHalf<S>>) {
        (self.writer, self.reader)
    }

    pub async fn send(&mut self, msg: WsMessage) -> Result<(), String> {
        self.writer.send(msg).await
    }

    pub async fn recv(&mut self) -> Result<Option<WsMessage>, String> {
        self.reader.recv().await
    }

    pub async fn close(&mut self) -> Result<(), String> {
        self.writer.close().await
    }
}

impl<W: AsyncWrite + Unpin> WsWriter<W> {
    pub async fn send(&mut self, msg: WsMessage) -> Result<(), String> {
        let (opcode, payload): (u8, &[u8]) = match &msg {
            WsMessage::Text(s) => (0x1, s.as_bytes()),
            WsMessage::Binary(b) => (0x2, b.as_slice()),
            WsMessage::Close => (0x8, &[]),
            WsMessage::Ping(b) => (0x9, b.as_slice()),
            WsMessage::Pong(b) => (0xA, b.as_slice()),
        };
        let len = payload.len();
        let mut frame = Vec::with_capacity(len + 14);
        frame.push(0x80 | opcode);
        let mask_bit = if self.mask_outgoing { 0x80 } else { 0x00 };
        if len < 126 {
            frame.push(mask_bit | (len as u8));
        } else if len <= u16::MAX as usize {
            frame.push(mask_bit | 126);
            frame.extend_from_slice(&(len as u16).to_be_bytes());
        } else {
            frame.push(mask_bit | 127);
            frame.extend_from_slice(&(len as u64).to_be_bytes());
        }
        if self.mask_outgoing {
            let mut mask = [0u8; 4];
            crate::crypto::random_bytes(&mut mask).map_err(|e| e.to_string())?;
            frame.extend_from_slice(&mask);
            for (i, &b) in payload.iter().enumerate() {
                frame.push(b ^ mask[i & 3]);
            }
        } else {
            frame.extend_from_slice(payload);
        }
        self.io.write_all(&frame).await.map_err(|e| e.to_string())?;
        self.io.flush().await.map_err(|e| e.to_string())
    }

    pub async fn close(&mut self) -> Result<(), String> {
        let _ = self.send(WsMessage::Close).await;
        let _ = self.io.shutdown().await;
        Ok(())
    }
}

impl<R: AsyncRead + Unpin> WsReader<R> {
    async fn read_exact_buf(&mut self, need: usize) -> Result<bool, String> {
        while self.buf.len() < need {
            let n = self
                .io
                .read_buf(&mut self.buf)
                .await
                .map_err(|e| e.to_string())?;
            if n == 0 {
                return Ok(false);
            }
        }
        Ok(true)
    }

    async fn read_one_frame(&mut self) -> Result<Option<(bool, u8, Vec<u8>)>, String> {
        if !self.read_exact_buf(2).await? {
            if self.buf.is_empty() {
                return Ok(None);
            }
            return Err("unexpected EOF in ws frame header".into());
        }
        let b0 = self.buf[0];
        let b1 = self.buf[1];
        let fin = (b0 & 0x80) != 0;
        if (b0 & 0x70) != 0 {
            return Err("unsupported ws reserved bits".into());
        }
        let opcode = b0 & 0x0f;
        let masked = (b1 & 0x80) != 0;
        if self.expect_masked && !masked {
            return Err("unmasked client ws frame".into());
        }
        let len_code = b1 & 0x7f;
        let ext_len_bytes: usize = match len_code {
            0..=125 => 0,
            126 => 2,
            127 => 8,
            _ => unreachable!(),
        };
        let mask_bytes: usize = if masked { 4 } else { 0 };
        let header_len = 2 + ext_len_bytes + mask_bytes;
        if !self.read_exact_buf(header_len).await? {
            return Err("unexpected EOF reading ws header".into());
        }
        let payload_len: usize = match len_code {
            0..=125 => usize::from(len_code),
            126 => usize::from(u16::from_be_bytes([self.buf[2], self.buf[3]])),
            127 => {
                let mut raw = [0u8; 8];
                raw.copy_from_slice(&self.buf[2..10]);
                usize::try_from(u64::from_be_bytes(raw))
                    .map_err(|_| "ws frame length overflow".to_string())?
            }
            _ => unreachable!(),
        };
        if payload_len > self.max_frame_bytes {
            return Err("ws frame exceeds max size".into());
        }
        let total_len = header_len
            .checked_add(payload_len)
            .ok_or_else(|| "ws frame length overflow".to_string())?;
        if !self.read_exact_buf(total_len).await? {
            return Err("unexpected EOF reading ws payload".into());
        }
        let mask = masked.then(|| {
            let off = 2 + ext_len_bytes;
            [
                self.buf[off],
                self.buf[off + 1],
                self.buf[off + 2],
                self.buf[off + 3],
            ]
        });
        self.buf.advance(header_len);
        let mut payload = self.buf.split_to(payload_len).to_vec();
        if let Some(mask) = mask {
            for (i, b) in payload.iter_mut().enumerate() {
                *b ^= mask[i & 3];
            }
        }
        Ok(Some((fin, opcode, payload)))
    }

    pub async fn recv(&mut self) -> Result<Option<WsMessage>, String> {
        loop {
            let Some((fin, opcode, payload)) = self.read_one_frame().await? else {
                return Ok(None);
            };
            match opcode {
                0x8 => return Ok(Some(WsMessage::Close)),
                0x9 => return Ok(Some(WsMessage::Ping(payload))),
                0xA => return Ok(Some(WsMessage::Pong(payload))),
                0x1 | 0x2 => {
                    if self.frag_opcode.is_some() {
                        return Err("unexpected new ws data frame during fragmentation".into());
                    }
                    if fin {
                        return decode_data_message(opcode, payload).map(Some);
                    }
                    self.frag_opcode = Some(opcode);
                    self.frag_buf = payload;
                }
                0x0 => {
                    let Some(orig_op) = self.frag_opcode else {
                        return Err("unexpected ws continuation frame".into());
                    };
                    if self.frag_buf.len().saturating_add(payload.len()) > self.max_frame_bytes {
                        self.frag_opcode = None;
                        self.frag_buf.clear();
                        return Err("fragmented ws message exceeds max size".into());
                    }
                    self.frag_buf.extend_from_slice(&payload);
                    if fin {
                        self.frag_opcode = None;
                        let full = std::mem::take(&mut self.frag_buf);
                        return decode_data_message(orig_op, full).map(Some);
                    }
                }
                _ => return Err(format!("unsupported ws opcode: {opcode}")),
            }
        }
    }
}

fn decode_data_message(opcode: u8, payload: Vec<u8>) -> Result<WsMessage, String> {
    if opcode == 0x1 {
        String::from_utf8(payload)
            .map(WsMessage::Text)
            .map_err(|_| "invalid UTF-8 in ws text frame".into())
    } else {
        Ok(WsMessage::Binary(payload))
    }
}

pub fn pack_wire(raw: Vec<u8>) -> Vec<u8> {
    if raw.len() >= MIN_COMPRESS_BYTES {
        let mut buf = Vec::with_capacity(1 + raw.len() / 2);
        buf.push(WS_ENVELOPE_GZIP);
        let mut encoder = GzEncoder::new(buf, Compression::fast());
        if encoder.write_all(&raw).is_ok()
            && let Ok(compressed) = encoder.finish()
            && compressed.len() < raw.len() + 1
        {
            return compressed;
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

fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n").map(|p| p + 4)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WsAuthMode {
    #[default]
    Header,
    Subprotocol,
}

pub async fn dial_admin_ws(
    base: &str,
    admin_key: &str,
    use_proxy: bool,
    timeout: Duration,
) -> Result<AdminWsStream, WsDialError> {
    dial_admin_ws_with_auth(base, admin_key, use_proxy, WsAuthMode::Header, timeout).await
}

pub async fn dial_admin_ws_with_auth(
    base: &str,
    admin_key: &str,
    use_proxy: bool,
    auth: WsAuthMode,
    timeout: Duration,
) -> Result<AdminWsStream, WsDialError> {
    let url_str = admin_ws_url(base)?;
    let parsed =
        Url::parse(&url_str).map_err(|e| WsDialError::Transport(format!("无效的服务地址：{e}")))?;
    let is_tls = match parsed.scheme() {
        "wss" => true,
        "ws" => false,
        _ => return Err(WsDialError::Transport("不支持的 WebSocket 协议".into())),
    };
    let host = parsed
        .host_str()
        .ok_or_else(|| WsDialError::Transport("服务地址缺少主机名".into()))?
        .to_string();
    let port = parsed
        .port_or_known_default()
        .unwrap_or(if is_tls { 443 } else { 80 });
    let tls = ws_tls_config()?;
    let resolved_proxy = use_proxy.then(|| {
        let net_cfg = crate::proxy::load_default_network_config();
        crate::proxy::resolve_proxy(&net_cfg, None)
    });
    let mut path_and_query = parsed.path().to_string();
    if let Some(q) = parsed.query() {
        path_and_query.push('?');
        path_and_query.push_str(q);
    }
    let host_header =
        if parsed.port().is_some() && parsed.port() != Some(if is_tls { 443 } else { 80 }) {
            format!("{host}:{port}")
        } else {
            host.clone()
        };
    let key_owned = admin_key.to_string();

    tokio::time::timeout(timeout, async move {
        let mut stream = crate::http::connect_tunnel_stream(
            &host,
            port,
            is_tls,
            resolved_proxy.as_ref(),
            &tls,
            timeout,
        )
        .await
        .map_err(|e| WsDialError::Transport(e.to_string()))?;

        let mut nonce = [0u8; 16];
        crate::crypto::random_bytes(&mut nonce)
            .map_err(|e| WsDialError::Transport(e.to_string()))?;
        let ws_key = crate::base64::encode_standard(&nonce);
        let expected_accept = crate::crypto::websocket_accept_key(&ws_key);

        let auth_header = match auth {
            WsAuthMode::Header => format!("{ADMIN_HEADER}: {key_owned}\r\n"),
            WsAuthMode::Subprotocol => format!(
                "Sec-WebSocket-Protocol: {}\r\n",
                encode_ws_auth_subprotocol(&key_owned)
            ),
        };
        let req = format!(
            "GET {path_and_query} HTTP/1.1\r\n\
             Host: {host_header}\r\n\
             Upgrade: websocket\r\n\
             Connection: Upgrade\r\n\
             Sec-WebSocket-Key: {ws_key}\r\n\
             Sec-WebSocket-Version: 13\r\n\
             {auth_header}\
             \r\n"
        );
        stream
            .write_all(req.as_bytes())
            .await
            .map_err(|e| WsDialError::Transport(e.to_string()))?;
        stream
            .flush()
            .await
            .map_err(|e| WsDialError::Transport(e.to_string()))?;

        let mut buf = BytesMut::with_capacity(1024);
        let header_end = loop {
            if let Some(end) = find_header_end(&buf) {
                break end;
            }
            if buf.len() >= MAX_HANDSHAKE_HEADER_BYTES {
                return Err(WsDialError::Transport("WebSocket 握手响应头过大".into()));
            }
            let n = stream
                .read_buf(&mut buf)
                .await
                .map_err(|e| WsDialError::Transport(e.to_string()))?;
            if n == 0 {
                return Err(WsDialError::Transport("WebSocket 握手连接提前关闭".into()));
            }
        };
        let header_bytes = buf.split_to(header_end);
        let header_text = String::from_utf8_lossy(&header_bytes);
        let mut lines = header_text.split("\r\n");
        let status_line = lines.next().unwrap_or("");
        let status: u16 = status_line
            .split_whitespace()
            .nth(1)
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| WsDialError::Transport("WebSocket 握手响应无效".into()))?;
        let mut accept_header: Option<String> = None;
        let mut content_length: usize = 0;
        for line in lines {
            if let Some((name, val)) = line.split_once(':') {
                if name.eq_ignore_ascii_case("sec-websocket-accept") {
                    accept_header = Some(val.trim().to_string());
                } else if name.eq_ignore_ascii_case("content-length") {
                    content_length = val.trim().parse().unwrap_or(0);
                }
            }
        }
        if status == 401 {
            let target_len = content_length.min(MAX_HANDSHAKE_HEADER_BYTES);
            while buf.len() < target_len {
                let n = stream.read_buf(&mut buf).await.unwrap_or(0);
                if n == 0 {
                    break;
                }
            }
            let api_err = crate::json::from_slice::<ApiError>(&buf).ok();
            return Err(WsDialError::Auth {
                status,
                code: api_err
                    .as_ref()
                    .map_or_else(|| "unauthorized".into(), |e| e.code.clone()),
                message: api_err.map_or_else(|| "缺少管理密钥或密钥无效".into(), |e| e.message),
            });
        }
        if status != 101 {
            return Err(WsDialError::HandshakeStatus(status));
        }
        if accept_header.as_deref() != Some(expected_accept.as_str()) {
            return Err(WsDialError::Transport(
                "WebSocket Sec-WebSocket-Accept 校验失败".into(),
            ));
        }
        Ok(WsStream::client(stream, buf, WS_MAX_FRAME_BYTES))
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
        ws.send(WsMessage::Binary(pack_wire(req_raw)))
            .await
            .map_err(WsDialError::Transport)?;
        while let Some(frame) = ws.recv().await.map_err(WsDialError::Transport)? {
            match frame {
                WsMessage::Binary(bytes) => {
                    let raw = unpack_wire(&bytes).map_err(WsDialError::Transport)?;
                    match decode_ws_server_frame(&raw).map_err(WsDialError::Transport)? {
                        WsServerFrame::Response {
                            id: 1,
                            status,
                            body,
                        } => {
                            let _ = ws.close().await;
                            return Ok((status, body));
                        }
                        WsServerFrame::Response { .. } | WsServerFrame::Event { .. } => continue,
                    }
                }
                WsMessage::Ping(payload) => {
                    let _ = ws.send(WsMessage::Pong(payload)).await;
                }
                WsMessage::Pong(_) => continue,
                WsMessage::Close => {
                    return Err(WsDialError::Transport("WebSocket 连接已断开".into()));
                }
                WsMessage::Text(_) => {
                    return Err(WsDialError::Transport("WebSocket 收到非预期文本帧".into()));
                }
            }
        }
        Err(WsDialError::Transport("WebSocket 连接已断开".into()))
    })
    .await
    .map_err(|_| WsDialError::Transport("请求超时".into()))?
}
