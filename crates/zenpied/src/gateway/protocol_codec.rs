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

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use axum::body::Bytes;
use axum::http::{HeaderMap, HeaderName, HeaderValue};
use base64::Engine as _;
use serde_json::{Map, Value, json};
use zenpie_api::{ProtocolCapabilities, ProtocolPair};
use zenpie_host::bus::PluginError;
use zenpie_host::wasm::Body;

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

fn has_cache_control(v: &Value) -> bool {
    match v {
        Value::Object(m) => m.contains_key("cache_control") || m.values().any(has_cache_control),
        Value::Array(a) => a.iter().any(has_cache_control),
        _ => false,
    }
}

fn parse_data_url(url: &str) -> Option<IrImage> {
    let rest = url.strip_prefix("data:")?;
    let (meta, data) = rest.split_once(',')?;
    let media_type = meta.strip_suffix(";base64")?.trim();
    if media_type.is_empty() || data.is_empty() {
        return None;
    }
    Some(IrImage::Base64 {
        media_type: media_type.to_string(),
        data: data.to_string(),
    })
}

fn extract_openai_content(v: Option<&Value>) -> (String, Vec<IrImage>) {
    match v {
        Some(Value::String(s)) => (s.clone(), Vec::new()),
        Some(Value::Array(arr)) => {
            let mut texts = Vec::new();
            let mut images = Vec::new();
            for item in arr {
                if let Some(s) = item.as_str() {
                    texts.push(s.to_string());
                    continue;
                }
                let ty = str_of(item, "type");
                match ty {
                    "image_url" | "input_image" => {
                        let url = item
                            .pointer("/image_url/url")
                            .or_else(|| item.get("image_url"))
                            .and_then(Value::as_str)
                            .unwrap_or_default();
                        if !url.is_empty() {
                            if let Some(img) = parse_data_url(url) {
                                images.push(img);
                            } else {
                                images.push(IrImage::Url(url.to_string()));
                            }
                        }
                    }
                    _ => {
                        if let Some(t) = item.get("text").and_then(Value::as_str) {
                            texts.push(t.to_string());
                        }
                    }
                }
            }
            (texts.join("\n"), images)
        }
        _ => (String::new(), Vec::new()),
    }
}

