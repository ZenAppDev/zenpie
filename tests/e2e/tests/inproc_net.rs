//! Layer A（`inproc`）：E2E-LOADER-006——纯 Rust `reqwest` + `rustls-graviola` 出站链路。
//!
//! 真实 Wasm 插件 → 宿主 `http-send`（白名单守门）→ `ReqwestTransport` → 本地 TLS 服务，
//! 分别直连、经 HTTP `CONNECT` 代理、经 SOCKS5（`socks5h://`）代理，且只信任测试自签 CA。
//! 构建侧的 `CC=/bin/false` 断言由 CI `Gateway Build (no C compiler)` 覆盖。

#![forbid(unsafe_code)]

use std::sync::Arc;

use serde_json::{Value, json};
use zenpie_core::net::NetConfig;
use zenpie_e2e::netfakes::{ConnectProxy, PlainServer, Socks5Proxy, TlsServer, test_ca_pem};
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

fn provider(
    rt: &WasmRuntime,
    config: &NetConfig,
    id: &str,
    allow_private_network: bool,
) -> Arc<WasmPlugin> {
    let mut spec = PluginSpec::new(id, Slot::Provider).allow_hosts(&["localhost"]);
    spec.capabilities.allow_private_network = allow_private_network;
    let manifest = spec.to_manifest();
    let module = rt
        .compile(guest_wasm(GuestVariant::Gateway), &manifest)
        .expect("compile");
    let public = zenpie_core::net::plugin_http_client(config, true).expect("public client");
    let private = zenpie_core::net::plugin_http_client(config, false).expect("private client");
    rt.plugin(
        module,
        &manifest,
        HostServices {
            http: Some(Arc::new(ReqwestTransport::new(public))),
            http_private: Some(Arc::new(ReqwestTransport::new(private))),
            ..HostServices::default()
        },
    )
}

async fn provider_get(
    plugin: &Arc<WasmPlugin>,
    url: &str,
) -> Result<zenpie_host::wasm::CallOutput, PluginError> {
    let args = json!({"provider-id": "passthrough", "cred": {}, "req": {"method": "GET", "url": url, "headers": [], "body": null}});
    plugin
        .call(
            &CallContext::host(),
            "provider",
            "call",
            serde_json::to_vec(&args).expect("json"),
        )
        .await
        .map_err(CallError::into_plugin_error)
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

/// provider 只有声明内网能力后才能访问 DNS 解析到回环地址的白名单主机。
#[tokio::test]
async fn e2e_loader_006_provider_private_dns_requires_capability() {
    let server = PlainServer::start().await;
    let url = server.url("/private-dns");
    let config = net(None, false);
    let rt = WasmRuntime::default();

    let denied = provider_get(&provider(&rt, &config, "public-only-provider", false), &url)
        .await
        .expect("call")
        .into_result()
        .expect_err("默认 PublicDns 必须过滤回环解析结果");
    assert_eq!(denied.code, ErrorCode::DeviceUnavailable, "{denied}");

    let out = provider_get(&provider(&rt, &config, "private-provider", true), &url)
        .await
        .expect("call");
    assert_eq!(out.value.as_ref().expect("value")["ok"]["status"], 200);
    let handle = out.value.as_ref().expect("value")["ok"]["body"]
        .as_u64()
        .expect("body handle") as u32;
    let body = out
        .take_body(handle)
        .expect("body")
        .collect()
        .await
        .expect("collect");
    assert_eq!(body, b"plain-ok /private-dns");
}

/// E2E-LOADER-006: 直连——信任测试 CA 时握手成功；不信任时 TLS 校验失败，不会降级成明文。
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

/// E2E-LOADER-006: 经 HTTP `CONNECT` 代理与 SOCKS5（`socks5h://`，域名由代理解析）完成 TLS 请求。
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

/// 出站不跟随重定向：上游 302 到私有地址时，插件拿到的是 302 本身，下一跳必须重新经过白名单。
#[tokio::test]
async fn e2e_loader_006_redirects_are_not_followed() {
    let server = TlsServer::start().await;
    let out = get(&plugin(&net(None, true)), &server.url("/redirect"))
        .await
        .expect("302 原样交给插件");
    assert_eq!(out["status"], 302, "{out}");
}
