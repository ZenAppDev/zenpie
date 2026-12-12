//! 浏览器扩展 WebSocket 会话驱动：Origin 校验、首帧认证、请求/响应分发、Ping/Pong 保活与断连清理。

use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use axum::extract::ws::{CloseFrame, Message, WebSocket};
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};
use zenpie_host::bus::{ErrorCode, PluginError};

use super::{
    BrowserRelay, ConnectionEntry, ConnectionInfo, MAX_CONNECTIONS, OutboundCommand, lock_relay,
};

/// 首帧认证消息上限（16 KiB）。
const MAX_AUTH_FRAME_BYTES: usize = 16 * 1024;
/// 单连接出站发送队列容量。
const OUTBOUND_QUEUE_CAP: usize = 64;
/// 单帧出站写超时，防止半开/卡死 TCP 阻塞事件循环或停机排空。
const WS_SEND_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, Deserialize)]
struct AuthFrame {
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    key_id: String,
    #[serde(default)]
    key: String,
    #[serde(default)]
    client: AuthClientInfo,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct AuthClientInfo {
    agent: String,
    version: String,
}

/// 校验 WS `Origin` 头：仅允许格式合法的 `chrome-extension://<id>` 或 `moz-extension://<id>`。
pub(crate) fn validate_extension_origin(origin: Option<&str>) -> Result<String, &'static str> {
    let raw = origin
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or("缺少 Origin 请求头")?;
    let host = raw
        .strip_prefix("chrome-extension://")
        .or_else(|| raw.strip_prefix("moz-extension://"))
        .ok_or("仅允许 chrome-extension:// 或 moz-extension:// 来源")?;
    if host.is_empty() || host.len() > 128 {
        return Err("Origin 扩展标识长度无效");
    }
    if host == "." || host == ".." || host.contains("..") {
        return Err("Origin 扩展标识非法");
    }
    if !host
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    {
        return Err("Origin 含非法字符或路径段");
    }
    Ok(raw.to_string())
}

pub(super) fn map_ext_error(code: &str, message: String) -> PluginError {
    let normalized = code.trim().to_ascii_lowercase().replace('_', "-");
    let mapped = match normalized.as_str() {
        "timeout" => ErrorCode::Timeout,
        "invalid-input" | "invalid-argument" | "bad-request" => ErrorCode::InvalidInput,
        "unauthorized" => ErrorCode::Unauthorized,
        "capability-denied" | "permission-denied" | "forbidden" => ErrorCode::CapabilityDenied,
        "refused" => ErrorCode::Refused,
        "device-unavailable" | "disconnected" | "no-tab" | "tab-closed" => {
            ErrorCode::DeviceUnavailable
        }
        "state-mismatch" => ErrorCode::StateMismatch,
        "unsupported" => ErrorCode::Unsupported,
        "needs-reauth" => ErrorCode::NeedsReauth,
        "auth-expired" => ErrorCode::AuthExpired,
        "quota-exhausted" => ErrorCode::QuotaExhausted,
        other => ErrorCode::from_wit(other),
    };
    let final_msg = if mapped == ErrorCode::Internal
        && !code.trim().is_empty()
        && !code.eq_ignore_ascii_case("internal")
    {
        format!("[{code}] {message}")
    } else {
        message
    };
    PluginError::new(mapped, final_msg)
}

