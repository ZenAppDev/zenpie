use std::io::{Cursor, Read};
use std::net::SocketAddr;
use std::path::Path;

use base64::Engine as _;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use zenpie_api::{ADMIN_HEADER, paths};
use zenpie_core::crypto::MasterKey;
use zenpie_host::bus::ErrorCode;
use zenpie_host::wasm::{BrowserRelayService, HttpPolicy};
use zenpie_x::dirs::Dirs;

use super::ext::{
    CONFIG_FILE_NAME, ZIP_ROOT_FOLDER, normalize_ws_url, read_plugin_extension_assets,
    resolve_confined_install_dir,
};
use super::keys::BrowserKeyStore;
use super::validate_extension_origin;
use crate::gateway::{GatewayOptions, RunningGateway, start};

pub(super) const TEST_ADMIN_KEY: &str = "zpa_browser_test_admin_key";
pub(super) const CHROME_ORIGIN: &str = "chrome-extension://dmlhojidlfnkgamkekjhacgkpanbkeko";
pub(super) const MOZ_ORIGIN: &str = "moz-extension://550e8400-e29b-41d4-a716-446655440000";

pub(super) async fn read_json(resp: reqwest::Response) -> Value {
    let bytes = resp.bytes().await.expect("resp bytes");
    serde_json::from_slice(&bytes).expect("resp json")
}

fn with_json(req: reqwest::RequestBuilder, body: &Value) -> reqwest::RequestBuilder {
    req.header("content-type", "application/json")
        .body(serde_json::to_vec(body).expect("ser json"))
}

/// 极简纯 Rust RFC 6455 测试客户端：覆盖原始 HTTP 升级响应码、掩码文本/Ping/Pong/Close 帧与异常断连。
pub(super) struct RawWsClient {
    stream: TcpStream,
    buf: Vec<u8>,
    auto_pong: bool,
}

pub(super) enum WsFrame {
    Text(String),
    Ping(Vec<u8>),
    Pong(Vec<u8>),
    Close,
}

