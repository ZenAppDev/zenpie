//! 模拟联网搜索的流式 SSE 事件合成器与行级引用（Citation）增量匹配器。

use std::collections::BTreeSet;
use std::sync::Arc;

use serde_json::{Value, json};
use zenpie_host::bus::{CallContext, PluginError};
use zenpie_host::wasm::WasmPlugin;

use super::emitter_finish::encode_anth_ws_content;
use super::{InboundWebSearchInfo, MAX_CITED_TEXT_CHARS};
use crate::gateway::Shared;
use crate::gateway::inference::InferenceProtocol;

#[derive(Debug, Clone)]
pub(in crate::gateway::inference) struct EmulateParams {
    pub(in crate::gateway::inference) shared: Arc<Shared>,
    pub(in crate::gateway::inference) plugin: Arc<WasmPlugin>,
    pub(in crate::gateway::inference) ctx: CallContext,
    pub(in crate::gateway::inference) provider: String,
    pub(in crate::gateway::inference) pool: String,
    pub(in crate::gateway::inference) upstream_path: String,
    pub(in crate::gateway::inference) headers_json: Vec<Value>,
    pub(in crate::gateway::inference) inbound_protocol: InferenceProtocol,
    pub(in crate::gateway::inference) target_protocol: String,
    pub(in crate::gateway::inference) inbound_model: String,
    pub(in crate::gateway::inference) request_id: String,
    pub(in crate::gateway::inference) effective_agent: Option<String>,
    pub(in crate::gateway::inference) stream: bool,
    pub(in crate::gateway::inference) has_next: bool,
    pub(in crate::gateway::inference) standin_tool_name: String,
    pub(in crate::gateway::inference) inbound_ws: InboundWebSearchInfo,
    pub(in crate::gateway::inference) round0_req_json: Value,
}

#[derive(Debug)]
pub(in crate::gateway::inference) enum EmulateDispatchError {
    RetryStatus(u16),
    Plugin(PluginError, String),
}

#[derive(Debug, Clone, Default)]
pub(in crate::gateway::inference) struct SearchHit {
    pub(in crate::gateway::inference) title: String,
    pub(in crate::gateway::inference) url: String,
    pub(in crate::gateway::inference) snippet: String,
    pub(in crate::gateway::inference) page_age: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub(super) struct RoundToolCall {
    pub(super) id: String,
    pub(super) name: String,
    pub(super) args_raw: String,
    pub(super) thought_signature: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub(in crate::gateway::inference) struct RoundUsage {
    pub(super) input_tokens: u64,
    pub(super) output_tokens: u64,
    pub(super) cache_read_tokens: u64,
    pub(super) cache_write_tokens: u64,
    pub(super) reasoning_tokens: u64,
    pub(super) web_search_requests: u32,
}

impl RoundUsage {
    pub(super) fn accumulate(&mut self, other: &Self) {
        self.input_tokens = self.input_tokens.saturating_add(other.input_tokens);
        self.output_tokens = self.output_tokens.saturating_add(other.output_tokens);
        self.cache_read_tokens = self
            .cache_read_tokens
            .saturating_add(other.cache_read_tokens);
        self.cache_write_tokens = self
            .cache_write_tokens
            .saturating_add(other.cache_write_tokens);
        self.reasoning_tokens = self.reasoning_tokens.saturating_add(other.reasoning_tokens);
        self.web_search_requests = self
            .web_search_requests
            .saturating_add(other.web_search_requests);
    }
}

#[derive(Debug, Clone, Default)]
pub(super) struct RoundParsed {
    pub(super) thinking: String,
    pub(super) thinking_signature: Option<String>,
    pub(super) text: String,
    pub(super) standin_calls: Vec<RoundToolCall>,
    pub(super) client_calls: Vec<RoundToolCall>,
    pub(super) finish_reason: String,
    pub(super) usage: RoundUsage,
}

#[derive(Debug, Clone)]
pub(in crate::gateway::inference) struct MatchedCitation {
    pub(in crate::gateway::inference) url: String,
    pub(in crate::gateway::inference) title: Option<String>,
    pub(in crate::gateway::inference) cited_text: String,
    pub(in crate::gateway::inference) start_index: usize,
    pub(in crate::gateway::inference) end_index: usize,
}

pub(super) fn clip_chars(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        return s.to_string();
    }
    s.chars().take(max_chars).collect()
}

pub(super) fn clip_bytes(s: &str, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        return s.to_string();
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    s[..end].to_string()
}

fn canonical_url_key(url: &str) -> String {
    let trimmed = url.trim();
    let no_scheme = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))
        .unwrap_or(trimmed);
    let no_frag = no_scheme.split_once('#').map_or(no_scheme, |(h, _)| h);
    let no_slash = no_frag.trim_end_matches('/');
    if let Some((host, rest)) = no_slash.split_once('/') {
        format!("{}/{}", host.to_ascii_lowercase(), rest)
    } else {
        no_slash.to_ascii_lowercase()
    }
}

