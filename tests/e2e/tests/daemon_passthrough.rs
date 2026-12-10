//! Layer B/C（`daemon` + `desktop`）：非对话推理协议（`embeddings`、`rerank`、`systemone`）
//! 同协议透传端到端验收（`docs/specs/passthrough-protocols-scope.md` §6，`E2E-PASS-001`..`005`）。
//!
//! 全部基于真实 `zenpie serve` 进程 + 随机 `127.0.0.1:0` 双端口 + 本地 `axum` Fake 上游 +
//! 仓内真实编译的 Core Wasm 夹具（`GuestVariant::Gateway` / `GuestVariant::Protocol` / `GuestVariant::Local`）：
//! 零公网请求、零宿主真实用户目录污染。

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use axum::body::Bytes;
use serde_json::{Value, json};
use zenpie_agent::{LocalHost, LocalState};
use zenpie_api::{
    AddPeerRequest, AddPoolKeyRequest, ModelPolicyDto, NetworkZone, NewKeyRequest, PeerHealth,
    RefreshProviderModelsRequest, RouterCandidateDto, RouterConfigDto, RouterRouteDto,
    federation_headers,
};
use zenpie_client::AdminClient;
use zenpie_desktop::agent_sync::{
    AgentKeyStore, AgentSyncPolicy, plan_agent_sync_with_store_policy,
};
use zenpie_desktop::federation::MemorySecrets;
use zenpie_e2e::daemon::{Daemon, DaemonOptions, http_client};
use zenpie_e2e::upstream::{Reply, Upstream};
use zenpie_e2e::{GuestVariant, PluginSpec, guest_wasm};
use zenpie_host::Slot;
use zenpie_host::wasm::FsLocalProbe;

async fn resp_json(resp: reqwest::Response) -> Value {
    let bytes = resp.bytes().await.expect("response bytes");
    serde_json::from_slice(&bytes)
        .unwrap_or_else(|e| panic!("invalid json `{}`: {e}", String::from_utf8_lossy(&bytes)))
}

