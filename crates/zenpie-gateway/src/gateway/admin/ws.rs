use std::io::{Read, Write};
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::State;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::http::header::CONTENT_TYPE;
use axum::http::{HeaderMap, HeaderValue, Method, Request, Uri};
use axum::response::Response;
use flate2::Compression;
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use futures_util::{SinkExt, StreamExt};
use serde_json::Value;
use tokio::sync::mpsc::error::TrySendError;
use tokio::sync::{Semaphore, mpsc};
use tower::ServiceExt;
use zenpie_api::{
    ADMIN_HEADER, ApiError, Event, WS_ENVELOPE_GZIP, WS_ENVELOPE_RAW, WS_MAX_FRAME_BYTES,
    WsClientFrame, WsServerFrame, decode_ws_client_frame, encode_ws_server_frame,
};
use zenpie_core::crypto::hash_secret;

use super::{SseClientGuard, admin_key_hash_valid};
use crate::gateway::Shared;

const MIN_COMPRESS_BYTES: usize = 1024;
const MAX_CONCURRENT_RPCS: usize = 64;
const OUT_CHANNEL_CAP: usize = 256;

#[derive(Clone)]
pub(super) struct WsState {
    pub(super) shared: Arc<Shared>,
    pub(super) rpc_router: Router,
}

