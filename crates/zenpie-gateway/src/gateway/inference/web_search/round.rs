//! `Slot::Mcp` 搜索调用执行、多协议对话历史追加与单轮上游响应解析。

use std::collections::BTreeMap;

use serde_json::{Map, Value, json};
use zenpie_host::Slot;
use zenpie_host::bus::CallContext;
use zenpie_host::wasm::{Body, CallOutput, unwrap_result};

use super::MAX_HIT_SNIPPET_BYTES;
use super::emitter::{
    EmulateDispatchError, EmulateParams, EmulatedClientEmitter, RoundParsed, RoundToolCall,
    SearchHit, clip_bytes,
};
use crate::gateway::Shared;
use crate::gateway::inference::CONTROL_BUDGET;
use crate::gateway::protocol::normalize_protocol;

/// Invoke the reflected `web_search` tool (preferring an active `Slot::Tools` plugin exporting
/// `web_search`, falling back to `Slot::Mcp::call-tool("web_search", ...)` — zero search engine code in host!).
pub(in crate::gateway::inference) async fn run_mcp_web_search(
    shared: &Shared,
    agent: Option<&str>,
    query: &str,
    count: Option<u64>,
    allowed_domains: &[String],
    blocked_domains: &[String],
) -> Result<Vec<SearchHit>, String> {
    let mut args = Map::new();
    args.insert("query".into(), json!(query));
    if let Some(c) = count {
        args.insert("max_results".into(), json!(c.clamp(1, 20)));
    }
    if !allowed_domains.is_empty() {
        args.insert("allowed_domains".into(), json!(allowed_domains));
    } else if !blocked_domains.is_empty() {
        args.insert("blocked_domains".into(), json!(blocked_domains));
    }
    let ctx_val = json!({
        "agent": agent,
        "now_unix_secs": zenpie_x::now_unix_secs(),
        "from_inference": true,
    });
    if let Some((plugin_id, tool_name)) =
        crate::gateway::tools_reflect::find_plugin_tool_by_name(shared, "web_search").await
    {
        let args_val = Value::Object(args);
        let payload = json!({
            "ctx": ctx_val,
            "tool": tool_name,
            "name": tool_name,
            "arguments": args_val.clone(),
            "args": args_val,
        });
        let val = crate::gateway::tools_reflect::invoke_tools_plugin(
            shared,
            &plugin_id,
            "call-tool",
            payload,
        )
        .await
        .map_err(|e| e.message)?;
        return parse_mcp_search_hits(&val);
    }
    let payload = json!({
        "ctx": ctx_val,
        "tool-id": "web_search",
        "args": Value::Object(args),
    });
    let raw = shared
        .bus
        .invoke(
            &CallContext::host().with_budget(CONTROL_BUDGET),
            Slot::Mcp,
            "call-tool",
            &serde_json::to_vec(&payload).unwrap_or_default(),
        )
        .await
        .map_err(|e| e.into_plugin_error().message)?;
    let val: Value = serde_json::from_slice(&raw).unwrap_or(Value::Null);
    parse_mcp_search_hits(&val)
}