/// Line-buffered URL citation matcher for emulated WebSearch output.
#[derive(Debug, Default)]
pub(in crate::gateway::inference) struct EmulatedLineCiter {
    hits: Vec<SearchHit>,
    pending: String,
    offset: usize,
}

impl EmulatedLineCiter {
    pub(in crate::gateway::inference) fn arm(&mut self, hits: &[SearchHit]) {
        for h in hits {
            if h.url.trim().is_empty() {
                continue;
            }
            let key = canonical_url_key(&h.url);
            if !self.hits.iter().any(|e| canonical_url_key(&e.url) == key) {
                self.hits.push(h.clone());
            }
        }
    }

    pub(in crate::gateway::inference) fn feed(
        &mut self,
        delta: &str,
    ) -> Vec<(String, Vec<MatchedCitation>)> {
        if delta.is_empty() {
            return Vec::new();
        }
        if self.hits.is_empty() {
            self.offset += delta.len();
            return vec![(delta.to_string(), Vec::new())];
        }
        self.pending.push_str(delta);
        let mut out = Vec::new();
        while let Some(nl) = self.pending.find('\n') {
            let line: String = self.pending.drain(..=nl).collect();
            let cits = self.match_line(&line, self.offset);
            self.offset += line.len();
            out.push((line, cits));
        }
        out
    }

    pub(in crate::gateway::inference) fn flush(
        &mut self,
    ) -> Option<(String, Vec<MatchedCitation>)> {
        if self.pending.is_empty() {
            return None;
        }
        let line = std::mem::take(&mut self.pending);
        let cits = self.match_line(&line, self.offset);
        self.offset += line.len();
        Some((line, cits))
    }

    fn match_line(&self, line: &str, base_offset: usize) -> Vec<MatchedCitation> {
        if line.trim().is_empty() || self.hits.is_empty() {
            return Vec::new();
        }
        let lower = line.to_ascii_lowercase();
        let mut out = Vec::new();
        let mut seen = BTreeSet::new();
        for h in &self.hits {
            let url = h.url.trim();
            if url.is_empty() {
                continue;
            }
            let key = canonical_url_key(url);
            let exact = url.trim_end_matches('/').to_ascii_lowercase();
            if let Some(pos) = lower.find(&exact).or_else(|| lower.find(&key))
                && seen.insert(key)
            {
                let len = if lower[pos..].starts_with(&exact) {
                    exact.len()
                } else {
                    url.len().min(line.len().saturating_sub(pos))
                };
                out.push(MatchedCitation {
                    url: url.to_string(),
                    title: (!h.title.trim().is_empty()).then(|| h.title.trim().to_string()),
                    cited_text: clip_chars(line.trim(), MAX_CITED_TEXT_CHARS),
                    start_index: base_offset + pos,
                    end_index: base_offset + pos + len,
                });
            }
        }
        out
    }
}

pub(super) fn format_sse(event: Option<&str>, data: &str) -> Vec<u8> {
    let mut s = String::with_capacity(data.len() + 32);
    if let Some(ev) = event {
        s.push_str("event: ");
        s.push_str(ev);
        s.push('\n');
    }
    for line in data.split('\n') {
        s.push_str("data: ");
        s.push_str(line);
        s.push('\n');
    }
    s.push('\n');
    s.into_bytes()
}

