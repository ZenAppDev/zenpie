//! Localhost HTTP loopback callback listener for PKCE browser OAuth flows
//! (shared by model provider OAuth and remote MCP OAuth 2.1).

use std::net::{SocketAddr, TcpListener};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::Duration;

use cpui::Waker;
use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::oneshot;

const CALLBACK_SUCCESS_HTML: &str = concat!(
    "<!doctype html><html lang=\"zh-CN\"><head><meta charset=\"utf-8\">",
    "<title>ZenPie 授权成功</title>",
    "<style>body{font-family:-apple-system,BlinkMacSystemFont,'Segoe UI',sans-serif;",
    "display:flex;align-items:center;justify-content:center;min-height:100vh;margin:0;",
    "background:#0f172a;color:#f8fafc}.card{padding:28px 36px;border-radius:14px;",
    "background:#1e293b;box-shadow:0 12px 32px rgba(0,0,0,.35);text-align:center}",
    "h1{margin:0 0 8px;font-size:20px}p{margin:0;color:#94a3b8;font-size:14px}</style></head>",
    "<body><div class=\"card\"><h1>登录成功，请返回 ZenPie</h1>",
    "<p>授权回调已自动提交，现在可以关闭此浏览器标签页。</p></div></body></html>"
);

const CALLBACK_ERROR_HTML: &str = concat!(
    "<!doctype html><html lang=\"zh-CN\"><head><meta charset=\"utf-8\">",
    "<title>ZenPie 授权未完成</title>",
    "<style>body{font-family:-apple-system,BlinkMacSystemFont,'Segoe UI',sans-serif;",
    "display:flex;align-items:center;justify-content:center;min-height:100vh;margin:0;",
    "background:#0f172a;color:#f8fafc}.card{padding:28px 36px;border-radius:14px;",
    "background:#1e293b;border:1px solid #ef4444;box-shadow:0 12px 32px rgba(0,0,0,.35);text-align:center}",
    "h1{margin:0 0 8px;font-size:20px;color:#fca5a5}p{margin:0;color:#cbd5e1;font-size:14px}</style></head>",
    "<body><div class=\"card\"><h1>授权未完成，请返回 ZenPie</h1>",
    "<p>服务端返回了授权拒绝或错误，详情已在 ZenPie 窗口中展示，可关闭此标签页。</p></div></body></html>"
);

const CALLBACK_TIMEOUT: Duration = Duration::from_secs(600);

#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::ui) struct LocalCallbackTarget {
    pub(in crate::ui) port: u16,
    pub(in crate::ui) path: String,
    pub(in crate::ui) paths: Vec<String>,
    pub(in crate::ui) origin: String,
}

impl LocalCallbackTarget {
    /// Builds a loopback callback target for MCP OAuth 2.1 (`port == 0` binds an ephemeral free port).
    pub(in crate::ui) fn for_loopback(use_localhost: bool, port: u16, path: &str) -> Self {
        let host = if use_localhost {
            "localhost"
        } else {
            "127.0.0.1"
        };
        let norm_path = if path.starts_with('/') {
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
            path: norm_path.clone(),
            paths: vec![norm_path],
            origin,
        }
    }
}

