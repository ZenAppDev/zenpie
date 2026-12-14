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

use super::contains_subslice;

static SYNTH_SEQ: AtomicU64 = AtomicU64::new(1);

/// Zero-allocation fast pre-scan on raw inbound bytes driven by `ProtocolCapabilities::web_search_markers`
/// (with a minimal protocol-agnostic fallback when no markers are declared).
pub(super) fn body_mentions_web_search(raw: &[u8], markers: &[String]) -> bool {
    if !markers.is_empty() {
        return markers
            .iter()
            .any(|m| !m.is_empty() && contains_subslice(raw, m.as_bytes()));
    }
    contains_subslice(raw, b"web_search")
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

/// Invoke the reflected `web_search` tool (preferring an active `Slot::Tools` plugin exporting
/// `web_search`, falling back to `Slot::Mcp::call-tool("web_search", ...)`).
/// Returns the raw tool result JSON for `Slot::Protocol::ws-emit-searches` to parse and format
/// without hardcoding Markdown/text scraping in the gateway.
pub(in crate::gateway::inference) async fn run_mcp_web_search(
    shared: &Shared,
    agent: Option<&str>,
    query: &str,
    count: Option<u64>,
    allowed_domains: &[String],
    blocked_domains: &[String],
) -> Result<Value, String> {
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
    let val = if let Some((plugin_id, tool_name)) =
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
        crate::gateway::tools_reflect::invoke_tools_plugin(shared, &plugin_id, "call-tool", payload)
            .await
            .map_err(|e| e.message)?
    } else {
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
        serde_json::from_slice::<Value>(&raw).unwrap_or(Value::Null)
    };
    if val.get("isError").and_then(Value::as_bool) == Some(true) {
        let msg = val
            .pointer("/content/0/text")
            .and_then(Value::as_str)
            .unwrap_or("web_search tool returned error");
        return Err(msg.to_string());
    }
    Ok(val)
}