/// Unified single-envelope SSE & JSON emitter for the client's inbound protocol across rounds.
pub(in crate::gateway::inference) struct EmulatedClientEmitter {
    pub(super) protocol: InferenceProtocol,
    pub(super) model: String,
    pub(super) response_id: String,
    pub(super) started: bool,
    pub(super) seq: u64,
    pub(super) next_block_idx: usize,
    pub(super) active_anth_kind: Option<(&'static str, usize)>,
    pub(super) responses_msg_open: Option<(usize, String, String, Vec<Value>)>,
    pub(super) responses_completed_output: Vec<Value>,
    pub(super) all_text: String,
    pub(super) all_thinking: String,
    pub(super) chat_annotations: Vec<Value>,
    pub(super) gemini_queries: Vec<String>,
    pub(super) gemini_hits: Vec<SearchHit>,
    pub(super) emitted_searches: Vec<(String, String, Vec<SearchHit>, Option<String>)>,
    pub(super) emitted_client_calls: Vec<RoundToolCall>,
    pub(super) citer: EmulatedLineCiter,
    pub(super) need_paragraph_sep: bool,
    pub(super) has_emitted_text: bool,
}

impl EmulatedClientEmitter {
    pub(in crate::gateway::inference) fn new(
        protocol: InferenceProtocol,
        model: String,
        request_id: &str,
    ) -> Self {
        let prefix = match protocol {
            InferenceProtocol::Anthropic => "msg_",
            InferenceProtocol::OpenAiResponses => "resp_",
            InferenceProtocol::OpenAiChat => "chatcmpl-",
            _ => "resp_",
        };
        let clean_id: String = request_id
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
            .take(32)
            .collect();
        let response_id = if clean_id.is_empty() {
            format!("{prefix}zenpie")
        } else {
            format!("{prefix}{clean_id}")
        };
        Self {
            protocol,
            model,
            response_id,
            started: false,
            seq: 0,
            next_block_idx: 0,
            active_anth_kind: None,
            responses_msg_open: None,
            responses_completed_output: Vec::new(),
            all_text: String::new(),
            all_thinking: String::new(),
            chat_annotations: Vec::new(),
            gemini_queries: Vec::new(),
            gemini_hits: Vec::new(),
            emitted_searches: Vec::new(),
            emitted_client_calls: Vec::new(),
            citer: EmulatedLineCiter::default(),
            need_paragraph_sep: false,
            has_emitted_text: false,
        }
    }

    pub(super) fn emit_responses_ev(
        &mut self,
        out: &mut Vec<Vec<u8>>,
        name: &str,
        mut payload: Value,
    ) {
        if let Some(obj) = payload.as_object_mut() {
            obj.insert("type".into(), json!(name));
            obj.insert("sequence_number".into(), json!(self.seq));
        }
        self.seq += 1;
        out.push(format_sse(Some(name), &payload.to_string()));
    }

    pub(super) fn ensure_started(&mut self, out: &mut Vec<Vec<u8>>) {
        if self.started {
            return;
        }
        self.started = true;
        match self.protocol {
            InferenceProtocol::Anthropic => {
                let payload = json!({
                    "type": "message_start",
                    "message": {
                        "id": self.response_id,
                        "type": "message",
                        "role": "assistant",
                        "model": self.model,
                        "content": [],
                        "stop_reason": Value::Null,
                        "stop_sequence": Value::Null,
                        "usage": {"input_tokens": 0, "output_tokens": 0}
                    }
                });
                out.push(format_sse(Some("message_start"), &payload.to_string()));
            }
            InferenceProtocol::OpenAiResponses => {
                let env = json!({
                    "id": self.response_id,
                    "object": "response",
                    "created_at": 0,
                    "status": "in_progress",
                    "model": self.model,
                    "output": [],
                    "output_text": "",
                    "incomplete_details": Value::Null,
                    "parallel_tool_calls": true,
                    "tool_choice": "auto",
                    "tools": [],
                    "error": Value::Null,
                });
                self.emit_responses_ev(out, "response.created", json!({"response": env}));
                self.emit_responses_ev(out, "response.in_progress", json!({"response": env}));
            }
            InferenceProtocol::OpenAiChat => {
                let chunk = json!({
                    "id": self.response_id,
                    "object": "chat.completion.chunk",
                    "created": 0,
                    "model": self.model,
                    "choices": [{"index": 0, "delta": {"role": "assistant", "content": ""}, "finish_reason": Value::Null}]
                });
                out.push(format_sse(None, &chunk.to_string()));
            }
            _ => {}
        }
    }

    pub(super) fn close_anth_block(&mut self, out: &mut Vec<Vec<u8>>) {
        if let Some((_, idx)) = self.active_anth_kind.take() {
            let stop = json!({"type": "content_block_stop", "index": idx});
            out.push(format_sse(Some("content_block_stop"), &stop.to_string()));
        }
    }

