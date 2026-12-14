//! `E2E-PASS-004`：单跳联邦透传（`peer_id/model` 与路由别名、`X-Zenpie-Hops-Remaining: 0`、对端协议目录核对）与跨安全域回退守门。

use std::collections::BTreeMap;
use std::path::Path;

use serde_json::json;
use zenpie_api::{
    AddPeerRequest, NetworkZone, PeerHealth, RouterCandidateDto, RouterConfigDto, RouterRouteDto,
    federation_headers,
};
use zenpie_e2e::daemon::{Daemon, DaemonOptions, http_client};
use zenpie_e2e::upstream::{Reply, Upstream};
use zenpie_host::Slot;

use crate::{
    activate, activate_usage_fixture, install_gateway_plugin, install_usage_fixture, issue_api_key,
    post_bearer_json, post_raw, provider_candidate, resp_json, wait_requests,
};

fn peer_candidate(
    peer_id: &str,
    model: &str,
    allow_cross_zone_fallback: Option<bool>,
) -> RouterCandidateDto {
    RouterCandidateDto {
        target: Some("peer".into()),
        peer_id: Some(peer_id.into()),
        model: model.into(),
        allow_cross_zone_fallback,
        ..RouterCandidateDto::default()
    }
}

fn peer_req(
    id: &str,
    name: &str,
    zone: NetworkZone,
    env: Option<&str>,
    inference_url: String,
    api_key: String,
) -> AddPeerRequest {
    AddPeerRequest {
        id: id.into(),
        name: name.into(),
        zone: Some(zone),
        env: env.map(str::to_string),
        inference_url,
        api_key,
        admin_url: None,
        proxy: Some("direct".into()),
        extra_roots: vec![],
        allow_insecure_http: true,
        enabled: true,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_pass_004_single_hop_federation_passthrough_and_security_zone_gate() {
    let up = Upstream::start().await;
    up.always(
        "POST",
        "/b_emb/v1/embeddings",
        Reply::json(
            200,
            &json!({
                "object": "list",
                "model": "bge-corp-v2",
                "data": [{"index": 0, "embedding": [0.11, 0.22, 0.33]}],
                "usage": {"prompt_tokens": 9, "total_tokens": 9}
            }),
        ),
    );
    up.always(
        "POST",
        "/b_rrk/v1/rerank",
        Reply::json(
            200,
            &json!({
                "model": "rerank-corp-v2",
                "results": [{"index": 0, "relevance_score": 0.95}],
                "meta": {"tokens": {"input_tokens": 15}}
            }),
        ),
    );
    up.always(
        "POST",
        "/b_sys1/v1/systemone",
        Reply::json(
            200,
            &json!({
                "model": "jev-corp-v2",
                "answers": [{"id": "gate", "probabilities": {"allow": 0.93, "deny": 0.07}}],
                "usage": {"prompt_tokens": 14, "total_tokens": 14}
            }),
        ),
    );
    up.always(
        "POST",
        "/b_chat/v1/chat/completions",
        Reply::json(
            200,
            &json!({
                "id": "chat-b",
                "choices": [{"index": 0, "message": {"role": "assistant", "content": "corp chat"}}]
            }),
        ),
    );
    up.always(
        "POST",
        "/cloud/v1/embeddings",
        Reply::json(
            200,
            &json!({
                "object": "list",
                "model": "cloud-embed-served",
                "data": [{"index": 0, "embedding": [0.99, -0.99]}],
                "usage": {"prompt_tokens": 6, "total_tokens": 6}
            }),
        ),
    );
    // 用于在报文层直接断言 Node A 发出的单跳联邦头（X-Zenpie-Hops-Remaining: 0 与 X-Zenpie-Via）
    up.always(
        "GET",
        "/wire_peer/v1/federation/catalog",
        Reply::json(
            200,
            &json!({
                "protocol_version": 1,
                "instance_id": "inst_wire_probe",
                "name": "Wire Probe Peer",
                "zone": "intranet",
                "revision": 1,
                "capabilities": ["inference", "catalog"],
                "models": [{"id": "wire-embed", "protocols": ["embeddings"]}],
                "mcp_tools": []
            }),
        ),
    );
    up.always(
        "POST",
        "/wire_peer/v1/embeddings",
        Reply::json(
            200,
            &json!({
                "object": "list",
                "model": "wire-embed",
                "data": [{"index": 0, "embedding": [1.0, 0.0]}],
                "usage": {"prompt_tokens": 5, "total_tokens": 5}
            }),
        ),
    );

    let start_zoned_node = |home: &Path, zone: &str, env: &str, with_provider: bool| -> Daemon {
        install_gateway_plugin(home, "e2e-router", Slot::Router, false);
        if with_provider {
            install_gateway_plugin(home, "e2e-provider", Slot::Provider, true);
        }
        install_usage_fixture(home);
        let mut opts = DaemonOptions::default();
        opts.extra_args
            .extend(["--zone".into(), zone.into(), "--env".into(), env.into()]);
        Daemon::start(home, &opts)
    };

    let home_a = tempfile::tempdir().expect("home_a");
    let home_b = tempfile::tempdir().expect("home_b");
    let home_c = tempfile::tempdir().expect("home_c");

    let node_a = start_zoned_node(home_a.path(), "local", "mac", true);
    let node_b = start_zoned_node(home_b.path(), "intranet", "corp", true);
    let node_c = start_zoned_node(home_c.path(), "external", "cloud", true);

    let admin_a = node_a.admin_client();
    let admin_b = node_b.admin_client();
    let admin_c = node_c.admin_client();

    activate(&admin_a, "e2e-router").await;
    activate(&admin_b, "e2e-router").await;
    activate(&admin_c, "e2e-router").await;
    activate(&admin_a, "e2e-provider").await;
    activate(&admin_b, "e2e-provider").await;
    activate(&admin_c, "e2e-provider").await;
    activate_usage_fixture(&admin_a).await;
    activate_usage_fixture(&admin_b).await;

    admin_a
        .put_settings(
            "e2e-provider",
            "default",
            &json!({
                "providers": [{
                    "id": "local_emb",
                    "endpoints": [{
                        "id": "systemone",
                        "method": "POST",
                        "path": "/v1/systemone",
                        "error_style": "openai",
                        "is_passthrough": true,
                        "aliases": ["jev", "decisions"]
                    }]
                }],
                "providers_map": {
                    "local_emb": format!("{}/local_emb", up.base_url()),
                }
            }),
        )
        .await
        .expect("node_a provider settings");

    admin_b
        .put_settings(
            "e2e-provider",
            "default",
            &json!({
                "providers": [{
                    "id": "b_sys1",
                    "endpoints": [{
                        "id": "systemone",
                        "method": "POST",
                        "path": "/v1/systemone",
                        "error_style": "openai",
                        "is_passthrough": true,
                        "aliases": ["jev", "decisions"]
                    }]
                }],
                "providers_map": {
                    "b_emb": format!("{}/b_emb", up.base_url()),
                    "b_rrk": format!("{}/b_rrk", up.base_url()),
                    "b_sys1": format!("{}/b_sys1", up.base_url()),
                    "b_chat": format!("{}/b_chat", up.base_url()),
                }
            }),
        )
        .await
        .expect("node_b provider settings");
    admin_b
        .put_router_config(&RouterConfigDto {
            routes: vec![
                RouterRouteDto {
                    name: "corp-embed".into(),
                    candidates: vec![provider_candidate(
                        "e2e-provider",
                        "b_emb",
                        "bge-corp-v2",
                        Some("embeddings"),
                    )],
                    ..RouterRouteDto::default()
                },
                RouterRouteDto {
                    name: "corp-rerank".into(),
                    candidates: vec![provider_candidate(
                        "e2e-provider",
                        "b_rrk",
                        "rerank-corp-v2",
                        Some("rerank"),
                    )],
                    ..RouterRouteDto::default()
                },
                RouterRouteDto {
                    name: "corp-sys1".into(),
                    candidates: vec![provider_candidate(
                        "e2e-provider",
                        "b_sys1",
                        "jev-corp-v2",
                        Some("systemone"),
                    )],
                    ..RouterRouteDto::default()
                },
                RouterRouteDto {
                    name: "corp-chat-only".into(),
                    candidates: vec![provider_candidate(
                        "e2e-provider",
                        "b_chat",
                        "qwen-corp",
                        Some("openai_chat"),
                    )],
                    ..RouterRouteDto::default()
                },
            ],
            aliases: BTreeMap::new(),
            default_route: None,
        })
        .await
        .expect("node_b router config");

    admin_c
        .put_settings(
            "e2e-provider",
            "default",
            &json!({
                "providers_map": {
                    "cloud": format!("{}/cloud", up.base_url()),
                }
            }),
        )
        .await
        .expect("node_c provider settings");
    admin_c
        .put_router_config(&RouterConfigDto {
            routes: vec![RouterRouteDto {
                name: "cloud-embed".into(),
                candidates: vec![provider_candidate(
                    "e2e-provider",
                    "cloud",
                    "cloud-embed-v1",
                    Some("embeddings"),
                )],
                ..RouterRouteDto::default()
            }],
            aliases: BTreeMap::new(),
            default_route: None,
        })
        .await
        .expect("node_c router config");

    let key_a = issue_api_key(&admin_a, "client-a", None).await;
    let key_b = issue_api_key(&admin_b, "peer-b", None).await;
    let key_c = issue_api_key(&admin_c, "peer-c", None).await;

    // 核对节点 B 的 /v1/federation/catalog 准确导出透传协议标签
    let cat_b = resp_json(
        http_client()
            .get(format!("{}/v1/federation/catalog", node_b.inference_url()))
            .header("authorization", format!("Bearer {key_b}"))
            .send()
            .await
            .expect("get federation catalog b"),
    )
    .await;
    let find_cat_protos = |model_id: &str| -> Vec<String> {
        cat_b["models"]
            .as_array()
            .expect("catalog models")
            .iter()
            .find(|m| m["id"] == model_id)
            .unwrap_or_else(|| panic!("missing {model_id} in catalog: {cat_b}"))["protocols"]
            .as_array()
            .expect("catalog model protocols")
            .iter()
            .filter_map(|v| v.as_str().map(str::to_string))
            .collect()
    };
    assert_eq!(find_cat_protos("corp-embed"), vec!["embeddings"]);
    assert_eq!(find_cat_protos("corp-rerank"), vec!["rerank"]);
    assert_eq!(find_cat_protos("corp-sys1"), vec!["systemone"]);

    let p_b = admin_a
        .add_peer(&peer_req(
            "corp-b",
            "内网推理节点 B",
            NetworkZone::Intranet,
            Some("corp"),
            node_b.inference_url(),
            key_b,
        ))
        .await
        .expect("add peer corp-b");
    assert_eq!(p_b.health, PeerHealth::Online);

    let p_c = admin_a
        .add_peer(&peer_req(
            "cloud-c",
            "公网节点 C",
            NetworkZone::External,
            Some("cloud"),
            node_c.inference_url(),
            key_c,
        ))
        .await
        .expect("add peer cloud-c");
    assert_eq!(p_c.health, PeerHealth::Online);

    let p_wire = admin_a
        .add_peer(&peer_req(
            "wire-peer",
            "报文探针节点",
            NetworkZone::Intranet,
            Some("corp"),
            format!("{}/wire_peer", up.base_url()),
            "zpk_wire_probe".into(),
        ))
        .await
        .expect("add wire-peer");
    assert_eq!(p_wire.health, PeerHealth::Online);

    admin_a
        .put_router_config(&RouterConfigDto {
            routes: vec![RouterRouteDto {
                name: "rag-zone-guarded".into(),
                allow_cross_zone_fallback: false,
                candidates: vec![
                    provider_candidate(
                        "e2e-provider",
                        "local_emb",
                        "local-emb-v1",
                        Some("embeddings"),
                    ),
                    peer_candidate("cloud-c", "cloud-embed", Some(false)),
                ],
                ..RouterRouteDto::default()
            }],
            aliases: BTreeMap::from([
                ("alias-embed".into(), "corp-b/corp-embed".into()),
                ("alias-rerank".into(), "corp-b/corp-rerank".into()),
                ("alias-sys1".into(), "corp-b/corp-sys1".into()),
            ]),
            default_route: None,
        })
        .await
        .expect("node_a router config");

    let inf_a = node_a.inference_url();
    let inst_a = admin_a.status().await.expect("status a").instance_id;

    // ------------------------------------------------------------------ 1. peer_id/model 与路由别名单跳转发三类透传端点
    for model_ref in ["corp-b/corp-embed", "alias-embed"] {
        let resp = post_bearer_json(
            &format!("{inf_a}/v1/embeddings"),
            &key_a,
            &json!({"model": model_ref, "input": "federated vector", "dimensions": 768}),
        )
        .await;
        assert_eq!(resp.status(), 200, "embeddings via {model_ref}");
        let body = resp_json(resp).await;
        assert_eq!(body["data"][0]["embedding"], json!([0.11, 0.22, 0.33]));
    }
    assert_eq!(up.hits("/b_emb/v1/embeddings")[0].json()["dimensions"], 768);
    assert_eq!(
        up.hits("/b_emb/v1/embeddings")[0].json()["model"],
        "bge-corp-v2"
    );

    for model_ref in ["corp-b/corp-rerank", "alias-rerank"] {
        let resp = post_bearer_json(
            &format!("{inf_a}/v1/rerank"),
            &key_a,
            &json!({"model": model_ref, "query": "fed", "documents": ["d1", "d2"], "top_n": 1}),
        )
        .await;
        assert_eq!(resp.status(), 200, "rerank via {model_ref}");
        assert_eq!(resp_json(resp).await["results"][0]["relevance_score"], 0.95);
    }

    for model_ref in ["corp-b/corp-sys1", "alias-sys1"] {
        let resp = post_bearer_json(
            &format!("{inf_a}/v1/systemone"),
            &key_a,
            &json!({
                "model": model_ref,
                "state": {"zone": "intranet"},
                "questions": [{"id": "gate", "options": ["allow", "deny"]}]
            }),
        )
        .await;
        assert_eq!(resp.status(), 200, "systemone via {model_ref}");
        assert_eq!(
            resp_json(resp).await["answers"][0]["probabilities"]["allow"],
            0.93
        );
    }

    // 校验节点 B RequestTrace 记录了入口节点 A 的 instance_id（via 链）
    let traces_b = wait_requests(&admin_b, None, 10, 6).await;
    assert!(
        traces_b.iter().any(|t| {
            t.protocol.as_deref() == Some("embeddings") && t.via == vec![inst_a.clone()]
        }),
        "Node B 应记录来自 Node A 的单跳 via 追踪: {traces_b:?}"
    );

    // 在报文层直接核验 Node A 发往对端推理面的 X-Zenpie-Hops-Remaining: 0 与 X-Zenpie-Via 头
    let wire_resp = post_bearer_json(
        &format!("{inf_a}/v1/embeddings"),
        &key_a,
        &json!({"model": "wire-peer/wire-embed", "input": "check wire headers"}),
    )
    .await;
    assert_eq!(wire_resp.status(), 200);
    let wire_hits = up.hits("/wire_peer/v1/embeddings");
    assert_eq!(wire_hits.len(), 1);
    assert_eq!(
        wire_hits[0]
            .header(federation_headers::HOPS_REMAINING)
            .as_deref(),
        Some("0"),
        "单跳联邦转发必须携带 X-Zenpie-Hops-Remaining: 0"
    );
    assert_eq!(
        wire_hits[0].header(federation_headers::VIA).as_deref(),
        Some(inst_a.as_str()),
        "单跳联邦转发必须携带入口节点 X-Zenpie-Via"
    );

    // 携带 X-Zenpie-Hops-Remaining: 0 入站时禁止再次二跳转发至对端
    let bearer_a = format!("Bearer {key_a}");
    let multi_hop = post_raw(
        &format!("{inf_a}/v1/embeddings"),
        ("authorization", &bearer_a),
        &[(federation_headers::HOPS_REMAINING, "0")],
        serde_json::to_vec(&json!({"model": "corp-b/corp-embed", "input": "second hop"}))
            .expect("serialize"),
    )
    .await;
    assert!(
        multi_hop.status().as_u16() >= 400,
        "剩余跳数为 0 时绝不允许再次向联邦节点转发"
    );

    // 对端目录仅支持 openai_chat 的模型（corp-b/corp-chat-only）绝不接受 /v1/embeddings
    let wrong_peer_proto = post_bearer_json(
        &format!("{inf_a}/v1/embeddings"),
        &key_a,
        &json!({"model": "corp-b/corp-chat-only", "input": "must not hit chat model"}),
    )
    .await;
    assert_eq!(wrong_peer_proto.status(), 404);
    assert!(up.hits("/b_chat/").is_empty());

    // ------------------------------------------------------------------ 2. 安全域门禁：未开启 allow_cross_zone_fallback 时，本机/内网透传失败绝不越界回退公网节点
    up.once(
        "POST",
        "/local_emb/v1/embeddings",
        Reply::json(502, &json!({"error": "local gpu down"})),
    );
    let blocked_resp = post_bearer_json(
        &format!("{inf_a}/v1/embeddings"),
        &key_a,
        &json!({"model": "rag-zone-guarded", "input": "confidential intranet chunk"}),
    )
    .await;
    assert!(
        blocked_resp.status().as_u16() >= 500,
        "本机候选失败且跨安全域未放行时应直接报错返回: status={}",
        blocked_resp.status()
    );
    let blocked_rid = blocked_resp
        .headers()
        .get(federation_headers::REQUEST_ID)
        .and_then(|v| v.to_str().ok())
        .expect("blocked request id")
        .to_string();
    assert!(
        up.hits("/cloud/v1/embeddings").is_empty(),
        "未开启 allow_cross_zone_fallback 时绝不得将私域透传请求泄露到公网节点 C"
    );
    let blocked_trace = wait_requests(&admin_a, Some(&blocked_rid), 5, 1)
        .await
        .into_iter()
        .next()
        .expect("blocked trace item");
    assert!(!blocked_trace.cross_zone_fallback);
    assert!(
        blocked_trace.hops.iter().any(|h| h.outcome == "blocked"),
        "跨安全域拦截必须在 RequestTrace 中留下 blocked 跳: {blocked_trace:?}"
    );

    // 显式开启 allow_cross_zone_fallback = true 后，本机失败可按预期回退至 cloud-c 并标注 cross_zone_fallback
    admin_a
        .put_router_config(&RouterConfigDto {
            routes: vec![RouterRouteDto {
                name: "rag-zone-guarded".into(),
                allow_cross_zone_fallback: true,
                candidates: vec![
                    provider_candidate(
                        "e2e-provider",
                        "local_emb",
                        "local-emb-v1",
                        Some("embeddings"),
                    ),
                    peer_candidate("cloud-c", "cloud-embed", Some(true)),
                ],
                ..RouterRouteDto::default()
            }],
            aliases: BTreeMap::new(),
            default_route: None,
        })
        .await
        .expect("enable cross zone fallback");
    up.once(
        "POST",
        "/local_emb/v1/embeddings",
        Reply::json(502, &json!({"error": "local gpu still down"})),
    );
    let allowed_resp = post_bearer_json(
        &format!("{inf_a}/v1/embeddings"),
        &key_a,
        &json!({"model": "rag-zone-guarded", "input": "public chunk"}),
    )
    .await;
    assert_eq!(allowed_resp.status(), 200);
    let allowed_rid = allowed_resp
        .headers()
        .get(federation_headers::REQUEST_ID)
        .and_then(|v| v.to_str().ok())
        .expect("allowed request id")
        .to_string();
    assert_eq!(
        resp_json(allowed_resp).await["data"][0]["embedding"],
        json!([0.99, -0.99])
    );
    let allowed_trace = wait_requests(&admin_a, Some(&allowed_rid), 5, 1)
        .await
        .into_iter()
        .next()
        .expect("allowed trace item");
    assert!(allowed_trace.cross_zone_fallback);
}
