#![forbid(unsafe_code)]

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Instant;

use zenpie_api::ADMIN_HEADER;
use zenpie_core::config::{GatewayConfig, NewPoolKey};
use zenpie_core::crypto::MasterKey;
use zenpie_core::{KeyId, KeySlot, PoolConfig, SystemClock};
use zenpie_gateway::gateway::{GatewayOptions, start};
use zenpie_host::wasm::{DirStorage, HostKeyPools, KeyOutcome, KeyPoolRegistry, PluginStorage};
use zenpie_verify::TempDir;
use zenpie_x::dirs::Dirs;
use zenpie_x::json::{Value, json};

fn round3(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let idx = ((sorted.len() as f64 * p) as usize).min(sorted.len() - 1);
    sorted[idx]
}

fn summarize(mut samples: Vec<f64>) -> Value {
    samples.sort_by(|a, b| a.total_cmp(b));
    json!({
        "runs": samples.len(),
        "median_ms": round3(percentile(&samples, 0.50)),
        "p95_ms": round3(percentile(&samples, 0.95)),
        "min_ms": round3(samples.first().copied().unwrap_or(0.0)),
        "max_ms": round3(samples.last().copied().unwrap_or(0.0)),
    })
}

async fn bench_admin_endpoint(
    client: &zenpie_x::http::Client,
    url: &str,
    admin_key: &str,
    rounds: usize,
    iters_per_round: usize,
    expected_pools: usize,
) -> (Value, usize) {
    let mut all = Vec::with_capacity(rounds * iters_per_round);
    let mut round_medians = Vec::with_capacity(rounds);
    let mut errors = 0usize;
    for _ in 0..rounds {
        let mut r_samples = Vec::with_capacity(iters_per_round);
        for _ in 0..iters_per_round {
            let t0 = Instant::now();
            let Ok(resp) = client.get(url).header(ADMIN_HEADER, admin_key).send().await else {
                errors += 1;
                continue;
            };
            if resp.status().as_u16() != 200 {
                errors += 1;
                continue;
            }
            let Ok(bytes) = resp.bytes().await else {
                errors += 1;
                continue;
            };
            let Ok(val) = zenpie_x::json::from_slice::<Value>(&bytes) else {
                errors += 1;
                continue;
            };
            let pool_count = val["keypools"].as_array().map_or(0, Vec::len);
            if pool_count != expected_pools {
                errors += 1;
                continue;
            }
            r_samples.push(t0.elapsed().as_secs_f64() * 1000.0);
        }
        let mut s = r_samples.clone();
        s.sort_by(|a, b| a.total_cmp(b));
        round_medians.push(round3(percentile(&s, 0.50)));
        all.extend(r_samples);
    }
    (
        json!({
            "pooled": summarize(all),
            "round_medians_ms": round_medians,
        }),
        errors,
    )
}

