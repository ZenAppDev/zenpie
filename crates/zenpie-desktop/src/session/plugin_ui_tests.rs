use std::collections::BTreeMap;

use serde_json::json;

use super::Update;
use super::plugin_ui::{
    maybe_download_plugin_action_zip, resolve_browser_extension_download_dir,
    spawn_invoke_plugin_action_with_home,
};

async fn read_mock_http_request(
    sock: &mut tokio::net::TcpStream,
) -> Option<(String, String, BTreeMap<String, String>)> {
    use tokio::io::AsyncReadExt;

    let mut raw = Vec::new();
    let mut buf = [0u8; 2048];
    let header_end = loop {
        let n = sock.read(&mut buf).await.ok()?;
        if n == 0 {
            return None;
        }
        raw.extend_from_slice(&buf[..n]);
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
        let n = sock.read(&mut buf).await.ok()?;
        if n == 0 {
            break;
        }
        raw.extend_from_slice(&buf[..n]);
    }
    Some((method, path, headers))
}

fn build_mock_http_response(status_line: &str, content_type: &str, body: &[u8]) -> Vec<u8> {
    let mut out = format!(
        "HTTP/1.1 {status_line}\r\ncontent-type: {content_type}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
        body.len()
    )
    .into_bytes();
    out.extend_from_slice(body);
    out
}

async fn spawn_plugin_zip_test_server<F>(
    handler: F,
) -> (
    std::net::SocketAddr,
    std::sync::Arc<std::sync::atomic::AtomicUsize>,
    tokio::task::JoinHandle<()>,
)
where
    F: Fn(&str, &str, &BTreeMap<String, String>) -> Vec<u8> + Send + Sync + 'static,
{
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::io::AsyncWriteExt;

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind test server");
    let addr = listener.local_addr().expect("local addr");
    let hits = Arc::new(AtomicUsize::new(0));
    let handler = Arc::new(handler);
    let hits_bg = Arc::clone(&hits);

    let task = tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            let hits_c = Arc::clone(&hits_bg);
            let handler_c = Arc::clone(&handler);
            tokio::spawn(async move {
                let Some((method, path, headers)) = read_mock_http_request(&mut sock).await else {
                    return;
                };
                hits_c.fetch_add(1, Ordering::SeqCst);
                let resp = handler_c(&method, &path, &headers);
                let _ = sock.write_all(&resp).await;
                let _ = sock.shutdown().await;
            });
        }
    });

    (addr, hits, task)
}

#[tokio::test]
async fn plugin_action_zip_download_saves_to_home_downloads_and_falls_back_to_data_dir() {
    use std::sync::atomic::Ordering;

    let admin_key = "zp_adm_zip_save_key";
    let zip_bytes = b"PK\x03\x04zenpie-extension-zip-contents".to_vec();
    let zip_for_srv = zip_bytes.clone();

    let (addr, hits, server) = spawn_plugin_zip_test_server(move |method, path, headers| {
        if method == "GET"
            && path == zenpie_api::paths::BROWSER_EXTENSION_ZIP
            && headers.get(zenpie_api::ADMIN_HEADER).map(String::as_str) == Some(admin_key)
        {
            build_mock_http_response("200 OK", "application/zip", &zip_for_srv)
        } else {
            let err = serde_json::to_vec(&json!({
                "code": "unauthorized",
                "message": "bad admin key",
            }))
            .expect("json");
            build_mock_http_response("401 Unauthorized", "application/json", &err)
        }
    })
    .await;

    let admin = crate::client::AdminClient::new(format!("http://{addr}"), admin_key)
        .expect("build AdminClient");

    // 1. home_dir/Downloads 存在时，落盘到 <home>/Downloads/<filename>
    let tmp = tempfile::tempdir().expect("tempdir");
    let home = tmp.path().join("home");
    let home_downloads = home.join("Downloads");
    std::fs::create_dir_all(&home_downloads).expect("mkdir Downloads");
    let data_dir = tmp.path().join("data");

    let action_res = json!({
        "ok": true,
        "plugin_id": "tools-browser",
        "download_path": zenpie_api::paths::BROWSER_EXTENSION_ZIP,
        "filename": "zenpie-browser-extension.zip",
        "version": "0.1.0",
        "message": "浏览器扩展压缩包已就绪，可通过 /api/v1/browser/extension.zip 下载",
    });

    let out =
        maybe_download_plugin_action_zip(&admin, Some(&home), &data_dir, action_res.clone()).await;
    let expected_home_file = home_downloads.join("zenpie-browser-extension.zip");
    assert_eq!(out["ok"], json!(true));
    assert_eq!(out["plugin_id"], json!("tools-browser"));
    assert_eq!(out["version"], json!("0.1.0"));
    assert_eq!(
        out["saved_path"],
        json!(expected_home_file.display().to_string())
    );
    assert!(
        out["message"]
            .as_str()
            .is_some_and(|m| m.contains(&expected_home_file.display().to_string())),
        "message should mention saved_path: {:?}",
        out["message"]
    );
    assert_eq!(
        std::fs::read(&expected_home_file).expect("read saved zip in Downloads"),
        zip_bytes
    );

    // 2. home_dir 存在但 Downloads 目录不存在时，回退到 <data_dir>/downloads/<filename>
    let home_without_downloads = tmp.path().join("home-no-dl");
    std::fs::create_dir_all(&home_without_downloads).expect("mkdir home");
    let fallback_data_1 = tmp.path().join("data-fallback-1");
    assert_eq!(
        resolve_browser_extension_download_dir(Some(&home_without_downloads), &fallback_data_1),
        fallback_data_1.join("downloads")
    );
    let out_fb1 = maybe_download_plugin_action_zip(
        &admin,
        Some(&home_without_downloads),
        &fallback_data_1,
        action_res.clone(),
    )
    .await;
    let expected_fb1 = fallback_data_1
        .join("downloads")
        .join("zenpie-browser-extension.zip");
    assert_eq!(out_fb1["ok"], json!(true));
    assert_eq!(
        out_fb1["saved_path"],
        json!(expected_fb1.display().to_string())
    );
    assert_eq!(
        std::fs::read(&expected_fb1).expect("read fallback zip 1"),
        zip_bytes
    );

    // 3. home_dir 为 None 时，回退到 <data_dir>/downloads/<filename>
    let fallback_data_2 = tmp.path().join("data-fallback-2");
    let out_fb2 =
        maybe_download_plugin_action_zip(&admin, None, &fallback_data_2, action_res).await;
    let expected_fb2 = fallback_data_2
        .join("downloads")
        .join("zenpie-browser-extension.zip");
    assert_eq!(out_fb2["ok"], json!(true));
    assert_eq!(
        out_fb2["saved_path"],
        json!(expected_fb2.display().to_string())
    );
    assert_eq!(
        std::fs::read(&expected_fb2).expect("read fallback zip 2"),
        zip_bytes
    );
    assert_eq!(hits.load(Ordering::SeqCst), 3);

    server.abort();
}

