use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::time::Duration;

use tokio::sync::{mpsc, oneshot};
use zenpie_api::{
    ApiError, Event, WsClientFrame, WsServerFrame, decode_ws_server_frame, encode_ws_client_frame,
};
use zenpie_x::ws_rpc::{
    WsAuthMode, WsDialError, WsMessage, dial_admin_ws_with_auth, pack_wire, unpack_wire,
};

use super::ClientError;

const MAX_BUFFERED_EVENTS: usize = 64;
const OUT_CHANNEL_CAP: usize = 256;
const HEARTBEAT_TIMEOUT: Duration = Duration::from_secs(45);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

type PendingMap = HashMap<u64, oneshot::Sender<Result<(u16, Vec<u8>), ClientError>>>;

#[derive(Debug)]
pub struct EventStream {
    rx: mpsc::UnboundedReceiver<Result<Event, ClientError>>,
}

impl EventStream {
    pub(super) fn new(rx: mpsc::UnboundedReceiver<Result<Event, ClientError>>) -> Self {
        Self { rx }
    }

    pub async fn next(&mut self) -> Option<Result<Event, ClientError>> {
        self.rx.recv().await
    }
}

enum EventSink {
    Buffered(VecDeque<Event>),
    Live(mpsc::UnboundedSender<Result<Event, ClientError>>),
    Detached,
}

struct WsActive {
    id_seq: Arc<AtomicU64>,
    out_tx: mpsc::Sender<WsMessage>,
    pending: Arc<Mutex<PendingMap>>,
    event_sink: Arc<Mutex<EventSink>>,
    driver: tokio::task::JoinHandle<()>,
}

struct WsMuxState {
    active: Option<WsActive>,
}

struct PendingRequest {
    id: u64,
    out_tx: mpsc::Sender<WsMessage>,
    pending: Arc<Mutex<PendingMap>>,
    rx: oneshot::Receiver<Result<(u16, Vec<u8>), ClientError>>,
}

pub(super) struct WsMux {
    base: String,
    admin_key: String,
    use_proxy: bool,
    auth_mode: WsAuthMode,
    connect_lock: tokio::sync::Mutex<()>,
    inner: Arc<Mutex<WsMuxState>>,
}

impl std::fmt::Debug for WsMux {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WsMux").field("base", &self.base).finish()
    }
}

impl Drop for WsMux {
    fn drop(&mut self) {
        self.disconnect();
    }
}

