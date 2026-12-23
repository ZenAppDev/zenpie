use std::collections::{HashMap, VecDeque};
use std::io::{Read, Write};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::time::Duration;

use flate2::Compression;
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use futures_util::{SinkExt, StreamExt};
use reqwest::{StatusCode, Version};
use tokio::sync::{mpsc, oneshot};
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::handshake::client::generate_key;
use tokio_tungstenite::tungstenite::handshake::derive_accept_key;
use tokio_tungstenite::tungstenite::protocol::{Role, WebSocketConfig};
use zenpie_api::{
    ADMIN_HEADER, ApiError, Event, WS_ENVELOPE_GZIP, WS_ENVELOPE_RAW, WS_MAX_FRAME_BYTES,
    WsClientFrame, WsServerFrame, decode_ws_server_frame, encode_ws_client_frame, paths,
};

use super::{ClientError, http_err};

const MIN_COMPRESS_BYTES: usize = 1024;
const MAX_BUFFERED_EVENTS: usize = 64;
const OUT_CHANNEL_CAP: usize = 256;
const HEARTBEAT_TIMEOUT: Duration = Duration::from_secs(45);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

type PendingMap = HashMap<u64, oneshot::Sender<Result<(u16, Vec<u8>), ClientError>>>;

#[derive(Debug)]
pub(super) enum WsConnectError {
    Fallback,
    Auth(ClientError),
    Transport(ClientError),
}

enum EventSink {
    Buffered(VecDeque<Event>),
    Live(mpsc::UnboundedSender<Result<Event, ClientError>>),
    Detached,
}

struct WsActive {
    id_seq: Arc<AtomicU64>,
    out_tx: mpsc::Sender<Message>,
    pending: Arc<Mutex<PendingMap>>,
    event_sink: Arc<Mutex<EventSink>>,
    driver: tokio::task::JoinHandle<()>,
}

struct WsMuxState {
    active: Option<WsActive>,
}

pub(super) struct WsMux {
    base: String,
    admin_key: String,
    ws_http: reqwest::Client,
    connect_lock: tokio::sync::Mutex<()>,
    inner: Arc<Mutex<WsMuxState>>,
}

impl std::fmt::Debug for WsMux {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WsMux").field("base", &self.base).finish()
    }
}

pub(super) fn build_ws_http_client(use_proxy: bool) -> Result<reqwest::Client, ClientError> {
    let tls = zenpie_x::tls::client_config_http1_with_options(true, true, &[], false)
        .map_err(|e| ClientError::Http(e.to_string()))?;
    let mut b = reqwest::Client::builder()
        .use_preconfigured_tls(tls)
        .http1_only()
        .connect_timeout(Duration::from_secs(5))
        .tcp_keepalive(Some(Duration::from_secs(15)));
    if !use_proxy {
        b = b.no_proxy();
    }
    b.build().map_err(|e| http_err(&e))
}