#[tokio::main]
async fn main() {
    let rounds = 5usize;
    let mut total_errors = 0usize;

    // 1. Seed a real gateway with 20 providers x 5 encrypted keys = 100 encrypted secrets
    let tmp = TempDir::new("perf-workloads");
    let dirs = Dirs::under(tmp.path());
    dirs.ensure().expect("ensure dirs");
    let key = MasterKey::load(&dirs.data.join("master.key"), true).expect("master key");
    let mut cfg = GatewayConfig::default();
    let provider_count = 20usize;
    let keys_per_provider = 5usize;
    for p in 0..provider_count {
        let plugin = format!("provider-{p:02}");
        for k in 0..keys_per_provider {
            let secret = format!("zp-bench-prov-{p:02}-key{k:02}-0123456789abcdefABCDEF");
            let label = format!("key-{k}");
            cfg.add_pool_key(
                &key,
                &plugin,
                "default",
                NewPoolKey {
                    label: &label,
                    secret: &secret,
                    weight: 1,
                    priority: 0,
                },
            )
            .expect("add encrypted key");
        }
    }
    cfg.save(&dirs.data.join("gateway.json"))
        .expect("save seeded gateway.json");

    let admin_key = "zp-admin-workloads-0123456789abcdef";
    let mut opts = GatewayOptions::local(dirs);
    opts.inference_addr = SocketAddr::from(([127, 0, 0, 1], 0));
    opts.admin_addr = SocketAddr::from(([127, 0, 0, 1], 0));
    opts.ipc = false;
    opts.allow_stdio_mcp = false;
    opts.bootstrap_admin_key = Some(admin_key.to_string());
    let gw = start(opts).await.expect("start gateway");

    let tls =
        zenpie_x::tls::shared_client_config(zenpie_x::tls::RootPolicy::WebpkiOnly).expect("tls");
    let client = zenpie_x::http::Client::builder()
        .use_preconfigured_tls(tls)
        .no_proxy()
        .build()
        .expect("client");

    let adm_base = format!("http://{}", gw.admin_addr);
    let bootstrap_url = format!("{adm_base}/api/v1/workspace/bootstrap");
    let monitor_url = format!("{adm_base}/api/v1/workspace/monitor");

    // Warmup
    let _ = bench_admin_endpoint(&client, &bootstrap_url, admin_key, 1, 10, provider_count).await;
    let _ = bench_admin_endpoint(&client, &monitor_url, admin_key, 1, 10, provider_count).await;

    let (bootstrap_res, e1) = bench_admin_endpoint(
        &client,
        &bootstrap_url,
        admin_key,
        rounds,
        50,
        provider_count,
    )
    .await;
    let (monitor_res, e2) =
        bench_admin_endpoint(&client, &monitor_url, admin_key, rounds, 50, provider_count).await;
    total_errors += e1 + e2;

    // 2. Check mcp_cache_epoch churn on non-MCP provider 429 rate-limit report
    let epoch_before = gw.shared.mcp_cache_epoch();
    gw.shared
        .report_key_outcome("provider-00", "default", "1", KeyOutcome::RateLimited(None));
    let epoch_after = gw.shared.mcp_cache_epoch();

    // 3. Benchmark HostKeyPools::redact with 100 secrets (clean 4KB vs 3-hit 4KB)
    let keypools = HostKeyPools::default();
    let clock: Arc<dyn zenpie_core::Clock> = Arc::new(SystemClock);
    for p in 0..20usize {
        let mut specs = Vec::new();
        for k in 0..5usize {
            let raw = if k == 0 {
                format!(
                    r#"{{"access_token":"at-tok-{p:02}-{k:02}-benchtoken000000","refresh_token":"rt-tok-{p:02}-{k:02}-benchrefresh0000"}}"#
                )
            } else {
                format!("zp-bench-redact-{p:02}-{k:02}-0123456789abcdef0123456789")
            };
            specs.push((KeySlot::new(KeyId((p * 5 + k + 1) as u64)), raw));
        }
        keypools.insert(
            &format!("prov-{p:02}"),
            "default",
            PoolConfig::default(),
            specs,
            Arc::clone(&clock),
        );
    }
    let clean_4kb = "2026-12-24T15:00:00Z INFO gateway::inference status=200 latency_ms=142 model=gpt-5.4 tokens=1024 request_id=req_0123456789abcdef\n".repeat(32);
    let mut hit_4kb = clean_4kb.clone();
    hit_4kb.push_str("upstream error header Authorization: Bearer zp-bench-redact-05-03-0123456789abcdef0123456789 ");
    hit_4kb.push_str("oauth_val=at-tok-12-00-benchtoken000000 ");
    hit_4kb.push_str("backup=zp-bench-redact-19-04-0123456789abcdef0123456789");

    let mut clean_round_us = Vec::with_capacity(rounds);
    let mut hit_round_us = Vec::with_capacity(rounds);
    let redact_iters = 500usize;
    for _ in 0..rounds {
        let t0 = Instant::now();
        for _ in 0..redact_iters {
            let out = keypools.redact(&clean_4kb);
            if out.len() != clean_4kb.len() {
                total_errors += 1;
            }
        }
        clean_round_us.push(round3(
            t0.elapsed().as_secs_f64() * 1_000_000.0 / redact_iters as f64,
        ));

        let t1 = Instant::now();
        for _ in 0..redact_iters {
            let out = keypools.redact(&hit_4kb);
            if out.contains("zp-bench-redact-05-03")
                || out.contains("at-tok-12-00")
                || out.contains("zp-bench-redact-19-04")
            {
                total_errors += 1;
            }
        }
        hit_round_us.push(round3(
            t1.elapsed().as_secs_f64() * 1_000_000.0 / redact_iters as f64,
        ));
    }
    let mut cs = clean_round_us.clone();
    cs.sort_by(|a, b| a.total_cmp(b));
    let mut hs = hit_round_us.clone();
    hs.sort_by(|a, b| a.total_cmp(b));

    // 4. Benchmark DirStorage warm read & persistent write
    let st_dir = TempDir::new("perf-storage");
    let storage = DirStorage::new(st_dir.path());
    let payload = vec![b'z'; 4096];
    storage
        .write("plug-bench", "state.json", &payload)
        .expect("seed write");
    let mut read_round_us = Vec::with_capacity(rounds);
    let mut write_round_ms = Vec::with_capacity(rounds);
    for _ in 0..rounds {
        let t0 = Instant::now();
        for _ in 0..1000 {
            let got = storage
                .read("plug-bench", "state.json")
                .expect("read")
                .expect("some");
            if got.len() != payload.len() {
                total_errors += 1;
            }
        }
        read_round_us.push(round3(t0.elapsed().as_secs_f64() * 1_000_000.0 / 1000.0));

        let t1 = Instant::now();
        for _ in 0..20 {
            storage
                .write("plug-bench", "state.json", &payload)
                .expect("write");
        }
        write_round_ms.push(round3(t1.elapsed().as_secs_f64() * 1000.0 / 20.0));
    }
    let mut rs = read_round_us.clone();
    rs.sort_by(|a, b| a.total_cmp(b));
    let mut ws = write_round_ms.clone();
    ws.sort_by(|a, b| a.total_cmp(b));

    let out = json!({
        "rounds": rounds,
        "total_errors": total_errors,
        "t2a_loaded_100keys_admin": {
            "providers": provider_count,
            "keys_total": provider_count * keys_per_provider,
            "workspace_bootstrap": bootstrap_res,
            "workspace_monitor": monitor_res,
        },
        "t2b_provider_429_mcp_epoch_bumped": epoch_after > epoch_before,
        "t2c_redact_100secrets_4kb": {
            "clean_median_us_per_call": cs[rounds / 2],
            "clean_rounds_us": clean_round_us,
            "hit3_median_us_per_call": hs[rounds / 2],
            "hit3_rounds_us": hit_round_us,
        },
        "t2d_dir_storage_4kb": {
            "warm_read_median_us": rs[rounds / 2],
            "warm_read_rounds_us": read_round_us,
            "persistent_write_median_ms": ws[rounds / 2],
            "persistent_write_rounds_ms": write_round_ms,
        }
    });
    println!("{}", zenpie_x::json::to_string_pretty(&out).expect("json"));

    gw.shutdown();
    gw.wait().await;
    assert_eq!(total_errors, 0, "perf_workloads had {total_errors} errors");
}
