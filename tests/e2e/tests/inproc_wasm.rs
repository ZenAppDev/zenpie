//! Layer A（`inproc`）：Stage 3–5 `wasmi` Core Wasm 运行时端到端场景。
//!
//! 被测插件是用 `zenpie-plugin` SDK 真实编译的 `tests/e2e/fixtures/guest`（不是手写字节码），
//! 用例 `E2E-LOADER-007`、`E2E-LOADER-009` 以 tests/e2e/tests/ 源码为准，测试规则见 `docs/architecture/05-e2e-testing.md` 的「写测试的规则」一节。

#![forbid(unsafe_code)]

use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use serde_json::{Value, json};
use zenpie_core::{KeyId, KeySlot, ManualClock, PoolConfig, Strategy};
use zenpie_e2e::{FakeHttp, FakeResponse, GuestVariant, PluginSpec, guest_wasm};
use zenpie_host::bus::{CallContext, ErrorCode, PluginError, SlotBus};
use zenpie_host::wasm::{
    CallError, DirStorage, HostGrants, HostKeyPools, HostServices, HttpPolicy, LoadError,
    MemorySink, RuntimeConfig, WasmPlugin, WasmRuntime,
};
use zenpie_host::{Manifest, Slot};

fn runtime() -> WasmRuntime {
    WasmRuntime::new(RuntimeConfig::default())
}

fn load(
    rt: &WasmRuntime,
    spec: &PluginSpec,
    variant: GuestVariant,
    services: HostServices,
) -> Arc<WasmPlugin> {
    let manifest: Manifest = spec.to_manifest();
    let module = rt
        .compile(guest_wasm(variant), &manifest)
        .expect("夹具插件必须通过 Stage 4 静态校验");
    rt.plugin(module, &manifest, services)
}

async fn event(plugin: &Arc<WasmPlugin>, kind: &str, payload: Value) -> Result<Value, PluginError> {
    let args = serde_json::to_vec(&json!({"event-type": kind, "payload": payload})).expect("json");
    plugin
        .call(&CallContext::host(), "observer", "on-event", args)
        .await
        .map_err(CallError::into_plugin_error)?
        .into_result()
}

fn observer(id: &str) -> PluginSpec {
    PluginSpec::new(id, Slot::Observer)
}

/// E2E-LOADER-007: 真实 `plugin.wasm` 通过 Stage 4 静态校验并完成导出往返；清单伪报的槽位被拒绝。
#[tokio::test]
async fn e2e_loader_007_static_validation_and_export_roundtrip() {
    let rt = runtime();
    let wasm = guest_wasm(GuestVariant::Gateway);

    // Given：清单声明 observer，模块实现了 observer-plugin world
    let spec = observer("fixture-observer");
    let module = rt.compile(wasm, &spec.to_manifest()).expect("compile");
    assert_eq!(
        module.abi().abi,
        "1.0",
        "默认 SDK 宏保持产出 ABI 1.0 兼容存量插件"
    );
    assert!(module.abi().worlds.iter().any(|w| w == "observer-plugin"));
    let proto_spec = PluginSpec::new("fixture-protocol", Slot::Protocol);
    let proto_mod = rt
        .compile(
            guest_wasm(GuestVariant::Protocol),
            &proto_spec.to_manifest(),
        )
        .expect("compile protocol 1.1");
    assert_eq!(
        proto_mod.abi().abi,
        zenpie_host::ABI_VERSION,
        "1.1 显式 SDK 宏产出当前代 ABI 1.1 插件"
    );
    let plugin = rt.plugin(module, &spec.to_manifest(), HostServices::default());

    // When / Then：导出往返
    let echoed = event(&plugin, "echo", json!({"hello": "zenpie"}))
        .await
        .expect("echo");
    assert_eq!(echoed, json!({"hello": "zenpie"}));
    assert_eq!(plugin.instantiations(), 1);

    // 清单伪报：声明了模块没有实现的 agent 槽位 → 拒绝上线
    let lie = PluginSpec::new("fixture-liar", Slot::Agent).to_manifest();
    let err = rt.compile(wasm, &lie).expect_err("清单伪报必须被拒");
    assert_eq!(err.code(), "abi_world_missing", "{err}");

    // 声明了 UI 的插件必须导出 ui-decl：夹具实现了，因此通过
    let with_ui = PluginSpec::new("fixture-ui", Slot::Mcp).capability_ui("master_detail", "MCP");
    rt.compile(wasm, &with_ui.to_manifest())
        .expect("ui-decl 齐全");

    // ABI 版本与清单不一致或为已退役的 0.1 → 拒绝
    for bad_abi in ["0.1", "0.2"] {
        let mut wrong_abi = spec.to_manifest();
        wrong_abi.abi_version = bad_abi.into();
        assert!(matches!(
            rt.compile(wasm, &wrong_abi),
            Err(LoadError::AbiIncompatible { .. })
        ));
    }
    assert_eq!(rt.compiles(), 6, "每次 compile 都只调用一次 Module::new");
}

