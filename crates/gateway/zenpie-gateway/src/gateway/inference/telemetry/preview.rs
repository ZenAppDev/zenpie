//! Only collect public answer text and tool inputs. Never collect reasoning,
//! signatures, binary content or entire response envelopes.
mod browser;
pub(in crate::gateway::inference) use browser::{browser_action, mask_browser_calls};

use std::{borrow::Cow, collections::BTreeMap};

use zenpie_x::json::{Value, json};

const MAX_TEXT: usize = 8192;
const MAX_CALLS: usize = 12;

fn append(buf: &mut String, text: &str) {
    let left = MAX_TEXT.saturating_sub(buf.len());
    buf.push_str(&text[..text.floor_char_boundary(left.min(text.len()))]);
}

fn mask_fields(value: &mut Value) {
    match value {
        Value::Object(obj) => {
            for (k, v) in obj {
                let key = k.to_ascii_lowercase().replace(['-', '_'], "");
                if [
                    "password",
                    "passwd",
                    "authorization",
                    "cookie",
                    "apikey",
                    "secret",
                    "privatekey",
                ]
                .iter()
                .any(|marker| key.contains(marker))
                    || key.ends_with("token")
                {
                    *v = json!("••••");
                } else {
                    mask_fields(v);
                }
            }
        }
        Value::Array(items) => items.iter_mut().for_each(mask_fields),
        _ => {}
    }
}

fn safe_text(text: &str) -> Cow<'_, str> {
    let trimmed = text.trim();
    let candidate = trimmed
        .strip_prefix("```json")
        .map(|s| s.strip_suffix("```").unwrap_or(s).trim())
        .unwrap_or(trimmed);
    // A clipped or still streaming object cannot be field-redacted safely.
    // Plain accessibility text such as "[e1] Button" is not a JSON array.
    let json_array = candidate.strip_prefix('[').is_some_and(|body| {
        matches!(
            body.trim_start().as_bytes().first(),
            Some(b'{' | b'[' | b'"' | b'-' | b'0'..=b'9' | b't' | b'f' | b'n' | b']')
        )
    });
    if !candidate.starts_with('{') && !json_array {
        return Cow::Borrowed(text);
    }
    match zenpie_x::json::from_str::<Value>(candidate) {
        Ok(mut value) => {
            mask_fields(&mut value);
            Cow::Owned(value.to_string())
        }
        Err(_) => Cow::Borrowed("••••"),
    }
}

fn section(kind: &str, name: &str, text: &str, size: usize) -> Value {
    let mut clipped = String::new();
    append(&mut clipped, text);
    if size > MAX_TEXT && clipped.len() >= MAX_TEXT - 3 {
        clipped.push('…');
    }
    json!({"kind": kind, "item_name": name, "pieces": [{
        "role": kind, "name": name, "text": clipped, "size": size
    }]})
}

fn result_text(data: &Value) -> impl Iterator<Item = &str> {
    data["content"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|part| part["text"].as_str())
        .filter(|t| !t.is_empty())
}

// Use the same UTF-8 byte estimate as the desktop. Exclude image payloads and
// calculate sizes before clipping or masking, even with previews disabled.
pub(in crate::gateway::inference) fn browser_usage(
    action: String,
    argument_tokens_est: u64,
    data: &Value,
) -> zenpie_api::BrowserCall {
    let mut size = result_text(data).fold(0usize, |n, s| n + usize::from(n > 0) + s.len());
    if size == 0 && !data["structuredContent"].is_null() {
        size = data["structuredContent"].to_string().len();
    }
    zenpie_api::BrowserCall {
        action,
        argument_tokens_est,
        result_tokens_est: (size > 0).then(|| size.div_ceil(4) as u64),
        image_count: data["content"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|p| p["type"] == "image")
            .count(),
    }
}

