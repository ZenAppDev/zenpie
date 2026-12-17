#![forbid(unsafe_code)]

use std::time::Duration;

use serde_json::{Value, json};
use zenpie_api::{AddPoolKeyRequest, NewKeyRequest};
use zenpie_desktop::client::AdminClient;
use zenpie_e2e::daemon::{Daemon, DaemonOptions, TEST_ADMIN_KEY, spawn_raw};

fn http() -> reqwest::Client {
    zenpie_e2e::daemon::http_client()
}

async fn get_status(url: &str, header: Option<(&str, &str)>) -> u16 {
    let mut req = http().get(url);
    if let Some((k, v)) = header {
        req = req.header(k, v);
    }
    req.send().await.expect("send").status().as_u16()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn e2e_gateway_001_dual_plane_auth_encrypted_store_and_fail_closed() {
    let home = tempfile::tempdir().expect("home");
    let daemon = Daemon::start(home.path(), &DaemonOptions::default());
    let admin_url = format!("http://{}", daemon.admin);
    let inf = daemon.inference_url();

    assert_eq!(get_status(&format!("{admin_url}/healthz"), None).await, 200);
    assert_eq!(get_status(&format!("{inf}/healthz"), None).await, 200);

    assert_eq!(
        get_status(&format!("{admin_url}/api/v1/status"), None).await,
        401
    );
    assert_eq!(
        get_status(
            &format!("{admin_url}/api/v1/status"),
            Some(("x-zenpie-admin-key", "nope"))
        )
        .await,
        401
    );
    let admin = daemon.admin_client();
    let status = admin.status().await.expect("status");
    assert!(!status.safe_mode);
    assert_eq!(status.version, env!("CARGO_PKG_VERSION"));

    let models = format!("{inf}/v1/models");
    assert_eq!(
        get_status(
            &models,
            Some(("authorization", &format!("Bearer {TEST_ADMIN_KEY}")))
        )
        .await,
        401
    );
    let key = admin
        .add_api_key(&NewKeyRequest {
            label: "claude".into(),
            agent: Some("claude".into()),
            ..NewKeyRequest::default()
        })
        .await
        .expect("api key");
    assert!(key.secret.starts_with("zpk_"));
    let bearer = format!("Bearer {}", key.secret);
    assert_ne!(
        get_status(&models, Some(("authorization", &bearer))).await,
        401
    );
    assert_eq!(
        get_status(
            &format!("{admin_url}/api/v1/status"),
            Some(("x-zenpie-admin-key", &key.secret))
        )
        .await,
        401
    );

    admin
        .add_pool_key(
            "provider-std",
            "openai",
            &AddPoolKeyRequest {
                label: "main".into(),
                secret: "sk-plaintext-0001".into(),
                weight: 1,
                priority: 0,
            },
        )
        .await
        .expect("pool key");
    let on_disk = std::fs::read_to_string(home.path().join("data/gateway.json")).expect("config");
    assert!(
        on_disk.contains("enc:v1:") && !on_disk.contains("sk-plaintext-0001"),
        "明文不得落盘"
    );
    assert!(!on_disk.contains(&key.secret), "API Key 只存哈希");
    let pools = admin.keypools().await.expect("pools");
    assert_eq!(pools[0].keys[0].masked, "sk-p••••0001");

    let mut events = admin.events().await.expect("events");
    let hello = events.next().await.expect("hello").expect("ok");
    assert_eq!(hello.event, "hello");
    admin
        .put_settings("router-core", "default", &json!({"routes": {}}))
        .await
        .expect("settings");
    let ev = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let ev = events.next().await.expect("event").expect("ok");
            if ev.event == "config.changed" {
                break ev;
            }
        }
    })
    .await
    .expect("收到 config.changed");
    assert!(ev.revision > hello.revision);

    let (ok, out) = daemon.cli(&["admin-header", "add", "--label", "laptop"]);
    assert!(ok, "{out}");
    let issued: Value = serde_json::from_str(&out).expect("json");
    let laptop = AdminClient::new(
        format!("http://{}", daemon.admin),
        issued["secret"].as_str().expect("secret"),
    )
    .expect("client");
    assert!(laptop.status().await.is_ok());
    let (ok, out) = daemon.cli(&["status"]);
    assert!(ok && out.contains("revision"), "{out}");

    let second = spawn_raw(home.path(), &DaemonOptions::default())
        .wait_with_output()
        .expect("second");
    assert!(!second.status.success());
    assert!(
        String::from_utf8_lossy(&second.stderr).contains("已有 zenpie 网关实例"),
        "{}",
        String::from_utf8_lossy(&second.stderr)
    );

    assert!(daemon.stop(), "优雅停机应以 0 退出");

    let wrong = DaemonOptions {
        master_key: "ff".repeat(32),
        ..DaemonOptions::default()
    };
    let out = spawn_raw(home.path(), &wrong)
        .wait_with_output()
        .expect("wrong key");
    assert!(!out.status.success());
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("无法解密"),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );

    std::fs::write(home.path().join("data/gateway.json"), "{broken").expect("corrupt");
    let out = spawn_raw(home.path(), &DaemonOptions::default())
        .wait_with_output()
        .expect("corrupt");
    assert!(!out.status.success());
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("格式错误"),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}