fn percent_decode_query_value(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < bytes.len() => {
                let hex = |b: u8| -> Option<u8> {
                    match b {
                        b'0'..=b'9' => Some(b - b'0'),
                        b'a'..=b'f' => Some(b - b'a' + 10),
                        b'A'..=b'F' => Some(b - b'A' + 10),
                        _ => None,
                    }
                };
                if let (Some(hi), Some(lo)) = (hex(bytes[i + 1]), hex(bytes[i + 2])) {
                    out.push((hi << 4) | lo);
                    i += 3;
                } else {
                    out.push(b'%');
                    i += 1;
                }
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn parse_localhost_redirect_uri(raw: &str) -> Option<LocalCallbackTarget> {
    let trimmed = raw.trim();
    let rest = trimmed.strip_prefix("http://")?;
    let (authority, path_part) = match rest.find(['/', '?', '#']) {
        Some(idx) => {
            let p = rest[idx..].split(['?', '#']).next().unwrap_or("/");
            (&rest[..idx], if p.is_empty() { "/" } else { p })
        }
        None => (rest, "/"),
    };
    let (host, port_str) = authority.rsplit_once(':')?;
    let host_low = host.to_ascii_lowercase();
    if host_low != "localhost" && host_low != "127.0.0.1" {
        return None;
    }
    let port = port_str.parse::<u16>().ok()?;
    if port == 0 {
        return None;
    }
    Some(LocalCallbackTarget {
        port,
        path: path_part.to_string(),
        paths: vec![path_part.to_string()],
        origin: format!("http://{host}:{port}"),
    })
}

pub(super) fn extract_localhost_callback_target(
    val: &Value,
    verification_uri: Option<&str>,
) -> Option<LocalCallbackTarget> {
    let mut target = if let Some(explicit) = val.get("redirect_uri").and_then(Value::as_str)
        && let Some(t) = parse_localhost_redirect_uri(explicit)
    {
        Some(t)
    } else if let Some(uri) = verification_uri
        && let Some((_, query)) = uri.split_once('?')
    {
        let query = query.split('#').next().unwrap_or(query);
        query.split('&').find_map(|pair| {
            let (k, v) = pair.split_once('=')?;
            if !k.eq_ignore_ascii_case("redirect_uri") {
                return None;
            }
            let decoded = percent_decode_query_value(v);
            parse_localhost_redirect_uri(&decoded)
        })
    } else {
        None
    }?;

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

fn target_has_oauth_error(request_target: &str) -> bool {
    let Some((_, query)) = request_target.split_once('?') else {
        return false;
    };
    let query = query.split('#').next().unwrap_or(query);
    query.split('&').any(|pair| {
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        k.eq_ignore_ascii_case("error") && !v.trim().is_empty()
    })
}

fn resolved_origin(target: &LocalCallbackTarget, bound_port: u16) -> String {
    if target.port != 0 {
        return target.origin.clone();
    }
    let host = target
        .origin
        .trim()
        .strip_prefix("http://")
        .map(|rest| {
            rest.split([':', '/', '?', '#'])
                .next()
                .unwrap_or("127.0.0.1")
        })
        .filter(|h| h.eq_ignore_ascii_case("localhost") || *h == "127.0.0.1")
        .unwrap_or("127.0.0.1");
    format!("http://{host}:{bound_port}")
}

#[derive(Debug)]
pub(in crate::ui) struct LocalCallbackListener {
    pub(in crate::ui) port: u16,
    pub(in crate::ui) redirect_uri: String,
    stop: Option<oneshot::Sender<()>>,
    pub(super) rx: Receiver<String>,
}

impl LocalCallbackListener {
    #[cfg(test)]
    pub(in crate::ui) fn start(target: &LocalCallbackTarget) -> Result<Self, String> {
        Self::start_with_timeout_and_waker(target, CALLBACK_TIMEOUT, None)
    }

    pub(in crate::ui) fn start_with_waker(
        target: &LocalCallbackTarget,
        waker: Option<Waker>,
    ) -> Result<Self, String> {
        Self::start_with_timeout_and_waker(target, CALLBACK_TIMEOUT, waker)
    }

    #[cfg(test)]
    pub(in crate::ui) fn start_with_timeout(
        target: &LocalCallbackTarget,
        timeout: Duration,
    ) -> Result<Self, String> {
        Self::start_with_timeout_and_waker(target, timeout, None)
    }

    fn start_with_timeout_and_waker(
        target: &LocalCallbackTarget,
        timeout: Duration,
        waker: Option<Waker>,
    ) -> Result<Self, String> {
        let bind_addr = SocketAddr::from(([127, 0, 0, 1], target.port));
        let listener = TcpListener::bind(bind_addr).map_err(|e| {
            if target.port != 0 {
                format!(
                    "无法绑定本机回调端口 {}（可能已被占用或被系统保留端口区间排除）：{e}。请更换固定端口，或留空自动分配临时端口。",
                    target.port
                )
            } else {
                format!("无法启动本机回调端口监听：{e}")
            }
        })?;
        let bound_port = listener
            .local_addr()
            .map(|a| a.port())
            .unwrap_or(target.port);
        listener
            .set_nonblocking(true)
            .map_err(|e| format!("配置回调监听失败：{e}"))?;

        let (stop_tx, mut stop_rx) = oneshot::channel::<()>();
        let (tx, rx) = mpsc::channel();
        let expected_paths = if target.paths.is_empty() {
            vec![target.path.clone()]
        } else {
            target.paths.clone()
        };
        let origin = resolved_origin(target, bound_port);
        let primary_path = if target.path.starts_with('/') {
            target.path.as_str()
        } else {
            "/callback"
        };
        let redirect_uri = format!("{origin}{primary_path}");

        std::thread::Builder::new()
            .name("zenpie-oauth-cb".into())
            .spawn(move || {
                let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                    .enable_io()
                    .enable_time()
                    .build()
                else {
                    drop(tx);
                    if let Some(w) = waker.as_ref() {
                        w.wake();
                    }
                    return;
                };
                rt.block_on(async move {
                    let Ok(async_listener) = tokio::net::TcpListener::from_std(listener) else {
                        return;
                    };
                    let deadline = tokio::time::sleep(timeout);
                    tokio::pin!(deadline);
                    loop {
                        let accepted = tokio::select! {
                            _ = &mut stop_rx => break,
                            () = &mut deadline => break,
                            res = async_listener.accept() => res,
                        };
                        let Ok((mut stream, _)) = accepted else {
                            break;
                        };
                        let mut buf = [0u8; 4096];
                        let n = match tokio::time::timeout(
                            Duration::from_secs(2),
                            stream.read(&mut buf),
                        )
                        .await
                        {
                            Ok(Ok(n)) if n > 0 => n,
                            _ => continue,
                        };
                        let req_text = String::from_utf8_lossy(&buf[..n]);
                        let request_target = req_text
                            .lines()
                            .next()
                            .and_then(|line| line.split_whitespace().nth(1))
                            .unwrap_or_default();
                        let req_path = request_target.split('?').next().unwrap_or("");
                        if !expected_paths.iter().any(|p| p == req_path) {
                            let _ = tokio::time::timeout(
                                Duration::from_secs(2),
                                stream.write_all(
                                    b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                                ),
                            )
                            .await;
                            continue;
                        }
                        let is_err = target_has_oauth_error(request_target);
                        let body = if is_err {
                            CALLBACK_ERROR_HTML.as_bytes()
                        } else {
                            CALLBACK_SUCCESS_HTML.as_bytes()
                        };
                        let status_line = if is_err {
                            "HTTP/1.1 400 Bad Request"
                        } else {
                            "HTTP/1.1 200 OK"
                        };
                        let header = format!(
                            "{status_line}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            body.len()
                        );
                        let _ = tokio::time::timeout(Duration::from_secs(2), async {
                            let _ = stream.write_all(header.as_bytes()).await;
                            let _ = stream.write_all(body).await;
                            let _ = stream.flush().await;
                        })
                        .await;
                        let full_url = format!("{origin}{request_target}");
                        let _ = tx.send(full_url);
                        break;
                    }
                });
                if let Some(w) = waker.as_ref() {
                    w.wake();
                }
            })
            .map_err(|e| e.to_string())?;

        Ok(Self {
            port: bound_port,
            redirect_uri,
            stop: Some(stop_tx),
            rx,
        })
    }

    pub(in crate::ui) fn try_recv(&self) -> Result<String, TryRecvError> {
        self.rx.try_recv()
    }
}

impl Drop for LocalCallbackListener {
    fn drop(&mut self) {
        if let Some(tx) = self.stop.take() {
            let _ = tx.send(());
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::TcpStream;

    use super::*;

    #[test]
    fn ephemeral_port_binds_and_captures_success_and_error_callbacks() {
        let target = LocalCallbackTarget::for_loopback(false, 0, "/callback");
        let listener = LocalCallbackListener::start_with_timeout(&target, Duration::from_secs(5))
            .expect("start ephemeral");
        assert!(listener.port > 0);
        assert_eq!(
            listener.redirect_uri,
            format!("http://127.0.0.1:{}/callback", listener.port)
        );

        let mut stream = TcpStream::connect(("127.0.0.1", listener.port)).expect("connect");
        stream
            .write_all(b"GET /callback?code=abc123&state=st_42 HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n")
            .expect("write");
        let mut resp = String::new();
        let _ = stream.read_to_string(&mut resp);
        assert!(resp.starts_with("HTTP/1.1 200 OK"), "{resp}");
        assert!(resp.contains("登录成功"), "{resp}");
        let captured = listener
            .rx
            .recv_timeout(Duration::from_secs(2))
            .expect("captured url");
        assert_eq!(
            captured,
            format!(
                "http://127.0.0.1:{}/callback?code=abc123&state=st_42",
                listener.port
            )
        );

        let err_target = LocalCallbackTarget::for_loopback(true, 0, "/callback");
        let err_listener =
            LocalCallbackListener::start_with_timeout(&err_target, Duration::from_secs(5))
                .expect("start localhost ephemeral");
        assert_eq!(
            err_listener.redirect_uri,
            format!("http://localhost:{}/callback", err_listener.port)
        );
        let mut stream2 =
            TcpStream::connect(("127.0.0.1", err_listener.port)).expect("connect err");
        stream2
            .write_all(
                b"GET /callback?error=access_denied&state=st_99 HTTP/1.1\r\nHost: localhost\r\n\r\n",
            )
            .expect("write err");
        let mut resp2 = String::new();
        let _ = stream2.read_to_string(&mut resp2);
        assert!(resp2.starts_with("HTTP/1.1 400 Bad Request"), "{resp2}");
        assert!(resp2.contains("授权未完成"), "{resp2}");
        let captured_err = err_listener
            .rx
            .recv_timeout(Duration::from_secs(2))
            .expect("captured err url");
        assert!(captured_err.starts_with(&format!(
            "http://localhost:{}/callback?error=access_denied",
            err_listener.port
        )));
    }
}
