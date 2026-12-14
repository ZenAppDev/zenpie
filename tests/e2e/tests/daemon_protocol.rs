//! Layer B（`daemon`）：M×N 独占插件协议转换端到端验收（`docs/architecture/12-protocol-translation.md` 的「一个请求怎么被转换」一节，
//! `E2E-PROTO-001`..`007`）。
//!
//! 全部使用真实 `zenpie serve` 进程 + 随机 `127.0.0.1:0` 双端口 + 本地 `axum` Fake 四协议上游 +
//! 仓内编译的真实 Core Wasm 插件（`GuestVariant::Gateway` ABI 1.0 + `GuestVariant::Protocol` ABI 1.1）：
//! 零外网、零共享全局状态。若旁路插件仓已包含官方 `core/protocol-bridge`，额外执行官方插件实测冒烟。

#![forbid(unsafe_code)]

mod daemon_protocol {
    mod lifecycle_federation;
    mod lossy_failover;
}

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use axum::body::Bytes;
use serde_json::{Value, json};
use zenpie_api::NewKeyRequest;
use zenpie_desktop::client::AdminClient;
use zenpie_e2e::daemon::{Daemon, DaemonOptions, http_client};
use zenpie_e2e::upstream::{Reply, Upstream};
use zenpie_e2e::{GuestVariant, guest_wasm};

pub(crate) fn raw_sse(chunks: Vec<String>, delay: Duration) -> Reply {
    Reply {
        status: 200,
        headers: vec![("content-type".into(), "text/event-stream".into())],
        chunks: chunks.into_iter().map(Bytes::from).collect(),
        delay,
        head_delay: Duration::ZERO,
    }
}

pub(crate) async fn resp_json(resp: reqwest::Response) -> Value {
    let bytes = resp.bytes().await.expect("bytes");
    serde_json::from_slice(&bytes)
        .unwrap_or_else(|e| panic!("invalid json `{}`: {e}", String::from_utf8_lossy(&bytes)))
}

pub(crate) fn install_gateway_plugin(
    home: &Path,
    id: &str,
    slot: zenpie_host::Slot,
    allow_local_http: bool,
) {
    let plugins_dir = home.join("data/plugins");
    std::fs::create_dir_all(&plugins_dir).expect("mkdir plugins");
    let mut spec = zenpie_e2e::PluginSpec::new(id, slot);
    spec.activation = zenpie_host::Activation::Eager;
    if allow_local_http {
        spec.capabilities.http_allow_hosts = vec!["127.0.0.1".into()];
    }
    spec.custom_entry_bytes = Some(guest_wasm(GuestVariant::Gateway).to_vec());
    spec.write_to_dir(&plugins_dir.join(id));
}

pub(crate) fn install_protocol_plugin(home: &Path, id: &str) {
    let plugins_dir = home.join("data/plugins");
    std::fs::create_dir_all(&plugins_dir).expect("mkdir plugins");
    let mut spec = zenpie_e2e::PluginSpec::new(id, zenpie_host::Slot::Protocol);
    spec.activation = zenpie_host::Activation::Eager;
    spec.custom_entry_bytes = Some(guest_wasm(GuestVariant::Protocol).to_vec());
    spec.write_to_dir(&plugins_dir.join(id));
}

pub(crate) async fn activate(admin: &AdminClient, id: &str) {
    admin.enable(id).await.expect("enable");
    let sha = admin
        .plugins()
        .await
        .expect("plugins")
        .into_iter()
        .find(|p| p.id == id)
        .and_then(|p| p.sha256)
        .expect("sha256");
    admin.confirm(id, &sha).await.expect("confirm");
}

