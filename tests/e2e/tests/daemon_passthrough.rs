//! Layer B/C（`daemon` + `desktop`）：非对话推理协议（`embeddings`、`rerank`、`systemone`）
//! 同协议透传端到端验收（`docs/architecture/12-protocol-translation.md`，`E2E-PASS-001`..`005`）。
//!
//! 全部基于真实 `zenpie serve` 进程 + 随机 `127.0.0.1:0` 双端口 + 本地 `axum` Fake 上游 +
//! 仓内真实编译的 Core Wasm 夹具（`GuestVariant::Gateway` / `GuestVariant::Protocol` / `GuestVariant::Local`）：
//! 零公网请求、零宿主真实用户目录污染。

#![forbid(unsafe_code)]

mod daemon_passthrough {
    mod discovery_sync;
    mod failover;
    mod federation;
}

use std::collections::BTreeMap;
use std::path::Path;

use serde_json::{Value, json};
use zenpie_api::{
    ModelPolicyDto, NewKeyRequest, RouterCandidateDto, RouterConfigDto, RouterRouteDto,
};
use zenpie_desktop::client::AdminClient;
use zenpie_e2e::daemon::{Daemon, DaemonOptions, http_client};
use zenpie_e2e::upstream::{Reply, Upstream};
use zenpie_e2e::{GuestVariant, PluginSpec, guest_wasm};
use zenpie_host::Slot;

pub(crate) async fn resp_json(resp: reqwest::Response) -> Value {
    let bytes = resp.bytes().await.expect("response bytes");
    serde_json::from_slice(&bytes)
        .unwrap_or_else(|e| panic!("invalid json `{}`: {e}", String::from_utf8_lossy(&bytes)))
}

pub(crate) fn install_gateway_plugin(home: &Path, id: &str, slot: Slot, allow_local_http: bool) {
    let plugins_dir = home.join("data/plugins");
    std::fs::create_dir_all(&plugins_dir).expect("mkdir plugins");
    let mut spec = PluginSpec::new(id, slot);
    spec.activation = zenpie_host::Activation::Eager;
    spec.capabilities.storage = true;
    if allow_local_http {
        spec.capabilities.http_allow_hosts = vec!["127.0.0.1".into()];
    }
    spec.custom_entry_bytes = Some(guest_wasm(GuestVariant::Gateway).to_vec());
    spec.write_to_dir(&plugins_dir.join(id));
}

pub(crate) fn install_protocol_plugin(home: &Path, id: &str) {
    let plugins_dir = home.join("data/plugins");
    std::fs::create_dir_all(&plugins_dir).expect("mkdir plugins");
    let mut spec = PluginSpec::new(id, Slot::Protocol);
    spec.activation = zenpie_host::Activation::Eager;
    spec.custom_entry_bytes = Some(guest_wasm(GuestVariant::Protocol).to_vec());
    spec.write_to_dir(&plugins_dir.join(id));
}

pub(crate) async fn activate(admin: &AdminClient, id: &str) {
    admin.enable(id).await.expect("enable plugin");
    let sha = admin
        .plugins()
        .await
        .expect("list plugins")
        .into_iter()
        .find(|p| p.id == id)
        .and_then(|p| p.sha256)
        .expect("plugin sha256");
    admin.confirm(id, &sha).await.expect("confirm plugin");
}

pub(crate) fn install_usage_fixture(home: &Path) {
    install_gateway_plugin(home, "fixture-usage", Slot::Observer, false);
}

pub(crate) async fn activate_usage_fixture(admin: &AdminClient) {
    activate(admin, "fixture-usage").await;
    admin
        .put_settings(
            "fixture-usage",
            "default",
            &json!({"mode": "usage_recorder"}),
        )
        .await
        .expect("usage fixture settings");
}

