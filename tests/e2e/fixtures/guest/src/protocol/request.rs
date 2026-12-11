//! 协议转换夹具：Canonical IR 请求解码与编码。

use serde_json::{Map, Value, json};
use zenpie_plugin::PluginError;

use crate::str_of;

#[derive(Debug, Default)]
pub(super) struct IrMessage {
    role: String,
    text: String,
    tool_calls: Vec<IrToolCall>,
    tool_call_id: Option<String>,
    tool_name: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub(super) struct IrToolCall {
    pub(super) id: String,
    pub(super) name: String,
    pub(super) arguments: String,
}

#[derive(Debug, Default)]
pub(super) struct IrToolDef {
    name: String,
    description: String,
    parameters: Value,
}

#[derive(Debug, Default)]
pub(super) struct IrRequest {
    model: String,
    system: Vec<String>,
    messages: Vec<IrMessage>,
    tools: Vec<IrToolDef>,
    max_tokens: Option<u64>,
    temperature: Option<f64>,
    stream: bool,
    pub(super) warnings: Vec<String>,
}

pub(super) fn decode_request(
    from: &str,
    body: &Value,
    upstream_model: &str,
    stream: bool,
) -> Result<IrRequest, PluginError> {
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
                                    "thinking" if b.get("signature").is_some() => {
                                        ir.warnings.push("dropped:thinking.signature".into());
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
        Value::Object(m) => m.contains_key("cache_control") || m.values().any(has_cache_control),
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

pub(super) fn encode_request(to: &str, ir: &IrRequest) -> Result<(String, Value), PluginError> {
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
                body.insert("tools".into(), json!([{"functionDeclarations": decls}]));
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