#[tokio::test]
async fn plugin_action_zip_download_rejects_arbitrary_paths_and_unsafe_filenames() {
    use std::sync::atomic::Ordering;

    let (addr, hits, server) = spawn_plugin_zip_test_server(|_, _, _| {
        build_mock_http_response("200 OK", "application/zip", b"PK\x03\x04should-not-hit")
    })
    .await;
    let admin = crate::client::AdminClient::new(format!("http://{addr}"), "zp_adm_test")
        .expect("build AdminClient");

    let tmp = tempfile::tempdir().expect("tempdir");
    let home = tmp.path().join("home");
    let home_downloads = home.join("Downloads");
    std::fs::create_dir_all(&home_downloads).expect("mkdir Downloads");
    let data_dir = tmp.path().join("data");

    // 非白名单管理路径（不得诱导桌面访问其他管理接口或附加查询参数）
    for bad_path in [
        json!(zenpie_api::paths::ADMIN_KEYS),
        json!(zenpie_api::paths::SHUTDOWN),
        json!("/api/v1/browser/extension.zip?rotate_key=true"),
        json!("/api/v1/browser/extension.zip/../keys"),
        json!("https://evil.invalid/api/v1/browser/extension.zip"),
        json!(123),
    ] {
        let res = maybe_download_plugin_action_zip(
            &admin,
            Some(&home),
            &data_dir,
            json!({
                "ok": true,
                "download_path": bad_path,
                "filename": "zenpie-browser-extension.zip",
                "message": "ready",
            }),
        )
        .await;
        assert_eq!(res["ok"], json!(false), "bad path must fail: {res:?}");
        assert!(res.get("saved_path").is_none());
        assert!(
            res["message"]
                .as_str()
                .is_some_and(|m| m.contains("拒绝下载")),
            "expected explicit rejection message: {res:?}"
        );
    }

    // 非安全 basename 或非 .zip 扩展名（不得覆盖任意文件）
    for bad_name in [
        json!("../escape.zip"),
        json!("sub/zenpie.zip"),
        json!("sub\\zenpie.zip"),
        json!("/tmp/zenpie.zip"),
        json!("C:zenpie.zip"),
        json!("zenpie.exe"),
        json!("zenpie.tar.gz"),
        json!(".zip"),
        json!(".hidden.zip"),
        json!("foo..zip"),
        json!("CON.zip"),
        json!("com1.zip"),
        json!("bad name.zip"),
        json!(""),
        json!(42),
    ] {
        let res = maybe_download_plugin_action_zip(
            &admin,
            Some(&home),
            &data_dir,
            json!({
                "ok": true,
                "download_path": zenpie_api::paths::BROWSER_EXTENSION_ZIP,
                "filename": bad_name,
                "message": "ready",
            }),
        )
        .await;
        assert_eq!(res["ok"], json!(false), "bad filename must fail: {res:?}");
        assert!(res.get("saved_path").is_none());
        assert!(
            res["message"]
                .as_str()
                .is_some_and(|m| m.contains("拒绝保存")),
            "expected explicit filename rejection message: {res:?}"
        );
    }

    assert_eq!(
        hits.load(Ordering::SeqCst),
        0,
        "invalid download_path or filename must never send HTTP requests"
    );
    assert!(
        std::fs::read_dir(&home_downloads)
            .expect("read Downloads")
            .next()
            .is_none(),
        "Downloads directory must remain empty"
    );
    assert!(!data_dir.exists(), "fallback data_dir must not be created");

    server.abort();
}

