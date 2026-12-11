//! 混合 WebSearch 策略裁决、原生供应商 quirk 适配、历史合成 ID 清洗与 `Slot::Mcp` 有界模拟引擎。

mod emitter;
mod emitter_finish;
mod execute;
mod round;

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::{Value, json};
use zenpie_api::ModelWebSearchCapability;
use zenpie_core::config::WebSearchMode;

pub(super) use self::emitter::{EmulateDispatchError, EmulateParams};
#[cfg(test)]
pub(super) use self::emitter::{EmulatedClientEmitter, SearchHit};
pub(super) use self::execute::execute_emulated_web_search;
#[cfg(test)]
pub(super) use self::round::{parse_mcp_search_hits, run_mcp_web_search};
use super::InferenceProtocol;
use crate::gateway::protocol::{normalize_protocol, same_protocol};

const MAX_EMULATED_ROUNDS: usize = 6;
const MAX_HIT_SNIPPET_BYTES: usize = 1500;
const MAX_CITED_TEXT_CHARS: usize = 150;
const SYNTHETIC_ID_PREFIX: &str = "srvtoolu_zp_";

static SYNTH_SEQ: AtomicU64 = AtomicU64::new(1);

fn contains_subslice(haystack: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() || haystack.len() < needle.len() {
        return false;
    }
    haystack.windows(needle.len()).any(|w| w == needle)
}

/// Zero-allocation fast pre-scan on raw inbound bytes to avoid JSON inspection when absent.
pub(super) fn body_mentions_web_search(raw: &[u8]) -> bool {
    contains_subslice(raw, b"web_search")
        || contains_subslice(raw, b"googleSearch")
        || contains_subslice(raw, b"google_search")
}

/// Zero-allocation fast pre-scan for ZenPie synthetic server-tool IDs in conversation history.
pub(super) fn body_mentions_synthetic_search(raw: &[u8]) -> bool {
    contains_subslice(raw, b"srvtoolu_zp_") || contains_subslice(raw, b"ws_zp_")
}

fn is_synthetic_id(id: &str) -> bool {
    id.starts_with(SYNTHETIC_ID_PREFIX) || id.starts_with("ws_zp_")
}

fn mint_synthetic_search_id() -> String {
    let seq = SYNTH_SEQ.fetch_add(1, Ordering::Relaxed);
    let now = u128::from(zenpie_x::now_unix_secs()) * 1_000_000_000;
    let hi = (now as u64) ^ seq.wrapping_mul(0x9E37_79B9_7F4A_7C15);
    let lo = ((now >> 64) as u32) ^ (seq as u32);
    format!("{SYNTHETIC_ID_PREFIX}{hi:016x}{lo:08x}")
}

fn is_image_generation_model(model_id: &str) -> bool {
    let lower = model_id.trim().to_ascii_lowercase();
    let bare = lower.rsplit_once('/').map_or(lower.as_str(), |(_, b)| b);
    bare.contains("-image")
        || bare.contains("imagen")
        || bare.contains("dall-e")
        || bare.contains("gpt-image")
        || bare.contains("-tts")
}

fn is_deepseek_flash_model(model_id: &str) -> bool {
    let lower = model_id.trim().to_ascii_lowercase();
    let bare = lower.rsplit_once('/').map_or(lower.as_str(), |(_, b)| b);
    bare == "deepseek-flash"
        || bare.starts_with("deepseek-flash-")
        || bare.starts_with("deepseek-v4.1-flash")
        || bare.starts_with("deepseek-v4-flash")
}

