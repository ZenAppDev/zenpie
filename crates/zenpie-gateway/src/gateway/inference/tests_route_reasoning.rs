//! Tests for route-level `reasoning_efforts` clamping, federation catalog propagation,
//! `/v1/models` peer inheritance & overrides, and provider/peer runtime dispatch enforcement.

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue};
use axum::routing::post;
use serde_json::{Value, json};
use zenpie_api::{
    FEDERATION_PROTOCOL_VERSION, FederationCatalog, FederationModel, NetworkZone, PeerHealth,
    ProviderModelItem, ProviderModelLimit,
};
use zenpie_core::config::{ApiKeyRecord, PeerRecord};
use zenpie_core::crypto::hash_secret;
use zenpie_core::router::{RouteCandidateConfig, RouteGroupConfig};
use zenpie_host::Slot;
use zenpie_host::bus::{BoxFuture, BusError, CallContext, SlotHandler};

use super::InboundProtocol;
use super::auth::{Caller, check_federation_headers_for};
use super::catalog::{federation_catalog, models};
use super::dispatch::DispatchState;
use super::dispatch_peer::dispatch_peer_candidate;
use super::dispatch_provider_prep::{build_model_capabilities_json, prepare_provider_candidate};
use super::reasoning::{
    CandidateEffortInput, ResolvedCandidateEffort, resolve_candidate_reasoning_effort,
};
use super::route_resolve::{OutcomeSession, RouteCandidate};
use super::tests_decision::make_shared;
use crate::gateway::federation::PeerRuntime;
use crate::gateway::pipeline::b64;
use crate::gateway::provider_models::ProviderMeta;
use crate::gateway::trace::TraceBuilder;

