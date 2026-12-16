//! Live-TCP client disconnect (Esc / abort) regression tests verifying that `InFlightRegistry`,
//! SSE `request.phase` broadcasts, observer `request.failed` events, and upstream connections
//! clean up promptly under real `axum::serve` HTTP/1.1 connections.

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use axum::Router;
use axum::body::Body as AxumBody;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::Response;
use axum::routing::{get, post};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::{Notify, broadcast, mpsc};
use zenpie_api::{
    AddPeerRequest, Event, FEDERATION_PROTOCOL_VERSION, FederationCatalog, FederationModel,
    NetworkZone, RequestPhase, paths,
};

use super::*;

struct DropFlag(Arc<AtomicBool>);

impl Drop for DropFlag {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

async fn setup_gateway_with_peer(
    peer_app: Router,
    model_id: &str,
) -> (
    tempfile::TempDir,
    RunningGateway,
    tokio::task::JoinHandle<()>,
    String,
) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind mock peer");
    let peer_addr = listener.local_addr().expect("peer addr");
    let peer_handle = tokio::spawn(async move {
        let _ = axum::serve(listener, peer_app).await;
    });

    let tmp = tempfile::tempdir().expect("tempdir");
    let mut opts = GatewayOptions::local(Dirs::under(tmp.path()));
    opts.inference_addr = SocketAddr::from(([127, 0, 0, 1], 0));
    opts.admin_addr = SocketAddr::from(([127, 0, 0, 1], 0));
    opts.http_policy = HttpPolicy::permissive_for_tests();
    opts.ipc = false;

    let gw = start(opts).await.expect("start gateway");
    let api_secret = "zpk_cancel_test_secret_123456".to_string();
    gw.shared
        .mutate_config("test.seed_api_key", |cfg| {
            cfg.api_keys.push(zenpie_core::config::ApiKeyRecord {
                id: "key_cancel".into(),
                label: "cancel-test".into(),
                sha256: zenpie_core::crypto::hash_secret(&api_secret),
                agent: Some("claude".into()),
                models: Vec::new(),
                allowed_zones: Vec::new(),
                allowed_envs: Vec::new(),
                profile: None,
                created_at: 1,
            });
            Ok(())
        })
        .expect("seed api key");

    gw.shared
        .add_peer(AddPeerRequest {
            id: "peer-slow".into(),
            name: "Slow Peer".into(),
            zone: Some(NetworkZone::Local),
            env: None,
            inference_url: format!("http://{peer_addr}"),
            admin_url: None,
            api_key: "zpk_peer_secret".into(),
            proxy: None,
            extra_roots: Vec::new(),
            allow_insecure_http: true,
            enabled: true,
        })
        .await
        .expect("add peer");

    // Ensure peer catalog reports our test model immediately.
    let _ = model_id;
    (tmp, gw, peer_handle, api_secret)
}

fn catalog_router(model_id: &'static str) -> Router {
    Router::new().route(
        paths::FEDERATION_CATALOG,
        get(move || async move {
            axum::Json(FederationCatalog {
                protocol_version: FEDERATION_PROTOCOL_VERSION,
                instance_id: "inst_peer_slow".into(),
                name: "slow-peer".into(),
                zone: NetworkZone::Local,
                env: None,
                revision: 1,
                capabilities: vec!["inference".into(), "catalog".into()],
                models: vec![FederationModel {
                    id: model_id.into(),
                    protocols: vec!["openai_chat".into()],
                    health: "healthy".into(),
                    upstream_summary: None,
                    ..Default::default()
                }],
                mcp_tools: Vec::new(),
                mcp_services: Vec::new(),
            })
        }),
    )
}

async fn send_raw_chat_request(
    addr: SocketAddr,
    api_secret: &str,
    model: &str,
    conn_header: &str,
) -> TcpStream {
    let mut stream = TcpStream::connect(addr).await.expect("connect gateway");
    let body = serde_json::to_vec(&json!({
        "model": model,
        "stream": true,
        "messages": [{"role": "user", "content": "hello"}],
    }))
    .expect("json body");
    let req = format!(
        "POST /v1/chat/completions HTTP/1.1\r\n\
         Host: 127.0.0.1\r\n\
         Authorization: Bearer {api_secret}\r\n\
         Content-Type: application/json\r\n\
         Content-Length: {}\r\n\
         Connection: {conn_header}\r\n\
         \r\n",
        body.len()
    );
    stream.write_all(req.as_bytes()).await.expect("write head");
    stream.write_all(&body).await.expect("write body");
    stream.flush().await.expect("flush req");
    stream
}