impl RawWsClient {
    pub(super) async fn upgrade(
        addr: SocketAddr,
        path: &str,
        origin: Option<&str>,
    ) -> Result<Self, (u16, String)> {
        let mut stream = TcpStream::connect(addr).await.expect("tcp connect");
        let nonce = base64::engine::general_purpose::STANDARD.encode(b"0123456789abcdef");
        let mut req = format!(
            "GET {path} HTTP/1.1\r\nHost: {addr}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: {nonce}\r\n"
        );
        if let Some(o) = origin {
            req.push_str(&format!("Origin: {o}\r\n"));
        }
        req.push_str("\r\n");
        stream
            .write_all(req.as_bytes())
            .await
            .expect("write upgrade");

        let mut buf = Vec::new();
        let mut tmp = [0u8; 4096];
        let header_end = loop {
            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                break pos + 4;
            }
            let n = stream.read(&mut tmp).await.expect("read upgrade resp");
            assert!(n > 0, "EOF before HTTP response headers");
            buf.extend_from_slice(&tmp[..n]);
        };
        let header_str = String::from_utf8_lossy(&buf[..header_end]).to_string();
        let status_code = header_str
            .lines()
            .next()
            .and_then(|line| line.split_whitespace().nth(1))
            .and_then(|code| code.parse::<u16>().ok())
            .expect("http status code");
        let leftover = buf.split_off(header_end);
        if status_code != 101 {
            let body = String::from_utf8_lossy(&leftover).to_string();
            return Err((status_code, body));
        }
        Ok(Self {
            stream,
            buf: leftover,
            auto_pong: true,
        })
    }

    pub(super) fn set_auto_pong(&mut self, auto_pong: bool) {
        self.auto_pong = auto_pong;
    }

    async fn send_frame(&mut self, opcode: u8, payload: &[u8]) {
        let mask = [0x12u8, 0x34, 0x56, 0x78];
        let mut out = Vec::with_capacity(payload.len() + 14);
        out.push(0x80 | (opcode & 0x0f));
        if payload.len() < 126 {
            out.push(0x80 | (payload.len() as u8));
        } else if payload.len() <= u16::MAX as usize {
            out.push(0x80 | 126);
            out.extend_from_slice(&(payload.len() as u16).to_be_bytes());
        } else {
            out.push(0x80 | 127);
            out.extend_from_slice(&(payload.len() as u64).to_be_bytes());
        }
        out.extend_from_slice(&mask);
        for (i, &b) in payload.iter().enumerate() {
            out.push(b ^ mask[i % 4]);
        }
        self.stream.write_all(&out).await.expect("write ws frame");
    }

    pub(super) async fn send_text(&mut self, text: &str) {
        self.send_frame(0x1, text.as_bytes()).await;
    }

    pub(super) async fn send_ping(&mut self, payload: &[u8]) {
        self.send_frame(0x9, payload).await;
    }

    async fn read_exact_buffered(&mut self, n: usize) -> Option<Vec<u8>> {
        let mut tmp = [0u8; 4096];
        while self.buf.len() < n {
            match self.stream.read(&mut tmp).await {
                Ok(0) | Err(_) => return None,
                Ok(k) => self.buf.extend_from_slice(&tmp[..k]),
            }
        }
        Some(self.buf.drain(..n).collect())
    }

    pub(super) async fn recv_frame(&mut self) -> Option<WsFrame> {
        loop {
            let head = self.read_exact_buffered(2).await?;
            let opcode = head[0] & 0x0f;
            let masked = (head[1] & 0x80) != 0;
            let mut len = (head[1] & 0x7f) as usize;
            if len == 126 {
                let ext = self.read_exact_buffered(2).await?;
                len = u16::from_be_bytes([ext[0], ext[1]]) as usize;
            } else if len == 127 {
                let ext = self.read_exact_buffered(8).await?;
                len = u64::from_be_bytes([
                    ext[0], ext[1], ext[2], ext[3], ext[4], ext[5], ext[6], ext[7],
                ]) as usize;
            }
            let mask_key = if masked {
                let m = self.read_exact_buffered(4).await?;
                Some([m[0], m[1], m[2], m[3]])
            } else {
                None
            };
            let mut payload = self.read_exact_buffered(len).await?;
            if let Some(m) = mask_key {
                for (i, b) in payload.iter_mut().enumerate() {
                    *b ^= m[i % 4];
                }
            }
            match opcode {
                0x1 => {
                    return Some(WsFrame::Text(
                        String::from_utf8(payload).expect("utf8 text"),
                    ));
                }
                0x8 => return Some(WsFrame::Close),
                0x9 => {
                    if self.auto_pong {
                        self.send_frame(0xA, &payload).await;
                    } else {
                        return Some(WsFrame::Ping(payload));
                    }
                }
                0xA => return Some(WsFrame::Pong(payload)),
                _ => {}
            }
        }
    }

    pub(super) async fn recv_json(&mut self) -> Option<Value> {
        loop {
            match self.recv_frame().await? {
                WsFrame::Text(t) => return Some(serde_json::from_str(&t).expect("ws json")),
                WsFrame::Ping(_) | WsFrame::Pong(_) => continue,
                WsFrame::Close => return None,
            }
        }
    }
}

pub(super) fn write_test_browser_plugin_for(
    plugins_dir: &Path,
    plugin_id: &str,
    version: &str,
    bg_body: &str,
) {
    let dir = plugins_dir.join(plugin_id);
    let ext_dir = dir.join("assets").join("ext");
    std::fs::create_dir_all(ext_dir.join("icons")).expect("mkdir assets/ext/icons");
    std::fs::write(
        dir.join("plugin.toml"),
        format!(
            r#"
schema_version = 1
id = "{plugin_id}"
name = "Browser Relay ({plugin_id})"
version = "{version}"
abi_version = "1.2"
kind = "declarative"
activation = "lazy"
repository = "https://github.com/ZenAppDev/zenpie-plugins"
description = "测试用受控浏览器插件"

[capabilities]
storage = true
browser_relay = true

[[modules]]
slot = "tools"
name = "default"
cardinality = "multi"
"#
        ),
    )
    .expect("write plugin.toml");
    std::fs::write(
        ext_dir.join("manifest.json"),
        serde_json::to_vec_pretty(&json!({
            "manifest_version": 3,
            "name": format!("ZenPie Browser ({plugin_id})"),
            "version": version,
        }))
        .expect("manifest json"),
    )
    .expect("write manifest.json");
    std::fs::write(ext_dir.join("background.js"), bg_body).expect("write background.js");
    std::fs::write(ext_dir.join("icons").join("icon.png"), b"PNG-STUB").expect("write icon");
    // 源目录中故意放置占位 zenpie-config.js，验证宿主永远用真实注入配置覆盖
    std::fs::write(
        ext_dir.join(CONFIG_FILE_NAME),
        "globalThis.ZENPIE_BROWSER_CONFIG={\"key\":\"FAKE\"};",
    )
    .expect("write decoy config");
}

