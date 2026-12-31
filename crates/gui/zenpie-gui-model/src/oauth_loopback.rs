use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::mpsc::{Receiver, Sender, TryRecvError};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::oneshot;
use zenpie_x::json::Value;

use crate::i18n::{HostKey, Locale, current_locale, host_f, host_t, host_text};

pub const CALLBACK_TIMEOUT: Duration = Duration::from_secs(600);
const MAX_ACTIVE_SESSIONS: usize = 16;

pub fn callback_html(locale: Locale, is_err: bool) -> String {
    let lang = locale.code();
    if is_err {
        let title = host_text(locale, HostKey::OauthErrorTitle);
        let heading = host_text(locale, HostKey::OauthErrorHeading);
        let body = host_text(locale, HostKey::OauthErrorBody);
        format!(
            "<!doctype html><html lang=\"{lang}\"><head><meta charset=\"utf-8\"><title>{title}</title><style>body{{font-family:-apple-system,BlinkMacSystemFont,'Segoe UI',sans-serif;display:flex;align-items:center;justify-content:center;min-height:100vh;margin:0;background:#0f172a;color:#f8fafc}}.card{{padding:28px 36px;border-radius:14px;background:#1e293b;border:1px solid #ef4444;box-shadow:0 12px 32px rgba(0,0,0,.35);text-align:center}}h1{{margin:0 0 8px;font-size:20px;color:#fca5a5}}p{{margin:0;color:#cbd5e1;font-size:14px}}</style></head><body><div class=\"card\"><h1>{heading}</h1><p>{body}</p></div></body></html>"
        )
    } else {
        let title = host_text(locale, HostKey::OauthSuccessTitle);
        let heading = host_text(locale, HostKey::OauthSuccessHeading);
        let body = host_text(locale, HostKey::OauthSuccessBody);
        format!(
            "<!doctype html><html lang=\"{lang}\"><head><meta charset=\"utf-8\"><title>{title}</title><style>body{{font-family:-apple-system,BlinkMacSystemFont,'Segoe UI',sans-serif;display:flex;align-items:center;justify-content:center;min-height:100vh;margin:0;background:#0f172a;color:#f8fafc}}.card{{padding:28px 36px;border-radius:14px;background:#1e293b;box-shadow:0 12px 32px rgba(0,0,0,.35);text-align:center}}h1{{margin:0 0 8px;font-size:20px}}p{{margin:0;color:#94a3b8;font-size:14px}}</style></head><body><div class=\"card\"><h1>{heading}</h1><p>{body}</p></div></body></html>"
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct OAuthLoopbackStartRequest {
    pub port: u16,
    pub use_localhost: bool,
    pub path: String,
    pub paths: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct OAuthLoopbackStartResponse {
    pub session_id: String,
    pub bound_port: u16,
    pub origin: String,
    pub redirect_uri: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalCallbackTarget {
    pub port: u16,
    pub path: String,
    pub paths: Vec<String>,
    pub origin: String,
}

impl LocalCallbackTarget {
    pub fn for_loopback(use_localhost: bool, port: u16, path: &str) -> Self {
        let host = if use_localhost {
            "localhost"
        } else {
            "127.0.0.1"
        };
        let path = if path.starts_with('/') {
            path.to_string()
        } else {
            format!("/{path}")
        };
        let origin = if port == 0 {
            format!("http://{host}")
        } else {
            format!("http://{host}:{port}")
        };
        Self {
            port,
            paths: vec![path.clone()],
            path,
            origin,
        }
    }
}

pub fn parse_localhost_redirect_uri(raw: &str) -> Option<LocalCallbackTarget> {
    let rest = raw.trim().strip_prefix("http://")?;
    let (authority, path) = match rest.find(['/', '?', '#']) {
        Some(i) => {
            let p = rest[i..].split(['?', '#']).next().unwrap_or("/");
            (&rest[..i], if p.is_empty() { "/" } else { p })
        }
        None => (rest, "/"),
    };
    let (host, port_s) = authority.rsplit_once(':')?;
    if !host.eq_ignore_ascii_case("localhost") && host != "127.0.0.1" {
        return None;
    }
    let port = port_s.parse::<u16>().ok().filter(|&p| p != 0)?;
    Some(LocalCallbackTarget {
        port,
        path: path.into(),
        paths: vec![path.into()],
        origin: format!("http://{host}:{port}"),
    })
}

pub fn extract_localhost_callback_target(
    val: &Value,
    verification_uri: Option<&str>,
) -> Option<LocalCallbackTarget> {
    let mut target = val
        .get("redirect_uri")
        .and_then(Value::as_str)
        .and_then(parse_localhost_redirect_uri)
        .or_else(|| {
            let query = verification_uri?.split_once('?')?.1.split('#').next()?;
            query.split('&').find_map(|pair| {
                let (k, v) = pair.split_once('=')?;
                k.eq_ignore_ascii_case("redirect_uri")
                    .then(|| parse_localhost_redirect_uri(&crate::federation::percent_decode(v)))
                    .flatten()
            })
        })?;
    if let Some(arr) = val.get("callback_paths").and_then(Value::as_array) {
        let extra: Vec<String> = arr
            .iter()
            .filter_map(Value::as_str)
            .map(str::trim)
            .filter(|s| s.starts_with('/'))
            .map(str::to_string)
            .collect();
        if !extra.is_empty() {
            target.paths = extra;
        }
    }
    Some(target)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OAuthLoopbackEvent {
    Started(OAuthLoopbackStartResponse),
    Received { target: String },
    Timeout,
    Error(String),
}

pub struct OAuthLoopbackHandle {
    pub session_id: Option<String>,
    rx: Receiver<OAuthLoopbackEvent>,
    disconnected: bool,
}

impl OAuthLoopbackHandle {
    pub fn from_rx(rx: Receiver<OAuthLoopbackEvent>) -> Self {
        Self {
            session_id: None,
            rx,
            disconnected: false,
        }
    }

    pub fn poll(&mut self) -> Option<OAuthLoopbackEvent> {
        if self.disconnected {
            return None;
        }
        match self.rx.try_recv() {
            Ok(ev) => {
                if let OAuthLoopbackEvent::Started(ref s) = ev {
                    self.session_id = Some(s.session_id.clone());
                }
                Some(ev)
            }
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => {
                self.disconnected = true;
                Some(OAuthLoopbackEvent::Error(
                    host_t(HostKey::OauthListenerDisconnected).into(),
                ))
            }
        }
    }
}

#[derive(Default)]
pub(crate) struct OAuthLoopbackManager {
    sessions: Mutex<BTreeMap<String, oneshot::Sender<()>>>,
}

impl OAuthLoopbackManager {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, oneshot::Sender<()>>> {
        self.sessions.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn spawn_start(
        self: &Arc<Self>,
        req: OAuthLoopbackStartRequest,
        reply: Sender<OAuthLoopbackEvent>,
        on_event: Arc<dyn Fn() + Send + Sync>,
    ) {
        let manager = Arc::clone(self);
        tokio::spawn(async move {
            let started = manager
                .start_inner(req, reply.clone(), Arc::clone(&on_event))
                .await;
            if let Err(err) = started {
                let _ = reply.send(OAuthLoopbackEvent::Error(err));
                on_event();
            }
        });
    }

    async fn start_inner(
        self: &Arc<Self>,
        req: OAuthLoopbackStartRequest,
        reply: Sender<OAuthLoopbackEvent>,
        on_event: Arc<dyn Fn() + Send + Sync>,
    ) -> Result<(), String> {
        let port = req.port;
        let bind_addr = SocketAddr::from(([127, 0, 0, 1], port));
        let listener = TcpListener::bind(bind_addr).await.map_err(|e| {
            let port_s = port.to_string();
            let detail = e.to_string();
            host_f(
                HostKey::OauthBindPortFailed,
                &[("port", &port_s), ("detail", &detail)],
            )
        })?;
        let bound_port = listener.local_addr().map_err(|e| e.to_string())?.port();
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
                return Err(host_t(HostKey::OauthTooManyListeners).into());
            }
            sessions.insert(session_id.clone(), cancel_tx);
        }

        let start_resp = OAuthLoopbackStartResponse {
            session_id: session_id.clone(),
            bound_port,
            origin: origin.clone(),
            redirect_uri,
        };
        if reply.send(OAuthLoopbackEvent::Started(start_resp)).is_err() {
            self.cancel(&session_id);
            return Ok(());
        }
        on_event();

        let outcome = tokio::select! {
            _ = &mut cancel_rx => {
                self.lock().remove(&session_id);
                return Ok(());
            }
            _ = tokio::time::sleep(CALLBACK_TIMEOUT) => OAuthLoopbackEvent::Timeout,
            ev = accept_callback(listener, listener_v6, &paths, &origin) => ev,
        };
        self.lock().remove(&session_id);
        let _ = reply.send(outcome);
        on_event();
        Ok(())
    }

    pub(crate) fn cancel(&self, session_id: &str) {
        let tx = self.lock().remove(session_id);
        if let Some(tx) = tx {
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
) -> OAuthLoopbackEvent {
    loop {
        let Ok(mut stream) = accept_next(&listener, listener_v6.as_ref()).await else {
            return OAuthLoopbackEvent::Error(host_t(HostKey::OauthListenerClosed).into());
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
        let html = callback_html(current_locale(), is_err);
        let status_line = if is_err { "400 Bad Request" } else { "200 OK" };
        write_http_response(&mut stream, status_line, "text/html; charset=utf-8", &html).await;
        let full_url = if target.starts_with('/') {
            format!("{origin}{target}")
        } else {
            target.to_string()
        };
        return OAuthLoopbackEvent::Received { target: full_url };
    }
}