    pub(super) fn close_responses_msg(&mut self, out: &mut Vec<Vec<u8>>) {
        let Some((oi, item_id, text, anns)) = self.responses_msg_open.take() else {
            return;
        };
        self.emit_responses_ev(
            out,
            "response.output_text.done",
            json!({
                "item_id": item_id,
                "output_index": oi,
                "content_index": 0,
                "text": text,
                "logprobs": []
            }),
        );
        let part = json!({
            "type": "output_text",
            "text": text,
            "annotations": anns,
            "logprobs": []
        });
        self.emit_responses_ev(
            out,
            "response.content_part.done",
            json!({
                "item_id": item_id,
                "output_index": oi,
                "content_index": 0,
                "part": part
            }),
        );
        let item = json!({
            "id": item_id,
            "type": "message",
            "status": "completed",
            "role": "assistant",
            "content": [part]
        });
        self.emit_responses_ev(
            out,
            "response.output_item.done",
            json!({"output_index": oi, "item": item}),
        );
        self.responses_completed_output.push(item);
    }

    pub(in crate::gateway::inference) fn push_thinking(
        &mut self,
        delta: &str,
        out: &mut Vec<Vec<u8>>,
    ) {
        if delta.is_empty() {
            return;
        }
        self.all_thinking.push_str(delta);
        self.ensure_started(out);
        match self.protocol {
            InferenceProtocol::Anthropic => {
                let idx = match self.active_anth_kind {
                    Some(("thinking", i)) => i,
                    _ => {
                        self.close_anth_block(out);
                        let i = self.next_block_idx;
                        self.next_block_idx += 1;
                        self.active_anth_kind = Some(("thinking", i));
                        let start = json!({
                            "type": "content_block_start",
                            "index": i,
                            "content_block": {"type": "thinking", "thinking": "", "signature": ""}
                        });
                        out.push(format_sse(Some("content_block_start"), &start.to_string()));
                        i
                    }
                };
                let d = json!({
                    "type": "content_block_delta",
                    "index": idx,
                    "delta": {"type": "thinking_delta", "thinking": delta}
                });
                out.push(format_sse(Some("content_block_delta"), &d.to_string()));
            }
            InferenceProtocol::OpenAiChat => {
                let chunk = json!({
                    "id": self.response_id,
                    "object": "chat.completion.chunk",
                    "created": 0,
                    "model": self.model,
                    "choices": [{"index": 0, "delta": {"reasoning_content": delta}, "finish_reason": Value::Null}]
                });
                out.push(format_sse(None, &chunk.to_string()));
            }
            InferenceProtocol::Gemini => {
                let chunk = json!({
                    "candidates": [{"index": 0, "content": {"role": "model", "parts": [{"text": delta, "thought": true}]}}],
                    "modelVersion": self.model,
                    "responseId": self.response_id
                });
                out.push(format_sse(None, &chunk.to_string()));
            }
            _ => {}
        }
    }

    pub(in crate::gateway::inference) fn push_text(&mut self, delta: &str, out: &mut Vec<Vec<u8>>) {
        if delta.is_empty() {
            return;
        }
        if self.need_paragraph_sep {
            self.need_paragraph_sep = false;
            if self.has_emitted_text && !delta.starts_with("\n\n") {
                self.emit_text_chunk("\n\n", &[], out);
            }
        }
        self.has_emitted_text = true;
        for (chunk, cits) in self.citer.feed(delta) {
            self.emit_text_chunk(&chunk, &cits, out);
        }
    }

    pub(super) fn flush_citer(&mut self, out: &mut Vec<Vec<u8>>) {
        if let Some((chunk, cits)) = self.citer.flush() {
            self.emit_text_chunk(&chunk, &cits, out);
        }
    }