pub(super) async fn upgrade(
    ws: WebSocketUpgrade,
    State(state): State<WsState>,
    headers: HeaderMap,
) -> Response {
    let key_hash = headers
        .get(ADMIN_HEADER)
        .and_then(|v| v.to_str().ok())
        .map(hash_secret)
        .unwrap_or_default();
    ws.max_message_size(WS_MAX_FRAME_BYTES)
        .max_frame_size(WS_MAX_FRAME_BYTES)
        .on_upgrade(move |socket| handle_socket(socket, state, key_hash))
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

fn api_error_response(id: u64, status: u16, code: &str, message: impl Into<String>) -> Message {
    let body = zenpie_x::json::to_vec(&ApiError {
        code: code.to_string(),
        message: message.into(),
    })
    .unwrap_or_default();
    let frame = WsServerFrame::Response { id, status, body };
    Message::Binary(pack_wire(encode_ws_server_frame(&frame)).into())
}

fn encode_event_message(ev: &Event) -> Option<Message> {
    let json = zenpie_x::json::to_vec(ev).ok()?;
    let frame = WsServerFrame::Event { json };
    Some(Message::Binary(
        pack_wire(encode_ws_server_frame(&frame)).into(),
    ))
}

async fn handle_socket(socket: WebSocket, state: WsState, key_hash: String) {
    let _guard = SseClientGuard::acquire(&state.shared);
    let mut ev_rx = state.shared.events.subscribe();
    let mut shutdown = state.shared.shutdown.subscribe();
    let (mut ws_tx, mut ws_rx) = socket.split();
    let (out_tx, mut out_rx) = mpsc::channel::<Message>(OUT_CHANNEL_CAP);

    let writer = tokio::spawn(async move {
        while let Some(msg) = out_rx.recv().await {
            if ws_tx.send(msg).await.is_err() {
                break;
            }
        }
    });

    let hello = Event {
        event: "hello".into(),
        revision: state.shared.revision(),
        data: Value::Null,
    };
    if let Some(msg) = encode_event_message(&hello)
        && out_tx.send(msg).await.is_err()
    {
        writer.abort();
        return;
    }

    let mut ping_interval = tokio::time::interval(Duration::from_secs(15));
    ping_interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    ping_interval.tick().await;
    let rpc_sem = Arc::new(Semaphore::new(MAX_CONCURRENT_RPCS));

    loop {
        tokio::select! {
            _ = async { let _ = shutdown.wait_for(|v| *v).await; } => {
                let _ = out_tx.try_send(Message::Close(None));
                break;
            }
            _ = ping_interval.tick() => {
                if matches!(out_tx.try_send(Message::Ping(Vec::new().into())), Err(TrySendError::Closed(_))) {
                    break;
                }
            }
            received = ev_rx.recv() => {
                let ev = match received {
                    Ok(ev) => ev,
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => Event {
                        event: "resync".into(),
                        revision: 0,
                        data: Value::Null,
                    },
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                };
                let is_phase = ev.event == "request.phase";
                if let Some(msg) = encode_event_message(&ev) {
                    if is_phase {
                        if matches!(out_tx.try_send(msg), Err(TrySendError::Closed(_))) {
                            break;
                        }
                    } else if out_tx.send(msg).await.is_err() {
                        break;
                    }
                }
            }
            incoming = ws_rx.next() => match incoming {
                Some(Ok(Message::Binary(data))) => {
                    let raw = if data.len() > 16 * 1024 {
                        let owned = data.to_vec();
                        let Ok(Ok(unpacked)) = tokio::task::spawn_blocking(move || unpack_wire(&owned)).await else {
                            break;
                        };
                        unpacked
                    } else {
                        let Ok(unpacked) = unpack_wire(&data) else {
                            break;
                        };
                        unpacked
                    };
                    let Ok(WsClientFrame::Request { id, method, path, body }) = decode_ws_client_frame(&raw) else {
                        break;
                    };
                    if !admin_key_hash_valid(&state.shared, &key_hash) {
                        let _ = out_tx.try_send(api_error_response(
                            id,
                            401,
                            "unauthorized",
                            "缺少管理密钥或密钥无效",
                        ));
                        break;
                    }
                    let Ok(uri) = path.parse::<Uri>() else {
                        let _ = out_tx.try_send(api_error_response(id, 400, "invalid_path", "无效路径"));
                        continue;
                    };
                    if !path.starts_with("/api/v1/")
                        || uri.scheme().is_some()
                        || uri.authority().is_some()
                    {
                        let _ = out_tx.try_send(api_error_response(id, 400, "invalid_path", "无效路径"));
                        continue;
                    }
                    let http_method = match method.as_str() {
                        "GET" => Method::GET,
                        "POST" => Method::POST,
                        "PUT" => Method::PUT,
                        "DELETE" => Method::DELETE,
                        _ => {
                            let _ = out_tx.try_send(api_error_response(id, 405, "method_not_allowed", "不支持的方法"));
                            continue;
                        }
                    };
                    let Ok(permit) = Arc::clone(&rpc_sem).acquire_owned().await else {
                        break;
                    };
                    let router = state.rpc_router.clone();
                    let tx = out_tx.clone();
                    tokio::spawn(async move {
                        let _permit = permit;
                        let mut builder = Request::builder().method(http_method.clone()).uri(uri);
                        if !body.is_empty() || matches!(http_method, Method::POST | Method::PUT) {
                            builder = builder.header(
                                CONTENT_TYPE,
                                HeaderValue::from_static("application/json"),
                            );
                        }
                        let msg = match builder.body(Body::from(body)) {
                            Ok(req) => match router.oneshot(req).await {
                                Ok(resp) => {
                                    let status = resp.status().as_u16();
                                    match to_bytes(resp.into_body(), WS_MAX_FRAME_BYTES).await {
                                        Ok(bytes) => {
                                            let frame = WsServerFrame::Response {
                                                id,
                                                status,
                                                body: bytes.to_vec(),
                                            };
                                            let encoded = encode_ws_server_frame(&frame);
                                            let packed = if encoded.len() > 16 * 1024 {
                                                tokio::task::spawn_blocking(move || pack_wire(encoded))
                                                    .await
                                                    .unwrap_or_default()
                                            } else {
                                                pack_wire(encoded)
                                            };
                                            Message::Binary(packed.into())
                                        }
                                        Err(e) => api_error_response(id, 502, "body_too_large", e.to_string()),
                                    }
                                }
                            },
                            Err(e) => api_error_response(id, 400, "invalid_request", e.to_string()),
                        };
                        let _ = tx.send(msg).await;
                    });
                }
                Some(Ok(Message::Ping(_) | Message::Pong(_))) => continue,
                Some(Ok(Message::Close(_))) | Some(Ok(Message::Text(_))) | Some(Err(_)) | None => break,
            }
        }
    }

    drop(out_tx);
    let _ = tokio::time::timeout(Duration::from_millis(500), writer).await;
}
