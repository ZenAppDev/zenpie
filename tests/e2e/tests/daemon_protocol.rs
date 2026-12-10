//! Layer B（`daemon`）：M×N 独占插件协议转换端到端验收（`docs/architecture/14-protocol-translation.md` §9，
//! `E2E-PROTO-001`..`007`）。
//!
//! 全部使用真实 `zenpie serve` 进程 + 随机 `127.0.0.1:0` 双端口 + 本地 `axum` Fake 四协议上游 +
//! 仓内编译的真实 Core Wasm 插件（`GuestVariant::Gateway` ABI 1.0 + `GuestVariant::Protocol` ABI 1.1）：
//! 零外网、零共享全局状态。若旁路插件仓已包含官方 `core/protocol-bridge`，额外执行官方插件实测冒烟。

#![forbid(unsafe_code)]

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use axum::body::Bytes;
use futures_util::StreamExt;
use serde_json::{Value, json};
use zenpie_api::{
    AddPeerRequest, NetworkZone, NewKeyRequest, ProtocolConfig, ProtocolLossyMode,
    federation_headers, protocol_headers,
};
use zenpie_client::AdminClient;
use zenpie_e2e::daemon::{Daemon, DaemonOptions, http_client};
use zenpie_e2e::upstream::{Reply, Upstream};
use zenpie_e2e::{GuestVariant, guest_wasm};

fn raw_sse(chunks: Vec<String>, delay: Duration) -> Reply {
    Reply {
        status: 200,
        headers: vec![("content-type".into(), "text/event-stream".into())],
        chunks: chunks.into_iter().map(Bytes::from).collect(),
        delay,
        head_delay: Duration::ZERO,
    }
}

async fn resp_json(resp: reqwest::Response) -> Value {
    let bytes = resp.bytes().await.expect("bytes");
    serde_json::from_slice(&bytes)
        .unwrap_or_else(|e| panic!("invalid json `{}`: {e}", String::from_utf8_lossy(&bytes)))
}

