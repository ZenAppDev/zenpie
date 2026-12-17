//! `E2E-PASS-003`：密钥池轮换、跨候选故障切换、全失败原样错误透传与非流式 JSON 遥测回填。

use std::collections::BTreeMap;
use std::time::Duration;

use axum::body::Bytes;
use serde_json::{Value, json};
use zenpie_api::{AddPoolKeyRequest, RouterConfigDto, RouterRouteDto, federation_headers};
use zenpie_e2e::daemon::{Daemon, DaemonOptions};
use zenpie_e2e::upstream::{Reply, Upstream};
use zenpie_host::Slot;

use crate::{
    activate, activate_usage_fixture, install_gateway_plugin, install_usage_fixture, issue_api_key,
    post_bearer_json, provider_candidate, resp_json, wait_requests,
};

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn e2e_pass_003_keypool_rotation_cross_candidate_failover_and_telemetry_backfill() {
    let up = Upstream::start().await;
    let home = tempfile::tempdir().expect("home");
    install_gateway_plugin(home.path(), "e2e-router", Slot::Router, false);
    install_gateway_plugin(home.path(), "e2e-provider", Slot::Provider, true);
    install_usage_fixture(home.path());

    let d = Daemon::start(home.path(), &DaemonOptions::default());
    let admin = d.admin_client();
    activate(&admin, "e2e-router").await;
    activate(&admin, "e2e-provider").await;
    activate_usage_fixture(&admin).await;

    admin
        .put_settings(
            "e2e-provider",
            "default",
            &json!({
                "use_keypool": true,
                "providers": [{
                    "id": "primary",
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
                    "primary": format!("{}/primary", up.base_url()),
                    "backup": format!("{}/backup", up.base_url()),
                    "cohere": format!("{}/cohere", up.base_url()),
                }
            }),
        )
        .await
        .expect("provider settings");

    for pool in ["primary", "backup", "cohere"] {
        let _: Value = admin
            .put(
                &format!("/api/v1/keypools/e2e-provider/{pool}/strategy"),
                &json!({"strategy": "failover"}),
            )
            .await
            .expect("pool strategy");
    }
    for (pool, secret, priority) in [
        ("primary", "sk-prim-key-1", 1),
        ("primary", "sk-prim-key-2", 2),
        ("backup", "sk-back-key-1", 1),
        ("cohere", "sk-cohere-key-1", 1),
    ] {
        admin
            .add_pool_key(
                "e2e-provider",
                pool,
                &AddPoolKeyRequest {
                    label: secret.into(),
                    secret: secret.into(),
                    weight: 1,
                    priority,
                },
            )
            .await
            .expect("add pool key");
    }

    admin
        .put_router_config(&RouterConfigDto {
            routes: vec![
                RouterRouteDto {
                    name: "embed-ha".into(),
                    strategy: "failover".into(),
                    candidates: vec![
                        provider_candidate(
                            "e2e-provider",
                            "primary",
                            "emb-primary",
                            Some("embeddings"),
                        ),
                        provider_candidate(
                            "e2e-provider",
                            "backup",
                            "emb-backup",
                            Some("embeddings"),
                        ),
                    ],
                    ..RouterRouteDto::default()
                },
                RouterRouteDto {
                    name: "rerank-ha".into(),
                    strategy: "failover".into(),
                    candidates: vec![
                        provider_candidate(
                            "e2e-provider",
                            "primary",
                            "rrk-primary",
                            Some("rerank"),
                        ),
                        provider_candidate("e2e-provider", "cohere", "rerank-v3.5", Some("rerank")),
                    ],
                    ..RouterRouteDto::default()
                },
                RouterRouteDto {
                    name: "sys1-ha".into(),
                    strategy: "failover".into(),
                    candidates: vec![
                        provider_candidate(
                            "e2e-provider",
                            "primary",
                            "sys1-primary",
                            Some("systemone"),
                        ),
                        provider_candidate(
                            "e2e-provider",
                            "backup",
                            "sys1-backup",
                            Some("systemone"),
                        ),
                    ],
                    ..RouterRouteDto::default()
                },
            ],
            aliases: BTreeMap::new(),
            default_route: None,
            ..RouterConfigDto::default()
        })
        .await
        .expect("put router config");

    let key = issue_api_key(&admin, "pass-003", Some("rag-worker")).await;
    let inf = d.inference_url();

    // ------------------------------------------------------------------ 1. Embeddings 主候选 429 -> 自动切换备选候选成功 + OpenAI prompt_tokens 遥测
    up.once(
        "POST",
        "/primary/v1/embeddings",
        Reply::json(
            429,
            &json!({"error": {"code": "insufficient_quota", "message": "quota exceeded"}}),
        )
        .header("retry-after", "60"),
    );
    up.once(
        "POST",
        "/backup/v1/embeddings",
        Reply::json(
            200,
            &json!({
                "object": "list",
                "model": "text-embedding-3-small-2026",
                "data": [{"index": 0, "embedding": [0.25, -0.75]}],
                "usage": {"prompt_tokens": 42, "total_tokens": 42}
            }),
        ),
    );
    let r1 = post_bearer_json(
        &format!("{inf}/v1/embeddings"),
        &key,
        &json!({"model": "embed-ha", "input": "failover test"}),
    )
    .await;
    assert_eq!(r1.status(), 200);
    let rid_1 = r1
        .headers()
        .get(federation_headers::REQUEST_ID)
        .and_then(|v| v.to_str().ok())
        .expect("x-zenpie-request-id")
        .to_string();
    let b1 = resp_json(r1).await;
    assert_eq!(b1["data"][0]["embedding"], json!([0.25, -0.75]));

    // ------------------------------------------------------------------ 2. 主池 Key 1 冷却期间再次调用：KeyPool 自动轮换至 Key 2 + usage.total_tokens 回退遥测
    up.once(
        "POST",
        "/primary/v1/embeddings",
        Reply::json(
            200,
            &json!({
                "object": "list",
                "model": "voyage-code-3-served",
                "data": [{"index": 0, "embedding": [0.5, 0.5]}],
                "usage": {"total_tokens": 77}
            }),
        ),
    );
    let r2 = post_bearer_json(
        &format!("{inf}/v1/embeddings"),
        &key,
        &json!({"model": "embed-ha", "input": "keypool rotation test"}),
    )
    .await;
    assert_eq!(r2.status(), 200);
    let rid_2 = r2
        .headers()
        .get(federation_headers::REQUEST_ID)
        .and_then(|v| v.to_str().ok())
        .expect("x-zenpie-request-id")
        .to_string();
    let _ = resp_json(r2).await;

    let prim_emb_hits = up.hits("/primary/v1/embeddings");
    assert_eq!(prim_emb_hits.len(), 2);
    assert_eq!(
        prim_emb_hits[0].header("authorization").as_deref(),
        Some("Bearer sk-prim-key-1")
    );
    assert_eq!(
        prim_emb_hits[1].header("authorization").as_deref(),
        Some("Bearer sk-prim-key-2"),
        "主 Key 429 冷却后 KeyPool 应自动轮换至备用 Key"
    );
    assert_eq!(
        up.hits("/backup/v1/embeddings")[0]
            .header("authorization")
            .as_deref(),
        Some("Bearer sk-back-key-1")
    );

    // ------------------------------------------------------------------ 3. Rerank 主候选持续 502（覆盖 2 次瞬态重试，且不拉黑健康 Key）-> 自动切换 Cohere 备选候选 + meta.tokens.input_tokens 遥测
    for _ in 0..3 {
        up.once(
            "POST",
            "/primary/v1/rerank",
            Reply::json(502, &json!({"error": "upstream bad gateway"})),
        );
    }
    up.once(
        "POST",
        "/cohere/v1/rerank",
        Reply::json(
            200,
            &json!({
                "id": "cohere-rrk-1",
                "model": "rerank-english-v3.5",
                "results": [{"index": 0, "relevance_score": 0.972}],
                "meta": {
                    "api_version": {"version": "2"},
                    "tokens": {"input_tokens": 128}
                }
            }),
        ),
    );
    let r3 = post_bearer_json(
        &format!("{inf}/v1/rerank"),
        &key,
        &json!({"model": "rerank-ha", "query": "rust", "documents": ["pure rust"]}),
    )
    .await;
    assert_eq!(r3.status(), 200);
    let rid_3 = r3
        .headers()
        .get(federation_headers::REQUEST_ID)
        .and_then(|v| v.to_str().ok())
        .expect("x-zenpie-request-id")
        .to_string();
    let b3 = resp_json(r3).await;
    assert_eq!(b3["results"][0]["relevance_score"], json!(0.972));

    // ------------------------------------------------------------------ 4. SystemOne：主池 Key 2 也确认额度耗尽 429 后，自动故障切换至 backup 并回填遥测
    up.once(
        "POST",
        "/primary/v1/systemone",
        Reply::json(
            429,
            &json!({"error": {"code": "insufficient_quota", "message": "quota exceeded"}}),
        )
        .header("retry-after", "60"),
    );
    up.once(
        "POST",
        "/backup/v1/systemone",
        Reply::json(
            200,
            &json!({
                "model": "jev-served-2026",
                "answers": [{"id": "pick", "probabilities": {"a": 0.7, "b": 0.3}}],
                "usage": {"prompt_tokens": 19, "completion_tokens": 3, "total_tokens": 22}
            }),
        ),
    );
    let r4 = post_bearer_json(
        &format!("{inf}/v1/systemone"),
        &key,
        &json!({
            "model": "sys1-ha",
            "state": {"k": "v"},
            "questions": [{"id": "pick", "options": ["a", "b"]}]
        }),
    )
    .await;
    assert_eq!(r4.status(), 200);
    let rid_4 = r4
        .headers()
        .get(federation_headers::REQUEST_ID)
        .and_then(|v| v.to_str().ok())
        .expect("x-zenpie-request-id")
        .to_string();
    let _ = resp_json(r4).await;

    // 推进网关时钟 65s 使 primary 池两把 Key 结束冷却恢复，后续验证两个候选同时在途报错的全失败原样透传
    d.advance_clock(Duration::from_secs(65)).await;

    // ------------------------------------------------------------------ 5. 全部候选失败：原样透传最后一次上游非 2xx 状态码与错误体字节
    let raw_last_err = Bytes::from_static(
        br#"{"code":"rerank_cluster_overloaded","detail":"all gpu workers busy","retry_ms":1500}"#,
    );
    for _ in 0..3 {
        up.once(
            "POST",
            "/primary/v1/rerank",
            Reply::json(502, &json!({"stage": "primary_502"})),
        );
        up.once(
            "POST",
            "/cohere/v1/rerank",
            Reply {
                status: 503,
                headers: vec![("content-type".into(), "application/json".into())],
                chunks: vec![raw_last_err.clone()],
                delay: Duration::ZERO,
                head_delay: Duration::ZERO,
            },
        );
    }
    let r_all_fail = post_bearer_json(
        &format!("{inf}/v1/rerank"),
        &key,
        &json!({"model": "rerank-ha", "query": "overload", "documents": ["d1"]}),
    )
    .await;
    assert_eq!(r_all_fail.status(), 503);
    let err_bytes = r_all_fail.bytes().await.expect("all fail bytes");
    assert_eq!(
        err_bytes, raw_last_err,
        "全部候选失败时必须原样透传最后一次上游非 2xx 错误体字节"
    );

    // ------------------------------------------------------------------ 6. 校验 GET /api/v1/requests 中的 RequestTrace 精确回填
    let t1 = wait_requests(&admin, Some(&rid_1), 5, 1)
        .await
        .into_iter()
        .next()
        .expect("trace 1 item");
    assert_eq!(t1.protocol.as_deref(), Some("embeddings"));
    assert_eq!(
        t1.served_model.as_deref(),
        Some("text-embedding-3-small-2026")
    );
    assert_eq!(t1.input_tokens, Some(42));
    assert_eq!(t1.hops.len(), 2);
    assert_eq!(t1.hops[0].status, Some(429));
    assert_eq!(t1.hops[1].status, Some(200));

    let t2 = wait_requests(&admin, Some(&rid_2), 5, 1)
        .await
        .into_iter()
        .next()
        .expect("trace 2 item");
    assert_eq!(t2.protocol.as_deref(), Some("embeddings"));
    assert_eq!(t2.served_model.as_deref(), Some("voyage-code-3-served"));
    assert_eq!(
        t2.input_tokens,
        Some(77),
        "仅返回 usage.total_tokens 时应回退记入 input_tokens"
    );

    let t3 = wait_requests(&admin, Some(&rid_3), 5, 1)
        .await
        .into_iter()
        .next()
        .expect("trace 3 item");
    assert_eq!(t3.protocol.as_deref(), Some("rerank"));
    assert_eq!(t3.served_model.as_deref(), Some("rerank-english-v3.5"));
    assert_eq!(
        t3.input_tokens,
        Some(128),
        "Rerank 应支持读取 Cohere meta.tokens.input_tokens"
    );
    assert_eq!(t3.hops.len(), 2);
    assert_eq!(t3.hops[0].status, Some(502));
    assert_eq!(t3.hops[1].status, Some(200));

    let t4 = wait_requests(&admin, Some(&rid_4), 5, 1)
        .await
        .into_iter()
        .next()
        .expect("trace 4 item");
    assert_eq!(t4.protocol.as_deref(), Some("systemone"));
    assert_eq!(t4.served_model.as_deref(), Some("jev-served-2026"));
    assert_eq!(t4.input_tokens, Some(19));
    assert_eq!(t4.output_tokens, Some(3));
}
