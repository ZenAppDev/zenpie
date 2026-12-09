//! Phase 0 前置 Spike：`wasmi` 解释器下跨协议流式 SSE 转换基准（14-protocol-translation.md §8.2）。
//!
//! ```text
//! cargo bench -p zenpie-e2e --bench protocol_sse_spike
//! ```
//!
//! 验证 ADR-0010 的重查门禁：
//! 1. 1,000 事件 & 10,000 token（含 `text_delta` + `tool_use` `input_json_delta` + `message_delta`）
//!    Anthropic SSE → OpenAI Chat Completions SSE 增量转换：测 TTFT、总耗时、吞吐与句柄回收；
//! 2. 32 路并发流式 SSE 转换：验证 `Slot::Protocol` 默认 `max_instances = 32` 无排队死锁与零句柄泄漏。

use std::sync::Arc;
use std::time::{Duration, Instant};

use bytes::Bytes;
use serde_json::json;
use zenpie_e2e::{GuestVariant, PluginSpec, guest_wasm};
use zenpie_host::Slot;
use zenpie_host::bus::CallContext;
use zenpie_host::wasm::{Body, HostServices, PIPE_CAPACITY, WasmRuntime, live_body_handles};

fn build_anthropic_sse(num_text_chunks: usize, num_tool_chunks: usize) -> Vec<Bytes> {
    let mut chunks = Vec::with_capacity(num_text_chunks + num_tool_chunks + 3);
    chunks.push(Bytes::from(
        "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_spike\",\"type\":\"message\",\"role\":\"assistant\",\"model\":\"claude-sonnet-4-5\",\"content\":[]}}\n\n",
    ));
    for i in 0..num_text_chunks {
        chunks.push(Bytes::from(format!(
            "event: content_block_delta\ndata: {{\"type\":\"content_block_delta\",\"index\":0,\"delta\":{{\"type\":\"text_delta\",\"text\":\"tok{i} \"}}}}\n\n"
        )));
    }
    if num_tool_chunks > 0 {
        chunks.push(Bytes::from(
            "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":1,\"content_block\":{\"type\":\"tool_use\",\"id\":\"toolu_01\",\"name\":\"read_file\",\"input\":{}}}\n\n",
        ));
        for i in 0..num_tool_chunks {
            chunks.push(Bytes::from(format!(
                "event: content_block_delta\ndata: {{\"type\":\"content_block_delta\",\"index\":1,\"delta\":{{\"type\":\"input_json_delta\",\"partial_json\":\"\\\"k{i}\\\":\\\"v{i}\\\",\"}}}}\n\n"
            )));
        }
    }
    chunks.push(Bytes::from(format!(
        "event: message_delta\ndata: {{\"type\":\"message_delta\",\"delta\":{{\"stop_reason\":\"tool_use\"}},\"usage\":{{\"input_tokens\":512,\"output_tokens\":{}}}}}\n\n",
        num_text_chunks + num_tool_chunks
    )));
    chunks.push(Bytes::from(
        "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n",
    ));
    chunks
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1e3
}

async fn run_stream_once(
    plugin: &Arc<zenpie_host::wasm::WasmPlugin>,
    chunks: &[Bytes],
) -> (Duration, Duration, usize) {
    let (tx, body) = Body::channel(PIPE_CAPACITY);
    let owned: Vec<Bytes> = chunks.to_vec();
    tokio::spawn(async move {
        for c in owned {
            if tx.send(Ok(c)).await.is_err() {
                return;
            }
        }
    });
    let t0 = Instant::now();
    let out = plugin
        .call_with_bodies(
            &CallContext::host().with_budget(Duration::from_secs(60)),
            "protocol",
            "translate-response",
            vec![body],
            |h| {
                serde_json::to_vec(&json!({
                    "ctx": {
                        "schema_version": 1,
                        "request_id": "req_spike",
                        "from_protocol": "anthropic",
                        "to_protocol": "openai_chat",
                        "inbound_model": "claude-sonnet-4-5",
                        "upstream_model": "claude-sonnet-4-5",
                        "stream": true,
                        "lossy_mode": "best_effort",
                        "is_error": false,
                    },
                    "resp": {
                        "status": 200,
                        "headers": [],
                        "body": h[0],
                    }
                }))
                .unwrap_or_default()
            },
        )
        .await
        .expect("translate-response");
    let out_h = out
        .value
        .as_ref()
        .and_then(|v| v["ok"]["resp"]["body"].as_u64())
        .expect("body handle") as u32;
    let mut stream = out.take_body(out_h).expect("take_body");
    let mut ttft: Option<Duration> = None;
    let mut total_bytes = 0usize;
    while let Some(item) = stream.next_chunk().await {
        let bytes = item.expect("chunk ok");
        if ttft.is_none() {
            ttft = Some(t0.elapsed());
        }
        total_bytes += bytes.len();
    }
    let total = t0.elapsed();
    drop(stream);
    drop(out);
    (ttft.unwrap_or(total), total, total_bytes)
}

