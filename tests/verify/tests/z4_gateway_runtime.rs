#![forbid(unsafe_code)]

use std::net::SocketAddr;

use axum::Router;
use axum::body::Body;
use axum::http::header::CONTENT_TYPE;
use axum::http::{HeaderValue, StatusCode};
use axum::response::IntoResponse;
use axum::routing::{get, post};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use zenpie_api::{
    ADMIN_HEADER, WS_ENVELOPE_RAW, WsClientFrame, WsServerFrame, decode_ws_server_frame,
    encode_ws_client_frame, federation_headers,
};
use zenpie_gateway::gateway::{GatewayOptions, start};
use zenpie_verify::TempDir;
use zenpie_x::dirs::Dirs;

#[tokio::test]
async fn gateway_enforces_dual_plane_auth_and_serves_ws_mux_rpc() {
    let tmp = TempDir::new("gateway-rt");
    let dirs = Dirs::under(tmp.path());
    let admin_key = "zp-admin-verify-key-0123456789abcdef";

    let mut opts = GatewayOptions::local(dirs);
    opts.inference_addr = SocketAddr::from(([127, 0, 0, 1], 0));
    opts.admin_addr = SocketAddr::from(([127, 0, 0, 1], 0));
    opts.ipc = false;
    opts.allow_stdio_mcp = false;
    opts.bootstrap_admin_key = Some(admin_key.to_string());

    let gw = start(opts).await.expect("start real in-process gateway");
    let inf_base = format!("http://{}", gw.inference_addr);
    let adm_base = format!("http://{}", gw.admin_addr);
    let tls = zenpie_x::tls::client_config_with_options(true, false, &[], false)
        .expect("build rustls-graviola tls config");
    let client = reqwest::Client::builder()
        .use_preconfigured_tls(tls)
        .build()
        .expect("build reqwest client");

    let h_inf = client
        .get(format!("{inf_base}/healthz"))
        .send()
        .await
        .expect("inference healthz");
    assert_eq!(h_inf.status().as_u16(), 200);

    let h_adm = client
        .get(format!("{adm_base}/healthz"))
        .send()
        .await
        .expect("admin healthz");
    assert_eq!(h_adm.status().as_u16(), 200);

    let unauth_inf = client
        .post(format!("{inf_base}/v1/chat/completions"))
        .header("content-type", "application/json")
        .body(r#"{"model":"gpt-5","messages":[{"role":"user","content":"hi"}]}"#)
        .send()
        .await
        .expect("unauth inference");
    assert_eq!(
        unauth_inf.status().as_u16(),
        401,
        "unauthenticated inference must fail closed with 401"
    );

    let wrong_inf = client
        .post(format!("{inf_base}/v1/chat/completions"))
        .header("authorization", "Bearer wrong-api-key")
        .header("content-type", "application/json")
        .body(r#"{"model":"gpt-5","messages":[{"role":"user","content":"hi"}]}"#)
        .send()
        .await
        .expect("wrong key inference");
    assert_eq!(wrong_inf.status().as_u16(), 401);

    // Pure WebSocket admin plane (PR #280): HTTP admin RPC endpoints are not exposed;
    // unauthenticated and wrong-key WS upgrades must fail closed with 401.
    let unauth_ws_http = client
        .get(format!("{adm_base}/api/v1/ws"))
        .send()
        .await
        .expect("unauth admin ws");
    assert_eq!(
        unauth_ws_http.status().as_u16(),
        401,
        "unauthenticated admin WS endpoint must fail closed with 401"
    );

    let wrong_ws_http = client
        .get(format!("{adm_base}/api/v1/ws"))
        .header(ADMIN_HEADER, "wrong-admin-key")
        .send()
        .await
        .expect("wrong admin ws");
    assert_eq!(wrong_ws_http.status().as_u16(), 401);

    let ws_url = format!("ws://{}/api/v1/ws", gw.admin_addr);
    assert!(
        connect_async(&ws_url).await.is_err(),
        "unauthenticated WS upgrade must be rejected"
    );

    let mut req = ws_url.into_client_request().expect("build ws request");
    req.headers_mut()
        .insert(ADMIN_HEADER, admin_key.parse().expect("valid header value"));
    let (mut ws, resp) = connect_async(req).await.expect("authenticated WS upgrade");
    assert_eq!(resp.status().as_u16(), 101);

    let rpc = WsClientFrame::Request {
        id: 42,
        method: "GET".to_string(),
        path: "/api/v1/status".to_string(),
        body: Vec::new(),
    };
    let mut wire = Vec::new();
    wire.push(WS_ENVELOPE_RAW);
    wire.extend_from_slice(&encode_ws_client_frame(&rpc));
    ws.send(Message::Binary(wire.into()))
        .await
        .expect("send ws rpc");

    let mut got_status_rpc = false;
    for _ in 0..8 {
        let Some(Ok(Message::Binary(frame_bytes))) = ws.next().await else {
            break;
        };
        let (&flag, payload) = frame_bytes.split_first().expect("non-empty ws frame");
        let raw = if flag == WS_ENVELOPE_RAW {
            payload.to_vec()
        } else {
            use std::io::Read as _;
            let mut dec = flate2::read::GzDecoder::new(payload);
            let mut buf = Vec::new();
            dec.read_to_end(&mut buf).expect("gunzip ws frame");
            buf
        };
        if let Ok(WsServerFrame::Response { id, status, body }) = decode_ws_server_frame(&raw)
            && id == 42
        {
            assert_eq!(status, 200);
            let parsed: serde_json::Value = serde_json::from_slice(&body).expect("ws status json");
            assert!(parsed.is_object());
            got_status_rpc = true;
            break;
        }
    }
    assert!(
        got_status_rpc,
        "must receive RPC response id=42 over /api/v1/ws"
    );

    let _ = ws.close(None).await;
    gw.shutdown();
    gw.wait().await;
}

async fn start_mock_peer_upstream() -> (SocketAddr, tokio::task::JoinHandle<()>) {
    async fn handle_chat(body: axum::body::Bytes) -> impl IntoResponse {
        let req: Value = serde_json::from_slice(&body).unwrap_or_default();
        let model = req["model"].as_str().unwrap_or("unknown").to_string();
        let is_stream = req["stream"].as_bool().unwrap_or(false);
        if is_stream {
            let chunks = vec![
                Ok::<_, std::convert::Infallible>(format!(
                    "data: {}\n\n",
                    json!({"id":"chatcmpl-sse","model":model,"choices":[{"delta":{"content":"hello "}}]})
                )),
                Ok(format!(
                    "data: {}\n\n",
                    json!({"id":"chatcmpl-sse","model":model,"choices":[{"delta":{"content":"zenpie"}}]})
                )),
                Ok("data: [DONE]\n\n".to_string()),
            ];
            let stream = futures_util::stream::iter(chunks);
            let mut resp = Body::from_stream(stream).into_response();
            resp.headers_mut().insert(
                CONTENT_TYPE,
                HeaderValue::from_static("text/event-stream; charset=utf-8"),
            );
            resp
        } else {
            let reply = json!({
                "id": "chatcmpl-sync",
                "object": "chat.completion",
                "model": model,
                "choices": [{"index": 0, "message": {"role": "assistant", "content": "ok-from-peer"}, "finish_reason": "stop"}],
                "usage": {"prompt_tokens": 5, "completion_tokens": 3, "total_tokens": 8}
            });
            (
                StatusCode::OK,
                [(CONTENT_TYPE, HeaderValue::from_static("application/json"))],
                serde_json::to_vec(&reply).expect("encode mock reply"),
            )
                .into_response()
        }
    }

    async fn handle_models() -> impl IntoResponse {
        (
            StatusCode::OK,
            [(CONTENT_TYPE, HeaderValue::from_static("application/json"))],
            br#"{"object":"list","data":[{"id":"demo-chat","object":"model"}]}"#.to_vec(),
        )
    }

    async fn handle_catalog() -> impl IntoResponse {
        let cat = zenpie_api::FederationCatalog {
            protocol_version: 1,
            instance_id: "mock-peer-instance".to_string(),
            name: "Mock Peer".to_string(),
            revision: 1,
            models: vec![zenpie_api::FederationModel {
                id: "demo-chat".to_string(),
                protocols: vec!["openai".to_string()],
                health: "healthy".to_string(),
                ..Default::default()
            }],
            ..Default::default()
        };
        (
            StatusCode::OK,
            [(CONTENT_TYPE, HeaderValue::from_static("application/json"))],
            serde_json::to_vec(&cat).expect("encode catalog"),
        )
    }

    let app = Router::new()
        .route("/v1/chat/completions", post(handle_chat))
        .route("/v1/models", get(handle_models))
        .route(zenpie_api::paths::FEDERATION_CATALOG, get(handle_catalog))
        .route("/healthz", get(|| async { "ok" }));
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind mock peer");
    let addr = listener.local_addr().expect("mock peer addr");
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (addr, handle)
}

#[tokio::test]
async fn gateway_forwards_peer_http_and_sse_and_blocks_federation_loops() {
    let (mock_addr, mock_task) = start_mock_peer_upstream().await;

    let tmp = TempDir::new("gateway-fwd");
    let dirs = Dirs::under(tmp.path());
    let admin_key = "zp-admin-fwd-key-0123456789abcdef";

    let mut opts = GatewayOptions::local(dirs);
    opts.inference_addr = SocketAddr::from(([127, 0, 0, 1], 0));
    opts.admin_addr = SocketAddr::from(([127, 0, 0, 1], 0));
    opts.ipc = false;
    opts.allow_stdio_mcp = false;
    opts.bootstrap_admin_key = Some(admin_key.to_string());

    let gw = start(opts).await.expect("start gateway");
    let inf_base = format!("http://{}", gw.inference_addr);
    let adm_base = format!("http://{}", gw.admin_addr);

    let tls = zenpie_x::tls::client_config_with_options(true, false, &[], false)
        .expect("rustls-graviola tls");
    let client = reqwest::Client::builder()
        .use_preconfigured_tls(tls)
        .build()
        .expect("reqwest client");

    // 1. Issue a real API key via authenticated WS admin client
    let admin =
        desktop_model::client::AdminClient::new(&adm_base, admin_key).expect("admin client");
    let key_resp = admin
        .add_api_key(&zenpie_api::NewKeyRequest {
            label: "verify-fwd".into(),
            ..Default::default()
        })
        .await
        .expect("create api key");
    let api_key = key_resp.secret;

    // 2. Register local mock upstream as a federation peer
    admin
        .add_peer(&zenpie_api::AddPeerRequest {
            id: "mock-peer".into(),
            name: "Mock Peer".into(),
            inference_url: format!("http://{mock_addr}"),
            api_key: "zpk_peer_secret_test".into(),
            allow_insecure_http: true,
            enabled: true,
            ..Default::default()
        })
        .await
        .expect("add peer");

    // 3. Non-streaming chat completion forwarded end-to-end through gateway
    let sync_resp = client
        .post(format!("{inf_base}/v1/chat/completions"))
        .header("authorization", format!("Bearer {api_key}"))
        .header("content-type", "application/json")
        .body(r#"{"model":"mock-peer/demo-chat","messages":[{"role":"user","content":"ping"}]}"#)
        .send()
        .await
        .expect("forwarded sync chat");
    assert_eq!(sync_resp.status().as_u16(), 200);
    let sync_json: Value =
        serde_json::from_slice(&sync_resp.bytes().await.expect("sync bytes")).expect("sync json");
    assert_eq!(sync_json["model"].as_str(), Some("demo-chat"));
    assert_eq!(
        sync_json["choices"][0]["message"]["content"].as_str(),
        Some("ok-from-peer")
    );

    // 4. Streaming SSE chat completion forwarded end-to-end through gateway
    let sse_resp = client
        .post(format!("{inf_base}/v1/chat/completions"))
        .header("authorization", format!("Bearer {api_key}"))
        .header("content-type", "application/json")
        .body(r#"{"model":"mock-peer/demo-chat","stream":true,"messages":[{"role":"user","content":"ping"}]}"#)
        .send()
        .await
        .expect("forwarded sse chat");
    assert_eq!(sse_resp.status().as_u16(), 200);
    let ct = sse_resp
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert!(
        ct.contains("text/event-stream"),
        "expected SSE content-type, got `{ct}`"
    );
    let sse_text = sse_resp.text().await.expect("read sse body");
    assert!(
        sse_text.contains("hello "),
        "missing first SSE chunk: {sse_text}"
    );
    assert!(
        sse_text.contains("zenpie"),
        "missing second SSE chunk: {sse_text}"
    );
    assert!(
        sse_text.contains("[DONE]"),
        "missing SSE [DONE] sentinel: {sse_text}"
    );

    // 5. Federation hop limit blocks multi-hop loops with 508 LOOP_DETECTED
    let loop_resp = client
        .post(format!("{inf_base}/v1/chat/completions"))
        .header("authorization", format!("Bearer {api_key}"))
        .header("content-type", "application/json")
        .header(federation_headers::HOPS_REMAINING, "0")
        .body(r#"{"model":"mock-peer/demo-chat","messages":[{"role":"user","content":"loop"}]}"#)
        .send()
        .await
        .expect("loop check");
    assert_eq!(
        loop_resp.status().as_u16(),
        508,
        "multi-hop peer forward must be rejected with 508 LOOP_DETECTED"
    );

    // 6. Non-MCP provider rate-limit report must not invalidate MCP tool catalog epoch
    let epoch_before = gw.shared.mcp_cache_epoch();
    gw.shared.report_key_outcome(
        "provider-openai",
        "default",
        "1",
        zenpie_host::wasm::KeyOutcome::RateLimited(None),
    );
    assert_eq!(
        gw.shared.mcp_cache_epoch(),
        epoch_before,
        "provider 429 must not churn mcp_cache_epoch"
    );

    gw.shutdown();
    gw.wait().await;
    mock_task.abort();
}

#[test]
fn t1_tls_prewarm_preserves_native_roots_and_eager_config_validation() {
    let mut bad_proxy = zenpie_core::net::NetConfig {
        proxy: Some("://not-a-valid-proxy".to_string()),
        ..Default::default()
    };
    assert!(
        zenpie_core::net::validate_net_config(&bad_proxy).is_err(),
        "lazy outbound client must still reject invalid proxy URLs synchronously at startup"
    );

    bad_proxy.proxy = None;
    bad_proxy.extra_roots_pem = vec![b"not a valid pem cert".to_vec()];
    assert!(
        zenpie_core::net::validate_net_config(&bad_proxy).is_err(),
        "lazy outbound client must still reject invalid custom root PEM synchronously at startup"
    );

    zenpie_x::tls::prewarm_client_config(true, true);
    assert!(
        zenpie_x::tls::shared_client_config(true, true).is_ok(),
        "prewarmed full TLS ClientConfig must initialize cleanly"
    );
    let webpki_len = zenpie_x::tls::webpki_root_store().len();
    let full_len = zenpie_x::tls::shared_root_store(true, true).len();
    assert!(
        full_len >= webpki_len && webpki_len > 0,
        "full root store ({full_len}) must retain at least all webpki roots ({webpki_len})"
    );
}
