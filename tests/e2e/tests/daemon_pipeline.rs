//! Layer B（`daemon`）与 Layer A 混合补充：中间件洋葱拦截链与异步只读观察者执行管线全链路验收
//! （`docs/architecture/12-middleware-and-observer.md` §8、`docs/architecture/06-e2e-testing.md` `E2E-ECO-001`）。
//!
//! 全部使用仓内 Hermetic Wasm 夹具（`tests/e2e/fixtures/guest`）+ 随机 `127.0.0.1:0` 双端口 + 本地 `axum` Fake 上游：
//! 零外网、零外部仓库依赖。

#![forbid(unsafe_code)]

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use serde_json::{Value, json};
use zenpie_api::{
    AddPoolKeyRequest, MiddlewareBinding, MiddlewareErrorPolicy, NewKeyRequest, ObserverBinding,
    ObserverCircuitState, PipelineConfig, PipelineSurface,
};
use zenpie_client::AdminClient;
use zenpie_e2e::daemon::{Daemon, DaemonOptions, TEST_ADMIN_KEY, http_client};
use zenpie_e2e::upstream::{Reply, Upstream};
use zenpie_e2e::{GuestVariant, guest_wasm};

/// 向 `home/data/plugins/<id>` 写入一个基于仓内 `GuestVariant::Gateway` 的 Hermetic Wasm 插件。
fn install_guest_plugin(
    home: &Path,
    id: &str,
    slot: zenpie_host::Slot,
    storage: bool,
    allow_local_http: bool,
) {
    let plugins_dir = home.join("data/plugins");
    std::fs::create_dir_all(&plugins_dir).expect("mkdir plugins");
    let mut spec = zenpie_e2e::PluginSpec::new(id, slot);
    spec.activation = zenpie_host::Activation::Eager;
    spec.capabilities.storage = storage;
    if allow_local_http {
        spec.capabilities.http_allow_hosts = vec!["127.0.0.1".into()];
    }
    spec.custom_entry_bytes = Some(guest_wasm(GuestVariant::Gateway).to_vec());
    spec.write_to_dir(&plugins_dir.join(id));
}

async fn activate_plugin(admin: &AdminClient, id: &str) {
    admin.enable(id).await.expect("enable");
    let sha = admin
        .plugins()
        .await
        .expect("plugins")
        .into_iter()
        .find(|p| p.id == id)
        .and_then(|p| p.sha256)
        .expect("sha256");
    admin.confirm(id, &sha).await.expect("confirm");
}

async fn setup_basic_route(admin: &AdminClient, upstream_base: &str) -> String {
    activate_plugin(admin, "e2e-router").await;
    activate_plugin(admin, "e2e-provider").await;
    admin
        .put_settings(
            "e2e-provider",
            "default",
            &json!({"base_url": upstream_base}),
        )
        .await
        .expect("provider settings");
    admin
        .put_settings(
            "e2e-router",
            "default",
            &json!({
                "candidates": [{
                    "plugin": "e2e-provider",
                    "provider": "passthrough",
                    "model": "gpt-test"
                }]
            }),
        )
        .await
        .expect("router settings");
    admin
        .add_pool_key(
            "e2e-provider",
            "passthrough",
            &AddPoolKeyRequest {
                label: "primary".into(),
                secret: "sk-topsecret-9999".into(),
                weight: 1,
                priority: 0,
            },
        )
        .await
        .expect("pool key");
    let key = admin
        .add_api_key(&NewKeyRequest {
            label: "tester".into(),
            agent: Some("claude".into()),
            ..NewKeyRequest::default()
        })
        .await
        .expect("api key");
    key.secret
}

async fn post_chat(
    inf_url: &str,
    api_key: &str,
    model: &str,
    extra_headers: &[(&str, &str)],
) -> reqwest::Response {
    let mut req = http_client()
        .post(format!("{inf_url}/v1/chat/completions"))
        .header("authorization", format!("Bearer {api_key}"))
        .header("content-type", "application/json");
    for (k, v) in extra_headers {
        req = req.header(*k, *v);
    }
    req.body(
        serde_json::to_vec(&json!({
            "model": model,
            "messages": [{"role": "user", "content": "ping"}]
        }))
        .expect("json"),
    )
    .send()
    .await
    .expect("send")
}

