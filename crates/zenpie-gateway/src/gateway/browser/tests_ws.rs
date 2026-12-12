use std::collections::{BTreeMap, BTreeSet};
use std::io::{Cursor, Read};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::extract::ws::WebSocketUpgrade;
use axum::routing::get;
use serde_json::json;
use tokio::sync::watch;
use zenpie_api::{ADMIN_HEADER, paths};
use zenpie_core::crypto::MasterKey;
use zenpie_host::bus::ErrorCode;
use zenpie_host::wasm::{BrowserRelayService, DirStorage, PluginStorage};
use zenpie_x::dirs::Dirs;

use super::ext::{CONFIG_FILE_NAME, ZIP_ROOT_FOLDER};
use super::tests::{
    CHROME_ORIGIN, MOZ_ORIGIN, RawWsClient, TEST_ADMIN_KEY, WsFrame, activate_browser_plugin,
    activate_browser_plugin_for, http_client, parse_config_js, read_json, start_test_gateway,
    write_test_browser_plugin, write_test_browser_plugin_for,
};
use super::{ActiveBrowserPlugin, BrowserRelay};

#[tokio::test]
async fn ws_auth_origin_call_timeout_ping_pong_and_disconnect_cleanup() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let gw = start_test_gateway(tmp.path()).await;

    // 1. 无激活插件时 WS 握手返回 503，未授权插件调 BrowserRelayService 返回 CapabilityDenied
    let rejected = RawWsClient::upgrade(
        gw.inference_addr,
        paths::BROWSER_EXTENSION_WS,
        Some(CHROME_ORIGIN),
    )
    .await;
    assert_eq!(rejected.err().map(|(s, _)| s), Some(503));
    let denied = gw
        .shared
        .browser
        .list("tools-browser", json!({}))
        .expect_err("inactive denied");
    assert_eq!(denied.code, ErrorCode::CapabilityDenied);

    // 2. 启用插件并通过 setup 生成专用 Browser Key
    write_test_browser_plugin(&gw.shared.dirs.plugins(), "0.3.0", "console.log('ws');");
    activate_browser_plugin(&gw).await;
    gw.shared
        .browser
        .install_extension_sync(Some("tools-browser"), None, None, false)
        .expect("install ext");
    let cfg_js = std::fs::read_to_string(
        gw.shared
            .browser
            .plugin_ext_install_root("tools-browser")
            .expect("plugin root")
            .join(CONFIG_FILE_NAME),
    )
    .expect("read config");
    let cfg = parse_config_js(&cfg_js);
    let key_id = cfg["keyId"].as_str().expect("keyId").to_string();
    let secret = cfg["key"].as_str().expect("key").to_string();

    // 3. 非法 / 缺失 Origin 在 WS 升级前即被 403 拒绝
    let no_origin =
        RawWsClient::upgrade(gw.inference_addr, paths::BROWSER_EXTENSION_WS, None).await;
    assert_eq!(no_origin.err().map(|(s, _)| s), Some(403));
    let web_origin = RawWsClient::upgrade(
        gw.inference_addr,
        paths::BROWSER_EXTENSION_WS,
        Some("https://evil.example"),
    )
    .await;
    assert_eq!(web_origin.err().map(|(s, _)| s), Some(403));

    // 4. 合法 Origin 但首帧密钥错误 -> 收到 error 并断连，连接表保持为空
    let mut bad_auth = RawWsClient::upgrade(
        gw.inference_addr,
        paths::BROWSER_EXTENSION_WS,
        Some(CHROME_ORIGIN),
    )
    .await
    .expect("upgrade for auth test");
    bad_auth
        .send_text(
            &json!({
                "type": "auth",
                "key_id": key_id,
                "key": "zpb_wrong_key_value",
                "client": {"agent": "Chrome/131", "version": "0.3.0"}
            })
            .to_string(),
        )
        .await;
    let err_frame = bad_auth.recv_json().await.expect("error frame");
    assert_eq!(err_frame["type"], "error");
    assert_eq!(err_frame["code"], "unauthorized");
    assert!(
        bad_auth.recv_json().await.is_none(),
        "鉴权失败后必须关闭连接"
    );
    assert_eq!(
        gw.shared
            .browser
            .list("tools-browser", json!({}))
            .expect("list"),
        json!([])
    );

    // 5. 合法 moz-extension Origin + 正确首帧 auth -> ready
    let mut ws = RawWsClient::upgrade(
        gw.inference_addr,
        paths::BROWSER_EXTENSION_WS,
        Some(MOZ_ORIGIN),
    )
    .await
    .expect("upgrade moz");
    ws.send_text(
        &json!({
            "type": "auth",
            "key_id": key_id,
            "key": secret,
            "client": {"agent": "Firefox/133.0", "version": "0.3.0"}
        })
        .to_string(),
    )
    .await;
    let ready = ws.recv_json().await.expect("ready frame");
    assert_eq!(ready["type"], "ready");
    let conn_id = ready["conn_id"].as_str().expect("conn_id").to_string();
    assert_eq!(conn_id, "b1");

    // 6. browser_list 返回冻结格式
    let list = gw
        .shared
        .browser
        .list(
            "tools-browser",
            json!({"caller_key_id": "key_abc", "agent": "claude", "browser_session": "s1"}),
        )
        .expect("list");
    let arr = list.as_array().expect("list array");
    assert_eq!(arr.len(), 1);
    assert_eq!(arr[0]["conn_id"], "b1");
    assert_eq!(arr[0]["agent"], "Firefox/133.0");
    assert_eq!(arr[0]["version"], "0.3.0");
    assert_eq!(arr[0]["own"], true);
    assert!(arr[0]["since_ms"].as_u64().unwrap_or(0) > 0);

    // 7. RFC 6455 Ping/Pong 与应用层 JSON ping/pong
    ws.send_ping(b"hi").await;
    match ws.recv_frame().await {
        Some(WsFrame::Pong(p)) => assert_eq!(p, b"hi"),
        _ => panic!("expected RFC 6455 Pong"),
    }
    ws.send_text(r#"{"type":"ping"}"#).await;
    assert_eq!(ws.recv_json().await.expect("json pong")["type"], "pong");

    // 8. call 成功回包
    let call_ok_fut = gw.shared.browser.call(
        "tools-browser",
        conn_id.clone(),
        json!({"action": "browser_tabs", "session": "s1", "args": {}}),
        Duration::from_secs(5),
    );
    let server_task = tokio::spawn(call_ok_fut);
    let outbound = ws.recv_json().await.expect("outbound req");
    let req_id = outbound["id"].as_str().expect("req id").to_string();
    assert_eq!(outbound["payload"]["action"], "browser_tabs");
    ws.send_text(
        &json!({
            "id": req_id,
            "ok": true,
            "result": {"tabs": [{"id": 1, "url": "https://example.com"}]}
        })
        .to_string(),
    )
    .await;
    let call_res = server_task.await.expect("join").expect("call ok");
    assert_eq!(call_res["tabs"][0]["url"], "https://example.com");

    // 9. call 扩展返回错误信封
    let call_err_task = tokio::spawn(gw.shared.browser.call(
        "tools-browser",
        conn_id.clone(),
        json!({"action": "browser_click", "args": {"ref": "e999"}}),
        Duration::from_secs(5),
    ));
    let outbound_err = ws.recv_json().await.expect("outbound err req");
    let err_req_id = outbound_err["id"].as_str().expect("err req id");
    ws.send_text(
        &json!({
            "id": err_req_id,
            "ok": false,
            "error": {"code": "invalid_input", "message": "ref e999 不存在"}
        })
        .to_string(),
    )
    .await;
    let err = call_err_task
        .await
        .expect("join")
        .expect_err("expected error");
    assert_eq!(err.code, ErrorCode::InvalidInput);
    assert_eq!(err.message, "ref e999 不存在");

    // 10. call 超时清理 pending
    let timeout_task = tokio::spawn(gw.shared.browser.call(
        "tools-browser",
        conn_id.clone(),
        json!({"action": "browser_wait"}),
        Duration::from_millis(120),
    ));
    let _ignored_req = ws.recv_json().await.expect("timeout req received");
    let timeout_err = timeout_task
        .await
        .expect("join")
        .expect_err("expected timeout");
    assert_eq!(timeout_err.code, ErrorCode::Timeout);
    assert_eq!(gw.shared.browser.pending_count(&conn_id), 0);

    // 11. 在途请求期间扩展异常断连 -> 立即失败并清理连接表（不等待 5s 超时）
    let drop_task = tokio::spawn(gw.shared.browser.call(
        "tools-browser",
        conn_id.clone(),
        json!({"action": "browser_snapshot"}),
        Duration::from_secs(5),
    ));
    let _req_before_drop = ws.recv_json().await.expect("req before drop");
    drop(ws);
    let drop_err = tokio::time::timeout(Duration::from_secs(1), drop_task)
        .await
        .expect("disconnect must fail promptly")
        .expect("join")
        .expect_err("expected disconnect err");
    assert_eq!(drop_err.code, ErrorCode::DeviceUnavailable);
    assert_eq!(
        gw.shared
            .browser
            .list("tools-browser", json!({}))
            .expect("list after drop"),
        json!([])
    );

    gw.shutdown();
    gw.wait().await;
}

