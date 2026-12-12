//! Structured execution telemetry extraction for `Slot::Tools` MCP tool calls (e.g. `tools-media-gen`).
//!
//! `Slot::Tools` plugins may attach an internal `_meta["zenpie/telemetry"]` object reporting which
//! upstream provider plugin, model, API protocol, HTTP status, finish reason, and optional token
//! usage fulfilled the call. The gateway strips this internal block before sending the MCP response
//! to the client and records it on [`zenpie_api::RequestTrace`] with a two-hop forwarding chain
//! (`tools` plugin -> upstream `provider`).

use serde_json::Value;
use zenpie_api::TraceHop;

use super::CatalogEntry;
use crate::gateway::trace::{TraceBuilder, hop};

/// Internal `_meta` key emitted by `Slot::Tools` plugins and stripped by the gateway before returning.
pub(super) const META_TELEMETRY: &str = "zenpie/telemetry";

/// Parsed execution telemetry extracted from a `Slot::Tools` `call-tool` response.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct ToolTelemetry {
    pub(super) provider_plugin_id: Option<String>,
    pub(super) provider_id: Option<String>,
    pub(super) actual_model: Option<String>,
    pub(super) upstream_model: Option<String>,
    pub(super) served_model: Option<String>,
    pub(super) protocol: Option<String>,
    pub(super) upstream_status: Option<u16>,
    pub(super) stop_reason: Option<String>,
    pub(super) input_tokens: Option<u64>,
    pub(super) output_tokens: Option<u64>,
}

fn opt_non_empty_str(obj: &serde_json::Map<String, Value>, key: &str) -> Option<String> {
    obj.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn opt_u64(obj: &serde_json::Map<String, Value>, key: &str) -> Option<u64> {
    obj.get(key).and_then(Value::as_u64)
}

impl ToolTelemetry {
    /// Resolve the cleanest model label to show as `actual_model` on the trace.
    pub(super) fn resolved_actual_model(&self) -> Option<String> {
        self.upstream_model
            .clone()
            .or_else(|| self.actual_model.clone())
    }

    /// True when the plugin reported a real upstream provider or model invocation.
    pub(super) fn has_upstream_model_hop(&self) -> bool {
        self.provider_id.is_some()
            || self.provider_plugin_id.is_some()
            || self.upstream_model.is_some()
            || self.actual_model.is_some()
    }
}

/// Extract `_meta["zenpie/telemetry"]` from a `call-tool` response and strip it before returning
/// the MCP payload to external clients.
pub(super) fn extract_and_strip_tool_telemetry(result: &mut Value) -> Option<ToolTelemetry> {
    let root = result.as_object_mut()?;
    let raw_tel = {
        let meta = root.get_mut("_meta")?.as_object_mut()?;
        let tel = meta.remove(META_TELEMETRY)?;
        if meta.is_empty() {
            root.remove("_meta");
        }
        tel
    };
    let obj = raw_tel.as_object()?;
    let tel = ToolTelemetry {
        provider_plugin_id: opt_non_empty_str(obj, "provider_plugin_id"),
        provider_id: opt_non_empty_str(obj, "provider_id"),
        actual_model: opt_non_empty_str(obj, "actual_model"),
        upstream_model: opt_non_empty_str(obj, "upstream_model"),
        served_model: opt_non_empty_str(obj, "served_model"),
        protocol: opt_non_empty_str(obj, "protocol"),
        upstream_status: opt_u64(obj, "upstream_status").and_then(|v| u16::try_from(v).ok()),
        stop_reason: opt_non_empty_str(obj, "stop_reason"),
        input_tokens: opt_u64(obj, "input_tokens"),
        output_tokens: opt_u64(obj, "output_tokens"),
    };
    (tel != ToolTelemetry::default()).then_some(tel)
}

/// Enrich an MCP [`TraceBuilder`] with extracted tool telemetry (two-hop chain, resolved model,
/// served model, protocol, stop reason, optional tokens, and error summary).
pub(super) fn apply_tool_telemetry_to_trace(
    tb: &mut TraceBuilder,
    entry: &CatalogEntry,
    telemetry: Option<&ToolTelemetry>,
    is_error: bool,
    detail: Option<String>,
    tool_ms: u64,
) -> u16 {
    let outcome = if is_error { "failed" } else { "ok" };
    if is_error && let Some(err_text) = &detail {
        tb.trace.error_summary = Some(err_text.clone());
    }

    if let Some(tel) = telemetry {
        tb.trace.actual_model = tel.resolved_actual_model();
        tb.trace.served_model = tel
            .served_model
            .clone()
            .or_else(|| tel.resolved_actual_model());
        tb.trace.protocol = tel.protocol.clone().or_else(|| Some("mcp".into()));
        tb.trace.stop_reason = tel
            .stop_reason
            .clone()
            .or_else(|| Some(if is_error { "error" } else { "completed" }.into()));
        tb.trace.input_tokens = tel.input_tokens;
        tb.trace.output_tokens = tel.output_tokens;

        if tel.has_upstream_model_hop() {
            // Hop 1: local tools plugin dispatch
            if let Some((plugin_id, _)) = &entry.plugin_tool {
                let mut tool_hop = TraceHop {
                    plugin: Some(plugin_id.clone()),
                    model: Some(entry.id.clone()),
                    detail: None,
                    ..hop("tools", outcome)
                };
                tool_hop.latency_ms = tool_ms;
                tb.hop(tool_hop);
            }
            // Hop 2: resolved upstream model provider invocation (becomes the winning hop in trace_row)
            let mut prov_hop = TraceHop {
                plugin: tel.provider_plugin_id.clone(),
                provider: tel.provider_id.clone(),
                model: tel.resolved_actual_model(),
                status: tel.upstream_status,
                upstream_protocol: tel.protocol.clone(),
                detail,
                ..hop("provider", outcome)
            };
            prov_hop.latency_ms = tool_ms;
            tb.hop(prov_hop);
            return if is_error {
                tel.upstream_status.filter(|&s| s >= 400).unwrap_or(200)
            } else {
                tel.upstream_status.filter(|&s| s > 0).unwrap_or(200)
            };
        }
    }

    tb.trace.protocol = Some("mcp".into());
    tb.trace.stop_reason = Some(if is_error { "error" } else { "completed" }.into());
    let mut h = match (&entry.peer, &entry.plugin_tool) {
        (Some((peer_id, tool)), _) => super::peer_hop(peer_id, Some(tool), outcome, detail),
        (None, Some((plugin_id, _))) => TraceHop {
            plugin: Some(plugin_id.clone()),
            model: Some(entry.id.clone()),
            detail,
            ..hop("tools", outcome)
        },
        (None, None) => TraceHop {
            model: Some(entry.id.clone()),
            detail,
            ..hop("mcp", outcome)
        },
    };
    h.latency_ms = tool_ms;
    tb.hop(h);
    200
}