pub(crate) fn install_usage_fixture(home: &Path) {
    let plugins_dir = home.join("data/plugins");
    std::fs::create_dir_all(&plugins_dir).expect("mkdir plugins");
    let mut spec = zenpie_e2e::PluginSpec::new("fixture-usage", zenpie_host::Slot::Observer);
    spec.activation = zenpie_host::Activation::Eager;
    spec.capabilities.storage = true;
    spec.custom_entry_bytes = Some(guest_wasm(GuestVariant::Gateway).to_vec());
    spec.write_to_dir(&plugins_dir.join("fixture-usage"));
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
        last = admin.requests(req_id, limit).await.expect("traces");
        if last.len() >= min_len {
            return last;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    last
}

pub(crate) async fn issue_api_key(admin: &AdminClient, label: &str) -> String {
    admin
        .add_api_key(&NewKeyRequest {
            label: label.into(),
            agent: Some("e2e-agent".into()),
            ..NewKeyRequest::default()
        })
        .await
        .expect("api key")
        .secret
}

/// 启动支持 4 种协议非流式与流式 SSE 的本地 Fake 上游（`/openai`, `/responses`, `/anthropic`, `/gemini`）。
pub(crate) async fn start_four_protocol_upstream() -> (Upstream, Arc<AtomicUsize>) {
    let up = Upstream::start().await;
    let hits = Arc::new(AtomicUsize::new(0));

    // 1. OpenAI Chat (/openai/v1/chat/completions)
    {
        let hits = Arc::clone(&hits);
        up.handler("POST", "/openai/v1/chat/completions", move |seen| {
            hits.fetch_add(1, Ordering::SeqCst);
            let req = seen.json();
            let model = req["model"].as_str().unwrap_or("gpt-up").to_string();
            if req["stream"].as_bool().unwrap_or(false) {
                let c1 = format!(
                    "data: {}\n\n",
                    json!({
                        "id": "chatcmpl_up",
                        "object": "chat.completion.chunk",
                        "model": model,
                        "choices": [{"index": 0, "delta": {"role": "assistant", "content": "Hello "}, "finish_reason": null}]
                    })
                );
                let c2 = format!(
                    "data: {}\n\n",
                    json!({
                        "id": "chatcmpl_up",
                        "object": "chat.completion.chunk",
                        "model": model,
                        "choices": [{"index": 0, "delta": {"content": "from-openai!"}, "finish_reason": "stop"}],
                        "usage": {"prompt_tokens": 11, "completion_tokens": 7, "total_tokens": 18}
                    })
                );
                Some(raw_sse(
                    vec![c1, c2, "data: [DONE]\n\n".into()],
                    Duration::ZERO,
                ))
            } else {
                Some(Reply::json(
                    200,
                    &json!({
                        "id": "chatcmpl_up",
                        "object": "chat.completion",
                        "model": model,
                        "choices": [{
                            "index": 0,
                            "message": {
                                "role": "assistant",
                                "reasoning_content": "thought-oa",
                                "content": "Hello from-openai!",
                                "tool_calls": [{
                                    "id": "call_oa_1",
                                    "type": "function",
                                    "function": {"name": "get_weather", "arguments": "{\"city\":\"Tokyo\"}"}
                                }]
                            },
                            "finish_reason": "tool_calls"
                        }],
                        "usage": {"prompt_tokens": 11, "completion_tokens": 7, "total_tokens": 18}
                    }),
                ))
            }
        });
    }

    // 2. OpenAI Responses (/responses/v1/responses)
    {
        let hits = Arc::clone(&hits);
        up.handler("POST", "/responses/v1/responses", move |seen| {
            hits.fetch_add(1, Ordering::SeqCst);
            let req = seen.json();
            let model = req["model"].as_str().unwrap_or("resp-up").to_string();
            if req["stream"].as_bool().unwrap_or(false) {
                let e1 = format!(
                    "event: response.created\ndata: {}\n\n",
                    json!({"type": "response.created", "response": {"id": "resp_up", "model": model}})
                );
                let e2 = format!(
                    "event: response.output_text.delta\ndata: {}\n\n",
                    json!({"type": "response.output_text.delta", "delta": "Hello "})
                );
                let e3 = format!(
                    "event: response.output_text.delta\ndata: {}\n\n",
                    json!({"type": "response.output_text.delta", "delta": "from-responses!"})
                );
                let e4 = format!(
                    "event: response.completed\ndata: {}\n\n",
                    json!({
                        "type": "response.completed",
                        "response": {
                            "id": "resp_up",
                            "status": "completed",
                            "model": model,
                            "usage": {"input_tokens": 13, "output_tokens": 9, "total_tokens": 22}
                        }
                    })
                );
                Some(raw_sse(vec![e1, e2, e3, e4], Duration::ZERO))
            } else {
                Some(Reply::json(
                    200,
                    &json!({
                        "id": "resp_up",
                        "object": "response",
                        "status": "completed",
                        "model": model,
                        "output": [
                            {"type": "reasoning", "summary": [{"type": "summary_text", "text": "thought-resp"}]},
                            {"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": "Hello from-responses!"}]},
                            {"type": "function_call", "call_id": "call_resp_1", "name": "get_weather", "arguments": "{\"city\":\"Tokyo\"}"}
                        ],
                        "usage": {"input_tokens": 13, "output_tokens": 9, "total_tokens": 22}
                    }),
                ))
            }
        });
    }

    // 3. Anthropic Messages (/anthropic/v1/messages)
    {
        let hits = Arc::clone(&hits);
        up.handler("POST", "/anthropic/v1/messages", move |seen| {
            hits.fetch_add(1, Ordering::SeqCst);
            let req = seen.json();
            let model = req["model"].as_str().unwrap_or("claude-up").to_string();
            if req["stream"].as_bool().unwrap_or(false) {
                let e1 = format!(
                    "event: message_start\ndata: {}\n\n",
                    json!({"type": "message_start", "message": {"id": "msg_up", "model": model, "usage": {"input_tokens": 14, "output_tokens": 0}}})
                );
                let e2 = format!(
                    "event: content_block_start\ndata: {}\n\n",
                    json!({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}})
                );
                let e3 = format!(
                    "event: content_block_delta\ndata: {}\n\n",
                    json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "Hello "}})
                );
                let e4 = format!(
                    "event: content_block_delta\ndata: {}\n\n",
                    json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "from-anthropic!"}})
                );
                let e5 = format!(
                    "event: message_delta\ndata: {}\n\n",
                    json!({"type": "message_delta", "delta": {"stop_reason": "end_turn"}, "usage": {"output_tokens": 8}})
                );
                let e6 = "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n".to_string();
                Some(raw_sse(vec![e1, e2, e3, e4, e5, e6], Duration::ZERO))
            } else {
                Some(Reply::json(
                    200,
                    &json!({
                        "id": "msg_up",
                        "type": "message",
                        "role": "assistant",
                        "model": model,
                        "content": [
                            {"type": "thinking", "thinking": "thought-ant"},
                            {"type": "text", "text": "Hello from-anthropic!"},
                            {"type": "tool_use", "id": "call_ant_1", "name": "get_weather", "input": {"city": "Tokyo"}}
                        ],
                        "stop_reason": "tool_use",
                        "usage": {"input_tokens": 14, "output_tokens": 8}
                    }),
                ))
            }
        });
    }

    // 4a. Gemini non-stream (/gemini/v1beta/models/gemini-up:generateContent)
    {
        let hits = Arc::clone(&hits);
        up.handler(
            "POST",
            "/gemini/v1beta/models/gemini-up:generateContent",
            move |_| {
                hits.fetch_add(1, Ordering::SeqCst);
                Some(Reply::json(
                    200,
                    &json!({
                        "candidates": [{
                            "index": 0,
                            "content": {
                                "role": "model",
                                "parts": [
                                    {"text": "thought-gem", "thought": true},
                                    {"text": "Hello from-gemini!"},
                                    {"functionCall": {"id": "call_gem_1", "name": "get_weather", "args": {"city": "Tokyo"}}}
                                ]
                            },
                            "finishReason": "STOP"
                        }],
                        "usageMetadata": {"promptTokenCount": 16, "candidatesTokenCount": 6, "totalTokenCount": 22},
                        "modelVersion": "gemini-up"
                    }),
                ))
            },
        );
    }

    // 4b. Gemini stream (/gemini/v1beta/models/gemini-up:streamGenerateContent)
    {
        let hits = Arc::clone(&hits);
        up.handler(
            "POST",
            "/gemini/v1beta/models/gemini-up:streamGenerateContent",
            move |_| {
                hits.fetch_add(1, Ordering::SeqCst);
                let c1 = format!(
                    "data: {}\n\n",
                    json!({
                        "candidates": [{"index": 0, "content": {"role": "model", "parts": [{"text": "Hello "}]}}],
                        "modelVersion": "gemini-up"
                    })
                );
                let c2 = format!(
                    "data: {}\n\n",
                    json!({
                        "candidates": [{"index": 0, "content": {"role": "model", "parts": [{"text": "from-gemini!"}]}, "finishReason": "STOP"}],
                        "usageMetadata": {"promptTokenCount": 16, "candidatesTokenCount": 6, "totalTokenCount": 22},
                        "modelVersion": "gemini-up"
                    })
                );
                Some(raw_sse(vec![c1, c2], Duration::ZERO))
            },
        );
    }

    (up, hits)
}