fn pack_wire(raw: Vec<u8>) -> Vec<u8> {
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

fn unpack_wire(data: &[u8]) -> Result<Vec<u8>, String> {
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

fn fail_pending(pending: &Mutex<PendingMap>, message: &str) {
    let mut guard = pending.lock().unwrap_or_else(PoisonError::into_inner);
    for (_, tx) in guard.drain() {
        let _ = tx.send(Err(ClientError::Http(message.to_string())));
    }
}

fn teardown_active(
    weak_inner: &Weak<Mutex<WsMuxState>>,
    pending: &Arc<Mutex<PendingMap>>,
    event_sink: &Arc<Mutex<EventSink>>,
    reason: &str,
) {
    if let Some(inner) = weak_inner.upgrade() {
        let mut guard = inner.lock().unwrap_or_else(PoisonError::into_inner);
        if guard
            .active
            .as_ref()
            .is_some_and(|a| Arc::ptr_eq(&a.pending, pending))
        {
            guard.active = None;
        }
    }
    fail_pending(pending, reason);
    let mut sink_guard = event_sink.lock().unwrap_or_else(PoisonError::into_inner);
    if let EventSink::Live(tx) = std::mem::replace(&mut *sink_guard, EventSink::Detached) {
        let _ = tx.send(Err(ClientError::Http(reason.to_string())));
    }
}

fn push_event(event_sink: &Mutex<EventSink>, ev: Event) {
    let mut guard = event_sink.lock().unwrap_or_else(PoisonError::into_inner);
    match &mut *guard {
        EventSink::Buffered(buf) => {
            if buf.len() >= MAX_BUFFERED_EVENTS {
                buf.pop_front();
            }
            buf.push_back(ev);
        }
        EventSink::Live(tx) => {
            if tx.send(Ok(ev)).is_err() {
                *guard = EventSink::Detached;
            }
        }
        EventSink::Detached => {}
    }
}

fn decode_response(status: u16, bytes: Vec<u8>) -> Result<Vec<u8>, ClientError> {
    if status >= 400 {
        let e: ApiError = zenpie_x::json::from_slice(&bytes).unwrap_or(ApiError {
            code: "http_error".into(),
            message: String::from_utf8_lossy(&bytes).into_owned(),
        });
        return Err(ClientError::Api {
            status,
            code: e.code,
            message: e.message,
        });
    }
    Ok(bytes)
}

impl WsMux {
    pub(super) fn new(base: &str, admin_key: &str, ws_http: reqwest::Client) -> Self {
        Self {
            base: base.to_string(),
            admin_key: admin_key.to_string(),
            ws_http,
            connect_lock: tokio::sync::Mutex::new(()),
            inner: Arc::new(Mutex::new(WsMuxState { active: None })),
        }
    }

    fn is_connected(&self) -> bool {
        let guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        guard
            .active
            .as_ref()
            .is_some_and(|a| !a.out_tx.is_closed() && !a.driver.is_finished())
    }

    pub(super) async fn connect(&self) -> Result<(), WsConnectError> {
        if self.is_connected() {
            return Ok(());
        }
        let _lock = self.connect_lock.lock().await;
        if self.is_connected() {
            return Ok(());
        }
        self.dial_locked().await
    }

    async fn dial_locked(&self) -> Result<(), WsConnectError> {
        let key = generate_key();
        let expected_accept = derive_accept_key(key.as_bytes());
        let resp = self
            .ws_http
            .get(format!("{}{}", self.base, paths::WS))
            .version(Version::HTTP_11)
            .header(ADMIN_HEADER, &self.admin_key)
            .header("connection", "upgrade")
            .header("upgrade", "websocket")
            .header("sec-websocket-version", "13")
            .header("sec-websocket-key", &key)
            .timeout(CONNECT_TIMEOUT)
            .send()
            .await
            .map_err(|e| WsConnectError::Transport(http_err(&e)))?;
        if resp.status() == StatusCode::UNAUTHORIZED {
            return Err(WsConnectError::Auth(ClientError::Api {
                status: 401,
                code: "unauthorized".into(),
                message: "缺少管理密钥或密钥无效".into(),
            }));
        }
        if resp.status() != StatusCode::SWITCHING_PROTOCOLS {
            return Err(WsConnectError::Fallback);
        }
        let accept_ok = resp
            .headers()
            .get("sec-websocket-accept")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.trim() == expected_accept);
        if !accept_ok {
            return Err(WsConnectError::Fallback);
        }
        let upgraded = resp.upgrade().await.map_err(|_| WsConnectError::Fallback)?;
        let ws_cfg = WebSocketConfig::default()
            .max_message_size(Some(WS_MAX_FRAME_BYTES))
            .max_frame_size(Some(WS_MAX_FRAME_BYTES));
        let ws_stream =
            WebSocketStream::from_raw_socket(upgraded, Role::Client, Some(ws_cfg)).await;
        let (mut sink, mut stream) = ws_stream.split();
        let (out_tx, mut out_rx) = mpsc::channel::<Message>(OUT_CHANNEL_CAP);
        let pending: Arc<Mutex<PendingMap>> = Arc::new(Mutex::new(HashMap::new()));
        let event_sink = Arc::new(Mutex::new(EventSink::Buffered(VecDeque::new())));
        let weak_inner = Arc::downgrade(&self.inner);
        let pending_task = Arc::clone(&pending);
        let sink_task = Arc::clone(&event_sink);

        let driver = tokio::spawn(async move {
            let writer = tokio::spawn(async move {
                while let Some(msg) = out_rx.recv().await {
                    if sink.send(msg).await.is_err() {
                        break;
                    }
                }
            });
            let reason = loop {
                match tokio::time::timeout(HEARTBEAT_TIMEOUT, stream.next()).await {
                    Ok(Some(Ok(Message::Binary(bytes)))) => {
                        let Ok(raw) = unpack_wire(&bytes) else {
                            break "WebSocket 帧解压失败".to_string();
                        };
                        match decode_ws_server_frame(&raw) {
                            Ok(WsServerFrame::Response { id, status, body }) => {
                                let sender = {
                                    let mut guard =
                                        pending_task.lock().unwrap_or_else(PoisonError::into_inner);
                                    guard.remove(&id)
                                };
                                if let Some(tx) = sender {
                                    let _ = tx.send(Ok((status, body)));
                                }
                            }
                            Ok(WsServerFrame::Event { json }) => {
                                if let Ok(ev) = zenpie_x::json::from_slice::<Event>(&json) {
                                    push_event(&sink_task, ev);
                                }
                            }
                            Err(e) => break format!("WebSocket 协议错误：{e}"),
                        }
                    }
                    Ok(Some(Ok(Message::Ping(_) | Message::Pong(_) | Message::Frame(_)))) => {
                        continue;
                    }
                    Ok(Some(Ok(Message::Close(_)))) | Ok(None) => {
                        break "WebSocket 连接已断开".to_string();
                    }
                    Ok(Some(Ok(Message::Text(_)))) => {
                        break "WebSocket 收到非预期文本帧".to_string();
                    }
                    Ok(Some(Err(e))) => break format!("WebSocket 读取失败：{e}"),
                    Err(_) => break "实时事件流心跳超时，正在自动重连".to_string(),
                }
            };
            writer.abort();
            teardown_active(&weak_inner, &pending_task, &sink_task, &reason);
        });

        let prev = {
            let mut guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            guard.active.replace(WsActive {
                id_seq: Arc::new(AtomicU64::new(1)),
                out_tx,
                pending,
                event_sink,
                driver,
            })
        };
        if let Some(old) = prev {
            old.driver.abort();
            fail_pending(&old.pending, "WebSocket 连接已重置");
        }
        Ok(())
    }

    pub(super) async fn subscribe_events(
        &self,
    ) -> Result<mpsc::UnboundedReceiver<Result<Event, ClientError>>, WsConnectError> {
        self.connect().await?;
        let event_sink = {
            let guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            guard
                .active
                .as_ref()
                .map(|a| Arc::clone(&a.event_sink))
                .ok_or(WsConnectError::Fallback)?
        };
        let (tx, rx) = mpsc::unbounded_channel();
        let mut sink_guard = event_sink.lock().unwrap_or_else(PoisonError::into_inner);
        let prev = std::mem::replace(&mut *sink_guard, EventSink::Live(tx.clone()));
        drop(sink_guard);
        if let EventSink::Buffered(buf) = prev {
            for ev in buf {
                if tx.send(Ok(ev)).is_err() {
                    break;
                }
            }
        }
        Ok(rx)
    }

    pub(super) async fn request(
        &self,
        method: &str,
        path: &str,
        body: Vec<u8>,
        timeout: Duration,
    ) -> Option<Result<Vec<u8>, ClientError>> {
        let (id, out_tx, pending, rx) = {
            let guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            let active = guard.active.as_ref()?;
            if active.out_tx.is_closed() || active.driver.is_finished() {
                return None;
            }
            let id = active.id_seq.fetch_add(1, Ordering::Relaxed);
            let (tx, rx) = oneshot::channel();
            active
                .pending
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .insert(id, tx);
            (id, active.out_tx.clone(), Arc::clone(&active.pending), rx)
        };
        let raw = encode_ws_client_frame(&WsClientFrame::Request {
            id,
            method: method.to_string(),
            path: path.to_string(),
            body,
        });
        let msg = Message::Binary(pack_wire(raw).into());
        if out_tx.send(msg).await.is_err() {
            pending
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .remove(&id);
            return None;
        }
        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(Ok((status, bytes)))) => Some(decode_response(status, bytes)),
            Ok(Ok(Err(e))) => Some(Err(e)),
            Ok(Err(_)) => Some(Err(ClientError::Http("WebSocket 连接已断开".into()))),
            Err(_) => {
                pending
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .remove(&id);
                Some(Err(ClientError::Http("请求超时".into())))
            }
        }
    }

    pub(super) fn disconnect(&self) {
        let old = {
            let mut guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            guard.active.take()
        };
        if let Some(active) = old {
            active.driver.abort();
            fail_pending(&active.pending, "WebSocket 连接已关闭");
            *active
                .event_sink
                .lock()
                .unwrap_or_else(PoisonError::into_inner) = EventSink::Detached;
        }
    }
}
