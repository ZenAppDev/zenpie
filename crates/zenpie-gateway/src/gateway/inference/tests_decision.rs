//! 两步按需选路防重入、跨协议对等节点转发与透传协议路由隔离测试。

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::json;
use zenpie_api::{
    FEDERATION_PROTOCOL_VERSION, FederationCatalog, FederationModel, NetworkZone,
    federation_headers, paths,
};
use zenpie_host::Slot;
use zenpie_host::bus::CallContext;

use super::InboundProtocol;
use super::auth::{Caller, check_federation_headers_for};
use super::dispatch::{ProxyDispatchArgs, proxy_dispatch};
use super::route_resolve::{RouteQuery, resolve_route_candidates};
use super::telemetry::{MAX_JSON_TELEMETRY_BYTES, StreamTelemetryTracker, TelemetryMode};
use crate::gateway::Shared;
use crate::gateway::pipeline::b64;
use crate::gateway::routing::{extract_route_features, passthrough_route_features};
use crate::gateway::trace::TraceBuilder;

use zenpie_core::config::GatewayConfig;
use zenpie_core::crypto::MasterKey;
use zenpie_host::HostPolicy;
use zenpie_host::bus::{BoxFuture, BusError, SlotHandler};
use zenpie_host::probe::CrashGuard;
use zenpie_host::wasm::HttpPolicy;
use zenpie_x::dirs::Dirs;

pub(super) fn make_shared() -> (tempfile::TempDir, Arc<Shared>) {
    let tmp = tempfile::tempdir().expect("tempdir");
    let dirs = Dirs::under(tmp.path());
    dirs.ensure().expect("ensure dirs");
    let key = MasterKey::from_bytes([0x55; 32]);
    let guard = Arc::new(CrashGuard::open(dirs.state.clone()).expect("guard"));
    let shared = Shared::new(crate::gateway::SharedInit {
        dirs,
        instance_id: "inst_test".into(),
        key,
        config: GatewayConfig::default(),
        host_policy: HostPolicy::default(),
        http_policy: HttpPolicy::default(),
        allow_stdio_mcp: true,
        guard,
        safe_mode: false,
    })
    .expect("shared");
    (tmp, shared)
}

struct LoopingRouter(Arc<AtomicUsize>);

impl SlotHandler for LoopingRouter {
    fn invoke<'a>(
        &'a self,
        _ctx: &'a CallContext,
        _method: &'a str,
        _payload: &'a [u8],
    ) -> BoxFuture<'a, Result<Vec<u8>, BusError>> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Box::pin(async move {
            Ok(serde_json::to_vec(&json!({"need_prompt_digest": true})).unwrap_or_default())
        })
    }
}

struct LegacyArrayRouter;

impl SlotHandler for LegacyArrayRouter {
    fn invoke<'a>(
        &'a self,
        _ctx: &'a CallContext,
        _method: &'a str,
        _payload: &'a [u8],
    ) -> BoxFuture<'a, Result<Vec<u8>, BusError>> {
        Box::pin(async move { Ok(serde_json::to_vec(&json!([])).unwrap_or_default()) })
    }
}

struct MockBridgeProtocol;