pub(crate) async fn send_protocol_request(
    inf_url: &str,
    api_key: &str,
    proto: &str,
    model: &str,
    stream: bool,
    extra: Value,
) -> reqwest::Response {
    let (url, mut body, auth_header) = match proto {
        "openai_chat" => (
            format!("{inf_url}/v1/chat/completions"),
            json!({
                "model": model,
                "stream": stream,
                "messages": [
                    {"role": "system", "content": "Be brief."},
                    {"role": "user", "content": "Weather in Tokyo?"}
                ],
                "tools": [{
                    "type": "function",
                    "function": {
                        "name": "get_weather",
                        "description": "weather",
                        "parameters": {"type": "object", "properties": {"city": {"type": "string"}}}
                    }
                }]
            }),
            ("authorization", format!("Bearer {api_key}")),
        ),
        "openai_responses" => (
            format!("{inf_url}/v1/responses"),
            json!({
                "model": model,
                "stream": stream,
                "instructions": "Be brief.",
                "input": [{"type": "message", "role": "user", "content": [{"type": "input_text", "text": "Weather in Tokyo?"}]}],
                "tools": [{
                    "type": "function",
                    "name": "get_weather",
                    "description": "weather",
                    "parameters": {"type": "object", "properties": {"city": {"type": "string"}}}
                }]
            }),
            ("authorization", format!("Bearer {api_key}")),
        ),
        "anthropic" => (
            format!("{inf_url}/v1/messages"),
            json!({
                "model": model,
                "max_tokens": 256,
                "stream": stream,
                "system": "Be brief.",
                "messages": [{"role": "user", "content": "Weather in Tokyo?"}],
                "tools": [{
                    "name": "get_weather",
                    "description": "weather",
                    "input_schema": {"type": "object", "properties": {"city": {"type": "string"}}}
                }]
            }),
            ("x-api-key", api_key.to_string()),
        ),
        "gemini" => {
            let action = if stream {
                "streamGenerateContent?alt=sse"
            } else {
                "generateContent"
            };
            (
                format!("{inf_url}/v1beta/models/{model}:{action}"),
                json!({
                    "systemInstruction": {"parts": [{"text": "Be brief."}]},
                    "contents": [{"role": "user", "parts": [{"text": "Weather in Tokyo?"}]}],
                    "tools": [{"functionDeclarations": [{
                        "name": "get_weather",
                        "description": "weather",
                        "parameters": {"type": "object", "properties": {"city": {"type": "string"}}}
                    }]}]
                }),
                ("x-goog-api-key", api_key.to_string()),
            )
        }
        other => panic!("unknown proto {other}"),
    };
    if let (Some(dst), Some(src)) = (body.as_object_mut(), extra.as_object()) {
        for (k, v) in src {
            dst.insert(k.clone(), v.clone());
        }
    }
    let mut req = http_client()
        .post(url)
        .header(auth_header.0, auth_header.1)
        .header("content-type", "application/json");
    if proto == "anthropic" {
        req = req.header("anthropic-version", "2023-06-01");
    }
    req.body(serde_json::to_vec(&body).expect("json"))
        .send()
        .await
        .expect("send")
}