pub(super) fn write_test_browser_plugin(plugins_dir: &Path, version: &str, bg_body: &str) {
    write_test_browser_plugin_for(plugins_dir, "tools-browser", version, bg_body);
}

pub(super) async fn start_test_gateway(dir: &Path) -> RunningGateway {
    let mut opts = GatewayOptions::local(Dirs::under(dir));
    opts.inference_addr = SocketAddr::from(([127, 0, 0, 1], 0));
    opts.admin_addr = SocketAddr::from(([127, 0, 0, 1], 0));
    opts.http_policy = HttpPolicy::permissive_for_tests();
    opts.bootstrap_admin_key = Some(TEST_ADMIN_KEY.into());
    opts.ipc = false;
    start(opts).await.expect("start gateway")
}

pub(super) async fn activate_browser_plugin_for(gw: &RunningGateway, plugin_id: &str) {
    gw.shared.refresh_plugins().await.expect("refresh plugins");
    let sha = gw
        .shared
        .plugin_infos()
        .into_iter()
        .find(|p| p.id == plugin_id)
        .and_then(|p| p.sha256)
        .expect("browser plugin sha256");
    gw.shared
        .confirm_plugin(plugin_id, &sha)
        .await
        .expect("confirm plugin");
    gw.shared
        .set_enabled(plugin_id, true)
        .await
        .expect("enable plugin");
}

pub(super) async fn activate_browser_plugin(gw: &RunningGateway) {
    activate_browser_plugin_for(gw, "tools-browser").await;
}

pub(super) fn parse_config_js(js: &str) -> Value {
    let marker = "globalThis.ZENPIE_BROWSER_CONFIG=";
    let start = js.find(marker).expect("config marker") + marker.len();
    let rest = &js[start..];
    let end = rest.rfind(';').expect("trailing semicolon");
    serde_json::from_str(&rest[..end]).expect("config json")
}

pub(super) fn http_client() -> reqwest::Client {
    zenpie_core::net::http_client(&zenpie_core::net::NetConfig {
        no_proxy: true,
        ..zenpie_core::net::NetConfig::default()
    })
    .expect("http client")
}

