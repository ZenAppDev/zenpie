//! Built-in native Rust 4-protocol translation codec (`openai_chat` / `openai_responses` /
//! `anthropic` / `gemini`), used out-of-the-box when no external `Slot::Protocol` Wasm plugin
//! is installed (Route B + `docs/architecture/14-protocol-translation.md`).
//!
//! - Translates requests and non-streaming responses through a Canonical IR covering system
//!   instructions, text, multimodal images, tools / tool_calls / tool_results, thinking /
//!   reasoning blocks, sampling parameters (`max_tokens`, `temperature`, `top_p`, `stop`),
//!   and normalized non-2xx error envelopes.
//! - Translates SSE streams incrementally over [`Body::channel`] with zero full-stream
//!   buffering and RAII active-stream accounting.
//! - Supports both `best_effort` (records lossy warnings) and `strict` (rejects lossy inputs
//!   with [`TranslationError::Rejected`]).

mod decode;
mod encode;
mod sse;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use axum::body::Bytes;
use axum::http::{HeaderMap, HeaderName, HeaderValue};
use base64::Engine as _;
use serde_json::{Value, json};
use zenpie_api::{ProtocolCapabilities, ProtocolPair};
use zenpie_host::bus::PluginError;
use zenpie_host::wasm::Body;

use self::decode::{decode_request, decode_response};
use self::encode::{encode_request, encode_response, translate_error_body};
use self::sse::{SseEncoderState, decode_sse_event, find_sse_sep};
use super::protocol::{TranslationError, normalize_protocol};

/// Built-in protocol backend identifier surfaced in `GET /api/v1/protocol`.
pub(crate) const BUILTIN_PROTOCOL_ID: &str = "builtin";

const PROTOCOLS: [&str; 4] = ["openai_chat", "openai_responses", "anthropic", "gemini"];

/// Full 4x4 directed translation capability matrix provided by the built-in native codec.
pub(crate) fn builtin_capabilities() -> ProtocolCapabilities {
    let mut pairs = Vec::with_capacity(12);
    for from in PROTOCOLS {
        for to in PROTOCOLS {
            if from != to {
                pairs.push(ProtocolPair {
                    from: from.to_string(),
                    to: to.to_string(),
                    streaming: true,
                });
            }
        }
    }
    ProtocolCapabilities {
        schema_version: 1,
        protocols: PROTOCOLS.iter().map(|s| (*s).to_string()).collect(),
        pairs,
        supports_strict: true,
    }
}

fn str_of<'a>(v: &'a Value, k: &str) -> &'a str {
    v.get(k).and_then(Value::as_str).unwrap_or_default()
}

fn wire_header(name: &str, value: &str) -> Value {
    json!({
        "name": name,
        "value": base64::engine::general_purpose::STANDARD.encode(value.as_bytes()),
    })
}

fn filter_wire_headers(headers: &[Value], strip: &[&str]) -> Vec<Value> {
    headers
        .iter()
        .filter(|h| {
            h.get("name")
                .and_then(Value::as_str)
                .is_none_or(|n| !strip.iter().any(|s| s.eq_ignore_ascii_case(n)))
        })
        .cloned()
        .collect()
}

fn decode_wire_headers(headers: &[Value], drop_headers: &[&str]) -> HeaderMap {
    let mut out = HeaderMap::new();
    for h in headers {
        let (Some(name), Some(val_b64)) = (
            h.get("name").and_then(Value::as_str),
            h.get("value").and_then(Value::as_str),
        ) else {
            continue;
        };
        if drop_headers.iter().any(|d| d.eq_ignore_ascii_case(name)) {
            continue;
        }
        let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(val_b64) else {
            continue;
        };
        if let (Ok(n), Ok(v)) = (
            HeaderName::from_bytes(name.as_bytes()),
            HeaderValue::from_bytes(&bytes),
        ) {
            out.append(n, v);
        }
    }
    out
}

// ------------------------------------------------------------------ Canonical IR

#[derive(Debug, Clone)]
enum IrImage {
    Base64 { media_type: String, data: String },
    Url(String),
}

#[derive(Debug, Clone, Default)]
struct IrToolCall {
    id: String,
    name: String,
    arguments: String,
}

