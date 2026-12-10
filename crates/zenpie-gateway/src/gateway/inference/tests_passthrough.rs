//! 透传协议端到端 HTTP 接口校验与混合 WebSearch 策略、历史清洗及合成器测试。

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use axum::body::Bytes;
use axum::http::HeaderMap;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{Value, json};
use zenpie_api::{
    FEDERATION_PROTOCOL_VERSION, FederationCatalog, FederationModel, NetworkZone,
    federation_headers, paths,
};

use super::telemetry::StreamTelemetryTracker;
use super::tests_decision::make_shared;
use super::{InferenceProtocol, router, web_search};

fn post_json_body(req: reqwest::RequestBuilder, payload: &Value) -> reqwest::RequestBuilder {
    req.header("content-type", "application/json")
        .body(serde_json::to_vec(payload).expect("serialize json"))
}

async fn read_resp_json<T: serde::de::DeserializeOwned>(resp: reqwest::Response) -> T {
    let bytes = resp.bytes().await.expect("resp bytes");
    serde_json::from_slice(&bytes).expect("parse resp json")
}

#[tokio::test]
async fn passthrough_http_surface_validation_catalog_isolation_and_zero_copy_peer_forwarding() {
    let (_tmp, shared) = make_shared();
    let api_secret = "zpk_passthrough_test_secret";
    shared
        .mutate_config("test.setup", |cfg| {
            cfg.api_keys.push(zenpie_core::config::ApiKeyRecord {
                id: "k_test".into(),
                label: "test".into(),
                sha256: zenpie_core::crypto::hash_secret(api_secret),
                created_at: 1_000,
                agent: Some("codex".into()),
                models: Vec::new(),
                allowed_zones: Vec::new(),
                allowed_envs: Vec::new(),
                profile: None,
            });
            cfg.model_policy
                .per_agent_reasoning_effort
                .insert("codex".into(), "high".into());
            cfg.model_policy
                .per_agent_reasoning_effort
                .insert("*".into(), "high".into());
            cfg.router = zenpie_core::router::RouterConfig::from_legacy_value(&json!({
                "default_route": "claude-chat",
                "aliases": {
                    "embed-alias": "peer1/peer-embed"
                },
                "routes": [
                    {
                        "name": "claude-chat",
                        "candidates": [{
                            "plugin": "provider-std",
                            "provider": "anthropic",
                            "model": "claude-sonnet-4-6",
                            "protocol": "anthropic"
                        }]
                    },
                    {
                        "name": "local-embed",
                        "candidates": [{
                            "plugin": "provider-std",
                            "provider": "openai",
                            "model": "text-embedding-3-large",
                            "protocols": ["embeddings"]
                        }]
                    },
                    {
                        "name": "local-rerank",
                        "candidates": [{
                            "plugin": "provider-std",
                            "provider": "cohere",
                            "model": "rerank-v3.5",
                            "protocols": ["rerank"]
                        }]
                    },
                    {
                        "name": "local-jev",
                        "candidates": [{
                            "plugin": "provider-std",
                            "provider": "jev",
                            "model": "jev-v1",
                            "protocols": ["systemone"]
                        }]
                    },
                    {
                        "name": "same-name-embed",
                        "candidates": [{
                            "target": "peer",
                            "peer_id": "peer1",
                            "model": "same-name-embed"
                        }]
                    }
                ]
            }));
            cfg.sync_router_legacy_mirror();
            Ok(())
        })
        .expect("mutate_config");

    let captured_embed_bodies: Arc<std::sync::Mutex<Vec<(HeaderMap, Bytes)>>> =
        Arc::new(std::sync::Mutex::new(Vec::new()));
    let captured_embed_route = Arc::clone(&captured_embed_bodies);
    let peer_chat_hits = Arc::new(AtomicUsize::new(0));
    let peer_chat_hits_route = Arc::clone(&peer_chat_hits);

    let peer_app = Router::new()
        .route(
            paths::FEDERATION_CATALOG,
            get(|| async {
                Json(FederationCatalog {
                    protocol_version: FEDERATION_PROTOCOL_VERSION,
                    instance_id: "inst_peer_pass".into(),
                    name: "peer-pass".into(),
                    zone: NetworkZone::Local,
                    env: None,
                    revision: 1,
                    capabilities: vec!["inference".into(), "catalog".into()],
                    models: vec![
                        FederationModel {
                            id: "same-name-embed".into(),
                            protocols: vec!["embeddings".into()],
                            health: "healthy".into(),
                            upstream_summary: None,
                        },
                        FederationModel {
                            id: "peer-embed".into(),
                            protocols: vec!["embeddings".into()],
                            health: "healthy".into(),
                            upstream_summary: None,
                        },
                        FederationModel {
                            id: "peer-rerank".into(),
                            protocols: vec!["rerank".into()],
                            health: "healthy".into(),
                            upstream_summary: None,
                        },
                        FederationModel {
                            id: "peer-jev".into(),
                            protocols: vec!["systemone".into()],
                            health: "healthy".into(),
                            upstream_summary: None,
                        },
                        FederationModel {
                            id: "peer-chat".into(),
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
            "/v1/embeddings",
            post(move |hdrs: HeaderMap, raw: Bytes| {
                let captured_embed_route = Arc::clone(&captured_embed_route);
                let peer_chat_hits_route = Arc::clone(&peer_chat_hits_route);
                async move {
                    if let Ok(v) = serde_json::from_slice::<Value>(&raw)
                        && v.get("model").and_then(Value::as_str) == Some("peer-chat")
                    {
                        peer_chat_hits_route.fetch_add(1, Ordering::SeqCst);
                    }
                    captured_embed_route.lock().expect("lock").push((hdrs, raw));
                    Json(json!({
                        "object": "list",
                        "model": "peer-embed-served",
                        "data": [{"object": "embedding", "index": 0, "embedding": [0.25, -0.5]}],
                        "usage": {"total_tokens": 33}
                    }))
                }
            }),
        )
        .route(
            "/v1/rerank",
            post(|| async {
                Json(json!({
                    "model": "peer-rerank-served",
                    "results": [{"index": 0, "relevance_score": 0.91}],
                    "meta": {"tokens": {"input_tokens": 77}}
                }))
            }),
        )
        .route(
            "/v1/systemone",
            post(|| async {
                Json(json!({
                    "model": "peer-jev-served",
                    "answers": [{"id": "q1", "choice": "A"}],
                    "usage": {"prompt_tokens": 19}
                }))
            }),
        );

    let peer_listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind peer");
    let peer_addr = peer_listener.local_addr().expect("peer addr");
    let peer_task = tokio::spawn(async move {
        let _ = axum::serve(peer_listener, peer_app).await;
    });

    shared
        .add_peer(zenpie_api::AddPeerRequest {
            id: "peer1".into(),
            name: "Peer 1".into(),
            zone: Some(NetworkZone::Local),
            env: None,
            inference_url: format!("http://{peer_addr}"),
            admin_url: None,
            api_key: "zpk_peer_key".into(),
            proxy: Some("direct".into()),
            extra_roots: Vec::new(),
            allow_insecure_http: true,
            enabled: true,
        })
        .await
        .expect("add_peer");

    let inf_listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind inf");
    let inf_addr = inf_listener.local_addr().expect("inf addr");
    let inf_app = router(Arc::clone(&shared));
    let inf_task = tokio::spawn(async move {
        let _ = axum::serve(inf_listener, inf_app).await;
    });
    let base = format!("http://{inf_addr}");
    let client = zenpie_core::net::http_client(&zenpie_core::net::NetConfig {
        no_proxy: true,
        ..zenpie_core::net::NetConfig::default()
    })
    .expect("http client");

    // 1) Unauthorized returns 401 OpenAI error envelope
    let unauth = client
        .post(format!("{base}/v1/embeddings"))
        .body(r#"{"model":"same-name-embed","input":"hi"}"#)
        .send()
        .await
        .expect("unauth");
    assert_eq!(unauth.status(), 401);
    let unauth_json: Value = read_resp_json(unauth).await;
    assert_eq!(unauth_json["error"]["code"], "unauthorized");
    assert_eq!(unauth_json["error"]["type"], "unauthorized");

    // 2) Non-object / missing / empty `model` returns 400 invalid_request across all 3 endpoints
    for ep in ["/v1/embeddings", "/v1/rerank", "/v1/systemone"] {
        for bad_body in [
            "not-json",
            "[1,2,3]",
            r#"{"input":"missing model"}"#,
            r#"{"model":"   ","input":"blank"}"#,
            r#"{"model":123,"input":"numeric"}"#,
        ] {
            let r = client
                .post(format!("{base}{ep}"))
                .header("x-api-key", api_secret)
                .header("content-type", "application/json")
                .body(bad_body)
                .send()
                .await
                .expect("bad req");
            assert_eq!(r.status(), 400, "{ep} with `{bad_body}` should return 400");
            let err_v: Value = read_resp_json(r).await;
            assert_eq!(err_v["error"]["code"], "invalid_request");
        }
    }

    // 3) Cross-protocol & default_route isolation:
    //    - passthrough endpoint -> chat model or unknown model => 404 model_not_found
    //    - passthrough endpoint -> peer chat-only model => 404 model_not_found (peer never hit)
    //    - chat endpoint -> pure passthrough model => 404 model_not_found
    for target_model in ["claude-chat", "unregistered-model", "peer1/peer-chat"] {
        let r = post_json_body(
            client
                .post(format!("{base}/v1/embeddings"))
                .header("authorization", format!("Bearer {api_secret}")),
            &json!({"model": target_model, "input": "hello"}),
        )
        .send()
        .await
        .expect("send");
        assert_eq!(
            r.status(),
            404,
            "/v1/embeddings to `{target_model}` must 404"
        );
        let err_v: Value = read_resp_json(r).await;
        assert_eq!(err_v["error"]["code"], "model_not_found");
    }
    assert_eq!(
        peer_chat_hits.load(Ordering::SeqCst),
        0,
        "FederationCatalog protocol gate must skip peer-chat without hitting peer"
    );

    for pure_pass_model in [
        "local-embed",
        "local-rerank",
        "local-jev",
        "peer1/peer-embed",
    ] {
        let chat_to_pass = post_json_body(
            client
                .post(format!("{base}/v1/chat/completions"))
                .header("authorization", format!("Bearer {api_secret}")),
            &json!({
                "model": pure_pass_model,
                "messages": [{"role": "user", "content": "hi"}]
            }),
        )
        .send()
        .await
        .expect("chat to passthrough");
        assert_eq!(
            chat_to_pass.status(),
            404,
            "/v1/chat/completions to pure passthrough `{pure_pass_model}` must 404 even when default_route is set"
        );
        let err_v: Value = read_resp_json(chat_to_pass).await;
        assert_eq!(err_v["error"]["code"], "model_not_found");
    }

    // 4) Zero-reserialization fast path (`eff_model == model`) & model-only rewrite (`eff_model != model`)
    let raw_exact = Bytes::from_static(
        b"{  \"model\" : \"same-name-embed\" , \"input\" : [\"alpha\"] , \"dimensions\" : 1024 , \"precision_probe\" : 1.0000000000000002e-5  }",
    );
    let ok_same = client
        .post(format!("{base}/v1/embeddings"))
        .header("authorization", format!("Bearer {api_secret}"))
        .header("content-type", "application/json")
        .body(raw_exact.clone())
        .send()
        .await
        .expect("same-name-embed");
    assert_eq!(ok_same.status(), 200);

    let ok_alias = post_json_body(
        client
            .post(format!("{base}/v1/embeddings"))
            .header("x-api-key", api_secret),
        &json!({
            "model": "embed-alias",
            "input": "hello world",
            "dimensions": 512,
            "encoding_format": "float"
        }),
    )
    .send()
    .await
    .expect("embed-alias");
    assert_eq!(ok_alias.status(), 200);

    let ok_rerank = post_json_body(
        client
            .post(format!("{base}/v1/rerank"))
            .header("authorization", format!("Bearer {api_secret}")),
        &json!({
            "model": "peer1/peer-rerank",
            "query": "rust wasm",
            "documents": ["doc a", "doc b"],
            "top_n": 1
        }),
    )
    .send()
    .await
    .expect("rerank");
    assert_eq!(ok_rerank.status(), 200);

    let ok_sys1 = post_json_body(
        client
            .post(format!("{base}/v1/systemone"))
            .header("authorization", format!("Bearer {api_secret}")),
        &json!({
            "model": "peer1/peer-jev",
            "state": {"ctx": 1},
            "questions": [{"id": "q1"}]
        }),
    )
    .send()
    .await
    .expect("systemone");
    assert_eq!(ok_sys1.status(), 200);

    {
        let captured = captured_embed_bodies.lock().expect("lock");
        assert_eq!(captured.len(), 2);
        // Fast path: byte-for-byte identical (preserves custom whitespace & float representation, zero reasoning_effort)
        assert_eq!(captured[0].1, raw_exact);
        assert_eq!(
            captured[0]
                .0
                .get(federation_headers::HOPS_REMAINING)
                .and_then(|v| v.to_str().ok()),
            Some("0")
        );
        // Alias rewrite path: mutates ONLY top-level `model`, no `reasoning_effort` injected
        let rewritten: Value = serde_json::from_slice(&captured[1].1).expect("json");
        assert_eq!(rewritten["model"], "peer-embed");
        assert_eq!(rewritten["dimensions"], 512);
        assert_eq!(rewritten["encoding_format"], "float");
        assert!(rewritten.get("reasoning_effort").is_none());
        assert!(rewritten.get("thinking").is_none());
    }

    // 5) GET /v1/models, GET /v1beta/models, and GET /v1/federation/catalog
    let v1_models: Value = read_resp_json(
        client
            .get(format!("{base}/v1/models"))
            .header("authorization", format!("Bearer {api_secret}"))
            .send()
            .await
            .expect("/v1/models"),
    )
    .await;
    let data = v1_models["data"].as_array().expect("data array");
    let by_id: BTreeMap<&str, &Value> = data
        .iter()
        .filter_map(|m| Some((m.get("id")?.as_str()?, m)))
        .collect();
    assert_eq!(by_id["claude-chat"]["protocols"], json!(["anthropic"]));
    assert_eq!(by_id["claude-chat"]["translated"], json!(true));
    for (id, expected_proto) in [
        ("local-embed", "embeddings"),
        ("local-rerank", "rerank"),
        ("local-jev", "systemone"),
        ("peer1/peer-embed", "embeddings"),
        ("peer1/peer-rerank", "rerank"),
        ("peer1/peer-jev", "systemone"),
    ] {
        assert_eq!(
            by_id[id]["protocols"],
            json!([expected_proto]),
            "model {id}"
        );
        assert!(
            by_id[id].get("translated").is_none(),
            "pure passthrough model `{id}` must never be marked translated: true"
        );
    }

    let gemini_list: Value = read_resp_json(
        client
            .get(format!("{base}/v1beta/models"))
            .header("x-goog-api-key", api_secret)
            .send()
            .await
            .expect("/v1beta/models"),
    )
    .await;
    let gem_ids: Vec<&str> = gemini_list["models"]
        .as_array()
        .expect("models")
        .iter()
        .filter_map(|m| m.get("baseModelId").and_then(Value::as_str))
        .collect();
    assert!(gem_ids.contains(&"claude-chat"));
    assert!(gem_ids.contains(&"peer1/peer-chat"));
    for forbidden in [
        "local-embed",
        "local-rerank",
        "local-jev",
        "peer1/peer-embed",
        "peer1/peer-rerank",
        "peer1/peer-jev",
    ] {
        assert!(
            !gem_ids.contains(&forbidden),
            "GET /v1beta/models must exclude pure passthrough model `{forbidden}`"
        );
    }

    let fed_cat: FederationCatalog = read_resp_json(
        client
            .get(format!("{base}{}", paths::FEDERATION_CATALOG))
            .header("authorization", format!("Bearer {api_secret}"))
            .send()
            .await
            .expect("federation catalog"),
    )
    .await;
    let cat_by_id: BTreeMap<&str, &[String]> = fed_cat
        .models
        .iter()
        .map(|m| (m.id.as_str(), m.protocols.as_slice()))
        .collect();
    assert_eq!(cat_by_id["local-embed"], &["embeddings".to_string()]);
    assert_eq!(cat_by_id["local-rerank"], &["rerank".to_string()]);
    assert_eq!(cat_by_id["local-jev"], &["systemone".to_string()]);

    inf_task.abort();
    peer_task.abort();
}

#[test]
fn web_search_policy_and_gemini_function_gates_match_spec() {
    use zenpie_api::ModelWebSearchCapability;
    use zenpie_core::config::WebSearchMode;

    let cap_anth = ModelWebSearchCapability {
        protocols: vec!["anthropic".into(), "openai_responses".into()],
        with_function_tools: true,
        quirks: vec!["deepseek_native_web_tools".into()],
    };
    let cap_gm = ModelWebSearchCapability {
        protocols: vec!["gemini".into()],
        with_function_tools: false,
        quirks: Vec::new(),
    };
    let no_fn = web_search::InboundWebSearchInfo {
        max_uses: Some(3),
        allowed_domains: Vec::new(),
        blocked_domains: Vec::new(),
        has_function_tools: false,
    };
    let with_fn = web_search::InboundWebSearchInfo {
        has_function_tools: true,
        ..no_fn.clone()
    };

    // Native capable + Auto -> Native with quirks
    assert_eq!(
        web_search::resolve_web_search_action(
            WebSearchMode::Auto,
            "anthropic",
            "deepseek-v4.1-flash",
            Some(&cap_anth),
            &with_fn,
            true,
        ),
        web_search::ResolvedWebSearchAction::Native(vec!["deepseek_native_web_tools".into()])
    );
    // Gemini with function tools MUST emulate in Auto (never mix googleSearch + functionDeclarations!)
    assert_eq!(
        web_search::resolve_web_search_action(
            WebSearchMode::Auto,
            "gemini",
            "gemini-2.5-pro",
            Some(&cap_gm),
            &with_fn,
            true,
        ),
        web_search::ResolvedWebSearchAction::Emulate
    );
    // Gemini without function tools + non-image -> Native
    assert_eq!(
        web_search::resolve_web_search_action(
            WebSearchMode::Auto,
            "gemini",
            "gemini-2.5-pro",
            Some(&cap_gm),
            &no_fn,
            true,
        ),
        web_search::ResolvedWebSearchAction::Native(Vec::new())
    );
    // Gemini image model -> MUST NOT use native googleSearch -> Emulate
    assert_eq!(
        web_search::resolve_web_search_action(
            WebSearchMode::Auto,
            "gemini",
            "gemini-2.5-flash-image",
            Some(&cap_gm),
            &no_fn,
            true,
        ),
        web_search::ResolvedWebSearchAction::Emulate
    );
    // Unsupported model + Auto + Slot::Mcp inactive (can_emulate=false) -> graceful Strip
    assert_eq!(
        web_search::resolve_web_search_action(
            WebSearchMode::Auto,
            "anthropic",
            "minimax-m2.7",
            None,
            &with_fn,
            false,
        ),
        web_search::ResolvedWebSearchAction::Strip
    );
    // NativeOnly on unsupported model -> graceful Strip (never 400 upstream)
    assert_eq!(
        web_search::resolve_web_search_action(
            WebSearchMode::NativeOnly,
            "anthropic",
            "minimax-m2.7",
            None,
            &with_fn,
            true,
        ),
        web_search::ResolvedWebSearchAction::Strip
    );
    // Off -> always Strip
    assert_eq!(
        web_search::resolve_web_search_action(
            WebSearchMode::Off,
            "anthropic",
            "claude-sonnet-4-6",
            Some(&cap_anth),
            &no_fn,
            true,
        ),
        web_search::ResolvedWebSearchAction::Strip
    );
    // Emulate overrides native when Slot::Mcp is active
    assert_eq!(
        web_search::resolve_web_search_action(
            WebSearchMode::Emulate,
            "anthropic",
            "claude-sonnet-4-6",
            Some(&cap_anth),
            &no_fn,
            true,
        ),
        web_search::ResolvedWebSearchAction::Emulate
    );
}

#[test]
fn web_search_history_sanitization_standin_collision_and_telemetry() {
    // 1. Pre-scan & same-protocol history sanitization
    let mut anth = json!({
        "model": "claude-sonnet-4-6",
        "max_tokens": 128,
        "messages": [
            {"role": "user", "content": "hi"},
            {"role": "assistant", "content": [
                {"type": "server_tool_use", "id": "srvtoolu_zp_1234", "name": "web_search", "input": {"query": "q"}},
                {"type": "web_search_tool_result", "tool_use_id": "srvtoolu_zp_1234", "content": []},
                {"type": "text", "text": "ans", "citations": [
                    {"type": "web_search_result_location", "url": "https://x.test", "encrypted_index": "", "cited_text": "x"}
                ]}
            ]}
        ],
        "tools": [
            {"type": "web_search_20250305", "name": "web_search"},
            {"name": "web_search", "input_schema": {"type": "object", "properties": {}}}
        ]
    });
    let raw = serde_json::to_vec(&anth).expect("json");
    assert!(web_search::body_mentions_web_search(&raw));
    assert!(web_search::body_mentions_synthetic_search(&raw));
    assert!(web_search::sanitize_synthetic_search_history(
        InferenceProtocol::Anthropic,
        &mut anth
    ));
    let blocks = anth["messages"][1]["content"].as_array().expect("blocks");
    assert_eq!(blocks.len(), 1);
    assert!(blocks[0].get("citations").is_none());

    // 2. Stand-in collision fallback (`zenpie_web_search`)
    let inb = web_search::extract_inbound_web_search(InferenceProtocol::Anthropic, &anth)
        .expect("inbound ws");
    let standin = web_search::inject_target_standin_tool("anthropic", &mut anth, &inb);
    assert_eq!(standin, "zenpie_web_search");
    assert!(
        anth["tools"]
            .as_array()
            .expect("tools")
            .iter()
            .any(|t| t["name"] == "zenpie_web_search")
    );

    // 3. Emulated SSE emitter emits Anthropic server_tool_use + web_search_tool_result + citations + "\n\n"
    let mut emitter = web_search::EmulatedClientEmitter::new(
        InferenceProtocol::Anthropic,
        "claude-sonnet-4-6".into(),
        "req_ws",
    );
    let mut frames = Vec::new();
    emitter.push_text("Looking it up.", &mut frames);
    emitter.push_web_search(
        "srvtoolu_zp_0001".into(),
        "zenpie".into(),
        vec![web_search::SearchHit {
            title: "ZenPie".into(),
            url: "https://zenpie.dev/docs".into(),
            snippet: "docs".into(),
            page_age: None,
        }],
        None,
        &mut frames,
    );
    emitter.push_text("See https://zenpie.dev/docs for details.\n", &mut frames);
    let sse_text: String = frames
        .iter()
        .map(|f| String::from_utf8_lossy(f).into_owned())
        .collect();
    assert!(sse_text.contains("\"server_tool_use\""), "{sse_text}");
    assert!(
        sse_text.contains("\"web_search_tool_result\""),
        "{sse_text}"
    );
    assert!(sse_text.contains("\"citations_delta\""), "{sse_text}");
    assert!(sse_text.contains("\"text\":\"\\n\\n\""), "{sse_text}");
    assert!(
        sse_text.contains("See https://zenpie.dev/docs for details."),
        "{sse_text}"
    );

    // 4. StreamTelemetryTracker counts web_search_requests + TTFT on server_tool_use
    let mut tracker =
        StreamTelemetryTracker::new(InferenceProtocol::Anthropic, true, Instant::now());
    let first = tracker.feed_at(
        b"data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"server_tool_use\",\"id\":\"srvtoolu_1\",\"name\":\"web_search\",\"input\":{}}}\n",
        12,
    );
    assert!(first, "server_tool_use should register TTFT");
    tracker.feed_at(
        b"data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":20,\"server_tool_use\":{\"web_search_requests\":2}}}\n",
        50,
    );
    let tel = tracker.finish_at(60);
    assert_eq!(tel.ttft_ms, Some(12));
    assert_eq!(tel.web_search_requests, Some(2));
}