/// E2E-PROTO-001：零插件向后兼容（404 + `/v1/models` 过滤）与激活后同协议零拷贝直通（不调用转换插件）。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn e2e_proto_001_zero_plugin_compat_and_same_protocol_zero_copy() {
    let (up, _) = start_four_protocol_upstream().await;
    let home = tempfile::tempdir().expect("home");
    install_gateway_plugin(home.path(), "e2e-router", zenpie_host::Slot::Router, false);
    install_gateway_plugin(
        home.path(),
        "e2e-provider",
        zenpie_host::Slot::Provider,
        true,
    );
    install_protocol_plugin(home.path(), "e2e-protocol");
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
                "providers_map": {
                    "openai": format!("{}/openai", up.base_url()),
                    "anthropic": format!("{}/anthropic", up.base_url()),
                }
            }),
        )
        .await
        .expect("provider settings");
    admin
        .put_settings(
            "e2e-router",
            "default",
            &json!({
                "routes": [
                    {"name": "claude-only", "candidates": [
                        {"plugin": "e2e-provider", "provider": "anthropic", "model": "claude-up", "protocol": "anthropic"}
                    ]},
                    {"name": "gpt-only", "candidates": [
                        {"plugin": "e2e-provider", "provider": "openai", "model": "gpt-up", "protocol": "openai_chat"}
                    ]}
                ]
            }),
        )
        .await
        .expect("router settings");
    let key = issue_api_key(&admin, "proto-001").await;

    // 1. 未激活 protocol 插件：异协议请求维持 404 model_not_found
    let r404 = send_protocol_request(
        &d.inference_url(),
        &key,
        "openai_chat",
        "claude-only",
        false,
        json!({}),
    )
    .await;
    assert_eq!(r404.status(), 404);
    let body404 = resp_json(r404).await;
    assert_eq!(body404["error"]["code"], "model_not_found");

    // `/v1beta/models` 在未激活 protocol 插件时不包含非 Gemini 模型；`/v1/models` 不标记 translated
    let gem_before = resp_json(
        http_client()
            .get(format!("{}/v1beta/models", d.inference_url()))
            .header("x-goog-api-key", &key)
            .send()
            .await
            .expect("gemini models"),
    )
    .await;
    assert!(
        gem_before["models"].as_array().expect("models").is_empty(),
        "未激活 protocol 插件时 /v1beta/models 不应包含非 Gemini 模型"
    );
    let models_before = resp_json(
        http_client()
            .get(format!("{}/v1/models", d.inference_url()))
            .header("authorization", format!("Bearer {key}"))
            .send()
            .await
            .expect("models"),
    )
    .await;
    let claude_before = models_before["data"]
        .as_array()
        .expect("data")
        .iter()
        .find(|m| m["id"] == "claude-only")
        .expect("claude-only listed for Anthropic clients");
    assert!(
        claude_before.get("translated").is_none(),
        "未激活 protocol 插件时不应标记 translated"
    );

    // 2. 激活 protocol 插件
    activate(&admin, "e2e-protocol").await;
    let st = admin.protocol().await.expect("protocol status");
    assert_eq!(st.active_plugin.as_deref(), Some("e2e-protocol"));
    assert_eq!(st.capabilities.as_ref().expect("caps").pairs.len(), 12);
    assert_eq!(st.translations_ok, 0);

    // `/v1/models` 为跨协议模型标记 translated: true，`/v1beta/models` 纳入可转换模型
    let models_after = resp_json(
        http_client()
            .get(format!("{}/v1/models", d.inference_url()))
            .header("authorization", format!("Bearer {key}"))
            .send()
            .await
            .expect("models after"),
    )
    .await;
    let claude_entry = models_after["data"]
        .as_array()
        .expect("data")
        .iter()
        .find(|m| m["id"] == "claude-only")
        .expect("claude-only exposed");
    assert_eq!(claude_entry["translated"], true);
    let gem_after = resp_json(
        http_client()
            .get(format!("{}/v1beta/models", d.inference_url()))
            .header("x-goog-api-key", &key)
            .send()
            .await
            .expect("gemini models after"),
    )
    .await;
    assert!(
        gem_after["models"]
            .as_array()
            .expect("models")
            .iter()
            .any(|m| m["baseModelId"] == "claude-only"),
        "激活 protocol 插件后 /v1beta/models 应暴露可转换模型"
    );

    // 3. 同协议请求（OpenAI -> OpenAI 与 Anthropic -> Anthropic）完全不触发转换插件
    let r_oa = send_protocol_request(
        &d.inference_url(),
        &key,
        "openai_chat",
        "gpt-only",
        false,
        json!({}),
    )
    .await;
    assert_eq!(r_oa.status(), 200);
    let r_ant = send_protocol_request(
        &d.inference_url(),
        &key,
        "anthropic",
        "claude-only",
        false,
        json!({}),
    )
    .await;
    assert_eq!(r_ant.status(), 200);

    let st_after = admin.protocol().await.expect("protocol status after");
    assert_eq!(
        st_after.translations_ok, 0,
        "同协议请求绝不应触发 protocol 插件调用"
    );
    let traces = wait_requests(&admin, None, 10, 2).await;
    assert!(
        traces.iter().flat_map(|t| &t.hops).all(|h| !h.translated),
        "同协议跳 translated 必须为 false"
    );
}

