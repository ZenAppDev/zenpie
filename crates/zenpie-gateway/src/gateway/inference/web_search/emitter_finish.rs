//! 模拟联网搜索 SSE 终态帧与非流式完整 JSON 响应合成。

use serde_json::{Map, Value, json};

use super::emitter::{EmulatedClientEmitter, EmulatedLineCiter, RoundUsage, SearchHit, format_sse};
use crate::gateway::inference::InferenceProtocol;

impl EmulatedClientEmitter {
    pub(in crate::gateway::inference) fn finish_sse(
        &mut self,
        has_client_tools: bool,
        finish_reason: &str,
        usage: &RoundUsage,
        out: &mut Vec<Vec<u8>>,
    ) {
        self.flush_citer(out);
        self.ensure_started(out);
        match self.protocol {
            InferenceProtocol::Anthropic => {
                self.close_anth_block(out);
                let sr = if has_client_tools {
                    "tool_use"
                } else if finish_reason == "max_tokens" || finish_reason == "length" {
                    "max_tokens"
                } else {
                    "end_turn"
                };
                let mut u = json!({
                    "input_tokens": usage.input_tokens,
                    "output_tokens": usage.output_tokens,
                });
                if usage.cache_read_tokens > 0 {
                    u["cache_read_input_tokens"] = json!(usage.cache_read_tokens);
                }
                if usage.cache_write_tokens > 0 {
                    u["cache_creation_input_tokens"] = json!(usage.cache_write_tokens);
                }
                if usage.web_search_requests > 0 {
                    u["server_tool_use"] =
                        json!({"web_search_requests": usage.web_search_requests});
                }
                out.push(format_sse(
                    Some("message_delta"),
                    &json!({
                        "type": "message_delta",
                        "delta": {"stop_reason": sr, "stop_sequence": Value::Null},
                        "usage": u
                    })
                    .to_string(),
                ));
                out.push(format_sse(
                    Some("message_stop"),
                    &json!({"type": "message_stop"}).to_string(),
                ));
            }
            InferenceProtocol::OpenAiResponses => {
                self.close_responses_msg(out);
                let resp = json!({
                    "id": self.response_id,
                    "object": "response",
                    "created_at": 0,
                    "status": "completed",
                    "model": self.model,
                    "output": self.responses_completed_output,
                    "output_text": self.all_text,
                    "incomplete_details": Value::Null,
                    "parallel_tool_calls": true,
                    "tool_choice": "auto",
                    "tools": [],
                    "error": Value::Null,
                    "usage": {
                        "input_tokens": usage.input_tokens + usage.cache_read_tokens + usage.cache_write_tokens,
                        "input_tokens_details": {"cached_tokens": usage.cache_read_tokens},
                        "output_tokens": usage.output_tokens,
                        "output_tokens_details": {"reasoning_tokens": usage.reasoning_tokens},
                        "total_tokens": usage.input_tokens + usage.cache_read_tokens + usage.cache_write_tokens + usage.output_tokens,
                    }
                });
                self.emit_responses_ev(out, "response.completed", json!({"response": resp}));
            }
            InferenceProtocol::OpenAiChat => {
                let fr = if has_client_tools {
                    "tool_calls"
                } else if finish_reason == "max_tokens" || finish_reason == "length" {
                    "length"
                } else {
                    "stop"
                };
                let delta = if self.chat_annotations.is_empty() {
                    json!({})
                } else {
                    json!({"annotations": std::mem::take(&mut self.chat_annotations)})
                };
                let end_chunk = json!({
                    "id": self.response_id,
                    "object": "chat.completion.chunk",
                    "created": 0,
                    "model": self.model,
                    "choices": [{"index": 0, "delta": delta, "finish_reason": fr}]
                });
                out.push(format_sse(None, &end_chunk.to_string()));
                let u_chunk = json!({
                    "id": self.response_id,
                    "object": "chat.completion.chunk",
                    "created": 0,
                    "model": self.model,
                    "choices": [],
                    "usage": {
                        "prompt_tokens": usage.input_tokens + usage.cache_read_tokens + usage.cache_write_tokens,
                        "completion_tokens": usage.output_tokens,
                        "total_tokens": usage.input_tokens + usage.cache_read_tokens + usage.cache_write_tokens + usage.output_tokens,
                    }
                });
                out.push(format_sse(None, &u_chunk.to_string()));
                out.push(format_sse(None, "[DONE]"));
            }
            InferenceProtocol::Gemini => {
                let mut cand = json!({
                    "index": 0,
                    "content": {"role": "model", "parts": []},
                    "finishReason": if finish_reason == "max_tokens" || finish_reason == "length" { "MAX_TOKENS" } else { "STOP" }
                });
                if let Some(gm) = build_gemini_grounding(&self.gemini_queries, &self.gemini_hits) {
                    cand["groundingMetadata"] = gm;
                }
                let chunk = json!({
                    "candidates": [cand],
                    "modelVersion": self.model,
                    "responseId": self.response_id,
                    "usageMetadata": {
                        "promptTokenCount": usage.input_tokens + usage.cache_read_tokens,
                        "candidatesTokenCount": usage.output_tokens.saturating_sub(usage.reasoning_tokens),
                        "thoughtsTokenCount": usage.reasoning_tokens,
                        "totalTokenCount": usage.input_tokens + usage.cache_read_tokens + usage.output_tokens,
                    }
                });
                out.push(format_sse(None, &chunk.to_string()));
            }
            _ => {}
        }
    }