fn parse_str_list(v: Option<&Value>) -> Vec<String> {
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

fn is_anthropic_ws_type(ty: &str) -> bool {
    matches!(
        ty,
        "web_search_20250305"
            | "web_search_20260209"
            | "web_search_20260318"
            | "deepseek_web_search"
    ) || ty.starts_with("web_search_")
}

fn is_responses_ws_type(ty: &str) -> bool {
    matches!(
        ty,
        "web_search"
            | "web_search_2025_08_26"
            | "web_search_preview"
            | "web_search_preview_2025_03_11"
    ) || ty.starts_with("web_search_")
}

/// Strip ZenPie's synthetic `srvtoolu_zp_*` / `ws_zp_*` cards (and client-rewritten `tool_use` /
/// `tool_result` pairs + empty-`encrypted_index` citations) before forwarding to native upstreams.
pub(super) fn sanitize_synthetic_search_history(
    protocol: InferenceProtocol,
    req: &mut Value,
) -> bool {
    let Some(obj) = req.as_object_mut() else {
        return false;
    };
    let mut changed = false;
    match protocol {
        InferenceProtocol::Anthropic => {
            let Some(messages) = obj.get_mut("messages").and_then(Value::as_array_mut) else {
                return false;
            };
            let mut ids = BTreeSet::new();
            for msg in messages.iter() {
                if let Some(blocks) = msg.get("content").and_then(Value::as_array) {
                    for b in blocks {
                        let ty = b.get("type").and_then(Value::as_str).unwrap_or("");
                        if matches!(ty, "server_tool_use" | "tool_use")
                            && let Some(id) = b.get("id").and_then(Value::as_str)
                            && is_synthetic_id(id)
                        {
                            ids.insert(id.to_string());
                        }
                        if matches!(
                            ty,
                            "web_search_tool_result" | "web_fetch_tool_result" | "tool_result"
                        ) && let Some(tid) = b.get("tool_use_id").and_then(Value::as_str)
                            && is_synthetic_id(tid)
                        {
                            ids.insert(tid.to_string());
                        }
                    }
                }
            }
            messages.retain_mut(|msg| {
                let Some(blocks) = msg.get_mut("content").and_then(Value::as_array_mut) else {
                    return true;
                };
                for b in blocks.iter_mut() {
                    let Some(bobj) = b.as_object_mut() else {
                        continue;
                    };
                    if bobj.get("type").and_then(Value::as_str) == Some("text")
                        && let Some(cits) = bobj.get_mut("citations").and_then(Value::as_array_mut)
                    {
                        let before = cits.len();
                        cits.retain(|c| {
                            !(c.get("type").and_then(Value::as_str)
                                == Some("web_search_result_location")
                                && c.get("encrypted_index")
                                    .and_then(Value::as_str)
                                    .is_some_and(str::is_empty))
                        });
                        if cits.len() != before {
                            changed = true;
                        }
                        if cits.is_empty() {
                            bobj.remove("citations");
                        }
                    }
                }
                if ids.is_empty() {
                    return true;
                }
                let orig = blocks.len();
                blocks.retain(|b| {
                    let ty = b.get("type").and_then(Value::as_str).unwrap_or("");
                    match ty {
                        "server_tool_use" | "tool_use" => !b
                            .get("id")
                            .and_then(Value::as_str)
                            .is_some_and(|id| ids.contains(id)),
                        "web_search_tool_result" | "web_fetch_tool_result" | "tool_result" => !b
                            .get("tool_use_id")
                            .and_then(Value::as_str)
                            .is_some_and(|id| ids.contains(id)),
                        _ => true,
                    }
                });
                if blocks.len() != orig {
                    changed = true;
                }
                !(orig > 0 && blocks.is_empty())
            });
        }
        InferenceProtocol::OpenAiResponses => {
            if let Some(items) = obj.get_mut("input").and_then(Value::as_array_mut) {
                let orig = items.len();
                items.retain(|item| {
                    let ty = item.get("type").and_then(Value::as_str).unwrap_or("");
                    match ty {
                        "web_search_call" => !item
                            .get("id")
                            .and_then(Value::as_str)
                            .is_some_and(is_synthetic_id),
                        "function_call" | "function_call_output" => !item
                            .get("call_id")
                            .and_then(Value::as_str)
                            .is_some_and(is_synthetic_id),
                        _ => true,
                    }
                });
                if items.len() != orig {
                    changed = true;
                }
            }
        }
        _ => {}
    }
    changed
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct InboundWebSearchInfo {
    pub(super) max_uses: Option<u64>,
    pub(super) allowed_domains: Vec<String>,
    pub(super) blocked_domains: Vec<String>,
    pub(super) has_function_tools: bool,
}

/// Inspect parsed inbound JSON body for native WebSearch declarations across all 4 protocols.
pub(super) fn extract_inbound_web_search(
    protocol: InferenceProtocol,
    req: &Value,
) -> Option<InboundWebSearchInfo> {
    let obj = req.as_object()?;
    match protocol {
        InferenceProtocol::Anthropic => {
            let tools = obj.get("tools").and_then(Value::as_array)?;
            let mut found: Option<InboundWebSearchInfo> = None;
            let mut has_fn = false;
            for t in tools {
                let ty = t.get("type").and_then(Value::as_str).unwrap_or("");
                if is_anthropic_ws_type(ty) {
                    found = Some(InboundWebSearchInfo {
                        max_uses: t.get("max_uses").and_then(Value::as_u64),
                        allowed_domains: parse_str_list(t.get("allowed_domains")),
                        blocked_domains: parse_str_list(t.get("blocked_domains")),
                        has_function_tools: false,
                    });
                } else if t.get("input_schema").is_some() || ty.is_empty() || ty == "custom" {
                    has_fn = true;
                }
            }
            let tc_none = req.pointer("/tool_choice/type").and_then(Value::as_str) == Some("none");
            found.map(|mut info| {
                info.has_function_tools = has_fn && !tc_none;
                info
            })
        }
        InferenceProtocol::OpenAiResponses => {
            let tools = obj.get("tools").and_then(Value::as_array)?;
            let mut found: Option<InboundWebSearchInfo> = None;
            let mut has_fn = false;
            for t in tools {
                let ty = t.get("type").and_then(Value::as_str).unwrap_or("function");
                if is_responses_ws_type(ty) {
                    found = Some(InboundWebSearchInfo {
                        max_uses: None,
                        allowed_domains: parse_str_list(t.pointer("/filters/allowed_domains")),
                        blocked_domains: Vec::new(),
                        has_function_tools: false,
                    });
                } else if matches!(ty, "function" | "custom" | "namespace") {
                    has_fn = true;
                }
            }
            let tc_none = obj.get("tool_choice").and_then(Value::as_str) == Some("none");
            found.map(|mut info| {
                info.has_function_tools = has_fn && !tc_none;
                info
            })
        }
        InferenceProtocol::OpenAiChat => {
            let mut found = false;
            if obj.get("web_search_options").is_some_and(Value::is_object) {
                found = true;
            }
            if !found
                && let Some(plugins) = obj.get("plugins").and_then(Value::as_array)
                && plugins
                    .iter()
                    .any(|p| p.get("id").and_then(Value::as_str) == Some("web"))
            {
                found = true;
            }
            let mut has_fn = false;
            if let Some(tools) = obj.get("tools").and_then(Value::as_array) {
                for t in tools {
                    let ty = t.get("type").and_then(Value::as_str).unwrap_or("function");
                    if (ty == "web_search" || ty.starts_with("web_search_"))
                        && t.get("function").is_none()
                    {
                        found = true;
                    } else {
                        has_fn = true;
                    }
                }
            }
            if !found {
                return None;
            }
            let tc_none = obj.get("tool_choice").and_then(Value::as_str) == Some("none");
            Some(InboundWebSearchInfo {
                max_uses: None,
                allowed_domains: Vec::new(),
                blocked_domains: Vec::new(),
                has_function_tools: has_fn && !tc_none,
            })
        }
        InferenceProtocol::Gemini => {
            let tools = obj.get("tools").and_then(Value::as_array)?;
            let mut found = false;
            let mut has_fn = false;
            for group in tools {
                if let Some(g) = group.as_object() {
                    if g.contains_key("googleSearch") || g.contains_key("google_search") {
                        found = true;
                    }
                    if g.get("functionDeclarations")
                        .or_else(|| g.get("function_declarations"))
                        .and_then(Value::as_array)
                        .is_some_and(|a| !a.is_empty())
                    {
                        has_fn = true;
                    }
                }
            }
            if !found {
                return None;
            }
            let tc_none = req
                .pointer("/toolConfig/functionCallingConfig/mode")
                .or_else(|| req.pointer("/tool_config/function_calling_config/mode"))
                .and_then(Value::as_str)
                .is_some_and(|m| m.eq_ignore_ascii_case("none"));
            Some(InboundWebSearchInfo {
                max_uses: None,
                allowed_domains: Vec::new(),
                blocked_domains: Vec::new(),
                has_function_tools: has_fn && !tc_none,
            })
        }
        _ => None,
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

/// Resolve whether this candidate should execute WebSearch natively, emulate via `Slot::Mcp`,
/// or strip the unsupported search tool cleanly.
pub(super) fn resolve_web_search_action(
    policy: WebSearchMode,
    target_protocol: &str,
    model_id: &str,
    model_ws: Option<&ModelWebSearchCapability>,
    inbound: &InboundWebSearchInfo,
    can_emulate: bool,
) -> ResolvedWebSearchAction {
    let target_norm = normalize_protocol(target_protocol);
    let native_supported = model_ws.is_some_and(|cap| {
        let proto_ok = cap.protocols.iter().any(|p| same_protocol(p, &target_norm));
        if !proto_ok {
            return false;
        }
        if target_norm == "gemini"
            && (inbound.has_function_tools || is_image_generation_model(model_id))
        {
            return false;
        }
        if inbound.has_function_tools && !cap.with_function_tools {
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

/// Apply provider-specific native search quirks on same-protocol requests.
pub(super) fn apply_same_protocol_native_quirks(
    target_protocol: &str,
    model_id: &str,
    quirks: &[String],
    req: &mut Value,
) {
    let Some(obj) = req.as_object_mut() else {
        return;
    };
    let norm = normalize_protocol(target_protocol);
    let has_quirk = |tag: &str| quirks.iter().any(|q| q.eq_ignore_ascii_case(tag));
    match norm.as_str() {
        "openai_responses" => {
            let ark = has_quirk("ark_minimal_tool");
            let omit_sources = ark || has_quirk("omit_include_sources");
            if omit_sources && let Some(inc) = obj.get_mut("include").and_then(Value::as_array_mut)
            {
                inc.retain(|v| v.as_str() != Some("web_search_call.action.sources"));
                if inc.is_empty() {
                    obj.remove("include");
                }
            }
            if ark && let Some(tools) = obj.get_mut("tools").and_then(Value::as_array_mut) {
                for t in tools.iter_mut() {
                    let Some(tobj) = t.as_object_mut() else {
                        continue;
                    };
                    let ty = tobj.get("type").and_then(Value::as_str).unwrap_or("");
                    if is_responses_ws_type(ty) {
                        tobj.insert("type".into(), json!("web_search"));
                        tobj.remove("filters");
                        tobj.remove("search_context_size");
                        tobj.remove("external_web_access");
                        if let Some(loc) =
                            tobj.get_mut("user_location").and_then(Value::as_object_mut)
                        {
                            loc.remove("timezone");
                        }
                    }
                }
            }
        }
        "openai_chat" => {
            if has_quirk("openrouter_web_plugin") {
                obj.remove("web_search_options");
                let plugins = obj
                    .entry("plugins".to_string())
                    .or_insert_with(|| json!([]));
                if let Some(arr) = plugins.as_array_mut()
                    && !arr
                        .iter()
                        .any(|p| p.get("id").and_then(Value::as_str) == Some("web"))
                {
                    arr.push(json!({"id": "web"}));
                }
            }
        }
        "anthropic"
            if has_quirk("deepseek_native_web_tools") && is_deepseek_flash_model(model_id) =>
        {
            let tc_auto = obj
                .get("tool_choice")
                .and_then(|tc| tc.get("type"))
                .and_then(Value::as_str)
                .is_none_or(|t| t == "auto");
            let has_domains = obj
                .get("tools")
                .and_then(Value::as_array)
                .is_some_and(|arr| {
                    arr.iter().any(|t| {
                        t.get("type")
                            .and_then(Value::as_str)
                            .is_some_and(is_anthropic_ws_type)
                            && (t
                                .get("allowed_domains")
                                .and_then(Value::as_array)
                                .is_some_and(|a| !a.is_empty())
                                || t.get("blocked_domains")
                                    .and_then(Value::as_array)
                                    .is_some_and(|a| !a.is_empty()))
                    })
                });
            if tc_auto
                && !has_domains
                && let Some(tools) = obj.get_mut("tools").and_then(Value::as_array_mut)
            {
                let had_ws = tools.iter().any(|t| {
                    t.get("type")
                        .and_then(Value::as_str)
                        .is_some_and(is_anthropic_ws_type)
                });
                if had_ws {
                    tools.retain(|t| {
                        !t.get("type")
                            .and_then(Value::as_str)
                            .is_some_and(is_anthropic_ws_type)
                    });
                    tools.push(json!({"type": "deepseek_web_search", "name": "web_search"}));
                    tools.push(json!({"type": "deepseek_read_url", "name": "read_url"}));
                    if let Some(oc) = obj.get_mut("output_config").and_then(Value::as_object_mut) {
                        oc.remove("effort");
                        if oc.is_empty() {
                            obj.remove("output_config");
                        }
                    }
                }
            }
        }
        _ => {}
    }
}

/// Remove native web-search declarations in place when `Strip` is chosen on same-protocol requests.
pub(super) fn strip_native_web_search_in_place(protocol: InferenceProtocol, req: &mut Value) {
    let Some(obj) = req.as_object_mut() else {
        return;
    };
    match protocol {
        InferenceProtocol::Anthropic => {
            if let Some(tools) = obj.get_mut("tools").and_then(Value::as_array_mut) {
                tools.retain(|t| {
                    !t.get("type")
                        .and_then(Value::as_str)
                        .is_some_and(is_anthropic_ws_type)
                });
                if tools.is_empty() {
                    obj.remove("tools");
                    obj.remove("tool_choice");
                }
            }
        }
        InferenceProtocol::OpenAiResponses => {
            if let Some(tools) = obj.get_mut("tools").and_then(Value::as_array_mut) {
                tools.retain(|t| {
                    !t.get("type")
                        .and_then(Value::as_str)
                        .is_some_and(is_responses_ws_type)
                });
                if tools.is_empty() {
                    obj.remove("tools");
                }
            }
            if let Some(inc) = obj.get_mut("include").and_then(Value::as_array_mut) {
                inc.retain(|v| v.as_str() != Some("web_search_call.action.sources"));
                if inc.is_empty() {
                    obj.remove("include");
                }
            }
        }
        InferenceProtocol::OpenAiChat => {
            obj.remove("web_search_options");
            if let Some(plugins) = obj.get_mut("plugins").and_then(Value::as_array_mut) {
                plugins.retain(|p| p.get("id").and_then(Value::as_str) != Some("web"));
                if plugins.is_empty() {
                    obj.remove("plugins");
                }
            }
            if let Some(tools) = obj.get_mut("tools").and_then(Value::as_array_mut) {
                tools.retain(|t| {
                    let ty = t.get("type").and_then(Value::as_str).unwrap_or("function");
                    !((ty == "web_search" || ty.starts_with("web_search_"))
                        && t.get("function").is_none())
                });
                if tools.is_empty() {
                    obj.remove("tools");
                }
            }
        }
        InferenceProtocol::Gemini => {
            if let Some(tools) = obj.get_mut("tools").and_then(Value::as_array_mut) {
                for g in tools.iter_mut() {
                    if let Some(gobj) = g.as_object_mut() {
                        gobj.remove("googleSearch");
                        gobj.remove("google_search");
                    }
                }
                tools.retain(|g| g.as_object().is_some_and(|m| !m.is_empty()));
                if tools.is_empty() {
                    obj.remove("tools");
                }
            }
        }
        _ => {}
    }
}

fn standin_schema_and_desc(inb: &InboundWebSearchInfo) -> (String, Value) {
    let mut desc = String::from(
        "Search the web. Returns what the pages found say, with their URLs. Cite the URLs you use.",
    );
    if !inb.allowed_domains.is_empty() {
        desc.push_str(" Allowed domains: ");
        desc.push_str(&inb.allowed_domains.join(", "));
        desc.push('.');
    } else if !inb.blocked_domains.is_empty() {
        desc.push_str(" Excluded domains: ");
        desc.push_str(&inb.blocked_domains.join(", "));
        desc.push('.');
    }
    let schema = json!({
        "type": "object",
        "properties": {
            "query": {"type": "string", "description": "Search query to look up on the web."},
            "count": {"type": "integer", "description": "Number of search results to return (1-20)."},
            "allowed_domains": {"type": "array", "items": {"type": "string"}},
            "blocked_domains": {"type": "array", "items": {"type": "string"}}
        },
        "required": ["query"]
    });
    (desc, schema)
}

fn pick_standin_name(existing: &BTreeSet<String>) -> String {
    if !existing.contains("web_search") {
        return "web_search".into();
    }
    if !existing.contains("zenpie_web_search") {
        return "zenpie_web_search".into();
    }
    for n in 2..=64 {
        let cand = format!("zenpie_web_search_{n}");
        if !existing.contains(&cand) {
            return cand;
        }
    }
    "zenpie_web_search".into()
}

/// Strip native web-search tools and inject a collision-safe stand-in function tool in `target_protocol`.
pub(super) fn inject_target_standin_tool(
    target_protocol: &str,
    req: &mut Value,
    inb: &InboundWebSearchInfo,
) -> String {
    let norm = normalize_protocol(target_protocol);
    match norm.as_str() {
        "anthropic" => strip_native_web_search_in_place(InferenceProtocol::Anthropic, req),
        "openai_responses" => {
            strip_native_web_search_in_place(InferenceProtocol::OpenAiResponses, req)
        }
        "openai_chat" => strip_native_web_search_in_place(InferenceProtocol::OpenAiChat, req),
        "gemini" => strip_native_web_search_in_place(InferenceProtocol::Gemini, req),
        _ => {}
    }
    let Some(obj) = req.as_object_mut() else {
        return "web_search".into();
    };
    let mut existing = BTreeSet::new();
    if let Some(tools) = obj.get("tools").and_then(Value::as_array) {
        for t in tools {
            if let Some(n) = t
                .get("name")
                .or_else(|| t.pointer("/function/name"))
                .and_then(Value::as_str)
            {
                existing.insert(n.to_string());
            }
            if let Some(decls) = t
                .get("functionDeclarations")
                .or_else(|| t.get("function_declarations"))
                .and_then(Value::as_array)
            {
                for d in decls {
                    if let Some(n) = d.get("name").and_then(Value::as_str) {
                        existing.insert(n.to_string());
                    }
                }
            }
        }
    }
    let standin = pick_standin_name(&existing);
    let (desc, schema) = standin_schema_and_desc(inb);
    match norm.as_str() {
        "anthropic" => {
            let tools = obj.entry("tools".to_string()).or_insert_with(|| json!([]));
            if let Some(arr) = tools.as_array_mut() {
                arr.push(json!({
                    "name": standin,
                    "description": desc,
                    "input_schema": schema,
                }));
            }
        }
        "openai_responses" => {
            let tools = obj.entry("tools".to_string()).or_insert_with(|| json!([]));
            if let Some(arr) = tools.as_array_mut() {
                arr.push(json!({
                    "type": "function",
                    "name": standin,
                    "description": desc,
                    "parameters": schema,
                    "strict": false,
                }));
            }
        }
        "openai_chat" => {
            let tools = obj.entry("tools".to_string()).or_insert_with(|| json!([]));
            if let Some(arr) = tools.as_array_mut() {
                arr.push(json!({
                    "type": "function",
                    "function": {
                        "name": standin,
                        "description": desc,
                        "parameters": schema,
                    }
                }));
            }
        }
        "gemini" => {
            let decl = json!({
                "name": standin,
                "description": desc,
                "parameters": schema,
            });
            let tools = obj.entry("tools".to_string()).or_insert_with(|| json!([]));
            if let Some(arr) = tools.as_array_mut() {
                if let Some(first_decls) = arr.iter_mut().find_map(|g| {
                    g.get_mut("functionDeclarations")
                        .and_then(Value::as_array_mut)
                }) {
                    first_decls.push(decl);
                } else {
                    arr.push(json!({"functionDeclarations": [decl]}));
                }
            }
        }
        _ => {}
    }
    standin
}

fn remove_standin_tool_from_target(target_protocol: &str, req: &mut Value, standin: &str) {
    let Some(obj) = req.as_object_mut() else {
        return;
    };
    let norm = normalize_protocol(target_protocol);
    match norm.as_str() {
        "anthropic" | "openai_responses" => {
            if let Some(arr) = obj.get_mut("tools").and_then(Value::as_array_mut) {
                arr.retain(|t| t.get("name").and_then(Value::as_str) != Some(standin));
                if arr.is_empty() {
                    obj.remove("tools");
                    obj.remove("tool_choice");
                }
            }
        }
        "openai_chat" => {
            if let Some(arr) = obj.get_mut("tools").and_then(Value::as_array_mut) {
                arr.retain(|t| {
                    t.pointer("/function/name").and_then(Value::as_str) != Some(standin)
                });
                if arr.is_empty() {
                    obj.remove("tools");
                    obj.remove("tool_choice");
                }
            }
        }
        "gemini" => {
            if let Some(arr) = obj.get_mut("tools").and_then(Value::as_array_mut) {
                for g in arr.iter_mut() {
                    if let Some(decls) = g
                        .get_mut("functionDeclarations")
                        .and_then(Value::as_array_mut)
                    {
                        decls.retain(|d| d.get("name").and_then(Value::as_str) != Some(standin));
                    }
                }
                arr.retain(|g| {
                    g.get("functionDeclarations")
                        .and_then(Value::as_array)
                        .is_none_or(|d| !d.is_empty())
                });
                if arr.is_empty() {
                    obj.remove("tools");
                    obj.remove("toolConfig");
                }
            }
        }
        _ => {}
    }
}