impl SlotHandler for MockBridgeProtocol {
    fn invoke<'a>(
        &'a self,
        _ctx: &'a CallContext,
        method: &'a str,
        payload: &'a [u8],
    ) -> BoxFuture<'a, Result<Vec<u8>, BusError>> {
        let v: serde_json::Value =
            serde_json::from_slice(payload).unwrap_or(serde_json::Value::Null);
        let out = match method {
            "capabilities" => json!({
                "schema_version": 1,
                "protocols": ["openai_chat", "anthropic", "gemini"],
                "pairs": [
                    {"from": "openai_chat", "to": "anthropic", "streaming": true},
                    {"from": "anthropic", "to": "openai_chat", "streaming": true},
                    {"from": "openai_chat", "to": "gemini", "streaming": true},
                    {"from": "gemini", "to": "openai_chat", "streaming": true},
                    {"from": "gemini", "to": "anthropic", "streaming": true},
                    {"from": "anthropic", "to": "gemini", "streaming": true}
                ],
                "supports_strict": true
            }),
            "translate-request" => {
                let to = v
                    .pointer("/ctx/to_protocol")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default();
                let op = v
                    .pointer("/ctx/op")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("translate");
                if op != "translate" && !op.is_empty() {
                    json!({"err": {"code": "unsupported", "message": "unsupported op"}})
                } else {
                    let inbound_headers = v
                        .pointer("/req/headers")
                        .and_then(serde_json::Value::as_array)
                        .cloned()
                        .unwrap_or_default();
                    let mut headers: Vec<serde_json::Value> = inbound_headers
                        .into_iter()
                        .filter(|h| {
                            let name = h
                                .get("name")
                                .and_then(serde_json::Value::as_str)
                                .unwrap_or_default();
                            !name.eq_ignore_ascii_case("anthropic-version")
                                && !name.eq_ignore_ascii_case("anthropic-beta")
                                && !name.eq_ignore_ascii_case("content-type")
                        })
                        .collect();
                    headers
                        .push(json!({"name": "content-type", "value": b64(b"application/json")}));
                    let (url, body_json) = if to == "anthropic" {
                        headers.push(
                            json!({"name": "anthropic-version", "value": b64(b"2023-06-01")}),
                        );
                        (
                            "/v1/messages",
                            json!({"model": v.pointer("/ctx/upstream_model"), "max_tokens": 1024, "messages": [{"role": "user", "content": "ping"}]}),
                        )
                    } else {
                        (
                            "/v1/chat/completions",
                            json!({"model": v.pointer("/ctx/upstream_model"), "messages": [{"role": "user", "content": "ping"}]}),
                        )
                    };
                    let body_bytes = serde_json::to_vec(&body_json).unwrap_or_default();
                    json!({
                        "ok": {
                            "req": {
                                "method": "POST",
                                "url": url,
                                "headers": headers,
                                "body": b64(&body_bytes),
                                "timeout-ms": 600_000
                            },
                            "meta": {"ok": true},
                            "warnings": []
                        }
                    })
                }
            }
            "translate-response" => {
                let status = v
                    .pointer("/resp/status")
                    .and_then(serde_json::Value::as_u64)
                    .unwrap_or(200);
                let raw = v
                    .pointer("/resp/body")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default();
                json!({
                    "ok": {
                        "resp": {
                            "status": status,
                            "headers": [{"name": "content-type", "value": b64(b"application/json")}],
                            "body": raw
                        },
                        "warnings": []
                    }
                })
            }
            _ => json!({"err": {"code": "unsupported", "message": "unsupported"}}),
        };
        let bytes = serde_json::to_vec(&out).unwrap_or_default();
        Box::pin(async move { Ok(bytes) })
    }
}

#[tokio::test]
async fn two_step_router_reentry_stops_at_max_two_calls() {
    let (_tmp, shared) = make_shared();
    let calls = Arc::new(AtomicUsize::new(0));
    shared
        .bus
        .activate(
            Slot::Router,
            "loop-router",
            Arc::new(LoopingRouter(Arc::clone(&calls))),
        )
        .expect("activate");
    let req = json!({"model": "smart", "messages": [{"role": "user", "content": "hello"}]});
    let headers = HeaderMap::new();
    let features = extract_route_features(None, &req, &headers, "k1", "smart");
    let oai = InboundProtocol::openai_chat();
    let empty_body = axum::body::Bytes::new();
    let (cands, decision) = resolve_route_candidates(
        &shared,
        RouteQuery {
            request: &req,
            body: &empty_body,
            url: "/v1/chat/completions",
            protocol: &oai,
            translatable_protocols: &[],
            model: "smart",
            agent: None,
            stream: false,
            exact_only: false,
            default_only: false,
            now_ms: 1000,
            features: &features,
        },
    )
    .await;
    assert_eq!(
        calls.load(Ordering::SeqCst),
        2,
        "最多重入一次，总调用数严格为 2"
    );
    assert!(cands.is_empty());
    assert!(decision.is_none());
}

#[tokio::test]
async fn router_status_degrades_gracefully_for_missing_and_legacy_router() {
    let (_tmp, shared) = make_shared();

    // 1. 无路由插件时返回默认空 RouterStatus
    let Json(status) = super::super::admin::router_status(State(Arc::clone(&shared))).await;
    assert_eq!(status, zenpie_api::RouterStatus::default());

    // 2. 旧版路由插件对 op=status 返回数组时优雅降级并保留 plugin_id
    shared
        .bus
        .activate(Slot::Router, "legacy-router", Arc::new(LegacyArrayRouter))
        .expect("activate");
    let Json(status) = super::super::admin::router_status(State(Arc::clone(&shared))).await;
    assert_eq!(status.plugin_id.as_deref(), Some("legacy-router"));
    assert!(status.groups.is_empty());
    assert_eq!(status.affinity.entries, 0);
}