#[tokio::test]
async fn plugin_action_zip_download_propagates_api_error_and_skips_failed_or_unrelated_actions() {
    use std::sync::atomic::Ordering;

    let (addr, hits, server) = spawn_plugin_zip_test_server(|_, _, _| {
        let err = serde_json::to_vec(&json!({
            "code": "capability_denied",
            "message": "缺少浏览器扩展导出权限",
        }))
        .expect("json");
        build_mock_http_response("403 Forbidden", "application/json", &err)
    })
    .await;
    let admin = crate::client::AdminClient::new(format!("http://{addr}"), "zp_adm_test")
        .expect("build AdminClient");

    let tmp = tempfile::tempdir().expect("tempdir");
    let home = tmp.path().join("home");
    let home_downloads = home.join("Downloads");
    std::fs::create_dir_all(&home_downloads).expect("mkdir Downloads");
    let data_dir = tmp.path().join("data");

    // 1. 服务端非 2xx 错误响应 -> ok=false 且 message 明确、不写盘
    let failed = maybe_download_plugin_action_zip(
        &admin,
        Some(&home),
        &data_dir,
        json!({
            "ok": true,
            "download_path": zenpie_api::paths::BROWSER_EXTENSION_ZIP,
            "filename": "zenpie-browser-extension.zip",
            "message": "ready",
        }),
    )
    .await;
    assert_eq!(failed["ok"], json!(false));
    assert!(failed.get("saved_path").is_none());
    let msg = failed["message"].as_str().expect("error message");
    assert!(msg.contains("403"), "message should include status: {msg}");
    assert!(
        msg.contains("capability_denied") && msg.contains("缺少浏览器扩展导出权限"),
        "message should surface ApiError details: {msg}"
    );
    assert_eq!(hits.load(Ordering::SeqCst), 1);
    assert!(!home_downloads.join("zenpie-browser-extension.zip").exists());

    // 2. 插件动作本身失败（ok=false）-> 跳过下载，不发 HTTP 请求
    let skipped_failed = maybe_download_plugin_action_zip(
        &admin,
        Some(&home),
        &data_dir,
        json!({
            "ok": false,
            "download_path": zenpie_api::paths::BROWSER_EXTENSION_ZIP,
            "filename": "zenpie-browser-extension.zip",
            "message": "动作执行失败",
        }),
    )
    .await;
    assert_eq!(skipped_failed["ok"], json!(false));
    assert_eq!(skipped_failed["message"], json!("动作执行失败"));
    assert_eq!(hits.load(Ordering::SeqCst), 1);

    // 3. 普通动作不含 download_path/filename -> 原样透传，不发 HTTP 请求
    let unrelated = json!({ "ok": true, "message": "状态已刷新" });
    let passthrough =
        maybe_download_plugin_action_zip(&admin, Some(&home), &data_dir, unrelated.clone()).await;
    assert_eq!(passthrough, unrelated);
    assert_eq!(hits.load(Ordering::SeqCst), 1);

    server.abort();
}