fn extract_stop_sequences(v: Option<&Value>) -> Vec<String> {
    match v {
        Some(Value::String(s)) if !s.is_empty() => vec![s.clone()],
        Some(Value::Array(arr)) => arr
            .iter()
            .filter_map(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect(),
        _ => Vec::new(),
    }
}

fn decode_request(
    from: &str,
    body: &Value,
    upstream_model: &str,
    stream: bool,
) -> Result<IrRequest, TranslationError> {
    let mut ir = IrRequest {
        model: upstream_model.to_string(),
        stream,
        ..IrRequest::default()
    };
    let obj = body
        .as_object()
        .ok_or_else(|| TranslationError::Rejected("请求体必须是 JSON 对象".into()))?;

    match from {
        "openai_chat" => {
            if obj
                .get("logprobs")
                .is_some_and(|v| !v.is_null() && v != &Value::Bool(false))
            {
                ir.warnings.push("dropped:logprobs".into());
            }
            if obj.get("n").and_then(Value::as_u64).is_some_and(|n| n > 1) {
                ir.warnings.push("dropped:n_gt_1".into());
            }
            if obj.get("seed").is_some_and(|v| !v.is_null()) {
                ir.warnings.push("dropped:seed".into());
            }
            ir.max_tokens = obj
                .get("max_completion_tokens")
                .or_else(|| obj.get("max_tokens"))
                .and_then(Value::as_u64);
            ir.temperature = obj.get("temperature").and_then(Value::as_f64);
            ir.top_p = obj.get("top_p").and_then(Value::as_f64);
            ir.stop = extract_stop_sequences(obj.get("stop"));
            ir.tool_choice = obj.get("tool_choice").filter(|v| !v.is_null()).cloned();

            if let Some(msgs) = obj.get("messages").and_then(Value::as_array) {
                for m in msgs {
                    let role = str_of(m, "role");
                    let (text, images) = extract_openai_content(m.get("content"));
                    if matches!(role, "system" | "developer") {
                        if !text.is_empty() {
                            ir.system.push(text);
                        }
                        continue;
                    }
                    let mut tool_calls = Vec::new();
                    if let Some(tcs) = m.get("tool_calls").and_then(Value::as_array) {
                        for tc in tcs {
                            let f = &tc["function"];
                            tool_calls.push(IrToolCall {
                                id: str_of(tc, "id").to_string(),
                                name: str_of(f, "name").to_string(),
                                arguments: str_of(f, "arguments").to_string(),
                            });
                        }
                    }
                    ir.messages.push(IrMessage {
                        role: role.to_string(),
                        text,
                        images,
                        tool_calls,
                        tool_call_id: m
                            .get("tool_call_id")
                            .and_then(Value::as_str)
                            .map(str::to_string),
                        tool_name: m.get("name").and_then(Value::as_str).map(str::to_string),
                    });
                }
            }
            if let Some(tools) = obj.get("tools").and_then(Value::as_array) {
                for t in tools {
                    let ty = t.get("type").and_then(Value::as_str).unwrap_or("function");
                    if ty != "function" && t.get("function").is_none() {
                        ir.warnings.push(format!("dropped:hosted_tool:{ty}"));
                        continue;
                    }
                    let f = t.get("function").unwrap_or(t);
                    let name = str_of(f, "name");
                    if name.is_empty() {
                        continue;
                    }
                    ir.tools.push(IrToolDef {
                        name: name.to_string(),
                        description: str_of(f, "description").to_string(),
                        parameters: f
                            .get("parameters")
                            .cloned()
                            .unwrap_or_else(|| json!({"type": "object", "properties": {}})),
                    });
                }
            }
        }
        "openai_responses" => {
            if obj
                .get("previous_response_id")
                .is_some_and(|v| !v.is_null())
            {
                ir.warnings.push("dropped:previous_response_id".into());
            }
            if let Some(inst) = obj.get("instructions").and_then(Value::as_str)
                && !inst.is_empty()
            {
                ir.system.push(inst.to_string());
            }
            ir.max_tokens = obj.get("max_output_tokens").and_then(Value::as_u64);
            ir.temperature = obj.get("temperature").and_then(Value::as_f64);
            ir.top_p = obj.get("top_p").and_then(Value::as_f64);
            ir.tool_choice = obj.get("tool_choice").filter(|v| !v.is_null()).cloned();

            match obj.get("input") {
                Some(Value::String(s)) => ir.messages.push(IrMessage {
                    role: "user".into(),
                    text: s.clone(),
                    ..IrMessage::default()
                }),
                Some(Value::Array(items)) => {
                    for item in items {
                        let ty = str_of(item, "type");
                        if ty == "function_call" {
                            ir.messages.push(IrMessage {
                                role: "assistant".into(),
                                tool_calls: vec![IrToolCall {
                                    id: str_of(item, "call_id").to_string(),
                                    name: str_of(item, "name").to_string(),
                                    arguments: str_of(item, "arguments").to_string(),
                                }],
                                ..IrMessage::default()
                            });
                        } else if ty == "function_call_output" {
                            ir.messages.push(IrMessage {
                                role: "tool".into(),
                                text: str_of(item, "output").to_string(),
                                tool_call_id: Some(str_of(item, "call_id").to_string()),
                                ..IrMessage::default()
                            });
                        } else {
                            let role = item.get("role").and_then(Value::as_str).unwrap_or("user");
                            let (text, images) = extract_openai_content(item.get("content"));
                            if matches!(role, "system" | "developer") {
                                if !text.is_empty() {
                                    ir.system.push(text);
                                }
                            } else {
                                ir.messages.push(IrMessage {
                                    role: role.to_string(),
                                    text,
                                    images,
                                    ..IrMessage::default()
                                });
                            }
                        }
                    }
                }
                _ => {}
            }
            if let Some(tools) = obj.get("tools").and_then(Value::as_array) {
                for t in tools {
                    let ty = t.get("type").and_then(Value::as_str).unwrap_or("function");
                    if !matches!(ty, "function" | "custom") && t.get("function").is_none() {
                        ir.warnings.push(format!("dropped:hosted_tool:{ty}"));
                        continue;
                    }
                    let f = t.get("function").unwrap_or(t);
                    let name = str_of(f, "name");
                    if name.is_empty() {
                        continue;
                    }
                    ir.tools.push(IrToolDef {
                        name: name.to_string(),
                        description: str_of(f, "description").to_string(),
                        parameters: f
                            .get("parameters")
                            .cloned()
                            .unwrap_or_else(|| json!({"type": "object", "properties": {}})),
                    });
                }
            }
        }
        "anthropic" => {
            if let Some(sys) = obj.get("system") {
                if has_cache_control(sys) {
                    ir.warnings.push("dropped:cache_control".into());
                }
                let (t, _) = extract_openai_content(Some(sys));
                if !t.is_empty() {
                    ir.system.push(t);
                }
            }
            ir.max_tokens = obj.get("max_tokens").and_then(Value::as_u64);
            ir.temperature = obj.get("temperature").and_then(Value::as_f64);
            ir.top_p = obj.get("top_p").and_then(Value::as_f64);
            ir.stop = extract_stop_sequences(obj.get("stop_sequences"));

            if let Some(msgs) = obj.get("messages").and_then(Value::as_array) {
                for m in msgs {
                    if has_cache_control(m) {
                        ir.warnings.push("dropped:cache_control".into());
                    }
                    let role = str_of(m, "role");
                    match m.get("content") {
                        Some(Value::String(s)) => ir.messages.push(IrMessage {
                            role: role.to_string(),
                            text: s.clone(),
                            ..IrMessage::default()
                        }),
                        Some(Value::Array(blocks)) => {
                            let mut text_parts = Vec::new();
                            let mut images = Vec::new();
                            let mut tcs = Vec::new();
                            let mut tool_results = Vec::new();
                            for b in blocks {
                                if b.get("cache_control").is_some() {
                                    ir.warnings.push("dropped:cache_control".into());
                                }
                                match str_of(b, "type") {
                                    "text" => text_parts.push(str_of(b, "text").to_string()),
                                    "image" => {
                                        if let Some(src) = b.get("source") {
                                            match str_of(src, "type") {
                                                "base64" => {
                                                    let mt = str_of(src, "media_type");
                                                    let data = str_of(src, "data");
                                                    if !mt.is_empty() && !data.is_empty() {
                                                        images.push(IrImage::Base64 {
                                                            media_type: mt.to_string(),
                                                            data: data.to_string(),
                                                        });
                                                    }
                                                }
                                                "url" => {
                                                    let u = str_of(src, "url");
                                                    if !u.is_empty() {
                                                        images.push(IrImage::Url(u.to_string()));
                                                    }
                                                }
                                                _ => {}
                                            }
                                        }
                                    }
                                    "tool_use" => tcs.push(IrToolCall {
                                        id: str_of(b, "id").to_string(),
                                        name: str_of(b, "name").to_string(),
                                        arguments: b
                                            .get("input")
                                            .map(Value::to_string)
                                            .unwrap_or_else(|| "{}".into()),
                                    }),
                                    "tool_result" => {
                                        let (tr_text, _) = extract_openai_content(b.get("content"));
                                        tool_results.push(IrMessage {
                                            role: "tool".into(),
                                            text: tr_text,
                                            tool_call_id: Some(
                                                str_of(b, "tool_use_id").to_string(),
                                            ),
                                            ..IrMessage::default()
                                        });
                                    }
                                    "thinking" if b.get("signature").is_some() => {
                                        ir.warnings.push("dropped:thinking.signature".into());
                                    }
                                    _ => {}
                                }
                            }
                            if !text_parts.is_empty() || !images.is_empty() || !tcs.is_empty() {
                                ir.messages.push(IrMessage {
                                    role: role.to_string(),
                                    text: text_parts.join("\n"),
                                    images,
                                    tool_calls: tcs,
                                    ..IrMessage::default()
                                });
                            }
                            ir.messages.extend(tool_results);
                        }
                        _ => {}
                    }
                }
            }
            if let Some(tools) = obj.get("tools").and_then(Value::as_array) {
                for t in tools {
                    if t.get("cache_control").is_some() {
                        ir.warnings.push("dropped:cache_control".into());
                    }
                    if let Some(ty) = t.get("type").and_then(Value::as_str)
                        && !ty.is_empty()
                        && ty != "custom"
                        && t.get("input_schema").is_none()
                    {
                        ir.warnings.push(format!("dropped:hosted_tool:{ty}"));
                        continue;
                    }
                    let name = str_of(t, "name");
                    if name.is_empty() {
                        continue;
                    }
                    ir.tools.push(IrToolDef {
                        name: name.to_string(),
                        description: str_of(t, "description").to_string(),
                        parameters: t
                            .get("input_schema")
                            .cloned()
                            .unwrap_or_else(|| json!({"type": "object", "properties": {}})),
                    });
                }
            }
        }
        "gemini" => {
            if obj.get("safetySettings").is_some() {
                ir.warnings.push("dropped:safetySettings".into());
            }
            if let Some(sys) = obj.get("systemInstruction") {
                let t = sys
                    .get("parts")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|p| p.get("text").and_then(Value::as_str))
                            .collect::<Vec<_>>()
                            .join("\n")
                    })
                    .unwrap_or_default();
                if !t.is_empty() {
                    ir.system.push(t);
                }
            }
            if let Some(gc) = obj.get("generationConfig") {
                ir.max_tokens = gc.get("maxOutputTokens").and_then(Value::as_u64);
                ir.temperature = gc.get("temperature").and_then(Value::as_f64);
                ir.top_p = gc.get("topP").and_then(Value::as_f64);
                ir.stop = extract_stop_sequences(gc.get("stopSequences"));
            }
            if let Some(contents) = obj.get("contents").and_then(Value::as_array) {
                for c in contents {
                    let role = match str_of(c, "role") {
                        "model" => "assistant",
                        _ => "user",
                    };
                    let mut text_parts = Vec::new();
                    let mut images = Vec::new();
                    let mut tcs = Vec::new();
                    let mut trs = Vec::new();
                    if let Some(parts) = c.get("parts").and_then(Value::as_array) {
                        for (idx, p) in parts.iter().enumerate() {
                            if p.get("thoughtSignature").is_some() {
                                ir.warnings.push("dropped:thoughtSignature".into());
                            }
                            if let Some(t) = p.get("text").and_then(Value::as_str) {
                                text_parts.push(t.to_string());
                            } else if let Some(inline) = p.get("inlineData") {
                                let mt = str_of(inline, "mimeType");
                                let data = str_of(inline, "data");
                                if !mt.is_empty() && !data.is_empty() {
                                    images.push(IrImage::Base64 {
                                        media_type: mt.to_string(),
                                        data: data.to_string(),
                                    });
                                }
                            } else if let Some(file_data) = p.get("fileData") {
                                let uri = str_of(file_data, "fileUri");
                                if !uri.is_empty() {
                                    images.push(IrImage::Url(uri.to_string()));
                                }
                            } else if let Some(fc) = p.get("functionCall") {
                                tcs.push(IrToolCall {
                                    id: format!("call_gm_{idx}"),
                                    name: str_of(fc, "name").to_string(),
                                    arguments: fc
                                        .get("args")
                                        .map(Value::to_string)
                                        .unwrap_or_else(|| "{}".into()),
                                });
                            } else if let Some(fr) = p.get("functionResponse") {
                                trs.push(IrMessage {
                                    role: "tool".into(),
                                    text: fr
                                        .get("response")
                                        .map(Value::to_string)
                                        .unwrap_or_default(),
                                    tool_call_id: Some(format!("call_gm_{idx}")),
                                    tool_name: Some(str_of(fr, "name").to_string()),
                                    ..IrMessage::default()
                                });
                            }
                        }
                    }
                    if !text_parts.is_empty() || !images.is_empty() || !tcs.is_empty() {
                        ir.messages.push(IrMessage {
                            role: role.to_string(),
                            text: text_parts.join("\n"),
                            images,
                            tool_calls: tcs,
                            ..IrMessage::default()
                        });
                    }
                    ir.messages.extend(trs);
                }
            }
            if let Some(tools) = obj.get("tools").and_then(Value::as_array) {
                for t in tools {
                    if let Some(g_obj) = t.as_object() {
                        for key in g_obj.keys() {
                            if key != "functionDeclarations" && key != "function_declarations" {
                                ir.warnings.push(format!("dropped:hosted_tool:{key}"));
                            }
                        }
                    }
                    if let Some(decls) = t
                        .get("functionDeclarations")
                        .or_else(|| t.get("function_declarations"))
                        .and_then(Value::as_array)
                    {
                        for d in decls {
                            let name = str_of(d, "name");
                            if name.is_empty() {
                                continue;
                            }
                            ir.tools.push(IrToolDef {
                                name: name.to_string(),
                                description: str_of(d, "description").to_string(),
                                parameters: d
                                    .get("parameters")
                                    .cloned()
                                    .unwrap_or_else(|| json!({"type": "object", "properties": {}})),
                            });
                        }
                    }
                }
            }
        }
        other => {
            return Err(TranslationError::Rejected(format!(
                "不支持的入站协议 `{other}`"
            )));
        }
    }

    ir.warnings.sort();
    ir.warnings.dedup();
    Ok(ir)
}

