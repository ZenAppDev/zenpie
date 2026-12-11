//! 协议转换夹具：非流式响应与错误响应解码/编码。

use serde_json::{Map, Value, json};

use super::request::IrToolCall;
use crate::str_of;

#[derive(Debug, Default)]
pub(super) struct IrResponse {
    id: String,
    model: String,
    text: String,
    thinking: Option<String>,
    tool_calls: Vec<IrToolCall>,
    finish_reason: String,
    input_tokens: u64,
    output_tokens: u64,
    pub(super) warnings: Vec<String>,
}

pub(super) fn decode_response(from: &str, body: &Value, fallback_model: &str) -> IrResponse {
    let mut ir = IrResponse {
        id: "resp_zenpie".into(),
        model: fallback_model.to_string(),
        finish_reason: "stop".into(),
        ..IrResponse::default()
    };
    match from {
        "openai_chat" => {
            if let Some(id) = body.get("id").and_then(Value::as_str) {
                ir.id = id.to_string();
            }
            if let Some(m) = body.get("model").and_then(Value::as_str) {
                ir.model = m.to_string();
            }
            if let Some(c0) = body.pointer("/choices/0") {
                ir.text = c0
                    .pointer("/message/content")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                ir.thinking = c0
                    .pointer("/message/reasoning_content")
                    .and_then(Value::as_str)
                    .map(str::to_string);
                if let Some(tcs) = c0.pointer("/message/tool_calls").and_then(Value::as_array) {
                    for tc in tcs {
                        ir.tool_calls.push(IrToolCall {
                            id: str_of(tc, "id").to_string(),
                            name: str_of(&tc["function"], "name").to_string(),
                            arguments: str_of(&tc["function"], "arguments").to_string(),
                        });
                    }
                }
                if let Some(fr) = c0.get("finish_reason").and_then(Value::as_str) {
                    ir.finish_reason = fr.to_string();
                }
            }
            ir.input_tokens = body
                .pointer("/usage/prompt_tokens")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            ir.output_tokens = body
                .pointer("/usage/completion_tokens")
                .and_then(Value::as_u64)
                .unwrap_or(0);
        }
        "openai_responses" => {
            if let Some(id) = body.get("id").and_then(Value::as_str) {
                ir.id = id.to_string();
            }
            if let Some(m) = body.get("model").and_then(Value::as_str) {
                ir.model = m.to_string();
            }
            let mut texts = Vec::new();
            if let Some(out) = body.get("output").and_then(Value::as_array) {
                for item in out {
                    match str_of(item, "type") {
                        "message" => {
                            if let Some(parts) = item.get("content").and_then(Value::as_array) {
                                for p in parts {
                                    if let Some(t) = p.get("text").and_then(Value::as_str) {
                                        texts.push(t.to_string());
                                    }
                                }
                            }
                        }
                        "function_call" => ir.tool_calls.push(IrToolCall {
                            id: str_of(item, "call_id").to_string(),
                            name: str_of(item, "name").to_string(),
                            arguments: str_of(item, "arguments").to_string(),
                        }),
                        "reasoning" => {
                            if let Some(s) = item.pointer("/summary/0/text").and_then(Value::as_str)
                            {
                                ir.thinking = Some(s.to_string());
                            }
                        }
                        _ => {}
                    }
                }
            }
            ir.text = texts.join("");
            if !ir.tool_calls.is_empty() {
                ir.finish_reason = "tool_calls".into();
            }
            ir.input_tokens = body
                .pointer("/usage/input_tokens")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            ir.output_tokens = body
                .pointer("/usage/output_tokens")
                .and_then(Value::as_u64)
                .unwrap_or(0);
        }
        "anthropic" => {
            if let Some(id) = body.get("id").and_then(Value::as_str) {
                ir.id = id.to_string();
            }
            if let Some(m) = body.get("model").and_then(Value::as_str) {
                ir.model = m.to_string();
            }
            let mut texts = Vec::new();
            if let Some(blocks) = body.get("content").and_then(Value::as_array) {
                for b in blocks {
                    match str_of(b, "type") {
                        "text" => texts.push(str_of(b, "text").to_string()),
                        "thinking" => {
                            ir.thinking = Some(str_of(b, "thinking").to_string());
                            if b.get("signature").is_some() {
                                ir.warnings.push("dropped:thinking.signature".into());
                            }
                        }
                        "tool_use" => ir.tool_calls.push(IrToolCall {
                            id: str_of(b, "id").to_string(),
                            name: str_of(b, "name").to_string(),
                            arguments: b
                                .get("input")
                                .map(Value::to_string)
                                .unwrap_or_else(|| "{}".into()),
                        }),
                        _ => {}
                    }
                }
            }
            ir.text = texts.join("");
            ir.finish_reason = match str_of(body, "stop_reason") {
                "tool_use" => "tool_calls".into(),
                "max_tokens" => "length".into(),
                _ => "stop".into(),
            };
            ir.input_tokens = body
                .pointer("/usage/input_tokens")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            ir.output_tokens = body
                .pointer("/usage/output_tokens")
                .and_then(Value::as_u64)
                .unwrap_or(0);
        }
        "gemini" => {
            let mut texts = Vec::new();
            if let Some(parts) = body
                .pointer("/candidates/0/content/parts")
                .and_then(Value::as_array)
            {
                for (i, p) in parts.iter().enumerate() {
                    if p.get("thought").and_then(Value::as_bool) == Some(true) {
                        if let Some(t) = p.get("text").and_then(Value::as_str) {
                            ir.thinking = Some(t.to_string());
                        }
                    } else if let Some(t) = p.get("text").and_then(Value::as_str) {
                        texts.push(t.to_string());
                    } else if let Some(fc) = p.get("functionCall") {
                        ir.tool_calls.push(IrToolCall {
                            id: format!("call_gm_{i}"),
                            name: str_of(fc, "name").to_string(),
                            arguments: fc
                                .get("args")
                                .map(Value::to_string)
                                .unwrap_or_else(|| "{}".into()),
                        });
                    }
                }
            }
            ir.text = texts.join("");
            ir.finish_reason = if !ir.tool_calls.is_empty() {
                "tool_calls".into()
            } else {
                match body
                    .pointer("/candidates/0/finishReason")
                    .and_then(Value::as_str)
                    .unwrap_or("STOP")
                {
                    "MAX_TOKENS" => "length".into(),
                    _ => "stop".into(),
                }
            };
            ir.input_tokens = body
                .pointer("/usageMetadata/promptTokenCount")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            ir.output_tokens = body
                .pointer("/usageMetadata/candidatesTokenCount")
                .and_then(Value::as_u64)
                .unwrap_or(0);
        }
        _ => {}
    }
    ir
}