    fn emit_text_chunk(&mut self, chunk: &str, cits: &[MatchedCitation], out: &mut Vec<Vec<u8>>) {
        if chunk.is_empty() {
            return;
        }
        self.all_text.push_str(chunk);
        self.ensure_started(out);
        match self.protocol {
            InferenceProtocol::Anthropic => {
                if !cits.is_empty() && !chunk.trim().is_empty() {
                    self.close_anth_block(out);
                    let i = self.next_block_idx;
                    self.next_block_idx += 1;
                    let start = json!({
                        "type": "content_block_start",
                        "index": i,
                        "content_block": {"type": "text", "text": ""}
                    });
                    out.push(format_sse(Some("content_block_start"), &start.to_string()));
                    for c in cits {
                        let cd = json!({
                            "type": "content_block_delta",
                            "index": i,
                            "delta": {
                                "type": "citations_delta",
                                "citation": {
                                    "type": "web_search_result_location",
                                    "url": c.url,
                                    "title": c.title.as_deref(),
                                    "encrypted_index": "",
                                    "cited_text": c.cited_text,
                                }
                            }
                        });
                        out.push(format_sse(Some("content_block_delta"), &cd.to_string()));
                    }
                    let td = json!({
                        "type": "content_block_delta",
                        "index": i,
                        "delta": {"type": "text_delta", "text": chunk}
                    });
                    out.push(format_sse(Some("content_block_delta"), &td.to_string()));
                    let stop = json!({"type": "content_block_stop", "index": i});
                    out.push(format_sse(Some("content_block_stop"), &stop.to_string()));
                    return;
                }
                let idx = match self.active_anth_kind {
                    Some(("text", i)) => i,
                    _ => {
                        self.close_anth_block(out);
                        let i = self.next_block_idx;
                        self.next_block_idx += 1;
                        self.active_anth_kind = Some(("text", i));
                        let start = json!({
                            "type": "content_block_start",
                            "index": i,
                            "content_block": {"type": "text", "text": ""}
                        });
                        out.push(format_sse(Some("content_block_start"), &start.to_string()));
                        i
                    }
                };
                let td = json!({
                    "type": "content_block_delta",
                    "index": idx,
                    "delta": {"type": "text_delta", "text": chunk}
                });
                out.push(format_sse(Some("content_block_delta"), &td.to_string()));
            }
            InferenceProtocol::OpenAiResponses => {
                if self.responses_msg_open.is_none() {
                    let oi = self.next_block_idx;
                    self.next_block_idx += 1;
                    let item_id = format!("msg_{oi}");
                    self.emit_responses_ev(
                        out,
                        "response.output_item.added",
                        json!({
                            "output_index": oi,
                            "item": {"id": item_id, "type": "message", "status": "in_progress", "role": "assistant", "content": []}
                        }),
                    );
                    self.emit_responses_ev(
                        out,
                        "response.content_part.added",
                        json!({
                            "item_id": item_id,
                            "output_index": oi,
                            "content_index": 0,
                            "part": {"type": "output_text", "text": "", "annotations": [], "logprobs": []}
                        }),
                    );
                    self.responses_msg_open = Some((oi, item_id, String::new(), Vec::new()));
                }
                let (oi, iid, added) =
                    if let Some((oi, iid, text, anns)) = self.responses_msg_open.as_mut() {
                        text.push_str(chunk);
                        let mut added = Vec::new();
                        for c in cits {
                            let idx = anns.len();
                            let ann = json!({
                                "type": "url_citation",
                                "url": c.url,
                                "title": c.title.as_deref().unwrap_or(""),
                                "start_index": c.start_index,
                                "end_index": c.end_index,
                            });
                            anns.push(ann.clone());
                            added.push((idx, ann));
                        }
                        (*oi, iid.clone(), added)
                    } else {
                        return;
                    };
                self.emit_responses_ev(
                    out,
                    "response.output_text.delta",
                    json!({
                        "item_id": iid,
                        "output_index": oi,
                        "content_index": 0,
                        "delta": chunk,
                        "logprobs": []
                    }),
                );
                for (idx, ann) in added {
                    self.emit_responses_ev(
                        out,
                        "response.output_text.annotation.added",
                        json!({
                            "item_id": iid,
                            "output_index": oi,
                            "content_index": 0,
                            "annotation_index": idx,
                            "annotation": ann,
                        }),
                    );
                }
            }
            InferenceProtocol::OpenAiChat => {
                let chunk_ev = json!({
                    "id": self.response_id,
                    "object": "chat.completion.chunk",
                    "created": 0,
                    "model": self.model,
                    "choices": [{"index": 0, "delta": {"content": chunk}, "finish_reason": Value::Null}]
                });
                out.push(format_sse(None, &chunk_ev.to_string()));
                for c in cits {
                    self.chat_annotations.push(json!({
                        "type": "url_citation",
                        "url_citation": {
                            "url": c.url,
                            "title": c.title.as_deref().unwrap_or(""),
                            "start_index": c.start_index,
                            "end_index": c.end_index,
                        }
                    }));
                }
            }
            InferenceProtocol::Gemini => {
                let chunk_ev = json!({
                    "candidates": [{"index": 0, "content": {"role": "model", "parts": [{"text": chunk}]}}],
                    "modelVersion": self.model,
                    "responseId": self.response_id
                });
                out.push(format_sse(None, &chunk_ev.to_string()));
            }
            _ => {}
        }
    }