#[test]
fn resolve_candidate_reasoning_effort_enforces_route_range_and_edge_cases() {
    let s = |list: &[&str]| -> Vec<String> { list.iter().map(|v| (*v).to_string()).collect() };
    let wide = s(&["low", "medium", "high", "xhigh"]);
    let narrow_cand = s(&["low", "medium", "high"]);
    let route_lm = s(&["low", "medium"]);
    let route_mhx = s(&["medium", "high", "xhigh"]);

    // 1. Route narrower than candidate: intersection is ["low", "medium"].
    assert_eq!(
        resolve_candidate_reasoning_effort(CandidateEffortInput {
            inbound_effort: Some("high"),
            policy_effort: None,
            model_known: true,
            model_disables_reasoning: false,
            model_efforts: &wide,
            model_default_effort: Some("high"),
            cached_clamp: None,
            route_efforts: &route_lm,
        }),
        ResolvedCandidateEffort {
            inject: Some("medium".into()),
            sent: Some("medium".into()),
            trace: Some("medium".into()),
        }
    );

    // 2. Candidate narrower on top, route narrower on bottom: intersection is ["medium", "high"].
    assert_eq!(
        resolve_candidate_reasoning_effort(CandidateEffortInput {
            inbound_effort: Some("low"),
            policy_effort: None,
            model_known: true,
            model_disables_reasoning: false,
            model_efforts: &narrow_cand,
            model_default_effort: None,
            cached_clamp: None,
            route_efforts: &route_mhx,
        }),
        ResolvedCandidateEffort {
            inject: Some("medium".into()),
            sent: Some("medium".into()),
            trace: Some("medium".into()),
        }
    );
    assert_eq!(
        resolve_candidate_reasoning_effort(CandidateEffortInput {
            inbound_effort: Some("xhigh"),
            policy_effort: None,
            model_known: true,
            model_disables_reasoning: false,
            model_efforts: &narrow_cand,
            model_default_effort: None,
            cached_clamp: None,
            route_efforts: &route_mhx,
        }),
        ResolvedCandidateEffort {
            inject: Some("high".into()),
            sent: Some("high".into()),
            trace: Some("high".into()),
        }
    );

    // 3. Tier 4 cached_clamp overrides model_efforts and intersects with route_efforts.
    let clamp_lm = s(&["low", "medium"]);
    assert_eq!(
        resolve_candidate_reasoning_effort(CandidateEffortInput {
            inbound_effort: Some("high"),
            policy_effort: None,
            model_known: true,
            model_disables_reasoning: false,
            model_efforts: &wide,
            model_default_effort: None,
            cached_clamp: Some(&clamp_lm),
            route_efforts: &route_mhx,
        }),
        ResolvedCandidateEffort {
            inject: Some("medium".into()),
            sent: Some("medium".into()),
            trace: Some("medium".into()),
        }
    );

    // 4. Disjoint pools: clamp to route first ("medium"), then clamp to candidate (["low", "high"] -> "high").
    let route_med = s(&["medium"]);
    let cand_lh = s(&["low", "high"]);
    assert_eq!(
        resolve_candidate_reasoning_effort(CandidateEffortInput {
            inbound_effort: Some("low"),
            policy_effort: None,
            model_known: true,
            model_disables_reasoning: false,
            model_efforts: &cand_lh,
            model_default_effort: None,
            cached_clamp: None,
            route_efforts: &route_med,
        }),
        ResolvedCandidateEffort {
            inject: Some("high".into()),
            sent: Some("high".into()),
            trace: Some("high".into()),
        }
    );

    // 5. Known custom/levelless model (model_known = true, model_efforts = []) with explicit route_efforts:
    // policy effort MUST inject & clamp against route_efforts instead of doing nothing.
    assert_eq!(
        resolve_candidate_reasoning_effort(CandidateEffortInput {
            inbound_effort: None,
            policy_effort: Some("xhigh"),
            model_known: true,
            model_disables_reasoning: false,
            model_efforts: &[],
            model_default_effort: None,
            cached_clamp: None,
            route_efforts: &route_lm,
        }),
        ResolvedCandidateEffort {
            inject: Some("medium".into()),
            sent: Some("medium".into()),
            trace: Some("medium".into()),
        }
    );

    // 6. Unknown model (model_known = false, model_efforts = []) with explicit route_efforts.
    assert_eq!(
        resolve_candidate_reasoning_effort(CandidateEffortInput {
            inbound_effort: None,
            policy_effort: Some("high"),
            model_known: false,
            model_disables_reasoning: false,
            model_efforts: &[],
            model_default_effort: None,
            cached_clamp: None,
            route_efforts: &route_lm,
        }),
        ResolvedCandidateEffort {
            inject: Some("medium".into()),
            sent: Some("medium".into()),
            trace: Some("medium".into()),
        }
    );

    // 7. Known non-reasoning model (capabilities.reasoning == false) must NOT inject policy or inbound effort.
    assert_eq!(
        resolve_candidate_reasoning_effort(CandidateEffortInput {
            inbound_effort: None,
            policy_effort: Some("high"),
            model_known: true,
            model_disables_reasoning: true,
            model_efforts: &[],
            model_default_effort: None,
            cached_clamp: None,
            route_efforts: &route_lm,
        }),
        ResolvedCandidateEffort {
            inject: None,
            sent: None,
            trace: Some("off".into()),
        }
    );
    assert_eq!(
        resolve_candidate_reasoning_effort(CandidateEffortInput {
            inbound_effort: Some("high"),
            policy_effort: None,
            model_known: true,
            model_disables_reasoning: true,
            model_efforts: &[],
            model_default_effort: None,
            cached_clamp: None,
            route_efforts: &route_lm,
        }),
        ResolvedCandidateEffort {
            inject: None,
            sent: Some("high".into()),
            trace: Some("high".into()),
        }
    );

    // 7b. build_model_capabilities_json must not advertise route_efforts on a non-reasoning model,
    // and must omit default_reasoning_effort when excluded by the effective advertised pool.
    let non_reasoning_item = ProviderModelItem {
        id: "non-reasoning".into(),
        capabilities: Some(json!({"reasoning": false})),
        reasoning_efforts: Vec::new(),
        ..Default::default()
    };
    let non_reasoning_caps = build_model_capabilities_json(&non_reasoning_item, &route_lm);
    assert!(non_reasoning_caps.get("reasoning_efforts").is_none());

    let bounded_item = ProviderModelItem {
        id: "bounded".into(),
        reasoning_efforts: wide.clone(),
        default_reasoning_effort: Some("high".into()),
        ..Default::default()
    };
    let bounded_caps = build_model_capabilities_json(&bounded_item, &route_lm);
    assert_eq!(bounded_caps["reasoning_efforts"], json!(["low", "medium"]));
    assert!(bounded_caps.get("default_reasoning_effort").is_none());

    // 8. Disable-only route (["off"]) clamps enabling requests to candidate's "none" spelling (or "off" when empty).
    let route_off = s(&["off"]);
    let cand_none_lh = s(&["none", "low", "high"]);
    assert_eq!(
        resolve_candidate_reasoning_effort(CandidateEffortInput {
            inbound_effort: Some("high"),
            policy_effort: None,
            model_known: true,
            model_disables_reasoning: false,
            model_efforts: &cand_none_lh,
            model_default_effort: None,
            cached_clamp: None,
            route_efforts: &route_off,
        }),
        ResolvedCandidateEffort {
            inject: Some("none".into()),
            sent: Some("none".into()),
            trace: Some("none".into()),
        }
    );
    assert_eq!(
        resolve_candidate_reasoning_effort(CandidateEffortInput {
            inbound_effort: None,
            policy_effort: Some("high"),
            model_known: false,
            model_disables_reasoning: false,
            model_efforts: &[],
            model_default_effort: None,
            cached_clamp: None,
            route_efforts: &route_off,
        }),
        ResolvedCandidateEffort {
            inject: Some("off".into()),
            sent: Some("off".into()),
            trace: Some("off".into()),
        }
    );

    // 9. default_reasoning_effort dropped when outside route_efforts, kept when inside.
    assert_eq!(
        resolve_candidate_reasoning_effort(CandidateEffortInput {
            inbound_effort: None,
            policy_effort: None,
            model_known: true,
            model_disables_reasoning: false,
            model_efforts: &wide,
            model_default_effort: Some("high"),
            cached_clamp: None,
            route_efforts: &route_lm,
        }),
        ResolvedCandidateEffort {
            inject: None,
            sent: None,
            trace: None,
        }
    );
    assert_eq!(
        resolve_candidate_reasoning_effort(CandidateEffortInput {
            inbound_effort: None,
            policy_effort: None,
            model_known: true,
            model_disables_reasoning: false,
            model_efforts: &wide,
            model_default_effort: Some("medium"),
            cached_clamp: None,
            route_efforts: &route_lm,
        }),
        ResolvedCandidateEffort {
            inject: None,
            sent: None,
            trace: Some("medium".into()),
        }
    );

    // 10. Non-canonical inbound effort (e.g. "budget:16k") passes through untouched.
    assert_eq!(
        resolve_candidate_reasoning_effort(CandidateEffortInput {
            inbound_effort: Some("budget:16k"),
            policy_effort: None,
            model_known: true,
            model_disables_reasoning: false,
            model_efforts: &wide,
            model_default_effort: None,
            cached_clamp: None,
            route_efforts: &route_lm,
        }),
        ResolvedCandidateEffort {
            inject: None,
            sent: Some("budget:16k".into()),
            trace: Some("budget:16k".into()),
        }
    );
}

