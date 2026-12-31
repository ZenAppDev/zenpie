#![forbid(unsafe_code)]

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::Router;
use axum::body::Body;
use axum::http::header::CONTENT_TYPE;
use axum::http::{HeaderValue, StatusCode};
use axum::response::IntoResponse;
use axum::routing::{get, post};
use tokio::net::TcpListener;
use tokio::sync::Semaphore;
use zenpie_api::ADMIN_HEADER;
use zenpie_gateway::gateway::{GatewayOptions, start};
use zenpie_verify::TempDir;
use zenpie_x::dirs::Dirs;
use zenpie_x::json::{Value, json};

fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let idx = ((sorted.len() as f64 * p) as usize).min(sorted.len() - 1);
    sorted[idx]
}

fn summarize(mut samples: Vec<f64>) -> Value {
    samples.sort_by(|a, b| a.total_cmp(b));
    let median = percentile(&samples, 0.50);
    let p95 = percentile(&samples, 0.95);
    let p99 = percentile(&samples, 0.99);
    json!({
        "runs": samples.len(),
        "median_ms": (median * 1000.0).round() / 1000.0,
        "p95_ms": (p95 * 1000.0).round() / 1000.0,
        "p99_ms": (p99 * 1000.0).round() / 1000.0,
        "min_ms": (samples.first().copied().unwrap_or(0.0) * 1000.0).round() / 1000.0,
        "max_ms": (samples.last().copied().unwrap_or(0.0) * 1000.0).round() / 1000.0,
    })
}

const SSE_INTER_CHUNK_DELAY_MS: u64 = 15;

const EXPECTED_SSE_FRAMES: [&str; 4] = [
    "data: {\"id\":\"s1\",\"choices\":[{\"delta\":{\"content\":\"chunk-1 \"}}]}",
    "data: {\"id\":\"s1\",\"choices\":[{\"delta\":{\"content\":\"chunk-2 \"}}]}",
    "data: {\"id\":\"s1\",\"choices\":[{\"delta\":{\"content\":\"chunk-3\"}}]}",
    "data: [DONE]",
];

fn validate_sse_event_sequence(raw: &[u8]) -> bool {
    let Ok(text) = std::str::from_utf8(raw) else {
        return false;
    };
    if !text.ends_with("\n\n") && !text.ends_with("\r\n\r\n") {
        return false;
    }
    let frames: Vec<&str> = text
        .split("\n\n")
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    frames.len() == EXPECTED_SSE_FRAMES.len()
        && frames
            .iter()
            .zip(EXPECTED_SSE_FRAMES.iter())
            .all(|(got, exp)| got == exp)
}

fn round3(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}

fn summarize_round_deltas(deltas: &[f64]) -> Value {
    let mut sorted = deltas.to_vec();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let rounded: Vec<f64> = deltas.iter().copied().map(round3).collect();
    json!({
        "per_round_ms": rounded,
        "median_ms": round3(percentile(&sorted, 0.50)),
        "min_ms": round3(sorted.first().copied().unwrap_or(0.0)),
        "max_ms": round3(sorted.last().copied().unwrap_or(0.0)),
    })
}