#[tokio::test]
async fn plugin_reload_disable_uninstall_and_key_rotation_disconnect_immediately() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let gw = start_test_gateway(tmp.path()).await;
    write_test_browser_plugin(&gw.shared.dirs.plugins(), "0.4.0", "console.log('gen1');");
    activate_browser_plugin(&gw).await;
    gw.shared
        .browser
        .install_extension_sync(Some("tools-browser"), None, None, false)
        .expect("install");

    let read_creds = || {
        let js = std::fs::read_to_string(
            gw.shared
                .browser
                .plugin_ext_install_root("tools-browser")
                .expect("plugin root")
                .join(CONFIG_FILE_NAME),
        )
        .expect("read cfg");
        let v = parse_config_js(&js);
        (
            v["keyId"].as_str().expect("keyId").to_string(),
            v["key"].as_str().expect("key").to_string(),
        )
    };
    let connect_auth = |addr: SocketAddr, key_id: String, secret: String| async move {
        let mut ws = RawWsClient::upgrade(addr, paths::BROWSER_EXTENSION_WS, Some(CHROME_ORIGIN))
            .await
            .expect("upgrade");
        ws.send_text(
            &json!({
                "type": "auth",
                "key_id": key_id,
                "key": secret,
                "client": {"agent": "Chrome/132", "version": "0.4.0"}
            })
            .to_string(),
        )
        .await;
        let ready = ws.recv_json().await.expect("ready");
        let cid = ready["conn_id"].as_str().expect("cid").to_string();
        (ws, cid)
    };

    let (key_id, secret) = read_creds();
    let storage = gw.shared.browser.storage();

    // A. refresh_plugins 重载（sha256 变更）-> 立即断连、在途调用失败、mem.* 清理
    let (mut ws1, cid1) = connect_auth(gw.inference_addr, key_id.clone(), secret.clone()).await;
    storage
        .write("tools-browser", "mem.chosen.s1", b"b1")
        .expect("write mem");
    let inflight1 = tokio::spawn(gw.shared.browser.call(
        "tools-browser",
        cid1,
        json!({"action": "browser_snapshot"}),
        Duration::from_secs(5),
    ));
    let _ = ws1.recv_json().await.expect("inflight1 req");

    write_test_browser_plugin(&gw.shared.dirs.plugins(), "0.4.1", "console.log('gen2');");
    activate_browser_plugin(&gw).await;

    let err1 = tokio::time::timeout(Duration::from_secs(1), inflight1)
        .await
        .expect("reload disconnect prompt")
        .expect("join")
        .expect_err("inflight1 must fail");
    assert_eq!(err1.code, ErrorCode::DeviceUnavailable);
    assert!(
        tokio::time::timeout(Duration::from_secs(1), ws1.recv_json())
            .await
            .expect("ws close frame")
            .is_none(),
        "重载后扩展必须立即收到关闭并断开"
    );
    assert!(
        storage
            .read("tools-browser", "mem.chosen.s1")
            .expect("read mem")
            .is_none(),
        "重载后 mem.* 必须清空"
    );

    // B. 显式热重载回调（同摘要重载）-> 立即断连并清空 mem.*
    let (mut ws_reload, _cid_r) =
        connect_auth(gw.inference_addr, key_id.clone(), secret.clone()).await;
    storage
        .write("tools-browser", "mem.chosen.reload", b"b2")
        .expect("write mem reload");
    gw.shared.browser.on_plugin_reloaded(
        "tools-browser",
        &gw.shared.dirs.plugins().join("tools-browser"),
        "0.4.1",
        "sha-same",
        99,
    );
    assert!(
        tokio::time::timeout(Duration::from_secs(1), ws_reload.recv_json())
            .await
            .expect("explicit reload close")
            .is_none()
    );
    assert!(
        storage
            .read("tools-browser", "mem.chosen.reload")
            .expect("read mem reload")
            .is_none()
    );

    // C. 密钥轮换 -> 立即踢掉旧密钥连接，旧密钥无法重连，新密钥可用
    let (mut ws2, _cid2) = connect_auth(gw.inference_addr, key_id.clone(), secret.clone()).await;
    gw.shared
        .browser
        .install_extension_sync(Some("tools-browser"), None, None, true)
        .expect("rotate install");
    assert!(
        tokio::time::timeout(Duration::from_secs(1), ws2.recv_json())
            .await
            .expect("rotate close")
            .is_none(),
        "轮换密钥后旧连接必须立即断开"
    );
    let mut old_retry = RawWsClient::upgrade(
        gw.inference_addr,
        paths::BROWSER_EXTENSION_WS,
        Some(CHROME_ORIGIN),
    )
    .await
    .expect("upgrade old retry");
    old_retry
        .send_text(
            &json!({
                "type": "auth",
                "key_id": key_id,
                "key": secret,
                "client": {"agent": "Chrome/132", "version": "0.4.1"}
            })
            .to_string(),
        )
        .await;
    assert_eq!(
        old_retry.recv_json().await.expect("old key rejected")["code"],
        "unauthorized"
    );
    let (key_id2, secret2) = read_creds();

    // D. 停用插件 -> 立即断连、在途调用失败、新握手 503 拒绝
    let (mut ws3, cid3) = connect_auth(gw.inference_addr, key_id2.clone(), secret2.clone()).await;
    let inflight3 = tokio::spawn(gw.shared.browser.call(
        "tools-browser",
        cid3,
        json!({"action": "browser_wait"}),
        Duration::from_secs(5),
    ));
    let _ = ws3.recv_json().await.expect("inflight3 req");
    gw.shared
        .set_enabled("tools-browser", false)
        .await
        .expect("disable plugin");
    let err3 = tokio::time::timeout(Duration::from_secs(1), inflight3)
        .await
        .expect("disable disconnect prompt")
        .expect("join")
        .expect_err("inflight3 must fail");
    assert_eq!(err3.code, ErrorCode::DeviceUnavailable);
    assert!(
        tokio::time::timeout(Duration::from_secs(1), ws3.recv_json())
            .await
            .expect("disable close")
            .is_none()
    );
    let ws_after_disable = RawWsClient::upgrade(
        gw.inference_addr,
        paths::BROWSER_EXTENSION_WS,
        Some(CHROME_ORIGIN),
    )
    .await;
    assert_eq!(ws_after_disable.err().map(|(s, _)| s), Some(503));

    // E. 重新启用后卸载插件 -> 立即断连且新握手 503 拒绝
    gw.shared
        .set_enabled("tools-browser", true)
        .await
        .expect("re-enable plugin");
    let (mut ws4, _cid4) = connect_auth(gw.inference_addr, key_id2, secret2).await;
    gw.shared
        .remove_plugin("tools-browser")
        .await
        .expect("remove plugin");
    assert!(
        tokio::time::timeout(Duration::from_secs(1), ws4.recv_json())
            .await
            .expect("uninstall close")
            .is_none()
    );
    let ws_after_uninstall = RawWsClient::upgrade(
        gw.inference_addr,
        paths::BROWSER_EXTENSION_WS,
        Some(CHROME_ORIGIN),
    )
    .await;
    assert_eq!(ws_after_uninstall.err().map(|(s, _)| s), Some(503));

    gw.shutdown();
    gw.wait().await;
}