    pub(in crate::gateway::inference) fn push_web_search(
        &mut self,
        id: String,
        query: String,
        hits: Vec<SearchHit>,
        error_code: Option<String>,
        out: &mut Vec<Vec<u8>>,
    ) {
        self.flush_citer(out);
        self.ensure_started(out);
        self.citer.arm(&hits);
        self.need_paragraph_sep = true;
        if !query.is_empty() && !self.gemini_queries.contains(&query) {
            self.gemini_queries.push(query.clone());
        }
        for h in &hits {
            if !h.url.is_empty() && !self.gemini_hits.iter().any(|e| e.url == h.url) {
                self.gemini_hits.push(h.clone());
            }
        }
        self.emitted_searches
            .push((id.clone(), query.clone(), hits.clone(), error_code.clone()));

        match self.protocol {
            InferenceProtocol::Anthropic => {
                self.close_anth_block(out);
                let use_idx = self.next_block_idx;
                self.next_block_idx += 1;
                out.push(format_sse(
                    Some("content_block_start"),
                    &json!({
                        "type": "content_block_start",
                        "index": use_idx,
                        "content_block": {"type": "server_tool_use", "id": id, "name": "web_search", "input": {}}
                    })
                    .to_string(),
                ));
                out.push(format_sse(
                    Some("content_block_delta"),
                    &json!({
                        "type": "content_block_delta",
                        "index": use_idx,
                        "delta": {"type": "input_json_delta", "partial_json": json!({"query": query}).to_string()}
                    })
                    .to_string(),
                ));
                out.push(format_sse(
                    Some("content_block_stop"),
                    &json!({"type": "content_block_stop", "index": use_idx}).to_string(),
                ));
                let res_idx = self.next_block_idx;
                self.next_block_idx += 1;
                let content = encode_anth_ws_content(&hits, error_code.as_deref());
                out.push(format_sse(
                    Some("content_block_start"),
                    &json!({
                        "type": "content_block_start",
                        "index": res_idx,
                        "content_block": {"type": "web_search_tool_result", "tool_use_id": id, "content": content}
                    })
                    .to_string(),
                ));
                out.push(format_sse(
                    Some("content_block_stop"),
                    &json!({"type": "content_block_stop", "index": res_idx}).to_string(),
                ));
            }
            InferenceProtocol::OpenAiResponses => {
                self.close_responses_msg(out);
                let oi = self.next_block_idx;
                self.next_block_idx += 1;
                let ws_id = format!("ws_zp_{oi}");
                self.emit_responses_ev(
                    out,
                    "response.output_item.added",
                    json!({"output_index": oi, "item": {"id": ws_id, "type": "web_search_call", "status": "in_progress"}}),
                );
                self.emit_responses_ev(
                    out,
                    "response.web_search_call.in_progress",
                    json!({"output_index": oi, "item_id": ws_id}),
                );
                self.emit_responses_ev(
                    out,
                    "response.web_search_call.searching",
                    json!({"output_index": oi, "item_id": ws_id}),
                );
                self.emit_responses_ev(
                    out,
                    "response.web_search_call.completed",
                    json!({"output_index": oi, "item_id": ws_id}),
                );
                let sources: Vec<Value> = hits
                    .iter()
                    .filter(|h| !h.url.is_empty())
                    .map(|h| json!({"type": "url", "url": h.url}))
                    .collect();
                let mut action = json!({
                    "type": "search",
                    "query": query,
                    "queries": if query.is_empty() { json!([]) } else { json!([query]) }
                });
                if !sources.is_empty() {
                    action["sources"] = Value::Array(sources);
                }
                let done_item = json!({
                    "id": ws_id,
                    "type": "web_search_call",
                    "status": if error_code.is_some() { "failed" } else { "completed" },
                    "action": action
                });
                self.emit_responses_ev(
                    out,
                    "response.output_item.done",
                    json!({"output_index": oi, "item": done_item}),
                );
                self.responses_completed_output.push(done_item);
            }
            _ => {}
        }
    }