pub(in crate::gateway::inference) fn mcp_section(kind: &str, name: &str, data: &Value) -> Value {
    // Binary blocks are deliberately excluded from the text token estimate.
    if kind == "results" {
        let mut clipped = String::new();
        let mut size = 0usize;
        for text in result_text(data) {
            if size > 0 {
                append(&mut clipped, "\n");
                size = size.saturating_add(1);
            }
            size = size.saturating_add(text.len());
            if clipped.len() < MAX_TEXT {
                append(&mut clipped, &safe_text(text));
            }
        }
        if size == 0 && !data["structuredContent"].is_null() {
            let text = data["structuredContent"].to_string();
            size = text.len();
            append(&mut clipped, &safe_text(&text));
        }
        let mut result = section(kind, name, &clipped, size);
        if let Value::Array(pieces) = &mut result["pieces"] {
            pieces.retain(|piece| piece["text"] != "");
            for image in data["content"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|part| part["type"] == "image")
                .take(MAX_CALLS)
            {
                let format = match image["mimeType"].as_str() {
                    Some("image/png") => "PNG",
                    Some("image/jpeg") => "JPEG",
                    Some("image/webp") => "WebP",
                    Some("image/gif") => "GIF",
                    _ => "image",
                };
                pieces.push(json!({"role":"image", "text":format}));
            }
        }
        return result;
    }
    let text = data.to_string();
    section(
        kind,
        name,
        &browser::safe_arguments(name, &text),
        text.len(),
    )
}

#[derive(Default)]
pub(super) struct OutputPreview {
    answer: String,
    answer_bytes: usize,
    calls: BTreeMap<u64, CallPreview>,
}

#[derive(Default)]
struct CallPreview {
    name: String,
    args: String,
    bytes: usize,
    // Once the prefix hits MAX_TEXT it can no longer be parsed as a whole.
    clipped: bool,
    complete: bool,
}

impl OutputPreview {
    fn answer(&mut self, text: &Value) {
        if let Some(text) = text.as_str() {
            self.answer_bytes = self.answer_bytes.saturating_add(text.len());
            append(&mut self.answer, text);
        }
    }

    fn call(&mut self, index: u64, name: &Value, input: &Value) {
        if self.calls.len() >= MAX_CALLS && !self.calls.contains_key(&index) {
            return;
        }
        let call = self.calls.entry(index).or_default();
        if let Some(name) = name.as_str().map(str::trim).filter(|n| !n.is_empty()) {
            call.name = name.chars().take(160).collect();
        }
        if let Some(text) = input.as_str() {
            if call.complete {
                return;
            }
            call.bytes = call.bytes.saturating_add(text.len());
            append(&mut call.args, text);
            call.clipped = call.bytes > MAX_TEXT;
        } else if input.is_object() && input.as_object().is_some_and(|o| !o.is_empty()) {
            self.complete_call(index, &input.to_string());
        }
    }

    fn complete_call(&mut self, index: u64, text: &str) {
        let Some(call) = self.calls.get_mut(&index) else {
            return;
        };
        // A done frame replaces all deltas. Mask before clipping the display
        // string so full arguments never need to be retained in the accumulator.
        call.bytes = text.len();
        call.args.clear();
        append(&mut call.args, &browser::safe_arguments(&call.name, text));
        call.clipped = false;
        call.complete = true;
    }