fn install_gateway_plugin(home: &Path, id: &str, slot: Slot, allow_local_http: bool) {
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

fn install_protocol_plugin(home: &Path, id: &str) {
    let plugins_dir = home.join("data/plugins");
    std::fs::create_dir_all(&plugins_dir).expect("mkdir plugins");
    let mut spec = PluginSpec::new(id, Slot::Protocol);
    spec.activation = zenpie_host::Activation::Eager;
    spec.custom_entry_bytes = Some(guest_wasm(GuestVariant::Protocol).to_vec());
    spec.write_to_dir(&plugins_dir.join(id));
}

fn install_local_agent_plugin(data_dir: &Path, id: &str) {
    let plugins_dir = data_dir.join("plugins");
    std::fs::create_dir_all(&plugins_dir).expect("mkdir local plugins");
    let spec = PluginSpec::new(id, Slot::Agent)
        .agent_paths(&["$HOME/.codex/**"])
        .entry_bytes(guest_wasm(GuestVariant::Local).to_vec());
    spec.write_to_dir(&plugins_dir.join(id));
}

async fn activate(admin: &AdminClient, id: &str) {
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

async fn activate_local_plugin(host: &LocalHost, id: &str) {
    host.set_enabled(id, true)
        .await
        .expect("enable local plugin");
    let sha = host
        .plugins()
        .into_iter()
        .find(|p| p.id == id)
        .and_then(|p| p.sha256)
        .expect("local plugin sha256");
    host.confirm(id, &sha).await.expect("confirm local plugin");
    let state = host
        .plugins()
        .into_iter()
        .find(|p| p.id == id)
        .expect("local plugin info")
        .state;
    assert_eq!(state, LocalState::Active, "{id} should be active");
}

async fn issue_api_key(admin: &AdminClient, label: &str, agent: Option<&str>) -> String {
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

async fn post_raw(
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

async fn post_bearer_json(url: &str, key: &str, body: &Value) -> reqwest::Response {
    let bearer = format!("Bearer {key}");
    post_raw(
        url,
        ("authorization", &bearer),
        &[],
        serde_json::to_vec(body).expect("serialize request json"),
    )
    .await
}

fn provider_candidate(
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
    install_gateway_plugin(home.path(), "e2e-provider", Slot::Provider, true);
    install_protocol_plugin(home.path(), "e2e-protocol");

    let d = Daemon::start(home.path(), &DaemonOptions::default());
    let admin = d.admin_client();
    activate(&admin, "e2e-provider").await;
    activate(&admin, "e2e-protocol").await;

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
    // 1) 同名直通路由（eff_model == model -> 触发 §3.3.1 零重序列化快路径）；
    // 2) 逻辑别名路由（eff_model != model -> 触发 §3.3.2 仅改写顶层 model 字段），并验证协议别名归一化。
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
        })
        .await
        .expect("put router config");

    // 开启全局 Agent 默认 reasoning_effort = "high"（§3.2.1：透传协议绝不注入 reasoning_effort / thinking）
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

    let traces = admin.requests(None, 10).await.expect("request traces");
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
                        // 未显式声明 protocol，按 §3.1.2 默认仅匹配 openai_chat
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

    // 4. 外部自定义 router 插件守门验证（§3.1.3 异协议候选直接跳过不调 protocol 插件；§3.2.2 need_prompt_digest 不构造摘要不重入）
    activate(&admin, "ext-router").await;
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

/// E2E-PASS-003: 密钥池轮换、跨候选故障切换、全失败原样错误透传与非流式 JSON 遥测回填。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn e2e_pass_003_keypool_rotation_cross_candidate_failover_and_telemetry_backfill() {
    let up = Upstream::start().await;
    let home = tempfile::tempdir().expect("home");
    install_gateway_plugin(home.path(), "e2e-provider", Slot::Provider, true);

    let d = Daemon::start(home.path(), &DaemonOptions::default());
    let admin = d.admin_client();
    activate(&admin, "e2e-provider").await;

    admin
        .put_settings(
            "e2e-provider",
            "default",
            &json!({
                "use_keypool": true,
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
        })
        .await
        .expect("put router config");

    let key = issue_api_key(&admin, "pass-003", Some("rag-worker")).await;
    let inf = d.inference_url();

    // ------------------------------------------------------------------ 1. Embeddings 主候选 429 -> 自动切换备选候选成功 + OpenAI prompt_tokens 遥测
    up.once(
        "POST",
        "/primary/v1/embeddings",
        Reply::json(429, &json!({"error": {"message": "rate limit"}})).header("retry-after", "60"),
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

    // ------------------------------------------------------------------ 3. Rerank 主候选 502 -> 自动切换 Cohere 备选候选 + meta.tokens.input_tokens 遥测
    up.once(
        "POST",
        "/primary/v1/rerank",
        Reply::json(502, &json!({"error": "upstream bad gateway"})),
    );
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

    // ------------------------------------------------------------------ 4. SystemOne：此时 primary 两把 Key 分别处于 429 与 502 冷却期，自动故障切换至 backup 并回填遥测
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
    let t1 = admin
        .requests(Some(&rid_1), 5)
        .await
        .expect("trace 1")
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

    let t2 = admin
        .requests(Some(&rid_2), 5)
        .await
        .expect("trace 2")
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

    let t3 = admin
        .requests(Some(&rid_3), 5)
        .await
        .expect("trace 3")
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

    let t4 = admin
        .requests(Some(&rid_4), 5)
        .await
        .expect("trace 4")
        .into_iter()
        .next()
        .expect("trace 4 item");
    assert_eq!(t4.protocol.as_deref(), Some("systemone"));
    assert_eq!(t4.served_model.as_deref(), Some("jev-served-2026"));
    assert_eq!(t4.input_tokens, Some(19));
    assert_eq!(t4.output_tokens, Some(3));
}

/// E2E-PASS-004: 单跳联邦透传（`peer_id/model` 与路由别名、`X-Zenpie-Hops-Remaining: 0`、对端协议目录核对）与跨安全域回退守门。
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
        if with_provider {
            install_gateway_plugin(home, "e2e-provider", Slot::Provider, true);
        }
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

    activate(&admin_a, "e2e-provider").await;
    activate(&admin_b, "e2e-provider").await;
    activate(&admin_c, "e2e-provider").await;

    admin_a
        .put_settings(
            "e2e-provider",
            "default",
            &json!({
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

    // 核对节点 B 的 /v1/federation/catalog 准确导出透传协议标签（§3.1.2）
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
    let traces_b = admin_b.requests(None, 10).await.expect("traces b");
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

    // 对端目录仅支持 openai_chat 的模型（corp-b/corp-chat-only）绝不接受 /v1/embeddings（§3.1.2）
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
    let blocked_trace = admin_a
        .requests(Some(&blocked_rid), 5)
        .await
        .expect("blocked trace")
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
    let allowed_trace = admin_a
        .requests(Some(&allowed_rid), 5)
        .await
        .expect("allowed trace")
        .into_iter()
        .next()
        .expect("allowed trace item");
    assert!(allowed_trace.cross_zone_fallback);
}

/// E2E-PASS-005: `supported_apis` 协议推导、`auto_discovered` 存量路由自愈、`GET /v1/models` 协议暴露与桌面端 `plan_agent_sync` 编程 Agent 零污染同步。
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_pass_005_supported_apis_auto_discovery_and_coding_agent_zero_pollution_sync() {
    let zenpie_home = tempfile::tempdir().expect("zenpie home");
    let user_home = tempfile::tempdir().expect("sandbox user home");
    let zh = zenpie_home.path();
    let uh = user_home.path();

    install_gateway_plugin(zh, "e2e-provider", Slot::Provider, false);
    install_protocol_plugin(zh, "e2e-protocol");

    let config_dir = zh.join("config");
    std::fs::create_dir_all(&config_dir).expect("mkdir config");
    std::fs::write(
        config_dir.join("AGENTS.md"),
        "# ZenPie Passthrough Test Rules\n\n- Keep chat selectors clean.\n",
    )
    .expect("write AGENTS.md");

    let daemon = Daemon::start(zh, &DaemonOptions::default());
    let admin = daemon.admin_client();
    let inference_url = daemon.inference_url();

    activate(&admin, "e2e-provider").await;
    activate(&admin, "e2e-protocol").await;

    // 预置两条存量路由（§4.1.3 & §4.2.2）：
    // 1) 旧缓存遗留的 auto_discovered = true 嵌入路由 bge-m3，当时错误标为 protocols: ["openai"] -> 刷新后必须原地自愈为 ["embeddings"]；
    // 2) 用户手建的 auto_discovered = false 无协议标签路由 my-custom-coder -> 刷新后绝不被篡改，且继续保留在编程 Agent 模型列表中。
    admin
        .put_router_config(&RouterConfigDto {
            routes: vec![
                RouterRouteDto {
                    name: "bge-m3".into(),
                    auto_discovered: true,
                    candidates: vec![RouterCandidateDto {
                        target: Some("provider".into()),
                        plugin: Some("e2e-provider".into()),
                        provider: Some("zenmux".into()),
                        model: "bge-m3".into(),
                        protocols: vec!["openai".into()],
                        ..RouterCandidateDto::default()
                    }],
                    ..RouterRouteDto::default()
                },
                RouterRouteDto {
                    name: "my-custom-coder".into(),
                    auto_discovered: false,
                    candidates: vec![provider_candidate(
                        "e2e-provider",
                        "zenmux",
                        "custom-coder-v1",
                        None,
                    )],
                    ..RouterRouteDto::default()
                },
            ],
            aliases: BTreeMap::new(),
            default_route: Some("claude-sonnet-4-5".into()),
        })
        .await
        .expect("seed router config");

    // 配置 e2e-provider 的供应商描述符（默认声明 protocols: ["openai"]）与包含对话 + 多能力 + 三类纯透传模型的目录
    admin
        .put_settings(
            "e2e-provider",
            "default",
            &json!({
                "providers": [
                    {"id": "zenmux", "name": "ZenMux Aggregator", "protocols": ["openai"]}
                ],
                "models_by_provider": {
                    "zenmux": [
                        {
                            "id": "claude-sonnet-4-5",
                            "name": "Claude Sonnet 4.5",
                            "protocols": ["openai"],
                            "supported_apis": ["/v1/chat.completions", "/v1/messages"],
                            "reasoning_efforts": ["low", "medium", "high"]
                        },
                        {
                            "id": "gpt-5.2",
                            "name": "GPT-5.2",
                            "protocols": ["openai"],
                            "supported_apis": ["chat.completions", "responses"],
                            "reasoning_efforts": ["low", "medium", "high"]
                        },
                        {
                            "id": "omni-hybrid-v1",
                            "name": "Omni Hybrid Chat+Embed",
                            "protocols": ["openai"],
                            "supported_apis": ["chat.completions", "embeddings"]
                        },
                        {
                            "id": "bge-m3",
                            "name": "BGE M3 Embedding",
                            "protocols": ["openai"],
                            "supported_apis": ["/v1/embeddings"],
                            "reasoning_efforts": ["high"]
                        },
                        {
                            "id": "rerank-v3.5",
                            "name": "Cohere Rerank 3.5",
                            "protocols": ["openai"],
                            "supported_apis": ["rerank"],
                            "reasoning_efforts": ["medium"]
                        },
                        {
                            "id": "jev-router-v1",
                            "name": "TypeSafe Jev SystemOne",
                            "protocols": ["openai"],
                            "supported_apis": ["decisions"],
                            "reasoning_efforts": ["low"]
                        }
                    ]
                }
            }),
        )
        .await
        .expect("put provider discovery settings");

    admin
        .add_pool_key(
            "e2e-provider",
            "zenmux",
            &AddPoolKeyRequest {
                label: "zenmux-main".into(),
                secret: "sk-zenmux-discovery".into(),
                weight: 1,
                priority: 0,
            },
        )
        .await
        .expect("add zenmux key");

    // ------------------------------------------------------------------ 1. 触发供应商模型刷新与增量/自愈路由同步
    let refreshed = admin
        .refresh_provider_models(&RefreshProviderModelsRequest {
            plugin_id: Some("e2e-provider".into()),
            provider_id: Some("zenmux".into()),
            sync_routes: true,
        })
        .await
        .expect("refresh provider models");
    let entry = refreshed
        .providers
        .iter()
        .find(|e| e.plugin_id == "e2e-provider" && e.provider_id == "zenmux")
        .expect("zenmux provider entry");
    let pm_of = |id: &str| {
        entry
            .models
            .iter()
            .find(|m| m.id == id)
            .unwrap_or_else(|| panic!("missing model {id} in provider_models: {entry:?}"))
    };

    // 纯透传模型必须剔除兜底 "openai"/"openai_chat" 并清空 reasoning_efforts（§4.1.2）
    assert_eq!(pm_of("bge-m3").protocols, vec!["embeddings"]);
    assert!(pm_of("bge-m3").reasoning_efforts.is_empty());
    assert_eq!(pm_of("rerank-v3.5").protocols, vec!["rerank"]);
    assert!(pm_of("rerank-v3.5").reasoning_efforts.is_empty());
    assert_eq!(pm_of("jev-router-v1").protocols, vec!["systemone"]);
    assert!(pm_of("jev-router-v1").reasoning_efforts.is_empty());

    // 对话与混合能力模型保留既有协议并补齐 supported_apis 推导协议
    let has_norm_proto = |id: &str, want: &str| -> bool {
        pm_of(id)
            .protocols
            .iter()
            .any(|p| zenpie_core::router::normalize_protocol(p) == want)
    };
    assert!(has_norm_proto("claude-sonnet-4-5", "openai_chat"));
    assert!(has_norm_proto("claude-sonnet-4-5", "anthropic"));
    assert!(has_norm_proto("gpt-5.2", "openai_chat"));
    assert!(has_norm_proto("gpt-5.2", "openai_responses"));
    assert!(has_norm_proto("omni-hybrid-v1", "openai_chat"));
    assert!(has_norm_proto("omni-hybrid-v1", "embeddings"));

    // 核验内置路由自愈（§4.1.3）：auto_discovered == true 的 bge-m3 候选协议已自愈为 ["embeddings"]，
    // 而 auto_discovered == false 的 my-custom-coder 原样未动。
    let router_after = admin
        .router_config()
        .await
        .expect("router config after sync");
    let bge_route = router_after
        .routes
        .iter()
        .find(|r| r.name == "bge-m3")
        .expect("bge-m3 route");
    assert!(bge_route.auto_discovered);
    assert_eq!(bge_route.candidates[0].protocols, vec!["embeddings"]);

    let custom_route = router_after
        .routes
        .iter()
        .find(|r| r.name == "my-custom-coder")
        .expect("my-custom-coder route");
    assert!(!custom_route.auto_discovered);
    assert!(custom_route.candidates[0].protocols.is_empty());
    assert!(custom_route.candidates[0].protocol.is_none());

    // 自愈后的 bge-m3 路由不得再接受 /v1/chat/completions
    let probe_key = issue_api_key(&admin, "catalog-probe", None).await;
    let bge_chat = post_bearer_json(
        &format!("{inference_url}/v1/chat/completions"),
        &probe_key,
        &json!({"model": "bge-m3", "messages": [{"role": "user", "content": "hi"}]}),
    )
    .await;
    assert_eq!(
        bge_chat.status(),
        404,
        "自愈后的 bge-m3 自动路由绝不得再被当作聊天模型匹配"
    );

    // ------------------------------------------------------------------ 2. GET /v1/models 完整列出全部模型并携带准确 protocols，且纯透传模型不标记 translated: true
    let v1_models = resp_json(
        http_client()
            .get(format!("{inference_url}/v1/models"))
            .header("authorization", format!("Bearer {probe_key}"))
            .send()
            .await
            .expect("get /v1/models"),
    )
    .await;
    let items = v1_models["data"].as_array().expect("/v1/models data");
    let item_of = |id: &str| -> &Value {
        items
            .iter()
            .find(|m| m["id"] == id)
            .unwrap_or_else(|| panic!("missing {id} in /v1/models: {v1_models}"))
    };

    for expected_all in [
        "claude-sonnet-4-5",
        "gpt-5.2",
        "omni-hybrid-v1",
        "my-custom-coder",
        "bge-m3",
        "rerank-v3.5",
        "jev-router-v1",
    ] {
        let _ = item_of(expected_all);
    }

    for (pure_id, expected_proto) in [
        ("bge-m3", "embeddings"),
        ("rerank-v3.5", "rerank"),
        ("jev-router-v1", "systemone"),
    ] {
        let item = item_of(pure_id);
        assert_eq!(
            item["protocols"],
            json!([expected_proto]),
            "{pure_id} protocols in /v1/models: {item}"
        );
        assert!(
            !item["translated"].as_bool().unwrap_or(false),
            "纯透传模型 {pure_id} 在 /v1/models 中绝不得标记 translated: true: {item}"
        );
    }
    let hybrid_protos: Vec<&str> = item_of("omni-hybrid-v1")["protocols"]
        .as_array()
        .expect("hybrid protocols")
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(
        hybrid_protos.contains(&"openai_chat") && hybrid_protos.contains(&"embeddings"),
        "混合能力模型应同时暴露对话与透传协议: {hybrid_protos:?}"
    );

    // ------------------------------------------------------------------ 3. 桌面端 plan_agent_sync 落盘仅含对话模型，零纯透传模型污染
    let data_dir = zh.join("data");
    install_local_agent_plugin(&data_dir, "agent-codex");
    let host = LocalHost::open(&data_dir, FsLocalProbe::new(uh).with_path_env(None))
        .expect("open local host");
    host.refresh().await.expect("refresh local host");
    activate_local_plugin(&host, "agent-codex").await;

    let store =
        AgentKeyStore::with_backend(&data_dir, std::sync::Arc::new(MemorySecrets::default()));
    let preview = plan_agent_sync_with_store_policy(
        &admin,
        &host,
        &config_dir,
        &store,
        &inference_url,
        "agent-codex",
        &AgentSyncPolicy::default(),
        Some(uh),
        Some(&uh.join(".config")),
    )
    .await
    .expect("plan_agent_sync for agent-codex");
    assert!(!preview.is_empty());
    host.apply(&preview, &preview.digest)
        .expect("apply agent-codex sync plan");

    let synced_raw = std::fs::read_to_string(uh.join(".codex/zenpie-gateway.json"))
        .expect("read synced .codex/zenpie-gateway.json");
    let synced_json: Value = serde_json::from_str(&synced_raw).expect("parse synced gateway json");
    let synced_models: Vec<&str> = synced_json["models"]
        .as_array()
        .expect("synced models array")
        .iter()
        .filter_map(Value::as_str)
        .collect();
    let synced_detail_ids: Vec<&str> = synced_json["model_details"]
        .as_array()
        .expect("synced model_details array")
        .iter()
        .filter_map(|d| d["id"].as_str())
        .collect();

    assert_eq!(
        synced_models.first().copied(),
        Some("claude-sonnet-4-5"),
        "default_route 应置顶"
    );
    for chat_id in [
        "claude-sonnet-4-5",
        "gpt-5.2",
        "omni-hybrid-v1",
        "my-custom-coder",
    ] {
        assert!(
            synced_models.contains(&chat_id),
            "对话/混合能力/自定义无标签路由 {chat_id} 应保留在编程 Agent 模型列表中: {synced_models:?}"
        );
        assert!(
            synced_detail_ids.contains(&chat_id),
            "model_details 应包含 {chat_id}: {synced_detail_ids:?}"
        );
    }
    for pure_passthrough in ["bge-m3", "rerank-v3.5", "jev-router-v1"] {
        assert!(
            !synced_models.contains(&pure_passthrough),
            "纯透传模型 {pure_passthrough} 绝不得污染编程 Agent gateway.models: {synced_models:?}"
        );
        assert!(
            !synced_detail_ids.contains(&pure_passthrough),
            "纯透传模型 {pure_passthrough} 绝不得污染编程 Agent gateway.model_details: {synced_detail_ids:?}"
        );
    }

    // 额外校验：当网关没有 provider_models 缓存（如仅通过手动路由或远端联邦节点暴露纯透传模型）时，
    // plan_agent_sync 依赖实时 GET /v1/models 返回的 InferenceModelItem.protocols 同样能过滤纯透传模型。
    let zh2 = tempfile::tempdir().expect("zenpie home 2");
    let uh2 = tempfile::tempdir().expect("user home 2");
    install_gateway_plugin(zh2.path(), "e2e-provider", Slot::Provider, false);
    let cfg2 = zh2.path().join("config");
    std::fs::create_dir_all(&cfg2).expect("mkdir cfg2");
    let daemon2 = Daemon::start(zh2.path(), &DaemonOptions::default());
    let admin2 = daemon2.admin_client();
    let inf2 = daemon2.inference_url();
    activate(&admin2, "e2e-provider").await;
    admin2
        .put_router_config(&RouterConfigDto {
            routes: vec![
                RouterRouteDto {
                    name: "manual-chat".into(),
                    candidates: vec![provider_candidate(
                        "e2e-provider",
                        "passthrough",
                        "gpt-manual",
                        Some("openai_chat"),
                    )],
                    ..RouterRouteDto::default()
                },
                RouterRouteDto {
                    name: "manual-embed".into(),
                    candidates: vec![provider_candidate(
                        "e2e-provider",
                        "passthrough",
                        "emb-manual",
                        Some("embeddings"),
                    )],
                    ..RouterRouteDto::default()
                },
                RouterRouteDto {
                    name: "manual-rerank".into(),
                    candidates: vec![provider_candidate(
                        "e2e-provider",
                        "passthrough",
                        "rrk-manual",
                        Some("rerank"),
                    )],
                    ..RouterRouteDto::default()
                },
                RouterRouteDto {
                    name: "manual-sys1".into(),
                    candidates: vec![provider_candidate(
                        "e2e-provider",
                        "passthrough",
                        "sys1-manual",
                        Some("systemone"),
                    )],
                    ..RouterRouteDto::default()
                },
            ],
            aliases: BTreeMap::new(),
            default_route: Some("manual-chat".into()),
        })
        .await
        .expect("put manual router config");

    let data2 = zh2.path().join("data");
    install_local_agent_plugin(&data2, "agent-codex");
    let host2 = LocalHost::open(&data2, FsLocalProbe::new(uh2.path()).with_path_env(None))
        .expect("open host2");
    host2.refresh().await.expect("refresh host2");
    activate_local_plugin(&host2, "agent-codex").await;
    let store2 = AgentKeyStore::with_backend(&data2, std::sync::Arc::new(MemorySecrets::default()));
    let preview2 = plan_agent_sync_with_store_policy(
        &admin2,
        &host2,
        &cfg2,
        &store2,
        &inf2,
        "agent-codex",
        &AgentSyncPolicy::default(),
        Some(uh2.path()),
        Some(&uh2.path().join(".config")),
    )
    .await
    .expect("plan_agent_sync live-only");
    host2
        .apply(&preview2, &preview2.digest)
        .expect("apply preview2");
    let synced2: Value = serde_json::from_str(
        &std::fs::read_to_string(uh2.path().join(".codex/zenpie-gateway.json"))
            .expect("read synced2"),
    )
    .expect("parse synced2");
    assert_eq!(synced2["models"], json!(["manual-chat"]));
}