fn encode_request(to: &str, ir: &IrRequest) -> Result<(String, Value), TranslationError> {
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

fn decode_response(from: &str, body: &Value, fallback_model: &str) -> IrResponse {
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
                    .or_else(|| c0.pointer("/message/reasoning"))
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
            if texts.is_empty()
                && let Some(ot) = body.get("output_text").and_then(Value::as_str)
            {
                ir.text = ot.to_string();
            } else {
                ir.text = texts.join("");
            }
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

fn encode_response(to: &str, ir: &IrResponse) -> Value {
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

fn translate_error_body(to: &str, status: u16, raw: &[u8]) -> Value {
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
                "status": if status == 429 {
                    "RESOURCE_EXHAUSTED"
                } else if status == 400 {
                    "INVALID_ARGUMENT"
                } else if status == 401 || status == 403 {
                    "PERMISSION_DENIED"
                } else {
                    "INTERNAL"
                },
                "message": msg,
            }
        }),
        _ => json!({
            "error": {"type": code, "code": code, "message": msg},
        }),
    }
}

// ------------------------------------------------------------------ Incremental SSE codec

enum IrStreamEvent {
    TextDelta(String),
    ThinkingDelta(String),
    ToolCallStart {
        index: usize,
        id: String,
        name: String,
    },
    ToolCallArgsDelta {
        index: usize,
        delta: String,
    },
    Finish {
        reason: String,
        input_tokens: u64,
        output_tokens: u64,
    },
}