async fn start_mock_upstream() -> (SocketAddr, tokio::task::JoinHandle<()>) {
    async fn handle_chat(body: axum::body::Bytes) -> impl IntoResponse {
        let is_stream = body.windows(13).any(|w| w == b"\"stream\":true");
        if is_stream {
            let stream = futures_util::stream::unfold(0u8, |step| async move {
                match step {
                    0 => Some((
                        Ok::<_, std::convert::Infallible>(
                            "data: {\"id\":\"s1\",\"choices\":[{\"delta\":{\"content\":\"chunk-1 \"}}]}\n\n",
                        ),
                        1,
                    )),
                    1 => {
                        tokio::time::sleep(Duration::from_millis(SSE_INTER_CHUNK_DELAY_MS)).await;
                        Some((
                            Ok(
                                "data: {\"id\":\"s1\",\"choices\":[{\"delta\":{\"content\":\"chunk-2 \"}}]}\n\n",
                            ),
                            2,
                        ))
                    }
                    2 => Some((
                        Ok(
                            "data: {\"id\":\"s1\",\"choices\":[{\"delta\":{\"content\":\"chunk-3\"}}]}\n\n",
                        ),
                        3,
                    )),
                    3 => Some((Ok("data: [DONE]\n\n"), 4)),
                    _ => None,
                }
            });
            let mut resp = Body::from_stream(stream).into_response();
            resp.headers_mut().insert(
                CONTENT_TYPE,
                HeaderValue::from_static("text/event-stream; charset=utf-8"),
            );
            resp
        } else {
            (
                StatusCode::OK,
                [(CONTENT_TYPE, HeaderValue::from_static("application/json"))],
                br#"{"id":"c1","object":"chat.completion","model":"bench-m","choices":[{"index":0,"message":{"role":"assistant","content":"ok"},"finish_reason":"stop"}],"usage":{"prompt_tokens":10,"completion_tokens":2,"total_tokens":12}}"#.to_vec(),
            )
                .into_response()
        }
    }

    async fn handle_catalog() -> impl IntoResponse {
        let cat = zenpie_api::FederationCatalog {
            protocol_version: 1,
            instance_id: "bench-mock-peer".to_string(),
            name: "Bench Mock".to_string(),
            revision: 1,
            models: vec![zenpie_api::FederationModel {
                id: "bench-m".to_string(),
                protocols: vec!["openai".to_string()],
                health: "healthy".to_string(),
                ..Default::default()
            }],
            ..Default::default()
        };
        (
            StatusCode::OK,
            [(CONTENT_TYPE, HeaderValue::from_static("application/json"))],
            zenpie_x::json::to_vec(&cat).expect("encode catalog"),
        )
    }

    let app = Router::new()
        .route("/v1/chat/completions", post(handle_chat))
        .route(zenpie_api::paths::FEDERATION_CATALOG, get(handle_catalog))
        .route("/healthz", get(|| async { "ok" }));
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind mock upstream");
    let addr = listener.local_addr().expect("mock addr");
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (addr, handle)
}

async fn run_sync_batch(
    client: &zenpie_x::http::Client,
    url: &str,
    auth: Option<&str>,
    body: &'static str,
    total_reqs: usize,
    concurrency: usize,
) -> (Vec<f64>, usize, f64) {
    let sem = Arc::new(Semaphore::new(concurrency));
    let t_wall = Instant::now();
    let mut handles = Vec::with_capacity(total_reqs);
    for _ in 0..total_reqs {
        let permit = Arc::clone(&sem).acquire_owned().await.expect("sem");
        let client = client.clone();
        let url = url.to_string();
        let auth = auth.map(str::to_string);
        handles.push(tokio::spawn(async move {
            let _permit = permit;
            let t0 = Instant::now();
            let mut req = client
                .post(&url)
                .header("content-type", "application/json")
                .body(body);
            if let Some(a) = &auth {
                req = req.header("authorization", a);
            }
            let Ok(resp) = req.send().await else {
                return Err(());
            };
            if resp.status().as_u16() != 200 {
                return Err(());
            }
            let Ok(bytes) = resp.bytes().await else {
                return Err(());
            };
            if bytes.is_empty() || !bytes.windows(15).any(|w| w == b"chat.completion") {
                return Err(());
            }
            Ok(t0.elapsed().as_secs_f64() * 1000.0)
        }));
    }
    let mut lats = Vec::with_capacity(total_reqs);
    let mut errors = 0usize;
    for h in handles {
        match h.await.expect("join") {
            Ok(ms) => lats.push(ms),
            Err(()) => errors += 1,
        }
    }
    let rps = (lats.len() as f64) / t_wall.elapsed().as_secs_f64().max(1e-6);
    (lats, errors, rps)
}

async fn run_sse_batch(
    client: &zenpie_x::http::Client,
    url: &str,
    auth: Option<&str>,
    body: &'static str,
    total_reqs: usize,
    concurrency: usize,
) -> (Vec<f64>, Vec<f64>, usize) {
    let sem = Arc::new(Semaphore::new(concurrency));
    let mut handles = Vec::with_capacity(total_reqs);
    for _ in 0..total_reqs {
        let permit = Arc::clone(&sem).acquire_owned().await.expect("sem");
        let client = client.clone();
        let url = url.to_string();
        let auth = auth.map(str::to_string);
        handles.push(tokio::spawn(async move {
            let _permit = permit;
            let t0 = Instant::now();
            let mut req = client
                .post(&url)
                .header("content-type", "application/json")
                .body(body);
            if let Some(a) = &auth {
                req = req.header("authorization", a);
            }
            let Ok(resp) = req.send().await else {
                return Err(());
            };
            if resp.status().as_u16() != 200 {
                return Err(());
            }
            let mut resp = resp;
            let mut ttfb_ms: Option<f64> = None;
            let mut all = Vec::new();
            loop {
                match resp.chunk().await {
                    Ok(Some(chunk)) => {
                        if ttfb_ms.is_none() && !chunk.is_empty() {
                            ttfb_ms = Some(t0.elapsed().as_secs_f64() * 1000.0);
                        }
                        all.extend_from_slice(&chunk);
                    }
                    Ok(None) => break,
                    Err(_) => return Err(()),
                }
            }
            let total_ms = t0.elapsed().as_secs_f64() * 1000.0;
            let Some(ttfb) = ttfb_ms else {
                return Err(());
            };
            let valid_sequence = validate_sse_event_sequence(&all);
            // Detects full-EOF buffering (first chunk arrives before delayed tail chunks).
            let streamed_before_eof = ttfb + 5.0 < total_ms;
            if !valid_sequence || !streamed_before_eof {
                return Err(());
            }
            Ok((ttfb, total_ms))
        }));
    }
    let mut ttfbs = Vec::with_capacity(total_reqs);
    let mut totals = Vec::with_capacity(total_reqs);
    let mut errors = 0usize;
    for h in handles {
        match h.await.expect("join") {
            Ok((ttfb, total)) => {
                ttfbs.push(ttfb);
                totals.push(total);
            }
            Err(()) => errors += 1,
        }
    }
    (ttfbs, totals, errors)
}