/// E2E-MW-001：顺序确定性（M1→M2→M3 / M3→M2→M1）、`middleware_meta` 透传、动态重排与 `M2` 短路洋葱对称。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn e2e_mw_001_order_symmetry_meta_and_short_circuit() {
    let home = tempfile::tempdir().expect("home");
    install_guest_plugin(
        home.path(),
        "e2e-router",
        zenpie_host::Slot::Router,
        false,
        false,
    );
    install_guest_plugin(
        home.path(),
        "e2e-provider",
        zenpie_host::Slot::Provider,
        false,
        true,
    );
    install_guest_plugin(
        home.path(),
        "mw-m1",
        zenpie_host::Slot::Middleware,
        false,
        false,
    );
    install_guest_plugin(
        home.path(),
        "mw-m2",
        zenpie_host::Slot::Middleware,
        false,
        false,
    );
    install_guest_plugin(
        home.path(),
        "mw-m3",
        zenpie_host::Slot::Middleware,
        false,
        false,
    );

    let upstream = Upstream::start().await;
    upstream.handler("POST", "/v1/chat/completions", |seen| {
        let order = seen.header("x-mw-req-order").unwrap_or_default();
        Some(Reply::json(
            200,
            &json!({"ok": true, "seen_req_order": order}),
        ))
    });

    let daemon = Daemon::start(home.path(), &DaemonOptions::default());
    let admin = daemon.admin_client();
    let api_key = setup_basic_route(&admin, &upstream.base_url()).await;

    for (id, tag) in [("mw-m1", "M1"), ("mw-m2", "M2"), ("mw-m3", "M3")] {
        activate_plugin(&admin, id).await;
        admin
            .put_settings(id, "default", &json!({"mode": "tag", "tag": tag}))
            .await
            .expect("mw settings");
    }

    // 显式按 [mw-m1, mw-m2, mw-m3] 编排
    let bind = |id: &str| MiddlewareBinding {
        plugin_id: id.into(),
        ..MiddlewareBinding::default()
    };
    admin
        .put_pipeline(&PipelineConfig {
            middlewares: vec![bind("mw-m1"), bind("mw-m2"), bind("mw-m3")],
            observers: vec![],
        })
        .await
        .expect("put pipeline 1-2-3");

    let resp = post_chat(&daemon.inference_url(), &api_key, "gpt-test", &[]).await;
    assert_eq!(resp.status().as_u16(), 200);
    assert_eq!(
        resp.headers()
            .get("x-mw-resp-order")
            .and_then(|v| v.to_str().ok()),
        Some("M3,M2,M1"),
        "响应阶段必须严格按 M3→M2→M1 逆序执行"
    );
    assert_eq!(
        resp.headers()
            .get("x-mw-meta-keys")
            .and_then(|v| v.to_str().ok()),
        Some("mw-m1,mw-m2,mw-m3"),
        "middleware_meta 必须透传全部三层"
    );
    let body: Value = serde_json::from_slice(&resp.bytes().await.expect("bytes")).expect("json");
    assert_eq!(
        body["seen_req_order"], "M1,M2,M3",
        "请求阶段必须严格按 M1→M2→M3 正序到达上游"
    );

    // 调整顺序为 [mw-m3, mw-m1, mw-m2]，新请求即时生效
    admin
        .put_pipeline(&PipelineConfig {
            middlewares: vec![bind("mw-m3"), bind("mw-m1"), bind("mw-m2")],
            observers: vec![],
        })
        .await
        .expect("put pipeline 3-1-2");

    let resp2 = post_chat(&daemon.inference_url(), &api_key, "gpt-test", &[]).await;
    assert_eq!(resp2.status().as_u16(), 200);
    assert_eq!(
        resp2
            .headers()
            .get("x-mw-resp-order")
            .and_then(|v| v.to_str().ok()),
        Some("M2,M1,M3"),
        "动态调整顺序后响应逆序即时切换为 M2→M1→M3"
    );
    let body2: Value = serde_json::from_slice(&resp2.bytes().await.expect("bytes")).expect("json");
    assert_eq!(body2["seen_req_order"], "M3,M1,M2");

    // 切回 [mw-m1, mw-m2, mw-m3] 并触发 M2 短路：跳过 M3 与上游，仅回溯 M1.on-response
    admin
        .put_pipeline(&PipelineConfig {
            middlewares: vec![bind("mw-m1"), bind("mw-m2"), bind("mw-m3")],
            observers: vec![],
        })
        .await
        .expect("put pipeline 1-2-3 again");
    let before_upstream = upstream.recorded().len();

    let resp3 = post_chat(
        &daemon.inference_url(),
        &api_key,
        "gpt-test",
        &[("x-trigger-sc", "M2")],
    )
    .await;
    assert_eq!(resp3.status().as_u16(), 200);
    assert_eq!(
        upstream.recorded().len(),
        before_upstream,
        "M2 短路后绝不能调用上游"
    );
    assert_eq!(
        resp3
            .headers()
            .get("x-mw-resp-order")
            .and_then(|v| v.to_str().ok()),
        Some("M1"),
        "M2 短路时必须跳过 M3 与 M2，仅执行已通过外层前缀 M1.on-response"
    );
    assert_eq!(
        resp3
            .headers()
            .get("x-mw-ctx-sc-by")
            .and_then(|v| v.to_str().ok()),
        Some("mw-m2"),
        "ctx.short_circuited_by 应标明 mw-m2"
    );
    let body3: Value = serde_json::from_slice(&resp3.bytes().await.expect("bytes")).expect("json");
    assert_eq!(body3["short_circuited_by"], "M2");
    assert!(
        body3["seen_meta"].get("mw-m1").is_some(),
        "M2 应看到 M1 写入的 middleware_meta"
    );

    // 验证 /mcp 入口与 surfaces 过滤：将 mw-m2 设为仅订阅 Inference，则 /mcp 请求自动跳过 M2，仅执行 M1 与 M3
    admin
        .put_pipeline(&PipelineConfig {
            middlewares: vec![
                MiddlewareBinding {
                    plugin_id: "mw-m1".into(),
                    surfaces: vec![PipelineSurface::Inference, PipelineSurface::Mcp],
                    ..MiddlewareBinding::default()
                },
                MiddlewareBinding {
                    plugin_id: "mw-m2".into(),
                    surfaces: vec![PipelineSurface::Inference],
                    ..MiddlewareBinding::default()
                },
                MiddlewareBinding {
                    plugin_id: "mw-m3".into(),
                    surfaces: vec![PipelineSurface::Mcp],
                    ..MiddlewareBinding::default()
                },
            ],
            observers: vec![],
        })
        .await
        .expect("put surface filtered pipeline");

    let mcp_resp = http_client()
        .post(format!("{}/mcp", daemon.inference_url()))
        .header("authorization", format!("Bearer {api_key}"))
        .header("content-type", "application/json")
        .body(
            serde_json::to_vec(&json!({"jsonrpc": "2.0", "id": 1, "method": "ping"}))
                .expect("json"),
        )
        .send()
        .await
        .expect("mcp ping");
    assert_eq!(mcp_resp.status().as_u16(), 200);
    assert_eq!(
        mcp_resp
            .headers()
            .get("x-mw-resp-order")
            .and_then(|v| v.to_str().ok()),
        Some("M3,M1"),
        "/mcp 入口应按 surfaces 过滤跳过仅订阅 Inference 的 M2，按 M3→M1 逆序回溯"
    );

    assert!(daemon.stop());
}