#[tokio::test]
async fn ws_auth_timeout_and_server_ping_pong_timeout_clean_up_stale_connections() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let dirs = Dirs::under(tmp.path());
    dirs.ensure().expect("ensure dirs");
    write_test_browser_plugin(&dirs.plugins(), "0.5.0", "console.log('keepalive');");
    let storage = Arc::new(DirStorage::new(dirs.plugins()));
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let relay = BrowserRelay::open_with_timeouts(
        dirs.clone(),
        MasterKey::generate().expect("master"),
        storage,
        shutdown_rx,
        Duration::from_millis(80),
        Duration::from_millis(40),
        Duration::from_millis(120),
    )
    .expect("open relay");

    let mut active = BTreeMap::new();
    active.insert(
        "tools-browser".to_string(),
        ActiveBrowserPlugin {
            id: "tools-browser".to_string(),
            dir: dirs.plugins().join("tools-browser"),
            version: "0.5.0".to_string(),
            sha256: "sha1".to_string(),
            generation: 1,
        },
    );
    relay.sync_active_plugins(active, &BTreeSet::new());
    relay
        .install_extension_sync(Some("tools-browser"), None, None, false)
        .expect("install");
    let cfg = parse_config_js(
        &std::fs::read_to_string(
            relay
                .plugin_ext_install_root("tools-browser")
                .expect("plugin root")
                .join(CONFIG_FILE_NAME),
        )
        .expect("read config"),
    );
    let key_id = cfg["keyId"].as_str().expect("keyId").to_string();
    let secret = cfg["key"].as_str().expect("secret").to_string();

    let relay_for_route = relay.clone();
    let app = Router::new().route(
        paths::BROWSER_EXTENSION_WS,
        get(move |ws: WebSocketUpgrade| {
            let r = relay_for_route.clone();
            async move { ws.on_upgrade(move |socket| r.serve_ws(socket, CHROME_ORIGIN.into())) }
        }),
    );
    let listener = tokio::net::TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0)))
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    // 1. 首帧沉默超过 auth_timeout -> 返回 timeout 错误并关闭
    let mut silent = RawWsClient::upgrade(addr, paths::BROWSER_EXTENSION_WS, Some(CHROME_ORIGIN))
        .await
        .expect("upgrade silent");
    let err = tokio::time::timeout(Duration::from_secs(1), silent.recv_json())
        .await
        .expect("auth timeout prompt")
        .expect("timeout frame");
    assert_eq!(err["type"], "error");
    assert_eq!(err["code"], "timeout");
    assert!(silent.recv_json().await.is_none());

    // 2. 认证后不回应服务端 Ping -> 收到 Ping 且在 pong_timeout 后断开并清理连接表
    let mut dead = RawWsClient::upgrade(addr, paths::BROWSER_EXTENSION_WS, Some(CHROME_ORIGIN))
        .await
        .expect("upgrade dead");
    dead.set_auto_pong(false);
    dead.send_text(
        &json!({
            "type": "auth",
            "key_id": key_id,
            "key": secret,
            "client": {"agent": "Chrome/133", "version": "0.5.0"}
        })
        .to_string(),
    )
    .await;
    let ready = dead.recv_json().await.expect("ready");
    assert_eq!(ready["type"], "ready");

    let mut saw_ping = false;
    let mut saw_close = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < deadline {
        match tokio::time::timeout(Duration::from_millis(500), dead.recv_frame()).await {
            Ok(Some(WsFrame::Ping(payload))) => {
                assert_eq!(payload, b"zenpie");
                saw_ping = true;
            }
            Ok(Some(WsFrame::Close)) | Ok(None) => {
                saw_close = true;
                break;
            }
            _ => {}
        }
    }
    assert!(saw_ping, "服务端必须主动发送 Ping 心跳");
    assert!(saw_close, "超时无 Pong 必须断开连接");
    assert_eq!(
        relay.list("tools-browser", json!({})).expect("list empty"),
        json!([])
    );

    let _ = shutdown_tx.send(true);
    server.abort();
}

