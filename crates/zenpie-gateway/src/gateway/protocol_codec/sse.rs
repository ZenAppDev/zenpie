//! Incremental SSE stream decoder and stateful encoder for 4 protocols.

use std::collections::BTreeMap;

use serde_json::{Value, json};

use super::str_of;

pub(super) enum IrStreamEvent {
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

pub(super) fn decode_sse_event(from: &str, data: &str) -> Vec<IrStreamEvent> {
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
pub(super) struct SseEncoderState {
    started: bool,
    finished: bool,
    gemini_pending_tools: BTreeMap<usize, (String, String)>,
}

impl SseEncoderState {
    pub(super) fn encode(&mut self, to: &str, model: &str, ev: IrStreamEvent, buf: &mut String) {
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

    pub(super) fn finish_eof(&mut self, to: &str, model: &str, buf: &mut String) {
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

pub(super) fn find_sse_sep(buf: &[u8]) -> Option<(usize, usize)> {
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
