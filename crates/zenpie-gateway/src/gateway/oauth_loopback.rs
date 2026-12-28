use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use axum::Router;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::oneshot;
use zenpie_api::{
    OAuthLoopbackPollResponse, OAuthLoopbackStartRequest, OAuthLoopbackStartResponse,
    OAuthLoopbackStatus, paths,
};
use zenpie_x::json::json;

use super::Shared;
use super::admin::{AdminError, AdminResult};
use crate::gateway::Json;

const CALLBACK_SUCCESS_HTML: &str = "<!doctype html><html lang=\"zh-CN\"><head><meta charset=\"utf-8\"><title>ZenPie 授权成功</title><style>body{font-family:-apple-system,BlinkMacSystemFont,'Segoe UI',sans-serif;display:flex;align-items:center;justify-content:center;min-height:100vh;margin:0;background:#0f172a;color:#f8fafc}.card{padding:28px 36px;border-radius:14px;background:#1e293b;box-shadow:0 12px 32px rgba(0,0,0,.35);text-align:center}h1{margin:0 0 8px;font-size:20px}p{margin:0;color:#94a3b8;font-size:14px}</style></head><body><div class=\"card\"><h1>登录成功，请返回 ZenPie</h1><p>授权回调已自动提交，现在可以关闭此浏览器标签页。</p></div></body></html>";
const CALLBACK_ERROR_HTML: &str = "<!doctype html><html lang=\"zh-CN\"><head><meta charset=\"utf-8\"><title>ZenPie 授权未完成</title><style>body{font-family:-apple-system,BlinkMacSystemFont,'Segoe UI',sans-serif;display:flex;align-items:center;justify-content:center;min-height:100vh;margin:0;background:#0f172a;color:#f8fafc}.card{padding:28px 36px;border-radius:14px;background:#1e293b;border:1px solid #ef4444;box-shadow:0 12px 32px rgba(0,0,0,.35);text-align:center}h1{margin:0 0 8px;font-size:20px;color:#fca5a5}p{margin:0;color:#cbd5e1;font-size:14px}</style></head><body><div class=\"card\"><h1>授权未完成，请返回 ZenPie</h1><p>服务端返回了授权拒绝或错误，详情已在 ZenPie 窗口中展示，可关闭此标签页。</p></div></body></html>";
const CALLBACK_TIMEOUT: Duration = Duration::from_secs(600);
const MAX_ACTIVE_SESSIONS: usize = 16;

struct OAuthLoopbackSession {
    status: OAuthLoopbackPollResponse,
    cancel: Option<oneshot::Sender<()>>,
}

#[derive(Default)]
pub(crate) struct OAuthLoopbackManager {
    sessions: Mutex<BTreeMap<String, OAuthLoopbackSession>>,
}