    pub(super) fn push_client_tool_calls(
        &mut self,
        calls: &[RoundToolCall],
        out: &mut Vec<Vec<u8>>,
    ) {
        if calls.is_empty() {
            return;
        }
        self.flush_citer(out);
        self.ensure_started(out);
        self.emitted_client_calls.extend(calls.iter().cloned());
        match self.protocol {
            InferenceProtocol::Anthropic => {
                self.close_anth_block(out);
                for tc in calls {
                    let idx = self.next_block_idx;
                    self.next_block_idx += 1;
                    out.push(format_sse(
                        Some("content_block_start"),
                        &json!({
                            "type": "content_block_start",
                            "index": idx,
                            "content_block": {"type": "tool_use", "id": tc.id, "name": tc.name, "input": {}}
                        })
                        .to_string(),
                    ));
                    let args = if tc.args_raw.trim().is_empty() {
                        "{}"
                    } else {
                        tc.args_raw.as_str()
                    };
                    out.push(format_sse(
                        Some("content_block_delta"),
                        &json!({
                            "type": "content_block_delta",
                            "index": idx,
                            "delta": {"type": "input_json_delta", "partial_json": args}
                        })
                        .to_string(),
                    ));
                    out.push(format_sse(
                        Some("content_block_stop"),
                        &json!({"type": "content_block_stop", "index": idx}).to_string(),
                    ));
                }
            }
            InferenceProtocol::OpenAiResponses => {
                self.close_responses_msg(out);
                for tc in calls {
                    let oi = self.next_block_idx;
                    self.next_block_idx += 1;
                    let item_id = format!("fc_{oi}");
                    let args = if tc.args_raw.trim().is_empty() {
                        "{}"
                    } else {
                        tc.args_raw.as_str()
                    };
                    let item = json!({
                        "id": item_id,
                        "type": "function_call",
                        "status": "completed",
                        "call_id": tc.id,
                        "name": tc.name,
                        "arguments": args
                    });
                    self.emit_responses_ev(
                        out,
                        "response.output_item.added",
                        json!({"output_index": oi, "item": {"id": item_id, "type": "function_call", "status": "in_progress", "call_id": tc.id, "name": tc.name, "arguments": ""}}),
                    );
                    self.emit_responses_ev(
                        out,
                        "response.function_call_arguments.delta",
                        json!({"item_id": item_id, "output_index": oi, "delta": args}),
                    );
                    self.emit_responses_ev(
                        out,
                        "response.function_call_arguments.done",
                        json!({"item_id": item_id, "output_index": oi, "arguments": args}),
                    );
                    self.emit_responses_ev(
                        out,
                        "response.output_item.done",
                        json!({"output_index": oi, "item": item}),
                    );
                    self.responses_completed_output.push(item);
                }
            }
            InferenceProtocol::OpenAiChat => {
                for (idx, tc) in calls.iter().enumerate() {
                    let args = if tc.args_raw.trim().is_empty() {
                        "{}"
                    } else {
                        tc.args_raw.as_str()
                    };
                    let chunk = json!({
                        "id": self.response_id,
                        "object": "chat.completion.chunk",
                        "created": 0,
                        "model": self.model,
                        "choices": [{"index": 0, "delta": {"tool_calls": [{"index": idx, "id": tc.id, "type": "function", "function": {"name": tc.name, "arguments": args}}]}, "finish_reason": Value::Null}]
                    });
                    out.push(format_sse(None, &chunk.to_string()));
                }
            }
            InferenceProtocol::Gemini => {
                for tc in calls {
                    let args_val: Value = serde_json::from_str(&tc.args_raw)
                        .ok()
                        .filter(Value::is_object)
                        .unwrap_or_else(|| json!({}));
                    let mut fc = json!({"name": tc.name, "args": args_val});
                    if !tc.id.is_empty() {
                        fc["id"] = json!(tc.id);
                    }
                    let mut part = json!({"functionCall": fc});
                    if let Some(sig) = tc.thought_signature.as_deref().filter(|s| !s.is_empty()) {
                        part["thoughtSignature"] = json!(sig);
                    }
                    let chunk = json!({
                        "candidates": [{"index": 0, "content": {"role": "model", "parts": [part]}}],
                        "modelVersion": self.model,
                        "responseId": self.response_id
                    });
                    out.push(format_sse(None, &chunk.to_string()));
                }
            }
            _ => {}
        }
    }
}