pub(in crate::gateway::inference) fn parse_mcp_search_hits(
    val: &Value,
) -> Result<Vec<SearchHit>, String> {
    if val.get("isError").and_then(Value::as_bool) == Some(true) {
        let msg = val
            .pointer("/content/0/text")
            .and_then(Value::as_str)
            .unwrap_or("web_search tool returned error");
        return Err(msg.to_string());
    }
    let extract_array = |v: &Value| -> Option<Vec<SearchHit>> {
        let arr = v
            .get("results")
            .or_else(|| v.get("items"))
            .and_then(Value::as_array)
            .or_else(|| v.as_array())?;
        let mut hits = Vec::new();
        for item in arr {
            let Some(url) = item
                .get("url")
                .or_else(|| item.get("uri"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let title = item
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .trim()
                .to_string();
            let snippet = item
                .get("snippet")
                .or_else(|| item.get("text"))
                .or_else(|| item.get("content"))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .trim()
                .to_string();
            let page_age = item
                .get("page_age")
                .or_else(|| item.get("age"))
                .or_else(|| item.get("published_date"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            hits.push(SearchHit {
                title,
                url: url.to_string(),
                snippet,
                page_age,
            });
        }
        Some(hits)
    };
    if let Some(hits) = extract_array(val) {
        return Ok(hits);
    }
    if let Some(blocks) = val.get("content").and_then(Value::as_array) {
        let mut text_hits = Vec::new();
        for block in blocks {
            if let Some(text) = block.get("text").and_then(Value::as_str) {
                if let Ok(inner) = serde_json::from_str::<Value>(text)
                    && let Some(hits) = extract_array(&inner)
                {
                    return Ok(hits);
                }
                text_hits.extend(extract_text_hits(text));
            }
        }
        return Ok(text_hits);
    }
    if let Some(text) = val.as_str() {
        if let Ok(inner) = serde_json::from_str::<Value>(text)
            && let Some(hits) = extract_array(&inner)
        {
            return Ok(hits);
        }
        return Ok(extract_text_hits(text));
    }
    Ok(Vec::new())
}

fn is_http_url(s: &str) -> bool {
    s.starts_with("https://") || s.starts_with("http://")
}

fn extract_markdown_link(line: &str) -> Option<(String, String, String)> {
    let mut search_from = 0usize;
    while let Some(rel_mid) = line[search_from..].find("](") {
        let close_bracket = search_from + rel_mid;
        let url_start = close_bracket + 2;
        let after_paren = &line[url_start..];
        if !is_http_url(after_paren) {
            search_from = url_start;
            continue;
        }
        let Some(open_bracket) = line[..close_bracket].rfind('[') else {
            search_from = url_start;
            continue;
        };
        let mut depth = 1usize;
        let mut end_rel = None;
        for (idx, ch) in after_paren.char_indices() {
            match ch {
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 {
                        end_rel = Some(idx);
                        break;
                    }
                }
                c if c.is_whitespace() => break,
                _ => {}
            }
        }
        let Some(end_rel) = end_rel else {
            search_from = url_start;
            continue;
        };
        let title = line[open_bracket + 1..close_bracket].trim().to_string();
        let url = after_paren[..end_rel].trim().to_string();
        let tail = after_paren[end_rel + 1..]
            .trim_start_matches(|c: char| {
                c.is_whitespace() || matches!(c, '-' | '–' | '—' | ':' | '|')
            })
            .trim()
            .to_string();
        return Some((title, url, tail));
    }
    None
}

fn strip_numbered_bracket_prefix(line: &str) -> Option<&str> {
    let rest = line.strip_prefix('[')?;
    let end = rest.find(']')?;
    let num = &rest[..end];
    if !num.is_empty() && num.bytes().all(|b| b.is_ascii_digit()) {
        Some(rest[end + 1..].trim())
    } else {
        None
    }
}

fn clean_title_prefix(line: &str) -> String {
    let mut s = strip_numbered_bracket_prefix(line).unwrap_or(line).trim();
    if s.len() >= 6 && s[..6].eq_ignore_ascii_case("title:") {
        s = s[6..].trim();
    }
    s.to_string()
}

fn extract_text_hits(text: &str) -> Vec<SearchHit> {
    let mut hits = Vec::new();
    let mut current: Option<SearchHit> = None;
    let mut pending_title: Option<String> = None;

    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            if let Some(h) = current.take() {
                hits.push(h);
            }
            pending_title = None;
            continue;
        }
        if let Some((title, url, tail)) = extract_markdown_link(line) {
            if let Some(h) = current.take() {
                hits.push(h);
            }
            pending_title = None;
            current = Some(SearchHit {
                title,
                url,
                snippet: tail,
                page_age: None,
            });
            continue;
        }
        if line.len() >= 4 && line[..4].eq_ignore_ascii_case("url:") {
            let url = line[4..].split_whitespace().next().unwrap_or("");
            if is_http_url(url) {
                if let Some(h) = current.take() {
                    hits.push(h);
                }
                current = Some(SearchHit {
                    title: pending_title.take().unwrap_or_default(),
                    url: url.to_string(),
                    snippet: String::new(),
                    page_age: None,
                });
                continue;
            }
        }
        if let Some(h) = current.as_mut() {
            if let Some(next_title) = strip_numbered_bracket_prefix(line) {
                if let Some(done) = current.take() {
                    hits.push(done);
                }
                pending_title = (!next_title.is_empty()).then(|| next_title.to_string());
            } else {
                if !h.snippet.is_empty() {
                    h.snippet.push('\n');
                }
                h.snippet.push_str(line);
            }
        } else {
            let cleaned = clean_title_prefix(line);
            if !cleaned.is_empty() {
                pending_title = Some(cleaned);
            }
        }
    }
    if let Some(h) = current.take() {
        hits.push(h);
    }
    hits
}

pub(super) fn format_hits_for_model(hits: &[SearchHit], error: Option<&str>) -> String {
    if let Some(err) = error {
        return format!("Search failed: {err}");
    }
    if hits.is_empty() {
        return "No results found.".into();
    }
    let mut out = String::new();
    for (i, h) in hits.iter().enumerate() {
        if i > 0 {
            out.push_str("\n\n");
        }
        let title = if h.title.is_empty() {
            h.url.as_str()
        } else {
            h.title.as_str()
        };
        out.push_str(&format!("[{}] {}\nURL: {}", i + 1, title, h.url));
        if !h.snippet.is_empty() {
            out.push('\n');
            out.push_str(&clip_bytes(&h.snippet, MAX_HIT_SNIPPET_BYTES));
        }
    }
    out
}

/// Append one emulated assistant tool-call + user tool-result exchange into `req` in `target_protocol`.
pub(super) fn append_target_round_exchange(
    target_protocol: &str,
    req: &mut Value,
    parsed: &RoundParsed,
    results: &[(String, String, bool)],
) {
    let Some(obj) = req.as_object_mut() else {
        return;
    };
    let norm = normalize_protocol(target_protocol);
    match norm.as_str() {
        "anthropic" => {
            let Some(msgs) = obj.get_mut("messages").and_then(Value::as_array_mut) else {
                return;
            };
            let mut asst_blocks = Vec::new();
            if !parsed.thinking.is_empty() || parsed.thinking_signature.is_some() {
                asst_blocks.push(json!({
                    "type": "thinking",
                    "thinking": parsed.thinking,
                    "signature": parsed.thinking_signature.as_deref().unwrap_or("")
                }));
            }
            if !parsed.text.is_empty() {
                asst_blocks.push(json!({"type": "text", "text": parsed.text}));
            }
            for tc in &parsed.standin_calls {
                let inp: Value = serde_json::from_str(&tc.args_raw)
                    .ok()
                    .filter(Value::is_object)
                    .unwrap_or_else(|| json!({}));
                asst_blocks
                    .push(json!({"type": "tool_use", "id": tc.id, "name": tc.name, "input": inp}));
            }
            msgs.push(json!({"role": "assistant", "content": asst_blocks}));
            let res_blocks: Vec<Value> = results
                .iter()
                .map(|(cid, content, is_err)| {
                    let mut b =
                        json!({"type": "tool_result", "tool_use_id": cid, "content": content});
                    if *is_err {
                        b["is_error"] = json!(true);
                    }
                    b
                })
                .collect();
            msgs.push(json!({"role": "user", "content": res_blocks}));
        }
        "openai_responses" => {
            if let Some(Value::String(s)) = obj.get("input").cloned() {
                obj.insert(
                    "input".into(),
                    json!([{"type": "message", "role": "user", "content": [{"type": "input_text", "text": s}]}]),
                );
            }
            let Some(items) = obj.get_mut("input").and_then(Value::as_array_mut) else {
                return;
            };
            if !parsed.text.is_empty() {
                items.push(json!({
                    "type": "message",
                    "role": "assistant",
                    "content": [{"type": "output_text", "text": parsed.text}]
                }));
            }
            for tc in &parsed.standin_calls {
                items.push(json!({
                    "type": "function_call",
                    "call_id": tc.id,
                    "name": tc.name,
                    "arguments": if tc.args_raw.trim().is_empty() { "{}" } else { tc.args_raw.as_str() }
                }));
            }
            for (cid, content, _) in results {
                items.push(json!({
                    "type": "function_call_output",
                    "call_id": cid,
                    "output": content
                }));
            }
        }
        "openai_chat" => {
            let Some(msgs) = obj.get_mut("messages").and_then(Value::as_array_mut) else {
                return;
            };
            let tcs: Vec<Value> = parsed
                .standin_calls
                .iter()
                .map(|tc| {
                    json!({
                        "id": tc.id,
                        "type": "function",
                        "function": {
                            "name": tc.name,
                            "arguments": if tc.args_raw.trim().is_empty() { "{}" } else { tc.args_raw.as_str() }
                        }
                    })
                })
                .collect();
            let mut asst = json!({
                "role": "assistant",
                "content": if parsed.text.is_empty() { Value::Null } else { json!(parsed.text) },
                "tool_calls": tcs,
            });
            if !parsed.thinking.is_empty() {
                asst["reasoning_content"] = json!(parsed.thinking);
            }
            msgs.push(asst);
            for (cid, content, _) in results {
                msgs.push(json!({"role": "tool", "tool_call_id": cid, "content": content}));
            }
        }
        "gemini" => {
            let Some(contents) = obj.get_mut("contents").and_then(Value::as_array_mut) else {
                return;
            };
            let mut mparts = Vec::new();
            if !parsed.text.is_empty() {
                mparts.push(json!({"text": parsed.text}));
            }
            for tc in &parsed.standin_calls {
                let args_val: Value = serde_json::from_str(&tc.args_raw)
                    .ok()
                    .filter(Value::is_object)
                    .unwrap_or_else(|| json!({}));
                let mut fc = json!({"name": tc.name, "args": args_val});
                if !tc.id.is_empty() {
                    fc["id"] = json!(tc.id);
                }
                let mut p = json!({"functionCall": fc});
                if let Some(sig) = tc.thought_signature.as_deref().filter(|s| !s.is_empty()) {
                    p["thoughtSignature"] = json!(sig);
                }
                mparts.push(p);
            }
            contents.push(json!({"role": "model", "parts": mparts}));
            let mut uparts = Vec::new();
            for ((cid, content, is_err), tc) in results.iter().zip(parsed.standin_calls.iter()) {
                let mut fr = json!({
                    "name": tc.name,
                    "response": if *is_err { json!({"error": content}) } else { json!({"output": content}) }
                });
                if !cid.is_empty() {
                    fr["id"] = json!(cid);
                }
                uparts.push(json!({"functionResponse": fr}));
            }
            contents.push(json!({"role": "user", "parts": uparts}));
        }
        _ => {}
    }
}

pub(super) async fn call_provider_round(
    params: &EmulateParams,
    req_json: &Value,
) -> Result<(u16, Vec<Value>, Body, CallOutput), EmulateDispatchError> {
    let req_bytes = serde_json::to_vec(req_json).unwrap_or_default();
    let call_provider = params.provider.clone();
    let call_pool = params.pool.clone();
    let call_path = params.upstream_path.clone();
    let call_headers = params.headers_json.clone();
    let out = params
        .plugin
        .call_with_bodies(
            &params.ctx,
            "provider",
            "call",
            vec![Body::from_bytes(req_bytes)],
            move |h| {
                serde_json::to_vec(&json!({
                    "provider-id": call_provider,
                    "cred": {"pool": call_pool},
                    "req": {
                        "method": "POST",
                        "url": call_path,
                        "headers": call_headers,
                        "body": h[0],
                        "timeout-ms": 600_000,
                    }
                }))
                .unwrap_or_default()
            },
        )
        .await
        .map_err(|e| {
            let detail = e.to_string();
            EmulateDispatchError::Plugin(e.into_plugin_error(), detail)
        })?;
    let resp = unwrap_result(out.value.clone().unwrap_or(Value::Null)).map_err(|e| {
        let detail = e.code.as_wit().to_string();
        EmulateDispatchError::Plugin(e, detail)
    })?;
    let status = resp.get("status").and_then(Value::as_u64).unwrap_or(502) as u16;
    let handle = resp.get("body").and_then(Value::as_u64).unwrap_or(0) as u32;
    let body = out.take_body(handle).unwrap_or_else(Body::empty);
    let headers = resp
        .get("headers")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    Ok((status, headers, body, out))
}

pub(super) fn parse_round_payload(
    target_protocol: &str,
    raw: &[u8],
    standin_name: &str,
    emitter: &mut EmulatedClientEmitter,
    out_frames: &mut Vec<Vec<u8>>,
) -> RoundParsed {
    let trimmed = raw
        .iter()
        .position(|b| !b.is_ascii_whitespace())
        .map_or(&[][..], |p| &raw[p..]);
    let is_sse = trimmed.starts_with(b"data:") || trimmed.starts_with(b"event:");
    let norm = normalize_protocol(target_protocol);
    let mut parsed = RoundParsed::default();
    let mut tools: BTreeMap<usize, RoundToolCall> = BTreeMap::new();
    let mut item_to_idx: BTreeMap<String, usize> = BTreeMap::new();
    let mut next_idx = 0usize;

    let mut feed_value = |v: &Value| match norm.as_str() {
        "anthropic" => {
            if let Some(ev_ty) = v.get("type").and_then(Value::as_str) {
                match ev_ty {
                    "message_start" => {
                        if let Some(u) = v.pointer("/message/usage") {
                            parsed.usage.input_tokens = parsed
                                .usage
                                .input_tokens
                                .max(u.get("input_tokens").and_then(Value::as_u64).unwrap_or(0));
                            parsed.usage.cache_read_tokens = parsed.usage.cache_read_tokens.max(
                                u.get("cache_read_input_tokens")
                                    .and_then(Value::as_u64)
                                    .unwrap_or(0),
                            );
                            parsed.usage.cache_write_tokens = parsed.usage.cache_write_tokens.max(
                                u.get("cache_creation_input_tokens")
                                    .and_then(Value::as_u64)
                                    .unwrap_or(0),
                            );
                        }
                    }
                    "content_block_start" => {
                        let idx = v.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
                        if let Some(cb) = v.get("content_block")
                            && cb.get("type").and_then(Value::as_str) == Some("tool_use")
                        {
                            let id = cb
                                .get("id")
                                .and_then(Value::as_str)
                                .unwrap_or("toolu_0")
                                .to_string();
                            let name = cb
                                .get("name")
                                .and_then(Value::as_str)
                                .unwrap_or_default()
                                .to_string();
                            let init_args = cb
                                .get("input")
                                .filter(|i| i.as_object().is_some_and(|m| !m.is_empty()))
                                .map(Value::to_string)
                                .unwrap_or_default();
                            tools.insert(
                                idx,
                                RoundToolCall {
                                    id,
                                    name,
                                    args_raw: init_args,
                                    thought_signature: None,
                                },
                            );
                        }
                    }
                    "content_block_delta" => {
                        let idx = v.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
                        let d = v.get("delta").unwrap_or(&Value::Null);
                        match d.get("type").and_then(Value::as_str).unwrap_or("") {
                            "text_delta" => {
                                if let Some(t) = d.get("text").and_then(Value::as_str) {
                                    parsed.text.push_str(t);
                                    emitter.push_text(t, out_frames);
                                }
                            }
                            "thinking_delta" => {
                                if let Some(t) = d.get("thinking").and_then(Value::as_str) {
                                    parsed.thinking.push_str(t);
                                    emitter.push_thinking(t, out_frames);
                                }
                            }
                            "signature_delta" => {
                                if let Some(sig) = d.get("signature").and_then(Value::as_str) {
                                    parsed
                                        .thinking_signature
                                        .get_or_insert_with(String::new)
                                        .push_str(sig);
                                }
                            }
                            "input_json_delta" => {
                                if let Some(pj) = d.get("partial_json").and_then(Value::as_str)
                                    && let Some(tc) = tools.get_mut(&idx)
                                {
                                    tc.args_raw.push_str(pj);
                                }
                            }
                            _ => {}
                        }
                    }
                    "message_delta" => {
                        if let Some(sr) = v.pointer("/delta/stop_reason").and_then(Value::as_str) {
                            parsed.finish_reason = sr.to_string();
                        }
                        if let Some(u) = v.get("usage") {
                            parsed.usage.output_tokens = parsed
                                .usage
                                .output_tokens
                                .max(u.get("output_tokens").and_then(Value::as_u64).unwrap_or(0));
                        }
                    }
                    "message" => {
                        if let Some(blocks) = v.get("content").and_then(Value::as_array) {
                            for (i, b) in blocks.iter().enumerate() {
                                match b.get("type").and_then(Value::as_str).unwrap_or("") {
                                    "text" => {
                                        if let Some(t) = b.get("text").and_then(Value::as_str) {
                                            parsed.text.push_str(t);
                                            emitter.push_text(t, out_frames);
                                        }
                                    }
                                    "thinking" => {
                                        if let Some(t) = b.get("thinking").and_then(Value::as_str) {
                                            parsed.thinking.push_str(t);
                                            emitter.push_thinking(t, out_frames);
                                        }
                                        if let Some(sig) =
                                            b.get("signature").and_then(Value::as_str)
                                            && !sig.is_empty()
                                        {
                                            parsed.thinking_signature = Some(sig.to_string());
                                        }
                                    }
                                    "tool_use" => {
                                        tools.insert(
                                            i,
                                            RoundToolCall {
                                                id: b
                                                    .get("id")
                                                    .and_then(Value::as_str)
                                                    .unwrap_or("toolu_0")
                                                    .to_string(),
                                                name: b
                                                    .get("name")
                                                    .and_then(Value::as_str)
                                                    .unwrap_or_default()
                                                    .to_string(),
                                                args_raw: b
                                                    .get("input")
                                                    .map(Value::to_string)
                                                    .unwrap_or_else(|| "{}".into()),
                                                thought_signature: None,
                                            },
                                        );
                                    }
                                    _ => {}
                                }
                            }
                        }
                        if let Some(sr) = v.get("stop_reason").and_then(Value::as_str) {
                            parsed.finish_reason = sr.to_string();
                        }
                        if let Some(u) = v.get("usage") {
                            parsed.usage.input_tokens =
                                u.get("input_tokens").and_then(Value::as_u64).unwrap_or(0);
                            parsed.usage.output_tokens =
                                u.get("output_tokens").and_then(Value::as_u64).unwrap_or(0);
                            parsed.usage.cache_read_tokens = u
                                .get("cache_read_input_tokens")
                                .and_then(Value::as_u64)
                                .unwrap_or(0);
                            parsed.usage.cache_write_tokens = u
                                .get("cache_creation_input_tokens")
                                .and_then(Value::as_u64)
                                .unwrap_or(0);
                        }
                    }
                    _ => {}
                }
            }
        }
        "openai_responses" => {
            if let Some(ev_ty) = v.get("type").and_then(Value::as_str) {
                match ev_ty {
                    "response.output_text.delta" => {
                        if let Some(t) = v.get("delta").and_then(Value::as_str) {
                            parsed.text.push_str(t);
                            emitter.push_text(t, out_frames);
                        }
                    }
                    "response.reasoning_summary_text.delta" | "response.reasoning_text.delta" => {
                        if let Some(t) = v.get("delta").and_then(Value::as_str) {
                            parsed.thinking.push_str(t);
                            emitter.push_thinking(t, out_frames);
                        }
                    }
                    "response.output_item.added" => {
                        if let Some(item) = v.get("item")
                            && item.get("type").and_then(Value::as_str) == Some("function_call")
                        {
                            let idx = next_idx;
                            next_idx += 1;
                            if let Some(iid) = item.get("id").and_then(Value::as_str) {
                                item_to_idx.insert(iid.to_string(), idx);
                            }
                            tools.insert(
                                idx,
                                RoundToolCall {
                                    id: item
                                        .get("call_id")
                                        .or_else(|| item.get("id"))
                                        .and_then(Value::as_str)
                                        .unwrap_or("call_0")
                                        .to_string(),
                                    name: item
                                        .get("name")
                                        .and_then(Value::as_str)
                                        .unwrap_or_default()
                                        .to_string(),
                                    args_raw: String::new(),
                                    thought_signature: None,
                                },
                            );
                        }
                    }
                    "response.function_call_arguments.delta" => {
                        if let Some(d) = v.get("delta").and_then(Value::as_str)
                            && let Some(iid) = v.get("item_id").and_then(Value::as_str)
                            && let Some(&idx) = item_to_idx.get(iid)
                            && let Some(tc) = tools.get_mut(&idx)
                        {
                            tc.args_raw.push_str(d);
                        }
                    }
                    "response.output_item.done" => {
                        if let Some(item) = v.get("item")
                            && item.get("type").and_then(Value::as_str) == Some("function_call")
                        {
                            let idx = item
                                .get("id")
                                .and_then(Value::as_str)
                                .and_then(|iid| item_to_idx.get(iid).copied())
                                .unwrap_or_else(|| {
                                    let i = next_idx;
                                    next_idx += 1;
                                    tools.insert(
                                        i,
                                        RoundToolCall {
                                            id: item
                                                .get("call_id")
                                                .or_else(|| item.get("id"))
                                                .and_then(Value::as_str)
                                                .unwrap_or("call_0")
                                                .to_string(),
                                            name: item
                                                .get("name")
                                                .and_then(Value::as_str)
                                                .unwrap_or_default()
                                                .to_string(),
                                            args_raw: String::new(),
                                            thought_signature: None,
                                        },
                                    );
                                    i
                                });
                            if let Some(tc) = tools.get_mut(&idx)
                                && tc.args_raw.is_empty()
                                && let Some(a) = item.get("arguments").and_then(Value::as_str)
                            {
                                tc.args_raw = a.to_string();
                            }
                        }
                    }
                    "response.completed" | "response.incomplete" => {
                        if let Some(u) = v.pointer("/response/usage") {
                            parsed.usage.input_tokens =
                                u.get("input_tokens").and_then(Value::as_u64).unwrap_or(0);
                            parsed.usage.output_tokens =
                                u.get("output_tokens").and_then(Value::as_u64).unwrap_or(0);
                            parsed.usage.cache_read_tokens = u
                                .pointer("/input_tokens_details/cached_tokens")
                                .and_then(Value::as_u64)
                                .unwrap_or(0);
                            parsed.usage.reasoning_tokens = u
                                .pointer("/output_tokens_details/reasoning_tokens")
                                .and_then(Value::as_u64)
                                .unwrap_or(0);
                        }
                    }
                    _ => {}
                }
            } else if v.get("object").and_then(Value::as_str) == Some("response") {
                if let Some(items) = v.get("output").and_then(Value::as_array) {
                    for item in items {
                        match item.get("type").and_then(Value::as_str).unwrap_or("") {
                            "message" => {
                                if let Some(cs) = item.get("content").and_then(Value::as_array) {
                                    for c in cs {
                                        if let Some(t) = c.get("text").and_then(Value::as_str) {
                                            parsed.text.push_str(t);
                                            emitter.push_text(t, out_frames);
                                        }
                                    }
                                }
                            }
                            "function_call" => {
                                let idx = next_idx;
                                next_idx += 1;
                                tools.insert(
                                    idx,
                                    RoundToolCall {
                                        id: item
                                            .get("call_id")
                                            .or_else(|| item.get("id"))
                                            .and_then(Value::as_str)
                                            .unwrap_or("call_0")
                                            .to_string(),
                                        name: item
                                            .get("name")
                                            .and_then(Value::as_str)
                                            .unwrap_or_default()
                                            .to_string(),
                                        args_raw: item
                                            .get("arguments")
                                            .and_then(Value::as_str)
                                            .unwrap_or("{}")
                                            .to_string(),
                                        thought_signature: None,
                                    },
                                );
                            }
                            _ => {}
                        }
                    }
                }
                if let Some(u) = v.get("usage") {
                    parsed.usage.input_tokens =
                        u.get("input_tokens").and_then(Value::as_u64).unwrap_or(0);
                    parsed.usage.output_tokens =
                        u.get("output_tokens").and_then(Value::as_u64).unwrap_or(0);
                }
            }
        }
        "openai_chat" => {
            if let Some(u) = v.get("usage").filter(|u| u.is_object()) {
                parsed.usage.input_tokens = parsed
                    .usage
                    .input_tokens
                    .max(u.get("prompt_tokens").and_then(Value::as_u64).unwrap_or(0));
                parsed.usage.output_tokens = parsed.usage.output_tokens.max(
                    u.get("completion_tokens")
                        .and_then(Value::as_u64)
                        .unwrap_or(0),
                );
            }
            if let Some(ch) = v
                .get("choices")
                .and_then(Value::as_array)
                .and_then(|a| a.first())
            {
                if let Some(fr) = ch.get("finish_reason").and_then(Value::as_str) {
                    parsed.finish_reason = fr.to_string();
                }
                let container = ch.get("delta").or_else(|| ch.get("message"));
                if let Some(c) = container {
                    if let Some(r) = c
                        .get("reasoning_content")
                        .or_else(|| c.get("reasoning"))
                        .and_then(Value::as_str)
                        && !r.is_empty()
                    {
                        parsed.thinking.push_str(r);
                        emitter.push_thinking(r, out_frames);
                    }
                    if let Some(t) = c.get("content").and_then(Value::as_str)
                        && !t.is_empty()
                    {
                        parsed.text.push_str(t);
                        emitter.push_text(t, out_frames);
                    }
                    if let Some(tcs) = c.get("tool_calls").and_then(Value::as_array) {
                        for (pos, tc) in tcs.iter().enumerate() {
                            let idx = tc
                                .get("index")
                                .and_then(Value::as_u64)
                                .map(|n| n as usize)
                                .unwrap_or(pos);
                            let entry = tools.entry(idx).or_insert_with(|| RoundToolCall {
                                id: format!("call_{idx}"),
                                ..RoundToolCall::default()
                            });
                            if let Some(id) = tc
                                .get("id")
                                .and_then(Value::as_str)
                                .filter(|s| !s.is_empty())
                            {
                                entry.id = id.to_string();
                            }
                            if let Some(name) = tc
                                .pointer("/function/name")
                                .and_then(Value::as_str)
                                .filter(|s| !s.is_empty())
                            {
                                entry.name = name.to_string();
                            }
                            if let Some(a) =
                                tc.pointer("/function/arguments").and_then(Value::as_str)
                            {
                                entry.args_raw.push_str(a);
                            }
                        }
                    }
                }
            }
        }
        "gemini" => {
            let root = v.get("response").filter(|x| x.is_object()).unwrap_or(v);
            if let Some(um) = root.get("usageMetadata") {
                parsed.usage.input_tokens = parsed.usage.input_tokens.max(
                    um.get("promptTokenCount")
                        .and_then(Value::as_u64)
                        .unwrap_or(0),
                );
                let cand_tok = um
                    .get("candidatesTokenCount")
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                let th_tok = um
                    .get("thoughtsTokenCount")
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                parsed.usage.reasoning_tokens = parsed.usage.reasoning_tokens.max(th_tok);
                parsed.usage.output_tokens = parsed
                    .usage
                    .output_tokens
                    .max(cand_tok.saturating_add(th_tok));
            }
            if let Some(cand) = root
                .get("candidates")
                .and_then(Value::as_array)
                .and_then(|a| a.first())
            {
                if let Some(fr) = cand.get("finishReason").and_then(Value::as_str) {
                    parsed.finish_reason = fr.to_string();
                }
                if let Some(parts) = cand.pointer("/content/parts").and_then(Value::as_array) {
                    for p in parts {
                        let is_th = p.get("thought").and_then(Value::as_bool).unwrap_or(false);
                        if let Some(t) = p.get("text").and_then(Value::as_str) {
                            if is_th {
                                parsed.thinking.push_str(t);
                                emitter.push_thinking(t, out_frames);
                            } else {
                                parsed.text.push_str(t);
                                emitter.push_text(t, out_frames);
                            }
                        } else if let Some(fc) = p.get("functionCall") {
                            let idx = next_idx;
                            next_idx += 1;
                            tools.insert(
                                idx,
                                RoundToolCall {
                                    id: fc
                                        .get("id")
                                        .and_then(Value::as_str)
                                        .filter(|s| !s.is_empty())
                                        .map(str::to_string)
                                        .unwrap_or_else(|| format!("call_gm_{idx}")),
                                    name: fc
                                        .get("name")
                                        .and_then(Value::as_str)
                                        .unwrap_or_default()
                                        .to_string(),
                                    args_raw: fc
                                        .get("args")
                                        .map(Value::to_string)
                                        .unwrap_or_else(|| "{}".into()),
                                    thought_signature: p
                                        .get("thoughtSignature")
                                        .and_then(Value::as_str)
                                        .map(str::to_string),
                                },
                            );
                        }
                    }
                }
            }
        }
        _ => {}
    };

    if is_sse {
        for line in String::from_utf8_lossy(raw).lines() {
            let Some(rest) = line.strip_prefix("data:") else {
                continue;
            };
            let payload = rest.trim();
            if payload.is_empty() || payload == "[DONE]" {
                continue;
            }
            if let Ok(v) = serde_json::from_str::<Value>(payload) {
                feed_value(&v);
            }
        }
    } else if let Ok(v) = serde_json::from_slice::<Value>(raw) {
        match v {
            Value::Array(items) => {
                for item in &items {
                    feed_value(item);
                }
            }
            other => feed_value(&other),
        }
    }

    for (_, tc) in tools {
        if tc.name == standin_name {
            parsed.standin_calls.push(tc);
        } else {
            parsed.client_calls.push(tc);
        }
    }
    parsed
}