fn decode_sse_event(from: &str, data: &str) -> Vec<IrStreamEvent> {
    let trimmed = data.trim();
    if trimmed.is_empty() || trimmed == "[DONE]" {
        return Vec::new();
    }
    let Ok(v) = serde_json::from_str::<Value>(trimmed) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    match from {
        "openai_chat" => {
            if let Some(c0) = v.pointer("/choices/0") {
                if let Some(t) = c0.pointer("/delta/content").and_then(Value::as_str)
                    && !t.is_empty()
                {
                    out.push(IrStreamEvent::TextDelta(t.to_string()));
                }
                if let Some(th) = c0
                    .pointer("/delta/reasoning_content")
                    .or_else(|| c0.pointer("/delta/reasoning"))
                    .and_then(Value::as_str)
                    && !th.is_empty()
                {
                    out.push(IrStreamEvent::ThinkingDelta(th.to_string()));
                }
                if let Some(tcs) = c0.pointer("/delta/tool_calls").and_then(Value::as_array) {
                    for tc in tcs {
                        let idx = tc.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
                        if let Some(name) = tc.pointer("/function/name").and_then(Value::as_str)
                            && !name.is_empty()
                        {
                            out.push(IrStreamEvent::ToolCallStart {
                                index: idx,
                                id: str_of(tc, "id").to_string(),
                                name: name.to_string(),
                            });
                        }
                        if let Some(args) =
                            tc.pointer("/function/arguments").and_then(Value::as_str)
                            && !args.is_empty()
                        {
                            out.push(IrStreamEvent::ToolCallArgsDelta {
                                index: idx,
                                delta: args.to_string(),
                            });
                        }
                    }
                }
                if let Some(fr) = c0.get("finish_reason").and_then(Value::as_str) {
                    out.push(IrStreamEvent::Finish {
                        reason: fr.to_string(),
                        input_tokens: v
                            .pointer("/usage/prompt_tokens")
                            .and_then(Value::as_u64)
                            .unwrap_or(0),
                        output_tokens: v
                            .pointer("/usage/completion_tokens")
                            .and_then(Value::as_u64)
                            .unwrap_or(0),
                    });
                }
            }
        }
        "openai_responses" => match str_of(&v, "type") {
            "response.output_text.delta" => {
                if let Some(d) = v.get("delta").and_then(Value::as_str) {
                    out.push(IrStreamEvent::TextDelta(d.to_string()));
                }
            }
            "response.reasoning_summary_text.delta" | "response.reasoning_text.delta" => {
                if let Some(d) = v.get("delta").and_then(Value::as_str) {
                    out.push(IrStreamEvent::ThinkingDelta(d.to_string()));
                }
            }
            "response.output_item.added" => {
                if v.pointer("/item/type").and_then(Value::as_str) == Some("function_call") {
                    out.push(IrStreamEvent::ToolCallStart {
                        index: v.get("output_index").and_then(Value::as_u64).unwrap_or(0) as usize,
                        id: v
                            .pointer("/item/call_id")
                            .and_then(Value::as_str)
                            .unwrap_or("call_0")
                            .to_string(),
                        name: v
                            .pointer("/item/name")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_string(),
                    });
                }
            }
            "response.function_call_arguments.delta" => {
                if let Some(d) = v.get("delta").and_then(Value::as_str) {
                    out.push(IrStreamEvent::ToolCallArgsDelta {
                        index: v.get("output_index").and_then(Value::as_u64).unwrap_or(0) as usize,
                        delta: d.to_string(),
                    });
                }
            }
            "response.completed" => out.push(IrStreamEvent::Finish {
                reason: "stop".into(),
                input_tokens: v
                    .pointer("/response/usage/input_tokens")
                    .and_then(Value::as_u64)
                    .unwrap_or(0),
                output_tokens: v
                    .pointer("/response/usage/output_tokens")
                    .and_then(Value::as_u64)
                    .unwrap_or(0),
            }),
            _ => {}
        },
        "anthropic" => match str_of(&v, "type") {
            "content_block_start" => {
                if v.pointer("/content_block/type").and_then(Value::as_str) == Some("tool_use") {
                    out.push(IrStreamEvent::ToolCallStart {
                        index: v.get("index").and_then(Value::as_u64).unwrap_or(0) as usize,
                        id: v
                            .pointer("/content_block/id")
                            .and_then(Value::as_str)
                            .unwrap_or("call_0")
                            .to_string(),
                        name: v
                            .pointer("/content_block/name")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_string(),
                    });
                }
            }
            "content_block_delta" => match v.pointer("/delta/type").and_then(Value::as_str) {
                Some("text_delta") => {
                    if let Some(t) = v.pointer("/delta/text").and_then(Value::as_str) {
                        out.push(IrStreamEvent::TextDelta(t.to_string()));
                    }
                }
                Some("thinking_delta") => {
                    if let Some(t) = v.pointer("/delta/thinking").and_then(Value::as_str) {
                        out.push(IrStreamEvent::ThinkingDelta(t.to_string()));
                    }
                }
                Some("input_json_delta") => {
                    if let Some(p) = v.pointer("/delta/partial_json").and_then(Value::as_str) {
                        out.push(IrStreamEvent::ToolCallArgsDelta {
                            index: v.get("index").and_then(Value::as_u64).unwrap_or(0) as usize,
                            delta: p.to_string(),
                        });
                    }
                }
                _ => {}
            },
            "message_delta" => {
                let reason = match v.pointer("/delta/stop_reason").and_then(Value::as_str) {
                    Some("tool_use") => "tool_calls",
                    Some("max_tokens") => "length",
                    _ => "stop",
                };
                out.push(IrStreamEvent::Finish {
                    reason: reason.into(),
                    input_tokens: v
                        .pointer("/usage/input_tokens")
                        .and_then(Value::as_u64)
                        .unwrap_or(0),
                    output_tokens: v
                        .pointer("/usage/output_tokens")
                        .and_then(Value::as_u64)
                        .unwrap_or(0),
                });
            }
            _ => {}
        },
        "gemini" => {
            if let Some(parts) = v
                .pointer("/candidates/0/content/parts")
                .and_then(Value::as_array)
            {
                for (i, p) in parts.iter().enumerate() {
                    if p.get("thought").and_then(Value::as_bool) == Some(true) {
                        if let Some(t) = p.get("text").and_then(Value::as_str) {
                            out.push(IrStreamEvent::ThinkingDelta(t.to_string()));
                        }
                    } else if let Some(t) = p.get("text").and_then(Value::as_str) {
                        out.push(IrStreamEvent::TextDelta(t.to_string()));
                    } else if let Some(fc) = p.get("functionCall") {
                        out.push(IrStreamEvent::ToolCallStart {
                            index: i,
                            id: format!("call_gm_{i}"),
                            name: str_of(fc, "name").to_string(),
                        });
                        if let Some(args) = fc.get("args") {
                            out.push(IrStreamEvent::ToolCallArgsDelta {
                                index: i,
                                delta: args.to_string(),
                            });
                        }
                    }
                }
            }
            if let Some(fr) = v
                .pointer("/candidates/0/finishReason")
                .and_then(Value::as_str)
            {
                out.push(IrStreamEvent::Finish {
                    reason: if fr == "MAX_TOKENS" { "length" } else { "stop" }.into(),
                    input_tokens: v
                        .pointer("/usageMetadata/promptTokenCount")
                        .and_then(Value::as_u64)
                        .unwrap_or(0),
                    output_tokens: v
                        .pointer("/usageMetadata/candidatesTokenCount")
                        .and_then(Value::as_u64)
                        .unwrap_or(0),
                });
            }
        }
        _ => {}
    }
    out
}