pub(super) fn encode_response(to: &str, ir: &IrResponse) -> Value {
    match to {
        "openai_chat" => {
            let mut msg = Map::new();
            msg.insert("role".into(), json!("assistant"));
            msg.insert("content".into(), json!(ir.text));
            if let Some(th) = &ir.thinking {
                msg.insert("reasoning_content".into(), json!(th));
            }
            if !ir.tool_calls.is_empty() {
                let tcs: Vec<Value> = ir
                    .tool_calls
                    .iter()
                    .map(|tc| {
                        json!({
                            "id": tc.id,
                            "type": "function",
                            "function": {"name": tc.name, "arguments": tc.arguments},
                        })
                    })
                    .collect();
                msg.insert("tool_calls".into(), Value::Array(tcs));
            }
            json!({
                "id": ir.id,
                "object": "chat.completion",
                "model": ir.model,
                "choices": [{
                    "index": 0,
                    "message": Value::Object(msg),
                    "finish_reason": ir.finish_reason,
                }],
                "usage": {
                    "prompt_tokens": ir.input_tokens,
                    "completion_tokens": ir.output_tokens,
                    "total_tokens": ir.input_tokens + ir.output_tokens,
                }
            })
        }
        "openai_responses" => {
            let mut output = Vec::new();
            if let Some(th) = &ir.thinking {
                output.push(json!({
                    "type": "reasoning",
                    "summary": [{"type": "summary_text", "text": th}],
                }));
            }
            if !ir.text.is_empty() || ir.tool_calls.is_empty() {
                output.push(json!({
                    "type": "message",
                    "role": "assistant",
                    "status": "completed",
                    "content": [{"type": "output_text", "text": ir.text}],
                }));
            }
            for tc in &ir.tool_calls {
                output.push(json!({
                    "type": "function_call",
                    "call_id": tc.id,
                    "name": tc.name,
                    "arguments": tc.arguments,
                }));
            }
            json!({
                "id": ir.id,
                "object": "response",
                "status": "completed",
                "model": ir.model,
                "output": output,
                "usage": {
                    "input_tokens": ir.input_tokens,
                    "output_tokens": ir.output_tokens,
                    "total_tokens": ir.input_tokens + ir.output_tokens,
                }
            })
        }
        "anthropic" => {
            let mut content = Vec::new();
            if let Some(th) = &ir.thinking {
                content.push(json!({"type": "thinking", "thinking": th}));
            }
            if !ir.text.is_empty() || ir.tool_calls.is_empty() {
                content.push(json!({"type": "text", "text": ir.text}));
            }
            for tc in &ir.tool_calls {
                let input: Value =
                    serde_json::from_str(&tc.arguments).unwrap_or_else(|_| json!({}));
                content.push(json!({
                    "type": "tool_use",
                    "id": tc.id,
                    "name": tc.name,
                    "input": input,
                }));
            }
            let stop_reason = match ir.finish_reason.as_str() {
                "tool_calls" => "tool_use",
                "length" => "max_tokens",
                _ => "end_turn",
            };
            json!({
                "id": ir.id,
                "type": "message",
                "role": "assistant",
                "model": ir.model,
                "content": content,
                "stop_reason": stop_reason,
                "usage": {
                    "input_tokens": ir.input_tokens,
                    "output_tokens": ir.output_tokens,
                }
            })
        }
        "gemini" => {
            let mut parts = Vec::new();
            if let Some(th) = &ir.thinking {
                parts.push(json!({"text": th, "thought": true}));
            }
            if !ir.text.is_empty() {
                parts.push(json!({"text": ir.text}));
            }
            for tc in &ir.tool_calls {
                let args: Value = serde_json::from_str(&tc.arguments).unwrap_or_else(|_| json!({}));
                parts.push(json!({"functionCall": {"name": tc.name, "args": args}}));
            }
            let finish = match ir.finish_reason.as_str() {
                "length" => "MAX_TOKENS",
                _ => "STOP",
            };
            json!({
                "candidates": [{
                    "index": 0,
                    "content": {"role": "model", "parts": parts},
                    "finishReason": finish,
                }],
                "usageMetadata": {
                    "promptTokenCount": ir.input_tokens,
                    "candidatesTokenCount": ir.output_tokens,
                    "totalTokenCount": ir.input_tokens + ir.output_tokens,
                }
            })
        }
        _ => json!({}),
    }
}

pub(super) fn translate_error_body(to: &str, status: u16, raw: &[u8]) -> Value {
    let parsed: Value = serde_json::from_slice(raw).unwrap_or(Value::Null);
    let msg = parsed
        .pointer("/error/message")
        .and_then(Value::as_str)
        .or_else(|| parsed.get("message").and_then(Value::as_str))
        .map(str::to_string)
        .unwrap_or_else(|| String::from_utf8_lossy(raw).into_owned());
    let code = parsed
        .pointer("/error/type")
        .or_else(|| parsed.pointer("/error/code"))
        .and_then(Value::as_str)
        .unwrap_or("upstream_error");
    match to {
        "anthropic" => json!({
            "type": "error",
            "error": {"type": code, "message": msg},
        }),
        "gemini" => json!({
            "error": {
                "code": status,
                "status": if status == 429 { "RESOURCE_EXHAUSTED" } else if status == 400 { "INVALID_ARGUMENT" } else { "INTERNAL" },
                "message": msg,
            }
        }),
        _ => json!({
            "error": {"type": code, "code": code, "message": msg},
        }),
    }
}