#[test]
fn browser_key_store_encrypts_persists_verifies_rotates_and_fails_closed() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let master = MasterKey::generate().expect("master key");
    let mut store = BrowserKeyStore::load(tmp.path(), master.clone()).expect("load empty");
    assert!(!store.summary(None).has_key);
    assert!(!store.summary(Some("tools-browser")).has_key);

    let (mat1, revoked1) = store
        .ensure_own_key("tools-browser", false)
        .expect("create key a");
    assert!(revoked1.is_empty());
    assert!(mat1.key_id.starts_with("bkey_"));
    assert!(mat1.secret.starts_with("zpb_"));
    assert!(!mat1.rotated);

    // 第二个插件获得独立 own key，互不串扰
    let (mat_b, revoked_b) = store
        .ensure_own_key("plugin-b", false)
        .expect("create key b");
    assert!(revoked_b.is_empty());
    assert_ne!(mat_b.key_id, mat1.key_id);
    assert_ne!(mat_b.secret, mat1.secret);
    assert_eq!(
        store.summary(Some("tools-browser")).key_id.as_deref(),
        Some(mat1.key_id.as_str())
    );
    assert_eq!(
        store.summary(Some("plugin-b")).key_id.as_deref(),
        Some(mat_b.key_id.as_str())
    );
    assert!(!store.summary(Some("plugin-c")).has_key);

    // 落盘必须加密，且不包含明文 zpb_
    let raw_file = std::fs::read_to_string(tmp.path().join("browser-keys.json")).expect("read");
    assert!(raw_file.contains("enc:v1:"));
    assert!(!raw_file.contains(&mat1.secret));
    assert!(!raw_file.contains(&mat_b.secret));
    assert!(!raw_file.contains("zpb_"));

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(tmp.path().join("browser-keys.json"))
            .expect("meta")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
    }

    // Debug 与 summary 不泄漏明文
    let debug_str = format!(
        "{mat1:?} {store:?} {:?}",
        store.summary(Some("tools-browser"))
    );
    assert!(!debug_str.contains(&mat1.secret));

    // 相同 MasterKey 重载后验证通过且归属 plugin_id 准确
    let reloaded = BrowserKeyStore::load(tmp.path(), master.clone()).expect("reload");
    let verified_a = reloaded
        .verify(&mat1.key_id, &mat1.secret)
        .expect("valid key a");
    assert_eq!(verified_a.key_id, mat1.key_id);
    assert_eq!(verified_a.plugin_id, "tools-browser");
    assert!(verified_a.own);
    let verified_b = reloaded
        .verify(&mat_b.key_id, &mat_b.secret)
        .expect("valid key b");
    assert_eq!(verified_b.plugin_id, "plugin-b");
    assert!(reloaded.verify(&mat1.key_id, "zpb_wrong_secret").is_none());
    assert!(reloaded.verify("bkey_wrong", &mat1.secret).is_none());
    assert!(reloaded.verify("", &mat1.secret).is_none());

    // 不同 MasterKey 必须 fail-closed
    let wrong_master = MasterKey::generate().expect("wrong master");
    assert!(BrowserKeyStore::load(tmp.path(), wrong_master).is_err());

    // 篡改磁盘上记录的 plugin_id 必须因 AAD 不匹配 fail-closed
    let tampered_dir = tempfile::tempdir().expect("tampered dir");
    let tampered = raw_file.replace("\"plugin-b\"", "\"plugin-evil\"");
    std::fs::write(tampered_dir.path().join("browser-keys.json"), tampered).expect("write");
    assert!(BrowserKeyStore::load(tampered_dir.path(), master.clone()).is_err());

    // 幂等复用不轮换
    let (mat_same, revoked_same) = store
        .ensure_own_key("tools-browser", false)
        .expect("reuse key");
    assert_eq!(mat_same.key_id, mat1.key_id);
    assert_eq!(mat_same.secret, mat1.secret);
    assert!(revoked_same.is_empty());

    // 仅轮换 tools-browser：吊销旧 A，不影响 plugin-b
    let (mat2, revoked2) = store
        .ensure_own_key("tools-browser", true)
        .expect("rotate key a");
    assert!(mat2.rotated);
    assert_ne!(mat2.key_id, mat1.key_id);
    assert_ne!(mat2.secret, mat1.secret);
    assert_eq!(revoked2, vec![mat1.key_id.clone()]);
    assert!(store.verify(&mat1.key_id, &mat1.secret).is_none());
    assert_eq!(
        store
            .verify(&mat2.key_id, &mat2.secret)
            .expect("new a")
            .plugin_id,
        "tools-browser"
    );
    assert_eq!(
        store
            .verify(&mat_b.key_id, &mat_b.secret)
            .expect("b unaffected")
            .plugin_id,
        "plugin-b"
    );

    // 旧版无 plugin_id 记录自动迁移归属 tools-browser 且兼容旧 AAD
    let legacy_dir = tempfile::tempdir().expect("legacy dir");
    let legacy_secret = "zpb_legacy_secret_value_for_migration_test_12345";
    let legacy_enc = master
        .seal("browser_keys/bkey_legacy0001", legacy_secret.as_bytes())
        .expect("seal legacy");
    let legacy_json = json!({
        "schema_version": 1,
        "keys": [{
            "id": "bkey_legacy0001",
            "label": "own",
            "own": true,
            "sha256": zenpie_core::crypto::hash_secret(legacy_secret),
            "secret_enc": legacy_enc,
            "created_at": 1700000000u64,
        }]
    });
    std::fs::write(
        legacy_dir.path().join("browser-keys.json"),
        serde_json::to_vec_pretty(&legacy_json).expect("ser legacy"),
    )
    .expect("write legacy");
    let mut migrated = BrowserKeyStore::load(legacy_dir.path(), master).expect("load legacy");
    let mv = migrated
        .verify("bkey_legacy0001", legacy_secret)
        .expect("verify legacy");
    assert_eq!(mv.plugin_id, "tools-browser");
    assert!(mv.own);
    let (reused_legacy, _) = migrated
        .ensure_own_key("tools-browser", false)
        .expect("reuse legacy");
    assert_eq!(reused_legacy.key_id, "bkey_legacy0001");
    assert_eq!(reused_legacy.secret, legacy_secret);
}