/// E2E-LOADER-007: 死循环被 fuel 分片 + 墙钟超时安全中止；内存暴涨被 ResourceLimiter 拦截；
/// panic 转为 `internal` 且诊断信息经 `log` 回传；陷阱实例作废，下一次调用重新实例化。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn e2e_loader_007_sandbox_limits_and_trap_isolation() {
    let rt = runtime();
    let sink = Arc::new(MemorySink::default());
    let mut spec = observer("fixture-sandbox");
    spec.limits.call_timeout_ms = Some(300);
    spec.limits.max_memory_mb = Some(8);
    let services = HostServices {
        logs: Some(sink.clone()),
        ..HostServices::default()
    };
    let plugin = load(&rt, &spec, GuestVariant::Gateway, services);

    // 死循环：fuel 分片让出 + 墙钟判定，超时量不超过一个分片
    let started = std::time::Instant::now();
    let err = event(&plugin, "spin", Value::Null)
        .await
        .expect_err("spin 必须超时");
    let elapsed = started.elapsed();
    assert_eq!(err.code, ErrorCode::Timeout, "{err}");
    assert!(elapsed >= Duration::from_millis(300), "{elapsed:?}");
    assert!(
        elapsed < Duration::from_secs(3),
        "超时判定过慢：{elapsed:?}"
    );

    // 内存暴涨：8 MiB 上限
    let err = event(&plugin, "grow", Value::Null)
        .await
        .expect_err("grow 必须陷阱");
    assert_eq!(err.code, ErrorCode::Internal, "{err}");

    // panic → 陷阱，诊断信息不丢
    let err = event(&plugin, "panic", json!("boom"))
        .await
        .expect_err("panic 必须陷阱");
    assert_eq!(err.code, ErrorCode::Internal);
    assert!(
        sink.logs()
            .iter()
            .any(|l| l.message.contains("fixture panic") && l.level == 4),
        "panic hook 必须经 log 导入回传：{:?}",
        sink.logs()
    );

    // ABI 违规：同一次调用两次 return——第一次的结果已经交付，第二次让实例陷阱作废
    let first = event(&plugin, "return-twice", Value::Null)
        .await
        .expect("第一次 return 已交付");
    assert_eq!(first, json!(1));
    for _ in 0..100 {
        if plugin.traps() == 4 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }

    // 4 次陷阱实例全部作废；宿主不受影响，下一次调用正常（重新实例化）
    assert_eq!(plugin.traps(), 4);
    let ok = event(&plugin, "echo", json!(1))
        .await
        .expect("宿主与插件均应恢复");
    assert_eq!(ok, json!(1));
    assert_eq!(plugin.instantiations(), 5);
}

/// E2E-LOADER-007: `ResumableCall` 挂起期间不占用线程：两个各 sleep 200ms 的调用并发执行，
/// 总耗时接近 200ms 而非 400ms，并且各用一个实例。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn e2e_loader_007_resumable_async_bridge() {
    let rt = runtime();
    let plugin = load(
        &rt,
        &observer("fixture-async"),
        GuestVariant::Gateway,
        HostServices::default(),
    );
    plugin.warm_up().expect("warm up");

    let started = std::time::Instant::now();
    let (a, b) = tokio::join!(
        event(&plugin, "sleep", json!({"ms": 200})),
        event(&plugin, "sleep", json!({"ms": 200})),
    );
    let elapsed = started.elapsed();
    assert_eq!(a.expect("a"), json!("slept"));
    assert_eq!(b.expect("b"), json!("slept"));
    assert!(
        elapsed < Duration::from_millis(390),
        "挂起应当并发：{elapsed:?}"
    );
    assert_eq!(plugin.instantiations(), 2);
    assert_eq!(plugin.idle_instances(), 2);
}

