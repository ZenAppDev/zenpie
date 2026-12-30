mod execute;

use std::sync::atomic::{AtomicU64, Ordering};

use zenpie_api::ModelWebSearchCapability;
use zenpie_core::config::WebSearchMode;
use zenpie_host::Slot;
use zenpie_x::json::{Map, Value, json};

pub(super) use self::execute::{EmulateDispatchError, EmulateParams, execute_emulated_web_search};
use super::CONTROL_BUDGET;
use crate::gateway::Shared;
use crate::gateway::protocol::{normalize_protocol, same_protocol};

pub(super) const MAX_EMULATED_ROUNDS: usize = 6;
const SYNTHETIC_ID_PREFIX: &str = "srvtoolu_zp_";

use super::contains_subslice;

static SYNTH_SEQ: AtomicU64 = AtomicU64::new(1);

pub(super) fn body_mentions_web_search(raw: &[u8], markers: &[String]) -> bool {
    if !markers.is_empty() {
        return markers
            .iter()
            .any(|m| !m.is_empty() && contains_subslice(raw, m.as_bytes()));
    }
    contains_subslice(raw, b"web_search")
}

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
        WebSearchMode::Auto | _ => {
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

pub(in crate::gateway::inference) struct SearchCallMeta<'a> {
    pub(in crate::gateway::inference) request_id: Option<&'a str>,
    pub(in crate::gateway::inference) agent: Option<&'a str>,
    pub(in crate::gateway::inference) caller_key_id: Option<&'a str>,
}

pub(in crate::gateway::inference) async fn run_mcp_web_search(
    shared: &Shared,
    meta: &SearchCallMeta<'_>,
    query: &str,
    count: Option<u64>,
    allowed_domains: &[String],
    blocked_domains: &[String],
) -> Result<Value, String> {
    let t0 = std::time::Instant::now();
    let started_ms = shared.now_ms();
    let mut args = Map::new();
    args.insert("query".into(), json!(query));
    if let Some(c) = count {
        args.insert("max_results".into(), json!(c.clamp(1, 20)));
    }
    if !allowed_domains.is_empty() {
        args.insert("allowed_domains".into(), json!(allowed_domains));
    }
    if !blocked_domains.is_empty() {
        args.insert("blocked_domains".into(), json!(blocked_domains));
    }
    let ctx_val = json!({
        "agent": meta.agent,
        "caller_key_id": meta.caller_key_id,
        "parent_request_id": meta.request_id,
        "now_unix_secs": zenpie_x::now_unix_secs(),
        "from_inference": true,
    });
    let plugin_match =
        crate::gateway::tools_reflect::find_plugin_tool_by_name(shared, "web_search").await;
    let raw_res = if let Some((ref plugin_id, ref tool_name)) = plugin_match {
        let args_val = Value::Object(args);
        let payload = json!({
            "ctx": ctx_val,
            "tool": tool_name,
            "name": tool_name,
            "arguments": args_val.clone(),
            "args": args_val,
        });
        crate::gateway::tools_reflect::invoke_tools_plugin(shared, plugin_id, "call-tool", payload)
            .await
            .map_err(|e| e.message)
    } else {
        let payload = json!({
            "ctx": ctx_val,
            "tool-id": "web_search",
            "args": Value::Object(args),
        });
        shared
            .bus
            .invoke(
                &shared.mcp_call_ctx(CONTROL_BUDGET),
                Slot::Mcp,
                "call-tool",
                &zenpie_x::json::to_vec(&payload).unwrap_or_default(),
            )
            .await
            .map_err(|e| e.into_plugin_error().message)
            .map(|raw| zenpie_x::json::from_slice::<Value>(&raw).unwrap_or(Value::Null))
    };
    let elapsed_ms = t0.elapsed().as_millis() as u64;
    let (plugin_id_opt, tool_name_str) = match &plugin_match {
        Some((pid, tn)) => (Some(pid.as_str()), tn.as_str()),
        None => (None, "web_search"),
    };
    let tool_id = plugin_id_opt
        .map(|pid| format!("tool:{pid}::{tool_name_str}"))
        .unwrap_or_else(|| tool_name_str.to_string());

    let mut val = match raw_res {
        Ok(v) => v,
        Err(err) => {
            emit_emulated_search_trace(
                shared,
                meta,
                (&tool_id, tool_name_str, plugin_id_opt),
                None,
                (started_ms, elapsed_ms, Some(err.as_str()), None),
            );
            return Err(err);
        }
    };
    let tel_status = val
        .pointer("/_meta/zenpie~1telemetry/upstream_status")
        .and_then(Value::as_u64)
        .and_then(|v| u16::try_from(v).ok());
    let tel = super::mcp::extract_and_strip_tool_telemetry(&mut val);
    let is_error = val.get("isError").and_then(Value::as_bool) == Some(true);
    let err_msg = is_error.then(|| {
        val.pointer("/content/0/text")
            .and_then(Value::as_str)
            .unwrap_or("web_search tool returned error")
            .to_string()
    });
    emit_emulated_search_trace(
        shared,
        meta,
        (&tool_id, tool_name_str, plugin_id_opt),
        tel.as_ref(),
        (started_ms, elapsed_ms, err_msg.as_deref(), tel_status),
    );
    if let Some(msg) = err_msg {
        return Err(msg);
    }
    Ok(val)
}

