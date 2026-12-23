use serde_json::{Value, json};
use zenpie_api::{
    BillingMode, ModelPricing, ProviderModelItem, TraceHop, UsageCostInput, UsagePurpose,
    calculate_usage_cost,
};

use super::CatalogEntry;
use crate::gateway::Shared;
use crate::gateway::routing::resolve_provider_billing_mode;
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
    pub(super) cache_read_tokens: Option<u64>,
    pub(super) cache_write_tokens: Option<u64>,
    pub(super) cache_write_1h_tokens: Option<u64>,
    pub(super) reasoning_tokens: Option<u64>,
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
        cache_read_tokens: opt_u64(obj, "cache_read_tokens")
            .or_else(|| opt_u64(obj, "cached_tokens")),
        cache_write_tokens: opt_u64(obj, "cache_write_tokens"),
        cache_write_1h_tokens: opt_u64(obj, "cache_write_1h_tokens"),
        reasoning_tokens: opt_u64(obj, "reasoning_tokens"),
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
        tb.trace.cache_read_tokens = tel.cache_read_tokens;
        tb.trace.cache_write_tokens = tel.cache_write_tokens;
        tb.trace.reasoning_tokens = tel.reasoning_tokens;
        if tel.reasoning_tokens.is_some_and(|n| n > 0) {
            tb.trace.reasoning_observed = true;
        }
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

pub(super) struct McpEventMeta {
    pub(super) purpose: UsagePurpose,
    pub(super) purpose_tag: Option<String>,
    pub(super) key_label: Option<String>,
    pub(super) billing_mode: BillingMode,
    pub(super) pricing: Option<Value>,
    pub(super) cost: zenpie_api::UsageCostBreakdown,
    pub(super) cache_write_1h_tokens: Option<u64>,
    pub(super) provider_plugin: Option<String>,
}

pub(super) fn classify_mcp_purpose(
    tool_name: &str,
    telemetry: Option<&ToolTelemetry>,
    purpose_hint: Option<&str>,
) -> (UsagePurpose, Option<String>) {
    if let Some(raw) = purpose_hint.map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(p) = UsagePurpose::parse(raw) {
            return (p, None);
        }
        return (UsagePurpose::McpTool, Some(raw.to_string()));
    }
    let lower = tool_name.to_ascii_lowercase();
    if lower.contains("image") || lower.contains("video") || lower.contains("media") {
        return (UsagePurpose::MediaGen, None);
    }
    if lower.contains("web_search")
        || telemetry.is_some_and(|t| t.web_search_requests.unwrap_or(0) > 0)
    {
        return (UsagePurpose::WebSearch, None);
    }
    (UsagePurpose::McpTool, None)
}