/// E2E-LOADER-007 / E2E-PERF-001（结构不变量）：直通路径上游字节不进 Wasm 内存；
/// 改写路径先提前返回响应头，再流式交付改写结果。
#[tokio::test(start_paused = true)]
async fn e2e_loader_007_body_handle_passthrough_and_streaming_rewrite() {
    let rt = runtime();
    let http = FakeHttp::new();
    let url = "https://api.example.com/v1/chat";
    let sse = |n: usize| -> Vec<Bytes> {
        (0..n)
            .map(|i| Bytes::from(format!("data: t{i}\n\n")))
            .collect()
    };
    // 1000 块 × 1 KiB ≈ 1 MiB：若字节进了 Wasm 内存，线性内存至少要涨 16 页
    let big: Vec<Bytes> = (0..1000).map(|_| Bytes::from(vec![b'x'; 1024])).collect();
    http.respond_always(url, FakeResponse::stream(big, Duration::ZERO));
    let spec =
        PluginSpec::new("fixture-provider", Slot::Provider).allow_hosts(&["api.example.com"]);
    let services = HostServices {
        http: Some(http.transport()),
        ..HostServices::default()
    };
    let plugin = load(&rt, &spec, GuestVariant::Gateway, services);
    let req =
        json!({"method": "POST", "url": url, "headers": [], "body": null, "timeout-ms": 5000});
    let call = |provider: &str| {
        serde_json::to_vec(&json!({"provider-id": provider, "cred": {}, "req": req})).expect("json")
    };

    // 直通：1 MiB 上游字节经句柄原样转发；预热一次后实例线性内存零增长
    let passthrough = || async {
        let out = plugin
            .call(
                &CallContext::host(),
                "provider",
                "call",
                call("passthrough"),
            )
            .await
            .expect("call");
        let handle = out
            .value
            .as_ref()
            .and_then(|v| v["ok"]["body"].as_u64())
            .expect("body handle") as u32;
        let body = out
            .take_body(handle)
            .expect("body")
            .collect()
            .await
            .expect("collect");
        assert_eq!(body.len(), 1000 * 1024);
        drop(out);
        for _ in 0..10 {
            tokio::task::yield_now().await;
        }
    };
    passthrough().await;
    let mem_before = plugin.idle_memory_bytes();
    passthrough().await;
    passthrough().await;
    assert_eq!(plugin.idle_instances(), 1);
    assert_eq!(
        plugin.idle_memory_bytes(),
        mem_before,
        "直通路径不得让线性内存随上游字节增长"
    );

    // 改写：上游每块间隔 100ms，响应头在第一块到达前就已交还宿主
    http.respond_once(
        url,
        FakeResponse::stream(sse(3), Duration::from_millis(100)),
    );
    let started = tokio::time::Instant::now();
    let out = plugin
        .call(&CallContext::host(), "provider", "call", call("rewrite"))
        .await
        .expect("call");
    assert!(
        started.elapsed() < Duration::from_millis(100),
        "提前返回必须先于上游首块"
    );
    let handle = out
        .value
        .as_ref()
        .and_then(|v| v["ok"]["body"].as_u64())
        .expect("pipe") as u32;
    let body = out
        .take_body(handle)
        .expect("pipe")
        .collect()
        .await
        .expect("collect");
    assert_eq!(
        String::from_utf8_lossy(&body),
        "data: t0!\n\ndata: t1!\n\ndata: t2!\n\n"
    );
}

/// provider 可使用运行期授权主机的公网明文 HTTP；请求仍经过真实 Wasm ABI 与宿主守门。
#[tokio::test]
async fn e2e_loader_007_provider_plain_http_with_host_grant() {
    struct Grants;
    impl HostGrants for Grants {
        fn granted_hosts(&self, _plugin_id: &str) -> Vec<String> {
            vec!["plain.example.com".to_string()]
        }
    }

    let rt = runtime();
    let http = FakeHttp::new();
    let url = "http://plain.example.com/v1/chat/completions";
    http.respond_always(url, FakeResponse::ok("plain-http-ok"));
    let plugin = load(
        &rt,
        &PluginSpec::new("fixture-http-provider", Slot::Provider),
        GuestVariant::Gateway,
        HostServices {
            http: Some(http.transport()),
            host_grants: Some(Arc::new(Grants)),
            ..HostServices::default()
        },
    );
    let args = serde_json::to_vec(&json!({
        "provider-id": "passthrough",
        "cred": {},
        "req": {"method": "POST", "url": url, "headers": [], "body": null, "timeout-ms": 5000},
    }))
    .expect("json");
    let out = plugin
        .call(&CallContext::host(), "provider", "call", args)
        .await
        .expect("provider HTTP call");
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
    assert_eq!(body, b"plain-http-ok");
    assert_eq!(http.recorded()[0].url, url);
}