#[derive(Debug, Clone, Default)]
struct IrMessage {
    role: String,
    text: String,
    images: Vec<IrImage>,
    tool_calls: Vec<IrToolCall>,
    tool_call_id: Option<String>,
    tool_name: Option<String>,
}

#[derive(Debug, Clone, Default)]
struct IrToolDef {
    name: String,
    description: String,
    parameters: Value,
}

#[derive(Debug, Clone, Default)]
struct IrRequest {
    model: String,
    system: Vec<String>,
    messages: Vec<IrMessage>,
    tools: Vec<IrToolDef>,
    tool_choice: Option<Value>,
    max_tokens: Option<u64>,
    temperature: Option<f64>,
    top_p: Option<f64>,
    stop: Vec<String>,
    stream: bool,
    warnings: Vec<String>,
}

#[derive(Debug, Clone, Default)]
struct IrResponse {
    id: String,
    model: String,
    text: String,
    thinking: Option<String>,
    tool_calls: Vec<IrToolCall>,
    finish_reason: String,
    input_tokens: u64,
    output_tokens: u64,
    warnings: Vec<String>,
}

// ------------------------------------------------------------------ Public entry points

pub(crate) struct BuiltinTranslatedRequest {
    pub(crate) url: String,
    pub(crate) headers: Vec<Value>,
    pub(crate) body: Body,
    pub(crate) meta: Option<Value>,
    pub(crate) warnings: Vec<String>,
}

pub(crate) struct BuiltinTranslatedResponse {
    pub(crate) status: u16,
    pub(crate) headers: HeaderMap,
    pub(crate) body: Body,
    pub(crate) warnings: Vec<String>,
}

/// Built-in native request translation (`M -> N`).
pub(crate) fn translate_request(
    req_ctx: &Value,
    headers: &[Value],
    body: &Bytes,
) -> Result<BuiltinTranslatedRequest, TranslationError> {
    let from = normalize_protocol(str_of(req_ctx, "from_protocol"));
    let to = normalize_protocol(str_of(req_ctx, "to_protocol"));
    let upstream_model = str_of(req_ctx, "upstream_model");
    let stream = req_ctx
        .get("stream")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let strict = str_of(req_ctx, "lossy_mode") == "strict";

    let body_json: Value = serde_json::from_slice(body)
        .map_err(|e| TranslationError::Rejected(format!("请求体 JSON 非法：{e}")))?;
    let ir = decode_request(&from, &body_json, upstream_model, stream)?;
    if strict && !ir.warnings.is_empty() {
        return Err(TranslationError::Rejected(format!(
            "unsupported_feature: {}",
            ir.warnings.join(",")
        )));
    }
    let (target_url, out_body) = encode_request(&to, &ir)?;
    let out_bytes = serde_json::to_vec(&out_body)
        .map_err(|e| TranslationError::Failed(format!("序列化目标请求失败：{e}")))?;

    let mut strip: Vec<&str> = vec!["content-length", "content-type"];
    if to != "anthropic" {
        strip.push("anthropic-version");
        strip.push("anthropic-beta");
    }
    let mut out_headers = filter_wire_headers(headers, &strip);
    out_headers.push(wire_header("content-type", "application/json"));
    if to == "anthropic" {
        let has_version = out_headers.iter().any(|h| {
            h.get("name")
                .and_then(Value::as_str)
                .is_some_and(|n| n.eq_ignore_ascii_case("anthropic-version"))
        });
        if !has_version {
            out_headers.push(wire_header("anthropic-version", "2023-06-01"));
        }
    }

    Ok(BuiltinTranslatedRequest {
        url: target_url,
        headers: out_headers,
        body: Body::from_bytes(out_bytes),
        meta: Some(json!({
            "inbound_model": str_of(req_ctx, "inbound_model"),
        })),
        warnings: ir.warnings,
    })
}

struct ActiveStreamGuard(Arc<AtomicUsize>);

impl Drop for ActiveStreamGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

