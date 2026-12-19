use serde_json::Value;
use zenpie_api::TraceHop;

use super::CatalogEntry;
use crate::gateway::trace::{TraceBuilder, hop};

pub(super) const META_TELEMETRY: &str = "zenpie/telemetry";

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(in crate::gateway::inference) struct ToolTelemetry {
    pub(in crate::gateway::inference) provider_plugin_id: Option<String>,
    pub(in crate::gateway::inference) provider_id: Option<String>,
    pub(super) actual_model: Option<String>,
    pub(super) upstream_model: Option<String>,
    pub(super) served_model: Option<String>,
    pub(super) protocol: Option<String>,
    pub(super) upstream_status: Option<u16>,
    pub(super) stop_reason: Option<String>,
    pub(super) input_tokens: Option<u64>,
    pub(super) output_tokens: Option<u64>,
    pub(in crate::gateway::inference) web_search_mode: Option<String>,
    pub(in crate::gateway::inference) web_search_requests: Option<u32>,
    pub(in crate::gateway::inference) detail: Option<String>,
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
    pub(super) fn resolved_actual_model(&self) -> Option<String> {
        self.upstream_model
            .clone()
            .or_else(|| self.actual_model.clone())
    }

    pub(super) fn has_upstream_model_hop(&self) -> bool {
        self.provider_id.is_some()
            || self.provider_plugin_id.is_some()
            || self.upstream_model.is_some()
            || self.actual_model.is_some()
    }
}

pub(in crate::gateway::inference) fn extract_and_strip_tool_telemetry(
    result: &mut Value,
) -> Option<ToolTelemetry> {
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
        web_search_mode: opt_non_empty_str(obj, "web_search_mode"),
        web_search_requests: opt_u64(obj, "web_search_requests")
            .and_then(|v| u32::try_from(v).ok()),
        detail: opt_non_empty_str(obj, "detail"),
    };
    (tel != ToolTelemetry::default()).then_some(tel)
}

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
        if let Some(mode) = &tel.web_search_mode {
            tb.trace.web_search_mode = Some(mode.clone());
        }
        if let Some(count) = tel.web_search_requests {
            tb.trace.web_search_requests = Some(count);
        }
        let hop_detail = match (tel.detail.as_deref(), detail.as_deref()) {
            (Some(t), Some(e)) => Some(format!("{t} · {e}")),
            (Some(t), None) => Some(t.to_string()),
            (None, Some(e)) => Some(e.to_string()),
            (None, None) => None,
        };

        if tel.has_upstream_model_hop() {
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
            let mut prov_hop = TraceHop {
                plugin: tel.provider_plugin_id.clone(),
                provider: tel.provider_id.clone(),
                model: tel.resolved_actual_model(),
                status: tel.upstream_status,
                upstream_protocol: tel.protocol.clone(),
                detail: hop_detail,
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
    let hop_detail = match (
        telemetry.and_then(|t| t.detail.as_deref()),
        detail.as_deref(),
    ) {
        (Some(t), Some(e)) => Some(format!("{t} · {e}")),
        (Some(t), None) => Some(t.to_string()),
        (None, Some(e)) => Some(e.to_string()),
        (None, None) => None,
    };
    let mut h = match (&entry.peer, &entry.plugin_tool) {
        (Some((peer_id, tool)), _) => super::peer_hop(peer_id, Some(tool), outcome, hop_detail),
        (None, Some((plugin_id, _))) => TraceHop {
            plugin: Some(plugin_id.clone()),
            model: Some(entry.id.clone()),
            detail: hop_detail,
            ..hop("tools", outcome)
        },
        (None, None) => TraceHop {
            model: Some(entry.id.clone()),
            detail: hop_detail,
            ..hop("mcp", outcome)
        },
    };
    h.latency_ms = tool_ms;
    tb.hop(h);
    200
}
