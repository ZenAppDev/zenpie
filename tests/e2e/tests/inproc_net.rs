#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};
use zenpie_core::net::NetConfig;
use zenpie_e2e::netfakes::{ConnectProxy, Socks5Proxy, TlsServer, test_ca_pem};
use zenpie_e2e::{GuestVariant, PluginSpec, guest_wasm};
use zenpie_host::Slot;
use zenpie_host::bus::{CallContext, ErrorCode, PluginError};
use zenpie_host::wasm::{CallError, HostServices, ReqwestTransport, WasmPlugin, WasmRuntime};

fn net(proxy: Option<String>, trust_test_ca: bool) -> NetConfig {
    NetConfig {
        proxy: proxy.clone(),
        no_proxy: proxy.is_none(),
        extra_roots_pem: if trust_test_ca {
            vec![test_ca_pem()]
        } else {
            Vec::new()
        },
        native_roots: false,
        webpki_roots: false,
        ..NetConfig::default()
    }
}

fn plugin(config: &NetConfig) -> Arc<WasmPlugin> {
    let rt = WasmRuntime::default();
    let spec = PluginSpec::new("net-probe", Slot::Observer).allow_hosts(&["localhost"]);
    let manifest = spec.to_manifest();
    let module = rt
        .compile(guest_wasm(GuestVariant::Gateway), &manifest)
        .expect("compile");
    let transport = ReqwestTransport::from_config(config).expect("纯 Rust 客户端必须可构建");
    rt.plugin(
        module,
        &manifest,
        HostServices {
            http: Some(Arc::new(transport)),
            ..HostServices::default()
        },
    )
}

async fn get(plugin: &Arc<WasmPlugin>, url: &str) -> Result<Value, PluginError> {
    let args = json!({"event-type": "http", "payload": {"req": {"method": "GET", "url": url, "headers": [], "body": null}}});
    plugin
        .call(
            &CallContext::host(),
            "observer",
            "on-event",
            serde_json::to_vec(&args).expect("json"),
        )
        .await
        .map_err(CallError::into_plugin_error)?
        .into_result()
}

fn error_text(error: &reqwest::Error) -> String {
    let mut text = error.to_string();
    let mut source = std::error::Error::source(error);
    while let Some(error) = source {
        text.push_str(&format!(": {error}"));
        source = error.source();
    }
    text
}

#[tokio::test]
async fn e2e_loader_006_private_network_client_uses_injected_dns() {
    let mut config = net(None, false);
    config.connect_timeout = Duration::from_millis(50);
    config.dns_overrides = BTreeMap::from([
        (
            "ada.internal.test".to_string(),
            vec!["10.255.255.1".parse::<IpAddr>().expect("IP")],
        ),
        (
            "loopback.internal.test".to_string(),
            vec!["127.0.0.1".parse::<IpAddr>().expect("IP")],
        ),
        (
            "metadata.bad.test".to_string(),
            vec!["169.254.169.254".parse::<IpAddr>().expect("IP")],
        ),
        (
            "linklocal.bad.test".to_string(),
            vec!["fe80::1".parse::<IpAddr>().expect("IP")],
        ),
    ]);
    let client = zenpie_core::net::plugin_http_client(&config, true).expect("plugin client");

    for url in [
        "http://ada.internal.test:9",
        "http://loopback.internal.test:9",
    ] {
        if let Err(err) = client.get(url).send().await {
            assert!(
                !error_text(&err).contains("主机未解析到"),
                "插件客户端不得在内网/回环 DNS 阶段拒绝 {url}：{err:?}"
            );
        }
    }

    for bad_url in [
        "http://metadata.bad.test:80",
        "http://linklocal.bad.test:80",
    ] {
        let err = client
            .get(bad_url)
            .send()
            .await
            .expect_err("必须拒绝云元数据与链路本地解析结果");
        assert!(
            error_text(&err).contains("主机未解析到允许的公网、内网或回环地址"),
            "{bad_url}: {err:?}"
        );
    }
}

#[tokio::test]
async fn e2e_loader_006_tls_with_self_signed_ca() {
    let server = TlsServer::start().await;
    let ok = get(&plugin(&net(None, true)), &server.url("/direct"))
        .await
        .expect("自签 CA 握手");
    assert_eq!(ok, json!({"status": 200, "body": "tls-ok /direct"}));

    let err = get(&plugin(&net(None, false)), &server.url("/untrusted"))
        .await
        .expect_err("不信任的证书必须失败");
    assert_ne!(
        err.code,
        ErrorCode::CapabilityDenied,
        "失败点应在 TLS 而非授权：{err}"
    );
}

#[tokio::test]
async fn e2e_loader_006_http_connect_and_socks5_proxies() {
    let server = TlsServer::start().await;

    let http_proxy = ConnectProxy::start().await;
    let ok = get(
        &plugin(&net(Some(http_proxy.url()), true)),
        &server.url("/via-connect"),
    )
    .await
    .expect("经 CONNECT 代理");
    assert_eq!(ok["body"], "tls-ok /via-connect");
    assert_eq!(
        http_proxy.targets(),
        vec![format!("localhost:{}", server.port())]
    );

    let socks = Socks5Proxy::start().await;
    let ok = get(
        &plugin(&net(Some(socks.url()), true)),
        &server.url("/via-socks"),
    )
    .await
    .expect("经 SOCKS5 代理");
    assert_eq!(ok["body"], "tls-ok /via-socks");
    assert_eq!(
        socks.targets(),
        vec![format!("localhost:{}", server.port())],
        "socks5h 应由代理解析域名"
    );
}

#[tokio::test]
async fn e2e_loader_006_redirects_are_not_followed() {
    let server = TlsServer::start().await;
    let out = get(&plugin(&net(None, true)), &server.url("/redirect"))
        .await
        .expect("302 原样交给插件");
    assert_eq!(out["status"], 302, "{out}");
}
