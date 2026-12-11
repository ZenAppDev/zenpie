//! Canonical IR decoders for 4 protocols (`openai_chat`, `openai_responses`, `anthropic`, `gemini`).

use serde_json::{Value, json};

use super::{IrImage, IrMessage, IrRequest, IrResponse, IrToolCall, IrToolDef, str_of};
use crate::gateway::protocol::TranslationError;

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

pub(super) fn decode_request(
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