#[tokio::test]
async fn multi_plugin_isolation_keys_ws_list_call_status_install_zip_and_rotation() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let gw = start_test_gateway(tmp.path()).await;
    let client = http_client();
    let admin_base = format!("http://{}", gw.admin_addr);

    let plugin_a = "tools-browser";
    let plugin_b = "tools-browser-alt";
    write_test_browser_plugin_for(
        &gw.shared.dirs.plugins(),
        plugin_a,
        "1.0.0",
        "console.log('A');",
    );
    write_test_browser_plugin_for(
        &gw.shared.dirs.plugins(),
        plugin_b,
        "2.0.0",
        "console.log('B');",
    );
    activate_browser_plugin_for(&gw, plugin_a).await;
    activate_browser_plugin_for(&gw, plugin_b).await;

    // 1. 两个插件各自 install 与 zip 得到不同 key、不同隔离目录与各自版本资产
    let install_a = gw
        .shared
        .browser
        .ext_control(
            plugin_a,
            json!({"action": "install", "target_dir": "custom-a"}),
        )
        .await
        .expect("install A");
    let install_b = gw
        .shared
        .browser
        .ext_control(plugin_b, json!({"action": "install"}))
        .await
        .expect("install B");

    let dir_a = install_a["install_dir"].as_str().expect("dir_a");
    let dir_b = install_b["install_dir"].as_str().expect("dir_b");
    assert_ne!(dir_a, dir_b);
    assert!(dir_a.contains("tools-browser") && dir_a.ends_with("custom-a"));
    assert!(dir_b.ends_with("tools-browser-alt"));

    // 插件 A 不能通过目录穿越写入插件 B 的目录
    let escape_err = gw
        .shared
        .browser
        .ext_control(
            plugin_a,
            json!({"action": "install", "target_dir": "../tools-browser-alt"}),
        )
        .await
        .expect_err("cross-plugin path escape must fail");
    assert_eq!(escape_err.code, ErrorCode::InvalidInput);

    let cfg_a = parse_config_js(
        &std::fs::read_to_string(std::path::Path::new(dir_a).join(CONFIG_FILE_NAME))
            .expect("cfg A"),
    );
    let cfg_b = parse_config_js(
        &std::fs::read_to_string(std::path::Path::new(dir_b).join(CONFIG_FILE_NAME))
            .expect("cfg B"),
    );
    let key_id_a = cfg_a["keyId"].as_str().expect("keyId A").to_string();
    let secret_a = cfg_a["key"].as_str().expect("key A").to_string();
    let key_id_b = cfg_b["keyId"].as_str().expect("keyId B").to_string();
    let secret_b = cfg_b["key"].as_str().expect("key B").to_string();
    assert_ne!(key_id_a, key_id_b);
    assert_ne!(secret_a, secret_b);

    // Zip 同样按插件隔离 key 与资产版本
    let zip_a = gw
        .shared
        .browser
        .build_extension_zip_sync(Some(plugin_a), None, false)
        .expect("zip A");
    let zip_b = gw
        .shared
        .browser
        .build_extension_zip_sync(Some(plugin_b), None, false)
        .expect("zip B");
    assert_eq!(zip_a.key_id, key_id_a);
    assert_eq!(zip_b.key_id, key_id_b);
    assert_eq!(zip_a.version.as_deref(), Some("1.0.0"));
    assert_eq!(zip_b.version.as_deref(), Some("2.0.0"));
    let mut arc_b = zip::ZipArchive::new(Cursor::new(zip_b.bytes.as_slice())).expect("arc B");
    let mut zip_b_cfg_str = String::new();
    arc_b
        .by_name(&format!("{ZIP_ROOT_FOLDER}/{CONFIG_FILE_NAME}"))
        .expect("zip B config")
        .read_to_string(&mut zip_b_cfg_str)
        .expect("read zip B config");
    let zip_b_cfg = parse_config_js(&zip_b_cfg_str);
    assert_eq!(zip_b_cfg["keyId"], key_id_b);
    assert_eq!(zip_b_cfg["key"], secret_b);

    // 2. 分别以插件 A 与插件 B 的密钥连接 WS，自动归属到各自 plugin_id
    let connect_with = |addr: SocketAddr, kid: String, sec: String, agent: &'static str| async move {
        let mut ws = RawWsClient::upgrade(addr, paths::BROWSER_EXTENSION_WS, Some(CHROME_ORIGIN))
            .await
            .expect("ws upgrade");
        ws.send_text(
            &json!({
                "type": "auth",
                "key_id": kid,
                "key": sec,
                "client": {"agent": agent, "version": "1.0.0"}
            })
            .to_string(),
        )
        .await;
        let ready = ws.recv_json().await.expect("ready");
        assert_eq!(ready["type"], "ready");
        let cid = ready["conn_id"].as_str().expect("conn_id").to_string();
        (ws, cid)
    };

    let (mut ws_a, conn_a) = connect_with(
        gw.inference_addr,
        key_id_a.clone(),
        secret_a.clone(),
        "Chrome-A/131",
    )
    .await;
    let (mut ws_b, conn_b) = connect_with(
        gw.inference_addr,
        key_id_b.clone(),
        secret_b.clone(),
        "Chrome-B/132",
    )
    .await;
    assert_ne!(conn_a, conn_b);

    // 3. list 严格按 plugin_id 隔离
    let list_a = gw.shared.browser.list(plugin_a, json!({})).expect("list A");
    let list_b = gw.shared.browser.list(plugin_b, json!({})).expect("list B");
    assert_eq!(list_a.as_array().expect("arr a").len(), 1);
    assert_eq!(list_a[0]["conn_id"], conn_a);
    assert_eq!(list_a[0]["agent"], "Chrome-A/131");
    assert_eq!(list_b.as_array().expect("arr b").len(), 1);
    assert_eq!(list_b[0]["conn_id"], conn_b);
    assert_eq!(list_b[0]["agent"], "Chrome-B/132");

    // 4. call 跨插件拒绝（CapabilityDenied），且与不存在连接返回同类错误不泄露存在性
    let cross_a_to_b = gw
        .shared
        .browser
        .call(
            plugin_a,
            conn_b.clone(),
            json!({"action": "tabs"}),
            Duration::from_secs(2),
        )
        .await
        .expect_err("A must not call B's conn");
    assert_eq!(cross_a_to_b.code, ErrorCode::CapabilityDenied);

    let cross_b_to_a = gw
        .shared
        .browser
        .call(
            plugin_b,
            conn_a.clone(),
            json!({"action": "tabs"}),
            Duration::from_secs(2),
        )
        .await
        .expect_err("B must not call A's conn");
    assert_eq!(cross_b_to_a.code, ErrorCode::CapabilityDenied);

    let nonexistent_err = gw
        .shared
        .browser
        .call(
            plugin_a,
            "b9999".to_string(),
            json!({"action": "tabs"}),
            Duration::from_secs(2),
        )
        .await
        .expect_err("unknown conn denied");
    assert_eq!(nonexistent_err.code, ErrorCode::CapabilityDenied);

    // 各自调用自己的连接正常工作
    let call_a = tokio::spawn(gw.shared.browser.call(
        plugin_a,
        conn_a.clone(),
        json!({"action": "ping_a"}),
        Duration::from_secs(5),
    ));
    let req_a = ws_a.recv_json().await.expect("req_a");
    ws_a.send_text(&json!({"id": req_a["id"], "ok": true, "result": {"from": "A"}}).to_string())
        .await;
    assert_eq!(call_a.await.expect("join a").expect("ok a")["from"], "A");

    let call_b = tokio::spawn(gw.shared.browser.call(
        plugin_b,
        conn_b.clone(),
        json!({"action": "ping_b"}),
        Duration::from_secs(5),
    ));
    let req_b = ws_b.recv_json().await.expect("req_b");
    ws_b.send_text(&json!({"id": req_b["id"], "ok": true, "result": {"from": "B"}}).to_string())
        .await;
    assert_eq!(call_b.await.expect("join b").expect("ok b")["from"], "B");

    // 5. ext_control status 按插件隔离连接、计数、key_id 与 install_dir；管理面 status(None) 保留全局视图
    let st_a = gw
        .shared
        .browser
        .ext_control(plugin_a, json!({"action": "status"}))
        .await
        .expect("status A");
    assert_eq!(st_a["connected_count"], 1);
    assert_eq!(st_a["connections"].as_array().expect("conns a").len(), 1);
    assert_eq!(st_a["connections"][0]["conn_id"], conn_a);
    assert_eq!(st_a["key_id"], key_id_a);
    assert_eq!(st_a["install_dir"], dir_a);
    assert_eq!(st_a["active_plugins"], json!([plugin_a]));
    assert!(!st_a.to_string().contains(plugin_b));
    assert!(!st_a.to_string().contains("zpb_"));

    let st_b = gw
        .shared
        .browser
        .ext_control(plugin_b, json!({"action": "status"}))
        .await
        .expect("status B");
    assert_eq!(st_b["connected_count"], 1);
    assert_eq!(st_b["connections"].as_array().expect("conns b").len(), 1);
    assert_eq!(st_b["connections"][0]["conn_id"], conn_b);
    assert_eq!(st_b["key_id"], key_id_b);
    assert_eq!(st_b["install_dir"], dir_b);
    assert_eq!(st_b["active_plugins"], json!([plugin_b]));
    assert!(
        !st_b["install_dir"]
            .as_str()
            .expect("dir_b")
            .contains("custom-a")
    );
    assert!(!st_b.to_string().contains("zpb_"));

    let admin_global = read_json(
        client
            .get(format!("{admin_base}{}", paths::BROWSER_STATUS))
            .header(ADMIN_HEADER, TEST_ADMIN_KEY)
            .send()
            .await
            .expect("admin global status"),
    )
    .await;
    assert_eq!(admin_global["connected_count"], 2);
    assert_eq!(
        admin_global["connections"]
            .as_array()
            .expect("all conns")
            .len(),
        2
    );
    assert!(!admin_global.to_string().contains("zpb_"));

    let admin_scoped_b = read_json(
        client
            .get(format!(
                "{admin_base}{}?plugin_id={plugin_b}",
                paths::BROWSER_STATUS
            ))
            .header(ADMIN_HEADER, TEST_ADMIN_KEY)
            .send()
            .await
            .expect("admin scoped B status"),
    )
    .await;
    assert_eq!(admin_scoped_b["connected_count"], 1);
    assert_eq!(admin_scoped_b["connections"][0]["conn_id"], conn_b);
    assert_eq!(admin_scoped_b["key_id"], key_id_b);
    assert_eq!(admin_scoped_b["install_dir"], dir_b);

    // 6. 轮换插件 A 密钥：仅断开 ws_a，不影响插件 B 的密钥与连接
    let rotated_a = gw
        .shared
        .browser
        .ext_control(plugin_a, json!({"action": "install", "rotate_key": true}))
        .await
        .expect("rotate A");
    assert_eq!(rotated_a["rotated"], true);
    let new_key_id_a = rotated_a["key_id"].as_str().expect("new key A").to_string();
    assert_ne!(new_key_id_a, key_id_a);
    assert!(
        tokio::time::timeout(Duration::from_secs(1), ws_a.recv_json())
            .await
            .expect("ws_a closed on rotate")
            .is_none()
    );

    // 插件 B 依然在线且调用正常
    let call_b2 = tokio::spawn(gw.shared.browser.call(
        plugin_b,
        conn_b.clone(),
        json!({"action": "still_alive"}),
        Duration::from_secs(5),
    ));
    let req_b2 = ws_b.recv_json().await.expect("req_b2");
    ws_b.send_text(&json!({"id": req_b2["id"], "ok": true, "result": {"alive": true}}).to_string())
        .await;
    assert_eq!(
        call_b2.await.expect("join b2").expect("ok b2")["alive"],
        true
    );

    // 7. 停用插件 A：即使用 A 的新密钥连接也因 A 未激活被拒，即使插件 B 仍处于激活状态
    let rotated_cfg_a = parse_config_js(
        &std::fs::read_to_string(
            std::path::Path::new(rotated_a["install_dir"].as_str().expect("dir"))
                .join(CONFIG_FILE_NAME),
        )
        .expect("rotated cfg A"),
    );
    let new_secret_a = rotated_cfg_a["key"]
        .as_str()
        .expect("new secret A")
        .to_string();
    gw.shared
        .set_enabled(plugin_a, false)
        .await
        .expect("disable A");
    let mut ws_a_disabled = RawWsClient::upgrade(
        gw.inference_addr,
        paths::BROWSER_EXTENSION_WS,
        Some(CHROME_ORIGIN),
    )
    .await
    .expect("upgrade while B still active");
    ws_a_disabled
        .send_text(
            &json!({
                "type": "auth",
                "key_id": new_key_id_a,
                "key": new_secret_a,
                "client": {"agent": "Chrome-A", "version": "1.0.0"}
            })
            .to_string(),
        )
        .await;
    let err_a = ws_a_disabled.recv_json().await.expect("err frame A");
    assert_eq!(err_a["type"], "error");
    assert_eq!(err_a["code"], "unavailable");
    assert!(ws_a_disabled.recv_json().await.is_none());

    // 插件 B 仍不受停用 A 影响
    let list_b_after = gw
        .shared
        .browser
        .list(plugin_b, json!({}))
        .expect("list B after disable A");
    assert_eq!(list_b_after.as_array().expect("arr").len(), 1);
    assert_eq!(list_b_after[0]["conn_id"], conn_b);

    gw.shutdown();
    gw.wait().await;
}
