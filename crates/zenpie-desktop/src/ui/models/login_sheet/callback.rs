use cpui::Waker;
use serde_json::Value;
use std::net::{SocketAddr, TcpListener};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::oneshot;

pub const CALLBACK_SUCCESS_HTML: &str = "<!doctype html><html lang=\"zh-CN\"><head><meta charset=\"utf-8\"><title>ZenPie 授权成功</title><style>body{font-family:-apple-system,BlinkMacSystemFont,'Segoe UI',sans-serif;display:flex;align-items:center;justify-content:center;min-height:100vh;margin:0;background:#0f172a;color:#f8fafc}.card{padding:28px 36px;border-radius:14px;background:#1e293b;box-shadow:0 12px 32px rgba(0,0,0,.35);text-align:center}h1{margin:0 0 8px;font-size:20px}p{margin:0;color:#94a3b8;font-size:14px}</style></head><body><div class=\"card\"><h1>登录成功，请返回 ZenPie</h1><p>授权回调已自动提交，现在可以关闭此浏览器标签页。</p></div></body></html>";
pub const CALLBACK_ERROR_HTML: &str = "<!doctype html><html lang=\"zh-CN\"><head><meta charset=\"utf-8\"><title>ZenPie 授权未完成</title><style>body{font-family:-apple-system,BlinkMacSystemFont,'Segoe UI',sans-serif;display:flex;align-items:center;justify-content:center;min-height:100vh;margin:0;background:#0f172a;color:#f8fafc}.card{padding:28px 36px;border-radius:14px;background:#1e293b;border:1px solid #ef4444;box-shadow:0 12px 32px rgba(0,0,0,.35);text-align:center}h1{margin:0 0 8px;font-size:20px;color:#fca5a5}p{margin:0;color:#cbd5e1;font-size:14px}</style></head><body><div class=\"card\"><h1>授权未完成，请返回 ZenPie</h1><p>服务端返回了授权拒绝或错误，详情已在 ZenPie 窗口中展示，可关闭此标签页。</p></div></body></html>";
pub const CALLBACK_TIMEOUT: Duration = Duration::from_secs(600);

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

fn target_has_oauth_error(target: &str) -> bool {
    target.split_once('?').is_some_and(|(_, q)| {
        q.split('#').next().unwrap_or(q).split('&').any(|pair| {
            let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
            k.eq_ignore_ascii_case("error") && !v.trim().is_empty()
        })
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
        .and_then(|r| r.split([':', '/', '?', '#']).next())
        .filter(|h| h.eq_ignore_ascii_case("localhost") || *h == "127.0.0.1")
        .unwrap_or("127.0.0.1");
    format!("http://{host}:{bound_port}")
}

#[derive(Debug)]
pub struct LocalCallbackListener {
    pub port: u16,
    pub redirect_uri: String,
    pub stop: Option<oneshot::Sender<()>>,
    pub rx: Receiver<String>,
}

impl LocalCallbackListener {
    pub fn start_with_waker(
        target: &LocalCallbackTarget,
        waker: Option<Waker>,
    ) -> Result<Self, String> {
        Self::start_with_timeout_and_waker(target, CALLBACK_TIMEOUT, waker)
    }

    pub fn start_with_timeout_and_waker(
        target: &LocalCallbackTarget,
        timeout: Duration,
        waker: Option<Waker>,
    ) -> Result<Self, String> {
        let listener = TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], target.port))).map_err(|e| {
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

        let (stop_tx, mut stop_rx) = oneshot::channel();
        let (tx, rx) = mpsc::channel();
        let expected_paths = if target.paths.is_empty() {
            vec![target.path.clone()]
        } else {
            target.paths.clone()
        };
        let origin = resolved_origin(target, bound_port);
        let redirect_uri = format!(
            "{origin}{}",
            if target.path.starts_with('/') {
                target.path.as_str()
            } else {
                "/callback"
            }
        );

        std::thread::Builder::new()
            .name("zenpie-oauth-cb".into())
            .spawn(move || {
                if let Ok(rt) = tokio::runtime::Builder::new_current_thread().enable_io().enable_time().build() {
                    rt.block_on(async move {
                        let Ok(async_listener) = tokio::net::TcpListener::from_std(listener) else { return };
                        let deadline = tokio::time::sleep(timeout);
                        tokio::pin!(deadline);
                        loop {
                            let accepted = tokio::select! {
                                _ = &mut stop_rx => break,
                                () = &mut deadline => break,
                                res = async_listener.accept() => res,
                            };
                            let Ok((mut stream, _)) = accepted else { break };
                            let mut buf = [0u8; 4096];
                            let Ok(Ok(n)) = tokio::time::timeout(Duration::from_secs(2), stream.read(&mut buf)).await else { continue };
                            if n == 0 {
                                continue;
                            }
                            let req = String::from_utf8_lossy(&buf[..n]);
                            let req_target = req.lines().next().and_then(|l| l.split_whitespace().nth(1)).unwrap_or_default();
                            let req_path = req_target.split('?').next().unwrap_or("");
                            if !expected_paths.iter().any(|p| p == req_path) {
                                let _ = tokio::time::timeout(
                                    Duration::from_secs(2),
                                    stream.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"),
                                )
                                .await;
                                continue;
                            }
                            let is_err = target_has_oauth_error(req_target);
                            let body = if is_err { CALLBACK_ERROR_HTML } else { CALLBACK_SUCCESS_HTML }.as_bytes();
                            let status = if is_err { "400 Bad Request" } else { "200 OK" };
                            let hdr = format!("HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                            let _ = tokio::time::timeout(Duration::from_secs(2), async {
                                let _ = stream.write_all(hdr.as_bytes()).await;
                                let _ = stream.write_all(body).await;
                                let _ = stream.flush().await;
                            })
                            .await;
                            let _ = tx.send(format!("{origin}{req_target}"));
                            break;
                        }
                    });
                }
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

    pub fn try_recv(&self) -> Result<String, TryRecvError> {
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
