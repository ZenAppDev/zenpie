#![forbid(unsafe_code)]

use std::net::SocketAddr;

use desktop_model::client::AdminClient;
use desktop_model::hub::{self, Request, provider_std_instances};
use serde_json::json;
use tokio::sync::mpsc;
use zenpie_gateway::gateway::{GatewayOptions, start};
use zenpie_verify::TempDir;
use zenpie_x::dirs::Dirs;

const PLUGIN: &str = "provider-custom";

const PROVIDER_MANIFEST: &str = r#"
schema_version = 1
id = "provider-custom"
name = "Custom Provider"
version = "0.0.1"
abi_version = "1.1"
kind = "wasm"
activation = "lazy"
repository = "https://example.com/provider-custom"
description = "Test custom provider plugin."

[[modules]]
slot = "provider"
name = "default"
cardinality = "multi"
"#;

fn save(id: &str) -> Request {
    Request::SaveProviderStdInstance {
        plugin_id: PLUGIN.into(),
        id: id.into(),
        label: id.into(),
        protocol: "openai".into(),
        base_url: format!("https://{id}.example.com/v1"),
    }
}

fn delete(id: &str) -> Request {
    Request::DeleteProviderStdInstance {
        plugin_id: PLUGIN.into(),
        id: id.into(),
    }
}

#[tokio::test]
async fn vendors_saved_at_the_same_time_are_all_kept() {
    let tmp = TempDir::new("vendor-save");
    let admin_key = "zp-admin-verify-key-0123456789abcdef";
    let dirs = Dirs::under(&tmp.path().join("gateway"));
    let plugin_dir = dirs.plugins().join(PLUGIN);
    std::fs::create_dir_all(&plugin_dir).expect("create plugin dir");
    std::fs::write(plugin_dir.join("plugin.toml"), PROVIDER_MANIFEST).expect("write manifest");
    std::fs::write(plugin_dir.join("plugin.wasm"), b"\0asm\x01\0\0\0").expect("write wasm");
    let mut opts = GatewayOptions::local(dirs);
    opts.inference_addr = SocketAddr::from(([127, 0, 0, 1], 0));
    opts.admin_addr = SocketAddr::from(([127, 0, 0, 1], 0));
    opts.ipc = false;
    opts.allow_stdio_mcp = false;
    opts.bootstrap_admin_key = Some(admin_key.into());
    let gw = start(opts).await.expect("start gateway");
    let admin = AdminClient::new(format!("http://{}", gw.admin_addr), admin_key).expect("client");
    admin
        .put_settings(PLUGIN, "default", &json!({"instances": {"old": {"kind": "openai", "base_url": "https://old.example.com", "label": "old"}}}))
        .await
        .expect("seed settings");

    let (reply, _replies) = mpsc::unbounded_channel();
    let run = |request| hub::run(request, &admin, reply.clone());
    let done = tokio::join!(
        run(save("a")),
        run(save("b")),
        run(save("c")),
        run(delete("old"))
    );
    assert!(
        done.0.is_some() && done.1.is_some() && done.2.is_some() && done.3.is_some(),
        "every request reported success: {done:?}"
    );

    let settings = admin.settings(PLUGIN, "default").await.expect("settings");
    let mut kept: Vec<_> = provider_std_instances(&settings)
        .into_iter()
        .map(|i| i.id)
        .collect();
    kept.sort();
    assert_eq!(kept, ["a", "b", "c"]);
    let mut hosts = admin.granted_hosts(PLUGIN).await.expect("hosts");
    hosts.sort();
    assert_eq!(hosts, ["a.example.com", "b.example.com", "c.example.com"]);

    gw.shutdown();
    gw.wait().await;
}