/// E2E-MW-002：透传中间件转发 1,000 SSE chunk 零内存增长 + 流式 pipe 提前返回脱敏与中途取消零句柄泄漏。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn e2e_mw_002_streaming_zero_copy_and_sse_pipe_rewrite() {
    let home = tempfile::tempdir().expect("home");
    install_guest_plugin(
        home.path(),
        "e2e-router",
        zenpie_host::Slot::Router,
        false,
        false,
    );
    install_guest_plugin(
        home.path(),
        "e2e-provider",
        zenpie_host::Slot::Provider,
        false,
        true,
    );
    install_guest_plugin(
        home.path(),
        "mw-pass",
        zenpie_host::Slot::Middleware,
        false,
        false,
    );
    install_guest_plugin(
        home.path(),
        "mw-redact",
        zenpie_host::Slot::Middleware,
        false,
        false,
    );

    let upstream = Upstream::start().await;
    // 1) 1,000 个 SSE chunk 的直通流
    let thousand_events: Vec<String> = (0..1000).map(|i| format!("chunk-{i:04}")).collect();
    let thousand_refs: Vec<&str> = thousand_events.iter().map(String::as_str).collect();
    upstream.once(
        "POST",
        "/v1/chat/completions",
        Reply::sse(&thousand_refs, Duration::ZERO),
    );
    // 2) 40 个带 15ms 间隔的 SSE chunk，含敏感词 SECRET_TOKEN（全流约 600ms，用来断言提前返回响应头 + 实时脱敏）
    let slow_events: Vec<String> = (0..40)
        .map(|i| format!("msg-{i} SECRET_TOKEN tail"))
        .collect();
    let slow_refs: Vec<&str> = slow_events.iter().map(String::as_str).collect();
    upstream.once(
        "POST",
        "/v1/chat/completions",
        Reply::sse(&slow_refs, Duration::from_millis(15)),
    );
    // 3) 200 个慢 chunk 用于测试客户端中途取消连接后句柄零泄漏
    let cancel_events: Vec<String> = (0..200)
        .map(|i| format!("cancel-{i} SECRET_TOKEN"))
        .collect();
    let cancel_refs: Vec<&str> = cancel_events.iter().map(String::as_str).collect();
    upstream.once(
        "POST",
        "/v1/chat/completions",
        Reply::sse(&cancel_refs, Duration::from_millis(20)),
    );

    let daemon = Daemon::start(home.path(), &DaemonOptions::default());
    let admin = daemon.admin_client();
    let api_key = setup_basic_route(&admin, &upstream.base_url()).await;

    activate_plugin(&admin, "mw-pass").await;
    admin
        .put_settings("mw-pass", "default", &json!({"mode": "passthrough"}))
        .await
        .expect("pass settings");
    activate_plugin(&admin, "mw-redact").await;
    admin
        .put_settings(
            "mw-redact",
            "default",
            &json!({"mode": "sse_redact", "find": "SECRET_TOKEN", "replace": "[REDACTED]"}),
        )
        .await
        .expect("redact settings");

    // 阶段 1：仅启用透传中间件，完整接收 1,000 个 SSE chunk
    admin
        .put_pipeline(&PipelineConfig {
            middlewares: vec![MiddlewareBinding {
                plugin_id: "mw-pass".into(),
                ..MiddlewareBinding::default()
            }],
            observers: vec![],
        })
        .await
        .expect("put pass pipeline");

    let resp = post_chat(&daemon.inference_url(), &api_key, "gpt-test", &[]).await;
    assert_eq!(resp.status().as_u16(), 200);
    let full = resp.text().await.expect("sse text");
    assert_eq!(
        full.matches("data: chunk-").count(),
        1000,
        "1,000 个 SSE chunk 应完整直通无丢包"
    );
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert_eq!(
        admin.pipeline().await.expect("pipeline").live_body_handles,
        0,
        "1,000 chunk 直通流结束后 BodyHandle 必须归零"
    );

    // 阶段 2：切换为流式 pipe 改写脱敏中间件，验证提前返回响应头且实时脱敏
    admin
        .put_pipeline(&PipelineConfig {
            middlewares: vec![MiddlewareBinding {
                plugin_id: "mw-redact".into(),
                timeout_ms: 5000,
                ..MiddlewareBinding::default()
            }],
            observers: vec![],
        })
        .await
        .expect("put redact pipeline");

    let t0 = Instant::now();
    let resp2 = post_chat(&daemon.inference_url(), &api_key, "gpt-test", &[]).await;
    let header_elapsed = t0.elapsed();
    assert_eq!(resp2.status().as_u16(), 200);
    assert_eq!(
        resp2
            .headers()
            .get("x-mw-redacted")
            .and_then(|v| v.to_str().ok()),
        Some("true")
    );
    assert!(
        header_elapsed < Duration::from_millis(450),
        "early-return 应在全流（~600ms）结束前提前返回响应头，实际 {header_elapsed:?}"
    );
    let redacted_text = resp2.text().await.expect("redacted text");
    assert!(
        !redacted_text.contains("SECRET_TOKEN"),
        "流式改写必须抹除全部 SECRET_TOKEN"
    );
    assert_eq!(redacted_text.matches("[REDACTED]").count(), 40);

    // 阶段 3：中途取消慢流连接，验证 BodyHandle 及时清理归零
    let resp3 = post_chat(&daemon.inference_url(), &api_key, "gpt-test", &[]).await;
    assert_eq!(resp3.status().as_u16(), 200);
    let mut stream = resp3.bytes_stream();
    let first = stream.next().await.expect("first chunk").expect("ok");
    assert!(
        String::from_utf8_lossy(&first).contains("[REDACTED]"),
        "首批到达块即已完成脱敏"
    );
    drop(stream); // 模拟客户端中途断开

    // 等待服务端感知下游关闭并退出后台泵送任务
    let mut handles_zero = false;
    for _ in 0..40 {
        if admin.pipeline().await.expect("pipeline").live_body_handles == 0 {
            handles_zero = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(handles_zero, "客户端中途取消流后 BodyHandle 计数必须归零");

    assert!(daemon.stop());
}

/// E2E-MW-002 补充（进程内精确线性内存断言）：透传中间件转发 1,000 个 SSE chunk 期间 Wasm 线性内存零增长。
#[tokio::test]
async fn e2e_mw_002_passthrough_wasm_linear_memory_zero_growth() {
    use zenpie_host::bus::CallContext;
    use zenpie_host::wasm::{Body, HostServices, MemorySettings, WasmRuntime};
    use zenpie_host::{
        Activation, Capabilities, Cardinality, Limits, Manifest, ModuleDecl, PluginKind, Slot,
    };

    let settings = Arc::new(MemorySettings::default());
    settings.set("mw-pass", "default", json!({"mode": "passthrough"}));
    let services = HostServices {
        settings: Some(settings),
        ..HostServices::default()
    };
    let manifest = Manifest {
        schema_version: 1,
        id: "mw-pass".into(),
        name: "mw-pass".into(),
        version: "0.1.0".into(),
        abi_version: "1.0".into(),
        decl_version: None,
        min_host_version: None,
        replaces: Vec::new(),
        kind: PluginKind::Wasm,
        description: String::new(),
        license: None,
        repository: "https://github.com/ZenAppDev/zenpie-e2e".into(),
        activation: Activation::Eager,
        modules: vec![ModuleDecl {
            name: "default".into(),
            slot: Slot::Middleware,
            cardinality: Cardinality::Multi,
        }],
        capabilities: Capabilities::default(),
        limits: Limits::default(),
        ui: None,
    };
    let rt = WasmRuntime::default();
    let module = rt
        .compile(guest_wasm(GuestVariant::Gateway), &manifest)
        .expect("compile");
    let plugin = rt.plugin(module, &manifest, services);
    plugin.warm_up().expect("warm up");

    // 预热一次调用使实例进入稳定空闲池基线
    let warmup = plugin
        .call_with_bodies(
            &CallContext::host(),
            "middleware",
            "on-response",
            vec![Body::from_bytes("warmup")],
            |h| {
                serde_json::to_vec(&json!({
                    "ctx": {"schema_version": 1},
                    "resp": {"status": 200, "headers": [], "body": h[0]}
                }))
                .expect("json")
            },
        )
        .await
        .expect("warmup call");
    drop(warmup);
    let mem_before = plugin.idle_memory_bytes();
    assert!(mem_before > 0);

    // 喂入 1,000 个 4 KiB SSE chunk（约 4 MiB）经透传句柄直接过链
    let (tx, body) = Body::channel(64);
    let feeder = tokio::spawn(async move {
        let chunk = bytes::Bytes::from(format!("data: {}\n\n", "A".repeat(4080)));
        for _ in 0..1000 {
            if tx.send(Ok(chunk.clone())).await.is_err() {
                break;
            }
        }
    });
    let mut in_h = 0u32;
    let out = plugin
        .call_with_bodies(
            &CallContext::host(),
            "middleware",
            "on-response",
            vec![body],
            |h| {
                in_h = h[0];
                serde_json::to_vec(&json!({
                    "ctx": {"schema_version": 1},
                    "resp": {"status": 200, "headers": [], "body": h[0]}
                }))
                .expect("json")
            },
        )
        .await
        .expect("passthrough call");
    let returned = out.take_body(in_h).expect("same handle zero-copy");
    let collected = returned.collect().await.expect("collect 1000 chunks");
    feeder.await.expect("feeder");
    assert!(collected.len() > 4_000_000);
    drop(out);

    let mem_after = plugin.idle_memory_bytes();
    assert_eq!(
        mem_after, mem_before,
        "透传 1,000 个 SSE chunk（>4 MiB）期间 Wasm 线性内存必须零增长"
    );
}

/// E2E-MW-003：`fail_open` vs `fail_closed`（Trap + 超时）、伪造联邦防环头与越界模型改写强拦截。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn e2e_mw_003_fail_open_fail_closed_and_scope_protection() {
    let home = tempfile::tempdir().expect("home");
    install_guest_plugin(
        home.path(),
        "e2e-router",
        zenpie_host::Slot::Router,
        false,
        false,
    );
    install_guest_plugin(
        home.path(),
        "e2e-provider",
        zenpie_host::Slot::Provider,
        false,
        true,
    );
    install_guest_plugin(
        home.path(),
        "mw-trap",
        zenpie_host::Slot::Middleware,
        false,
        false,
    );
    install_guest_plugin(
        home.path(),
        "mw-sleep",
        zenpie_host::Slot::Middleware,
        false,
        false,
    );
    install_guest_plugin(
        home.path(),
        "mw-forge",
        zenpie_host::Slot::Middleware,
        false,
        false,
    );
    install_guest_plugin(
        home.path(),
        "mw-rewrite",
        zenpie_host::Slot::Middleware,
        false,
        false,
    );

    let upstream = Upstream::start().await;
    upstream.always(
        "POST",
        "/v1/chat/completions",
        Reply::json(200, &json!({"ok": true})),
    );

    let daemon = Daemon::start(home.path(), &DaemonOptions::default());
    let admin = daemon.admin_client();
    let _default_key = setup_basic_route(&admin, &upstream.base_url()).await;

    // 签发一把仅允许 `allowed-model` 的受限 API Key
    let scoped_key = admin
        .add_api_key(&NewKeyRequest {
            label: "scoped".into(),
            agent: Some("claude".into()),
            models: vec!["allowed-model".into()],
            ..NewKeyRequest::default()
        })
        .await
        .expect("scoped key")
        .secret;

    for (id, cfg) in [
        ("mw-trap", json!({"mode": "trap"})),
        ("mw-sleep", json!({"mode": "sleep", "ms": 800})),
        ("mw-forge", json!({"mode": "forge_via"})),
        (
            "mw-rewrite",
            json!({"mode": "rewrite_model", "target_model": "forbidden-model"}),
        ),
    ] {
        activate_plugin(&admin, id).await;
        admin
            .put_settings(id, "default", &cfg)
            .await
            .expect("mw cfg");
    }

    // 1) fail_open：Trap 与超时均旁路放行，上游正常收到请求且错误计数递增
    admin
        .put_pipeline(&PipelineConfig {
            middlewares: vec![
                MiddlewareBinding {
                    plugin_id: "mw-trap".into(),
                    on_error: MiddlewareErrorPolicy::FailOpen,
                    ..MiddlewareBinding::default()
                },
                MiddlewareBinding {
                    plugin_id: "mw-sleep".into(),
                    on_error: MiddlewareErrorPolicy::FailOpen,
                    timeout_ms: 120,
                    ..MiddlewareBinding::default()
                },
            ],
            observers: vec![],
        })
        .await
        .expect("fail_open pipeline");

    let r1 = post_chat(&daemon.inference_url(), &scoped_key, "allowed-model", &[]).await;
    assert_eq!(r1.status().as_u16(), 200, "fail_open 故障应旁路放行");
    let st = admin.pipeline().await.expect("status");
    assert!(st.middlewares[0].error_count >= 1, "mw-trap 应记录错误数");
    assert!(
        st.middlewares[1].error_count >= 1,
        "mw-sleep 应记录超时错误数"
    );

    // 2) fail_closed：Trap 立即返回 503 middleware_failed，绝不泄露未脱敏载荷到上游
    let seen_before = upstream.recorded().len();
    admin
        .put_pipeline(&PipelineConfig {
            middlewares: vec![MiddlewareBinding {
                plugin_id: "mw-trap".into(),
                on_error: MiddlewareErrorPolicy::FailClosed,
                ..MiddlewareBinding::default()
            }],
            observers: vec![],
        })
        .await
        .expect("fail_closed trap");

    let r2 = post_chat(&daemon.inference_url(), &scoped_key, "allowed-model", &[]).await;
    assert_eq!(r2.status().as_u16(), 503);
    let b2: Value = serde_json::from_slice(&r2.bytes().await.expect("b2")).expect("json");
    assert_eq!(b2["error"]["code"], "middleware_failed");
    assert_eq!(b2["error"]["plugin_id"], "mw-trap");
    assert_eq!(
        upstream.recorded().len(),
        seen_before,
        "fail_closed 中止后绝不可放行载荷到上游"
    );

    // 3) 伪造联邦防环头 X-Zenpie-Via：宿主强制 403 scope_violation 拦截
    admin
        .put_pipeline(&PipelineConfig {
            middlewares: vec![MiddlewareBinding {
                plugin_id: "mw-forge".into(),
                ..MiddlewareBinding::default()
            }],
            observers: vec![],
        })
        .await
        .expect("forge pipeline");

    let r3 = post_chat(&daemon.inference_url(), &scoped_key, "allowed-model", &[]).await;
    assert_eq!(r3.status().as_u16(), 403);
    let b3: Value = serde_json::from_slice(&r3.bytes().await.expect("b3")).expect("json");
    assert_eq!(b3["error"]["code"], "scope_violation");
    assert_eq!(upstream.recorded().len(), seen_before);

    // 4) 中间件把模型改写为越界模型 forbidden-model：宿主出链强制 403 scope_violation 拦截
    admin
        .put_pipeline(&PipelineConfig {
            middlewares: vec![MiddlewareBinding {
                plugin_id: "mw-rewrite".into(),
                ..MiddlewareBinding::default()
            }],
            observers: vec![],
        })
        .await
        .expect("rewrite pipeline");

    let r4 = post_chat(&daemon.inference_url(), &scoped_key, "allowed-model", &[]).await;
    assert_eq!(r4.status().as_u16(), 403);
    let b4: Value = serde_json::from_slice(&r4.bytes().await.expect("b4")).expect("json");
    assert_eq!(b4["error"]["code"], "scope_violation");
    assert_eq!(upstream.recorded().len(), seen_before);

    assert!(daemon.stop());
}