    pub(super) fn observe(&mut self, v: &Value) {
        let index = v["output_index"]
            .as_u64()
            .or(v["index"].as_u64())
            .unwrap_or(0);
        match v["type"].as_str() {
            Some("response.output_text.delta" | "response.refusal.delta") => {
                self.answer(&v["delta"])
            }
            Some("response.output_item.added")
                if matches!(
                    v["item"]["type"].as_str(),
                    Some("function_call" | "custom_tool_call" | "mcp_call")
                ) =>
            {
                self.call(index, &v["item"]["name"], &v["item"]["arguments"]);
            }
            Some(
                "response.function_call_arguments.delta"
                | "response.custom_tool_call_input.delta"
                | "response.mcp_call_arguments.delta",
            ) => self.call(index, &Value::Null, &v["delta"]),
            Some(
                "response.function_call_arguments.done"
                | "response.mcp_call_arguments.done"
                | "response.custom_tool_call_input.done",
            ) => {
                if let Some(text) = v["arguments"].as_str().or_else(|| v["input"].as_str()) {
                    self.complete_call(index, text);
                }
            }
            Some("response.output_item.done")
                if matches!(
                    v["item"]["type"].as_str(),
                    Some("function_call" | "custom_tool_call" | "mcp_call")
                ) =>
            {
                let item = &v["item"];
                self.call(index, &item["name"], &Value::Null);
                if let Some(text) = item["arguments"]
                    .as_str()
                    .or_else(|| item["input"].as_str())
                {
                    self.complete_call(index, text);
                }
            }
            Some("content_block_start") => {
                let block = &v["content_block"];
                match block["type"].as_str() {
                    Some("tool_use" | "server_tool_use" | "mcp_tool_use") => {
                        self.call(index, &block["name"], &block["input"])
                    }
                    Some("text") => self.answer(&block["text"]),
                    _ => {}
                }
            }
            Some("content_block_delta") => match v["delta"]["type"].as_str() {
                Some("text_delta") => self.answer(&v["delta"]["text"]),
                Some("input_json_delta") => {
                    self.call(index, &Value::Null, &v["delta"]["partial_json"])
                }
                _ => {}
            },
            _ => {}
        }
        if let Some(choice) = v.pointer("/choices/0") {
            let msg = choice.get("delta").unwrap_or(&choice["message"]);
            self.answer(&msg["content"]);
            for (i, tc) in msg["tool_calls"]
                .as_array()
                .into_iter()
                .flatten()
                .enumerate()
            {
                self.call(
                    tc["index"].as_u64().unwrap_or(i as u64),
                    &tc["function"]["name"],
                    &tc["function"]["arguments"],
                );
            }
        }
        for part in v
            .pointer("/candidates/0/content/parts")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            if part["thought"] != true {
                self.answer(&part["text"]);
                if let Some(call) = part.get("functionCall") {
                    // Gemini emits complete calls. Part indices restart in each frame.
                    let index = self.calls.len() as u64;
                    self.call(index, &call["name"], &Value::Null);
                    if call["args"].is_object() {
                        self.complete_call(index, &call["args"].to_string());
                    }
                }
            }
        }
        for (i, block) in v["output"]
            .as_array()
            .or_else(|| v["content"].as_array())
            .into_iter()
            .flatten()
            .enumerate()
        {
            match block["type"].as_str() {
                Some("message") => {
                    for p in block["content"].as_array().into_iter().flatten() {
                        if p["type"] == "output_text" {
                            self.answer(&p["text"]);
                        }
                    }
                }
                Some("text") => self.answer(&block["text"]),
                Some("function_call" | "mcp_call") => {
                    self.call(i as u64, &block["name"], &block["arguments"])
                }
                Some("tool_use" | "custom_tool_call") => {
                    self.call(i as u64, &block["name"], &block["input"])
                }
                _ => {}
            }
        }
    }

    pub(super) fn sections(&self) -> Vec<Value> {
        let mut out = Vec::new();
        if !self.answer.is_empty() {
            out.push(section(
                "answer",
                "",
                &safe_text(&self.answer),
                self.answer_bytes,
            ));
        }
        for call in self.calls.values() {
            if call.args.is_empty() || call.name.is_empty() {
                continue;
            }
            let text = if call.clipped {
                // Keep the original token estimate even without a final full frame.
                Cow::Borrowed("••••")
            } else if call.complete {
                Cow::Borrowed(call.args.as_str())
            } else {
                if call.args.trim_start().starts_with(['{', '['])
                    && zenpie_x::json::from_str::<Value>(&call.args).is_err()
                {
                    continue;
                }
                browser::safe_arguments(&call.name, &call.args)
            };
            out.push(section("arguments", &call.name, &text, call.bytes));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mcp_masks_nested_arguments_and_skips_binary_results() {
        let args = mcp_section(
            "arguments",
            "lookup",
            &json!({
                "params":[{"api_key":"hidden","query":"visible"}]
            }),
        );
        let result = mcp_section(
            "results",
            "lookup",
            &json!({
                "content":[{"type":"text","text":"{\"token\":\"hidden\",\"ok\":true}"},{"type":"image","data":"binary"}]
            }),
        );
        let structured = mcp_section(
            "results",
            "lookup",
            &json!({
                "content": [], "structuredContent": {"token_count":12, "access_token":"hidden"}
            }),
        );
        assert!(structured.to_string().contains("token_count"));
        assert!(!structured.to_string().contains("hidden"));
        assert!(args.to_string().contains("visible"));
        assert!(!args.to_string().contains("hidden"));
        assert!(result.to_string().contains("ok"));
        assert!(!result.to_string().contains("hidden") && !result.to_string().contains("binary"));
    }

    #[test]
    fn partial_and_truncated_json_answers_never_publish_raw_fields() {
        let mut preview = OutputPreview::default();
        preview.observe(&json!({"type":"response.output_text.delta","delta":"{\"password\":\"private-value\","}));
        assert!(
            !json!(preview.sections())
                .to_string()
                .contains("private-value")
        );
        preview.observe(&json!({"type":"response.output_text.delta","delta":"\"ok\":true}"}));
        let complete = json!(preview.sections()).to_string();
        assert!(!complete.contains("private-value") && complete.contains("ok"));
        let mut clipped = OutputPreview::default();
        let marker = "private-value";
        let response = json!({"password": marker, "z": "x".repeat(MAX_TEXT)});
        clipped.observe(&json!({"type":"response.output_text.delta","delta":response.to_string()}));
        assert!(
            !json!(clipped.sections())
                .to_string()
                .contains("private-value")
        );
        let snapshot = r#"[e1] Button "Submit""#;
        assert_eq!(safe_text(snapshot), snapshot);
        assert!(!safe_text("[{\"cookie\":\"private-value\"").contains("private-value"));
    }

    #[test]
    fn large_browser_arguments_preserve_original_size_without_leaking_prefixes() {
        let args = json!({"action":"type","ref":"e7","text":"x".repeat(9000)}).to_string();
        let mut preview = OutputPreview::default();
        preview.observe(&json!({"type":"response.output_item.added","item":{"type":"function_call","name":"browser","arguments":""}}));
        preview.observe(&json!({"type":"response.function_call_arguments.delta","delta":args}));
        let partial = preview.sections();
        assert_eq!(partial[0]["pieces"][0]["size"], args.len());
        assert_eq!(partial[0]["pieces"][0]["text"], "••••");
        preview.observe(&json!({"type":"response.function_call_arguments.done","arguments":args}));
        let complete = preview.sections();
        assert_eq!(complete.len(), 1);
        assert_eq!(complete[0]["pieces"][0]["size"], args.len());
        let displayed = complete[0]["pieces"][0]["text"]
            .as_str()
            .expect("masked content");
        assert!(displayed.contains("e7") && !displayed.contains("xxx"));
    }

    #[test]
    fn gemini_part_indices_restart_on_each_frame() {
        let mut preview = OutputPreview::default();
        for name in ["lookup", "read"] {
            preview.observe(&json!({"candidates":[{"content":{"parts":[{"functionCall":{"name":name,"args":{"x":1}}}]}}]}));
        }
        let items = preview.sections();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0]["item_name"], "lookup");
        assert_eq!(items[1]["item_name"], "read");
        for item in items {
            assert_eq!(item["pieces"][0]["text"], r#"{"x":1}"#);
        }
    }

    #[test]
    fn public_deltas_keep_parallel_tools_separate_and_skip_reasoning() {
        let mut preview = OutputPreview::default();
        for event in [
            json!({"type":"response.reasoning_text.delta","delta":"private"}),
            json!({"type":"response.output_text.delta","delta":"Hello"}),
            json!({"type":"response.output_item.added","output_index":1,"item":{"type":"function_call","name":"read"}}),
            json!({"type":"response.function_call_arguments.delta","output_index":1,"delta":"{\"password\":\"hidden\""}),
            json!({"type":"response.output_item.added","output_index":2,"item":{"type":"mcp_call","name":"lookup"}}),
            json!({"type":"response.mcp_call_arguments.delta","output_index":2,"delta":"{\"q\":1}"}),
        ] {
            preview.observe(&event);
        }
        assert_eq!(preview.sections().len(), 2);
        preview.observe(
            &json!({"type":"response.function_call_arguments.delta","output_index":1,"delta":"}"}),
        );
        let sections = preview.sections();
        assert_eq!(sections[0]["pieces"][0]["text"], "Hello");
        assert_eq!(sections[1]["item_name"], "read");
        assert_eq!(sections[2]["item_name"], "lookup");
        let dump = Value::Array(sections).to_string();
        assert!(!dump.contains("private") && !dump.contains("hidden"));
    }
}