#[tokio::test]
async fn spawn_invoke_plugin_action_downloads_zip_and_preserves_ui_refresh_and_notifications() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let admin_key = "zp_adm_e2e_action";
    let zip_bytes = b"PK\x03\x04e2e-browser-extension".to_vec();
    let zip_for_srv = zip_bytes.clone();
    let zip_calls = Arc::new(AtomicUsize::new(0));
    let zip_calls_bg = Arc::clone(&zip_calls);

    let (addr, _hits, server) = spawn_plugin_zip_test_server(move |method, path, headers| {
        if headers.get(zenpie_api::ADMIN_HEADER).map(String::as_str) != Some(admin_key) {
            let err = serde_json::to_vec(&json!({
                "code": "unauthorized",
                "message": "missing admin header",
            }))
            .expect("json");
            return build_mock_http_response("401 Unauthorized", "application/json", &err);
        }
        if method == "POST" && path == "/api/v1/plugins/tools-browser/ui/invoke-action" {
            let body = serde_json::to_vec(&json!({
                "ok": true,
                "plugin_id": "tools-browser",
                "download_path": zenpie_api::paths::BROWSER_EXTENSION_ZIP,
                "filename": "zenpie-browser-extension.zip",
                "message": "浏览器扩展压缩包已就绪",
            }))
            .expect("json");
            return build_mock_http_response("200 OK", "application/json", &body);
        }
        if method == "GET" && path == zenpie_api::paths::BROWSER_EXTENSION_ZIP {
            let call = zip_calls_bg.fetch_add(1, Ordering::SeqCst);
            if call == 0 {
                return build_mock_http_response("200 OK", "application/zip", &zip_for_srv);
            }
            let err = serde_json::to_vec(&json!({
                "code": "device_unavailable",
                "message": "扩展未就绪",
            }))
            .expect("json");
            return build_mock_http_response("503 Service Unavailable", "application/json", &err);
        }
        let not_found = serde_json::to_vec(&json!({
            "code": "not_found",
            "message": "mock route",
        }))
        .expect("json");
        build_mock_http_response("404 Not Found", "application/json", &not_found)
    })
    .await;

    let admin = crate::client::AdminClient::new(format!("http://{addr}"), admin_key)
        .expect("build AdminClient");
    let tmp = tempfile::tempdir().expect("tempdir");
    let home = tmp.path().join("home");
    let home_downloads = home.join("Downloads");
    std::fs::create_dir_all(&home_downloads).expect("mkdir Downloads");
    let data_dir = tmp.path().join("data");

    // 场景 1：动作成功且 Zip 下载落盘成功 -> UI 刷新 + PluginActionResult(saved_path) + Notice
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    spawn_invoke_plugin_action_with_home(
        admin.clone(),
        None,
        Some(home.clone()),
        data_dir.clone(),
        tx,
        "tools-browser".into(),
        "download_zip".into(),
        json!({}),
    );
    let mut updates = Vec::new();
    while let Some(u) = rx.recv().await {
        let done = matches!(u, Update::Notice(_) | Update::Error(_));
        updates.push(u);
        if done {
            break;
        }
    }

    let expected_file = home_downloads.join("zenpie-browser-extension.zip");
    assert_eq!(std::fs::read(&expected_file).expect("saved zip"), zip_bytes);
    assert!(updates.iter().any(|u| matches!(
        u,
        Update::PluginActionRunning {
            plugin_id,
            action_id: Some(aid),
        } if plugin_id == "tools-browser" && aid == "download_zip"
    )));
    assert!(updates.iter().any(|u| matches!(
        u,
        Update::PluginUiLoaded { plugin_id, .. } if plugin_id == "tools-browser"
    )));
    assert!(updates.iter().any(|u| matches!(
        u,
        Update::PluginActionResult {
            plugin_id,
            action_id,
            result,
        } if plugin_id == "tools-browser"
            && action_id == "download_zip"
            && result["ok"] == json!(true)
            && result["saved_path"] == json!(expected_file.display().to_string())
    )));
    assert!(updates.iter().any(|u| matches!(
        u,
        Update::PluginActionRunning {
            plugin_id,
            action_id: None,
        } if plugin_id == "tools-browser"
    )));
    assert!(updates.iter().any(|u| matches!(
        u,
        Update::Notice(msg) if msg.contains(&expected_file.display().to_string())
    )));

    // 场景 2：动作成功但 Zip 下载返回 503 -> UI 仍刷新 + PluginActionResult(ok=false) + Error 通知
    let (tx2, mut rx2) = tokio::sync::mpsc::unbounded_channel();
    spawn_invoke_plugin_action_with_home(
        admin,
        None,
        Some(home),
        data_dir,
        tx2,
        "tools-browser".into(),
        "download_zip".into(),
        json!({}),
    );
    let mut err_updates = Vec::new();
    while let Some(u) = rx2.recv().await {
        let done = matches!(u, Update::Notice(_) | Update::Error(_));
        err_updates.push(u);
        if done {
            break;
        }
    }
    assert!(err_updates.iter().any(|u| matches!(
        u,
        Update::PluginUiLoaded { plugin_id, .. } if plugin_id == "tools-browser"
    )));
    assert!(err_updates.iter().any(|u| matches!(
        u,
        Update::PluginActionResult { result, .. }
            if result["ok"] == json!(false)
                && result.get("saved_path").is_none()
                && result["message"].as_str().is_some_and(|m| m.contains("device_unavailable"))
    )));
    assert!(err_updates.iter().any(|u| matches!(
        u,
        Update::Error(msg) if msg.contains("device_unavailable")
    )));

    server.abort();
}