#[derive(Default)]
struct SseEncoderState {
    started: bool,
    finished: bool,
    gemini_pending_tools: BTreeMap<usize, (String, String)>,
}

impl SseEncoderState {
    fn encode(&mut self, to: &str, model: &str, ev: IrStreamEvent, buf: &mut String) {
        if !self.started && to == "anthropic" {
            self.started = true;
            let start = json!({
                "type": "message_start",
                "message": {
                    "id": "msg_zenpie",
                    "type": "message",
                    "role": "assistant",
                    "model": model,
                    "content": [],
                    "usage": {"input_tokens": 0, "output_tokens": 0},
                }
            });
            buf.push_str("event: message_start\ndata: ");
            buf.push_str(&start.to_string());
            buf.push_str("\n\n");
        }

        match to {
            "openai_chat" => match ev {
                IrStreamEvent::TextDelta(t) => {
                    let chunk = json!({
                        "id": "chatcmpl_zenpie",
                        "object": "chat.completion.chunk",
                        "model": model,
                        "choices": [{"index": 0, "delta": {"content": t}, "finish_reason": null}],
                    });
                    buf.push_str("data: ");
                    buf.push_str(&chunk.to_string());
                    buf.push_str("\n\n");
                }
                IrStreamEvent::ThinkingDelta(t) => {
                    let chunk = json!({
                        "id": "chatcmpl_zenpie",
                        "object": "chat.completion.chunk",
                        "model": model,
                        "choices": [{"index": 0, "delta": {"reasoning_content": t}, "finish_reason": null}],
                    });
                    buf.push_str("data: ");
                    buf.push_str(&chunk.to_string());
                    buf.push_str("\n\n");
                }
                IrStreamEvent::ToolCallStart { index, id, name } => {
                    let chunk = json!({
                        "id": "chatcmpl_zenpie",
                        "object": "chat.completion.chunk",
                        "model": model,
                        "choices": [{"index": 0, "delta": {"tool_calls": [{
                            "index": index, "id": id, "type": "function",
                            "function": {"name": name, "arguments": ""}
                        }]}, "finish_reason": null}],
                    });
                    buf.push_str("data: ");
                    buf.push_str(&chunk.to_string());
                    buf.push_str("\n\n");
                }
                IrStreamEvent::ToolCallArgsDelta { index, delta } => {
                    let chunk = json!({
                        "id": "chatcmpl_zenpie",
                        "object": "chat.completion.chunk",
                        "model": model,
                        "choices": [{"index": 0, "delta": {"tool_calls": [{
                            "index": index, "function": {"arguments": delta}
                        }]}, "finish_reason": null}],
                    });
                    buf.push_str("data: ");
                    buf.push_str(&chunk.to_string());
                    buf.push_str("\n\n");
                }
                IrStreamEvent::Finish {
                    reason,
                    input_tokens,
                    output_tokens,
                } => {
                    self.finished = true;
                    let chunk = json!({
                        "id": "chatcmpl_zenpie",
                        "object": "chat.completion.chunk",
                        "model": model,
                        "choices": [{"index": 0, "delta": {}, "finish_reason": reason}],
                        "usage": {
                            "prompt_tokens": input_tokens,
                            "completion_tokens": output_tokens,
                            "total_tokens": input_tokens + output_tokens,
                        }
                    });
                    buf.push_str("data: ");
                    buf.push_str(&chunk.to_string());
                    buf.push_str("\n\ndata: [DONE]\n\n");
                }
            },
            "openai_responses" => match ev {
                IrStreamEvent::TextDelta(t) => {
                    let chunk = json!({"type": "response.output_text.delta", "delta": t});
                    buf.push_str("event: response.output_text.delta\ndata: ");
                    buf.push_str(&chunk.to_string());
                    buf.push_str("\n\n");
                }
                IrStreamEvent::ThinkingDelta(t) => {
                    let chunk =
                        json!({"type": "response.reasoning_summary_text.delta", "delta": t});
                    buf.push_str("event: response.reasoning_summary_text.delta\ndata: ");
                    buf.push_str(&chunk.to_string());
                    buf.push_str("\n\n");
                }
                IrStreamEvent::ToolCallStart { index, id, name } => {
                    let chunk = json!({
                        "type": "response.output_item.added",
                        "output_index": index,
                        "item": {"type": "function_call", "call_id": id, "name": name, "arguments": ""},
                    });
                    buf.push_str("event: response.output_item.added\ndata: ");
                    buf.push_str(&chunk.to_string());
                    buf.push_str("\n\n");
                }
                IrStreamEvent::ToolCallArgsDelta { index, delta } => {
                    let chunk = json!({
                        "type": "response.function_call_arguments.delta",
                        "output_index": index,
                        "delta": delta,
                    });
                    buf.push_str("event: response.function_call_arguments.delta\ndata: ");
                    buf.push_str(&chunk.to_string());
                    buf.push_str("\n\n");
                }
                IrStreamEvent::Finish {
                    input_tokens,
                    output_tokens,
                    ..
                } => {
                    self.finished = true;
                    let chunk = json!({
                        "type": "response.completed",
                        "response": {
                            "id": "resp_zenpie",
                            "object": "response",
                            "status": "completed",
                            "model": model,
                            "usage": {
                                "input_tokens": input_tokens,
                                "output_tokens": output_tokens,
                                "total_tokens": input_tokens + output_tokens,
                            }
                        }
                    });
                    buf.push_str("event: response.completed\ndata: ");
                    buf.push_str(&chunk.to_string());
                    buf.push_str("\n\n");
                }
            },
            "anthropic" => match ev {
                IrStreamEvent::TextDelta(t) => {
                    let chunk = json!({
                        "type": "content_block_delta",
                        "index": 0,
                        "delta": {"type": "text_delta", "text": t},
                    });
                    buf.push_str("event: content_block_delta\ndata: ");
                    buf.push_str(&chunk.to_string());
                    buf.push_str("\n\n");
                }
                IrStreamEvent::ThinkingDelta(t) => {
                    let chunk = json!({
                        "type": "content_block_delta",
                        "index": 0,
                        "delta": {"type": "thinking_delta", "thinking": t},
                    });
                    buf.push_str("event: content_block_delta\ndata: ");
                    buf.push_str(&chunk.to_string());
                    buf.push_str("\n\n");
                }
                IrStreamEvent::ToolCallStart { index, id, name } => {
                    let chunk = json!({
                        "type": "content_block_start",
                        "index": index,
                        "content_block": {"type": "tool_use", "id": id, "name": name, "input": {}},
                    });
                    buf.push_str("event: content_block_start\ndata: ");
                    buf.push_str(&chunk.to_string());
                    buf.push_str("\n\n");
                }
                IrStreamEvent::ToolCallArgsDelta { index, delta } => {
                    let chunk = json!({
                        "type": "content_block_delta",
                        "index": index,
                        "delta": {"type": "input_json_delta", "partial_json": delta},
                    });
                    buf.push_str("event: content_block_delta\ndata: ");
                    buf.push_str(&chunk.to_string());
                    buf.push_str("\n\n");
                }
                IrStreamEvent::Finish {
                    reason,
                    input_tokens,
                    output_tokens,
                } => {
                    self.finished = true;
                    let stop_reason = match reason.as_str() {
                        "tool_calls" => "tool_use",
                        "length" => "max_tokens",
                        _ => "end_turn",
                    };
                    let delta = json!({
                        "type": "message_delta",
                        "delta": {"stop_reason": stop_reason},
                        "usage": {"input_tokens": input_tokens, "output_tokens": output_tokens},
                    });
                    buf.push_str("event: message_delta\ndata: ");
                    buf.push_str(&delta.to_string());
                    buf.push_str("\n\nevent: message_stop\ndata: {\"type\":\"message_stop\"}\n\n");
                }
            },
            "gemini" => match ev {
                IrStreamEvent::TextDelta(t) => {
                    let chunk = json!({"candidates": [{"index": 0, "content": {"role": "model", "parts": [{"text": t}]}}]});
                    buf.push_str("data: ");
                    buf.push_str(&chunk.to_string());
                    buf.push_str("\n\n");
                }
                IrStreamEvent::ThinkingDelta(t) => {
                    let chunk = json!({"candidates": [{"index": 0, "content": {"role": "model", "parts": [{"text": t, "thought": true}]}}]});
                    buf.push_str("data: ");
                    buf.push_str(&chunk.to_string());
                    buf.push_str("\n\n");
                }
                IrStreamEvent::ToolCallStart { index, name, .. } => {
                    self.gemini_pending_tools
                        .insert(index, (name, String::new()));
                }
                IrStreamEvent::ToolCallArgsDelta { index, delta } => {
                    if let Some((_, args)) = self.gemini_pending_tools.get_mut(&index) {
                        args.push_str(&delta);
                    }
                }
                IrStreamEvent::Finish {
                    reason,
                    input_tokens,
                    output_tokens,
                } => {
                    self.finished = true;
                    let mut parts = Vec::new();
                    for (_, (name, raw_args)) in std::mem::take(&mut self.gemini_pending_tools) {
                        let args: Value =
                            serde_json::from_str(&raw_args).unwrap_or_else(|_| json!({}));
                        parts.push(json!({"functionCall": {"name": name, "args": args}}));
                    }
                    let finish = if reason == "length" {
                        "MAX_TOKENS"
                    } else {
                        "STOP"
                    };
                    let chunk = json!({
                        "candidates": [{"index": 0, "content": {"role": "model", "parts": parts}, "finishReason": finish}],
                        "usageMetadata": {
                            "promptTokenCount": input_tokens,
                            "candidatesTokenCount": output_tokens,
                            "totalTokenCount": input_tokens + output_tokens,
                        }
                    });
                    buf.push_str("data: ");
                    buf.push_str(&chunk.to_string());
                    buf.push_str("\n\n");
                }
            },
            _ => {}
        }
    }

    fn finish_eof(&mut self, to: &str, model: &str, buf: &mut String) {
        if self.finished {
            return;
        }
        self.encode(
            to,
            model,
            IrStreamEvent::Finish {
                reason: "stop".into(),
                input_tokens: 0,
                output_tokens: 0,
            },
            buf,
        );
    }
}

fn find_sse_sep(buf: &[u8]) -> Option<(usize, usize)> {
    let mut i = 0;
    while i + 1 < buf.len() {
        if buf[i] == b'\n' && buf[i + 1] == b'\n' {
            return Some((i, 2));
        }
        if i + 3 < buf.len()
            && buf[i] == b'\r'
            && buf[i + 1] == b'\n'
            && buf[i + 2] == b'\r'
            && buf[i + 3] == b'\n'
        {
            return Some((i, 4));
        }
        i += 1;
    }
    None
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