async fn wait_for_inflight_zero(shared: &Shared, label: &str) {
    tokio::time::timeout(Duration::from_secs(2), async {
        while shared.inflight.active_count() > 0 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or_else(|_| {
        panic!(
            "{label}: InFlightRegistry remained non-empty after client TCP drop: {:?}",
            shared.inflight.snapshot()
        )
    });
}

async fn wait_for_cancelled_sse(events_rx: &mut broadcast::Receiver<Event>, label: &str) -> Value {
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            match events_rx.recv().await {
                Ok(ev)
                    if ev.event == "request.phase"
                        && ev.data.get("phase").and_then(Value::as_str) == Some("cancelled") =>
                {
                    return ev.data;
                }
                Ok(_) => continue,
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(e) => panic!("{label}: events channel closed unexpectedly: {e}"),
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{label}: timed out waiting for SSE request.phase=cancelled"))
}

async fn wait_for_observer_499(obs_rx: &mut mpsc::UnboundedReceiver<Value>, label: &str) -> Value {
    tokio::time::timeout(Duration::from_secs(2), async {
        while let Some(ev) = obs_rx.recv().await {
            if ev.get("event-type").and_then(Value::as_str) == Some("request.failed") {
                return ev;
            }
        }
        panic!("{label}: observer channel closed before request.failed");
    })
    .await
    .unwrap_or_else(|_| panic!("{label}: timed out waiting for observer request.failed 499"))
}

#[tokio::test]
async fn live_tcp_esc_during_connecting_clears_inflight_and_emits_cancelled_499() {
    let entered = Arc::new(Notify::new());
    let upstream_dropped = Arc::new(AtomicBool::new(false));
    let entered_srv = Arc::clone(&entered);
    let dropped_srv = Arc::clone(&upstream_dropped);

    let peer_app = catalog_router("slow-connect").route(
        "/v1/chat/completions",
        post(move || {
            let entered = Arc::clone(&entered_srv);
            let dropped = Arc::clone(&dropped_srv);
            async move {
                let _guard = DropFlag(dropped);
                entered.notify_one();
                std::future::pending::<()>().await;
                StatusCode::OK
            }
        }),
    );

    let (_tmp, gw, peer_handle, api_secret) =
        setup_gateway_with_peer(peer_app, "slow-connect").await;
    let mut events_rx = gw.shared.events.subscribe();
    let mut obs_rx = gw
        .shared
        .pipeline
        .install_test_observer_sink(&["request.failed", "request.completed"]);

    for conn_header in ["keep-alive", "close"] {
        upstream_dropped.store(false, Ordering::SeqCst);
        let stream = send_raw_chat_request(
            gw.inference_addr,
            &api_secret,
            "peer-slow/slow-connect",
            conn_header,
        )
        .await;

        tokio::time::timeout(Duration::from_secs(3), entered.notified())
            .await
            .expect("upstream entered");
        let snap = gw.shared.inflight.snapshot();
        assert_eq!(snap.len(), 1, "expected 1 active flight ({conn_header})");
        assert_eq!(snap[0].phase, RequestPhase::Routing);

        // Simulate pressing Esc in an AI agent: client aborts and closes the TCP socket.
        drop(stream);

        let label = format!("pre-headers ({conn_header})");
        wait_for_inflight_zero(&gw.shared, &label).await;

        let sse = wait_for_cancelled_sse(&mut events_rx, &label).await;
        assert_eq!(sse["status"], 499, "{label}: {sse}");
        assert_eq!(sse["phase"], "cancelled", "{label}: {sse}");

        let obs = wait_for_observer_499(&mut obs_rx, &label).await;
        assert_eq!(obs["payload"]["status"], 499, "{label}: {obs}");
        assert_eq!(
            obs["payload"]["error_code"], "client_canceled",
            "{label}: {obs}"
        );

        tokio::time::timeout(Duration::from_secs(2), async {
            while !upstream_dropped.load(Ordering::SeqCst) {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("{label}: upstream request was not cancelled after TCP drop"));
    }

    peer_handle.abort();
    gw.shutdown();
    gw.wait().await;
}

#[tokio::test]
async fn live_tcp_esc_mid_stream_and_keepalive_headers_clear_inflight_499() {
    let first_chunk_mode = Arc::new(AtomicBool::new(true));
    let upstream_dropped = Arc::new(AtomicBool::new(false));
    let mode_srv = Arc::clone(&first_chunk_mode);
    let dropped_srv = Arc::clone(&upstream_dropped);

    let peer_app = catalog_router("slow-stream").route(
        "/v1/chat/completions",
        post(move || {
            let emit_reasoning = mode_srv.load(Ordering::SeqCst);
            let dropped = Arc::clone(&dropped_srv);
            async move {
                let first: &'static str = if emit_reasoning {
                    "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"step 1\"}}]}\n\n"
                } else {
                    ": keepalive\n\n"
                };
                let body = AxumBody::from_stream(futures_util::stream::unfold(
                    (Some(first), DropFlag(dropped)),
                    |(next, flag)| async move {
                        if let Some(chunk) = next {
                            Some((Ok::<_, std::io::Error>(chunk), (None, flag)))
                        } else {
                            std::future::pending::<()>().await;
                            let _ = flag;
                            None
                        }
                    },
                ));
                let mut resp = Response::new(body);
                resp.headers_mut().insert(
                    header::CONTENT_TYPE,
                    HeaderValue::from_static("text/event-stream"),
                );
                resp
            }
        }),
    );

    let (_tmp, gw, peer_handle, api_secret) =
        setup_gateway_with_peer(peer_app, "slow-stream").await;
    let mut events_rx = gw.shared.events.subscribe();
    let mut obs_rx = gw
        .shared
        .pipeline
        .install_test_observer_sink(&["request.failed", "request.completed"]);

    let cases = [
        (true, "keep-alive", "step 1", RequestPhase::Thinking),
        (true, "close", "step 1", RequestPhase::Thinking),
        (false, "keep-alive", ": keepalive", RequestPhase::Routing),
        (false, "close", ": keepalive", RequestPhase::Routing),
    ];

    for (emit_reasoning, conn_header, needle, expected_phase) in cases {
        first_chunk_mode.store(emit_reasoning, Ordering::SeqCst);
        upstream_dropped.store(false, Ordering::SeqCst);

        let mut stream = send_raw_chat_request(
            gw.inference_addr,
            &api_secret,
            "peer-slow/slow-stream",
            conn_header,
        )
        .await;

        let mut acc = Vec::new();
        let mut buf = [0u8; 1024];
        tokio::time::timeout(Duration::from_secs(3), async {
            while !String::from_utf8_lossy(&acc).contains(needle) {
                let n = stream.read(&mut buf).await.expect("read sse chunk");
                assert!(n > 0, "unexpected EOF before receiving {needle}");
                acc.extend_from_slice(&buf[..n]);
            }
        })
        .await
        .unwrap_or_else(|_| panic!("timed out waiting for {needle} ({conn_header})"));

        // Confirm phase matches expectation while stream is paused on upstream.
        tokio::time::timeout(Duration::from_secs(1), async {
            loop {
                let snap = gw.shared.inflight.snapshot();
                if snap.len() == 1 && snap[0].phase == expected_phase {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(15)).await;
            }
        })
        .await
        .unwrap_or_else(|_| {
            panic!(
                "expected inflight phase {:?}, got {:?}",
                expected_phase,
                gw.shared.inflight.snapshot()
            )
        });

        // Simulate pressing Esc mid-stream (or while waiting after keepalive headers).
        drop(stream);

        let label = format!("stream(reasoning={emit_reasoning}, {conn_header})");
        wait_for_inflight_zero(&gw.shared, &label).await;

        let sse = wait_for_cancelled_sse(&mut events_rx, &label).await;
        assert_eq!(sse["status"], 499, "{label}: {sse}");
        assert_eq!(sse["phase"], "cancelled", "{label}: {sse}");

        let obs = wait_for_observer_499(&mut obs_rx, &label).await;
        assert_eq!(obs["payload"]["status"], 499, "{label}: {obs}");
        assert_eq!(
            obs["payload"]["error_code"], "client_canceled",
            "{label}: {obs}"
        );

        tokio::time::timeout(Duration::from_secs(2), async {
            while !upstream_dropped.load(Ordering::SeqCst) {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("{label}: upstream stream was not cancelled after TCP drop"));
    }

    peer_handle.abort();
    gw.shutdown();
    gw.wait().await;
}

async fn wait_for_terminal_phase_sse(
    events_rx: &mut broadcast::Receiver<Event>,
    label: &str,
) -> Value {
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            match events_rx.recv().await {
                Ok(ev)
                    if ev.event == "request.phase"
                        && matches!(
                            ev.data.get("phase").and_then(Value::as_str),
                            Some("completed" | "cancelled" | "failed")
                        ) =>
                {
                    return ev.data;
                }
                Ok(_) => continue,
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(e) => panic!("{label}: events channel closed unexpectedly: {e}"),
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{label}: timed out waiting for terminal SSE request.phase"))
}

async fn wait_for_observer_terminal(
    obs_rx: &mut mpsc::UnboundedReceiver<Value>,
    label: &str,
) -> Value {
    tokio::time::timeout(Duration::from_secs(2), async {
        while let Some(ev) = obs_rx.recv().await {
            if matches!(
                ev.get("event-type").and_then(Value::as_str),
                Some("request.completed" | "request.failed")
            ) {
                return ev;
            }
        }
        panic!("{label}: observer channel closed before terminal event");
    })
    .await
    .unwrap_or_else(|_| panic!("{label}: timed out waiting for observer terminal event"))
}

#[tokio::test]
async fn live_tcp_client_close_after_model_finish_completes_200_instead_of_499() {
    let send_done_mode = Arc::new(AtomicBool::new(true));
    let upstream_dropped = Arc::new(AtomicBool::new(false));
    let mode_srv = Arc::clone(&send_done_mode);
    let dropped_srv = Arc::clone(&upstream_dropped);

    // Upstream sends the complete SSE answer (with finish_reason + usage + optional [DONE])
    // and then stalls before sending HTTP chunked EOF, simulating remote server / proxy tail lag
    // while SDK clients (openai-node / pi / Claude Code) immediately close the TCP socket on [DONE]
    // or finish_reason.
    let peer_app = catalog_router("finish-then-lag-eof").route(
        "/v1/chat/completions",
        post(move || {
            let include_done = mode_srv.load(Ordering::SeqCst);
            let dropped = Arc::clone(&dropped_srv);
            async move {
                let mut chunks: Vec<&'static str> = vec![
                    "data: {\"model\":\"gpt-5\",\"choices\":[{\"delta\":{\"content\":\"All set!\"}}]}\n\n",
                    if include_done {
                        "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":1200,\"completion_tokens\":88}}\n\n"
                    } else {
                        "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"tool_calls\"}],\"usage\":{\"prompt_tokens\":1200,\"completion_tokens\":52}}\n\n"
                    },
                ];
                if include_done {
                    chunks.push("data: [DONE]\n\n");
                }
                let body = AxumBody::from_stream(futures_util::stream::unfold(
                    (chunks.into_iter(), DropFlag(dropped)),
                    |(mut iter, flag)| async move {
                        if let Some(chunk) = iter.next() {
                            Some((Ok::<_, std::io::Error>(chunk), (iter, flag)))
                        } else {
                            std::future::pending::<()>().await;
                            let _ = flag;
                            None
                        }
                    },
                ));
                let mut resp = Response::new(body);
                resp.headers_mut().insert(
                    header::CONTENT_TYPE,
                    HeaderValue::from_static("text/event-stream"),
                );
                resp
            }
        }),
    );

    let (_tmp, gw, peer_handle, api_secret) =
        setup_gateway_with_peer(peer_app, "finish-then-lag-eof").await;
    let mut events_rx = gw.shared.events.subscribe();
    let mut obs_rx = gw
        .shared
        .pipeline
        .install_test_observer_sink(&["request.failed", "request.completed"]);

    let cases = [
        (true, "keep-alive", "[DONE]", "stop", 88u64),
        (true, "close", "[DONE]", "stop", 88u64),
        (false, "keep-alive", "\"tool_calls\"", "tool_calls", 52u64),
    ];

    for (include_done, conn_header, needle, expected_stop, expected_out_tokens) in cases {
        send_done_mode.store(include_done, Ordering::SeqCst);
        upstream_dropped.store(false, Ordering::SeqCst);

        let mut stream = send_raw_chat_request(
            gw.inference_addr,
            &api_secret,
            "peer-slow/finish-then-lag-eof",
            conn_header,
        )
        .await;

        let mut acc = Vec::new();
        let mut buf = [0u8; 1024];
        tokio::time::timeout(Duration::from_secs(3), async {
            while !String::from_utf8_lossy(&acc).contains(needle) {
                let n = stream.read(&mut buf).await.expect("read sse chunk");
                assert!(n > 0, "unexpected EOF before receiving {needle}");
                acc.extend_from_slice(&buf[..n]);
            }
        })
        .await
        .unwrap_or_else(|_| panic!("timed out waiting for {needle} ({conn_header})"));

        // Client SDK immediately closes TCP socket right after reading terminal SSE frame.
        drop(stream);

        let label = format!("completed-then-close(done={include_done}, {conn_header})");
        wait_for_inflight_zero(&gw.shared, &label).await;

        let sse = wait_for_terminal_phase_sse(&mut events_rx, &label).await;
        assert_eq!(sse["phase"], "completed", "{label}: {sse}");
        assert_eq!(sse["status"], 200, "{label}: {sse}");

        let obs = wait_for_observer_terminal(&mut obs_rx, &label).await;
        assert_eq!(obs["event-type"], "request.completed", "{label}: {obs}");
        assert_eq!(obs["payload"]["status"], 200, "{label}: {obs}");
        assert_eq!(
            obs["payload"]["stop_reason"], expected_stop,
            "{label}: {obs}"
        );
        assert_eq!(
            obs["payload"]["usage"]["output_tokens"], expected_out_tokens,
            "{label}: {obs}"
        );
        assert!(obs["payload"]["error_summary"].is_null(), "{label}: {obs}");

        tokio::time::timeout(Duration::from_secs(2), async {
            while !upstream_dropped.load(Ordering::SeqCst) {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("{label}: upstream connection leaked after client close"));
    }

    peer_handle.abort();
    gw.shutdown();
    gw.wait().await;
}
