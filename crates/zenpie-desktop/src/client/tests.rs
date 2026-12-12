use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::Mutex;
use zenpie_api::{ADMIN_HEADER, paths};

use super::{AdminClient, ClientError};

#[derive(Debug, Clone)]
struct RecordedRequest {
    method: String,
    path: String,
    headers: BTreeMap<String, String>,
}

async fn read_http_request(sock: &mut tokio::net::TcpStream) -> Option<RecordedRequest> {
    let mut raw = Vec::new();
    let mut chunk = [0u8; 2048];
    let header_end = loop {
        let n = sock.read(&mut chunk).await.ok()?;
        if n == 0 {
            return None;
        }
        raw.extend_from_slice(&chunk[..n]);
        if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos;
        }
        if raw.len() > 64 * 1024 {
            return None;
        }
    };

    let head = String::from_utf8_lossy(&raw[..header_end]);
    let mut lines = head.split("\r\n");
    let first = lines.next()?;
    let mut parts = first.split_whitespace();
    let method = parts.next()?.to_string();
    let path = parts.next()?.to_string();
    let mut headers = BTreeMap::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }

    let content_len = headers
        .get("content-length")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(0);
    let body_start = header_end + 4;
    while raw.len().saturating_sub(body_start) < content_len {
        let n = sock.read(&mut chunk).await.ok()?;
        if n == 0 {
            break;
        }
        raw.extend_from_slice(&chunk[..n]);
    }

    Some(RecordedRequest {
        method,
        path,
        headers,
    })
}

async fn spawn_http_server<F>(
    handler: F,
) -> (
    SocketAddr,
    Arc<AtomicUsize>,
    Arc<Mutex<Vec<RecordedRequest>>>,
    tokio::task::JoinHandle<()>,
)
where
    F: Fn(&RecordedRequest) -> Vec<u8> + Send + Sync + 'static,
{
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind local test http server");
    let addr = listener.local_addr().expect("local addr");
    let hits = Arc::new(AtomicUsize::new(0));
    let recorded = Arc::new(Mutex::new(Vec::new()));
    let handler = Arc::new(handler);

    let hits_bg = Arc::clone(&hits);
    let recorded_bg = Arc::clone(&recorded);
    let task = tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            let hits_c = Arc::clone(&hits_bg);
            let recorded_c = Arc::clone(&recorded_bg);
            let handler_c = Arc::clone(&handler);
            tokio::spawn(async move {
                let Some(req) = read_http_request(&mut sock).await else {
                    return;
                };
                hits_c.fetch_add(1, Ordering::SeqCst);
                let resp = handler_c(&req);
                recorded_c.lock().await.push(req);
                let _ = sock.write_all(&resp).await;
                let _ = sock.shutdown().await;
            });
        }
    });

    (addr, hits, recorded, task)
}

fn http_response(status_line: &str, content_type: &str, body: &[u8]) -> Vec<u8> {
    let mut out = format!(
        "HTTP/1.1 {status_line}\r\ncontent-type: {content_type}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
        body.len()
    )
    .into_bytes();
    out.extend_from_slice(body);
    out
}

#[tokio::test]
async fn download_browser_extension_zip_sends_admin_header_and_returns_bytes() {
    let expected_key = "zp_adm_browser_zip_secret";
    let expected_zip = b"PK\x03\x04zenpie-browser-extension-payload".to_vec();
    let payload_for_srv = expected_zip.clone();

    let (addr, hits, recorded, server) = spawn_http_server(move |req| {
        if req.method == "GET"
            && req.path == paths::BROWSER_EXTENSION_ZIP
            && req.headers.get(ADMIN_HEADER).map(String::as_str) == Some(expected_key)
        {
            http_response("200 OK", "application/zip", &payload_for_srv)
        } else {
            let err = serde_json::to_vec(&json!({
                "code": "unauthorized",
                "message": "missing or invalid admin key",
            }))
            .expect("serialize error");
            http_response("401 Unauthorized", "application/json", &err)
        }
    })
    .await;

    let client =
        AdminClient::new(format!("http://{addr}"), expected_key).expect("construct AdminClient");
    let got = client
        .download_browser_extension_zip(paths::BROWSER_EXTENSION_ZIP)
        .await
        .expect("download extension zip");

    assert_eq!(got, expected_zip);
    assert_eq!(hits.load(Ordering::SeqCst), 1);
    let reqs = recorded.lock().await;
    assert_eq!(reqs.len(), 1);
    assert_eq!(reqs[0].method, "GET");
    assert_eq!(reqs[0].path, paths::BROWSER_EXTENSION_ZIP);
    assert_eq!(
        reqs[0].headers.get(ADMIN_HEADER).map(String::as_str),
        Some(expected_key)
    );

    server.abort();
}

#[tokio::test]
async fn download_browser_extension_zip_rejects_disallowed_paths_without_network_call() {
    let (addr, hits, _recorded, server) =
        spawn_http_server(|_| http_response("200 OK", "application/zip", b"PK\x03\x04nope")).await;

    let client =
        AdminClient::new(format!("http://{addr}"), "zp_adm_test").expect("construct AdminClient");

    for bad_path in [
        paths::ADMIN_KEYS,
        paths::STATUS,
        "/api/v1/browser/extension.zip?rotate_key=true",
        "/api/v1/browser/extension.zip?gateway_url=http://evil.invalid",
        "/api/v1/browser/extension.zip/../status",
        "https://evil.invalid/api/v1/browser/extension.zip",
        " /api/v1/browser/extension.zip",
        "",
    ] {
        let err = client
            .download_browser_extension_zip(bad_path)
            .await
            .expect_err("disallowed path must be rejected");
        assert!(
            matches!(err, ClientError::InvalidRequest(_)),
            "expected InvalidRequest for `{bad_path}`, got {err:?}"
        );
    }

    assert_eq!(
        hits.load(Ordering::SeqCst),
        0,
        "rejected paths must never trigger any HTTP request"
    );

    server.abort();
}