fn install_gateway_plugin(home: &Path, id: &str, slot: zenpie_host::Slot, allow_local_http: bool) {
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

fn install_protocol_plugin(home: &Path, id: &str) {
    let plugins_dir = home.join("data/plugins");
    std::fs::create_dir_all(&plugins_dir).expect("mkdir plugins");
    let mut spec = zenpie_e2e::PluginSpec::new(id, zenpie_host::Slot::Protocol);
    spec.activation = zenpie_host::Activation::Eager;
    spec.custom_entry_bytes = Some(guest_wasm(GuestVariant::Protocol).to_vec());
    spec.write_to_dir(&plugins_dir.join(id));
}

async fn activate(admin: &AdminClient, id: &str) {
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

async fn issue_api_key(admin: &AdminClient, label: &str) -> String {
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
async fn start_four_protocol_upstream() -> (Upstream, Arc<AtomicUsize>) {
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

async fn send_protocol_request(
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

    let d = Daemon::start(home.path(), &DaemonOptions::default());
    let admin = d.admin_client();
    activate(&admin, "e2e-router").await;
    activate(&admin, "e2e-provider").await;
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
    let traces = admin.requests(None, 10).await.expect("traces");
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

    let d = Daemon::start(home.path(), &DaemonOptions::default());
    let admin = d.admin_client();
    activate(&admin, "e2e-router").await;
    activate(&admin, "e2e-provider").await;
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
    let slow_resp = send_protocol_request(
        &d.inference_url(),
        &key,
        "openai_chat",
        "m-anthropic-slow",
        true,
        json!({}),
    )
    .await;
    assert_eq!(slow_resp.status(), 200);
    let mut stream = slow_resp.bytes_stream();
    let mut saw_first_at: Option<Duration> = None;
    let mut all = String::new();
    while let Some(chunk) = stream.next().await {
        let bytes = chunk.expect("chunk");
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

/// E2E-PROTO-003：`best_effort`（Trace + 告警头）vs `strict`（400 unsupported_feature）与非 2xx 错误体规范化。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn e2e_proto_003_lossy_modes_and_error_envelope_normalization() {
    let (up, hits) = start_four_protocol_upstream().await;
    up.handler("POST", "/anthropic-err/v1/messages", |_| {
        Some(Reply::json(
            400,
            &json!({
                "type": "error",
                "error": {"type": "invalid_request_error", "message": "upstream anthropic rejected prompt"}
            }),
        ))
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

    let d = Daemon::start(home.path(), &DaemonOptions::default());
    let admin = d.admin_client();
    activate(&admin, "e2e-router").await;
    activate(&admin, "e2e-provider").await;
    activate(&admin, "e2e-protocol").await;

    admin
        .put_settings(
            "e2e-provider",
            "default",
            &json!({
                "providers_map": {
                    "anthropic": format!("{}/anthropic", up.base_url()),
                    "anthropic_err": format!("{}/anthropic-err", up.base_url()),
                }
            }),
        )
        .await
        .expect("provider");
    admin
        .put_settings(
            "e2e-router",
            "default",
            &json!({
                "routes": [
                    {"name": "claude-ok", "candidates": [
                        {"plugin": "e2e-provider", "provider": "anthropic", "model": "claude-up", "protocol": "anthropic"}
                    ]},
                    {"name": "claude-err", "candidates": [
                        {"plugin": "e2e-provider", "provider": "anthropic_err", "model": "claude-up", "protocol": "anthropic"}
                    ]}
                ]
            }),
        )
        .await
        .expect("router");
    let key = issue_api_key(&admin, "proto-003").await;

    // 1. best_effort（默认 expose_warning_header = true）：透传成功并附带告警头 + Trace 记录
    let resp = send_protocol_request(
        &d.inference_url(),
        &key,
        "openai_chat",
        "claude-ok",
        false,
        json!({"logprobs": true, "seed": 42}),
    )
    .await;
    assert_eq!(resp.status(), 200);
    let warn_hdr = resp
        .headers()
        .get(protocol_headers::TRANSLATION_WARNINGS)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    assert!(
        warn_hdr.contains("dropped:logprobs"),
        "应暴露 X-Zenpie-Translation-Warnings，实得：{warn_hdr:?}"
    );
    let traces = admin.requests(None, 5).await.expect("traces");
    let latest = &traces[0];
    let hop = latest.hops.first().expect("hop");
    assert!(hop.translated);
    assert_eq!(hop.upstream_protocol.as_deref(), Some("anthropic"));
    assert!(
        hop.translation_warnings
            .iter()
            .any(|w| w == "dropped:logprobs")
    );

    // 2. 切换至 strict 模式：同样请求直接返回 400 unsupported_feature 且不打上游
    let before_hits = hits.load(Ordering::SeqCst);
    admin
        .put_protocol(&ProtocolConfig {
            lossy_mode: ProtocolLossyMode::Strict,
            expose_warning_header: true,
            max_instances: 32,
        })
        .await
        .expect("put strict");
    let r_strict = send_protocol_request(
        &d.inference_url(),
        &key,
        "openai_chat",
        "claude-ok",
        false,
        json!({"logprobs": true}),
    )
    .await;
    assert_eq!(r_strict.status(), 400);
    let strict_json = resp_json(r_strict).await;
    assert_eq!(strict_json["error"]["code"], "unsupported_feature");
    assert_eq!(
        hits.load(Ordering::SeqCst),
        before_hits,
        "strict 拒绝后不应请求上游"
    );

    // 3. 切回 best_effort 且关闭 expose_warning_header：成功但响应头不暴露警告
    admin
        .put_protocol(&ProtocolConfig {
            lossy_mode: ProtocolLossyMode::BestEffort,
            expose_warning_header: false,
            max_instances: 32,
        })
        .await
        .expect("put best_effort no header");
    let r_quiet = send_protocol_request(
        &d.inference_url(),
        &key,
        "openai_chat",
        "claude-ok",
        false,
        json!({"logprobs": true}),
    )
    .await;
    assert_eq!(r_quiet.status(), 200);
    assert!(
        r_quiet
            .headers()
            .get(protocol_headers::TRANSLATION_WARNINGS)
            .is_none()
    );

    // 4. 非 2xx 上游错误体规范化：Anthropic 400 -> OpenAI Chat / Gemini 错误结构
    let r_oa_err = send_protocol_request(
        &d.inference_url(),
        &key,
        "openai_chat",
        "claude-err",
        false,
        json!({}),
    )
    .await;
    assert_eq!(r_oa_err.status(), 400);
    let oa_err = resp_json(r_oa_err).await;
    assert!(
        oa_err["error"]["message"]
            .as_str()
            .unwrap_or("")
            .contains("upstream anthropic rejected prompt")
    );

    let r_gem_err = send_protocol_request(
        &d.inference_url(),
        &key,
        "gemini",
        "claude-err",
        false,
        json!({}),
    )
    .await;
    assert_eq!(r_gem_err.status(), 400);
    let gem_err = resp_json(r_gem_err).await;
    assert_eq!(gem_err["error"]["code"], 400);
    assert_eq!(gem_err["error"]["status"], "INVALID_ARGUMENT");
    assert!(
        gem_err["error"]["message"]
            .as_str()
            .unwrap_or("")
            .contains("upstream anthropic rejected prompt")
    );
}

/// E2E-PROTO-004：异构 Failover（Anthropic 429 → OpenAI Chat 200）与转换插件 Trap 故障隔离。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn e2e_proto_004_heterogeneous_failover_and_fault_isolation() {
    let (up, _) = start_four_protocol_upstream().await;
    up.handler("POST", "/anthropic-429/v1/messages", |_| {
        Some(Reply::json(
            429,
            &json!({"type": "error", "error": {"type": "rate_limit_error", "message": "busy"}}),
        ))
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

    let d = Daemon::start(home.path(), &DaemonOptions::default());
    let admin = d.admin_client();
    activate(&admin, "e2e-router").await;
    activate(&admin, "e2e-provider").await;
    activate(&admin, "e2e-protocol").await;

    admin
        .put_settings(
            "e2e-provider",
            "default",
            &json!({
                "providers_map": {
                    "anthropic_429": format!("{}/anthropic-429", up.base_url()),
                    "anthropic": format!("{}/anthropic", up.base_url()),
                    "openai": format!("{}/openai", up.base_url()),
                }
            }),
        )
        .await
        .expect("provider");
    admin
        .put_settings(
            "e2e-router",
            "default",
            &json!({
                "routes": [
                    {"name": "hetero-failover", "candidates": [
                        {"plugin": "e2e-provider", "provider": "anthropic_429", "model": "claude-up", "protocol": "anthropic"},
                        {"plugin": "e2e-provider", "provider": "openai", "model": "gpt-up", "protocol": "openai_chat"}
                    ]},
                    {"name": "trap-fallback", "candidates": [
                        {"plugin": "e2e-provider", "provider": "anthropic", "model": "claude-up", "protocol": "anthropic"},
                        {"plugin": "e2e-provider", "provider": "openai", "model": "gpt-up", "protocol": "openai_chat"}
                    ]}
                ]
            }),
        )
        .await
        .expect("router");
    let key = issue_api_key(&admin, "proto-004").await;

    // 1. 异构 Failover：入站 openai_responses → 主候选 anthropic 返回 429 → 自动基于原始请求回退到备候选 openai_chat 返回 200
    let r_fo = send_protocol_request(
        &d.inference_url(),
        &key,
        "openai_responses",
        "hetero-failover",
        false,
        json!({}),
    )
    .await;
    assert_eq!(r_fo.status(), 200);
    let body_fo = r_fo.text().await.expect("body");
    assert!(
        body_fo.contains("from-openai!"),
        "回退至 openai_chat 后应返回其内容：{body_fo}"
    );
    let traces = admin.requests(None, 5).await.expect("traces");
    assert_eq!(traces[0].hops.len(), 2, "应记录 2 跳（429 + 200）");
    assert_eq!(traces[0].hops[0].status, Some(429));
    assert_eq!(traces[0].hops[1].status, Some(200));

    // 2. 注入 trap_request：两候选均需转换时干净返回 502 translation_failed，同协议直通候选不受转换故障影响
    admin
        .put_settings("e2e-protocol", "default", &json!({"mode": "trap_request"}))
        .await
        .expect("set trap_request");
    let r_same = send_protocol_request(
        &d.inference_url(),
        &key,
        "openai_chat",
        "trap-fallback",
        false,
        json!({}),
    )
    .await;
    assert_eq!(r_same.status(), 200, "同协议直通候选不受转换插件故障影响");

    let r_trap_all = send_protocol_request(
        &d.inference_url(),
        &key,
        "openai_responses",
        "trap-fallback",
        false,
        json!({}),
    )
    .await;
    assert_eq!(r_trap_all.status(), 502);
    let trap_err = resp_json(r_trap_all).await;
    assert_eq!(trap_err["error"]["code"], "translation_failed");

    // 3. 注入 trap_response_header：响应头未发出前 Trap 同样干净返回 502 translation_failed
    admin
        .put_settings(
            "e2e-protocol",
            "default",
            &json!({"mode": "trap_response_header"}),
        )
        .await
        .expect("set trap_response_header");
    let r_trap_hdr = send_protocol_request(
        &d.inference_url(),
        &key,
        "openai_responses",
        "trap-fallback",
        false,
        json!({}),
    )
    .await;
    assert_eq!(r_trap_hdr.status(), 502);

    // 4. 注入 trap_response_stream：响应头已发出后中途 Trap，流干净中止且不泄漏 BodyHandle
    admin
        .put_settings(
            "e2e-protocol",
            "default",
            &json!({"mode": "trap_response_stream"}),
        )
        .await
        .expect("set trap_response_stream");
    let r_trap_stream = send_protocol_request(
        &d.inference_url(),
        &key,
        "openai_responses",
        "trap-fallback",
        true,
        json!({}),
    )
    .await;
    assert_eq!(r_trap_stream.status(), 200);
    let mut stream = r_trap_stream.bytes_stream();
    let mut got_partial = false;
    let mut got_err = false;
    while let Some(item) = stream.next().await {
        match item {
            Ok(b) => {
                if String::from_utf8_lossy(&b).contains("partial") {
                    got_partial = true;
                }
            }
            Err(_) => {
                got_err = true;
                break;
            }
        }
    }
    assert!(got_partial, "流中途 Trap 前已写出的首块应先到达客户端");
    assert!(got_err, "流中途 Trap 必须以错误中止流而非伪装为正常 EOF");

    tokio::time::sleep(Duration::from_millis(80)).await;
    let pipe = admin.pipeline().await.expect("pipeline");
    assert_eq!(pipe.live_body_handles, 0, "流中途 Trap 后句柄必须归零");
    let st = admin.protocol().await.expect("protocol status");
    assert!(st.translations_failed >= 2);
}

/// E2E-PROTO-005：多实例对等联邦单跳入口节点兜底转换 + 安全域防外泄门禁优先于转换。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn e2e_proto_005_federated_peer_fallback_translation_and_zone_gate() {
    let (up, _) = start_four_protocol_upstream().await;
    up.handler("POST", "/peer-b-ant/v1/messages", |seen| {
        let model = seen.json()["model"]
            .as_str()
            .unwrap_or("claude-b")
            .to_string();
        Some(Reply::json(
            200,
            &json!({
                "id": "msg_peer_b",
                "type": "message",
                "role": "assistant",
                "model": model,
                "content": [{"type": "text", "text": "Hello from peer-b anthropic!"}],
                "stop_reason": "end_turn",
                "usage": {"input_tokens": 9, "output_tokens": 5}
            }),
        ))
    });

    // Peer Node B（内网节点，不装 protocol 插件，仅暴露 anthropic 模型 claude-remote）
    let home_b = tempfile::tempdir().expect("home_b");
    install_gateway_plugin(
        home_b.path(),
        "e2e-router",
        zenpie_host::Slot::Router,
        false,
    );
    install_gateway_plugin(
        home_b.path(),
        "e2e-provider",
        zenpie_host::Slot::Provider,
        true,
    );
    let daemon_b = Daemon::start(home_b.path(), &DaemonOptions::default());
    let admin_b = daemon_b.admin_client();
    activate(&admin_b, "e2e-router").await;
    activate(&admin_b, "e2e-provider").await;
    admin_b
        .put_settings(
            "e2e-provider",
            "default",
            &json!({"base_url": format!("{}/peer-b-ant", up.base_url())}),
        )
        .await
        .expect("b provider");
    admin_b
        .put_settings(
            "e2e-router",
            "default",
            &json!({
                "routes": [{
                    "name": "claude-remote",
                    "candidates": [{
                        "plugin": "e2e-provider",
                        "provider": "passthrough",
                        "model": "claude-b",
                        "protocol": "anthropic"
                    }]
                }]
            }),
        )
        .await
        .expect("b router");
    let peer_b_key = issue_api_key(&admin_b, "from-entry").await;

    // Entry Node A（本机节点，激活 protocol 插件）
    let home_a = tempfile::tempdir().expect("home_a");
    install_gateway_plugin(
        home_a.path(),
        "e2e-router",
        zenpie_host::Slot::Router,
        false,
    );
    install_protocol_plugin(home_a.path(), "e2e-protocol");
    let daemon_a = Daemon::start(home_a.path(), &DaemonOptions::default());
    let admin_a = daemon_a.admin_client();
    activate(&admin_a, "e2e-router").await;
    activate(&admin_a, "e2e-protocol").await;

    admin_a
        .add_peer(&AddPeerRequest {
            id: "peer-b".into(),
            name: "Peer B".into(),
            zone: Some(NetworkZone::Intranet),
            env: Some("corp".into()),
            inference_url: daemon_b.inference_url(),
            api_key: peer_b_key.clone(),
            admin_url: None,
            proxy: Some("direct".into()),
            extra_roots: vec![],
            allow_insecure_http: true,
            enabled: true,
        })
        .await
        .expect("add peer-b");
    let refreshed = admin_a.probe_peer("peer-b").await.expect("refresh peer-b");
    assert!(
        refreshed.model_count >= 1,
        "peer-b 应上报 claude-remote 目录：{refreshed:?}"
    );

    admin_a
        .add_peer(&AddPeerRequest {
            id: "peer-down".into(),
            name: "Down Intranet".into(),
            zone: Some(NetworkZone::Intranet),
            env: None,
            inference_url: "http://127.0.0.1:1".into(),
            api_key: "sk-unused".into(),
            admin_url: None,
            proxy: Some("direct".into()),
            extra_roots: vec![],
            allow_insecure_http: true,
            enabled: false,
        })
        .await
        .expect("add peer-down");
    admin_a
        .add_peer(&AddPeerRequest {
            id: "peer-ext".into(),
            name: "External Peer".into(),
            zone: Some(NetworkZone::External),
            env: None,
            inference_url: daemon_b.inference_url(),
            api_key: peer_b_key,
            admin_url: None,
            proxy: Some("direct".into()),
            extra_roots: vec![],
            allow_insecure_http: true,
            enabled: true,
        })
        .await
        .expect("add peer-ext");
    admin_a
        .put_settings(
            "e2e-router",
            "default",
            &json!({
                "routes": [{
                    "name": "zone-guarded",
                    "allow_cross_zone_fallback": false,
                    "candidates": [
                        {"target": "peer", "peer_id": "peer-down", "model": "claude-remote"},
                        {"target": "peer", "peer_id": "peer-ext", "model": "claude-remote", "protocol": "anthropic"}
                    ]
                }]
            }),
        )
        .await
        .expect("a router");
    let entry_key = issue_api_key(&admin_a, "entry-client").await;

    // 1. OpenAI Chat 请求 peer-b/claude-remote：入口节点 A 兜底转成 Anthropic 单跳发给 Peer B 并转回 OpenAI Chat
    let resp = send_protocol_request(
        &daemon_a.inference_url(),
        &entry_key,
        "openai_chat",
        "peer-b/claude-remote",
        false,
        json!({}),
    )
    .await;
    assert_eq!(resp.status(), 200);
    let body = resp_json(resp).await;
    assert_eq!(
        body["choices"][0]["message"]["content"],
        "Hello from peer-b anthropic!"
    );

    let traces_b = admin_b.requests(None, 5).await.expect("traces b");
    assert!(!traces_b.is_empty());
    assert_eq!(traces_b[0].via.len(), 1, "Peer B 应记录单跳 via");

    let st_after_ok = admin_a.protocol().await.expect("status a");
    assert_eq!(st_after_ok.translations_ok, 1);

    // 2. 安全域防外泄门禁优先于转换：zone-guarded 拦截跳向 peer-ext，绝不触发 protocol 插件转换
    let r_blocked = send_protocol_request(
        &daemon_a.inference_url(),
        &entry_key,
        "openai_chat",
        "zone-guarded",
        false,
        json!({}),
    )
    .await;
    assert_eq!(r_blocked.status(), 503);
    let st_after_blocked = admin_a.protocol().await.expect("status a after block");
    assert_eq!(
        st_after_blocked.translations_ok, 1,
        "被安全域门禁拦截的候选不得调用转换插件"
    );
    assert_eq!(st_after_blocked.translations_failed, 0);
    let _ = federation_headers::HOPS_REMAINING;
}

/// E2E-PROTO-006：独占槽位热切换在途流排空 + 停用回退。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn e2e_proto_006_exclusive_hot_switch_drain_and_disable_fallback() {
    let (up, _) = start_four_protocol_upstream().await;
    up.handler("POST", "/ant-drain/v1/messages", |_| {
        let e1 = "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"id\":\"m_d\",\"model\":\"claude-d\",\"usage\":{\"input_tokens\":4,\"output_tokens\":0}}}\n\nevent: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"PART1_\"}}\n\n".to_string();
        let e2 = "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"PART2_DONE\"}}\n\n".to_string();
        let e3 = "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n".to_string();
        Some(raw_sse(vec![e1, e2, e3], Duration::from_millis(160)))
    });

    let home = tempfile::tempdir().expect("home");
    install_gateway_plugin(home.path(), "e2e-router", zenpie_host::Slot::Router, false);
    install_gateway_plugin(
        home.path(),
        "e2e-provider",
        zenpie_host::Slot::Provider,
        true,
    );
    install_protocol_plugin(home.path(), "e2e-protocol-v1");
    install_protocol_plugin(home.path(), "e2e-protocol-v2");

    let d = Daemon::start(home.path(), &DaemonOptions::default());
    let admin = d.admin_client();
    activate(&admin, "e2e-router").await;
    activate(&admin, "e2e-provider").await;
    activate(&admin, "e2e-protocol-v1").await;

    admin
        .put_settings(
            "e2e-provider",
            "default",
            &json!({"base_url": format!("{}/ant-drain", up.base_url())}),
        )
        .await
        .expect("provider");
    admin
        .put_settings(
            "e2e-router",
            "default",
            &json!({
                "routes": [{
                    "name": "claude-drain",
                    "candidates": [{
                        "plugin": "e2e-provider",
                        "provider": "passthrough",
                        "model": "claude-d",
                        "protocol": "anthropic"
                    }]
                }]
            }),
        )
        .await
        .expect("router");
    let key = issue_api_key(&admin, "proto-006").await;

    // 1. 发起长 SSE 流，并在收到首块后立即把独占 protocol 插件热切换为 e2e-protocol-v2
    let resp = send_protocol_request(
        &d.inference_url(),
        &key,
        "openai_chat",
        "claude-drain",
        true,
        json!({}),
    )
    .await;
    assert_eq!(resp.status(), 200);
    let mut stream = resp.bytes_stream();
    let mut full = String::new();
    let mut switched = false;
    let switch_admin = d.admin_client();
    let mut switch_handle = None;

    while let Some(chunk) = stream.next().await {
        let bytes = chunk.expect("chunk");
        full.push_str(&String::from_utf8_lossy(&bytes));
        if !switched && full.contains("PART1_") {
            switched = true;
            let a = switch_admin.clone();
            switch_handle = Some(tokio::spawn(async move {
                a.disable("e2e-protocol-v1").await.expect("disable v1");
                activate(&a, "e2e-protocol-v2").await;
            }));
        }
    }
    assert!(
        full.contains("PART1_") && full.contains("PART2_DONE"),
        "热切换期间在途 SSE 流必须完整排空：{full}"
    );
    switch_handle.expect("spawned switch").await.expect("join");

    // 2. 切换后新请求命中 e2e-protocol-v2
    let st_v2 = admin.protocol().await.expect("status v2");
    assert_eq!(st_v2.active_plugin.as_deref(), Some("e2e-protocol-v2"));
    let r_v2 = send_protocol_request(
        &d.inference_url(),
        &key,
        "openai_chat",
        "claude-drain",
        true,
        json!({}),
    )
    .await;
    assert_eq!(r_v2.status(), 200);
    let body_v2 = r_v2.text().await.expect("v2 body");
    assert!(body_v2.contains("PART2_DONE"));

    // 3. 停用全部 protocol 插件：/v1beta/models 立即收敛、/v1/models 去除 translated 标记且异协议请求回退为 404
    admin.disable("e2e-protocol-v2").await.expect("disable v2");
    let st_none = admin.protocol().await.expect("status none");
    assert!(st_none.active_plugin.is_none());

    let gem_models = resp_json(
        http_client()
            .get(format!("{}/v1beta/models", d.inference_url()))
            .header("x-goog-api-key", &key)
            .send()
            .await
            .expect("gemini models"),
    )
    .await;
    assert!(
        gem_models["models"].as_array().expect("models").is_empty(),
        "停用 protocol 后 /v1beta/models 应收敛掉 Anthropic-only 模型"
    );
    let models = resp_json(
        http_client()
            .get(format!("{}/v1/models", d.inference_url()))
            .header("authorization", format!("Bearer {key}"))
            .send()
            .await
            .expect("models"),
    )
    .await;
    assert!(
        models["data"]
            .as_array()
            .expect("data")
            .iter()
            .all(|m| m.get("translated").is_none()),
        "停用 protocol 后 /v1/models 不应再含 translated 标记"
    );
    let r_404 = send_protocol_request(
        &d.inference_url(),
        &key,
        "openai_chat",
        "claude-drain",
        false,
        json!({}),
    )
    .await;
    assert_eq!(r_404.status(), 404);
}

/// E2E-PROTO-007：高并发流式跨协议（20 路并发含 4 路中途取消）稳定性、指标与句柄归零验证。
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_proto_007_concurrent_sse_streams_cancellation_and_handle_leak_check() {
    let (up, _) = start_four_protocol_upstream().await;
    up.handler("POST", "/ant-conc/v1/messages", |_| {
        let mut chunks = vec![
            "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"id\":\"m_c\",\"model\":\"claude-c\",\"usage\":{\"input_tokens\":10,\"output_tokens\":0}}}\n\n".to_string(),
        ];
        for i in 0..8 {
            chunks.push(format!(
                "event: content_block_delta\ndata: {{\"type\":\"content_block_delta\",\"index\":0,\"delta\":{{\"type\":\"text_delta\",\"text\":\"tok{i}_\"}}}}\n\n"
            ));
        }
        chunks.push(
            "event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":8}}\n\nevent: message_stop\ndata: {\"type\":\"message_stop\"}\n\n".to_string(),
        );
        Some(raw_sse(chunks, Duration::from_millis(12)))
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

    let d = Daemon::start(home.path(), &DaemonOptions::default());
    let admin = d.admin_client();
    activate(&admin, "e2e-router").await;
    activate(&admin, "e2e-provider").await;
    activate(&admin, "e2e-protocol").await;

    admin
        .put_settings(
            "e2e-provider",
            "default",
            &json!({"base_url": format!("{}/ant-conc", up.base_url())}),
        )
        .await
        .expect("provider");
    admin
        .put_settings(
            "e2e-router",
            "default",
            &json!({
                "routes": [{
                    "name": "claude-conc",
                    "candidates": [{
                        "plugin": "e2e-provider",
                        "provider": "passthrough",
                        "model": "claude-c",
                        "protocol": "anthropic"
                    }]
                }]
            }),
        )
        .await
        .expect("router");
    let key = issue_api_key(&admin, "proto-007").await;

    let mut tasks = Vec::new();
    for i in 0..20usize {
        let inf = d.inference_url();
        let k = key.clone();
        let cancel_early = i < 4;
        tasks.push(tokio::spawn(async move {
            let resp =
                send_protocol_request(&inf, &k, "openai_chat", "claude-conc", true, json!({}))
                    .await;
            assert_eq!(resp.status(), 200);
            let mut stream = resp.bytes_stream();
            if cancel_early {
                let _ = stream.next().await;
                drop(stream);
                return;
            }
            let mut body = String::new();
            while let Some(item) = stream.next().await {
                let bytes = item.expect("chunk");
                body.push_str(&String::from_utf8_lossy(&bytes));
            }
            assert!(
                body.contains("tok0_") && body.contains("tok7_"),
                "stream #{i}: {body}"
            );
        }));
    }
    for t in tasks {
        t.await.expect("join");
    }

    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let pipe = admin.pipeline().await.expect("pipeline");
        let st = admin.protocol().await.expect("protocol");
        if pipe.live_body_handles == 0 && st.active_streams == 0 {
            assert!(st.translations_ok >= 16);
            assert_eq!(st.translations_failed, 0);
            break;
        }
        assert!(
            Instant::now() < deadline,
            "句柄或活跃流未归零：handles={}, active_streams={}",
            pipe.live_body_handles,
            st.active_streams
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// 官方 `protocol-bridge` + `router-core` + `provider-std` 联合实测冒烟：
/// 当旁路 `zenpie-plugins` 仓已包含 `core/protocol-bridge/plugin.toml` 时执行，CI 若检出旧版 `zenpie-plugins@main` 则优雅跳过。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn e2e_proto_official_protocol_bridge_and_router_core_smoke() {
    let repo = zenpie_e2e::official::plugins_repo();
    if !repo.join("core/protocol-bridge/plugin.toml").is_file() {
        eprintln!(
            "skip official protocol-bridge smoke: {} does not contain core/protocol-bridge yet",
            repo.display()
        );
        return;
    }

    let (up, _) = start_four_protocol_upstream().await;
    let home = tempfile::tempdir().expect("home");
    zenpie_e2e::official::install_official(home.path(), "core/router-core");
    zenpie_e2e::official::install_official(home.path(), "core/protocol-bridge");
    zenpie_e2e::official::install_official(home.path(), "providers/std");

    let d = Daemon::start(home.path(), &DaemonOptions::default());
    let admin = d.admin_client();
    activate(&admin, "router-core").await;
    activate(&admin, "protocol-bridge").await;
    activate(&admin, "provider-std").await;
    let _: Value = admin
        .put(
            "/api/v1/plugins/provider-std/granted-hosts",
            &json!({"hosts": ["127.0.0.1"]}),
        )
        .await
        .expect("grant host");
    admin
        .put_settings(
            "provider-std",
            "default",
            &json!({
                "instances": {
                    "claude": {"kind": "anthropic", "base_url": format!("{}/anthropic", up.base_url())},
                    "gemini": {"kind": "gemini", "base_url": format!("{}/gemini", up.base_url())}
                }
            }),
        )
        .await
        .expect("provider-std settings");
    for (pool, secret) in [("claude", "sk-ant-test"), ("gemini", "sk-gem-test")] {
        admin
            .add_pool_key(
                "provider-std",
                pool,
                &zenpie_api::AddPoolKeyRequest {
                    label: pool.into(),
                    secret: secret.into(),
                    weight: 1,
                    priority: 0,
                },
            )
            .await
            .expect("pool key");
    }
    admin
        .put_settings(
            "router-core",
            "default",
            &json!({
                "routes": [
                    {"name": "claude-official", "candidates": [
                        {"plugin": "provider-std", "provider": "claude", "model": "claude-up", "protocol": "anthropic"}
                    ]},
                    {"name": "gemini-official", "candidates": [
                        {"plugin": "provider-std", "provider": "gemini", "model": "gemini-up", "protocol": "gemini"}
                    ]}
                ]
            }),
        )
        .await
        .expect("router-core settings");
    let key = issue_api_key(&admin, "official-proto").await;

    // 1. OpenAI Chat -> Anthropic（非流式 + 流式 SSE）
    let r1 = send_protocol_request(
        &d.inference_url(),
        &key,
        "openai_chat",
        "claude-official",
        false,
        json!({}),
    )
    .await;
    assert_eq!(r1.status(), 200);
    let b1 = resp_json(r1).await;
    assert_eq!(
        b1["choices"][0]["message"]["content"],
        "Hello from-anthropic!"
    );
    assert_eq!(
        b1["choices"][0]["message"]["tool_calls"][0]["function"]["name"],
        "get_weather"
    );

    let r1s = send_protocol_request(
        &d.inference_url(),
        &key,
        "openai_chat",
        "claude-official",
        true,
        json!({}),
    )
    .await;
    assert_eq!(r1s.status(), 200);
    let b1s = r1s.text().await.expect("sse");
    assert!(b1s.contains("Hello ") && b1s.contains("from-anthropic!"));

    // 2. OpenAI Responses -> Gemini（非流式 + 流式 SSE）
    let r2 = send_protocol_request(
        &d.inference_url(),
        &key,
        "openai_responses",
        "gemini-official",
        false,
        json!({}),
    )
    .await;
    assert_eq!(r2.status(), 200);
    let b2 = resp_json(r2).await;
    assert_eq!(b2["output_text"], "Hello from-gemini!");

    let r2s = send_protocol_request(
        &d.inference_url(),
        &key,
        "openai_responses",
        "gemini-official",
        true,
        json!({}),
    )
    .await;
    assert_eq!(r2s.status(), 200);
    let b2s = r2s.text().await.expect("sse");
    assert!(b2s.contains("Hello ") && b2s.contains("from-gemini!"));

    let st = admin.protocol().await.expect("status");
    assert_eq!(st.active_plugin.as_deref(), Some("protocol-bridge"));
    assert_eq!(st.translations_ok, 4);
    assert_eq!(st.translations_failed, 0);
}