/// E2E-OBS-001：慢观察者（500ms）不拖累主推理延迟、满队列 `drop_newest` 丢弃计数精确递增、强制凭据脱敏零泄露。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn e2e_obs_001_async_non_blocking_drop_and_redaction() {
    let home = tempfile::tempdir().expect("home");
    install_guest_plugin(
        home.path(),
        "e2e-router",
        zenpie_host::Slot::Router,
        false,
        false,
    );
    install_guest_plugin(
        home.path(),
        "e2e-provider",
        zenpie_host::Slot::Provider,
        false,
        true,
    );
    install_guest_plugin(
        home.path(),
        "obs-slow",
        zenpie_host::Slot::Observer,
        false,
        false,
    );
    install_guest_plugin(
        home.path(),
        "obs-ledger",
        zenpie_host::Slot::Observer,
        true,
        false,
    );

    let upstream = Upstream::start().await;
    upstream.always(
        "POST",
        "/v1/chat/completions",
        Reply::json(200, &json!({"ok": true})),
    );

    let daemon = Daemon::start(home.path(), &DaemonOptions::default());
    let admin = daemon.admin_client();
    let api_key = setup_basic_route(&admin, &upstream.base_url()).await;

    activate_plugin(&admin, "obs-slow").await;
    admin
        .put_settings("obs-slow", "default", &json!({"mode": "slow", "ms": 500}))
        .await
        .expect("slow settings");
    activate_plugin(&admin, "obs-ledger").await;
    admin
        .put_settings("obs-ledger", "default", &json!({"mode": "ledger"}))
        .await
        .expect("ledger settings");

    admin
        .put_pipeline(&PipelineConfig {
            middlewares: vec![],
            observers: vec![
                ObserverBinding {
                    plugin_id: "obs-slow".into(),
                    queue_capacity: 2,
                    timeout_ms: 3000,
                    ..ObserverBinding::default()
                },
                ObserverBinding {
                    plugin_id: "obs-ledger".into(),
                    queue_capacity: 256,
                    ..ObserverBinding::default()
                },
            ],
        })
        .await
        .expect("put observer pipeline");

    // 并发发出 10 个推理请求（共 20 条 started/completed 事件）；若阻塞在 500ms 慢观察者上将耗时 >= 10 秒
    let t0 = Instant::now();
    let mut futs = Vec::new();
    for _ in 0..10 {
        let inf = daemon.inference_url();
        let key = api_key.clone();
        futs.push(tokio::spawn(async move {
            let r = post_chat(&inf, &key, "gpt-test", &[]).await;
            assert_eq!(r.status().as_u16(), 200);
        }));
    }
    for f in futs {
        f.await.expect("join");
    }
    let elapsed = t0.elapsed();
    assert!(
        elapsed < Duration::from_secs(2),
        "10 个推理请求绝不能被 500ms 慢观察者拖累，实际耗时 {elapsed:?}"
    );

    let status = admin.pipeline().await.expect("pipeline status");
    let slow_st = status
        .observers
        .iter()
        .find(|o| o.plugin_id == "obs-slow")
        .expect("obs-slow");
    assert!(
        slow_st.dropped_events > 0,
        "obs-slow 队列容量 2，涌入 20 条事件应触发 drop_newest 并递增 dropped_events"
    );

    // 手动触发 obs-ledger flush，核验事件完整且零凭据泄露
    let flush_res = admin.flush_observer("obs-ledger").await.expect("flush");
    assert!(flush_res.flushed);
    assert!(flush_res.delivered_events >= 20);

    let ledger_path = home
        .path()
        .join("data/plugins/obs-ledger/data/events.ndjson");
    let raw = std::fs::read_to_string(&ledger_path).expect("read ledger");
    assert!(raw.contains("request.started"), "应收到 request.started");
    assert!(
        raw.contains("request.completed"),
        "应收到 request.completed"
    );
    assert!(
        !raw.contains(&api_key),
        "事件载荷严禁泄露调用方明文 API Key"
    );
    assert!(!raw.contains(TEST_ADMIN_KEY), "事件载荷严禁泄露管理 Key");
    assert!(
        !raw.contains("sk-topsecret-9999"),
        "事件载荷严禁泄露 KeyPool 明文凭据"
    );

    assert!(daemon.stop());
}

