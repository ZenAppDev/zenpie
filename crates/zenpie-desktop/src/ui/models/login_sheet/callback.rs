//! Localhost HTTP loopback callback listener for PKCE browser OAuth flows.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, Instant};

use serde_json::Value;

const CALLBACK_SUCCESS_HTML: &str = concat!(
    "<!doctype html><html lang=\"zh-CN\"><head><meta charset=\"utf-8\">",
    "<title>ZenPie 登录成功</title>",
    "<style>body{font-family:-apple-system,BlinkMacSystemFont,'Segoe UI',sans-serif;",
    "display:flex;align-items:center;justify-content:center;min-height:100vh;margin:0;",
    "background:#0f172a;color:#f8fafc}.card{padding:28px 36px;border-radius:14px;",
    "background:#1e293b;box-shadow:0 12px 32px rgba(0,0,0,.35);text-align:center}",
    "h1{margin:0 0 8px;font-size:20px}p{margin:0;color:#94a3b8;font-size:14px}</style></head>",
    "<body><div class=\"card\"><h1>登录成功，请返回 ZenPie</h1>",
    "<p>授权回调已自动提交，现在可以关闭此浏览器标签页。</p></div></body></html>"
);

const CALLBACK_TIMEOUT: Duration = Duration::from_secs(600);

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct LocalCallbackTarget {
    pub(super) port: u16,
    pub(super) path: String,
    pub(super) paths: Vec<String>,
    pub(super) origin: String,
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

#[derive(Debug)]
pub(super) struct LocalCallbackListener {
    pub(super) port: u16,
    stop: Arc<AtomicBool>,
    pub(super) rx: Receiver<String>,
}

impl LocalCallbackListener {
    pub(super) fn start(target: &LocalCallbackTarget) -> Result<Self, String> {
        Self::start_with_timeout(target, CALLBACK_TIMEOUT)
    }

    pub(super) fn start_with_timeout(
        target: &LocalCallbackTarget,
        timeout: Duration,
    ) -> Result<Self, String> {
        let bind_addr = SocketAddr::from(([127, 0, 0, 1], target.port));
        let listener = TcpListener::bind(bind_addr).map_err(|e| e.to_string())?;
        let bound_port = listener
            .local_addr()
            .map(|a| a.port())
            .unwrap_or(target.port);
        listener
            .set_nonblocking(true)
            .map_err(|e| format!("配置回调监听失败：{e}"))?;

        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop);
        let (tx, rx) = mpsc::channel();
        let expected_paths = if target.paths.is_empty() {
            vec![target.path.clone()]
        } else {
            target.paths.clone()
        };
        let origin = if target.port == 0 {
            format!("http://127.0.0.1:{bound_port}")
        } else {
            target.origin.clone()
        };

        std::thread::Builder::new()
            .name("zenpie-oauth-cb".into())
            .spawn(move || {
                let started = Instant::now();
                while !stop_bg.load(Ordering::Relaxed) && started.elapsed() < timeout {
                    match listener.accept() {
                        Ok((mut stream, _)) => {
                            let _ = stream.set_nonblocking(false);
                            let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                            let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
                            let mut buf = [0u8; 4096];
                            let n = stream.read(&mut buf).unwrap_or(0);
                            if n == 0 {
                                continue;
                            }
                            let req_text = String::from_utf8_lossy(&buf[..n]);
                            let request_target = req_text
                                .lines()
                                .next()
                                .and_then(|line| line.split_whitespace().nth(1))
                                .unwrap_or_default();
                            let req_path = request_target.split('?').next().unwrap_or("");
                            if !expected_paths.iter().any(|p| p == req_path) {
                                let _ = stream.write_all(
                                    b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                                );
                                continue;
                            }
                            let body = CALLBACK_SUCCESS_HTML.as_bytes();
                            let header = format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                body.len()
                            );
                            let _ = stream.write_all(header.as_bytes());
                            let _ = stream.write_all(body);
                            let _ = stream.flush();
                            let full_url = format!("{origin}{request_target}");
                            let _ = tx.send(full_url);
                            break;
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                            std::thread::sleep(Duration::from_millis(50));
                        }
                        Err(_) => break,
                    }
                }
            })
            .map_err(|e| e.to_string())?;

        Ok(Self {
            port: bound_port,
            stop,
            rx,
        })
    }

    pub(super) fn try_recv(&self) -> Result<String, TryRecvError> {
        self.rx.try_recv()
    }
}

impl Drop for LocalCallbackListener {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}
