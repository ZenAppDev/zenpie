//! E2E 与 Phase 0 Spike 使用的 ABI `1.1` 协议转换夹具插件（`protocol-plugin`）。
//!
//! 实现 4 套公开协议（`openai_chat` / `openai_responses` / `anthropic` / `gemini`）经内部
//! Canonical IR 的全量互转（非流式 JSON、流式 SSE 增量状态机、Tool Call、Thinking、Usage、错误体），
//! 并支持通过模块设置 `mode` 注入故障（`trap_request` / `trap_response_header` / `trap_response_stream` / `sleep`）。

use serde_json::{Map, Value, json};
use zenpie_plugin::{PluginError, result};

#[cfg(target_arch = "wasm32")]
use zenpie_plugin::guest::v1_1::host;

zenpie_plugin::abi_section_1_1!("protocol-plugin");
zenpie_plugin::export_1_1!("protocol", "capabilities", capabilities);
zenpie_plugin::export_1_1!("protocol", "translate-request", translate_request);
zenpie_plugin::export_1_1!("protocol", "translate-response", translate_response);

const PROTOCOLS: [&str; 4] = ["openai_chat", "openai_responses", "anthropic", "gemini"];

fn str_of<'a>(v: &'a Value, k: &str) -> &'a str {
    v.get(k).and_then(Value::as_str).unwrap_or_default()
}

fn norm_proto(raw: &str) -> &str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "openai" | "openai_chat" => "openai_chat",
        "responses" | "openai_responses" => "openai_responses",
        "anthropic" => "anthropic",
        "gemini" => "gemini",
        _ => raw,
    }
}