/// 非流式推理要等上游生成完整个回复才拿到响应头：上游 20 s 才回头时，未声明 `call_timeout_ms`
/// 的 provider 插件不能被通用的 15 s 插件调用超时打断，而是按请求预算等下去。
#[tokio::test(start_paused = true)]
async fn e2e_loader_007_provider_waits_for_slow_non_streaming_upstream() {
    let rt = runtime();
    let http = FakeHttp::new();
    let url = "https://api.example.com/v1/chat/completions";
    http.respond_always(
        url,
        FakeResponse::ok("slow-ok").with_head_delay(Duration::from_secs(20)),
    );
    let spec =
        PluginSpec::new("fixture-slow-provider", Slot::Provider).allow_hosts(&["api.example.com"]);
    assert!(spec.limits.call_timeout_ms.is_none());
    let plugin = load(
        &rt,
        &spec,
        GuestVariant::Gateway,
        HostServices {
            http: Some(http.transport()),
            ..HostServices::default()
        },
    );
    let args = serde_json::to_vec(&json!({
        "provider-id": "passthrough",
        "cred": {},
        "req": {"method": "POST", "url": url, "headers": [], "body": null, "timeout-ms": 600_000},
    }))
    .expect("json");
    let started = tokio::time::Instant::now();
    let out = plugin
        .call(
            &CallContext::host().with_budget(Duration::from_secs(600)),
            "provider",
            "call",
            args,
        )
        .await
        .expect("上游 20 s 才回头时 provider.call 不得超时");
    assert!(started.elapsed() >= Duration::from_secs(20));
    let value = out.value.as_ref().expect("value");
    assert_eq!(value["ok"]["status"], 200);
    let handle = value["ok"]["body"].as_u64().expect("body handle") as u32;
    let body = out
        .take_body(handle)
        .expect("body")
        .collect()
        .await
        .expect("collect");
    assert_eq!(body, b"slow-ok");
}

/// 声明内网能力但嵌入方未注入内网客户端时，不得静默退回公网客户端。
#[tokio::test]
async fn e2e_loader_007_provider_private_network_requires_transport() {
    let rt = runtime();
    let http = FakeHttp::new();
    let mut spec = PluginSpec::new("fixture-missing-private-transport", Slot::Provider)
        .allow_hosts(&["10.0.0.8"]);
    spec.capabilities.allow_private_network = true;
    let plugin = load(
        &rt,
        &spec,
        GuestVariant::Gateway,
        HostServices {
            http: Some(http.transport()),
            ..HostServices::default()
        },
    );
    let args = serde_json::to_vec(&json!({
        "provider-id": "passthrough",
        "cred": {},
        "req": {"method": "GET", "url": "http://10.0.0.8/v1", "headers": [], "body": null},
    }))
    .expect("json");
    let err = plugin
        .call(&CallContext::host(), "provider", "call", args)
        .await
        .expect("call")
        .into_result()
        .expect_err("缺少内网客户端必须失败");
    assert_eq!(err.code, ErrorCode::Unsupported, "{err}");
    assert!(http.recorded().is_empty(), "不得退回默认客户端");
}