#[tokio::test]
async fn federation_peer_cross_protocol_dispatch_forwards_translated_headers() {
    let (_tmp, shared) = make_shared();
    shared
        .bus
        .activate(
            Slot::Protocol,
            "protocol-bridge",
            Arc::new(MockBridgeProtocol),
        )
        .expect("activate mock protocol bridge");
    let captured_anthropic: Arc<std::sync::Mutex<Option<HeaderMap>>> =
        Arc::new(std::sync::Mutex::new(None));
    let captured_anthropic_route = Arc::clone(&captured_anthropic);
    let captured_openai: Arc<std::sync::Mutex<Option<HeaderMap>>> =
        Arc::new(std::sync::Mutex::new(None));
    let captured_openai_route = Arc::clone(&captured_openai);

    let peer_app = Router::new()
        .route(
            paths::FEDERATION_CATALOG,
            get(|| async {
                Json(FederationCatalog {
                    protocol_version: FEDERATION_PROTOCOL_VERSION,
                    instance_id: "inst_remote_peer".into(),
                    name: "remote-peer".into(),
                    zone: NetworkZone::Local,
                    env: None,
                    revision: 1,
                    capabilities: vec!["inference".into(), "catalog".into()],
                    models: vec![
                        FederationModel {
                            id: "claude-sonnet-4-6".into(),
                            protocols: vec!["anthropic".into()],
                            health: "healthy".into(),
                            upstream_summary: None,
                            ..Default::default()
                        },
                        FederationModel {
                            id: "gpt-5.2".into(),
                            protocols: vec!["openai_chat".into()],
                            health: "healthy".into(),
                            upstream_summary: None,
                            ..Default::default()
                        },
                    ],
                    mcp_tools: Vec::new(),
                    mcp_services: Vec::new(),
                })
            }),
        )
        .route(
            "/v1/messages",
            post(move |hdrs: HeaderMap| {
                let captured_anthropic_route = Arc::clone(&captured_anthropic_route);
                async move {
                    *captured_anthropic_route.lock().expect("lock") = Some(hdrs);
                    Json(json!({
                        "id": "msg_peer_1",
                        "type": "message",
                        "role": "assistant",
                        "model": "claude-sonnet-4-6",
                        "content": [{"type": "text", "text": "hello from peer"}],
                        "stop_reason": "end_turn",
                        "usage": {"input_tokens": 8, "output_tokens": 4}
                    }))
                }
            }),
        )
        .route(
            "/v1/chat/completions",
            post(move |hdrs: HeaderMap| {
                let captured_openai_route = Arc::clone(&captured_openai_route);
                async move {
                    *captured_openai_route.lock().expect("lock") = Some(hdrs);
                    Json(json!({
                        "id": "chatcmpl_peer_1",
                        "object": "chat.completion",
                        "model": "gpt-5.2",
                        "choices": [{
                            "index": 0,
                            "message": {"role": "assistant", "content": "hello from openai peer"},
                            "finish_reason": "stop"
                        }],
                        "usage": {"prompt_tokens": 8, "completion_tokens": 4, "total_tokens": 12}
                    }))
                }
            }),
        );

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind mock peer");
    let addr = listener.local_addr().expect("local_addr");
    let server_handle = tokio::spawn(async move {
        let _ = axum::serve(listener, peer_app).await;
    });

    shared
        .add_peer(zenpie_api::AddPeerRequest {
            id: "peer1".into(),
            name: "Peer 1".into(),
            zone: Some(NetworkZone::Local),
            env: None,
            inference_url: format!("http://{addr}"),
            admin_url: None,
            api_key: "zpk_peer_secret".into(),
            proxy: None,
            extra_roots: Vec::new(),
            allow_insecure_http: true,
            enabled: true,
        })
        .await
        .expect("add_peer");

    let caller = Caller {
        key_id: "k_local".into(),
        agent: Some("codex".into()),
        models: Vec::new(),
        allowed_zones: Vec::new(),
        allowed_envs: Vec::new(),
        profile: None,
    };

    // 1) `openai_chat` -> Peer `anthropic`: forwards `anthropic-version` synthesized by `translate-request`
    let mut oai_inbound = HeaderMap::new();
    oai_inbound.insert("user-agent", HeaderValue::from_static("codex-cli/1.0"));
    oai_inbound.insert(
        "authorization",
        HeaderValue::from_static("Bearer zpk_inbound_client"),
    );
    let oai_proto = InboundProtocol::openai_chat();
    let fed =
        check_federation_headers_for(&shared, &HeaderMap::new(), &oai_proto).expect("fed ctx");
    let req_bytes = Bytes::from(
        serde_json::to_vec(&json!({
            "model": "peer1/claude-sonnet-4-6",
            "messages": [{"role": "user", "content": "ping"}]
        }))
        .expect("json"),
    );
    let mut tb = TraceBuilder::new_at(shared.instance_id(), "inference", 1_000);
    let (resp, dmeta) = proxy_dispatch(
        Arc::clone(&shared),
        ProxyDispatchArgs {
            caller: &caller,
            fed: &fed,
            effective_agent: Some("codex"),
            headers: &oai_inbound,
            body: &req_bytes,
            protocol: &oai_proto,
            path: "/v1/chat/completions",
            path_target: None,
            mw_rewrote_request: false,
            orig_model: Some("peer1/claude-sonnet-4-6"),
            pre_parsed_request: None,
            tb: &mut tb,
        },
    )
    .await;
    assert_eq!(resp.status, StatusCode::OK);
    assert!(dmeta.translated);
    assert_eq!(dmeta.upstream_protocol.as_deref(), Some("anthropic"));

    let peer_ant_hdrs = captured_anthropic
        .lock()
        .expect("lock")
        .clone()
        .expect("peer received anthropic request");
    assert_eq!(
        peer_ant_hdrs
            .get("anthropic-version")
            .and_then(|v| v.to_str().ok()),
        Some("2023-06-01"),
        "must forward anthropic-version produced by translate-request"
    );
    assert_eq!(
        peer_ant_hdrs
            .get("user-agent")
            .and_then(|v| v.to_str().ok()),
        Some("codex-cli/1.0")
    );
    assert_eq!(
        peer_ant_hdrs
            .get("authorization")
            .and_then(|v| v.to_str().ok()),
        Some("Bearer zpk_peer_secret")
    );
    assert_eq!(
        peer_ant_hdrs
            .get(federation_headers::HOPS_REMAINING)
            .and_then(|v| v.to_str().ok()),
        Some("0")
    );

    // 2) `anthropic` -> Peer `openai_chat`: strips inbound `anthropic-version` & `anthropic-beta`
    let mut ant_inbound = HeaderMap::new();
    ant_inbound.insert("user-agent", HeaderValue::from_static("claude-cli/2.1.0"));
    ant_inbound.insert("anthropic-version", HeaderValue::from_static("2023-06-01"));
    ant_inbound.insert(
        "anthropic-beta",
        HeaderValue::from_static("interleaved-thinking-2025-05-14"),
    );
    let ant_proto = InboundProtocol::from_id("anthropic");
    let fed2 =
        check_federation_headers_for(&shared, &HeaderMap::new(), &ant_proto).expect("fed ctx 2");
    let ant_bytes = Bytes::from(
        serde_json::to_vec(&json!({
            "model": "peer1/gpt-5.2",
            "max_tokens": 1024,
            "messages": [{"role": "user", "content": "ping"}]
        }))
        .expect("json"),
    );
    let mut tb2 = TraceBuilder::new_at(shared.instance_id(), "inference", 2_000);
    let (resp2, dmeta2) = proxy_dispatch(
        Arc::clone(&shared),
        ProxyDispatchArgs {
            caller: &caller,
            fed: &fed2,
            effective_agent: Some("claude-code"),
            headers: &ant_inbound,
            body: &ant_bytes,
            protocol: &ant_proto,
            path: "/v1/messages",
            path_target: None,
            mw_rewrote_request: false,
            orig_model: Some("peer1/gpt-5.2"),
            pre_parsed_request: None,
            tb: &mut tb2,
        },
    )
    .await;
    server_handle.abort();

    assert_eq!(resp2.status, StatusCode::OK);
    assert!(dmeta2.translated);
    assert_eq!(dmeta2.upstream_protocol.as_deref(), Some("openai_chat"));

    let peer_oai_hdrs = captured_openai
        .lock()
        .expect("lock")
        .clone()
        .expect("peer received openai_chat request");
    assert!(
        peer_oai_hdrs.get("anthropic-version").is_none(),
        "must not leak source anthropic-version stripped by translate-request"
    );
    assert!(
        peer_oai_hdrs.get("anthropic-beta").is_none(),
        "must not leak source anthropic-beta stripped by translate-request"
    );
    assert_eq!(
        peer_oai_hdrs
            .get("user-agent")
            .and_then(|v| v.to_str().ok()),
        Some("claude-cli/2.1.0")
    );
}

