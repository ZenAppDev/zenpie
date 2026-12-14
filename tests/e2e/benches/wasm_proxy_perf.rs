//! E2E-PERF-001：Wasm 模块加载与流式代理附加开销基准（docs/architecture/05-e2e-testing.md 的「性能基准」一节）。
//!
//! ```text
//! cargo bench -p zenpie-e2e --bench wasm_proxy_perf            # 完整采样
//! cargo bench -p zenpie-e2e --bench wasm_proxy_perf -- --quick # CI 冒烟
//! ```
//!
//! 1. **`wasmi::Module` 加载**：对真实夹具插件反复执行 `WasmRuntime::compile`（`Module::new` + Stage 4 校验），
//!    报告 p50 / p95 / p99；验收 p95 `< 5 ms`。
//! 2. **流式代理附加开销（配对差分）**：每轮交替测量
//!    - `T_direct`：宿主直接经传输层拉取上游 SSE 流；
//!    - `T_proxied`：同一上游经 `provider.call` 插件直通（`BodyHandle` 原样交回）后再拉取；
//!
//!    取 `ΔT = T_proxied - T_direct` 的分位数，抵消上游与运行时调度的共同波动；验收 p95 `< 1 ms`。
//!
//! 上游为进程内 Fake（不含真实网络），测的是加载器与 Wasm 边界本身的开销。
//! 设置 `ZENPIE_BENCH_OUT=<path>` 时把 JSON 摘要写到文件。

use std::sync::Arc;
use std::time::{Duration, Instant};

use bytes::Bytes;
use serde_json::json;
use zenpie_e2e::{FakeHttp, FakeResponse, GuestVariant, PluginSpec, guest_wasm};
use zenpie_host::Slot;
use zenpie_host::bus::CallContext;
use zenpie_host::wasm::{HostServices, HttpTransport, OutboundRequest, WasmRuntime};

fn percentiles(mut v: Vec<f64>) -> serde_json::Value {
    v.sort_by(f64::total_cmp);
    let at = |q: f64| v[((v.len() - 1) as f64 * q).round() as usize];
    json!({"n": v.len(), "p50": at(0.5), "p95": at(0.95), "p99": at(0.99), "max": at(1.0)})
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1e3
}

fn main() {
    let quick = std::env::args().any(|a| a == "--quick");
    let (load_n, proxy_n) = if quick { (30, 50) } else { (200, 500) };
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("runtime");

    // ---------------------------------------------------------------- 1. Module::new
    let wasm = guest_wasm(GuestVariant::Gateway);
    let manifest = PluginSpec::new("bench-provider", Slot::Provider)
        .allow_hosts(&["api.example.com"])
        .to_manifest();
    let runtime = WasmRuntime::default();
    let _ = runtime.compile(wasm, &manifest).expect("warm-up compile");
    let load: Vec<f64> = (0..load_n)
        .map(|_| {
            let t = Instant::now();
            std::hint::black_box(runtime.compile(wasm, &manifest).expect("compile"));
            ms(t.elapsed())
        })
        .collect();
    let load = percentiles(load);

    // ---------------------------------------------------------------- 2. 配对差分
    let http = FakeHttp::new();
    let url = "https://api.example.com/v1/chat";
    let chunks: Vec<Bytes> = (0..100)
        .map(|i| Bytes::from(format!("data: {{\"delta\":\"token{i}\"}}\n\n")))
        .collect();
    http.respond_always(url, FakeResponse::stream(chunks, Duration::ZERO));
    let transport: Arc<dyn HttpTransport> = http.transport();
    let module = runtime.compile(wasm, &manifest).expect("compile");
    let plugin = runtime.plugin(
        module,
        &manifest,
        HostServices {
            http: Some(Arc::clone(&transport)),
            ..HostServices::default()
        },
    );
    plugin.warm_up().expect("warm up");
    let args = serde_json::to_vec(&json!({
        "provider-id": "passthrough", "cred": {},
        "req": {"method": "POST", "url": url, "headers": [], "body": null, "timeout-ms": 5000},
    }))
    .expect("json");

    let (direct, proxied, delta) = rt.block_on(async {
        let direct_once = || async {
            let t = Instant::now();
            let resp = transport
                .send(OutboundRequest {
                    method: "POST".into(),
                    url: url.into(),
                    headers: Vec::new(),
                    body: None,
                    timeout: None,
                    proxy_override: None,
                })
                .await
                .expect("send");
            let n = resp.body.collect().await.expect("collect").len();
            (t.elapsed(), n)
        };
        let proxied_once = || async {
            let t = Instant::now();
            let out = plugin
                .call(&CallContext::host(), "provider", "call", args.clone())
                .await
                .expect("call");
            let h = out
                .value
                .as_ref()
                .and_then(|v| v["ok"]["body"].as_u64())
                .expect("handle") as u32;
            let n = out
                .take_body(h)
                .expect("body")
                .collect()
                .await
                .expect("collect")
                .len();
            (t.elapsed(), n)
        };
        for _ in 0..20 {
            direct_once().await;
            proxied_once().await;
        }
        let (mut d, mut p, mut delta) = (Vec::new(), Vec::new(), Vec::new());
        for i in 0..proxy_n {
            // 交替先后顺序，抵消顺序偏差
            let (td, tp) = if i % 2 == 0 {
                let a = direct_once().await;
                let b = proxied_once().await;
                (a, b)
            } else {
                let b = proxied_once().await;
                let a = direct_once().await;
                (a, b)
            };
            assert_eq!(td.1, tp.1, "直通必须逐字节一致");
            d.push(ms(td.0));
            p.push(ms(tp.0));
            delta.push(ms(tp.0) - ms(td.0));
        }
        (percentiles(d), percentiles(p), percentiles(delta))
    });

    let summary = json!({
        "env": {"os": std::env::consts::OS, "arch": std::env::consts::ARCH, "quick": quick,
                 "wasm_bytes": wasm.len()},
        "module_load_ms": load,
        "proxy_direct_ms": direct,
        "proxy_passthrough_ms": proxied,
        "proxy_overhead_delta_ms": delta,
        "gates": {
            "module_load_p95_lt_5ms": load["p95"].as_f64().is_some_and(|v| v < 5.0),
            "proxy_overhead_p95_lt_1ms": delta["p95"].as_f64().is_some_and(|v| v < 1.0),
        },
        "instantiations": plugin.instantiations(),
        "compiles": runtime.compiles(),
    });
    let text = serde_json::to_string_pretty(&summary).expect("json");
    println!("{text}");
    if let Some(path) = std::env::var_os("ZENPIE_BENCH_OUT") {
        std::fs::write(path, &text).expect("写入基准摘要");
    }
}
