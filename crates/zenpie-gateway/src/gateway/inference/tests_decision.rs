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

use super::InferenceProtocol;
use super::auth::{Caller, check_federation_headers_for};
use super::dispatch::{ProxyDispatchArgs, proxy_dispatch};
use super::route_resolve::{RouteQuery, resolve_route_candidates};
use super::telemetry::{MAX_JSON_TELEMETRY_BYTES, StreamTelemetryTracker, TelemetryMode};
use crate::gateway::Shared;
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
    let features = extract_route_features(&req, &headers, "openai", "k1", "smart");
    let (cands, decision) = resolve_route_candidates(
        &shared,
        RouteQuery {
            request: &req,
            protocol: InferenceProtocol::OpenAiChat,
            translatable_protocols: &[],
            model: "smart",
            agent: None,
            stream: false,
            exact_only: false,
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
                        },
                        FederationModel {
                            id: "gpt-5.2".into(),
                            protocols: vec!["openai_chat".into()],
                            health: "healthy".into(),
                            upstream_summary: None,
                        },
                    ],
                    mcp_tools: Vec::new(),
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
    let fed =
        check_federation_headers_for(&shared, &HeaderMap::new(), InferenceProtocol::OpenAiChat)
            .expect("fed ctx");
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
            protocol: InferenceProtocol::OpenAiChat,
            path: "/v1/chat/completions",
            gemini: None,
            mw_rewrote_request: false,
            orig_model: Some("peer1/claude-sonnet-4-6"),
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
    let fed2 =
        check_federation_headers_for(&shared, &HeaderMap::new(), InferenceProtocol::Anthropic)
            .expect("fed ctx 2");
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
            protocol: InferenceProtocol::Anthropic,
            path: "/v1/messages",
            gemini: None,
            mw_rewrote_request: false,
            orig_model: Some("peer1/gpt-5.2"),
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
    let mut emb = StreamTelemetryTracker::new(InferenceProtocol::Embeddings, false, Instant::now());
    assert_eq!(emb.mode, TelemetryMode::Json);
    emb.feed_at(
        br#"{"object":"list","model":"text-embedding-3-large","data":[{"embedding":[0.1,0.2]}],"usage":{"prompt_tokens":64,"total_tokens":64}}"#,
        110,
    );
    let etel = emb.finish_at(120);
    assert_eq!(etel.served_model.as_deref(), Some("text-embedding-3-large"));
    assert_eq!(etel.input_tokens, Some(64));
    assert_eq!(etel.output_tokens, None);

    let mut emb_total_only =
        StreamTelemetryTracker::new(InferenceProtocol::Embeddings, false, Instant::now());
    emb_total_only.feed_at(
        br#"{"object":"list","model":"voyage-3","data":[],"usage":{"total_tokens":128}}"#,
        90,
    );
    let etel2 = emb_total_only.finish_at(95);
    assert_eq!(etel2.served_model.as_deref(), Some("voyage-3"));
    assert_eq!(etel2.input_tokens, Some(128));
    assert_eq!(etel2.output_tokens, None);

    let mut emb_overflow =
        StreamTelemetryTracker::new(InferenceProtocol::Embeddings, false, Instant::now());
    let big_chunk = vec![b' '; MAX_JSON_TELEMETRY_BYTES + 16];
    emb_overflow.feed_at(&big_chunk, 50);
    assert!(emb_overflow.json_overflow);
    assert!(emb_overflow.json_buf.is_empty());
    let etel_over = emb_overflow.finish_at(60);
    assert_eq!(etel_over.input_tokens, None);

    // 2) SystemOne: input_tokens/output_tokens and total_tokens fallback
    let mut sys1 = StreamTelemetryTracker::new(InferenceProtocol::SystemOne, false, Instant::now());
    sys1.feed_at(
        br#"{"model":"jev-v1","answers":[{"id":"q1"}],"usage":{"input_tokens":45,"output_tokens":5}}"#,
        150,
    );
    let stel = sys1.finish_at(160);
    assert_eq!(stel.served_model.as_deref(), Some("jev-v1"));
    assert_eq!(stel.input_tokens, Some(45));
    assert_eq!(stel.output_tokens, Some(5));

    let mut sys1_total =
        StreamTelemetryTracker::new(InferenceProtocol::SystemOne, false, Instant::now());
    sys1_total.feed_at(
        br#"{"model":"jev-v1","answers":[],"usage":{"total_tokens":50}}"#,
        80,
    );
    assert_eq!(sys1_total.finish_at(85).input_tokens, Some(50));

    // 3) Rerank: OpenAI usage and Cohere meta.tokens.{input_tokens, output_tokens}
    let mut rr_oai = StreamTelemetryTracker::new(InferenceProtocol::Rerank, false, Instant::now());
    rr_oai.feed_at(
        br#"{"model":"jina-reranker-v2","results":[{"index":0,"relevance_score":0.95}],"usage":{"prompt_tokens":310,"total_tokens":310}}"#,
        70,
    );
    let rrtel1 = rr_oai.finish_at(75);
    assert_eq!(rrtel1.served_model.as_deref(), Some("jina-reranker-v2"));
    assert_eq!(rrtel1.input_tokens, Some(310));
    assert_eq!(rrtel1.output_tokens, None);

    let mut rr_cohere =
        StreamTelemetryTracker::new(InferenceProtocol::Rerank, false, Instant::now());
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
    for proto in [
        InferenceProtocol::Embeddings,
        InferenceProtocol::Rerank,
        InferenceProtocol::SystemOne,
    ] {
        calls.store(0, Ordering::SeqCst);
        let features = passthrough_route_features(&headers, "k1", "jev-v1");
        let (cands, decision) = resolve_route_candidates(
            &shared,
            RouteQuery {
                request: &req,
                protocol: proto,
                translatable_protocols: &[],
                model: "jev-v1",
                agent: None,
                stream: false,
                exact_only: false,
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
    let fed =
        check_federation_headers_for(&shared, &HeaderMap::new(), InferenceProtocol::Embeddings)
            .expect("fed");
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
            protocol: InferenceProtocol::Embeddings,
            path: "/v1/embeddings",
            gemini: None,
            mw_rewrote_request: false,
            orig_model: Some("bge-m3"),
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