#[tokio::test]
async fn catalog_and_federation_propagate_peer_metadata_and_route_reasoning_overrides() {
    struct ListModelsRouter;
    impl SlotHandler for ListModelsRouter {
        fn invoke<'a>(
            &'a self,
            _ctx: &'a CallContext,
            method: &'a str,
            _payload: &'a [u8],
        ) -> BoxFuture<'a, Result<Vec<u8>, BusError>> {
            let out = if method == "select-candidates" {
                json!([
                    {
                        "id": "route-explicit",
                        "protocols": ["openai_chat"],
                        "origins": [{"plugin": "provider-custom", "provider": "openai", "model": "o3-pro"}]
                    },
                    {
                        "id": "route-peer-auto",
                        "protocols": ["openai_chat"],
                        "has_peer_candidates": true
                    },
                    {
                        "id": "route-peer-override",
                        "protocols": ["openai_chat"],
                        "has_peer_candidates": true
                    },
                    {
                        "id": "route-embed",
                        "protocols": ["embeddings"],
                        "origins": [{"plugin": "provider-custom", "provider": "openai", "model": "text-embed"}]
                    }
                ])
            } else {
                json!([])
            };
            let bytes = serde_json::to_vec(&out).unwrap_or_default();
            Box::pin(async move { Ok(bytes) })
        }
    }

    struct DummyProvider;
    impl SlotHandler for DummyProvider {
        fn invoke<'a>(
            &'a self,
            _ctx: &'a CallContext,
            _method: &'a str,
            _payload: &'a [u8],
        ) -> BoxFuture<'a, Result<Vec<u8>, BusError>> {
            Box::pin(async { Ok(b"{}".to_vec()) })
        }
    }

    let (_tmp, shared) = make_shared();
    shared
        .bus
        .activate(Slot::Router, "test-router", Arc::new(ListModelsRouter))
        .expect("router");
    shared
        .bus
        .activate_multi(Slot::Provider, "provider-custom", Arc::new(DummyProvider))
        .expect("provider");

    let api_key = "zp_test_route_reasoning_key";
    shared
        .mutate_config("test.setup", |cfg| {
            cfg.api_keys.push(ApiKeyRecord {
                id: "k_test".into(),
                label: "test-key".into(),
                sha256: hash_secret(api_key),
                agent: Some("agent_a".into()),
                models: Vec::new(),
                allowed_zones: Vec::new(),
                allowed_envs: Vec::new(),
                profile: None,
                created_at: 1,
            });
            cfg.model_policy.global_max_context_tokens = Some(128_000);
            cfg.peers.push(PeerRecord {
                id: "office".into(),
                name: "Office".into(),
                zone: "intranet".into(),
                env: Some("work".into()),
                inference_url: "http://127.0.0.1:3625".into(),
                admin_url: None,
                api_key: "enc:v1:stub".into(),
                proxy: None,
                extra_roots: Vec::new(),
                allow_insecure_http: true,
                enabled: true,
            });
            cfg.router.routes = vec![
                RouteGroupConfig {
                    name: "route-explicit".into(),
                    reasoning_efforts: vec!["high".into(), "low".into()],
                    candidates: vec![RouteCandidateConfig {
                        plugin: Some("provider-custom".into()),
                        provider: Some("openai".into()),
                        model: "o3-pro".into(),
                        ..Default::default()
                    }],
                    ..Default::default()
                },
                RouteGroupConfig {
                    name: "route-peer-auto".into(),
                    candidates: vec![RouteCandidateConfig {
                        target: Some("peer".into()),
                        peer_id: Some("office".into()),
                        model: "peer-reasoner".into(),
                        ..Default::default()
                    }],
                    ..Default::default()
                },
                RouteGroupConfig {
                    name: "route-peer-override".into(),
                    reasoning_efforts: vec!["low".into()],
                    candidates: vec![RouteCandidateConfig {
                        target: Some("peer".into()),
                        peer_id: Some("office".into()),
                        model: "peer-reasoner".into(),
                        ..Default::default()
                    }],
                    ..Default::default()
                },
                RouteGroupConfig {
                    name: "route-embed".into(),
                    reasoning_efforts: vec!["high".into()],
                    candidates: vec![RouteCandidateConfig {
                        plugin: Some("provider-custom".into()),
                        provider: Some("openai".into()),
                        model: "text-embed".into(),
                        protocols: vec!["embeddings".into()],
                        ..Default::default()
                    }],
                    ..Default::default()
                },
            ];
            Ok(())
        })
        .expect("setup");

    shared.provider_models.record_result(
        ProviderMeta {
            plugin_id: "provider-custom",
            provider_id: "openai",
            label: "OpenAI",
            pool: "openai",
            protocols: &["openai_chat".into()],
        },
        Ok(vec![
            ProviderModelItem {
                id: "o3-pro".into(),
                enabled: true,
                protocols: vec!["openai_chat".into()],
                reasoning_efforts: vec!["low".into(), "medium".into(), "high".into(), "max".into()],
                default_reasoning_effort: Some("medium".into()),
                limit: Some(ProviderModelLimit {
                    context: Some(200_000),
                    output: Some(64_000),
                }),
                ..Default::default()
            },
            ProviderModelItem {
                id: "text-embed".into(),
                enabled: true,
                protocols: vec!["embeddings".into()],
                ..Default::default()
            },
        ]),
        5,
        1_700_000_000,
    );

    shared.peers.set_runtime(
        "office",
        PeerRuntime {
            instance_id: Some("inst_office".into()),
            health: PeerHealth::Online,
            latency_ms: Some(8),
            last_error: None,
            catalog: Some(FederationCatalog {
                protocol_version: FEDERATION_PROTOCOL_VERSION,
                instance_id: "inst_office".into(),
                name: "office".into(),
                zone: NetworkZone::Intranet,
                env: Some("work".into()),
                revision: 1,
                capabilities: vec!["inference".into()],
                models: vec![FederationModel {
                    id: "peer-reasoner".into(),
                    protocols: vec!["openai_chat".into()],
                    health: "healthy".into(),
                    upstream_summary: None,
                    reasoning_efforts: vec!["low".into(), "medium".into(), "high".into()],
                    default_reasoning_effort: Some("high".into()),
                    limit: Some(ProviderModelLimit {
                        context: Some(256_000),
                        output: Some(150_000),
                    }),
                }],
                mcp_tools: Vec::new(),
                mcp_services: Vec::new(),
            }),
            consecutive_failures: 0,
        },
    );

    let mut headers = HeaderMap::new();
    headers.insert(
        "authorization",
        HeaderValue::from_str(&format!("Bearer {api_key}")).expect("auth"),
    );

    // 1. Check /v1/models
    let resp = models(State(Arc::clone(&shared)), headers.clone()).await;
    let body = axum::body::to_bytes(resp.into_body(), 1 << 20)
        .await
        .expect("models body");
    let list: Value = serde_json::from_slice(&body).expect("models json");
    let items = list["data"].as_array().expect("data array");
    let find_item = |id: &str| {
        items
            .iter()
            .find(|v| v["id"] == id)
            .unwrap_or_else(|| panic!("missing model {id} in {items:?}"))
    };

    // Explicit route overrides efforts in canonical order & drops incompatible default ("medium").
    let explicit = find_item("route-explicit");
    assert_eq!(explicit["reasoning_efforts"], json!(["low", "high"]));
    assert!(explicit.get("default_reasoning_effort").is_none());
    assert_eq!(
        explicit["limit"],
        json!({"context": 128_000, "output": 64_000})
    );

    // Peer-only custom route auto-derives reasoning_efforts, default_reasoning_effort & capped limit.
    let peer_auto = find_item("route-peer-auto");
    assert_eq!(
        peer_auto["reasoning_efforts"],
        json!(["low", "medium", "high"])
    );
    assert_eq!(peer_auto["default_reasoning_effort"], json!("high"));
    assert_eq!(
        peer_auto["limit"],
        json!({"context": 128_000, "output": 128_000})
    );

    // Peer-only custom route with explicit reasoning_efforts overrides efforts & drops incompatible default.
    let peer_override = find_item("route-peer-override");
    assert_eq!(peer_override["reasoning_efforts"], json!(["low"]));
    assert!(peer_override.get("default_reasoning_effort").is_none());
    assert_eq!(
        peer_override["limit"],
        json!({"context": 128_000, "output": 128_000})
    );

    // Pure passthrough route ignores reasoning_efforts even if configured on route.
    let embed = find_item("route-embed");
    assert!(embed.get("reasoning_efforts").is_none());
    assert!(embed.get("default_reasoning_effort").is_none());

    // Direct peer model on /v1/models emits reasoning_efforts, default_reasoning_effort & capped limit.
    let direct_peer = find_item("office/peer-reasoner");
    assert_eq!(
        direct_peer["reasoning_efforts"],
        json!(["low", "medium", "high"])
    );
    assert_eq!(direct_peer["default_reasoning_effort"], json!("high"));
    assert_eq!(
        direct_peer["limit"],
        json!({"context": 128_000, "output": 128_000})
    );

    // 2. Check /v1/federation/catalog exports reasoning_efforts, default_reasoning_effort & native limit.
    let fed_resp = federation_catalog(State(Arc::clone(&shared)), headers).await;
    let fed_body = axum::body::to_bytes(fed_resp.into_body(), 1 << 20)
        .await
        .expect("fed body");
    let fed_cat: FederationCatalog = serde_json::from_slice(&fed_body).expect("fed json");
    let fed_explicit = fed_cat
        .models
        .iter()
        .find(|m| m.id == "route-explicit")
        .expect("fed route-explicit");
    assert_eq!(fed_explicit.reasoning_efforts, vec!["low", "high"]);
    assert_eq!(fed_explicit.default_reasoning_effort, None);
    assert_eq!(
        fed_explicit.limit,
        Some(ProviderModelLimit {
            context: Some(200_000),
            output: Some(64_000),
        })
    );
    let fed_peer_auto = fed_cat
        .models
        .iter()
        .find(|m| m.id == "route-peer-auto")
        .expect("fed route-peer-auto");
    assert_eq!(
        fed_peer_auto.reasoning_efforts,
        vec!["low", "medium", "high"]
    );
    assert_eq!(
        fed_peer_auto.default_reasoning_effort.as_deref(),
        Some("high")
    );
    assert_eq!(
        fed_peer_auto.limit,
        Some(ProviderModelLimit {
            context: Some(256_000),
            output: Some(150_000),
        })
    );
}