#[test]
fn telemetry_passthrough_extracts_served_model_usage_cohere_meta_and_overflow_cleanup() {
    // 1) Embeddings: OpenAI prompt_tokens + total_tokens fallback + >4MiB overflow cleanup
    let mut emb = StreamTelemetryTracker::new(
        InboundProtocol::from_id("embeddings"),
        false,
        Instant::now(),
    );
    assert_eq!(emb.mode, TelemetryMode::Json);
    emb.feed_at(
        br#"{"object":"list","model":"text-embedding-3-large","data":[{"embedding":[0.1,0.2]}],"usage":{"prompt_tokens":64,"total_tokens":64}}"#,
        110,
    );
    let etel = emb.finish_at(120);
    assert_eq!(etel.served_model.as_deref(), Some("text-embedding-3-large"));
    assert_eq!(etel.input_tokens, Some(64));
    assert_eq!(etel.output_tokens, None);

    let mut emb_total_only = StreamTelemetryTracker::new(
        InboundProtocol::from_id("embeddings"),
        false,
        Instant::now(),
    );
    emb_total_only.feed_at(
        br#"{"object":"list","model":"voyage-3","data":[],"usage":{"total_tokens":128}}"#,
        90,
    );
    let etel2 = emb_total_only.finish_at(95);
    assert_eq!(etel2.served_model.as_deref(), Some("voyage-3"));
    assert_eq!(etel2.input_tokens, Some(128));
    assert_eq!(etel2.output_tokens, None);

    let mut emb_overflow = StreamTelemetryTracker::new(
        InboundProtocol::from_id("embeddings"),
        false,
        Instant::now(),
    );
    let big_chunk = vec![b' '; MAX_JSON_TELEMETRY_BYTES + 16];
    emb_overflow.feed_at(&big_chunk, 50);
    assert!(emb_overflow.json_overflow);
    assert!(emb_overflow.json_buf.is_empty());
    let etel_over = emb_overflow.finish_at(60);
    assert_eq!(etel_over.input_tokens, None);

    // 2) SystemOne: input_tokens/output_tokens and total_tokens fallback
    let mut sys1 =
        StreamTelemetryTracker::new(InboundProtocol::from_id("systemone"), false, Instant::now());
    sys1.feed_at(
        br#"{"model":"jev-v1","answers":[{"id":"q1"}],"usage":{"input_tokens":45,"output_tokens":5}}"#,
        150,
    );
    let stel = sys1.finish_at(160);
    assert_eq!(stel.served_model.as_deref(), Some("jev-v1"));
    assert_eq!(stel.input_tokens, Some(45));
    assert_eq!(stel.output_tokens, Some(5));

    let mut sys1_total =
        StreamTelemetryTracker::new(InboundProtocol::from_id("systemone"), false, Instant::now());
    sys1_total.feed_at(
        br#"{"model":"jev-v1","answers":[],"usage":{"total_tokens":50}}"#,
        80,
    );
    assert_eq!(sys1_total.finish_at(85).input_tokens, Some(50));

    // 3) Rerank: OpenAI usage and Cohere meta.tokens.{input_tokens, output_tokens}
    let mut rr_oai =
        StreamTelemetryTracker::new(InboundProtocol::from_id("rerank"), false, Instant::now());
    rr_oai.feed_at(
        br#"{"model":"jina-reranker-v2","results":[{"index":0,"relevance_score":0.95}],"usage":{"prompt_tokens":310,"total_tokens":310}}"#,
        70,
    );
    let rrtel1 = rr_oai.finish_at(75);
    assert_eq!(rrtel1.served_model.as_deref(), Some("jina-reranker-v2"));
    assert_eq!(rrtel1.input_tokens, Some(310));
    assert_eq!(rrtel1.output_tokens, None);

    let mut rr_cohere =
        StreamTelemetryTracker::new(InboundProtocol::from_id("rerank"), false, Instant::now());
    rr_cohere.feed_at(
        br#"{"id":"rerank-1","model":"rerank-v3.5","results":[{"index":0,"relevance_score":0.99}],"meta":{"tokens":{"input_tokens":420,"output_tokens":12}}}"#,
        90,
    );
    let rrtel2 = rr_cohere.finish_at(100);
    assert_eq!(rrtel2.served_model.as_deref(), Some("rerank-v3.5"));
    assert_eq!(rrtel2.input_tokens, Some(420));
    assert_eq!(rrtel2.output_tokens, Some(12));
}