    pub(in crate::gateway::inference) fn build_json_response(
        &mut self,
        has_client_tools: bool,
        finish_reason: &str,
        usage: &RoundUsage,
    ) -> Value {
        let mut scratch = Vec::new();
        self.flush_citer(&mut scratch);
        let mut all_hits: Vec<SearchHit> = Vec::new();
        for (_, _, hits, _) in &self.emitted_searches {
            all_hits.extend(hits.iter().cloned());
        }
        let cits = {
            let mut c = EmulatedLineCiter::default();
            c.arm(&all_hits);
            let mut found = Vec::new();
            for (_, cs) in c.feed(&self.all_text) {
                found.extend(cs);
            }
            if let Some((_, cs)) = c.flush() {
                found.extend(cs);
            }
            found
        };
        match self.protocol {
            InferenceProtocol::Anthropic => {
                let mut content = Vec::new();
                if !self.all_thinking.is_empty() {
                    content.push(
                        json!({"type": "thinking", "thinking": self.all_thinking, "signature": ""}),
                    );
                }
                for (id, query, hits, err) in &self.emitted_searches {
                    content.push(json!({"type": "server_tool_use", "id": id, "name": "web_search", "input": {"query": query}}));
                    content.push(json!({"type": "web_search_tool_result", "tool_use_id": id, "content": encode_anth_ws_content(hits, err.as_deref())}));
                }
                if !self.all_text.is_empty() {
                    let mut blk = json!({"type": "text", "text": self.all_text});
                    if !cits.is_empty() {
                        blk["citations"] = Value::Array(
                            cits.iter()
                                .map(|c| {
                                    json!({
                                        "type": "web_search_result_location",
                                        "url": c.url,
                                        "title": c.title.as_deref(),
                                        "encrypted_index": "",
                                        "cited_text": c.cited_text,
                                    })
                                })
                                .collect(),
                        );
                    }
                    content.push(blk);
                }
                for tc in &self.emitted_client_calls {
                    let inp: Value = serde_json::from_str(&tc.args_raw)
                        .ok()
                        .filter(Value::is_object)
                        .unwrap_or_else(|| json!({}));
                    content.push(
                        json!({"type": "tool_use", "id": tc.id, "name": tc.name, "input": inp}),
                    );
                }
                let mut u = json!({"input_tokens": usage.input_tokens, "output_tokens": usage.output_tokens});
                if usage.web_search_requests > 0 {
                    u["server_tool_use"] =
                        json!({"web_search_requests": usage.web_search_requests});
                }
                json!({
                    "id": self.response_id,
                    "type": "message",
                    "role": "assistant",
                    "model": self.model,
                    "content": content,
                    "stop_reason": if has_client_tools { "tool_use" } else { "end_turn" },
                    "stop_sequence": Value::Null,
                    "usage": u
                })
            }
            InferenceProtocol::OpenAiResponses => {
                let mut output = Vec::new();
                for (idx, (_, query, hits, err)) in self.emitted_searches.iter().enumerate() {
                    let sources: Vec<Value> = hits
                        .iter()
                        .filter(|h| !h.url.is_empty())
                        .map(|h| json!({"type": "url", "url": h.url}))
                        .collect();
                    let mut action = json!({"type": "search", "query": query, "queries": [query]});
                    if !sources.is_empty() {
                        action["sources"] = Value::Array(sources);
                    }
                    output.push(json!({
                        "id": format!("ws_zp_{idx}"),
                        "type": "web_search_call",
                        "status": if err.is_some() { "failed" } else { "completed" },
                        "action": action
                    }));
                }
                if !self.all_text.is_empty() {
                    let anns: Vec<Value> = cits
                        .iter()
                        .map(|c| {
                            json!({
                                "type": "url_citation",
                                "url": c.url,
                                "title": c.title.as_deref().unwrap_or(""),
                                "start_index": c.start_index,
                                "end_index": c.end_index,
                            })
                        })
                        .collect();
                    output.push(json!({
                        "id": "msg_0",
                        "type": "message",
                        "status": "completed",
                        "role": "assistant",
                        "content": [{"type": "output_text", "text": self.all_text, "annotations": anns}]
                    }));
                }
                for (idx, tc) in self.emitted_client_calls.iter().enumerate() {
                    output.push(json!({
                        "id": format!("fc_{idx}"),
                        "type": "function_call",
                        "status": "completed",
                        "call_id": tc.id,
                        "name": tc.name,
                        "arguments": if tc.args_raw.trim().is_empty() { "{}" } else { tc.args_raw.as_str() }
                    }));
                }
                json!({
                    "id": self.response_id,
                    "object": "response",
                    "created_at": 0,
                    "status": "completed",
                    "model": self.model,
                    "output": output,
                    "output_text": self.all_text,
                    "incomplete_details": Value::Null,
                    "parallel_tool_calls": true,
                    "tool_choice": "auto",
                    "tools": [],
                    "error": Value::Null,
                    "usage": {
                        "input_tokens": usage.input_tokens + usage.cache_read_tokens + usage.cache_write_tokens,
                        "output_tokens": usage.output_tokens,
                        "total_tokens": usage.input_tokens + usage.cache_read_tokens + usage.cache_write_tokens + usage.output_tokens,
                    }
                })
            }
            InferenceProtocol::OpenAiChat => {
                let mut msg = Map::new();
                msg.insert("role".into(), json!("assistant"));
                msg.insert("content".into(), json!(self.all_text));
                if !self.all_thinking.is_empty() {
                    msg.insert("reasoning_content".into(), json!(self.all_thinking));
                }
                if !cits.is_empty() {
                    msg.insert(
                        "annotations".into(),
                        Value::Array(
                            cits.iter()
                                .map(|c| {
                                    json!({
                                        "type": "url_citation",
                                        "url_citation": {
                                            "url": c.url,
                                            "title": c.title.as_deref().unwrap_or(""),
                                            "start_index": c.start_index,
                                            "end_index": c.end_index,
                                        }
                                    })
                                })
                                .collect(),
                        ),
                    );
                }
                if !self.emitted_client_calls.is_empty() {
                    msg.insert(
                        "tool_calls".into(),
                        Value::Array(
                            self.emitted_client_calls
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
                                .collect(),
                        ),
                    );
                }
                json!({
                    "id": self.response_id,
                    "object": "chat.completion",
                    "created": 0,
                    "model": self.model,
                    "choices": [{
                        "index": 0,
                        "message": Value::Object(msg),
                        "finish_reason": if has_client_tools { "tool_calls" } else if finish_reason == "length" { "length" } else { "stop" }
                    }],
                    "usage": {
                        "prompt_tokens": usage.input_tokens + usage.cache_read_tokens + usage.cache_write_tokens,
                        "completion_tokens": usage.output_tokens,
                        "total_tokens": usage.input_tokens + usage.cache_read_tokens + usage.cache_write_tokens + usage.output_tokens,
                    }
                })
            }
            InferenceProtocol::Gemini => {
                let mut parts = Vec::new();
                if !self.all_thinking.is_empty() {
                    parts.push(json!({"text": self.all_thinking, "thought": true}));
                }
                if !self.all_text.is_empty() {
                    parts.push(json!({"text": self.all_text}));
                }
                for tc in &self.emitted_client_calls {
                    let args_val: Value = serde_json::from_str(&tc.args_raw)
                        .ok()
                        .filter(Value::is_object)
                        .unwrap_or_else(|| json!({}));
                    parts.push(
                        json!({"functionCall": {"id": tc.id, "name": tc.name, "args": args_val}}),
                    );
                }
                let mut cand = json!({
                    "index": 0,
                    "content": {"role": "model", "parts": parts},
                    "finishReason": "STOP"
                });
                if let Some(gm) = build_gemini_grounding(&self.gemini_queries, &self.gemini_hits) {
                    cand["groundingMetadata"] = gm;
                }
                json!({
                    "candidates": [cand],
                    "modelVersion": self.model,
                    "responseId": self.response_id,
                    "usageMetadata": {
                        "promptTokenCount": usage.input_tokens + usage.cache_read_tokens,
                        "candidatesTokenCount": usage.output_tokens,
                        "totalTokenCount": usage.input_tokens + usage.cache_read_tokens + usage.output_tokens,
                    }
                })
            }
            _ => json!({}),
        }
    }
}

pub(super) fn encode_anth_ws_content(hits: &[SearchHit], error_code: Option<&str>) -> Value {
    if let Some(code) = error_code {
        return json!({"type": "web_search_tool_result_error", "error_code": code});
    }
    Value::Array(
        hits.iter()
            .map(|h| {
                json!({
                    "type": "web_search_result",
                    "url": h.url,
                    "title": h.title,
                    "encrypted_content": "",
                    "page_age": h.page_age.as_deref(),
                })
            })
            .collect(),
    )
}

fn build_gemini_grounding(queries: &[String], hits: &[SearchHit]) -> Option<Value> {
    if queries.is_empty() && hits.is_empty() {
        return None;
    }
    let mut gm = Map::new();
    if !queries.is_empty() {
        gm.insert("webSearchQueries".into(), json!(queries));
    }
    if !hits.is_empty() {
        let chunks: Vec<Value> = hits
            .iter()
            .filter(|h| !h.url.is_empty())
            .map(|h| json!({"web": {"uri": h.url, "title": h.title}}))
            .collect();
        if !chunks.is_empty() {
            gm.insert("groundingChunks".into(), Value::Array(chunks));
        }
    }
    (!gm.is_empty()).then_some(Value::Object(gm))
}