/// E2E-OBS-002：故障观察者连续 Trap 触发熔断隔离不影响正常观察者与推理，热重载与 `zenpied stop` 自动排空并 `flush()` 零丢失。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn e2e_obs_002_circuit_breaker_and_graceful_flush() {
    let home = tempfile::tempdir().expect("home");
    install_guest_plugin(
        home.path(),
        "e2e-router",
        zenpie_host::Slot::Router,
        false,
        false,
    );
    install_guest_plugin(
        home.path(),
        "e2e-provider",
        zenpie_host::Slot::Provider,
        false,
        true,
    );
    install_guest_plugin(
        home.path(),
        "obs-broken",
        zenpie_host::Slot::Observer,
        false,
        false,
    );
    install_guest_plugin(
        home.path(),
        "obs-ledger",
        zenpie_host::Slot::Observer,
        true,
        false,
    );

    let upstream = Upstream::start().await;
    upstream.always(
        "POST",
        "/v1/chat/completions",
        Reply::json(200, &json!({"ok": true})),
    );

    let daemon = Daemon::start(home.path(), &DaemonOptions::default());
    let admin = daemon.admin_client();
    let api_key = setup_basic_route(&admin, &upstream.base_url()).await;

    activate_plugin(&admin, "obs-broken").await;
    admin
        .put_settings("obs-broken", "default", &json!({"mode": "trap"}))
        .await
        .expect("broken settings");
    activate_plugin(&admin, "obs-ledger").await;
    admin
        .put_settings("obs-ledger", "default", &json!({"mode": "ledger"}))
        .await
        .expect("ledger settings");

    // 将 flush_interval_secs 设为 300s，确保不会因为定时器自动触发 flush，只能由热重载和优雅停机触发
    admin
        .put_pipeline(&PipelineConfig {
            middlewares: vec![],
            observers: vec![
                ObserverBinding {
                    plugin_id: "obs-broken".into(),
                    events: vec!["request.completed".into()],
                    flush_interval_secs: 300,
                    ..ObserverBinding::default()
                },
                ObserverBinding {
                    plugin_id: "obs-ledger".into(),
                    events: vec!["request.completed".into()],
                    flush_interval_secs: 300,
                    ..ObserverBinding::default()
                },
            ],
        })
        .await
        .expect("put pipeline");

    // 连续发 6 次请求，先触发 obs-broken 5 次 Trap 打开熔断器
    for _ in 0..6 {
        let r = post_chat(&daemon.inference_url(), &api_key, "gpt-test", &[]).await;
        assert_eq!(r.status().as_u16(), 200);
        tokio::time::sleep(Duration::from_millis(40)).await;
    }

    let mut circuit_opened = false;
    for _ in 0..30 {
        let st = admin.pipeline().await.expect("status");
        let broken = st
            .observers
            .iter()
            .find(|o| o.plugin_id == "obs-broken")
            .expect("obs-broken");
        if broken.circuit_state == ObserverCircuitState::Open {
            circuit_opened = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        circuit_opened,
        "连续 5 次 Trap 后 obs-broken 必须进入熔断态 Open"
    );

    // 熔断后再发 2 次请求：obs-broken 应跳过投递并递增 circuit_open_drops，而推理与 obs-ledger 完全正常
    for _ in 0..2 {
        let r = post_chat(&daemon.inference_url(), &api_key, "gpt-test", &[]).await;
        assert_eq!(r.status().as_u16(), 200);
    }
    let st = admin.pipeline().await.expect("status");
    let broken = st
        .observers
        .iter()
        .find(|o| o.plugin_id == "obs-broken")
        .expect("obs-broken");
    assert!(
        broken.circuit_open_drops >= 2,
        "熔断期间的新事件应计入 circuit_open_drops，实际 {}",
        broken.circuit_open_drops
    );

    // 1) 热重载 obs-ledger：Stage 6 重载前必须自动排空队列并触发 observer.flush()
    let _: Value = admin
        .post("/api/v1/plugins/obs-ledger/reload", &json!({}))
        .await
        .expect("reload obs-ledger");
    let flush_path = home.path().join("data/plugins/obs-ledger/data/flush.json");
    let flush_after_reload: Value =
        serde_json::from_str(&std::fs::read_to_string(&flush_path).expect("flush.json"))
            .expect("parse flush");
    assert!(
        flush_after_reload["flush_count"].as_u64().unwrap_or(0) >= 1,
        "插件热重载必须触发旧代 observer.flush()"
    );
    assert!(
        flush_after_reload["events"].as_u64().unwrap_or(0) >= 8,
        "前 8 次请求事件应在热重载排空时完整落盘，实际 {flush_after_reload}"
    );

    // 2) 再发 3 次请求后立即优雅停机（zenpied stop）：停机时排空队列并触发最后一次 flush()，总计 11 条零丢失
    for _ in 0..3 {
        let r = post_chat(&daemon.inference_url(), &api_key, "gpt-test", &[]).await;
        assert_eq!(r.status().as_u16(), 200);
    }
    assert!(daemon.stop(), "优雅停机应以 0 退出");

    let flush_after_stop: Value =
        serde_json::from_str(&std::fs::read_to_string(&flush_path).expect("flush.json after stop"))
            .expect("parse flush after stop");
    assert!(
        flush_after_stop["flush_count"].as_u64().unwrap_or(0) >= 2,
        "优雅停机必须再触发一次最终 observer.flush()，实际 {flush_after_stop}"
    );
    let events_raw = std::fs::read_to_string(
        home.path()
            .join("data/plugins/obs-ledger/data/events.ndjson"),
    )
    .expect("read events.ndjson");
    let completed_count = events_raw
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter(|v| v["event_type"] == "request.completed")
        .count();
    assert_eq!(
        completed_count, 11,
        "8 + 3 = 11 条 request.completed 事件应 100% 完整落盘零丢失"
    );
}
