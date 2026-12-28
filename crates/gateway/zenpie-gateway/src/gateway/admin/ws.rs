use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::{Request as AxumRequest, State};
use axum::http::header::{CONNECTION, CONTENT_TYPE, UPGRADE};
use axum::http::{HeaderValue, Method, Request, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use hyper_util::rt::TokioIo;
use tokio::sync::mpsc::error::TrySendError;
use tokio::sync::{Semaphore, mpsc};
use tower::ServiceExt;
use zenpie_api::{
    ADMIN_PROTOCOL_VERSION, ApiError, Event, WS_MAX_FRAME_BYTES, WS_SUBPROTOCOL, WsClientFrame,
    WsServerFrame, decode_ws_client_frame, encode_ws_server_frame,
};
use zenpie_core::crypto::hash_secret;
use zenpie_x::json::{Value, json};
use zenpie_x::ws_rpc::{WsMessage, WsStream, pack_wire, unpack_wire};

use super::{admin_key_hash_valid, presented_admin_key};
use crate::gateway::Shared;

const MAX_CONCURRENT_RPCS: usize = 64;
const OUT_CHANNEL_CAP: usize = 256;

#[derive(Clone)]
pub(super) struct WsState {
    pub(super) shared: Arc<Shared>,
    pub(super) rpc_router: Router,
}

pub(super) async fn upgrade(State(state): State<WsState>, mut req: AxumRequest) -> Response {
    let key_hash = presented_admin_key(req.headers())
        .map(|k| hash_secret(&k))
        .unwrap_or_default();
    let echo_subprotocol = req
        .headers()
        .get("sec-websocket-protocol")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|h| h.split(',').any(|t| t.trim() == WS_SUBPROTOCOL));
    let Some(ws_key) = req
        .headers()
        .get("sec-websocket-key")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
    else {
        return (StatusCode::BAD_REQUEST, "missing Sec-WebSocket-Key").into_response();
    };
    let accept = zenpie_x::crypto::websocket_accept_key(&ws_key);
    let on_upgrade = hyper::upgrade::on(&mut req);
    tokio::spawn(async move {
        if let Ok(upgraded) = on_upgrade.await {
            let stream = WsStream::server(TokioIo::new(upgraded), WS_MAX_FRAME_BYTES);
            handle_socket(stream, state, key_hash).await;
        }
    });
    let mut builder = Response::builder()
        .status(StatusCode::SWITCHING_PROTOCOLS)
        .header(UPGRADE, "websocket")
        .header(CONNECTION, "Upgrade")
        .header("sec-websocket-accept", accept);
    if echo_subprotocol {
        builder = builder.header("sec-websocket-protocol", WS_SUBPROTOCOL);
    }
    builder
        .body(Body::empty())
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

fn api_error_response(id: u64, status: u16, code: &str, message: impl Into<String>) -> WsMessage {
    let body = zenpie_x::json::to_vec(&ApiError {
        code: code.to_string(),
        message: message.into(),
    })
    .unwrap_or_default();
    let frame = WsServerFrame::Response { id, status, body };
    WsMessage::Binary(pack_wire(encode_ws_server_frame(&frame)))
}

fn encode_event_message(ev: &Event) -> Option<WsMessage> {
    let json = zenpie_x::json::to_vec(ev).ok()?;
    let frame = WsServerFrame::Event { json };
    Some(WsMessage::Binary(pack_wire(encode_ws_server_frame(&frame))))
}

async fn handle_socket(
    socket: WsStream<TokioIo<hyper::upgrade::Upgraded>>,
    state: WsState,
    key_hash: String,
) {
    let mut ev_rx = state.shared.events.subscribe();
    let mut shutdown = state.shared.shutdown.subscribe();
    let (mut ws_tx, mut ws_rx) = socket.split();
    let (out_tx, mut out_rx) = mpsc::channel::<WsMessage>(OUT_CHANNEL_CAP);

    let writer = tokio::spawn(async move {
        while let Some(msg) = out_rx.recv().await {
            if ws_tx.send(msg).await.is_err() {
                break;
            }
        }
    });

    let status_snap = state.shared.status_snapshot();
    let hello = Event {
        event: "hello".into(),
        revision: status_snap.revision,
        data: json!({
            "protocol_version": ADMIN_PROTOCOL_VERSION,
            "version": status_snap.version,
            "instance_id": status_snap.instance_id,
            "capabilities": status_snap.capabilities,
        }),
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
                let permits = u32::try_from(MAX_CONCURRENT_RPCS).unwrap_or(64);
                let _ = tokio::time::timeout(
                    Duration::from_millis(500),
                    rpc_sem.acquire_many(permits),
                )
                .await;
                let _ = out_tx.try_send(WsMessage::Close);
                break;
            }
            _ = ping_interval.tick() => {
                if matches!(out_tx.try_send(WsMessage::Ping(Vec::new())), Err(TrySendError::Closed(_))) {
                    break;
                }
            }
            received = ev_rx.recv() => {
                if !admin_key_hash_valid(&state.shared, &key_hash) {
                    let _ = out_tx.try_send(WsMessage::Close);
                    break;
                }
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
                    } else if out_tx.try_send(msg).is_err() {
                        break;
                    }
                }
            }
            incoming = ws_rx.recv() => match incoming {
                Ok(Some(WsMessage::Binary(data))) => {
                    let raw = if data.len() > 16 * 1024 {
                        let Ok(Ok(unpacked)) = tokio::task::spawn_blocking(move || unpack_wire(&data)).await else {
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
                    let Ok(permit) = Arc::clone(&rpc_sem).try_acquire_owned() else {
                        if out_tx
                            .try_send(api_error_response(
                                id,
                                429,
                                "too_many_requests",
                                "并发请求数超过上限",
                            ))
                            .is_err()
                        {
                            break;
                        }
                        continue;
                    };
                    let router = state.rpc_router.clone();
                    let tx = out_tx.clone();
                    tokio::spawn(async move {
                        let _permit = permit;
                        let mut builder = Request::builder().method(http_method.clone()).uri(uri);
                        if !body.is_empty() {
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
                                            WsMessage::Binary(packed)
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
                Ok(Some(WsMessage::Ping(payload))) => {
                    let _ = out_tx.try_send(WsMessage::Pong(payload));
                }
                Ok(Some(WsMessage::Pong(_))) => continue,
                Ok(Some(WsMessage::Close)) | Ok(Some(WsMessage::Text(_))) | Ok(None) | Err(_) => break,
            }
        }
    }

    drop(out_tx);
    let _ = tokio::time::timeout(Duration::from_millis(500), writer).await;
}