#[test]
fn origin_and_ws_url_validation_enforce_strict_rules() {
    assert!(validate_extension_origin(Some(CHROME_ORIGIN)).is_ok());
    assert!(validate_extension_origin(Some(MOZ_ORIGIN)).is_ok());

    for bad in [
        None,
        Some(""),
        Some("null"),
        Some("http://127.0.0.1:3625"),
        Some("https://example.com"),
        Some("file:///etc/passwd"),
        Some("chrome-extension://"),
        Some("chrome-extension://abc/evil"),
        Some("chrome-extension://user@host"),
        Some("chrome-extension://.."),
        Some("moz-extension://foo?bar=1"),
    ] {
        assert!(
            validate_extension_origin(bad).is_err(),
            "Origin `{bad:?}` 必须被拒绝"
        );
    }

    assert_eq!(
        normalize_ws_url("http://127.0.0.1:3625").expect("http"),
        "ws://127.0.0.1:3625/v1/browser/extension"
    );
    assert_eq!(
        normalize_ws_url("https://gw.example.com/").expect("https"),
        "wss://gw.example.com/v1/browser/extension"
    );
    assert_eq!(
        normalize_ws_url("wss://gw.example.com/v1/browser/extension").expect("wss"),
        "wss://gw.example.com/v1/browser/extension"
    );
    assert!(normalize_ws_url("javascript:alert(1)").is_err());
    assert!(normalize_ws_url("http://user:pass@127.0.0.1:3625").is_err());
}

#[test]
fn assets_and_target_path_confinement_rejects_symlinks_and_traversal() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let dirs = Dirs::under(tmp.path());
    dirs.ensure().expect("ensure dirs");
    write_test_browser_plugin(&dirs.plugins(), "0.1.0", "console.log('ok');");

    let ext_root = dirs.data.join("browser-extension");
    assert_eq!(
        resolve_confined_install_dir(&ext_root, None).expect("default"),
        ext_root
    );
    assert_eq!(
        resolve_confined_install_dir(&ext_root, Some("profile-a")).expect("rel subpath"),
        ext_root.join("profile-a")
    );
    assert!(resolve_confined_install_dir(&ext_root, Some("../escape")).is_err());
    assert!(resolve_confined_install_dir(&ext_root, Some("a/../../escape")).is_err());
    let outside = tempfile::tempdir().expect("outside");
    assert!(
        resolve_confined_install_dir(&ext_root, Some(&outside.path().display().to_string()))
            .is_err(),
        "超出受控边界的绝对路径必须被拒绝"
    );

    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;

        // 1. 目标目录内符号链接逃逸 -> 拒绝
        std::fs::create_dir_all(&ext_root).expect("mkdir ext_root");
        symlink(outside.path(), ext_root.join("escape-link")).expect("symlink target");
        assert!(
            resolve_confined_install_dir(&ext_root, Some("escape-link")).is_err(),
            "目标目录符号链接逃逸必须被拒绝"
        );
        assert!(
            resolve_confined_install_dir(&ext_root, Some("escape-link/sub")).is_err(),
            "目标子路径符号链接逃逸必须被拒绝"
        );

        // 2. 插件 assets/ext 内符号链接指向宿主敏感文件 -> 拒绝
        let secret_file = dirs.data.join("master.key");
        std::fs::write(&secret_file, "top-secret-master-key").expect("write secret");
        let plugin_dir = dirs.plugins().join("tools-browser");
        symlink(
            &secret_file,
            plugin_dir.join("assets").join("ext").join("leak.txt"),
        )
        .expect("symlink leak");
        let err = read_plugin_extension_assets(&dirs.plugins(), &plugin_dir)
            .expect_err("符号链接资产必须被拒绝");
        assert_eq!(err.code, ErrorCode::InvalidInput);
    }
}