/// E2E-LOADER-009: 运行期越权拦截——未授权域名、非法协议、云元数据/链路本地/0.0.0.0、未开启 storage、
/// 非法存储键、未声明的总线槽位均被宿主拒绝，且不产生任何外部副作用；白名单内的 HTTP 与内网地址正常放行。
#[tokio::test]
async fn e2e_loader_009_runtime_capability_enforcement() {
    let rt = runtime();
    let http = FakeHttp::new();
    http.respond_always("https://api.allowed.dev/ok", FakeResponse::ok("hello"));
    http.respond_always("http://api.allowed.dev/ok", FakeResponse::ok("plain-ok"));
    http.respond_always("http://10.0.0.8/admin", FakeResponse::ok("lan-ok"));
    let plugins_dir = tempfile::tempdir().expect("tempdir");
    let bus = Arc::new(SlotBus::new());
    let services = HostServices {
        http: Some(http.transport()),
        storage: Some(Arc::new(DirStorage::new(plugins_dir.path()))),
        bus: Some(Arc::clone(&bus)),
        ..HostServices::default()
    };
    let locked = load(
        &rt,
        &observer("fixture-locked").allow_hosts(&[
            "api.allowed.dev",
            "10.0.0.8",
            "169.254.169.254",
            "0.0.0.0",
            "fe80::1",
        ]),
        GuestVariant::Gateway,
        services.clone(),
    );

    let get =
        |url: &str| json!({"req": {"method": "GET", "url": url, "headers": [], "body": null}});
    let ok = event(&locked, "http", get("https://api.allowed.dev/ok"))
        .await
        .expect("allowed https");
    assert_eq!(ok, json!({"status": 200, "body": "hello"}));
    let ok_http = event(&locked, "http", get("http://api.allowed.dev/ok"))
        .await
        .expect("allowed http");
    assert_eq!(ok_http, json!({"status": 200, "body": "plain-ok"}));
    let ok_lan = event(&locked, "http", get("http://10.0.0.8/admin"))
        .await
        .expect("allowed lan");
    assert_eq!(ok_lan, json!({"status": 200, "body": "lan-ok"}));

    for (url, code) in [
        (
            "https://evil.example.com/steal",
            ErrorCode::CapabilityDenied,
        ),
        ("ftp://api.allowed.dev/ok", ErrorCode::CapabilityDenied),
        (
            "https://169.254.169.254/latest/meta-data",
            ErrorCode::CapabilityDenied,
        ),
        ("http://0.0.0.0/admin", ErrorCode::CapabilityDenied),
        ("http://[fe80::1]/admin", ErrorCode::CapabilityDenied),
    ] {
        let err = event(&locked, "http", get(url)).await.expect_err(url);
        assert_eq!(err.code, code, "{url}: {err}");
    }
    // 插件不得自设 Host / Content-Length 等由宿主管理的请求头
    let smuggle = json!({"req": {"method": "GET", "url": "https://api.allowed.dev/ok",
        "headers": [{"name": "Host", "value": "aW50ZXJuYWw="}], "body": null}});
    let err = event(&locked, "http", smuggle)
        .await
        .expect_err("Host 头必须被拒");
    assert_eq!(err.code, ErrorCode::InvalidInput, "{err}");
    assert_eq!(http.recorded().len(), 3, "被拒绝的请求不得到达上游");

    // storage 未开启
    let err = event(
        &locked,
        "storage",
        json!({"op": "write", "key": "k", "value": "v"}),
    )
    .await
    .expect_err("storage 未开启");
    assert_eq!(err.code, ErrorCode::CapabilityDenied);

    // 总线：未声明 use_slots
    let err = event(
        &locked,
        "bus",
        json!({"slot": "mcp", "method": "discover-catalog", "payload": {}}),
    )
    .await
    .expect_err("未声明 use_slots");
    assert_eq!(
        err.code,
        ErrorCode::CapabilityDenied,
        "授权检查先于一切，不泄露 mcp 是否激活：{err}"
    );

    // storage 开启：读写删往返落盘到 <plugins>/<id>/data/，非法键被拒
    let store = load(
        &rt,
        &observer("fixture-store").with_storage(true),
        GuestVariant::Gateway,
        services,
    );
    let st = |op: &str, key: &str, value: &str| json!({"op": op, "key": key, "value": value});
    event(&store, "storage", st("write", "state.json", "{\"n\":1}"))
        .await
        .expect("write");
    assert_eq!(
        std::fs::read_to_string(plugins_dir.path().join("fixture-store/data/state.json"))
            .expect("on disk"),
        "{\"n\":1}"
    );
    assert_eq!(
        event(&store, "storage", st("read", "state.json", ""))
            .await
            .expect("read"),
        json!("{\"n\":1}")
    );
    event(&store, "storage", st("delete", "state.json", ""))
        .await
        .expect("delete");
    assert_eq!(
        event(&store, "storage", st("read", "state.json", ""))
            .await
            .expect("read"),
        Value::Null
    );
    let err = event(&store, "storage", st("write", "../escape", "x"))
        .await
        .expect_err("bad key");
    assert_eq!(err.code, ErrorCode::InvalidInput);
}

/// E2E-LOADER-009 / E2E-BUS：真实 Wasm 插件之间经能力槽位总线链式调用，`use_slots` 授权、
/// 防环检测对插件身份同样生效。
#[tokio::test]
async fn e2e_loader_009_wasm_plugins_on_the_slot_bus() {
    let rt = runtime();
    let bus = Arc::new(SlotBus::new());
    let services = HostServices {
        bus: Some(Arc::clone(&bus)),
        ..HostServices::default()
    };
    let router = load(
        &rt,
        &PluginSpec::new("wasm-router", Slot::Router).use_slots(&[Slot::Mcp]),
        GuestVariant::Gateway,
        services.clone(),
    );
    let mcp = load(
        &rt,
        &PluginSpec::new("wasm-mcp", Slot::Mcp).use_slots(&[Slot::Router]),
        GuestVariant::Gateway,
        services,
    );
    bus.grant("wasm-router", &[Slot::Mcp]);
    bus.grant("wasm-mcp", &[Slot::Router]);
    bus.activate(
        Slot::Router,
        "wasm-router",
        router.handler(Slot::Router).expect("router handler"),
    )
    .expect("activate");
    bus.activate(
        Slot::Mcp,
        "wasm-mcp",
        mcp.handler(Slot::Mcp).expect("mcp handler"),
    )
    .expect("activate");

    // router → mcp：授权放行
    let payload = json!({"route-ctx": {"next": {"slot": "mcp", "method": "discover-catalog", "payload": {"ctx": {}}}}});
    let out = bus
        .invoke(
            &CallContext::host(),
            Slot::Router,
            "select-candidates",
            &serde_json::to_vec(&payload).expect("json"),
        )
        .await
        .expect("链式调用");
    assert_eq!(
        serde_json::from_slice::<Value>(&out).expect("json"),
        json!(["default"])
    );

    // router → mcp → router：环路
    let cyc = json!({"route-ctx": {"next": {"slot": "mcp", "method": "discover-catalog",
        "payload": {"ctx": {"next": {"slot": "router", "method": "select-candidates", "payload": {"route-ctx": {}}}}}}}});
    let err = bus
        .invoke(
            &CallContext::host(),
            Slot::Router,
            "select-candidates",
            &serde_json::to_vec(&cyc).expect("json"),
        )
        .await
        .expect_err("环路必须被拦截");
    assert_eq!(err.into_plugin_error().code, ErrorCode::InvalidInput);

    // router 撤权后 → capability-denied（以插件身份进入总线）
    bus.grant("wasm-router", &[]);
    let err = bus
        .invoke(
            &CallContext::host(),
            Slot::Router,
            "select-candidates",
            &serde_json::to_vec(&payload).expect("json"),
        )
        .await
        .expect_err("撤权后必须被拒");
    assert_eq!(err.into_plugin_error().code, ErrorCode::CapabilityDenied);
}