fn main() {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .enable_all()
        .build()
        .expect("runtime");

    let wasm = guest_wasm(GuestVariant::Protocol);
    let manifest = PluginSpec::new("spike-protocol", Slot::Protocol).to_manifest();
    let runtime = WasmRuntime::default();
    let t_compile = Instant::now();
    let module = runtime
        .compile(wasm, &manifest)
        .expect("compile protocol wasm");
    let compile_ms = ms(t_compile.elapsed());
    let plugin = runtime.plugin(module, &manifest, HostServices::default());
    assert_eq!(
        plugin.max_instances(),
        32,
        "protocol 槽位默认并发实例数应为 32"
    );
    plugin.warm_up().expect("warm up");

    let summary = rt.block_on(async {
        // Warmup
        let warm = build_anthropic_sse(20, 5);
        let _ = run_stream_once(&plugin, &warm).await;

        // 1. 1,000 events (800 text + 200 tool delta)
        let chunks_1k = build_anthropic_sse(800, 200);
        let (ttft_1k, total_1k, bytes_1k) = run_stream_once(&plugin, &chunks_1k).await;

        // 2. 10,000 events (9,000 text + 1,000 tool delta)
        let chunks_10k = build_anthropic_sse(9_000, 1_000);
        let (ttft_10k, total_10k, bytes_10k) = run_stream_once(&plugin, &chunks_10k).await;

        // 3. 32 路并发流（每路 200 事件）
        let chunks_conc = Arc::new(build_anthropic_sse(180, 20));
        let t_conc = Instant::now();
        let mut handles = Vec::with_capacity(32);
        for _ in 0..32 {
            let p = Arc::clone(&plugin);
            let c = Arc::clone(&chunks_conc);
            handles.push(tokio::spawn(async move { run_stream_once(&p, &c).await }));
        }
        let mut conc_ttfts = Vec::with_capacity(32);
        let mut conc_bytes = 0usize;
        for h in handles {
            let (ttft, _, n) = h.await.expect("join");
            conc_ttfts.push(ms(ttft));
            conc_bytes += n;
        }
        let conc_wall = t_conc.elapsed();
        conc_ttfts.sort_by(f64::total_cmp);

        // 等待后台任务完全释放句柄
        tokio::time::sleep(Duration::from_millis(50)).await;
        let leaked = live_body_handles();

        json!({
            "env": {
                "os": std::env::consts::OS,
                "arch": std::env::consts::ARCH,
                "wasm_bytes": wasm.len(),
                "compile_ms": compile_ms,
                "max_instances": plugin.max_instances(),
                "instantiations": plugin.instantiations(),
            },
            "stream_1k": {
                "events": 1000,
                "ttft_ms": ms(ttft_1k),
                "total_ms": ms(total_1k),
                "events_per_sec": 1000.0 / total_1k.as_secs_f64(),
                "output_bytes": bytes_1k,
            },
            "stream_10k": {
                "events": 10000,
                "ttft_ms": ms(ttft_10k),
                "total_ms": ms(total_10k),
                "events_per_sec": 10000.0 / total_10k.as_secs_f64(),
                "output_bytes": bytes_10k,
            },
            "concurrent_32x200": {
                "streams": 32,
                "events_per_stream": 200,
                "total_events": 6400,
                "wall_ms": ms(conc_wall),
                "aggregate_events_per_sec": 6400.0 / conc_wall.as_secs_f64(),
                "ttft_p50_ms": conc_ttfts[15],
                "ttft_p95_ms": conc_ttfts[30],
                "ttft_max_ms": conc_ttfts[31],
                "total_output_bytes": conc_bytes,
            },
            "live_body_handles_after": leaked,
        })
    });

    println!("{}", serde_json::to_string_pretty(&summary).expect("json"));
    assert_eq!(
        summary["live_body_handles_after"].as_u64(),
        Some(0),
        "基准结束后不能有任何未回收的 BodyHandle"
    );
}