impl OAuthLoopbackManager {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, OAuthLoopbackSession>> {
        self.sessions.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) async fn start(
        self: &Arc<Self>,
        shared: &Arc<Shared>,
        req: OAuthLoopbackStartRequest,
    ) -> Result<OAuthLoopbackStartResponse, AdminError> {
        let port = req.port;
        let bind_addr = SocketAddr::from(([127, 0, 0, 1], port));
        let listener = TcpListener::bind(bind_addr).await.map_err(|e| {
            AdminError::new(
                StatusCode::BAD_REQUEST,
                "oauth_bind_failed",
                format!("无法监听本机回调端口 {port}：{e}"),
            )
        })?;
        let bound_port = listener
            .local_addr()
            .map_err(|e| {
                AdminError::new(StatusCode::INTERNAL_SERVER_ERROR, "io_error", e.to_string())
            })?
            .port();
        let listener_v6 = if req.use_localhost {
            TcpListener::bind(SocketAddr::from(([0, 0, 0, 0, 0, 0, 0, 1], bound_port)))
                .await
                .ok()
        } else {
            None
        };
        let host = if req.use_localhost {
            "localhost"
        } else {
            "127.0.0.1"
        };
        let path = if req.path.starts_with('/') {
            req.path
        } else {
            format!("/{}", req.path)
        };
        let paths = if req.paths.is_empty() {
            vec![path.clone()]
        } else {
            req.paths
                .into_iter()
                .map(|p| {
                    if p.starts_with('/') {
                        p
                    } else {
                        format!("/{p}")
                    }
                })
                .collect()
        };
        let origin = format!("http://{host}:{bound_port}");
        let redirect_uri = format!("{origin}{path}");
        let mut rand = [0u8; 12];
        let _ = zenpie_x::crypto::random_bytes(&mut rand);
        let session_id = format!("cb-{}-{}", bound_port, zenpie_x::crypto::hex_lower(&rand));
        let (cancel_tx, mut cancel_rx) = oneshot::channel::<()>();

        {
            let mut sessions = self.lock();
            if sessions.len() >= MAX_ACTIVE_SESSIONS {
                sessions.retain(|_, s| s.status.status == OAuthLoopbackStatus::Pending);
            }
            if sessions.len() >= MAX_ACTIVE_SESSIONS {
                return Err(AdminError::new(
                    StatusCode::TOO_MANY_REQUESTS,
                    "too_many_sessions",
                    "当前进行的 OAuth 回调监听过多，请先关闭旧窗口",
                ));
            }
            sessions.insert(
                session_id.clone(),
                OAuthLoopbackSession {
                    status: OAuthLoopbackPollResponse {
                        status: OAuthLoopbackStatus::Pending,
                        target: None,
                        error: None,
                    },
                    cancel: Some(cancel_tx),
                },
            );
        }

        let manager = Arc::clone(self);
        let shared = Arc::clone(shared);
        let sid = session_id.clone();
        let origin_for_task = origin.clone();
        let mut shutdown = shared.shutdown.subscribe();
        tokio::spawn(async move {
            let outcome = tokio::select! {
                _ = &mut cancel_rx => return,
                _ = async { let _ = shutdown.wait_for(|v| *v).await; } => return,
                _ = tokio::time::sleep(CALLBACK_TIMEOUT) => OAuthLoopbackPollResponse {
                    status: OAuthLoopbackStatus::Timeout,
                    target: None,
                    error: Some("等待浏览器授权回调超时".into()),
                },
                res = accept_callback(listener, listener_v6, &paths, &origin_for_task) => res,
            };
            {
                let mut sessions = manager.lock();
                if let Some(entry) = sessions.get_mut(&sid) {
                    entry.status = outcome.clone();
                    entry.cancel = None;
                }
            }
            shared.emit(
                "oauth.callback_received",
                json!({
                    "session_id": sid,
                    "status": outcome.status,
                    "error": outcome.error,
                }),
            );
        });

        Ok(OAuthLoopbackStartResponse {
            session_id,
            bound_port,
            origin,
            redirect_uri,
        })
    }

    pub(crate) fn poll(&self, session_id: &str) -> Result<OAuthLoopbackPollResponse, AdminError> {
        self.lock()
            .get(session_id)
            .map(|s| s.status.clone())
            .ok_or_else(|| {
                AdminError::new(StatusCode::NOT_FOUND, "not_found", "OAuth 回调会话不存在")
            })
    }

    pub(crate) fn cancel(&self, session_id: &str) {
        if let Some(mut entry) = self.lock().remove(session_id)
            && let Some(tx) = entry.cancel.take()
        {
            let _ = tx.send(());
        }
    }
}

fn target_has_query_param(target: &str, name: &str) -> bool {
    target.split_once('?').is_some_and(|(_, q)| {
        q.split('#').next().unwrap_or(q).split('&').any(|pair| {
            let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
            k.eq_ignore_ascii_case(name) && !v.trim().is_empty()
        })
    })
}

fn target_has_oauth_error(target: &str) -> bool {
    target_has_query_param(target, "error")
}

async fn write_http_response(
    stream: &mut tokio::net::TcpStream,
    status: &str,
    content_type: &str,
    body: &str,
) {
    let resp = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\nCache-Control: no-store\r\n\r\n{body}",
        body.len()
    );
    let _ = tokio::time::timeout(Duration::from_secs(5), async {
        let _ = stream.write_all(resp.as_bytes()).await;
        let _ = stream.shutdown().await;
    })
    .await;
}