#[tokio::test]
async fn passthrough_router_ignores_need_prompt_digest_without_reentry() {
    let (_tmp, shared) = make_shared();
    let calls = Arc::new(AtomicUsize::new(0));
    shared
        .bus
        .activate(
            Slot::Router,
            "loop-router",
            Arc::new(LoopingRouter(Arc::clone(&calls))),
        )
        .expect("activate");

    let req = json!({
        "model": "jev-v1",
        "state": {"task": "classify"},
        "questions": [{"id": "q1", "options": ["a", "b"]}]
    });
    let headers = HeaderMap::new();
    for proto_id in ["embeddings", "rerank", "systemone", "images", "videos"] {
        let proto = InboundProtocol::from_id(proto_id);
        calls.store(0, Ordering::SeqCst);
        let features = passthrough_route_features(&headers, "k1", "jev-v1");
        let empty_body = axum::body::Bytes::new();
        let (cands, decision) = resolve_route_candidates(
            &shared,
            RouteQuery {
                request: &req,
                body: &empty_body,
                url: "/v1/systemone",
                protocol: &proto,
                translatable_protocols: &[],
                model: "jev-v1",
                agent: None,
                stream: false,
                exact_only: false,
                default_only: false,
                now_ms: 1000,
                features: &features,
            },
        )
        .await;
        assert_eq!(
            calls.load(Ordering::SeqCst),
            1,
            "{proto:?} must ignore need_prompt_digest without re-entering router"
        );
        assert!(cands.is_empty());
        assert!(decision.is_none());
    }
}