#[tokio::main]
async fn main() {
    // 1. Isolate TLS root-store init cost: webpki-only vs webpki+native-certs
    let t_webpki = Instant::now();
    let _ = zenpie_x::tls::webpki_root_store();
    let webpki_ms = t_webpki.elapsed().as_secs_f64() * 1000.0;

    let t_native = Instant::now();
    let native_res = rustls_native_certs::load_native_certs();
    let native_ms = t_native.elapsed().as_secs_f64() * 1000.0;
    let native_count = native_res.certs.len();

    // 2. Start mock upstream + real in-process ZenPie gateway
    let (mock_addr, mock_task) = start_mock_upstream().await;
    let tmp = TempDir::new("proxy-bench");
    let dirs = Dirs::under(tmp.path());
    let admin_key = "zp-admin-bench-0123456789abcdef";

    let mut opts = GatewayOptions::local(dirs);
    opts.inference_addr = SocketAddr::from(([127, 0, 0, 1], 0));
    opts.admin_addr = SocketAddr::from(([127, 0, 0, 1], 0));
    opts.ipc = false;
    opts.allow_stdio_mcp = false;
    opts.bootstrap_admin_key = Some(admin_key.to_string());

    let t_gw_start = Instant::now();
    let gw = start(opts).await.expect("start gateway");
    let gw_start_ms = t_gw_start.elapsed().as_secs_f64() * 1000.0;

    let tls =
        zenpie_x::tls::shared_client_config(zenpie_x::tls::RootPolicy::WebpkiOnly).expect("tls");
    let client = zenpie_x::http::Client::builder()
        .use_preconfigured_tls(tls)
        .no_proxy()
        .pool_max_idle_per_host(32)
        .build()
        .expect("client");

    let adm_base = format!("http://{}", gw.admin_addr);
    let key_resp = client
        .post(format!("{adm_base}{}", zenpie_api::paths::API_KEYS))
        .header(ADMIN_HEADER, admin_key)
        .header("content-type", "application/json")
        .body(r#"{"label":"proxy-bench"}"#)
        .send()
        .await
        .expect("create key");
    let key_json: Value =
        zenpie_x::json::from_slice(&key_resp.bytes().await.expect("bytes")).expect("json");
    let api_key = key_json["secret"].as_str().expect("secret").to_string();
    let bearer = format!("Bearer {api_key}");

    let peer_resp = client
        .post(format!("{adm_base}{}", zenpie_api::paths::PEERS))
        .header(ADMIN_HEADER, admin_key)
        .header("content-type", "application/json")
        .body(
            zenpie_x::json::to_vec(&json!({
                "id": "bench-peer",
                "name": "Bench Peer",
                "inference_url": format!("http://{mock_addr}"),
                "api_key": "zpk_peer_bench",
                "allow_insecure_http": true,
                "enabled": true
            }))
            .expect("peer json"),
        )
        .send()
        .await
        .expect("add peer");
    assert_eq!(peer_resp.status().as_u16(), 200);

    let direct_url = format!("http://{mock_addr}/v1/chat/completions");
    let gw_url = format!("http://{}/v1/chat/completions", gw.inference_addr);

    const DIRECT_SYNC: &str = r#"{"model":"bench-m","messages":[{"role":"user","content":"hi"}]}"#;
    const GW_SYNC: &str =
        r#"{"model":"bench-peer/bench-m","messages":[{"role":"user","content":"hi"}]}"#;
    const DIRECT_SSE: &str =
        r#"{"model":"bench-m","stream":true,"messages":[{"role":"user","content":"hi"}]}"#;
    const GW_SSE: &str = r#"{"model":"bench-peer/bench-m","stream":true,"messages":[{"role":"user","content":"hi"}]}"#;

    // Warmup both sides
    let _ = run_sync_batch(&client, &direct_url, None, DIRECT_SYNC, 20, 4).await;
    let _ = run_sync_batch(&client, &gw_url, Some(&bearer), GW_SYNC, 20, 4).await;

    // 5 alternating A/B rounds per workload (perf-check Q5)
    let rounds = 5usize;
    let mut err_total = 0usize;

    let (mut d_c1, mut g_c1) = (Vec::new(), Vec::new());
    let (mut d_c16, mut g_c16) = (Vec::new(), Vec::new());
    let (mut d_c16_rps, mut g_c16_rps) = (Vec::new(), Vec::new());
    let (mut d_sse_ttfb, mut g_sse_ttfb) = (Vec::new(), Vec::new());
    let (mut d_sse_c16_ttfb, mut g_sse_c16_ttfb) = (Vec::new(), Vec::new());
    let mut rd_c1 = Vec::with_capacity(rounds);
    let mut rd_c16 = Vec::with_capacity(rounds);
    let mut rd_sse_c1 = Vec::with_capacity(rounds);
    let mut rd_sse_c16 = Vec::with_capacity(rounds);

    let median_of = |vals: &[f64]| {
        let mut s = vals.to_vec();
        s.sort_by(|a, b| a.total_cmp(b));
        percentile(&s, 0.50)
    };

    for r in 0..rounds {
        let direct_first = r % 2 == 0;
        let (dl, de, gl, ge) = if direct_first {
            let (dl, de, _) = run_sync_batch(&client, &direct_url, None, DIRECT_SYNC, 100, 1).await;
            let (gl, ge, _) =
                run_sync_batch(&client, &gw_url, Some(&bearer), GW_SYNC, 100, 1).await;
            (dl, de, gl, ge)
        } else {
            let (gl, ge, _) =
                run_sync_batch(&client, &gw_url, Some(&bearer), GW_SYNC, 100, 1).await;
            let (dl, de, _) = run_sync_batch(&client, &direct_url, None, DIRECT_SYNC, 100, 1).await;
            (dl, de, gl, ge)
        };
        err_total += de + ge;
        rd_c1.push(median_of(&gl) - median_of(&dl));
        d_c1.extend(dl);
        g_c1.extend(gl);

        let (dl16, de16, drps, gl16, ge16, grps) = if direct_first {
            let (dl16, de16, drps) =
                run_sync_batch(&client, &direct_url, None, DIRECT_SYNC, 400, 16).await;
            let (gl16, ge16, grps) =
                run_sync_batch(&client, &gw_url, Some(&bearer), GW_SYNC, 400, 16).await;
            (dl16, de16, drps, gl16, ge16, grps)
        } else {
            let (gl16, ge16, grps) =
                run_sync_batch(&client, &gw_url, Some(&bearer), GW_SYNC, 400, 16).await;
            let (dl16, de16, drps) =
                run_sync_batch(&client, &direct_url, None, DIRECT_SYNC, 400, 16).await;
            (dl16, de16, drps, gl16, ge16, grps)
        };
        err_total += de16 + ge16;
        rd_c16.push(median_of(&gl16) - median_of(&dl16));
        d_c16.extend(dl16);
        g_c16.extend(gl16);
        d_c16_rps.push(drps);
        g_c16_rps.push(grps);

        let (dt, dse, gt, gse) = if direct_first {
            let (dt, _, dse) = run_sse_batch(&client, &direct_url, None, DIRECT_SSE, 30, 1).await;
            let (gt, _, gse) = run_sse_batch(&client, &gw_url, Some(&bearer), GW_SSE, 30, 1).await;
            (dt, dse, gt, gse)
        } else {
            let (gt, _, gse) = run_sse_batch(&client, &gw_url, Some(&bearer), GW_SSE, 30, 1).await;
            let (dt, _, dse) = run_sse_batch(&client, &direct_url, None, DIRECT_SSE, 30, 1).await;
            (dt, dse, gt, gse)
        };
        err_total += dse + gse;
        rd_sse_c1.push(median_of(&gt) - median_of(&dt));
        d_sse_ttfb.extend(dt);
        g_sse_ttfb.extend(gt);

        let (dt16, dse16, gt16, gse16) = if direct_first {
            let (dt16, _, dse16) =
                run_sse_batch(&client, &direct_url, None, DIRECT_SSE, 160, 16).await;
            let (gt16, _, gse16) =
                run_sse_batch(&client, &gw_url, Some(&bearer), GW_SSE, 160, 16).await;
            (dt16, dse16, gt16, gse16)
        } else {
            let (gt16, _, gse16) =
                run_sse_batch(&client, &gw_url, Some(&bearer), GW_SSE, 160, 16).await;
            let (dt16, _, dse16) =
                run_sse_batch(&client, &direct_url, None, DIRECT_SSE, 160, 16).await;
            (dt16, dse16, gt16, gse16)
        };
        err_total += dse16 + gse16;
        rd_sse_c16.push(median_of(&gt16) - median_of(&dt16));
        d_sse_c16_ttfb.extend(dt16);
        g_sse_c16_ttfb.extend(gt16);
    }

    let d_c1_s = summarize(d_c1);
    let g_c1_s = summarize(g_c1);
    let d_c16_s = summarize(d_c16);
    let g_c16_s = summarize(g_c16);
    let d_sse_s = summarize(d_sse_ttfb);
    let g_sse_s = summarize(g_sse_ttfb);
    let d_sse16_s = summarize(d_sse_c16_ttfb);
    let g_sse16_s = summarize(g_sse_c16_ttfb);

    let delta = |g: &Value, d: &Value, k: &str| {
        round3(g[k].as_f64().unwrap_or(0.0) - d[k].as_f64().unwrap_or(0.0))
    };

    d_c16_rps.sort_by(|a, b| a.total_cmp(b));
    g_c16_rps.sort_by(|a, b| a.total_cmp(b));

    let out = json!({
        "alternating_rounds": rounds,
        "sse_inter_chunk_delay_ms": SSE_INTER_CHUNK_DELAY_MS,
        "total_errors": err_total,
        "standalone_tls_and_start_probe": {
            "note": "Standalone single-process probes, not an in-process phase breakdown of gateway::start",
            "webpki_root_store_ms": round3(webpki_ms),
            "rustls_native_certs_ms": round3(native_ms),
            "native_certs_count": native_count,
            "gateway_start_after_certs_ms": round3(gw_start_ms)
        },
        "s1a_sync_c1": {
            "direct": d_c1_s,
            "gateway": g_c1_s,
            "delta_p50_ms": delta(&g_c1_s, &d_c1_s, "median_ms"),
            "delta_p95_ms": delta(&g_c1_s, &d_c1_s, "p95_ms"),
            "delta_p99_ms": delta(&g_c1_s, &d_c1_s, "p99_ms"),
            "paired_round_delta_p50": summarize_round_deltas(&rd_c1),
        },
        "s1a_sync_c16": {
            "direct": d_c16_s,
            "gateway": g_c16_s,
            "direct_median_rps": d_c16_rps[rounds / 2].round(),
            "gateway_median_rps": g_c16_rps[rounds / 2].round(),
            "delta_p50_ms": delta(&g_c16_s, &d_c16_s, "median_ms"),
            "delta_p95_ms": delta(&g_c16_s, &d_c16_s, "p95_ms"),
            "delta_p99_ms": delta(&g_c16_s, &d_c16_s, "p99_ms"),
            "paired_round_delta_p50": summarize_round_deltas(&rd_c16),
        },
        "s1b_sse_ttfb_c1": {
            "direct": d_sse_s,
            "gateway": g_sse_s,
            "delta_p50_ms": delta(&g_sse_s, &d_sse_s, "median_ms"),
            "delta_p95_ms": delta(&g_sse_s, &d_sse_s, "p95_ms"),
            "paired_round_delta_p50": summarize_round_deltas(&rd_sse_c1),
        },
        "s1b_sse_ttfb_c16": {
            "direct": d_sse16_s,
            "gateway": g_sse16_s,
            "delta_p50_ms": delta(&g_sse16_s, &d_sse16_s, "median_ms"),
            "delta_p95_ms": delta(&g_sse16_s, &d_sse16_s, "p95_ms"),
            "paired_round_delta_p50": summarize_round_deltas(&rd_sse_c16),
        }
    });

    println!("{}", zenpie_x::json::to_string_pretty(&out).expect("json"));

    gw.shutdown();
    gw.wait().await;
    mock_task.abort();
    assert_eq!(err_total, 0, "proxy_bench observed {err_total} errors");
}