/// E2E-LOADER-009: 本地 agent 插件只读探测守门——白名单内可读，符号链接逃逸与白名单外路径被拒，
/// `probe_binaries` 之外的二进制不可探测。
#[cfg(unix)]
#[tokio::test]
async fn e2e_loader_009_local_probe_whitelist_and_symlink_escape() {
    use zenpie_host::wasm::FsLocalProbe;

    let rt = runtime();
    let home = tempfile::tempdir().expect("home");
    let outside = tempfile::tempdir().expect("outside");
    std::fs::write(outside.path().join("secret.txt"), "TOP SECRET").expect("write");
    let codex = home.path().join(".codex");
    std::fs::create_dir_all(&codex).expect("mkdir");
    std::fs::write(codex.join("config.toml"), "model = \"o3\"").expect("write");
    std::os::unix::fs::symlink(outside.path(), codex.join("escape")).expect("symlink");
    let bin = tempfile::tempdir().expect("bin");
    std::fs::write(bin.path().join("codex"), "#!/bin/sh\n").expect("fake binary");

    let probe =
        FsLocalProbe::new(home.path()).with_path_env(Some(bin.path().as_os_str().to_owned()));
    let services = HostServices {
        local_probe: Some(Arc::new(probe)),
        ..HostServices::default()
    };
    let spec = PluginSpec::new("agent-codex", Slot::Agent)
        .agent_paths(&["$HOME/.codex/**"])
        .probe_binaries(&["codex"]);
    let agent = load(&rt, &spec, GuestVariant::Local, services);
    let out = agent
        .call(
            &CallContext::host(),
            "agent",
            "detect",
            br#"{"agent-id":"codex"}"#.to_vec(),
        )
        .await
        .expect("call")
        .into_result()
        .expect("detect");
    let files = &out["files"];
    assert_eq!(
        files["$HOME/.codex/config.toml"],
        json!({"ok": "model = \"o3\""})
    );
    assert_eq!(
        files["$HOME/.codex/escape/secret.txt"],
        json!({"err": "capability-denied"})
    );
    assert_eq!(
        files["$HOME/.ssh/id_rsa"],
        json!({"err": "capability-denied"})
    );
    assert!(
        out["binary"].as_str().expect("str").contains("codex"),
        "{out}"
    );
    assert!(
        out["denied-binary"]
            .as_str()
            .expect("str")
            .contains("capability-denied"),
        "{out}"
    );

    // 网关变体不能冒充本地插件
    let err = rt
        .compile(guest_wasm(GuestVariant::Gateway), &spec.to_manifest())
        .expect_err("网关模块没有 agent world");
    assert_eq!(err.code(), "abi_world_missing");
}

/// E2E-LOADER-009: `lazy` 插件闲置回收——释放实例池但保留 `Arc<Module>`，再次命中瞬时重新实例化，
/// 且不重新编译。
#[tokio::test]
async fn e2e_loader_009_idle_reclaim_keeps_module() {
    let rt = runtime();
    let plugin = load(
        &rt,
        &observer("fixture-idle"),
        GuestVariant::Gateway,
        HostServices::default(),
    );
    event(&plugin, "echo", json!(1)).await.expect("echo");
    assert_eq!(plugin.idle_instances(), 1);
    assert_eq!(
        plugin.reclaim_idle(Duration::from_secs(300)),
        0,
        "未到闲置时间不回收"
    );
    assert_eq!(plugin.reclaim_idle(Duration::ZERO), 1);
    assert_eq!(plugin.idle_instances(), 0);
    assert_eq!(plugin.idle_memory_bytes(), 0);
    assert!(plugin.module().downgrade().is_alive(), "Module 必须保留");

    event(&plugin, "echo", json!(2)).await.expect("echo");
    assert_eq!(plugin.instantiations(), 2);
    assert_eq!(rt.compiles(), 1, "闲置回收后再次命中不得重新编译");
}