#[tokio::test]
async fn download_browser_extension_zip_maps_non_2xx_via_api_error_and_blocks_redirects() {
    let step = Arc::new(AtomicUsize::new(0));
    let step_bg = Arc::clone(&step);

    let (addr, hits, _recorded, server) = spawn_http_server(move |_req| {
        match step_bg.fetch_add(1, Ordering::SeqCst) {
            0 => {
                let body = serde_json::to_vec(&json!({
                    "code": "unauthorized",
                    "message": "管理密钥无效",
                }))
                .expect("json");
                http_response("401 Unauthorized", "application/json", &body)
            }
            1 => {
                let body = serde_json::to_vec(&json!({
                    "code": "device_unavailable",
                    "message": "浏览器中继未启用",
                }))
                .expect("json");
                http_response("503 Service Unavailable", "application/json", &body)
            }
            2 => b"HTTP/1.1 302 Found\r\nlocation: /api/v1/admin-keys\r\ncontent-length: 0\r\nconnection: close\r\n\r\n".to_vec(),
            _ => http_response("500 Internal Server Error", "text/plain", b"plain error body"),
        }
    })
    .await;

    let client =
        AdminClient::new(format!("http://{addr}"), "zp_adm_bad").expect("construct AdminClient");

    let e401 = client
        .download_browser_extension_zip(paths::BROWSER_EXTENSION_ZIP)
        .await
        .expect_err("401 should fail");
    assert!(
        matches!(
            e401,
            ClientError::Api {
                status: 401,
                ref code,
                ref message,
            } if code == "unauthorized" && message == "管理密钥无效"
        ),
        "unexpected 401 error: {e401:?}"
    );

    let e503 = client
        .download_browser_extension_zip(paths::BROWSER_EXTENSION_ZIP)
        .await
        .expect_err("503 should fail");
    assert!(
        matches!(
            e503,
            ClientError::Api {
                status: 503,
                ref code,
                ref message,
            } if code == "device_unavailable" && message == "浏览器中继未启用"
        ),
        "unexpected 503 error: {e503:?}"
    );

    let e302 = client
        .download_browser_extension_zip(paths::BROWSER_EXTENSION_ZIP)
        .await
        .expect_err("302 redirect must be rejected as non-2xx");
    assert!(
        matches!(
            e302,
            ClientError::Api {
                status: 302,
                ref code,
                ..
            } if code == "http_error"
        ),
        "unexpected 302 error: {e302:?}"
    );
    assert_eq!(
        hits.load(Ordering::SeqCst),
        3,
        "302 redirect must not trigger a second HTTP request"
    );

    let e500 = client
        .download_browser_extension_zip(paths::BROWSER_EXTENSION_ZIP)
        .await
        .expect_err("500 plain text should fail");
    assert!(
        matches!(
            e500,
            ClientError::Api {
                status: 500,
                ref code,
                ref message,
            } if code == "http_error" && message == "plain error body"
        ),
        "unexpected 500 error: {e500:?}"
    );

    server.abort();
}

#[tokio::test]
async fn download_browser_extension_zip_enforces_size_limit_and_non_empty() {
    let step = Arc::new(AtomicUsize::new(0));
    let step_bg = Arc::clone(&step);

    let (addr, _hits, _recorded, server) = spawn_http_server(move |_req| {
        match step_bg.fetch_add(1, Ordering::SeqCst) {
            // 超过上限的定长响应（Content-Length）
            0 => http_response("200 OK", "application/zip", &[b'Z'; 128]),
            // 无 Content-Length 的 chunked 响应且超过上限
            1 => {
                let mut out = b"HTTP/1.1 200 OK\r\ncontent-type: application/zip\r\ntransfer-encoding: chunked\r\nconnection: close\r\n\r\n".to_vec();
                let chunk_data = [b'P'; 40];
                out.extend_from_slice(format!("{:x}\r\n", chunk_data.len()).as_bytes());
                out.extend_from_slice(&chunk_data);
                out.extend_from_slice(b"\r\n");
                out.extend_from_slice(format!("{:x}\r\n", chunk_data.len()).as_bytes());
                out.extend_from_slice(&chunk_data);
                out.extend_from_slice(b"\r\n0\r\n\r\n");
                out
            }
            // 空响应体
            _ => http_response("200 OK", "application/zip", b""),
        }
    })
    .await;

    let client =
        AdminClient::new(format!("http://{addr}"), "zp_adm_test").expect("construct AdminClient");

    let too_large_cl = client
        .download_browser_extension_zip_with_limit(paths::BROWSER_EXTENSION_ZIP, 64)
        .await
        .expect_err("oversized Content-Length must fail");
    assert!(
        matches!(too_large_cl, ClientError::Decode(_)),
        "expected Decode for oversized Content-Length, got {too_large_cl:?}"
    );

    let too_large_chunked = client
        .download_browser_extension_zip_with_limit(paths::BROWSER_EXTENSION_ZIP, 64)
        .await
        .expect_err("oversized chunked stream must fail");
    assert!(
        matches!(too_large_chunked, ClientError::Decode(_)),
        "expected Decode for oversized chunked body, got {too_large_chunked:?}"
    );

    let empty = client
        .download_browser_extension_zip_with_limit(paths::BROWSER_EXTENSION_ZIP, 64)
        .await
        .expect_err("empty body must fail");
    assert!(
        matches!(empty, ClientError::Decode(_)),
        "expected Decode for empty body, got {empty:?}"
    );

    server.abort();
}