#[tokio::test]
async fn admin_routes_install_zip_inject_config_and_status_never_leaks_key() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let gw = start_test_gateway(tmp.path()).await;
    let client = http_client();
    let admin_base = format!("http://{}", gw.admin_addr);

    // 1. 未带管理密钥全部返回 401
    for (method, path) in [
        (reqwest::Method::GET, paths::BROWSER_STATUS),
        (reqwest::Method::POST, paths::BROWSER_SETUP),
        (reqwest::Method::GET, paths::BROWSER_EXTENSION_ZIP),
    ] {
        let resp = client
            .request(method, format!("{admin_base}{path}"))
            .send()
            .await
            .expect("unauth req");
        assert_eq!(resp.status(), 401, "{path} 未鉴权必须返回 401");
    }

    // 2. 无激活插件：status 返回 enabled=false；setup / zip 返回 503
    let st_inactive = read_json(
        client
            .get(format!("{admin_base}{}", paths::BROWSER_STATUS))
            .header(ADMIN_HEADER, TEST_ADMIN_KEY)
            .send()
            .await
            .expect("status"),
    )
    .await;
    assert_eq!(st_inactive["enabled"], false);
    assert_eq!(st_inactive["installed"], false);

    let setup_inactive = client
        .post(format!("{admin_base}{}", paths::BROWSER_SETUP))
        .header(ADMIN_HEADER, TEST_ADMIN_KEY)
        .send()
        .await
        .expect("setup inactive");
    assert_eq!(setup_inactive.status(), 503);

    let zip_inactive = client
        .get(format!("{admin_base}{}", paths::BROWSER_EXTENSION_ZIP))
        .header(ADMIN_HEADER, TEST_ADMIN_KEY)
        .send()
        .await
        .expect("zip inactive");
    assert_eq!(zip_inactive.status(), 503);

    // 3. 安装并启用 tools-browser 插件
    write_test_browser_plugin(&gw.shared.dirs.plugins(), "0.2.3", "console.log('v2');");
    activate_browser_plugin(&gw).await;

    // 4. 预先在安装目录放一个陈旧文件，验证二次原子释放清理旧残留
    let default_dir = gw
        .shared
        .browser
        .plugin_ext_install_root("tools-browser")
        .expect("plugin ext root");
    std::fs::create_dir_all(&default_dir).expect("mkdir default_dir");
    std::fs::write(default_dir.join("stale.js"), "old").expect("write stale");

    // 5. POST /api/v1/browser/setup 释放扩展并注入 zenpie-config.js
    let setup_resp = read_json(
        with_json(
            client
                .post(format!("{admin_base}{}", paths::BROWSER_SETUP))
                .header(ADMIN_HEADER, TEST_ADMIN_KEY),
            &json!({}),
        )
        .send()
        .await
        .expect("setup"),
    )
    .await;
    assert_eq!(setup_resp["ok"], true);
    assert_eq!(setup_resp["version"], "0.2.3");
    let key_id = setup_resp["key_id"].as_str().expect("key_id").to_string();
    assert!(
        !setup_resp.to_string().contains("zpb_"),
        "setup 响应不得泄漏 key"
    );
    assert!(!default_dir.join("stale.js").exists(), "陈旧文件必须被清理");

    let cfg_js =
        std::fs::read_to_string(default_dir.join(CONFIG_FILE_NAME)).expect("read zenpie-config.js");
    let cfg = parse_config_js(&cfg_js);
    assert_eq!(
        cfg["wsUrl"],
        format!("ws://{}{}", gw.inference_addr, paths::BROWSER_EXTENSION_WS)
    );
    assert_eq!(cfg["keyId"], key_id);
    let secret = cfg["key"].as_str().expect("secret").to_string();
    assert!(secret.starts_with("zpb_"));

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(default_dir.join(CONFIG_FILE_NAME))
            .expect("config meta")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
    }

    // 6. GET /api/v1/browser/extension.zip 返回带配置注入的合法 Zip
    let zip_resp = client
        .get(format!(
            "{admin_base}{}?gateway_url=https://remote.zenpie.test",
            paths::BROWSER_EXTENSION_ZIP
        ))
        .header(ADMIN_HEADER, TEST_ADMIN_KEY)
        .send()
        .await
        .expect("zip get");
    assert_eq!(zip_resp.status(), 200);
    assert_eq!(
        zip_resp
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok()),
        Some("application/zip")
    );
    assert_eq!(
        zip_resp
            .headers()
            .get("cache-control")
            .and_then(|v| v.to_str().ok()),
        Some("no-store")
    );
    let zip_bytes = zip_resp.bytes().await.expect("zip bytes");
    assert_eq!(&zip_bytes[..4], b"PK\x03\x04");
    let mut archive = zip::ZipArchive::new(Cursor::new(zip_bytes.as_ref())).expect("open zip");
    let mut zip_cfg = String::new();
    archive
        .by_name(&format!("{ZIP_ROOT_FOLDER}/{CONFIG_FILE_NAME}"))
        .expect("zip config entry")
        .read_to_string(&mut zip_cfg)
        .expect("read zip config");
    let parsed_zip_cfg = parse_config_js(&zip_cfg);
    assert_eq!(
        parsed_zip_cfg["wsUrl"],
        "wss://remote.zenpie.test/v1/browser/extension"
    );
    assert_eq!(parsed_zip_cfg["keyId"], key_id);
    assert_eq!(parsed_zip_cfg["key"], secret);

    // 6b. POST /api/v1/browser/extension.zip 支持 JSON 参数并能轮换密钥
    let post_zip_resp = with_json(
        client
            .post(format!("{admin_base}{}", paths::BROWSER_EXTENSION_ZIP))
            .header(ADMIN_HEADER, TEST_ADMIN_KEY),
        &json!({"gateway_url": "https://docker.zenpie.test", "rotate_key": true}),
    )
    .send()
    .await
    .expect("zip post");
    assert_eq!(post_zip_resp.status(), 200);
    let post_zip_bytes = post_zip_resp.bytes().await.expect("post zip bytes");
    let mut post_archive =
        zip::ZipArchive::new(Cursor::new(post_zip_bytes.as_ref())).expect("open post zip");
    let mut post_zip_cfg = String::new();
    post_archive
        .by_name(&format!("{ZIP_ROOT_FOLDER}/{CONFIG_FILE_NAME}"))
        .expect("post zip config entry")
        .read_to_string(&mut post_zip_cfg)
        .expect("read post zip config");
    let parsed_post_zip = parse_config_js(&post_zip_cfg);
    assert_eq!(
        parsed_post_zip["wsUrl"],
        "wss://docker.zenpie.test/v1/browser/extension"
    );
    let key_id = parsed_post_zip["keyId"]
        .as_str()
        .expect("rotated keyId")
        .to_string();
    let secret = parsed_post_zip["key"]
        .as_str()
        .expect("rotated secret")
        .to_string();
    assert!(secret.starts_with("zpb_"));

    // 7. ext_control status / zip 与 GET /api/v1/browser 均不得泄漏 key
    let ext_status = gw
        .shared
        .browser
        .ext_control("tools-browser", json!({"action": "status"}))
        .await
        .expect("ext status");
    assert_eq!(ext_status["enabled"], true);
    assert_eq!(ext_status["installed"], true);
    assert_eq!(ext_status["key_id"], key_id);
    assert!(!ext_status.to_string().contains(&secret));
    assert!(!ext_status.to_string().contains("zpb_"));

    let ext_zip = gw
        .shared
        .browser
        .ext_control("tools-browser", json!({"action": "zip"}))
        .await
        .expect("ext zip");
    assert_eq!(ext_zip["ok"], true);
    assert_eq!(ext_zip["download_path"], paths::BROWSER_EXTENSION_ZIP);
    assert!(ext_zip["size_bytes"].as_u64().unwrap_or(0) > 50);
    assert!(!ext_zip.to_string().contains(&secret));
    assert!(!ext_zip.to_string().contains("zpb_"));

    let http_status = read_json(
        client
            .get(format!("{admin_base}{}", paths::BROWSER_STATUS))
            .header(ADMIN_HEADER, TEST_ADMIN_KEY)
            .send()
            .await
            .expect("http status"),
    )
    .await;
    assert_eq!(http_status["enabled"], true);
    assert_eq!(http_status["installed"], true);
    assert_eq!(http_status["has_key"], true);
    assert_eq!(http_status["key_id"], key_id);
    assert!(!http_status.to_string().contains(&secret));
    assert!(!http_status.to_string().contains("zpb_"));

    // 8. setup 路径穿越请求返回 400
    let bad_setup = with_json(
        client
            .post(format!("{admin_base}{}", paths::BROWSER_SETUP))
            .header(ADMIN_HEADER, TEST_ADMIN_KEY),
        &json!({"target_dir": "../escape"}),
    )
    .send()
    .await
    .expect("bad setup");
    assert_eq!(bad_setup.status(), 400);

    gw.shutdown();
    gw.wait().await;
}