/// E2E-LOADER-009: KeyPool 宿主原语——429 冷却后自动切 Key，401 立即摘除；日志中的 Key 明文被打码。
#[tokio::test]
async fn e2e_loader_009_keypool_cooldown_and_secret_redaction() {
    let rt = runtime();
    let http = FakeHttp::new();
    let url = "https://search.example.com/q";
    http.respond_once(url, FakeResponse::status(429, "slow down"));
    http.respond_once(url, FakeResponse::ok(r#"{"items":[1]}"#));
    http.respond_once(url, FakeResponse::status(401, "bad key"));
    let pools = Arc::new(HostKeyPools::default());
    let clock = Arc::new(ManualClock::new());
    pools.insert(
        "fixture-search",
        "search-main",
        PoolConfig {
            strategy: Strategy::Failover,
            ..PoolConfig::default()
        },
        vec![
            (
                KeySlot::new(KeyId(1)).with_priority(1),
                "sk-primary-0001".to_string(),
            ),
            (
                KeySlot::new(KeyId(2)).with_priority(2),
                "sk-backup-0002".to_string(),
            ),
        ],
        clock,
    );
    let sink = Arc::new(MemorySink::default());
    let services = HostServices {
        http: Some(http.transport()),
        keypools: Some(pools.clone()),
        logs: Some(sink.clone()),
        ..HostServices::default()
    };
    let spec = PluginSpec::new("fixture-search", Slot::Mcp).allow_hosts(&["search.example.com"]);
    let plugin = load(&rt, &spec, GuestVariant::Gateway, services);
    let search = || {
        serde_json::to_vec(
            &json!({"tool-id": "web_search", "args": {"endpoint": url, "q": "zenpie"}}),
        )
        .expect("json")
    };

    // 1. 主 Key 被 429 → 冷却，插件报 quota-exhausted
    let err = plugin
        .call(&CallContext::host(), "mcp-hub", "call-tool", search())
        .await
        .expect("call")
        .into_result()
        .expect_err("429");
    assert_eq!(err.code, ErrorCode::QuotaExhausted);
    assert_eq!(err.retry_after_ms, Some(30_000));
    // 2. 自动切到备用 Key 成功
    let ok = plugin
        .call(&CallContext::host(), "mcp-hub", "call-tool", search())
        .await
        .expect("call")
        .into_result()
        .expect("ok");
    assert_eq!(ok["key-id"], "2");
    assert_eq!(ok["upstream"], json!({"items": [1]}));
    // 3. 备用 Key 401 → 立即摘除；主 Key 仍在冷却 → 池耗尽
    let err = plugin
        .call(&CallContext::host(), "mcp-hub", "call-tool", search())
        .await
        .expect("call")
        .into_result()
        .expect_err("401");
    assert_eq!(err.code, ErrorCode::Unauthorized);
    let err = plugin
        .call(&CallContext::host(), "mcp-hub", "call-tool", search())
        .await
        .expect("call")
        .into_result()
        .expect_err("exhausted");
    assert_eq!(err.code, ErrorCode::QuotaExhausted);

    let auth: Vec<String> = http
        .recorded()
        .iter()
        .filter_map(|r| r.header("authorization"))
        .collect();
    assert_eq!(
        auth,
        vec![
            "Bearer sk-primary-0001",
            "Bearer sk-backup-0002",
            "Bearer sk-backup-0002"
        ]
    );

    // 日志打码：插件把 Key 明文写进日志，宿主落地前替换掉
    pools.insert(
        "fixture-redact",
        "redact",
        PoolConfig::default(),
        vec![(KeySlot::new(KeyId(9)), "sk-redact-9999".to_string())],
        Arc::new(ManualClock::new()),
    );
    let noisy = load(
        &rt,
        &observer("fixture-redact"),
        GuestVariant::Gateway,
        HostServices {
            keypools: Some(pools.clone()),
            logs: Some(sink.clone()),
            ..HostServices::default()
        },
    );
    event(&noisy, "log-secret", json!({"pool": "redact"}))
        .await
        .expect("log-secret");
    let logs = sink.logs();
    let line = logs
        .iter()
        .find(|l| l.plugin_id == "fixture-redact")
        .expect("插件日志");
    assert_eq!(line.message, "using key 9 = ••••");
    assert!(logs.iter().all(|l| !l.message.contains("sk-")), "{logs:?}");
}

/// E2E-LOADER-009: 句柄防泄漏——单次调用超过 64 个活跃句柄即中止；调用结束时写端全部关闭。
#[tokio::test]
async fn e2e_loader_009_body_handle_limits() {
    let rt = runtime();
    let plugin = load(
        &rt,
        &observer("fixture-handles"),
        GuestVariant::Gateway,
        HostServices::default(),
    );
    let ok = event(&plugin, "handles", json!({"n": 5}))
        .await
        .expect("5 组句柄在上限内");
    assert_eq!(ok, json!(5));
    let err = event(&plugin, "handles", json!({"n": 40}))
        .await
        .expect_err("120 个句柄超过上限");
    assert_eq!(err.code, ErrorCode::Internal, "{err}");
}

/// 运行时陷阱类错误不会让宿主 panic；`CallError` 能折叠成 WIT 错误码。
#[test]
fn call_error_maps_to_wit_codes() {
    assert_eq!(
        CallError::Timeout.into_plugin_error().code,
        ErrorCode::Timeout
    );
    assert_eq!(CallError::Busy.into_plugin_error().code, ErrorCode::Refused);
    assert_eq!(
        CallError::Trap("x".into()).into_plugin_error().code,
        ErrorCode::Internal
    );
    let _ = HttpPolicy::default();
}

/// 宿主 `Op::Http` 成功响应信封附带向后兼容可选字段 `elapsed-ms`，不改动 `.wit`。
#[tokio::test]
async fn wasm_http_send_populates_elapsed_ms_field() {
    struct DelayedHttp(Duration);
    impl zenpie_host::wasm::HttpTransport for DelayedHttp {
        fn send(
            &self,
            _req: zenpie_host::wasm::OutboundRequest,
        ) -> zenpie_host::bus::BoxFuture<
            'static,
            Result<zenpie_host::wasm::InboundResponse, zenpie_host::bus::PluginError>,
        > {
            let d = self.0;
            Box::pin(async move {
                tokio::time::sleep(d).await;
                Ok(zenpie_host::wasm::InboundResponse {
                    status: 200,
                    headers: Vec::new(),
                    body: zenpie_host::wasm::Body::from_bytes(b"{\"ok\":true}".to_vec()),
                })
            })
        }
    }

    let rt = runtime();
    let spec = observer("fixture-elapsed").allow_hosts(&["decision.example.com"]);
    let plugin = load(
        &rt,
        &spec,
        GuestVariant::Gateway,
        HostServices {
            http: Some(Arc::new(DelayedHttp(Duration::from_millis(60)))),
            ..HostServices::default()
        },
    );
    let out = event(
        &plugin,
        "http-full",
        json!({"req": {"method": "POST", "url": "https://decision.example.com/systemone", "headers": []}}),
    )
    .await
    .expect("http-full");
    assert_eq!(out["status"], 200);
    let elapsed = out["elapsed-ms"].as_u64().expect("elapsed-ms");
    assert!(elapsed >= 50, "elapsed-ms 应反映宿主实测耗时：{elapsed}");
}

/// 未声明 `capabilities.storage = true` 的 Wasm 插件读写 `mem.*` 易失键同样被拒绝。
#[tokio::test]
async fn wasm_mem_storage_enforces_storage_capability() {
    let rt = runtime();
    let dir = tempfile::tempdir().expect("dir");
    let storage = Arc::new(zenpie_host::wasm::DirStorage::new(dir.path()));
    let denied = load(
        &rt,
        &observer("fixture-no-storage"),
        GuestVariant::Gateway,
        HostServices {
            storage: Some(storage.clone()),
            ..HostServices::default()
        },
    );
    let err = event(
        &denied,
        "storage",
        json!({"op": "write", "key": "mem.aff.00", "value": "x"}),
    )
    .await
    .expect_err("未声明 storage 必须拒绝 mem.*");
    assert_eq!(err.code, ErrorCode::CapabilityDenied);

    let allowed = load(
        &rt,
        &observer("fixture-with-storage").with_storage(true),
        GuestVariant::Gateway,
        HostServices {
            storage: Some(storage),
            ..HostServices::default()
        },
    );
    event(
        &allowed,
        "storage",
        json!({"op": "write", "key": "mem.aff.00", "value": "ok"}),
    )
    .await
    .expect("声明 storage 允许写 mem.*");
    let got = event(
        &allowed,
        "storage",
        json!({"op": "read", "key": "mem.aff.00"}),
    )
    .await
    .expect("read mem.*");
    assert_eq!(got, json!("ok"));
    assert!(
        !dir.path().join("fixture-with-storage/data").exists(),
        "Wasm 写 mem.* 不得创建磁盘 data 目录"
    );
}
