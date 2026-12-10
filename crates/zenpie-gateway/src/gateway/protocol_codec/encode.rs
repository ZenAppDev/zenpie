//! Canonical IR encoders and error envelope translators for 4 protocols.

use serde_json::{Map, Value, json};

use super::{IrImage, IrRequest, IrResponse};
use crate::gateway::protocol::TranslationError;

pub(super) fn encode_request(
    to: &str,
    ir: &IrRequest,
) -> Result<(String, Value), TranslationError> {
    match to {
        "openai_chat" => {
            let mut msgs = Vec::new();
            if !ir.system.is_empty() {
                msgs.push(json!({"role": "system", "content": ir.system.join("\n")}));
            }
            for m in &ir.messages {
                if m.role == "tool" {
                    msgs.push(json!({
                        "role": "tool",
                        "tool_call_id": m.tool_call_id.as_deref().unwrap_or("call_0"),
                        "content": m.text,
                    }));
                } else {
                    let mut obj = Map::new();
                    obj.insert("role".into(), json!(m.role));
                    if m.images.is_empty() {
                        obj.insert("content".into(), json!(m.text));
                    } else {
                        let mut parts = Vec::new();
                        if !m.text.is_empty() {
                            parts.push(json!({"type": "text", "text": m.text}));
                        }
                        for img in &m.images {
                            let url = match img {
                                IrImage::Base64 { media_type, data } => {
                                    format!("data:{media_type};base64,{data}")
                                }
                                IrImage::Url(u) => u.clone(),
                            };
                            parts.push(json!({"type": "image_url", "image_url": {"url": url}}));
                        }
                        obj.insert("content".into(), Value::Array(parts));
                    }
                    if !m.tool_calls.is_empty() {
                        let tcs: Vec<Value> = m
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
                        obj.insert("tool_calls".into(), Value::Array(tcs));
                    }
                    msgs.push(Value::Object(obj));
                }
            }
            let mut body = Map::new();
            body.insert("model".into(), json!(ir.model));
            body.insert("messages".into(), Value::Array(msgs));
            body.insert("stream".into(), json!(ir.stream));
            if let Some(mt) = ir.max_tokens {
                body.insert("max_tokens".into(), json!(mt));
            }
            if let Some(t) = ir.temperature {
                body.insert("temperature".into(), json!(t));
            }
            if let Some(tp) = ir.top_p {
                body.insert("top_p".into(), json!(tp));
            }
            if !ir.stop.is_empty() {
                body.insert("stop".into(), json!(ir.stop));
            }
            if !ir.tools.is_empty() {
                let tools: Vec<Value> = ir
                    .tools
                    .iter()
                    .map(|t| {
                        json!({
                            "type": "function",
                            "function": {
                                "name": t.name,
                                "description": t.description,
                                "parameters": t.parameters,
                            }
                        })
                    })
                    .collect();
                body.insert("tools".into(), Value::Array(tools));
            }
            if let Some(tc) = &ir.tool_choice {
                body.insert("tool_choice".into(), tc.clone());
            }
            Ok(("/v1/chat/completions".into(), Value::Object(body)))
        }
        "openai_responses" => {
            let mut input = Vec::new();
            for m in &ir.messages {
                if m.role == "tool" {
                    input.push(json!({
                        "type": "function_call_output",
                        "call_id": m.tool_call_id.as_deref().unwrap_or("call_0"),
                        "output": m.text,
                    }));
                } else {
                    if !m.text.is_empty() || !m.images.is_empty() {
                        if m.images.is_empty() {
                            input.push(json!({"role": m.role, "content": m.text}));
                        } else {
                            let mut parts = Vec::new();
                            if !m.text.is_empty() {
                                parts.push(json!({"type": "input_text", "text": m.text}));
                            }
                            for img in &m.images {
                                let url = match img {
                                    IrImage::Base64 { media_type, data } => {
                                        format!("data:{media_type};base64,{data}")
                                    }
                                    IrImage::Url(u) => u.clone(),
                                };
                                parts.push(json!({"type": "input_image", "image_url": url}));
                            }
                            input.push(json!({"role": m.role, "content": parts}));
                        }
                    }
                    for tc in &m.tool_calls {
                        input.push(json!({
                            "type": "function_call",
                            "call_id": tc.id,
                            "name": tc.name,
                            "arguments": tc.arguments,
                        }));
                    }
                }
            }
            let mut body = Map::new();
            body.insert("model".into(), json!(ir.model));
            body.insert("input".into(), Value::Array(input));
            body.insert("stream".into(), json!(ir.stream));
            if !ir.system.is_empty() {
                body.insert("instructions".into(), json!(ir.system.join("\n")));
            }
            if let Some(mt) = ir.max_tokens {
                body.insert("max_output_tokens".into(), json!(mt));
            }
            if let Some(t) = ir.temperature {
                body.insert("temperature".into(), json!(t));
            }
            if let Some(tp) = ir.top_p {
                body.insert("top_p".into(), json!(tp));
            }
            if !ir.tools.is_empty() {
                let tools: Vec<Value> = ir
                    .tools
                    .iter()
                    .map(|t| {
                        json!({
                            "type": "function",
                            "name": t.name,
                            "description": t.description,
                            "parameters": t.parameters,
                        })
                    })
                    .collect();
                body.insert("tools".into(), Value::Array(tools));
            }
            if let Some(tc) = &ir.tool_choice {
                body.insert("tool_choice".into(), tc.clone());
            }
            Ok(("/v1/responses".into(), Value::Object(body)))
        }
        "anthropic" => {
            let mut msgs = Vec::new();
            for m in &ir.messages {
                if m.role == "tool" {
                    msgs.push(json!({
                        "role": "user",
                        "content": [{
                            "type": "tool_result",
                            "tool_use_id": m.tool_call_id.as_deref().unwrap_or("call_0"),
                            "content": m.text,
                        }]
                    }));
                } else if !m.tool_calls.is_empty() || !m.images.is_empty() {
                    let mut blocks = Vec::new();
                    if !m.text.is_empty() {
                        blocks.push(json!({"type": "text", "text": m.text}));
                    }
                    for img in &m.images {
                        match img {
                            IrImage::Base64 { media_type, data } => blocks.push(json!({
                                "type": "image",
                                "source": {
                                    "type": "base64",
                                    "media_type": media_type,
                                    "data": data,
                                }
                            })),
                            IrImage::Url(u) => blocks.push(json!({
                                "type": "image",
                                "source": {"type": "url", "url": u}
                            })),
                        }
                    }
                    for tc in &m.tool_calls {
                        let input: Value =
                            serde_json::from_str(&tc.arguments).unwrap_or_else(|_| json!({}));
                        blocks.push(json!({
                            "type": "tool_use",
                            "id": tc.id,
                            "name": tc.name,
                            "input": input,
                        }));
                    }
                    msgs.push(json!({"role": m.role, "content": blocks}));
                } else {
                    msgs.push(json!({"role": m.role, "content": m.text}));
                }
            }
            let mut body = Map::new();
            body.insert("model".into(), json!(ir.model));
            body.insert("max_tokens".into(), json!(ir.max_tokens.unwrap_or(4096)));
            body.insert("messages".into(), Value::Array(msgs));
            body.insert("stream".into(), json!(ir.stream));
            if !ir.system.is_empty() {
                body.insert("system".into(), json!(ir.system.join("\n")));
            }
            if let Some(t) = ir.temperature {
                body.insert("temperature".into(), json!(t));
            }
            if let Some(tp) = ir.top_p {
                body.insert("top_p".into(), json!(tp));
            }
            if !ir.stop.is_empty() {
                body.insert("stop_sequences".into(), json!(ir.stop));
            }
            if !ir.tools.is_empty() {
                let tools: Vec<Value> = ir
                    .tools
                    .iter()
                    .map(|t| {
                        json!({
                            "name": t.name,
                            "description": t.description,
                            "input_schema": t.parameters,
                        })
                    })
                    .collect();
                body.insert("tools".into(), Value::Array(tools));
            }
            Ok(("/v1/messages".into(), Value::Object(body)))
        }
        "gemini" => {
            let mut contents = Vec::new();
            for m in &ir.messages {
                if m.role == "tool" {
                    let resp_val: Value =
                        serde_json::from_str(&m.text).unwrap_or_else(|_| json!({"result": m.text}));
                    contents.push(json!({
                        "role": "user",
                        "parts": [{
                            "functionResponse": {
                                "name": m.tool_name.as_deref().unwrap_or("tool"),
                                "response": resp_val,
                            }
                        }]
                    }));
                } else {
                    let role = if m.role == "assistant" {
                        "model"
                    } else {
                        "user"
                    };
                    let mut parts = Vec::new();
                    if !m.text.is_empty() {
                        parts.push(json!({"text": m.text}));
                    }
                    for img in &m.images {
                        match img {
                            IrImage::Base64 { media_type, data } => parts.push(json!({
                                "inlineData": {"mimeType": media_type, "data": data}
                            })),
                            IrImage::Url(u) => parts.push(json!({
                                "fileData": {"fileUri": u}
                            })),
                        }
                    }
                    for tc in &m.tool_calls {
                        let args: Value =
                            serde_json::from_str(&tc.arguments).unwrap_or_else(|_| json!({}));
                        parts.push(json!({"functionCall": {"name": tc.name, "args": args}}));
                    }
                    contents.push(json!({"role": role, "parts": parts}));
                }
            }
            let mut body = Map::new();
            body.insert("contents".into(), Value::Array(contents));
            if !ir.system.is_empty() {
                body.insert(
                    "systemInstruction".into(),
                    json!({"parts": [{"text": ir.system.join("\n")}]}),
                );
            }
            let mut gc = Map::new();
            if let Some(mt) = ir.max_tokens {
                gc.insert("maxOutputTokens".into(), json!(mt));
            }
            if let Some(t) = ir.temperature {
                gc.insert("temperature".into(), json!(t));
            }
            if let Some(tp) = ir.top_p {
                gc.insert("topP".into(), json!(tp));
            }
            if !ir.stop.is_empty() {
                gc.insert("stopSequences".into(), json!(ir.stop));
            }
            if !gc.is_empty() {
                body.insert("generationConfig".into(), Value::Object(gc));
            }
            if !ir.tools.is_empty() {
                let decls: Vec<Value> = ir
                    .tools
                    .iter()
                    .map(|t| {
                        json!({
                            "name": t.name,
                            "description": t.description,
                            "parameters": t.parameters,
                        })
                    })
                    .collect();
                body.insert("tools".into(), json!([{"functionDeclarations": decls}]));
            }
            let path = if ir.stream {
                format!("/v1beta/models/{}:streamGenerateContent?alt=sse", ir.model)
            } else {
                format!("/v1beta/models/{}:generateContent", ir.model)
            };
            Ok((path, Value::Object(body)))
        }
        other => Err(TranslationError::Rejected(format!(
            "不支持的目标协议 `{other}`"
        ))),
    }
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
                "output_text": ir.text,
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
                "status": match status {
                    400 => "INVALID_ARGUMENT",
                    401 | 403 => "PERMISSION_DENIED",
                    404 => "NOT_FOUND",
                    429 => "RESOURCE_EXHAUSTED",
                    502 | 503 => "UNAVAILABLE",
                    504 => "DEADLINE_EXCEEDED",
                    _ => "INTERNAL",
                },
                "message": msg,
            }
        }),
        _ => json!({
            "error": {"type": code, "code": code, "message": msg},
        }),
    }
}