fn b64_encode(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let n = (u32::from(c[0]) << 16)
            | (u32::from(*c.get(1).unwrap_or(&0)) << 8)
            | u32::from(*c.get(2).unwrap_or(&0));
        for i in 0..4 {
            if i <= c.len() {
                out.push(T[((n >> (18 - 6 * i)) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

fn header(name: &str, value: &str) -> Value {
    json!({"name": name, "value": b64_encode(value.as_bytes())})
}

fn strip_headers(headers: &Value, names: &[&str]) -> Vec<Value> {
    headers
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter(|h| {
                    h.get("name")
                        .and_then(Value::as_str)
                        .is_none_or(|n| !names.iter().any(|x| x.eq_ignore_ascii_case(n)))
                })
                .cloned()
                .collect()
        })
        .unwrap_or_default()
}

fn capabilities(_: Value) -> Option<Value> {
    let mut pairs = Vec::new();
    for from in PROTOCOLS {
        for to in PROTOCOLS {
            if from != to {
                pairs.push(json!({"from": from, "to": to, "streaming": true}));
            }
        }
    }
    result(Ok(json!({
        "schema_version": 1,
        "protocols": PROTOCOLS,
        "pairs": pairs,
        "supports_strict": true,
    })))
}

// ---------------------------------------------------------------- Canonical IR

#[derive(Debug, Default)]
struct IrMessage {
    role: String,
    text: String,
    tool_calls: Vec<IrToolCall>,
    tool_call_id: Option<String>,
    tool_name: Option<String>,
}

#[derive(Debug, Clone, Default)]
struct IrToolCall {
    id: String,
    name: String,
    arguments: String,
}

#[derive(Debug, Default)]
struct IrToolDef {
    name: String,
    description: String,
    parameters: Value,
}

#[derive(Debug, Default)]
struct IrRequest {
    model: String,
    system: Vec<String>,
    messages: Vec<IrMessage>,
    tools: Vec<IrToolDef>,
    max_tokens: Option<u64>,
    temperature: Option<f64>,
    stream: bool,
    warnings: Vec<String>,
}

#[derive(Debug, Default)]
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

fn decode_request(from: &str, body: &Value, upstream_model: &str, stream: bool) -> Result<IrRequest, PluginError> {
    let mut ir = IrRequest {
        model: upstream_model.to_string(),
        stream,
        ..IrRequest::default()
    };
    let obj = body
        .as_object()
        .ok_or_else(|| PluginError::invalid_input("请求体必须是 JSON 对象"))?;

    match from {
        "openai_chat" => {
            if obj.get("logprobs").is_some_and(|v| !v.is_null() && v != &Value::Bool(false)) {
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
            if let Some(msgs) = obj.get("messages").and_then(Value::as_array) {
                for m in msgs {
                    let role = str_of(m, "role");
                    let text = extract_text(m.get("content"));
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
                        tool_calls,
                        tool_call_id: m.get("tool_call_id").and_then(Value::as_str).map(str::to_string),
                        tool_name: m.get("name").and_then(Value::as_str).map(str::to_string),
                    });
                }
            }
            if let Some(tools) = obj.get("tools").and_then(Value::as_array) {
                for t in tools {
                    let f = t.get("function").unwrap_or(t);
                    ir.tools.push(IrToolDef {
                        name: str_of(f, "name").to_string(),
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
            if obj.get("previous_response_id").is_some_and(|v| !v.is_null()) {
                ir.warnings.push("dropped:previous_response_id".into());
            }
            if let Some(inst) = obj.get("instructions").and_then(Value::as_str)
                && !inst.is_empty()
            {
                ir.system.push(inst.to_string());
            }
            ir.max_tokens = obj.get("max_output_tokens").and_then(Value::as_u64);
            ir.temperature = obj.get("temperature").and_then(Value::as_f64);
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
                            let text = extract_text(item.get("content"));
                            if matches!(role, "system" | "developer") {
                                if !text.is_empty() {
                                    ir.system.push(text);
                                }
                            } else {
                                ir.messages.push(IrMessage {
                                    role: role.to_string(),
                                    text,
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
                    ir.tools.push(IrToolDef {
                        name: str_of(t, "name").to_string(),
                        description: str_of(t, "description").to_string(),
                        parameters: t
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
                let t = extract_text(Some(sys));
                if !t.is_empty() {
                    ir.system.push(t);
                }
            }
            ir.max_tokens = obj.get("max_tokens").and_then(Value::as_u64);
            ir.temperature = obj.get("temperature").and_then(Value::as_f64);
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
                            let mut tcs = Vec::new();
                            let mut tool_results = Vec::new();
                            for b in blocks {
                                if b.get("cache_control").is_some() {
                                    ir.warnings.push("dropped:cache_control".into());
                                }
                                match str_of(b, "type") {
                                    "text" => text_parts.push(str_of(b, "text").to_string()),
                                    "tool_use" => tcs.push(IrToolCall {
                                        id: str_of(b, "id").to_string(),
                                        name: str_of(b, "name").to_string(),
                                        arguments: b
                                            .get("input")
                                            .map(Value::to_string)
                                            .unwrap_or_else(|| "{}".into()),
                                    }),
                                    "tool_result" => tool_results.push(IrMessage {
                                        role: "tool".into(),
                                        text: extract_text(b.get("content")),
                                        tool_call_id: Some(str_of(b, "tool_use_id").to_string()),
                                        ..IrMessage::default()
                                    }),
                                    "thinking" => {
                                        if b.get("signature").is_some() {
                                            ir.warnings.push("dropped:thinking.signature".into());
                                        }
                                    }
                                    _ => {}
                                }
                            }
                            if !text_parts.is_empty() || !tcs.is_empty() {
                                ir.messages.push(IrMessage {
                                    role: role.to_string(),
                                    text: text_parts.join("\n"),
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
                    ir.tools.push(IrToolDef {
                        name: str_of(t, "name").to_string(),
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
                let t = extract_gemini_parts(sys.get("parts"));
                if !t.is_empty() {
                    ir.system.push(t);
                }
            }
            if let Some(gc) = obj.get("generationConfig") {
                ir.max_tokens = gc.get("maxOutputTokens").and_then(Value::as_u64);
                ir.temperature = gc.get("temperature").and_then(Value::as_f64);
            }
            if let Some(contents) = obj.get("contents").and_then(Value::as_array) {
                for c in contents {
                    let role = match str_of(c, "role") {
                        "model" => "assistant",
                        _ => "user",
                    };
                    let mut text_parts = Vec::new();
                    let mut tcs = Vec::new();
                    let mut trs = Vec::new();
                    if let Some(parts) = c.get("parts").and_then(Value::as_array) {
                        for (idx, p) in parts.iter().enumerate() {
                            if let Some(t) = p.get("text").and_then(Value::as_str) {
                                text_parts.push(t.to_string());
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
                    if !text_parts.is_empty() || !tcs.is_empty() {
                        ir.messages.push(IrMessage {
                            role: role.to_string(),
                            text: text_parts.join("\n"),
                            tool_calls: tcs,
                            ..IrMessage::default()
                        });
                    }
                    ir.messages.extend(trs);
                }
            }
            if let Some(tools) = obj.get("tools").and_then(Value::as_array) {
                for t in tools {
                    if let Some(decls) = t.get("functionDeclarations").and_then(Value::as_array) {
                        for d in decls {
                            ir.tools.push(IrToolDef {
                                name: str_of(d, "name").to_string(),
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
            return Err(PluginError::invalid_input(format!(
                "不支持的入站协议 `{other}`"
            )));
        }
    }
    ir.warnings.sort();
    ir.warnings.dedup();
    Ok(ir)
}

fn has_cache_control(v: &Value) -> bool {
    match v {
        Value::Object(m) => {
            m.contains_key("cache_control") || m.values().any(has_cache_control)
        }
        Value::Array(a) => a.iter().any(has_cache_control),
        _ => false,
    }
}

fn extract_text(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(arr)) => arr
            .iter()
            .filter_map(|item| {
                item.get("text")
                    .and_then(Value::as_str)
                    .or_else(|| item.as_str())
            })
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

fn extract_gemini_parts(parts: Option<&Value>) -> String {
    parts
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|p| p.get("text").and_then(Value::as_str))
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default()
}

fn encode_request(to: &str, ir: &IrRequest) -> Result<(String, Value), PluginError> {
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
                    obj.insert("content".into(), json!(m.text));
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
                    if !m.text.is_empty() {
                        input.push(json!({"role": m.role, "content": m.text}));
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
                } else if !m.tool_calls.is_empty() {
                    let mut blocks = Vec::new();
                    if !m.text.is_empty() {
                        blocks.push(json!({"type": "text", "text": m.text}));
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
                    let resp_val: Value = serde_json::from_str(&m.text)
                        .unwrap_or_else(|_| json!({"result": m.text}));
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
                    let role = if m.role == "assistant" { "model" } else { "user" };
                    let mut parts = Vec::new();
                    if !m.text.is_empty() {
                        parts.push(json!({"text": m.text}));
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
                body.insert(
                    "tools".into(),
                    json!([{"functionDeclarations": decls}]),
                );
            }
            let path = if ir.stream {
                format!("/v1beta/models/{}:streamGenerateContent?alt=sse", ir.model)
            } else {
                format!("/v1beta/models/{}:generateContent", ir.model)
            };
            Ok((path, Value::Object(body)))
        }
        other => Err(PluginError::invalid_input(format!(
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
                            if let Some(s) = item.pointer("/summary/0/text").and_then(Value::as_str) {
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
                let args: Value =
                    serde_json::from_str(&tc.arguments).unwrap_or_else(|_| json!({}));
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
                "status": if status == 429 { "RESOURCE_EXHAUSTED" } else if status == 400 { "INVALID_ARGUMENT" } else { "INTERNAL" },
                "message": msg,
            }
        }),
        _ => json!({
            "error": {"type": code, "code": code, "message": msg},
        }),
    }
}

// ---------------------------------------------------------------- 流式 SSE 增量转换

enum IrStreamEvent {
    TextDelta(String),
    ThinkingDelta(String),
    ToolCallStart { index: usize, id: String, name: String },
    ToolCallArgsDelta { index: usize, delta: String },
    Finish { reason: String, input_tokens: u64, output_tokens: u64 },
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
            "response.reasoning_summary_text.delta" => {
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

fn encode_sse_event(to: &str, model: &str, ev: IrStreamEvent, buf: &mut String) {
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
                let chunk = json!({"type": "response.reasoning_summary_text.delta", "delta": t});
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
            IrStreamEvent::ToolCallStart { name, .. } => {
                let chunk = json!({"candidates": [{"index": 0, "content": {"role": "model", "parts": [{"functionCall": {"name": name, "args": {}}}]}}]});
                buf.push_str("data: ");
                buf.push_str(&chunk.to_string());
                buf.push_str("\n\n");
            }
            IrStreamEvent::ToolCallArgsDelta { .. } => {}
            IrStreamEvent::Finish {
                reason,
                input_tokens,
                output_tokens,
            } => {
                let finish = if reason == "length" { "MAX_TOKENS" } else { "STOP" };
                let chunk = json!({
                    "candidates": [{"index": 0, "content": {"role": "model", "parts": []}, "finishReason": finish}],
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

#[cfg(target_arch = "wasm32")]
fn translate_request(args: Value) -> Option<Value> {
    let cfg = host::settings("default", None).unwrap_or(Value::Null);
    match str_of(&cfg, "mode") {
        "trap_request" => panic!("protocol fixture trap on translate-request"),
        "sleep" => {
            host::sleep_ms(cfg["ms"].as_u64().unwrap_or(100));
        }
        _ => {}
    }
    let ctx = &args["ctx"];
    let req = &args["req"];
    let from = norm_proto(str_of(ctx, "from_protocol"));
    let to = norm_proto(str_of(ctx, "to_protocol"));
    let upstream_model = str_of(ctx, "upstream_model");
    let stream = ctx.get("stream").and_then(Value::as_bool).unwrap_or(false);
    let strict = str_of(ctx, "lossy_mode") == "strict";

    let raw_body = match req.get("body").and_then(Value::as_u64) {
        Some(h) => match host::body_read_all(h as u32) {
            Ok(b) => b,
            Err(e) => return result(Err(e)),
        },
        None => Vec::new(),
    };
    let body_json: Value = match serde_json::from_slice(&raw_body) {
        Ok(v) => v,
        Err(e) => return result(Err(PluginError::invalid_input(format!("请求体 JSON 非法：{e}")))),
    };
    let ir = match decode_request(from, &body_json, upstream_model, stream) {
        Ok(ir) => ir,
        Err(e) => return result(Err(e)),
    };
    if strict && !ir.warnings.is_empty() {
        return result(Err(PluginError::invalid_input(format!(
            "unsupported_feature: {}",
            ir.warnings.join(",")
        ))));
    }
    let (target_url, out_body) = match encode_request(to, &ir) {
        Ok(v) => v,
        Err(e) => return result(Err(e)),
    };
    let out_bytes = serde_json::to_vec(&out_body).unwrap_or_default();
    let out_handle = host::body_from_bytes(&out_bytes);
    let mut headers = strip_headers(&req["headers"], &["content-length", "content-type"]);
    headers.push(header("content-type", "application/json"));

    result(Ok(json!({
        "req": {
            "method": req.get("method").and_then(Value::as_str).unwrap_or("POST"),
            "url": target_url,
            "headers": headers,
            "body": out_handle,
            "timeout-ms": req.get("timeout-ms").cloned().unwrap_or(Value::Null),
        },
        "meta": {"inbound_model": str_of(ctx, "inbound_model")},
        "warnings": ir.warnings,
    })))
}

#[cfg(not(target_arch = "wasm32"))]
fn translate_request(_: Value) -> Option<Value> {
    None
}

#[cfg(target_arch = "wasm32")]
fn translate_response(args: Value) -> Option<Value> {
    let cfg = host::settings("default", None).unwrap_or(Value::Null);
    let mode = str_of(&cfg, "mode").to_string();
    if mode == "trap_response_header" {
        panic!("protocol fixture trap before response headers");
    }
    let ctx = &args["ctx"];
    let resp = &args["resp"];
    let from = norm_proto(str_of(ctx, "from_protocol"));
    let to = norm_proto(str_of(ctx, "to_protocol"));
    let inbound_model = str_of(ctx, "inbound_model");
    let status = resp.get("status").and_then(Value::as_u64).unwrap_or(200) as u16;
    let is_error = ctx.get("is_error").and_then(Value::as_bool).unwrap_or(false) || status >= 400;
    let stream = ctx.get("stream").and_then(Value::as_bool).unwrap_or(false) && !is_error;
    let upstream_handle = resp.get("body").and_then(Value::as_u64).unwrap_or(0) as u32;

    if is_error {
        let raw = match host::body_read_all(upstream_handle) {
            Ok(b) => b,
            Err(e) => return result(Err(e)),
        };
        let err_json = translate_error_body(to, status, &raw);
        let bytes = serde_json::to_vec(&err_json).unwrap_or_default();
        let out_handle = host::body_from_bytes(&bytes);
        let mut headers = strip_headers(&resp["headers"], &["content-length", "content-type"]);
        headers.push(header("content-type", "application/json"));
        return result(Ok(json!({
            "resp": {"status": status, "headers": headers, "body": out_handle},
            "warnings": [],
        })));
    }

    if !stream {
        let raw = match host::body_read_all(upstream_handle) {
            Ok(b) => b,
            Err(e) => return result(Err(e)),
        };
        let body_json: Value = serde_json::from_slice(&raw).unwrap_or(Value::Null);
        let ir = decode_response(from, &body_json, inbound_model);
        let encoded = encode_response(to, &ir);
        let bytes = serde_json::to_vec(&encoded).unwrap_or_default();
        let out_handle = host::body_from_bytes(&bytes);
        let mut headers = strip_headers(&resp["headers"], &["content-length", "content-type"]);
        headers.push(header("content-type", "application/json"));
        return result(Ok(json!({
            "resp": {"status": status, "headers": headers, "body": out_handle},
            "warnings": ir.warnings,
        })));
    }

    // 流式 SSE 转换：提前交出响应头与管道读端，随后逐块增量转换
    let (reader, writer) = host::body_new_pipe();
    let mut headers = strip_headers(
        &resp["headers"],
        &["content-length", "content-type", "content-encoding"],
    );
    headers.push(header("content-type", "text/event-stream; charset=utf-8"));
    host::early_return(&json!({
        "ok": {
            "resp": {"status": status, "headers": headers, "body": reader},
            "warnings": [],
        }
    }));

    if mode == "trap_response_stream" {
        let _ = host::body_write_chunk(writer, b"data: {\"partial\":true}\n\n");
        // 等待宿主把 200 响应头与首块刷出到 TCP 后再触发流中途 Trap
        host::sleep_ms(50);
        panic!("protocol fixture trap mid-stream");
    }

    let sleep_chunk_ms = cfg.get("sleep_chunk_ms").and_then(Value::as_u64).unwrap_or(0);
    let mut buf = vec![0u8; 8192];
    let mut pending: Vec<u8> = Vec::new();
    let mut out_buf = String::new();
    let mut sent_header_events = false;

    loop {
        match host::body_read_chunk(upstream_handle, &mut buf) {
            Ok(Some(n)) => pending.extend_from_slice(&buf[..n]),
            Ok(None) => break,
            Err(e) => {
                host::body_drop(upstream_handle);
                host::body_finish(writer, Some(&e));
                return None;
            }
        }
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
            let events = decode_sse_event(from, &data);
            if !events.is_empty() {
                out_buf.clear();
                if !sent_header_events && to == "anthropic" {
                    sent_header_events = true;
                    let start = json!({
                        "type": "message_start",
                        "message": {"id": "msg_zenpie", "type": "message", "role": "assistant", "model": inbound_model, "content": []}
                    });
                    out_buf.push_str("event: message_start\ndata: ");
                    out_buf.push_str(&start.to_string());
                    out_buf.push_str("\n\n");
                }
                for ev in events {
                    encode_sse_event(to, inbound_model, ev, &mut out_buf);
                }
                if !out_buf.is_empty() {
                    if sleep_chunk_ms > 0 {
                        host::sleep_ms(sleep_chunk_ms);
                    }
                    if host::body_write_chunk(writer, out_buf.as_bytes()).is_err() {
                        host::body_drop(upstream_handle);
                        return None;
                    }
                }
            }
        }
    }
    host::body_drop(upstream_handle);
    host::body_finish(writer, None);
    None
}

#[cfg(not(target_arch = "wasm32"))]
fn translate_response(_: Value) -> Option<Value> {
    None
}

fn find_sse_sep(buf: &[u8]) -> Option<(usize, usize)> {
    let lf = buf.windows(2).position(|w| w == b"\n\n");
    let crlf = buf.windows(4).position(|w| w == b"\r\n\r\n");
    match (crlf, lf) {
        (Some(c), Some(l)) if c < l => Some((c, 4)),
        (Some(c), None) => Some((c, 4)),
        (_, Some(l)) => Some((l, 2)),
        (None, None) => None,
    }
}