pub(crate) async fn wait_requests(
    admin: &AdminClient,
    req_id: Option<&str>,
    limit: usize,
    min_len: usize,
) -> Vec<zenpie_api::RequestTrace> {
    let mut last = Vec::new();
    for _ in 0..80 {
        let _: Value = admin
            .post("/api/v1/observers/fixture-usage/flush", &json!({}))
            .await
            .expect("flush usage fixture");
        last = admin.requests(req_id, limit).await.expect("request traces");
        if last.len() >= min_len {
            return last;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    last
}

pub(crate) async fn issue_api_key(admin: &AdminClient, label: &str, agent: Option<&str>) -> String {
    admin
        .add_api_key(&NewKeyRequest {
            label: label.into(),
            agent: agent.map(str::to_string),
            ..NewKeyRequest::default()
        })
        .await
        .expect("issue api key")
        .secret
}

pub(crate) async fn post_raw(
    url: &str,
    auth_header: (&str, &str),
    extra_headers: &[(&str, &str)],
    raw_body: Vec<u8>,
) -> reqwest::Response {
    let mut req = http_client()
        .post(url)
        .header(auth_header.0, auth_header.1)
        .header("content-type", "application/json");
    for (k, v) in extra_headers {
        req = req.header(*k, *v);
    }
    req.body(raw_body).send().await.expect("send http request")
}

pub(crate) async fn post_bearer_json(url: &str, key: &str, body: &Value) -> reqwest::Response {
    let bearer = format!("Bearer {key}");
    post_raw(
        url,
        ("authorization", &bearer),
        &[],
        serde_json::to_vec(body).expect("serialize request json"),
    )
    .await
}

pub(crate) fn provider_candidate(
    plugin: &str,
    provider: &str,
    model: &str,
    protocol: Option<&str>,
) -> RouterCandidateDto {
    RouterCandidateDto {
        target: Some("provider".into()),
        plugin: Some(plugin.into()),
        provider: Some(provider.into()),
        model: model.into(),
        protocol: protocol.map(str::to_string),
        ..RouterCandidateDto::default()
    }
}

/// E2E-PASS-001: 三端点同协议直通与零字段污染（同名零重序列化字节/浮点无损快路径、别名仅改写 `model`、禁注入 `reasoning_effort`、`Slot::Protocol` 零调用）。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn e2e_pass_001_three_endpoint_same_protocol_passthrough_and_zero_field_pollution() {
    let up = Upstream::start().await;
    up.always(
        "POST",
        "/emb/v1/embeddings",
        Reply::json(
            200,
            &json!({
                "object": "list",
                "model": "text-embedding-3-large",
                "data": [{"object": "embedding", "index": 0, "embedding": [0.125, -0.375, 0.875]}],
                "usage": {"prompt_tokens": 12, "total_tokens": 12}
            }),
        ),
    );
    up.always(
        "POST",
        "/rrk/v1/rerank",
        Reply::json(
            200,
            &json!({
                "id": "rerank-resp-1",
                "results": [
                    {"index": 1, "relevance_score": 0.991, "document": {"text": "pure rust wasmi"}},
                    {"index": 0, "relevance_score": 0.104, "document": {"text": "c++ build"}}
                ],
                "meta": {"tokens": {"input_tokens": 27}}
            }),
        ),
    );
    up.always(
        "POST",
        "/sys1/v1/systemone",
        Reply::json(
            200,
            &json!({
                "model": "jev-judge-v1",
                "answers": [
                    {"id": "route_tier", "probabilities": {"fast": 0.82, "deep": 0.18}}
                ],
                "usage": {"prompt_tokens": 31, "completion_tokens": 4, "total_tokens": 35}
            }),
        ),
    );

    let home = tempfile::tempdir().expect("home");
    install_gateway_plugin(home.path(), "e2e-router", Slot::Router, false);
    install_gateway_plugin(home.path(), "e2e-provider", Slot::Provider, true);
    install_protocol_plugin(home.path(), "e2e-protocol");
    install_usage_fixture(home.path());

    let d = Daemon::start(home.path(), &DaemonOptions::default());
    let admin = d.admin_client();
    activate(&admin, "e2e-router").await;
    activate(&admin, "e2e-provider").await;
    activate(&admin, "e2e-protocol").await;
    activate_usage_fixture(&admin).await;

    admin
        .put_settings(
            "e2e-provider",
            "default",
            &json!({
                "providers_map": {
                    "emb": format!("{}/emb", up.base_url()),
                    "rrk": format!("{}/rrk", up.base_url()),
                    "sys1": format!("{}/sys1", up.base_url()),
                }
            }),
        )
        .await
        .expect("provider settings");

    // 同时配置：
    // 1) 同名直通路由（eff_model == model -> 触发零重序列化快路径）；
    // 2) 逻辑别名路由（eff_model != model -> 触发仅改写顶层 model 字段），并验证协议别名归一化。
    admin
        .put_router_config(&RouterConfigDto {
            routes: vec![
                RouterRouteDto {
                    name: "text-embedding-3-large".into(),
                    candidates: vec![provider_candidate(
                        "e2e-provider",
                        "emb",
                        "text-embedding-3-large",
                        Some("embeddings"),
                    )],
                    ..RouterRouteDto::default()
                },
                RouterRouteDto {
                    name: "corp-embed".into(),
                    candidates: vec![provider_candidate(
                        "e2e-provider",
                        "emb",
                        "upstream-embed-pro",
                        Some("openai_embeddings"),
                    )],
                    ..RouterRouteDto::default()
                },
                RouterRouteDto {
                    name: "rerank-v3.5".into(),
                    candidates: vec![provider_candidate(
                        "e2e-provider",
                        "rrk",
                        "rerank-v3.5",
                        Some("rerank"),
                    )],
                    ..RouterRouteDto::default()
                },
                RouterRouteDto {
                    name: "corp-rerank".into(),
                    candidates: vec![provider_candidate(
                        "e2e-provider",
                        "rrk",
                        "upstream-rerank-pro",
                        Some("cohere_rerank"),
                    )],
                    ..RouterRouteDto::default()
                },
                RouterRouteDto {
                    name: "jev-judge-v1".into(),
                    candidates: vec![provider_candidate(
                        "e2e-provider",
                        "sys1",
                        "jev-judge-v1",
                        Some("systemone"),
                    )],
                    ..RouterRouteDto::default()
                },
                RouterRouteDto {
                    name: "corp-judge".into(),
                    candidates: vec![provider_candidate(
                        "e2e-provider",
                        "sys1",
                        "upstream-jev-pro",
                        Some("decisions"),
                    )],
                    ..RouterRouteDto::default()
                },
            ],
            aliases: BTreeMap::new(),
            default_route: None,
            ..RouterConfigDto::default()
        })
        .await
        .expect("put router config");

    // 开启全局 Agent 默认 reasoning_effort = "high"（透传协议绝不注入 reasoning_effort / thinking）
    admin
        .put_model_policy(&ModelPolicyDto {
            per_agent_reasoning_effort: BTreeMap::from([("rag-agent".into(), "high".into())]),
            ..ModelPolicyDto::default()
        })
        .await
        .expect("put model policy");

    let key = issue_api_key(&admin, "pass-001", Some("rag-agent")).await;
    let bearer = format!("Bearer {key}");
    let inf = d.inference_url();

    // ------------------------------------------------------------------ 1. 同名零重序列化快路径（字节与浮点表示逐字节无损）
    // 刻意放入特殊空白、键序与高精度科学计数法浮点字面量：一旦经过 JSON 重序列化，字节序列必然变化。
    let raw_emb = br#"{  "model" : "text-embedding-3-large" , "input" : ["zenpie", "wasmi"] , "dimensions" : 1024 , "encoding_format" : "float" , "user" : "idx-worker" , "vendor_scale" : 1.0000000000000002e-5 }"#.to_vec();
    let r_emb_fast = post_raw(
        &format!("{inf}/v1/embeddings"),
        ("authorization", &bearer),
        &[],
        raw_emb.clone(),
    )
    .await;
    assert_eq!(r_emb_fast.status(), 200);
    let b_emb_fast = resp_json(r_emb_fast).await;
    assert_eq!(
        b_emb_fast["data"][0]["embedding"],
        json!([0.125, -0.375, 0.875])
    );

    let raw_rrk = br#"{ "model": "rerank-v3.5",  "query" : "zero c wasm" , "documents" : [{"text":"c++ build"},{"text":"pure rust wasmi"}], "top_n" : 2, "return_documents": true, "rank_fields": ["text"], "max_chunks_per_doc": 4, "score_floor": 0.10000000000000009 }"#.to_vec();
    let r_rrk_fast = post_raw(
        &format!("{inf}/v1/rerank"),
        ("authorization", &bearer),
        &[],
        raw_rrk.clone(),
    )
    .await;
    assert_eq!(r_rrk_fast.status(), 200);
    let b_rrk_fast = resp_json(r_rrk_fast).await;
    assert_eq!(b_rrk_fast["results"][0]["relevance_score"], json!(0.991));

    // 同时验证 x-api-key 入站鉴权在 /v1/systemone 上可用
    let raw_sys1 = br#"{ "model" : "jev-judge-v1" , "state" : {"turn": 3, "prior": 7.5000e-1} , "questions" : [{"id": "route_tier", "options": ["fast", "deep"]}] }"#.to_vec();
    let r_sys1_fast = post_raw(
        &format!("{inf}/v1/systemone"),
        ("x-api-key", &key),
        &[],
        raw_sys1.clone(),
    )
    .await;
    assert_eq!(r_sys1_fast.status(), 200);
    let b_sys1_fast = resp_json(r_sys1_fast).await;
    assert_eq!(
        b_sys1_fast["answers"][0]["probabilities"]["fast"],
        json!(0.82)
    );

    let emb_hits = up.hits("/emb/v1/embeddings");
    assert_eq!(emb_hits.len(), 1);
    assert_eq!(
        emb_hits[0].body.as_ref(),
        raw_emb.as_slice(),
        "同名直通快路径必须逐字节零重序列化透传（保留原始空白、键序与浮点字面量）"
    );
    assert!(emb_hits[0].json().get("reasoning_effort").is_none());
    assert!(emb_hits[0].json().get("thinking").is_none());

    let rrk_hits = up.hits("/rrk/v1/rerank");
    assert_eq!(rrk_hits.len(), 1);
    assert_eq!(
        rrk_hits[0].body.as_ref(),
        raw_rrk.as_slice(),
        "rerank 同名直通快路径必须逐字节零重序列化透传"
    );
    assert!(rrk_hits[0].json().get("reasoning_effort").is_none());

    let sys1_hits = up.hits("/sys1/v1/systemone");
    assert_eq!(sys1_hits.len(), 1);
    assert_eq!(
        sys1_hits[0].body.as_ref(),
        raw_sys1.as_slice(),
        "systemone 同名直通快路径必须逐字节零重序列化透传"
    );
    assert!(sys1_hits[0].json().get("reasoning_effort").is_none());

    // ------------------------------------------------------------------ 2. 逻辑别名仅改写顶层 model 字段，保留全部厂商扩展字段且零污染
    let r_emb_alias = post_bearer_json(
        &format!("{inf}/v1/embeddings"),
        &key,
        &json!({
            "model": "corp-embed",
            "input": [[101, 2054, 102]],
            "dimensions": 512,
            "encoding_format": "base64",
            "user": "rag-pipeline",
            "input_type": "query"
        }),
    )
    .await;
    assert_eq!(r_emb_alias.status(), 200);

    let r_rrk_alias = post_bearer_json(
        &format!("{inf}/v1/rerank"),
        &key,
        &json!({
            "model": "corp-rerank",
            "query": "protocol isolation",
            "documents": ["doc-a", "doc-b", "doc-c"],
            "top_n": 1,
            "return_documents": false,
            "max_chunks_per_doc": 8
        }),
    )
    .await;
    assert_eq!(r_rrk_alias.status(), 200);

    let r_sys1_alias = post_bearer_json(
        &format!("{inf}/v1/systemone"),
        &key,
        &json!({
            "model": "corp-judge",
            "state": {"repo": "zenpie", "diff_lines": 120},
            "questions": [
                {"id": "needs_deep_review", "options": ["yes", "no"]}
            ],
            "temperature": 0.0
        }),
    )
    .await;
    assert_eq!(r_sys1_alias.status(), 200);

    let emb_alias_json = up.hits("/emb/v1/embeddings")[1].json();
    assert_eq!(emb_alias_json["model"], "upstream-embed-pro");
    assert_eq!(emb_alias_json["input"], json!([[101, 2054, 102]]));
    assert_eq!(emb_alias_json["dimensions"], 512);
    assert_eq!(emb_alias_json["encoding_format"], "base64");
    assert_eq!(emb_alias_json["user"], "rag-pipeline");
    assert_eq!(emb_alias_json["input_type"], "query");
    assert!(emb_alias_json.get("reasoning_effort").is_none());
    assert!(emb_alias_json.get("thinking").is_none());

    let rrk_alias_json = up.hits("/rrk/v1/rerank")[1].json();
    assert_eq!(rrk_alias_json["model"], "upstream-rerank-pro");
    assert_eq!(rrk_alias_json["query"], "protocol isolation");
    assert_eq!(
        rrk_alias_json["documents"],
        json!(["doc-a", "doc-b", "doc-c"])
    );
    assert_eq!(rrk_alias_json["top_n"], 1);
    assert_eq!(rrk_alias_json["return_documents"], false);
    assert_eq!(rrk_alias_json["max_chunks_per_doc"], 8);
    assert!(rrk_alias_json.get("reasoning_effort").is_none());

    let sys1_alias_json = up.hits("/sys1/v1/systemone")[1].json();
    assert_eq!(sys1_alias_json["model"], "upstream-jev-pro");
    assert_eq!(
        sys1_alias_json["state"],
        json!({"repo": "zenpie", "diff_lines": 120})
    );
    assert_eq!(
        sys1_alias_json["questions"],
        json!([{"id": "needs_deep_review", "options": ["yes", "no"]}])
    );
    assert_eq!(sys1_alias_json["temperature"], json!(0.0));
    assert!(sys1_alias_json.get("reasoning_effort").is_none());

    // ------------------------------------------------------------------ 3. Slot::Protocol 转换计数恒为 0，RequestTrace 不记录转换或思考强度
    let proto_st = admin.protocol().await.expect("protocol status");
    assert_eq!(proto_st.active_plugin.as_deref(), Some("e2e-protocol"));
    assert_eq!(
        proto_st.translations_ok, 0,
        "透传协议绝不查询或调用 Slot::Protocol"
    );
    assert_eq!(proto_st.translations_failed, 0);

    let traces = wait_requests(&admin, None, 10, 6).await;
    assert_eq!(traces.len(), 6);
    for t in &traces {
        assert!(
            t.reasoning_effort.is_none(),
            "透传请求追踪不应记录 reasoning_effort: {t:?}"
        );
        assert!(
            t.hops.iter().all(|h| !h.translated),
            "透传请求跳 translated 必须恒为 false: {t:?}"
        );
    }
}

/// E2E-PASS-002: 跨协议严格隔离、`default_route` 防串台、`/v1beta/models` 纯透传零暴露，以及外部 `router` 异协议候选跳过与禁摘要重入。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn e2e_pass_002_strict_cross_protocol_isolation_and_default_route_anti_crosstalk() {
    let up = Upstream::start().await;
    up.always(
        "POST",
        "/oa/v1/chat/completions",
        Reply::json(
            200,
            &json!({
                "id": "chatcmpl-1",
                "object": "chat.completion",
                "model": "gpt-chat",
                "choices": [{"index": 0, "message": {"role": "assistant", "content": "hi"}, "finish_reason": "stop"}]
            }),
        ),
    );
    up.always(
        "POST",
        "/ant/v1/messages",
        Reply::json(
            200,
            &json!({
                "id": "msg-1",
                "type": "message",
                "role": "assistant",
                "model": "claude-chat",
                "content": [{"type": "text", "text": "hi"}],
                "stop_reason": "end_turn",
                "usage": {"input_tokens": 5, "output_tokens": 2}
            }),
        ),
    );

    let home = tempfile::tempdir().expect("home");
    install_gateway_plugin(home.path(), "e2e-provider", Slot::Provider, true);
    install_gateway_plugin(home.path(), "ext-router", Slot::Router, true);
    install_protocol_plugin(home.path(), "e2e-protocol");

    let d = Daemon::start(home.path(), &DaemonOptions::default());
    let admin = d.admin_client();
    activate(&admin, "ext-router").await;
    activate(&admin, "e2e-provider").await;
    activate(&admin, "e2e-protocol").await;

    admin
        .put_settings(
            "e2e-provider",
            "default",
            &json!({
                "providers_map": {
                    "oa": format!("{}/oa", up.base_url()),
                    "ant": format!("{}/ant", up.base_url()),
                    "emb": format!("{}/emb", up.base_url()),
                    "rrk": format!("{}/rrk", up.base_url()),
                    "sys1": format!("{}/sys1", up.base_url()),
                }
            }),
        )
        .await
        .expect("provider settings");

    // 内置路由：default_route 指向聊天模型 chat-default（含无协议标签的 legacy 默认 openai_chat 候选与 anthropic 候选），
    // 并注册三个纯透传路由 only-embed / only-rerank / only-sys1。
    admin
        .put_router_config(&RouterConfigDto {
            routes: vec![
                RouterRouteDto {
                    name: "chat-default".into(),
                    candidates: vec![
                        provider_candidate("e2e-provider", "oa", "gpt-chat", None),
                        provider_candidate("e2e-provider", "ant", "claude-chat", Some("anthropic")),
                    ],
                    ..RouterRouteDto::default()
                },
                RouterRouteDto {
                    name: "only-embed".into(),
                    candidates: vec![provider_candidate(
                        "e2e-provider",
                        "emb",
                        "bge-large",
                        Some("embeddings"),
                    )],
                    ..RouterRouteDto::default()
                },
                RouterRouteDto {
                    name: "only-rerank".into(),
                    candidates: vec![provider_candidate(
                        "e2e-provider",
                        "rrk",
                        "bge-reranker",
                        Some("rerank"),
                    )],
                    ..RouterRouteDto::default()
                },
                RouterRouteDto {
                    name: "only-sys1".into(),
                    candidates: vec![provider_candidate(
                        "e2e-provider",
                        "sys1",
                        "jev-small",
                        Some("systemone"),
                    )],
                    ..RouterRouteDto::default()
                },
            ],
            aliases: BTreeMap::new(),
            default_route: Some("chat-default".into()),
            ..RouterConfigDto::default()
        })
        .await
        .expect("put router config");

    let key = issue_api_key(&admin, "pass-002", None).await;
    let inf = d.inference_url();

    // 0. 确认聊天请求本身命中 default_route 正常工作
    let chat_ok = post_bearer_json(
        &format!("{inf}/v1/chat/completions"),
        &key,
        &json!({"model": "unregistered-chat-alias", "messages": [{"role": "user", "content": "ping"}]}),
    )
    .await;
    assert_eq!(chat_ok.status(), 200);

    // 1. 向对话模型（chat-default）或未注册模型发送三类透传请求：绝不误触发 default_route 或跨协议转换，一律 404 model_not_found
    for (endpoint, sample_payload) in [
        ("/v1/embeddings", json!({"input": "hello world"})),
        (
            "/v1/rerank",
            json!({"query": "q", "documents": ["d1", "d2"]}),
        ),
        (
            "/v1/systemone",
            json!({"state": {}, "questions": [{"id": "q1", "options": ["a", "b"]}]}),
        ),
    ] {
        for target_model in ["chat-default", "unregistered-model-xyz"] {
            let mut body = sample_payload.clone();
            body["model"] = Value::String(target_model.into());
            let resp = post_bearer_json(&format!("{inf}{endpoint}"), &key, &body).await;
            assert_eq!(
                resp.status(),
                404,
                "{endpoint} targeting {target_model} must return 404"
            );
            let err_json = resp_json(resp).await;
            assert_eq!(
                err_json["error"]["code"], "model_not_found",
                "{endpoint} targeting {target_model} error={err_json}"
            );
        }
    }

    // 透传协议之间也严格隔离（如向 rerank 模型发 embeddings 请求必须 404）
    let cross_pass = post_bearer_json(
        &format!("{inf}/v1/embeddings"),
        &key,
        &json!({"model": "only-rerank", "input": "cross passthrough"}),
    )
    .await;
    assert_eq!(cross_pass.status(), 404);
    assert_eq!(
        resp_json(cross_pass).await["error"]["code"],
        "model_not_found"
    );

    // 2. 向纯透传模型发送 /v1/chat/completions（以及 /v1/responses、/v1/messages）同样返回 404
    for pure_model in ["only-embed", "only-rerank", "only-sys1"] {
        let r_chat = post_bearer_json(
            &format!("{inf}/v1/chat/completions"),
            &key,
            &json!({"model": pure_model, "messages": [{"role": "user", "content": "hi"}]}),
        )
        .await;
        assert_eq!(
            r_chat.status(),
            404,
            "/v1/chat/completions targeting pure passthrough {pure_model} must return 404"
        );
        let err_json = resp_json(r_chat).await;
        assert_eq!(err_json["error"]["code"], "model_not_found");
    }

    // 3. GET /v1beta/models 仅包含可从 gemini 到达的对话模型，绝不列出任何纯透传模型
    let gem_models = resp_json(
        http_client()
            .get(format!("{inf}/v1beta/models"))
            .header("x-goog-api-key", &key)
            .send()
            .await
            .expect("get /v1beta/models"),
    )
    .await;
    let gem_ids: Vec<&str> = gem_models["models"]
        .as_array()
        .expect("gemini models array")
        .iter()
        .filter_map(|m| m["baseModelId"].as_str().or_else(|| m["name"].as_str()))
        .collect();
    assert!(
        gem_ids.iter().any(|id| id.contains("chat-default")),
        "protocol 插件激活时 /v1beta/models 应列出可转换对话模型: {gem_models}"
    );
    for forbidden in ["only-embed", "only-rerank", "only-sys1"] {
        assert!(
            !gem_ids.iter().any(|id| id.contains(forbidden)),
            "/v1beta/models 绝不得暴露纯透传模型 {forbidden}: {gem_models}"
        );
    }

    // 4. 外部自定义 router 插件守门验证（异协议候选直接跳过不调 protocol 插件；need_prompt_digest 不构造摘要不重入）
    admin
        .put_settings(
            "ext-router",
            "default",
            &json!({
                "candidates": [
                    {"plugin": "e2e-provider", "provider": "oa", "model": "gpt-chat", "protocol": "openai_chat"}
                ]
            }),
        )
        .await
        .expect("ext-router mismatched candidate settings");
    let mis_resp = post_bearer_json(
        &format!("{inf}/v1/embeddings"),
        &key,
        &json!({"model": "any-ext-route", "input": "must skip mismatched candidate"}),
    )
    .await;
    assert_eq!(mis_resp.status(), 404);

    // 切到 decision_fixture 模式：对 two-step-decision 首次返回 {"need_prompt_digest": true}，
    // 宿主对 /v1/systemone 绝不二次重入，也不外呼 decision_url。
    admin
        .put_settings(
            "ext-router",
            "default",
            &json!({
                "router_mode": "decision_fixture",
                "provider_plugin": "e2e-provider",
                "decision_url": format!("{}/decision-probe", up.base_url()),
            }),
        )
        .await
        .expect("ext-router decision_fixture settings");
    let no_reentry = post_bearer_json(
        &format!("{inf}/v1/systemone"),
        &key,
        &json!({
            "model": "two-step-decision",
            "state": {"messages": [{"role": "user", "content": "do not recurse"}]},
            "questions": [{"id": "q1", "options": ["a", "b"]}]
        }),
    )
    .await;
    assert_eq!(no_reentry.status(), 404);
    assert!(
        up.hits("/decision-probe").is_empty(),
        "透传协议绝不得触发动态选模摘要重入与决策外呼"
    );
    let r_status = admin.router_status().await.expect("router status");
    assert_eq!(
        r_status.groups.first().map(|g| g.sample_count).unwrap_or(0),
        0,
        "ext-router 二阶段摘要重入计数必须保持 0"
    );

    let proto_st = admin.protocol().await.expect("protocol status");
    assert_eq!(
        proto_st.translations_ok, 0,
        "全部隔离与异协议跳过路径均不得触发 Slot::Protocol 转换"
    );
}