impl BrowserRelay {
    /// 驱动单条已升级的浏览器扩展 WebSocket 会话（首帧鉴权 → ready → 双向消息 + Ping/Pong → 清理）。
    pub(crate) async fn serve_ws(self, socket: WebSocket, origin: String) {
        let (mut ws_tx, mut ws_rx) = socket.split();

        let auth_result = tokio::time::timeout(self.inner.auth_timeout, async {
            while let Some(frame) = ws_rx.next().await {
                match frame {
                    Ok(Message::Text(text)) => {
                        if text.len() > MAX_AUTH_FRAME_BYTES {
                            return Err((1009u16, "首帧鉴权消息过大"));
                        }
                        let parsed: AuthFrame = serde_json::from_str(&text)
                            .map_err(|_| (1008u16, "首帧鉴权 JSON 格式无效"))?;
                        if parsed.kind != "auth" {
                            return Err((1008u16, "首帧类型必须为 auth"));
                        }
                        return Ok(parsed);
                    }
                    Ok(Message::Ping(payload)) => {
                        let _ = ws_tx.send(Message::Pong(payload)).await;
                    }
                    Ok(Message::Pong(_)) => {}
                    Ok(Message::Binary(_)) => {
                        return Err((1008u16, "首帧必须是 JSON 文本消息"));
                    }
                    Ok(Message::Close(_)) | Err(_) => {
                        return Err((1008u16, "首帧鉴权前连接已关闭"));
                    }
                }
            }
            Err((1008u16, "首帧鉴权前连接已断开"))
        })
        .await;

        let auth = match auth_result {
            Ok(Ok(frame)) => frame,
            Ok(Err((code, reason))) => {
                send_ws_auth_error_and_close(&mut ws_tx, code, "unauthorized", reason).await;
                return;
            }
            Err(_) => {
                send_ws_auth_error_and_close(&mut ws_tx, 1008, "timeout", "首帧鉴权超时").await;
                return;
            }
        };

        let verified = {
            let store = lock_relay(&self.inner.keys);
            store.verify(&auth.key_id, &auth.key)
        };
        let Some(verified) = verified else {
            send_ws_auth_error_and_close(&mut ws_tx, 1008, "unauthorized", "浏览器密钥无效").await;
            return;
        };

        let (outbound_tx, mut outbound_rx) = mpsc::channel::<OutboundCommand>(OUTBOUND_QUEUE_CAP);
        let (kick_tx, mut kick_rx) = oneshot::channel::<String>();
        let conn_id = format!(
            "b{}",
            self.inner.next_conn_id.fetch_add(1, Ordering::Relaxed)
        );
        let agent = if auth.client.agent.trim().is_empty() {
            "Chromium".to_string()
        } else {
            auth.client.agent.trim().chars().take(256).collect()
        };
        let version = auth.client.version.trim().chars().take(64).collect();

        let owner_plugin = verified.plugin_id;
        let registered = {
            let mut st = lock_relay(&self.inner.state);
            if !st.active_plugins.contains_key(&owner_plugin) {
                Err((1008u16, "对应 browser_relay 插件未激活"))
            } else if st.conns.len() >= MAX_CONNECTIONS {
                Err((1013u16, "浏览器扩展连接数已达上限"))
            } else {
                st.conns.insert(
                    conn_id.clone(),
                    ConnectionEntry {
                        info: ConnectionInfo {
                            conn_id: conn_id.clone(),
                            agent,
                            version,
                            own: verified.own,
                            since_ms: zenpie_x::now_unix_ms(),
                        },
                        key_id: verified.key_id,
                        plugin_id: owner_plugin.clone(),
                        outbound_tx,
                        kick_tx: Some(kick_tx),
                        pending: HashMap::new(),
                    },
                );
                Ok(())
            }
        };

        if let Err((code, reason)) = registered {
            send_ws_auth_error_and_close(&mut ws_tx, code, "unavailable", reason).await;
            return;
        }

        let ready_text = json!({
            "type": "ready",
            "conn_id": conn_id,
        })
        .to_string();
        if ws_tx.send(Message::Text(ready_text.into())).await.is_err() {
            self.unregister_connection(&conn_id, "发送 ready 帧失败");
            return;
        }

        tracing::info!(
            target: "gateway.browser",
            conn_id = %conn_id,
            plugin_id = %owner_plugin,
            origin = %origin,
            "浏览器扩展连接已就绪"
        );

        let mut shutdown_rx = self.inner.shutdown.clone();
        let mut ping_ticker = tokio::time::interval(self.inner.ping_interval);
        ping_ticker.tick().await;
        let mut last_activity = Instant::now();
        let mut disconnect_reason = "浏览器扩展连接已断开".to_string();

        loop {
            tokio::select! {
                biased;

                reason = &mut kick_rx => {
                    let msg = reason.unwrap_or_else(|_| "连接已被宿主断开".to_string());
                    disconnect_reason = msg.clone();
                    let _ = send_ws_frame(
                        &mut ws_tx,
                        Message::Close(Some(CloseFrame {
                            code: 1001,
                            reason: msg.into(),
                        })),
                    )
                    .await;
                    break;
                }

                () = wait_shutdown(&mut shutdown_rx) => {
                    disconnect_reason = "网关正在停机".to_string();
                    let _ = send_ws_frame(
                        &mut ws_tx,
                        Message::Close(Some(CloseFrame {
                            code: 1001,
                            reason: "gateway shutting down".into(),
                        })),
                    )
                    .await;
                    break;
                }

                cmd = outbound_rx.recv() => {
                    match cmd {
                        Some(OutboundCommand::Text(text)) => {
                            if send_ws_frame(&mut ws_tx, Message::Text(text.into()))
                                .await
                                .is_err()
                            {
                                disconnect_reason = "向浏览器扩展发送消息失败".to_string();
                                break;
                            }
                        }
                        Some(OutboundCommand::Close { code, reason }) => {
                            disconnect_reason = reason.clone();
                            let _ = send_ws_frame(
                                &mut ws_tx,
                                Message::Close(Some(CloseFrame {
                                    code,
                                    reason: reason.into(),
                                })),
                            )
                            .await;
                            break;
                        }
                        None => break,
                    }
                }

                incoming = ws_rx.next() => {
                    match incoming {
                        Some(Ok(Message::Text(text))) => {
                            last_activity = Instant::now();
                            if let Some(reply) = self.handle_inbound_text(&conn_id, &text)
                                && send_ws_frame(&mut ws_tx, Message::Text(reply.into()))
                                    .await
                                    .is_err()
                            {
                                disconnect_reason = "回复保活 pong 失败".to_string();
                                break;
                            }
                        }
                        Some(Ok(Message::Ping(payload))) => {
                            last_activity = Instant::now();
                            if send_ws_frame(&mut ws_tx, Message::Pong(payload))
                                .await
                                .is_err()
                            {
                                disconnect_reason = "回复 Ping 失败".to_string();
                                break;
                            }
                        }
                        Some(Ok(Message::Pong(_))) | Some(Ok(Message::Binary(_))) => {
                            last_activity = Instant::now();
                        }
                        Some(Ok(Message::Close(_))) | None => {
                            disconnect_reason = "浏览器扩展已主动关闭连接".to_string();
                            break;
                        }
                        Some(Err(e)) => {
                            disconnect_reason = format!("浏览器扩展连接异常断开：{e}");
                            break;
                        }
                    }
                }

                _ = ping_ticker.tick() => {
                    if last_activity.elapsed() > self.inner.pong_timeout {
                        disconnect_reason = "浏览器扩展心跳超时".to_string();
                        let _ = send_ws_frame(
                            &mut ws_tx,
                            Message::Close(Some(CloseFrame {
                                code: 1001,
                                reason: "keepalive timeout".into(),
                            })),
                        )
                        .await;
                        break;
                    }
                    if send_ws_frame(&mut ws_tx, Message::Ping(b"zenpie".to_vec().into()))
                        .await
                        .is_err()
                    {
                        disconnect_reason = "发送心跳 Ping 失败".to_string();
                        break;
                    }
                }
            }
        }

        self.unregister_connection(&conn_id, &disconnect_reason);
        tracing::info!(
            target: "gateway.browser",
            conn_id = %conn_id,
            reason = %disconnect_reason,
            "浏览器扩展连接已清理"
        );
    }