/// E2E-PROTO-002：4×4 = 12 条跨协议路径的非流式与流式 SSE 互转矩阵 + 流式首包零全量缓冲验证。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn e2e_proto_002_4x4_non_streaming_and_streaming_sse_matrix() {
    let (up, _) = start_four_protocol_upstream().await;
    // 慢速 4 块 Anthropic SSE 上游（每块间隔 150ms，全流 ~600ms），验证首包提前返回而非缓冲整条流
    up.handler("POST", "/anthropic-slow/v1/messages", |_| {
        let e1 = "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"id\":\"m_slow\",\"model\":\"claude-slow\",\"usage\":{\"input_tokens\":5,\"output_tokens\":0}}}\n\nevent: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"FIRST_CHUNK\"}}\n\n".to_string();
        let e2 = "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"_MID_\"}}\n\n".to_string();
        let e3 = "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"SECOND_CHUNK\"}}\n\n".to_string();
        let e4 = "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n".to_string();
        Some(raw_sse(vec![e1, e2, e3, e4], Duration::from_millis(140)))
    });

    let home = tempfile::tempdir().expect("home");
    install_gateway_plugin(home.path(), "e2e-router", zenpie_host::Slot::Router, false);
    install_gateway_plugin(
        home.path(),
        "e2e-provider",
        zenpie_host::Slot::Provider,
        true,
    );
    install_protocol_plugin(home.path(), "e2e-protocol");
    install_usage_fixture(home.path());

    let d = Daemon::start(home.path(), &DaemonOptions::default());
    let admin = d.admin_client();
    activate(&admin, "e2e-router").await;
    activate(&admin, "e2e-provider").await;
    activate_usage_fixture(&admin).await;
    activate(&admin, "e2e-protocol").await;

    admin
        .put_settings(
            "e2e-provider",
            "default",
            &json!({
                "providers_map": {
                    "openai": format!("{}/openai", up.base_url()),
                    "responses": format!("{}/responses", up.base_url()),
                    "anthropic": format!("{}/anthropic", up.base_url()),
                    "anthropic_slow": format!("{}/anthropic-slow", up.base_url()),
                    "gemini": format!("{}/gemini", up.base_url()),
                }
            }),
        )
        .await
        .expect("provider settings");
    admin
        .put_settings(
            "e2e-router",
            "default",
            &json!({
                "routes": [
                    {"name": "m-openai", "candidates": [
                        {"plugin": "e2e-provider", "provider": "openai", "model": "gpt-up", "protocol": "openai_chat"}
                    ]},
                    {"name": "m-responses", "candidates": [
                        {"plugin": "e2e-provider", "provider": "responses", "model": "resp-up", "protocol": "openai_responses"}
                    ]},
                    {"name": "m-anthropic", "candidates": [
                        {"plugin": "e2e-provider", "provider": "anthropic", "model": "claude-up", "protocol": "anthropic"}
                    ]},
                    {"name": "m-anthropic-slow", "candidates": [
                        {"plugin": "e2e-provider", "provider": "anthropic_slow", "model": "claude-slow", "protocol": "anthropic"}
                    ]},
                    {"name": "m-gemini", "candidates": [
                        {"plugin": "e2e-provider", "provider": "gemini", "model": "gemini-up", "protocol": "gemini"}
                    ]}
                ]
            }),
        )
        .await
        .expect("router settings");
    let key = issue_api_key(&admin, "proto-002").await;

    let protos = [
        ("openai_chat", "m-openai", "from-openai!"),
        ("openai_responses", "m-responses", "from-responses!"),
        ("anthropic", "m-anthropic", "from-anthropic!"),
        ("gemini", "m-gemini", "from-gemini!"),
    ];

    for (from_proto, _, _) in protos {
        for (to_proto, route_name, expected_marker) in protos {
            if from_proto == to_proto {
                continue;
            }
            // 非流式
            let resp = send_protocol_request(
                &d.inference_url(),
                &key,
                from_proto,
                route_name,
                false,
                json!({}),
            )
            .await;
            assert_eq!(resp.status(), 200, "non-stream {from_proto} -> {to_proto}");
            let text = resp.text().await.expect("body");
            assert!(
                text.contains(expected_marker),
                "non-stream {from_proto} -> {to_proto} missing marker: {text}"
            );
            assert!(
                text.contains("get_weather"),
                "non-stream {from_proto} -> {to_proto} missing tool call: {text}"
            );

            // 流式 SSE
            let sresp = send_protocol_request(
                &d.inference_url(),
                &key,
                from_proto,
                route_name,
                true,
                json!({}),
            )
            .await;
            assert_eq!(sresp.status(), 200, "stream {from_proto} -> {to_proto}");
            let ct = sresp
                .headers()
                .get("content-type")
                .and_then(|v| v.to_str().ok())
                .unwrap_or("");
            assert!(
                ct.contains("text/event-stream"),
                "stream {from_proto} -> {to_proto} content-type={ct}"
            );
            let sbody = sresp.text().await.expect("sse text");
            assert!(
                sbody.contains("Hello ") && sbody.contains(expected_marker),
                "stream {from_proto} -> {to_proto} body={sbody}"
            );
        }
    }

    // 流式首包提前到达验证：首块应显著早于整条流完成（至少提前 200ms）
    let t0 = Instant::now();
    let mut slow_resp = send_protocol_request(
        &d.inference_url(),
        &key,
        "openai_chat",
        "m-anthropic-slow",
        true,
        json!({}),
    )
    .await;
    assert_eq!(slow_resp.status(), 200);
    let mut saw_first_at: Option<Duration> = None;
    let mut all = String::new();
    while let Some(bytes) = slow_resp.chunk().await.expect("chunk") {
        all.push_str(&String::from_utf8_lossy(&bytes));
        if saw_first_at.is_none() && all.contains("FIRST_CHUNK") {
            saw_first_at = Some(t0.elapsed());
        }
    }
    let total = t0.elapsed();
    let ttft = saw_first_at.expect("saw FIRST_CHUNK");
    assert!(
        ttft + Duration::from_millis(200) < total,
        "首包应提前返回而非全量缓冲：ttft={ttft:?}, total={total:?}"
    );
    assert!(all.contains("SECOND_CHUNK"), "完整流应含末块：{all}");

    let st = admin.protocol().await.expect("status");
    assert_eq!(st.translations_ok, 25, "12*2 + 1 慢流 = 25 次成功转换");
    let pipe = admin.pipeline().await.expect("pipeline");
    assert_eq!(pipe.live_body_handles, 0, "流结束后 BodyHandle 必须归零");
}