struct MismatchedProtocolRouter;

impl SlotHandler for MismatchedProtocolRouter {
    fn invoke<'a>(
        &'a self,
        _ctx: &'a CallContext,
        _method: &'a str,
        _payload: &'a [u8],
    ) -> BoxFuture<'a, Result<Vec<u8>, BusError>> {
        Box::pin(async move {
            Ok(serde_json::to_vec(&json!([{
                "target": "provider",
                "plugin": "provider-std",
                "provider": "openai",
                "model": "gpt-4o",
                "protocol": "openai_chat"
            }]))
            .unwrap_or_default())
        })
    }
}

#[tokio::test]
async fn passthrough_external_router_mismatched_candidate_skips_without_protocol_translation() {
    let (_tmp, shared) = make_shared();
    shared
        .bus
        .activate(
            Slot::Router,
            "mismatched-router",
            Arc::new(MismatchedProtocolRouter),
        )
        .expect("activate");
    let caller = Caller {
        key_id: "k1".into(),
        agent: None,
        models: Vec::new(),
        allowed_zones: Vec::new(),
        allowed_envs: Vec::new(),
        profile: None,
    };
    let emb_proto = InboundProtocol::from_id("embeddings");
    let fed = check_federation_headers_for(&shared, &HeaderMap::new(), &emb_proto).expect("fed");
    let req_bytes = Bytes::from_static(br#"{"model":"bge-m3","input":"hello"}"#);
    let mut tb = TraceBuilder::new_at(shared.instance_id(), "inference", 1_000);
    let (resp, dmeta) = proxy_dispatch(
        Arc::clone(&shared),
        ProxyDispatchArgs {
            caller: &caller,
            fed: &fed,
            effective_agent: None,
            headers: &HeaderMap::new(),
            body: &req_bytes,
            protocol: &emb_proto,
            path: "/v1/embeddings",
            path_target: None,
            mw_rewrote_request: false,
            orig_model: Some("bge-m3"),
            pre_parsed_request: None,
            tb: &mut tb,
        },
    )
    .await;
    assert_eq!(resp.status, StatusCode::NOT_FOUND);
    assert!(!dmeta.translated);
    let proto_status = shared.protocol.status(&shared).await;
    assert_eq!(proto_status.translations_ok, 0);
    assert_eq!(proto_status.translations_failed, 0);
    assert_eq!(tb.trace.hops.len(), 1);
    assert_eq!(tb.trace.hops[0].outcome, "skipped");
}

#[tokio::test]
async fn missing_core_plugins_return_503_actionable_chinese_errors() {
    let (_tmp, shared) = make_shared();
    shared
        .mutate_config("test.router", |cfg| {
            cfg.router = zenpie_core::router::RouterConfig::from_legacy_value(&json!({
                "routes": [{
                    "name": "smart-chat",
                    "candidates": [{
                        "plugin": "provider-std",
                        "provider": "anthropic",
                        "model": "claude-sonnet-4-6",
                        "protocol": "anthropic"
                    }]
                }]
            }));
            Ok(())
        })
        .expect("mutate_config");

    let caller = Caller {
        key_id: "k1".into(),
        agent: None,
        models: Vec::new(),
        allowed_zones: Vec::new(),
        allowed_envs: Vec::new(),
        profile: None,
    };
    let oai = InboundProtocol::openai_chat();
    let fed = check_federation_headers_for(&shared, &HeaderMap::new(), &oai).expect("fed");
    let req_bytes = Bytes::from_static(
        br#"{"model":"smart-chat","messages":[{"role":"user","content":"hi"}]}"#,
    );

    // 1. Without Slot::Router active, configured route returns 503 router_plugin_required with Chinese guidance.
    let mut tb1 = TraceBuilder::new_at(shared.instance_id(), "inference", 1_000);
    let (resp1, _) = proxy_dispatch(
        Arc::clone(&shared),
        ProxyDispatchArgs {
            caller: &caller,
            fed: &fed,
            effective_agent: None,
            headers: &HeaderMap::new(),
            body: &req_bytes,
            protocol: &oai,
            path: "/v1/chat/completions",
            path_target: None,
            mw_rewrote_request: false,
            orig_model: Some("smart-chat"),
            pre_parsed_request: None,
            tb: &mut tb1,
        },
    )
    .await;
    assert_eq!(resp1.status, StatusCode::SERVICE_UNAVAILABLE);
    let err1: serde_json::Value =
        serde_json::from_slice(&resp1.body.collect().await.expect("body")).expect("json");
    assert_eq!(err1["error"]["code"], "router_plugin_required");
    assert!(
        err1["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("router"),
        "expected router slot guidance: {err1}"
    );

    // 2. With Slot::Router returning an anthropic candidate but Slot::Protocol inactive -> 503 protocol_plugin_required.
    struct AnthropicCandidateRouter;
    impl SlotHandler for AnthropicCandidateRouter {
        fn invoke<'a>(
            &'a self,
            _ctx: &'a CallContext,
            _method: &'a str,
            _payload: &'a [u8],
        ) -> BoxFuture<'a, Result<Vec<u8>, BusError>> {
            Box::pin(async move {
                Ok(serde_json::to_vec(&json!([{
                    "target": "provider",
                    "plugin": "provider-std",
                    "provider": "anthropic",
                    "model": "claude-sonnet-4-6",
                    "protocol": "anthropic"
                }]))
                .unwrap_or_default())
            })
        }
    }
    shared
        .bus
        .activate(
            Slot::Router,
            "router-core",
            Arc::new(AnthropicCandidateRouter),
        )
        .expect("activate router");

    let mut tb2 = TraceBuilder::new_at(shared.instance_id(), "inference", 2_000);
    let (resp2, _) = proxy_dispatch(
        Arc::clone(&shared),
        ProxyDispatchArgs {
            caller: &caller,
            fed: &fed,
            effective_agent: None,
            headers: &HeaderMap::new(),
            body: &req_bytes,
            protocol: &oai,
            path: "/v1/chat/completions",
            path_target: None,
            mw_rewrote_request: false,
            orig_model: Some("smart-chat"),
            pre_parsed_request: None,
            tb: &mut tb2,
        },
    )
    .await;
    assert_eq!(resp2.status, StatusCode::SERVICE_UNAVAILABLE);
    let err2: serde_json::Value =
        serde_json::from_slice(&resp2.body.collect().await.expect("body")).expect("json");
    assert_eq!(err2["error"]["code"], "protocol_plugin_required");
    assert!(
        err2["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("protocol"),
        "expected protocol slot guidance: {err2}"
    );
}

#[tokio::test]
async fn without_router_plugin_unknown_model_is_404_and_cross_proto_direct_is_503() {
    use zenpie_api::ProviderModelItem;

    use crate::gateway::provider_models::ProviderMeta;

    let (_tmp, shared) = make_shared();
    shared
        .mutate_config("test.router", |cfg| {
            cfg.router = zenpie_core::router::RouterConfig::from_legacy_value(&json!({
                "default_route": "smart-chat",
                "aliases": { "fast": "smart-chat" },
                "routes": [{
                    "name": "smart-chat",
                    "candidates": [{
                        "plugin": "provider-anthropic",
                        "provider": "anthropic",
                        "model": "claude-sonnet-4-6",
                        "protocol": "anthropic"
                    }]
                }]
            }));
            Ok(())
        })
        .expect("mutate_config");

    struct DummyProvider;
    impl SlotHandler for DummyProvider {
        fn invoke<'a>(
            &'a self,
            _ctx: &'a CallContext,
            _method: &'a str,
            _payload: &'a [u8],
        ) -> BoxFuture<'a, Result<Vec<u8>, BusError>> {
            Box::pin(async move { Ok(b"{}".to_vec()) })
        }
    }
    shared
        .bus
        .activate_multi(
            Slot::Provider,
            "provider-anthropic",
            Arc::new(DummyProvider),
        )
        .expect("activate provider");
    shared.provider_models.record_result(
        ProviderMeta {
            plugin_id: "provider-anthropic",
            provider_id: "anthropic",
            label: "Anthropic",
            pool: "anthropic",
            protocols: &["anthropic".into()],
        },
        Ok(vec![ProviderModelItem {
            id: "claude-sonnet-4-6".into(),
            enabled: true,
            protocols: vec!["anthropic".into()],
            ..ProviderModelItem::default()
        }]),
        10,
        1_000,
    );

    let caller = Caller {
        key_id: "k1".into(),
        agent: None,
        models: Vec::new(),
        allowed_zones: Vec::new(),
        allowed_envs: Vec::new(),
        profile: None,
    };
    let oai = InboundProtocol::openai_chat();
    let fed = check_federation_headers_for(&shared, &HeaderMap::new(), &oai).expect("fed");

    // 1. Configured alias still returns 503 router_plugin_required when Slot::Router is inactive.
    let alias_body =
        Bytes::from_static(br#"{"model":"fast","messages":[{"role":"user","content":"hi"}]}"#);
    let mut tb_alias = TraceBuilder::new_at(shared.instance_id(), "inference", 1_000);
    let (resp_alias, _) = proxy_dispatch(
        Arc::clone(&shared),
        ProxyDispatchArgs {
            caller: &caller,
            fed: &fed,
            effective_agent: None,
            headers: &HeaderMap::new(),
            body: &alias_body,
            protocol: &oai,
            path: "/v1/chat/completions",
            path_target: None,
            mw_rewrote_request: false,
            orig_model: Some("fast"),
            pre_parsed_request: None,
            tb: &mut tb_alias,
        },
    )
    .await;
    assert_eq!(resp_alias.status, StatusCode::SERVICE_UNAVAILABLE);
    let err_alias: serde_json::Value =
        serde_json::from_slice(&resp_alias.body.collect().await.expect("body")).expect("json");
    assert_eq!(err_alias["error"]["code"], "router_plugin_required");

    // 2. Unknown model returns 404 model_not_found even when cfg.router has routes + default_route.
    let unknown_body = Bytes::from_static(
        br#"{"model":"nonexistent-xyz","messages":[{"role":"user","content":"hi"}]}"#,
    );
    let mut tb_unknown = TraceBuilder::new_at(shared.instance_id(), "inference", 2_000);
    let (resp_unknown, _) = proxy_dispatch(
        Arc::clone(&shared),
        ProxyDispatchArgs {
            caller: &caller,
            fed: &fed,
            effective_agent: None,
            headers: &HeaderMap::new(),
            body: &unknown_body,
            protocol: &oai,
            path: "/v1/chat/completions",
            path_target: None,
            mw_rewrote_request: false,
            orig_model: Some("nonexistent-xyz"),
            pre_parsed_request: None,
            tb: &mut tb_unknown,
        },
    )
    .await;
    assert_eq!(resp_unknown.status, StatusCode::NOT_FOUND);
    let err_unknown: serde_json::Value =
        serde_json::from_slice(&resp_unknown.body.collect().await.expect("body")).expect("json");
    assert_eq!(err_unknown["error"]["code"], "model_not_found");

    // 3. Enabled direct `{provider}/{model}` needing cross-protocol translation without Slot::Protocol
    //    returns 503 protocol_plugin_required instead of 404.
    let direct_body = Bytes::from_static(
        br#"{"model":"anthropic/claude-sonnet-4-6","messages":[{"role":"user","content":"hi"}]}"#,
    );
    let mut tb_direct = TraceBuilder::new_at(shared.instance_id(), "inference", 3_000);
    let (resp_direct, _) = proxy_dispatch(
        Arc::clone(&shared),
        ProxyDispatchArgs {
            caller: &caller,
            fed: &fed,
            effective_agent: None,
            headers: &HeaderMap::new(),
            body: &direct_body,
            protocol: &oai,
            path: "/v1/chat/completions",
            path_target: None,
            mw_rewrote_request: false,
            orig_model: Some("anthropic/claude-sonnet-4-6"),
            pre_parsed_request: None,
            tb: &mut tb_direct,
        },
    )
    .await;
    assert_eq!(resp_direct.status, StatusCode::SERVICE_UNAVAILABLE);
    let err_direct: serde_json::Value =
        serde_json::from_slice(&resp_direct.body.collect().await.expect("body")).expect("json");
    assert_eq!(err_direct["error"]["code"], "protocol_plugin_required");
}
