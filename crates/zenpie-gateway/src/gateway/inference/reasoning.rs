//! 推理强度（Reasoning Effort）快速字节预筛、Tier 4 HTTP 400 自适应钳制缓存与 `Slot::Protocol` 委托辅助。
//!
//! 四协议入站解析、推理参数注入、Token 上限钳制与 HTTP 400 拒绝文本解析均归属独占 `Slot::Protocol` 插件
//! （`core/protocol-bridge`），宿主仅保留零分配预筛、内存钳制缓存与安全降级警告判定。

use axum::body::Bytes;
use axum::http::HeaderMap;
use serde_json::{Value, json};
use zenpie_host::bus::CallContext;

use super::contains_subslice;
use super::route_resolve::collect_forward_headers;
use super::web_search::InboundWebSearchInfo;
use crate::gateway::Shared;
use crate::gateway::protocol::InboundProtocol;
use crate::gateway::provider_models::normalize_effort_list;
use crate::gateway::routing::InboundRoutingFeatures;

/// Zero-allocation fast pre-scan on raw inbound bytes driven by `ProtocolCapabilities::reasoning_markers`
/// (with a minimal protocol-agnostic fallback when no markers are declared).
pub(super) fn body_mentions_reasoning(raw: &[u8], markers: &[String]) -> bool {
    if !markers.is_empty() {
        return markers
            .iter()
            .any(|m| !m.is_empty() && contains_subslice(raw, m.as_bytes()));
    }
    contains_subslice(raw, b"reasoning") || contains_subslice(raw, b"thinking")
}

/// Summary extracted once per inbound request via `Slot::Protocol::translate-request(op="inspect-inbound")`.
#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct InboundInspection {
    pub(super) reasoning_effort: Option<String>,
    pub(super) web_search: Option<InboundWebSearchInfo>,
    pub(super) routing_features: Option<InboundRoutingFeatures>,
    pub(super) context_breakdown: Option<Value>,
    pub(super) preview_sections: Option<Value>,
}

/// Optional context-breakdown & redacted preview flags passed to `Slot::Protocol::inspect-inbound`.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct InspectOptions {
    pub(super) include_context: bool,
    pub(super) include_preview: bool,
}

/// Delegate inbound reasoning effort, native `web_search`, routing features, and optional
/// 8-part context breakdown / redacted prompt preview to the active `Slot::Protocol` plugin.
pub(super) async fn inspect_inbound(
    s: &Shared,
    ctx: &CallContext,
    protocol: &InboundProtocol,
    url: &str,
    headers: &HeaderMap,
    body: &Bytes,
    opts: InspectOptions,
) -> InboundInspection {
    let req_ctx = json!({
        "schema_version": 1,
        "protocol": protocol.as_str(),
        "from_protocol": protocol.as_str(),
        "include_context": opts.include_context,
        "include_preview": opts.include_preview,
    });
    let Ok(Some(out)) = s
        .protocol
        .call_request_control_op(
            s,
            ctx,
            crate::gateway::protocol::ControlRequestInput {
                op: "inspect-inbound",
                req_ctx,
                url,
                headers: collect_forward_headers(headers),
                body: body.clone(),
            },
        )
        .await
    else {
        return InboundInspection::default();
    };
    let reasoning_effort = out
        .meta
        .get("reasoning_effort")
        .and_then(Value::as_str)
        .map(|v| v.trim().to_ascii_lowercase())
        .filter(|v| !v.is_empty() && v != "default");
    let web_search = out
        .meta
        .get("web_search")
        .and_then(InboundWebSearchInfo::from_json);
    let routing_features = out
        .meta
        .get("routing_features")
        .and_then(|v| serde_json::from_value::<InboundRoutingFeatures>(v.clone()).ok());
    let context_breakdown = out
        .meta
        .get("context_breakdown")
        .filter(|v| !v.is_null())
        .cloned();
    let preview_sections = out
        .meta
        .get("preview_sections")
        .filter(|v| !v.is_null())
        .cloned();
    InboundInspection {
        reasoning_effort,
        web_search,
        routing_features,
        context_breakdown,
        preview_sections,
    }
}

/// Safety-disable warning codes emitted by `protocol.translate-request` when target-protocol
/// invariants forbid enabling extended thinking on the translated payload.
const PROTOCOL_THINKING_SAFETY_DISABLE_WARNINGS: &[&str] = &[
    "disabled:thinking_with_forced_tool_choice",
    "disabled:thinking_missing_history_signature",
    "disabled:thinking_max_tokens_too_small",
];

fn is_enabling_reasoning_effort(effort: &str) -> bool {
    let eff = effort.trim().to_ascii_lowercase();
    !eff.is_empty() && !matches!(eff.as_str(), "default" | "off" | "none")
}

fn has_protocol_thinking_safety_disable(warnings: &[String]) -> bool {
    warnings.iter().any(|w| {
        let trimmed = w.trim();
        PROTOCOL_THINKING_SAFETY_DISABLE_WARNINGS
            .iter()
            .any(|code| {
                trimmed == *code
                    || trimmed
                        .strip_prefix(code)
                        .is_some_and(|rest| rest.starts_with(':') || rest.starts_with(' '))
            })
    })
}

pub(super) fn should_skip_post_translation_effort(warnings: &[String], effort: &str) -> bool {
    has_protocol_thinking_safety_disable(warnings) && is_enabling_reasoning_effort(effort)
}

/// Maximum number of `(provider_id, model)` entries held in the Tier 4 HTTP 400 effort clamp cache.
const MAX_EFFORT_CLAMP_ENTRIES: usize = 512;

pub(super) fn effort_clamp_get(
    s: &Shared,
    provider_id: &str,
    model_id: &str,
) -> Option<Vec<String>> {
    crate::gateway::lock(&s.effort_clamp)
        .get(&(provider_id.to_string(), model_id.to_string()))
        .cloned()
}

pub(super) fn effort_clamp_put(
    s: &Shared,
    provider_id: &str,
    model_id: &str,
    accepted: Vec<String>,
) {
    if accepted.is_empty() {
        return;
    }
    let mut cache = crate::gateway::lock(&s.effort_clamp);
    if cache.len() >= MAX_EFFORT_CLAMP_ENTRIES
        && !cache.contains_key(&(provider_id.to_string(), model_id.to_string()))
        && let Some(first_key) = cache.keys().next().cloned()
    {
        cache.remove(&first_key);
    }
    cache.insert((provider_id.to_string(), model_id.to_string()), accepted);
}

/// Delegate Tier 4 HTTP 400 effort-refusal parsing to `Slot::Protocol::translate-response(op="parse-effort-refusal")`.
pub(super) async fn parse_effort_refusal_accepted(
    s: &Shared,
    ctx: &CallContext,
    body: &[u8],
    sent_effort: &str,
) -> Option<Vec<String>> {
    let resp_ctx = json!({
        "schema_version": 1,
        "sent_effort": sent_effort,
    });
    let Ok(Some(bytes)) = s
        .protocol
        .call_response_control_op(
            s,
            ctx,
            "parse-effort-refusal",
            resp_ctx,
            Bytes::copy_from_slice(body),
        )
        .await
    else {
        return None;
    };
    let val: Value = serde_json::from_slice(&bytes).ok()?;
    let raw: Vec<String> = val
        .get("accepted")
        .and_then(Value::as_array)?
        .iter()
        .filter_map(Value::as_str)
        .map(str::to_string)
        .collect();
    let normalized = normalize_effort_list(&raw);
    (!normalized.is_empty()).then_some(normalized)
}
