//! 混合 WebSearch 策略裁决、协议无关 MCP/Tools 搜索执行与 `Slot::Protocol` 有界模拟编排。
//!
//! 协议特定的入站声明探测、替身工具注入、供应商 quirk 改写、历史合成 ID 清洗、轮次解析与 SSE/JSON
//! 客户端帧合成全部归属独占 `Slot::Protocol` 插件（`core/protocol-bridge`），宿主零硬编码协议或模型 quirk。

mod execute;

use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::{Map, Value, json};
use zenpie_api::ModelWebSearchCapability;
use zenpie_core::config::WebSearchMode;
use zenpie_host::Slot;
use zenpie_host::bus::CallContext;

pub(super) use self::execute::{EmulateDispatchError, EmulateParams, execute_emulated_web_search};
use super::CONTROL_BUDGET;
use crate::gateway::Shared;
use crate::gateway::protocol::{normalize_protocol, same_protocol};

pub(super) const MAX_EMULATED_ROUNDS: usize = 6;
const SYNTHETIC_ID_PREFIX: &str = "srvtoolu_zp_";

static SYNTH_SEQ: AtomicU64 = AtomicU64::new(1);

fn contains_subslice(haystack: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() || haystack.len() < needle.len() {
        return false;
    }
    haystack.windows(needle.len()).any(|w| w == needle)
}

/// Zero-allocation fast pre-scan on raw inbound bytes to avoid plugin control calls when absent.
pub(super) fn body_mentions_web_search(raw: &[u8]) -> bool {
    contains_subslice(raw, b"web_search")
        || contains_subslice(raw, b"googleSearch")
        || contains_subslice(raw, b"google_search")
        || contains_subslice(raw, b"\"web\"")
}

/// Zero-allocation fast pre-scan for ZenPie synthetic server-tool IDs in conversation history.
pub(super) fn body_mentions_synthetic_search(raw: &[u8]) -> bool {
    contains_subslice(raw, b"srvtoolu_zp_") || contains_subslice(raw, b"ws_zp_")
}

pub(super) fn mint_synthetic_search_id() -> String {
    let seq = SYNTH_SEQ.fetch_add(1, Ordering::Relaxed);
    let now = u128::from(zenpie_x::now_unix_secs()) * 1_000_000_000;
    let hi = (now as u64) ^ seq.wrapping_mul(0x9E37_79B9_7F4A_7C15);
    let lo = ((now >> 64) as u32) ^ (seq as u32);
    format!("{SYNTHETIC_ID_PREFIX}{hi:016x}{lo:08x}")
}

pub(super) fn parse_str_list(v: Option<&Value>) -> Vec<String> {
    let Some(arr) = v.and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in arr {
        if let Some(s) = item.as_str().map(str::trim).filter(|s| !s.is_empty())
            && !out.iter().any(|existing: &String| existing == s)
        {
            out.push(s.to_string());
        }
    }
    out
}

/// Protocol-agnostic summary of inbound native WebSearch declarations (populated by `Slot::Protocol`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct InboundWebSearchInfo {
    pub(super) max_uses: Option<u64>,
    pub(super) allowed_domains: Vec<String>,
    pub(super) blocked_domains: Vec<String>,
    pub(super) has_function_tools: bool,
}

impl InboundWebSearchInfo {
    pub(super) fn from_json(v: &Value) -> Option<Self> {
        let obj = v.as_object()?;
        Some(Self {
            max_uses: obj.get("max_uses").and_then(Value::as_u64),
            allowed_domains: parse_str_list(obj.get("allowed_domains")),
            blocked_domains: parse_str_list(obj.get("blocked_domains")),
            has_function_tools: obj
                .get("has_function_tools")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        })
    }

    pub(super) fn to_json(&self) -> Value {
        json!({
            "max_uses": self.max_uses,
            "allowed_domains": self.allowed_domains,
            "blocked_domains": self.blocked_domains,
            "has_function_tools": self.has_function_tools,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum ResolvedWebSearchAction {
    Native(Vec<String>),
    Emulate,
    Strip,
}

impl ResolvedWebSearchAction {
    pub(super) fn trace_label(&self) -> &'static str {
        match self {
            Self::Native(_) => "native",
            Self::Emulate => "emulated",
            Self::Strip => "stripped",
        }
    }
}

/// Resolve whether this candidate should execute WebSearch natively, emulate via reflected
/// `web_search` tool (`Slot::Tools` / `Slot::Mcp`), or strip the unsupported search tool cleanly.
pub(super) fn resolve_web_search_action(
    policy: WebSearchMode,
    target_protocol: &str,
    target_supports_ws_with_function_tools: bool,
    is_media_only: bool,
    model_ws: Option<&ModelWebSearchCapability>,
    inbound: &InboundWebSearchInfo,
    can_emulate: bool,
) -> ResolvedWebSearchAction {
    let target_norm = normalize_protocol(target_protocol);
    let native_supported = !is_media_only
        && model_ws.is_some_and(|cap| {
            let proto_ok = cap.protocols.iter().any(|p| same_protocol(p, &target_norm));
            if !proto_ok {
                return false;
            }
            if inbound.has_function_tools
                && (!target_supports_ws_with_function_tools || !cap.with_function_tools)
            {
                return false;
            }
            true
        });
    let quirks = model_ws.map(|c| c.quirks.clone()).unwrap_or_default();

    match policy {
        WebSearchMode::Off => ResolvedWebSearchAction::Strip,
        WebSearchMode::NativeOnly => {
            if native_supported {
                ResolvedWebSearchAction::Native(quirks)
            } else {
                ResolvedWebSearchAction::Strip
            }
        }
        WebSearchMode::Emulate => {
            if can_emulate {
                ResolvedWebSearchAction::Emulate
            } else if native_supported {
                ResolvedWebSearchAction::Native(quirks)
            } else {
                ResolvedWebSearchAction::Strip
            }
        }
        WebSearchMode::Auto => {
            if native_supported {
                ResolvedWebSearchAction::Native(quirks)
            } else if can_emulate {
                ResolvedWebSearchAction::Emulate
            } else {
                ResolvedWebSearchAction::Strip
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct SearchHit {
    pub(super) title: String,
    pub(super) url: String,
    pub(super) snippet: String,
    pub(super) page_age: Option<String>,
}

impl SearchHit {
    pub(super) fn to_json(&self) -> Value {
        let mut obj = Map::new();
        obj.insert("title".into(), json!(self.title));
        obj.insert("url".into(), json!(self.url));
        obj.insert("snippet".into(), json!(self.snippet));
        if let Some(pa) = &self.page_age {
            obj.insert("page_age".into(), json!(pa));
        }
        Value::Object(obj)
    }
}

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