/// Built-in native response translation (`N -> M`), supporting non-streaming JSON, normalized
/// non-2xx errors, and zero-buffering incremental SSE streaming.
pub(crate) async fn translate_response(
    resp_ctx: &Value,
    status: u16,
    headers: &[Value],
    mut body: Body,
    drop_headers: &[&str],
    active_streams: &Arc<AtomicUsize>,
) -> Result<BuiltinTranslatedResponse, TranslationError> {
    let from = normalize_protocol(str_of(resp_ctx, "from_protocol"));
    let to = normalize_protocol(str_of(resp_ctx, "to_protocol"));
    let inbound_model = str_of(resp_ctx, "inbound_model").to_string();
    let is_error = resp_ctx
        .get("is_error")
        .and_then(Value::as_bool)
        .unwrap_or(false)
        || status >= 400;
    let stream = resp_ctx
        .get("stream")
        .and_then(Value::as_bool)
        .unwrap_or(false)
        && !is_error;

    if is_error {
        let raw = body
            .collect()
            .await
            .map_err(|e| TranslationError::Failed(e.message))?;
        let err_json = translate_error_body(&to, status, &raw);
        let bytes = serde_json::to_vec(&err_json)
            .map_err(|e| TranslationError::Failed(format!("序列化错误体失败：{e}")))?;
        let mut out_headers = decode_wire_headers(headers, drop_headers);
        out_headers.remove("content-length");
        out_headers.remove("content-encoding");
        out_headers.insert(
            HeaderName::from_static("content-type"),
            HeaderValue::from_static("application/json"),
        );
        return Ok(BuiltinTranslatedResponse {
            status,
            headers: out_headers,
            body: Body::from_bytes(bytes),
            warnings: Vec::new(),
        });
    }

    if !stream {
        let raw = body
            .collect()
            .await
            .map_err(|e| TranslationError::Failed(e.message))?;
        let body_json: Value = serde_json::from_slice(&raw)
            .map_err(|e| TranslationError::Failed(format!("上游响应 JSON 非法：{e}")))?;
        let ir = decode_response(&from, &body_json, &inbound_model);
        let encoded = encode_response(&to, &ir);
        let bytes = serde_json::to_vec(&encoded)
            .map_err(|e| TranslationError::Failed(format!("序列化响应失败：{e}")))?;
        let mut out_headers = decode_wire_headers(headers, drop_headers);
        out_headers.remove("content-length");
        out_headers.remove("content-encoding");
        out_headers.insert(
            HeaderName::from_static("content-type"),
            HeaderValue::from_static("application/json"),
        );
        return Ok(BuiltinTranslatedResponse {
            status,
            headers: out_headers,
            body: Body::from_bytes(bytes),
            warnings: ir.warnings,
        });
    }

    let mut out_headers = decode_wire_headers(headers, drop_headers);
    out_headers.remove("content-length");
    out_headers.remove("content-encoding");
    out_headers.insert(
        HeaderName::from_static("content-type"),
        HeaderValue::from_static("text/event-stream; charset=utf-8"),
    );

    let (tx, out_body) = Body::channel(zenpie_host::wasm::PIPE_CAPACITY);
    active_streams.fetch_add(1, Ordering::Relaxed);
    let guard = ActiveStreamGuard(Arc::clone(active_streams));

    tokio::spawn(async move {
        let _guard = guard;
        let mut pending: Vec<u8> = Vec::new();
        let mut encoder = SseEncoderState::default();
        let mut out_buf = String::new();

        while let Some(item) = body.next_chunk().await {
            match item {
                Ok(chunk) => {
                    pending.extend_from_slice(&chunk);
                    while let Some((pos, sep_len)) = find_sse_sep(&pending) {
                        let block: Vec<u8> = pending.drain(..pos).collect();
                        pending.drain(..sep_len);
                        let text = String::from_utf8_lossy(&block);
                        let mut data_lines = Vec::new();
                        for line in text.lines() {
                            if let Some(rest) = line.strip_prefix("data:") {
                                data_lines.push(rest.trim_start_matches(' '));
                            }
                        }
                        if data_lines.is_empty() {
                            continue;
                        }
                        let data = data_lines.join("\n");
                        let events = decode_sse_event(&from, &data);
                        if !events.is_empty() {
                            out_buf.clear();
                            for ev in events {
                                encoder.encode(&to, &inbound_model, ev, &mut out_buf);
                            }
                            if !out_buf.is_empty()
                                && tx
                                    .send(Ok(Bytes::from(out_buf.as_bytes().to_vec())))
                                    .await
                                    .is_err()
                            {
                                return;
                            }
                        }
                    }
                }
                Err(e) => {
                    let _ = tx
                        .send(Err(PluginError::internal(format!(
                            "上游流式响应中断：{}",
                            e.message
                        ))))
                        .await;
                    return;
                }
            }
        }

        // Flush any trailing unterminated SSE frame, then ensure terminal event is emitted.
        out_buf.clear();
        if !pending.is_empty() {
            let text = String::from_utf8_lossy(&pending);
            let data_lines: Vec<&str> = text
                .lines()
                .filter_map(|l| l.strip_prefix("data:").map(|r| r.trim_start_matches(' ')))
                .collect();
            if !data_lines.is_empty() {
                let data = data_lines.join("\n");
                for ev in decode_sse_event(&from, &data) {
                    encoder.encode(&to, &inbound_model, ev, &mut out_buf);
                }
            }
        }
        encoder.finish_eof(&to, &inbound_model, &mut out_buf);
        if !out_buf.is_empty() {
            let _ = tx.send(Ok(Bytes::from(out_buf.into_bytes()))).await;
        }
    });

    Ok(BuiltinTranslatedResponse {
        status,
        headers: out_headers,
        body: out_body,
        warnings: Vec::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_request(proto: &str) -> Value {
        match proto {
            "openai_chat" => json!({
                "model": "m-in",
                "messages": [
                    {"role": "system", "content": "Be brief."},
                    {"role": "user", "content": "Weather in Tokyo?"}
                ],
                "tools": [{
                    "type": "function",
                    "function": {
                        "name": "get_weather",
                        "description": "Get weather",
                        "parameters": {"type": "object", "properties": {"city": {"type": "string"}}}
                    }
                }],
                "max_tokens": 256,
                "temperature": 0.2
            }),
            "openai_responses" => json!({
                "model": "m-in",
                "instructions": "Be brief.",
                "input": [{"role": "user", "content": "Weather in Tokyo?"}],
                "tools": [{
                    "type": "function",
                    "name": "get_weather",
                    "description": "Get weather",
                    "parameters": {"type": "object", "properties": {"city": {"type": "string"}}}
                }],
                "max_output_tokens": 256,
                "temperature": 0.2
            }),
            "anthropic" => json!({
                "model": "m-in",
                "system": "Be brief.",
                "max_tokens": 256,
                "temperature": 0.2,
                "messages": [{"role": "user", "content": "Weather in Tokyo?"}],
                "tools": [{
                    "name": "get_weather",
                    "description": "Get weather",
                    "input_schema": {"type": "object", "properties": {"city": {"type": "string"}}}
                }]
            }),
            "gemini" => json!({
                "systemInstruction": {"parts": [{"text": "Be brief."}]},
                "contents": [{"role": "user", "parts": [{"text": "Weather in Tokyo?"}]}],
                "generationConfig": {"maxOutputTokens": 256, "temperature": 0.2},
                "tools": [{"functionDeclarations": [{
                    "name": "get_weather",
                    "description": "Get weather",
                    "parameters": {"type": "object", "properties": {"city": {"type": "string"}}}
                }]}]
            }),
            _ => unreachable!(),
        }
    }

    fn sample_response(proto: &str) -> Value {
        match proto {
            "openai_chat" => json!({
                "id": "chatcmpl_1",
                "object": "chat.completion",
                "model": "up-model",
                "choices": [{
                    "index": 0,
                    "message": {
                        "role": "assistant",
                        "content": "Sunny in Tokyo!",
                        "reasoning_content": "checking weather",
                        "tool_calls": [{
                            "id": "call_1",
                            "type": "function",
                            "function": {"name": "get_weather", "arguments": "{\"city\":\"Tokyo\"}"}
                        }]
                    },
                    "finish_reason": "tool_calls"
                }],
                "usage": {"prompt_tokens": 12, "completion_tokens": 8, "total_tokens": 20}
            }),
            "openai_responses" => json!({
                "id": "resp_1",
                "object": "response",
                "status": "completed",
                "model": "up-model",
                "output": [
                    {"type": "reasoning", "summary": [{"type": "summary_text", "text": "checking weather"}]},
                    {"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": "Sunny in Tokyo!"}]},
                    {"type": "function_call", "call_id": "call_1", "name": "get_weather", "arguments": "{\"city\":\"Tokyo\"}"}
                ],
                "usage": {"input_tokens": 12, "output_tokens": 8, "total_tokens": 20}
            }),
            "anthropic" => json!({
                "id": "msg_1",
                "type": "message",
                "role": "assistant",
                "model": "up-model",
                "content": [
                    {"type": "thinking", "thinking": "checking weather"},
                    {"type": "text", "text": "Sunny in Tokyo!"},
                    {"type": "tool_use", "id": "call_1", "name": "get_weather", "input": {"city": "Tokyo"}}
                ],
                "stop_reason": "tool_use",
                "usage": {"input_tokens": 12, "output_tokens": 8}
            }),
            "gemini" => json!({
                "candidates": [{
                    "index": 0,
                    "content": {
                        "role": "model",
                        "parts": [
                            {"text": "checking weather", "thought": true},
                            {"text": "Sunny in Tokyo!"},
                            {"functionCall": {"name": "get_weather", "args": {"city": "Tokyo"}}}
                        ]
                    },
                    "finishReason": "STOP"
                }],
                "usageMetadata": {"promptTokenCount": 12, "candidatesTokenCount": 8, "totalTokenCount": 20}
            }),
            _ => unreachable!(),
        }
    }

    fn sample_sse(proto: &str) -> String {
        match proto {
            "openai_chat" => concat!(
                "data: {\"id\":\"c1\",\"object\":\"chat.completion.chunk\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"Hello \"},\"finish_reason\":null}]}\n\n",
                "data: {\"id\":\"c1\",\"object\":\"chat.completion.chunk\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"world!\"},\"finish_reason\":null}]}\n\n",
                "data: {\"id\":\"c1\",\"object\":\"chat.completion.chunk\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":5,\"completion_tokens\":2}}\n\n",
                "data: [DONE]\n\n"
            ).to_string(),
            "openai_responses" => concat!(
                "event: response.output_text.delta\ndata: {\"type\":\"response.output_text.delta\",\"delta\":\"Hello \"}\n\n",
                "event: response.output_text.delta\ndata: {\"type\":\"response.output_text.delta\",\"delta\":\"world!\"}\n\n",
                "event: response.completed\ndata: {\"type\":\"response.completed\",\"response\":{\"usage\":{\"input_tokens\":5,\"output_tokens\":2}}}\n\n"
            ).to_string(),
            "anthropic" => concat!(
                "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"id\":\"m1\",\"usage\":{\"input_tokens\":5,\"output_tokens\":0}}}\n\n",
                "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"Hello \"}}\n\n",
                "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"world!\"}}\n\n",
                "event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"input_tokens\":5,\"output_tokens\":2}}\n\n",
                "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n"
            ).to_string(),
            "gemini" => concat!(
                "data: {\"candidates\":[{\"index\":0,\"content\":{\"role\":\"model\",\"parts\":[{\"text\":\"Hello \"}]}}]}\n\n",
                "data: {\"candidates\":[{\"index\":0,\"content\":{\"role\":\"model\",\"parts\":[{\"text\":\"world!\"}]}},{\"index\":1}]}\n\n",
                "data: {\"candidates\":[{\"index\":0,\"content\":{\"role\":\"model\",\"parts\":[]},\"finishReason\":\"STOP\"}],\"usageMetadata\":{\"promptTokenCount\":5,\"candidatesTokenCount\":2}}\n\n"
            ).to_string(),
            _ => unreachable!(),
        }
    }

    #[tokio::test]
    async fn translates_all_12_directed_pairs_for_request_response_and_sse() {
        let active = Arc::new(AtomicUsize::new(0));
        assert_eq!(builtin_capabilities().pairs.len(), 12);

        for from in PROTOCOLS {
            for to in PROTOCOLS {
                if from == to {
                    continue;
                }
                // 1. Request translation
                let req_bytes =
                    Bytes::from(serde_json::to_vec(&sample_request(from)).expect("req json"));
                let req_ctx = json!({
                    "from_protocol": from,
                    "to_protocol": to,
                    "inbound_model": "m-in",
                    "upstream_model": "up-model",
                    "stream": false,
                    "lossy_mode": "best_effort",
                });
                let tr_req =
                    translate_request(&req_ctx, &[], &req_bytes).expect("translate request");
                let out_body: Value =
                    serde_json::from_slice(&tr_req.body.collect().await.expect("collect req body"))
                        .expect("valid target req json");
                match to {
                    "openai_chat" => {
                        assert_eq!(tr_req.url, "/v1/chat/completions");
                        assert_eq!(out_body["model"], "up-model");
                        assert_eq!(out_body["tools"][0]["function"]["name"], "get_weather");
                    }
                    "openai_responses" => {
                        assert_eq!(tr_req.url, "/v1/responses");
                        assert_eq!(out_body["instructions"], "Be brief.");
                        assert_eq!(out_body["tools"][0]["name"], "get_weather");
                    }
                    "anthropic" => {
                        assert_eq!(tr_req.url, "/v1/messages");
                        assert_eq!(out_body["system"], "Be brief.");
                        assert_eq!(out_body["tools"][0]["name"], "get_weather");
                    }
                    "gemini" => {
                        assert_eq!(tr_req.url, "/v1beta/models/up-model:generateContent");
                        assert_eq!(
                            out_body["tools"][0]["functionDeclarations"][0]["name"],
                            "get_weather"
                        );
                    }
                    _ => unreachable!(),
                }

                // 2. Non-streaming response translation (upstream `to` -> client `from`)
                let resp_bytes = serde_json::to_vec(&sample_response(to)).expect("resp json");
                let resp_ctx = json!({
                    "from_protocol": to,
                    "to_protocol": from,
                    "inbound_model": "m-in",
                    "stream": false,
                    "is_error": false,
                });
                let tr_resp = translate_response(
                    &resp_ctx,
                    200,
                    &[],
                    Body::from_bytes(resp_bytes),
                    &[],
                    &active,
                )
                .await
                .expect("translate response");
                let out_resp: Value =
                    serde_json::from_slice(&tr_resp.body.collect().await.expect("collect resp"))
                        .expect("valid client resp json");
                assert!(
                    out_resp.to_string().contains("Sunny in Tokyo!"),
                    "{from} <- {to}: {out_resp}"
                );
                assert!(
                    out_resp.to_string().contains("get_weather"),
                    "{from} <- {to}: {out_resp}"
                );

                // 3. Streaming SSE response translation
                let sse_ctx = json!({
                    "from_protocol": to,
                    "to_protocol": from,
                    "inbound_model": "m-in",
                    "stream": true,
                    "is_error": false,
                });
                let tr_sse = translate_response(
                    &sse_ctx,
                    200,
                    &[],
                    Body::from_bytes(sample_sse(to).into_bytes()),
                    &[],
                    &active,
                )
                .await
                .expect("translate sse");
                let sse_text = String::from_utf8(tr_sse.body.collect().await.expect("collect sse"))
                    .expect("utf8");
                assert!(
                    sse_text.contains("Hello ") && sse_text.contains("world!"),
                    "SSE {from} <- {to}: {sse_text}"
                );
                if from == "openai_chat" {
                    assert!(sse_text.contains("data: [DONE]"));
                }
                if from == "anthropic" {
                    assert!(sse_text.contains("event: message_start"));
                    assert!(sse_text.contains("event: message_stop"));
                }
            }
        }
        assert_eq!(active.load(Ordering::Relaxed), 0);
    }

    #[tokio::test]
    async fn strict_mode_rejects_lossy_fields_and_error_envelopes_normalize() {
        let req_bytes = Bytes::from(
            serde_json::to_vec(&json!({
                "model": "claude-3",
                "messages": [{"role": "user", "content": "hi"}],
                "logprobs": true,
                "seed": 42
            }))
            .expect("json"),
        );
        let best_effort_ctx = json!({
            "from_protocol": "openai_chat",
            "to_protocol": "anthropic",
            "upstream_model": "claude-3",
            "stream": false,
            "lossy_mode": "best_effort",
        });
        let ok = translate_request(&best_effort_ctx, &[], &req_bytes).expect("best_effort ok");
        assert!(ok.warnings.iter().any(|w| w == "dropped:logprobs"));
        assert!(ok.warnings.iter().any(|w| w == "dropped:seed"));

        let strict_ctx = json!({
            "from_protocol": "openai_chat",
            "to_protocol": "anthropic",
            "upstream_model": "claude-3",
            "stream": false,
            "lossy_mode": "strict",
        });
        let err = translate_request(&strict_ctx, &[], &req_bytes)
            .err()
            .expect("strict must reject");
        assert!(matches!(err, TranslationError::Rejected(_)));

        let active = Arc::new(AtomicUsize::new(0));
        let err_resp = translate_response(
            &json!({
                "from_protocol": "anthropic",
                "to_protocol": "gemini",
                "inbound_model": "m",
                "is_error": true,
            }),
            400,
            &[],
            Body::from_bytes(
                br#"{"type":"error","error":{"type":"invalid_request_error","message":"bad arg"}}"#
                    .to_vec(),
            ),
            &[],
            &active,
        )
        .await
        .expect("error translation");
        let parsed: Value =
            serde_json::from_slice(&err_resp.body.collect().await.expect("bytes")).expect("json");
        assert_eq!(parsed["error"]["code"], 400);
        assert_eq!(parsed["error"]["status"], "INVALID_ARGUMENT");
        assert_eq!(parsed["error"]["message"], "bad arg");
    }

    #[test]
    fn hosted_search_tools_drop_cleanly_without_emitting_fake_function_tools() {
        // Anthropic web_search_20250305 -> OpenAI Chat must NOT emit a fake function tool
        let anth_bytes = Bytes::from(
            serde_json::to_vec(&json!({
                "model": "claude-sonnet-4-6",
                "max_tokens": 128,
                "messages": [{"role": "user", "content": "news"}],
                "tools": [
                    {"type": "web_search_20250305", "name": "web_search"},
                    {"name": "calc", "input_schema": {"type": "object", "properties": {}}}
                ]
            }))
            .expect("json"),
        );
        let out_anth = translate_request(
            &json!({
                "from_protocol": "anthropic",
                "to_protocol": "openai_chat",
                "upstream_model": "gpt-4o",
                "stream": false,
                "lossy_mode": "best_effort"
            }),
            &[],
            &anth_bytes,
        )
        .expect("anth translate");
        assert!(
            out_anth
                .warnings
                .iter()
                .any(|w| w == "dropped:hosted_tool:web_search_20250305")
        );

        // OpenAI Responses web_search -> Anthropic must NOT emit an empty-name function tool
        let resp_bytes = Bytes::from(
            serde_json::to_vec(&json!({
                "model": "gpt-5",
                "input": "news",
                "tools": [{"type": "web_search"}]
            }))
            .expect("json"),
        );
        let out_resp = translate_request(
            &json!({
                "from_protocol": "openai_responses",
                "to_protocol": "anthropic",
                "upstream_model": "claude-sonnet-4-6",
                "stream": false,
                "lossy_mode": "best_effort"
            }),
            &[],
            &resp_bytes,
        )
        .expect("resp translate");
        assert!(
            out_resp
                .warnings
                .iter()
                .any(|w| w == "dropped:hosted_tool:web_search")
        );

        // Gemini googleSearch -> OpenAI Chat records dropped warning
        let gm_bytes = Bytes::from(
            serde_json::to_vec(&json!({
                "contents": [{"role": "user", "parts": [{"text": "news"}]}],
                "tools": [{"googleSearch": {}}]
            }))
            .expect("json"),
        );
        let out_gm = translate_request(
            &json!({
                "from_protocol": "gemini",
                "to_protocol": "openai_chat",
                "upstream_model": "gpt-4o",
                "stream": false,
                "lossy_mode": "best_effort"
            }),
            &[],
            &gm_bytes,
        )
        .expect("gm translate");
        assert!(
            out_gm
                .warnings
                .iter()
                .any(|w| w == "dropped:hosted_tool:googleSearch")
        );
    }
}