pub(super) async fn build_mcp_event_meta(
    s: &Shared,
    key_id: &str,
    tool_name: &str,
    purpose_hint: Option<&str>,
    telemetry: Option<&ToolTelemetry>,
) -> McpEventMeta {
    let cfg = s.config();
    let key_rec = cfg.api_keys.iter().find(|k| k.id == key_id);
    let key_label = key_rec
        .map(|k| k.label.trim().to_string())
        .filter(|v| !v.is_empty());
    let key_purpose = key_rec.and_then(|k| k.purpose.as_deref());
    let (purpose, purpose_tag) =
        classify_mcp_purpose(tool_name, telemetry, purpose_hint.or(key_purpose));

    let provider_plugin = telemetry.and_then(|t| t.provider_plugin_id.clone());
    let provider_id = telemetry.and_then(|t| t.provider_id.as_deref());
    let actual_model = telemetry.and_then(ToolTelemetry::resolved_actual_model);

    let billing_mode = match (provider_plugin.as_deref(), provider_id) {
        (Some(pid), Some(prov)) => {
            resolve_provider_billing_mode(s, &cfg, pid, prov, None, actual_model.as_deref()).await
        }
        _ => BillingMode::Free,
    };
    let base_pricing = match (
        provider_plugin.as_deref(),
        provider_id,
        actual_model.as_deref(),
    ) {
        (Some(pid), Some(prov), Some(m)) => s
            .provider_models
            .find_model(pid, prov, m)
            .and_then(|(_, item)| ProviderModelItem::pricing(&item)),
        _ => None,
    };
    let pricing_json = match actual_model.as_deref() {
        Some(m) => {
            crate::gateway::routing::resolve_request_pricing(
                s,
                &cfg,
                provider_plugin.as_deref().unwrap_or(""),
                provider_id.unwrap_or(""),
                &[m],
                base_pricing,
            )
            .await
        }
        None => None,
    };
    let parsed_pricing = pricing_json.as_ref().and_then(ModelPricing::from_json);
    let provider_multiplier =
        provider_id.map_or(1.0, |p| cfg.pricing_overrides.provider_multiplier(p));
    let cost = calculate_usage_cost(
        parsed_pricing.as_ref(),
        UsageCostInput {
            input_tokens: telemetry.and_then(|t| t.input_tokens).unwrap_or(0),
            output_tokens: telemetry.and_then(|t| t.output_tokens).unwrap_or(0),
            cache_read_tokens: telemetry.and_then(|t| t.cache_read_tokens).unwrap_or(0),
            cache_write_tokens: telemetry.and_then(|t| t.cache_write_tokens).unwrap_or(0),
            cache_write_1h_tokens: telemetry.and_then(|t| t.cache_write_1h_tokens).unwrap_or(0),
            reasoning_tokens: telemetry.and_then(|t| t.reasoning_tokens).unwrap_or(0),
            billing_mode,
            provider_multiplier,
            service_tier: None,
            model_id: actual_model.as_deref(),
        },
    );
    McpEventMeta {
        purpose,
        purpose_tag,
        key_label,
        billing_mode,
        pricing: pricing_json,
        cost,
        cache_write_1h_tokens: telemetry.and_then(|t| t.cache_write_1h_tokens),
        provider_plugin,
    }
}

pub(super) struct McpEventContext<'a> {
    pub(super) provider: Option<&'a str>,
    pub(super) session_id: Option<&'a str>,
    pub(super) parent_agent: Option<&'a str>,
    pub(super) subagent: Option<&'a str>,
    pub(super) zone: &'a str,
}

pub(super) fn attach_mcp_meta(
    ev: &mut Value,
    tr: &zenpie_api::RequestTrace,
    meta: &McpEventMeta,
    ctx: &McpEventContext<'_>,
) {
    let Some(m) = ev.as_object_mut() else {
        return;
    };
    m.insert("purpose".into(), json!(meta.purpose.as_str()));
    m.insert("purpose_tag".into(), json!(meta.purpose_tag));
    m.insert("parent_agent".into(), json!(ctx.parent_agent));
    m.insert("subagent".into(), json!(ctx.subagent));
    m.insert("key_label".into(), json!(meta.key_label));
    m.insert("session_id".into(), json!(ctx.session_id));
    m.insert("provider_plugin".into(), json!(meta.provider_plugin));
    m.insert("billing_mode".into(), json!(meta.billing_mode.as_str()));
    m.insert(
        "usage".into(),
        json!({
            "input_tokens": tr.input_tokens,
            "output_tokens": tr.output_tokens,
            "reasoning_tokens": tr.reasoning_tokens,
            "cache_read_tokens": tr.cache_read_tokens,
            "cache_write_tokens": tr.cache_write_tokens,
            "cache_write_1h_tokens": meta.cache_write_1h_tokens,
        }),
    );
    m.insert("cost".into(), json!(meta.cost));
    m.insert("cost_usd".into(), json!(meta.cost.billed_usd));
    if let Some(p) = &meta.pricing {
        m.insert("pricing".into(), p.clone());
    }
    m.insert(
        "attribution".into(),
        json!({
            "purpose": meta.purpose.as_str(),
            "purpose_tag": meta.purpose_tag,
            "agent_id": tr.agent,
            "parent_agent": ctx.parent_agent,
            "subagent": ctx.subagent,
            "key_id": tr.key_id,
            "key_label": meta.key_label,
            "session_id": ctx.session_id,
            "provider": ctx.provider,
            "provider_plugin": meta.provider_plugin,
            "billing_mode": meta.billing_mode.as_str(),
            "model": tr.model,
            "actual_model": tr.actual_model,
            "served_model": tr.served_model,
            "has_images": false,
            "is_compact": false,
            "surface": "mcp",
            "target_type": "mcp",
            "zone": ctx.zone,
        }),
    );
}