async fn read_request_line(stream: &mut tokio::net::TcpStream) -> Option<String> {
    let mut buf = Vec::with_capacity(1024);
    let mut chunk = [0u8; 2048];
    let res = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let n = stream.read(&mut chunk).await.ok()?;
            if n == 0 {
                break;
            }
            let take = n.min(16 * 1024 - buf.len());
            buf.extend_from_slice(&chunk[..take]);
            if buf.windows(2).any(|w| w == b"\r\n")
                || buf.contains(&b'\n')
                || buf.len() >= 16 * 1024
            {
                break;
            }
        }
        Some(())
    })
    .await;
    if !matches!(res, Ok(Some(()))) || buf.is_empty() {
        return None;
    }
    String::from_utf8_lossy(&buf)
        .lines()
        .next()
        .map(str::to_string)
}

async fn accept_next(
    v4: &TcpListener,
    v6: Option<&TcpListener>,
) -> std::io::Result<tokio::net::TcpStream> {
    match v6 {
        Some(l6) => tokio::select! {
            r = v4.accept() => r.map(|(s, _)| s),
            r = l6.accept() => r.map(|(s, _)| s),
        },
        None => v4.accept().await.map(|(s, _)| s),
    }
}

async fn accept_callback(
    listener: TcpListener,
    listener_v6: Option<TcpListener>,
    allowed_paths: &[String],
    origin: &str,
) -> OAuthLoopbackPollResponse {
    loop {
        let Ok(mut stream) = accept_next(&listener, listener_v6.as_ref()).await else {
            return OAuthLoopbackPollResponse {
                status: OAuthLoopbackStatus::Error,
                target: None,
                error: Some("本机回调监听器异常关闭".into()),
            };
        };
        let Some(first_line) = read_request_line(&mut stream).await else {
            write_http_response(
                &mut stream,
                "400 Bad Request",
                "text/plain; charset=utf-8",
                "bad request",
            )
            .await;
            continue;
        };
        let mut parts = first_line.split_whitespace();
        let method = parts.next().unwrap_or_default();
        let target = parts.next().unwrap_or_default();
        if method != "GET" {
            write_http_response(
                &mut stream,
                "405 Method Not Allowed",
                "text/plain; charset=utf-8",
                "method not allowed",
            )
            .await;
            continue;
        }
        let req_path = target.split(['?', '#']).next().unwrap_or("/");
        if !allowed_paths.iter().any(|p| p == req_path) {
            write_http_response(
                &mut stream,
                "404 Not Found",
                "text/plain; charset=utf-8",
                "not found",
            )
            .await;
            continue;
        }
        let is_err = target_has_oauth_error(target);
        if !is_err && !target_has_query_param(target, "code") {
            write_http_response(
                &mut stream,
                "400 Bad Request",
                "text/plain; charset=utf-8",
                "missing oauth callback parameters",
            )
            .await;
            continue;
        }
        let html = if is_err {
            CALLBACK_ERROR_HTML
        } else {
            CALLBACK_SUCCESS_HTML
        };
        let status_line = if is_err { "400 Bad Request" } else { "200 OK" };
        write_http_response(&mut stream, status_line, "text/html; charset=utf-8", html).await;
        let full_url = if target.starts_with('/') {
            format!("{origin}{target}")
        } else {
            target.to_string()
        };
        return OAuthLoopbackPollResponse {
            status: OAuthLoopbackStatus::Received,
            target: Some(full_url),
            error: None,
        };
    }
}

pub(crate) fn admin_routes() -> Router<Arc<Shared>> {
    Router::new()
        .route(paths::OAUTH_LOOPBACK_START, post(start_route))
        .route(
            "/api/v1/oauth/loopback/{id}",
            get(poll_route).delete(cancel_route),
        )
}

async fn start_route(
    State(s): State<Arc<Shared>>,
    Json(req): Json<OAuthLoopbackStartRequest>,
) -> AdminResult<OAuthLoopbackStartResponse> {
    s.require_local_host()?;
    let resp = s.oauth_loopback.start(&s, req).await?;
    Ok(Json(resp))
}

async fn poll_route(
    State(s): State<Arc<Shared>>,
    Path(id): Path<String>,
) -> AdminResult<OAuthLoopbackPollResponse> {
    s.require_local_host()?;
    Ok(Json(s.oauth_loopback.poll(&id)?))
}

async fn cancel_route(
    State(s): State<Arc<Shared>>,
    Path(id): Path<String>,
) -> AdminResult<zenpie_x::json::Value> {
    s.require_local_host()?;
    s.oauth_loopback.cancel(&id);
    Ok(Json(json!({"ok": true})))
}