fn map_dial_error(err: WsDialError) -> ClientError {
    match err {
        WsDialError::Auth {
            status,
            code,
            message,
        } => ClientError::Api {
            status,
            code,
            message,
        },
        WsDialError::HandshakeStatus(status) => ClientError::Api {
            status,
            code: "ws_upgrade_failed".into(),
            message: format!("WebSocket 握手失败（HTTP {status}）"),
        },
        WsDialError::Transport(msg) => ClientError::Http(msg),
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
    pub(super) fn new(base: &str, admin_key: &str, use_proxy: bool, auth_mode: WsAuthMode) -> Self {
        Self {
            base: base.to_string(),
            admin_key: admin_key.to_string(),
            use_proxy,
            auth_mode,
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

    pub(super) async fn connect(&self) -> Result<(), ClientError> {
        if self.is_connected() {
            return Ok(());
        }
        let _lock = self.connect_lock.lock().await;
        if self.is_connected() {
            return Ok(());
        }
        self.dial_locked().await
    }

    async fn dial_locked(&self) -> Result<(), ClientError> {
        let ws_stream = dial_admin_ws_with_auth(
            &self.base,
            &self.admin_key,
            self.use_proxy,
            self.auth_mode,
            CONNECT_TIMEOUT,
        )
        .await
        .map_err(map_dial_error)?;
        let (mut sink, mut stream) = ws_stream.split();
        let (out_tx, mut out_rx) = mpsc::channel::<WsMessage>(OUT_CHANNEL_CAP);
        let pending: Arc<Mutex<PendingMap>> = Arc::new(Mutex::new(HashMap::new()));
        let event_sink = Arc::new(Mutex::new(EventSink::Buffered(VecDeque::new())));
        let weak_inner = Arc::downgrade(&self.inner);
        let pending_task = Arc::clone(&pending);
        let sink_task = Arc::clone(&event_sink);
        let pong_tx = out_tx.clone();

        let driver = tokio::spawn(async move {
            let mut writer = tokio::spawn(async move {
                while let Some(msg) = out_rx.recv().await {
                    if sink.send(msg).await.is_err() {
                        break;
                    }
                }
            });
            let reason = loop {
                tokio::select! {
                    _ = &mut writer => break "WebSocket 写入通道已断开".to_string(),
                    recv = tokio::time::timeout(HEARTBEAT_TIMEOUT, stream.recv()) => match recv {
                        Ok(Ok(Some(WsMessage::Binary(bytes)))) => {
                            let Ok(raw) = unpack_wire(&bytes) else {
                                break "WebSocket 帧解压失败".to_string();
                            };
                            match decode_ws_server_frame(&raw) {
                                Ok(WsServerFrame::Response { id, status, body }) => {
                                    let sender = {
                                        let mut guard = pending_task
                                            .lock()
                                            .unwrap_or_else(PoisonError::into_inner);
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
                        Ok(Ok(Some(WsMessage::Ping(payload)))) => {
                            let _ = pong_tx.try_send(WsMessage::Pong(payload));
                        }
                        Ok(Ok(Some(WsMessage::Pong(_)))) => {
                            continue;
                        }
                        Ok(Ok(Some(WsMessage::Close))) | Ok(Ok(None)) => {
                            break "WebSocket 连接已断开".to_string();
                        }
                        Ok(Ok(Some(WsMessage::Text(_)))) => {
                            break "WebSocket 收到非预期文本帧".to_string();
                        }
                        Ok(Err(e)) => break format!("WebSocket 读取失败：{e}"),
                        Err(_) => break "实时事件流心跳超时，正在自动重连".to_string(),
                    }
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
    ) -> Result<mpsc::UnboundedReceiver<Result<Event, ClientError>>, ClientError> {
        self.connect().await?;
        let event_sink = {
            let guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            guard
                .active
                .as_ref()
                .map(|a| Arc::clone(&a.event_sink))
                .ok_or_else(|| ClientError::Http("WebSocket 连接已断开".into()))?
        };
        let (tx, rx) = mpsc::unbounded_channel();
        let mut sink_guard = event_sink.lock().unwrap_or_else(PoisonError::into_inner);
        let prev = std::mem::replace(&mut *sink_guard, EventSink::Live(tx.clone()));
        if let EventSink::Buffered(buf) = prev {
            for ev in buf {
                if tx.send(Ok(ev)).is_err() {
                    break;
                }
            }
        }
        drop(sink_guard);
        Ok(rx)
    }

    fn begin_request(&self) -> Option<PendingRequest> {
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
        Some(PendingRequest {
            id,
            out_tx: active.out_tx.clone(),
            pending: Arc::clone(&active.pending),
            rx,
        })
    }

    pub(super) async fn request(
        &self,
        method: &str,
        path: &str,
        body: Vec<u8>,
        timeout: Duration,
    ) -> Result<Vec<u8>, ClientError> {
        struct PendingGuard {
            pending: Arc<Mutex<PendingMap>>,
            id: u64,
        }
        impl Drop for PendingGuard {
            fn drop(&mut self) {
                self.pending
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .remove(&self.id);
            }
        }
        let deadline = tokio::time::Instant::now() + timeout;
        for attempt in 0..2 {
            let rem = deadline.saturating_duration_since(tokio::time::Instant::now());
            if rem.is_zero() {
                return Err(ClientError::Http("请求超时".into()));
            }
            tokio::time::timeout(rem, self.connect())
                .await
                .map_err(|_| ClientError::Http("请求超时".into()))??;
            let Some(req) = self.begin_request() else {
                if attempt == 0 {
                    continue;
                }
                return Err(ClientError::Http("WebSocket 连接已断开".into()));
            };
            let _pending_guard = PendingGuard {
                pending: req.pending,
                id: req.id,
            };
            let raw = encode_ws_client_frame(&WsClientFrame::Request {
                id: req.id,
                method: method.to_string(),
                path: path.to_string(),
                body: body.clone(),
            });
            let msg = WsMessage::Binary(pack_wire(raw));
            let rem = deadline.saturating_duration_since(tokio::time::Instant::now());
            if rem.is_zero() {
                return Err(ClientError::Http("请求超时".into()));
            }
            match tokio::time::timeout(rem, req.out_tx.send(msg)).await {
                Ok(Ok(())) => {}
                Ok(Err(_)) => {
                    if attempt == 0 {
                        continue;
                    }
                    return Err(ClientError::Http("WebSocket 连接已断开".into()));
                }
                Err(_) => return Err(ClientError::Http("请求超时".into())),
            }
            let rem = deadline.saturating_duration_since(tokio::time::Instant::now());
            if rem.is_zero() {
                return Err(ClientError::Http("请求超时".into()));
            }
            return match tokio::time::timeout(rem, req.rx).await {
                Ok(Ok(Ok((status, bytes)))) => decode_response(status, bytes),
                Ok(Ok(Err(e))) => Err(e),
                Ok(Err(_)) => Err(ClientError::Http("WebSocket 连接已断开".into())),
                Err(_) => Err(ClientError::Http("请求超时".into())),
            };
        }
        Err(ClientError::Http("WebSocket 连接已断开".into()))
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