#[tokio::test]
async fn route_reasoning_efforts_enforced_in_provider_and_peer_dispatch() {
    struct EchoEffortProtocol;
    impl SlotHandler for EchoEffortProtocol {
        fn invoke<'a>(
            &'a self,
            _ctx: &'a CallContext,
            method: &'a str,
            payload: &'a [u8],
        ) -> BoxFuture<'a, Result<Vec<u8>, BusError>> {
            let v: Value = serde_json::from_slice(payload).unwrap_or(Value::Null);
            let op = v.pointer("/ctx/op").and_then(Value::as_str).unwrap_or("");
            let out = if method == "translate-request" && op == "prepare-same-protocol" {
                let eff = v
                    .pointer("/ctx/reasoning_effort")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let up_model = v
                    .pointer("/ctx/upstream_model")
                    .and_then(Value::as_str)
                    .unwrap_or("m");
                let rewritten = json!({
                    "model": up_model,
                    "reasoning_effort": eff,
                    "messages": [{"role": "user", "content": "hi"}]
                });
                json!({
                    "ok": {
                        "req": {
                            "method": "POST",
                            "url": "/v1/chat/completions",
                            "headers": [],
                            "body": b64(&serde_json::to_vec(&rewritten).unwrap_or_default())
                        },
                        "meta": { "applied_reasoning_effort": eff },
                        "warnings": []
                    }
                })
            } else {
                json!({"err": {"code": "unsupported", "message": "unsupported"}})
            };
            let bytes = serde_json::to_vec(&out).unwrap_or_default();
            Box::pin(async move { Ok(bytes) })
        }
    }

    let (_tmp, shared) = make_shared();
    shared
        .bus
        .activate(Slot::Protocol, "proto-echo", Arc::new(EchoEffortProtocol))
        .expect("proto");
    shared
        .bus
        .activate_multi(
            Slot::Provider,
            "provider-custom",
            Arc::new(EchoEffortProtocol),
        )
        .expect("provider");

    // Register a known custom model with EMPTY reasoning_efforts.
    shared.provider_models.record_result(
        ProviderMeta {
            plugin_id: "provider-custom",
            provider_id: "custom-api",
            label: "Custom API",
            pool: "custom-api",
            protocols: &["openai_chat".into()],
        },
        Ok(vec![ProviderModelItem {
            id: "my-custom-reasoner".into(),
            enabled: true,
            protocols: vec!["openai_chat".into()],
            reasoning_efforts: Vec::new(),
            ..Default::default()
        }]),
        5,
        1_700_000_000,
    );

    // Spin up a local mock peer HTTP server to capture the forwarded body.
    let captured_peer_body: Arc<Mutex<Option<Value>>> = Arc::new(Mutex::new(None));
    let capture_clone = Arc::clone(&captured_peer_body);
    let peer_app = axum::Router::new().route(
        "/v1/chat/completions",
        post(move |body: Bytes| {
            let capture = Arc::clone(&capture_clone);
            async move {
                if let Ok(v) = serde_json::from_slice::<Value>(&body) {
                    *capture.lock().expect("lock") = Some(v);
                }
                axum::Json(json!({"id": "chatcmpl-1", "choices": []}))
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let peer_addr = listener.local_addr().expect("addr");
    let peer_task = tokio::spawn(async move {
        let _ = axum::serve(listener, peer_app).await;
    });

    shared
        .mutate_config("test.dispatch", |cfg| {
            cfg.model_policy
                .per_agent_reasoning_effort
                .insert("agent_a".into(), "xhigh".into());
            let enc_key = zenpie_core::config::GatewayConfig::seal_peer_api_key(
                &shared.key,
                "lab",
                "zpk_peer_secret",
            )
            .expect("enc");
            cfg.peers.push(PeerRecord {
                id: "lab".into(),
                name: "Lab".into(),
                zone: "local".into(),
                env: None,
                inference_url: format!("http://{peer_addr}"),
                admin_url: None,
                api_key: enc_key,
                proxy: Some("direct".into()),
                extra_roots: Vec::new(),
                allow_insecure_http: true,
                enabled: true,
            });
            Ok(())
        })
        .expect("cfg");
    shared.peers.set_runtime(
        "lab",
        PeerRuntime {
            instance_id: Some("inst_lab".into()),
            health: PeerHealth::Online,
            latency_ms: Some(4),
            last_error: None,
            catalog: Some(FederationCatalog {
                protocol_version: FEDERATION_PROTOCOL_VERSION,
                instance_id: "inst_lab".into(),
                name: "lab".into(),
                zone: NetworkZone::Local,
                env: None,
                revision: 1,
                capabilities: vec!["inference".into()],
                models: vec![FederationModel {
                    id: "peer-o3".into(),
                    protocols: vec!["openai_chat".into()],
                    health: "healthy".into(),
                    upstream_summary: None,
                    reasoning_efforts: vec!["low".into(), "medium".into(), "high".into()],
                    default_reasoning_effort: None,
                    limit: None,
                }],
                mcp_tools: Vec::new(),
                mcp_services: Vec::new(),
            }),
            consecutive_failures: 0,
        },
    );

    let cfg_snapshot = shared.config();
    let headers = HeaderMap::new();
    let oai = InboundProtocol::openai_chat();
    let fed = check_federation_headers_for(&shared, &headers, &oai).expect("fed");
    let caller = Caller {
        key_id: "k1".into(),
        agent: Some("agent_a".into()),
        models: Vec::new(),
        allowed_zones: Vec::new(),
        allowed_envs: Vec::new(),
        profile: None,
    };
    let raw_body = Bytes::from_static(
        br#"{"model":"my-bounded-route","messages":[{"role":"user","content":"hi"}]}"#,
    );
    let req_val: Value = serde_json::from_slice(&raw_body).expect("json");

    // 1. Provider candidate with empty model_efforts + explicit route_reasoning_efforts ["low", "medium"]:
    // policy "xhigh" clamps to "medium" and injects into outbound body.
    let mut tb = TraceBuilder::new_at("inst_test", "inference", 1_000);
    let mut state = DispatchState {
        s: Arc::clone(&shared),
        cfg_snapshot: cfg_snapshot.clone(),
        local_zone: NetworkZone::Local,
        proto_cfg: cfg_snapshot.protocol.clone(),
        is_passthrough: false,
        caller: &caller,
        fed: &fed,
        effective_agent: Some("agent_a"),
        headers: &headers,
        body: raw_body.clone(),
        request: req_val.clone(),
        raw_body_model: Some("my-bounded-route".into()),
        is_recursive_search: false,
        needs_synthetic_search_sanitize: false,
        inbound_web_search: None,
        inbound_effort: None,
        route_reasoning_efforts: vec!["low".into(), "medium".into()],
        protocol: &oai,
        protocol_str: oai.as_str(),
        translatable_protocols: Vec::new(),
        path: "/v1/chat/completions",
        path_target: None,
        model: "my-bounded-route".into(),
        stream: false,
        forward: Vec::new(),
        ctx: CallContext::host(),
        outcome_session: OutcomeSession {
            session_key: String::new(),
            route_model: "my-bounded-route".into(),
            first_user_hash: String::new(),
        },
        last: None,
        attempted_private_zone: false,
        exhausted_peers: BTreeSet::new(),
        had_target_failure: false,
        had_affinity_breaking_failure: false,
        cleared_affinity: false,
        attempted_any_candidate: false,
        tb: &mut tb,
    };
    let prov_cand = RouteCandidate {
        id: None,
        target: "provider".into(),
        plugin: "provider-custom".into(),
        provider: "custom-api".into(),
        peer_id: None,
        model: Some("my-custom-reasoner".into()),
        pool: Some("custom-api".into()),
        protocol: Some("openai_chat".into()),
        allow_protocol_translation: true,
        allow_cross_zone_fallback: false,
    };
    let prepared = prepare_provider_candidate(&mut state, &prov_cand)
        .await
        .unwrap_or_else(|_| panic!("provider prepare failed"));
    assert_eq!(prepared.sent_effort.as_deref(), Some("medium"));
    assert_eq!(tb.trace.reasoning_effort.as_deref(), Some("medium"));
    let wire_bytes = prepared.req_body.collect().await.expect("wire body");
    let wire_json: Value = serde_json::from_slice(&wire_bytes).expect("wire json");
    assert_eq!(wire_json["reasoning_effort"], json!("medium"));

    // 2. Peer candidate under route_reasoning_efforts ["low", "medium"]:
    // policy "xhigh" clamps to "medium" and is sent to the mock peer server.
    let mut tb_peer = TraceBuilder::new_at("inst_test", "inference", 2_000);
    let mut state_peer = DispatchState {
        s: Arc::clone(&shared),
        cfg_snapshot: cfg_snapshot.clone(),
        local_zone: NetworkZone::Local,
        proto_cfg: cfg_snapshot.protocol.clone(),
        is_passthrough: false,
        caller: &caller,
        fed: &fed,
        effective_agent: Some("agent_a"),
        headers: &headers,
        body: raw_body,
        request: req_val,
        raw_body_model: Some("my-bounded-route".into()),
        is_recursive_search: false,
        needs_synthetic_search_sanitize: false,
        inbound_web_search: None,
        inbound_effort: None,
        route_reasoning_efforts: vec!["low".into(), "medium".into()],
        protocol: &oai,
        protocol_str: oai.as_str(),
        translatable_protocols: Vec::new(),
        path: "/v1/chat/completions",
        path_target: None,
        model: "my-bounded-route".into(),
        stream: false,
        forward: Vec::new(),
        ctx: CallContext::host(),
        outcome_session: OutcomeSession {
            session_key: String::new(),
            route_model: "my-bounded-route".into(),
            first_user_hash: String::new(),
        },
        last: None,
        attempted_private_zone: false,
        exhausted_peers: BTreeSet::new(),
        had_target_failure: false,
        had_affinity_breaking_failure: false,
        cleared_affinity: false,
        attempted_any_candidate: false,
        tb: &mut tb_peer,
    };
    let peer_cand = RouteCandidate {
        id: None,
        target: "peer".into(),
        plugin: String::new(),
        provider: String::new(),
        peer_id: Some("lab".into()),
        model: Some("peer-o3".into()),
        pool: None,
        protocol: Some("openai_chat".into()),
        allow_protocol_translation: true,
        allow_cross_zone_fallback: false,
    };
    let step = dispatch_peer_candidate(&mut state_peer, &peer_cand, false, None).await;
    assert!(matches!(step, super::dispatch::CandidateStep::Done(_)));
    assert_eq!(tb_peer.trace.reasoning_effort.as_deref(), Some("medium"));
    let forwarded = captured_peer_body
        .lock()
        .expect("lock")
        .clone()
        .expect("peer received body");
    assert_eq!(forwarded["model"], json!("peer-o3"));
    assert_eq!(forwarded["reasoning_effort"], json!("medium"));

    peer_task.abort();
}