    fn handle_inbound_text(&self, conn_id: &str, text: &str) -> Option<String> {
        let Ok(val) = serde_json::from_str::<Value>(text) else {
            tracing::warn!(target: "gateway.browser", conn_id = %conn_id, "收到无法解析的扩展文本帧");
            return None;
        };
        if let Some(kind) = val.get("type").and_then(Value::as_str) {
            if kind == "ping" {
                return Some(json!({"type": "pong"}).to_string());
            }
            return None;
        }
        let req_id = val.get("id").and_then(Value::as_str)?;
        let sender = {
            let mut st = lock_relay(&self.inner.state);
            st.conns
                .get_mut(conn_id)
                .and_then(|conn| conn.pending.remove(req_id))
        };
        let tx = sender?;
        let outcome = match val.get("ok").and_then(Value::as_bool) {
            Some(true) => Ok(val.get("result").cloned().unwrap_or(Value::Null)),
            Some(false) => {
                let err_obj = val.get("error");
                let code = err_obj
                    .and_then(|e| e.get("code"))
                    .and_then(Value::as_str)
                    .unwrap_or("internal");
                let msg = err_obj
                    .and_then(|e| e.get("message"))
                    .and_then(Value::as_str)
                    .unwrap_or("浏览器扩展执行失败")
                    .to_string();
                Err(map_ext_error(code, msg))
            }
            None => Err(PluginError::internal("浏览器扩展响应缺少布尔字段 `ok`")),
        };
        let _ = tx.send(outcome);
        None
    }
}

async fn send_ws_auth_error_and_close(
    ws_tx: &mut futures_util::stream::SplitSink<WebSocket, Message>,
    code: u16,
    err_code: &str,
    message: &str,
) {
    let payload = json!({
        "type": "error",
        "code": err_code,
        "message": message,
    })
    .to_string();
    let _ = ws_tx.send(Message::Text(payload.into())).await;
    let _ = ws_tx
        .send(Message::Close(Some(CloseFrame {
            code,
            reason: message.to_string().into(),
        })))
        .await;
    let _ = ws_tx.close().await;
}

async fn wait_shutdown(rx: &mut tokio::sync::watch::Receiver<bool>) {
    let _ = rx.wait_for(|stop| *stop).await;
}

async fn send_ws_frame(
    ws_tx: &mut futures_util::stream::SplitSink<WebSocket, Message>,
    msg: Message,
) -> Result<(), ()> {
    tokio::time::timeout(WS_SEND_TIMEOUT, ws_tx.send(msg))
        .await
        .map_err(|_| ())?
        .map_err(|_| ())
}