fn emit_emulated_search_trace(
    shared: &Shared,
    meta: &SearchCallMeta<'_>,
    (tool_id, tool_name, plugin_id): (&str, &str, Option<&str>),
    tel: Option<&super::mcp::ToolTelemetry>,
    (started_ms, elapsed_ms, err_msg, upstream_status): (u64, u64, Option<&str>, Option<u16>),
) {
    let Some(parent_id) = meta.request_id.map(str::trim).filter(|s| !s.is_empty()) else {
        return;
    };
    let seq = SYNTH_SEQ.fetch_add(1, Ordering::Relaxed);
    let is_error = err_msg.is_some();
    let outcome = if is_error { "failed" } else { "ok" };
    let provider_id = tel
        .and_then(|t| t.provider_id.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let hop_detail = match (tel.and_then(|t| t.detail.as_deref()), err_msg) {
        (Some(t), Some(e)) => Some(format!("{t} · {e}")),
        (Some(t), None) => Some(t.to_string()),
        (None, Some(e)) => Some(e.to_string()),
        (None, None) => {
            let caller = meta.agent.or(meta.caller_key_id);
            Some(match caller {
                Some(c) => format!("方式: MCP 模拟 · 调用方: {c}"),
                None => "方式: MCP 模拟".to_string(),
            })
        }
    };
    let mut hops = Vec::new();
    if let Some(pid) = plugin_id {
        let mut tool_hop = zenpie_api::TraceHop {
            plugin: Some(pid.to_string()),
            model: Some(tool_id.to_string()),
            detail: provider_id.is_none().then(|| hop_detail.clone()).flatten(),
            ..crate::gateway::trace::hop("tools", outcome)
        };
        tool_hop.latency_ms = elapsed_ms;
        hops.push(tool_hop);
    }
    if let Some(prov) = provider_id {
        let mut prov_hop = zenpie_api::TraceHop {
            plugin: tel.and_then(|t| t.provider_plugin_id.clone()),
            provider: Some(prov.to_string()),
            upstream_protocol: Some("mcp".to_string()),
            detail: hop_detail,
            ..crate::gateway::trace::hop("provider", outcome)
        };
        prov_hop.latency_ms = elapsed_ms;
        hops.push(prov_hop);
    } else if hops.is_empty() {
        let mut mcp_hop = zenpie_api::TraceHop {
            model: Some(tool_id.to_string()),
            detail: hop_detail,
            ..crate::gateway::trace::hop("mcp", outcome)
        };
        mcp_hop.latency_ms = elapsed_ms;
        hops.push(mcp_hop);
    }
    let mut ev = json!({
        "request_id": format!("{parent_id}:ws-{seq}"),
        "instance_id": shared.instance_id(),
        "started_at_ms": started_ms,
        "surface": "mcp",
        "agent_id": meta.agent,
        "key_id": meta.caller_key_id,
        "target_type": "mcp",
        "target_id": tool_name,
        "tool_id": tool_id,
        "tool": tool_name,
        "model": tool_name,
        "protocol": "mcp",
        "zone": shared.config().zone,
        "cross_zone_fallback": false,
        "status": if is_error {
            upstream_status.filter(|&s| s >= 400).unwrap_or(502)
        } else {
            200
        },
        "latency_ms": elapsed_ms,
        "stop_reason": if is_error { "error" } else { "completed" },
        "web_search_mode": tel
            .and_then(|t| t.web_search_mode.as_deref())
            .unwrap_or("emulated"),
        "web_search_requests": match tel {
            Some(t) => t.web_search_requests.unwrap_or(0),
            None => u32::from(!is_error),
        },
        "hops": hops,
    });
    if let Value::Object(ref mut m) = ev {
        if let Some(prov) = provider_id {
            m.insert("provider".into(), Value::String(prov.to_string()));
        }
        if let Some(err) = err_msg {
            m.insert(
                "error_summary".into(),
                Value::String(err.chars().take(160).collect()),
            );
        }
    }
    shared
        .pipeline
        .emit_event(shared, "request.completed", ev, &[]);
}
