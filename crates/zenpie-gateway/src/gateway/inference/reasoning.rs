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
use crate::gateway::provider_models::{clamp_effort, is_canonical_effort, normalize_effort_list};
use crate::gateway::routing::InboundRoutingFeatures;

/// Zero-allocation fast pre-scan on raw inbound bytes driven by `ProtocolCapabilities::reasoning_markers`
/// (with a minimal protocol-agnostic fallback when no markers are declared).
pub(super) fn body_mentions_reasoning(raw: &[u8], markers: &[String]) -> bool {
    if !markers.is_empty() {
        return markers
            .iter()
            .any(|m| !m.is_empty() && contains_subslice(raw, m.as_bytes()));
    }
    contains_subslice(raw, b"reasoning")
        || contains_subslice(raw, b"thinking")
        || contains_subslice(raw, b"output_config")
        || contains_subslice(raw, b"thinkingConfig")
        || contains_subslice(raw, b"enable_thinking")
}

/// Protocol-agnostic fallback extracting explicit inbound reasoning effort from an already-parsed
/// JSON request envelope when `Slot::Protocol` is absent or did not populate `reasoning_effort`.
pub(super) fn extract_fallback_inbound_effort(req: &Value) -> Option<String> {
    let clean = |v: Option<&Value>| -> Option<String> {
        v.and_then(Value::as_str)
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty() && s != "default")
    };
    let format_budget = |budget: i64| -> Option<String> {
        if budget == 0 {
            Some("off".to_string())
        } else if budget < 0 {
            Some("auto".to_string())
        } else if budget >= 1000 {
            Some(format!("budget:{}k", budget / 1000))
        } else {
            Some(format!("budget:{budget}"))
        }
    };

    for ptr in [
        "/reasoning_effort",
        "/reasoning/effort",
        "/output_config/effort",
        "/extra_body/reasoning_effort",
        "/extra_body/reasoning/effort",
        "/extra_body/output_config/effort",
    ] {
        if let Some(e) = clean(req.pointer(ptr)) {
            return Some(e);
        }
    }

    for ptr in ["/thinking", "/extra_body/thinking"] {
        if let Some(thinking) = req.pointer(ptr).and_then(Value::as_object) {
            match thinking.get("type").and_then(Value::as_str).map(str::trim) {
                Some(ty) if ty.eq_ignore_ascii_case("disabled") => return Some("off".to_string()),
                Some(ty) if ty.eq_ignore_ascii_case("adaptive") => {
                    return clean(thinking.get("effort")).or_else(|| Some("auto".to_string()));
                }
                Some(ty) if ty.eq_ignore_ascii_case("enabled") => {
                    return clean(thinking.get("effort"))
                        .or_else(|| {
                            thinking
                                .get("budget_tokens")
                                .and_then(Value::as_i64)
                                .and_then(format_budget)
                        })
                        .or_else(|| Some("auto".to_string()));
                }
                None => {
                    if let Some(e) = clean(thinking.get("effort")).or_else(|| {
                        thinking
                            .get("budget_tokens")
                            .and_then(Value::as_i64)
                            .and_then(format_budget)
                    }) {
                        return Some(e);
                    }
                }
                _ => {}
            }
        }
    }

    let enable_thinking = [
        "/enable_thinking",
        "/extra_body/enable_thinking",
        "/chat_template_kwargs/enable_thinking",
        "/extra_body/chat_template_kwargs/enable_thinking",
    ]
    .iter()
    .find_map(|ptr| req.pointer(ptr).and_then(Value::as_bool));
    let thinking_budget = [
        "/thinking_budget",
        "/extra_body/thinking_budget",
        "/chat_template_kwargs/thinking_budget",
        "/extra_body/chat_template_kwargs/thinking_budget",
    ]
    .iter()
    .find_map(|ptr| req.pointer(ptr).and_then(Value::as_i64));
    if let Some(enabled) = enable_thinking {
        if !enabled {
            return Some("off".to_string());
        }
        return thinking_budget
            .filter(|&b| b > 0)
            .and_then(format_budget)
            .or_else(|| Some("auto".to_string()));
    }
    if let Some(b) = thinking_budget {
        return format_budget(b);
    }

    for ptr in [
        "/generationConfig/thinkingConfig",
        "/generationConfig/thinking_config",
        "/generation_config/thinking_config",
        "/generation_config/thinkingConfig",
        "/extra_body/google/thinking_config",
        "/extra_body/google/thinkingConfig",
        "/google/thinking_config",
        "/google/thinkingConfig",
    ] {
        if let Some(tc) = req.pointer(ptr).and_then(Value::as_object) {
            let include = tc
                .get("includeThoughts")
                .or_else(|| tc.get("include_thoughts"))
                .and_then(Value::as_bool);
            if include == Some(false) {
                return Some("off".to_string());
            }
            if let Some(lvl) = clean(tc.get("thinkingLevel").or_else(|| tc.get("thinking_level"))) {
                return Some(lvl);
            }
            if let Some(b) = tc
                .get("thinkingBudget")
                .or_else(|| tc.get("thinking_budget"))
                .and_then(Value::as_i64)
                .and_then(format_budget)
            {
                return Some(b);
            }
            if include == Some(true) {
                return Some("auto".to_string());
            }
        }
    }
    None
}

/// Whether a model's `capabilities` JSON explicitly marks reasoning as unsupported (`reasoning: false`).
pub(super) fn model_capabilities_disable_reasoning(capabilities: Option<&Value>) -> bool {
    capabilities
        .and_then(|c| c.get("reasoning"))
        .and_then(Value::as_bool)
        == Some(false)
}

/// Candidate-level reasoning effort decision separating wire injection, sent effort, and trace display.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(super) struct ResolvedCandidateEffort {
    /// Effort override passed to `Slot::Protocol` to inject/rewrite into the outbound payload.
    pub(super) inject: Option<String>,
    /// Effort actually sent on the wire (eligible for Tier 4 HTTP 400 effort-refusal clamping).
    pub(super) sent: Option<String>,
    /// Effective reasoning effort recorded on `RequestTrace.reasoning_effort` and `request.completed`.
    pub(super) trace: Option<String>,
}

/// Inputs for candidate-level reasoning effort resolution.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct CandidateEffortInput<'a> {
    pub(super) inbound_effort: Option<&'a str>,
    pub(super) policy_effort: Option<&'a str>,
    pub(super) model_known: bool,
    pub(super) model_disables_reasoning: bool,
    pub(super) model_efforts: &'a [String],
    pub(super) model_default_effort: Option<&'a str>,
    pub(super) cached_clamp: Option<&'a [String]>,
    pub(super) route_efforts: &'a [String],
}

fn effort_token_matches(a: &str, b: &str) -> bool {
    let la = a.trim().to_ascii_lowercase();
    let lb = b.trim().to_ascii_lowercase();
    la == lb || (matches!(la.as_str(), "off" | "none") && matches!(lb.as_str(), "off" | "none"))
}

/// Intersect explicit route-level `route_efforts` with candidate capabilities (`candidate_efforts`),
/// treating `"off"`/`"none"` as equivalent while preserving candidate spelling for upstream wire tokens.
pub(super) fn effective_effort_pool(
    route_efforts: &[String],
    candidate_efforts: &[String],
) -> Vec<String> {
    let route_norm = normalize_effort_list(route_efforts);
    if route_norm.is_empty() {
        return candidate_efforts.to_vec();
    }
    if candidate_efforts.is_empty() {
        return route_norm;
    }
    candidate_efforts
        .iter()
        .filter(|cand| route_norm.iter().any(|r| effort_token_matches(r, cand)))
        .cloned()
        .collect()
}

fn clamp_against_pool(desired: &str, pool: &[String], allow_disable_only: bool) -> Option<String> {
    clamp_effort(desired, pool).or_else(|| {
        (allow_disable_only && is_canonical_effort(desired))
            .then(|| {
                pool.iter()
                    .find(|e| matches!(e.trim().to_ascii_lowercase().as_str(), "off" | "none"))
                    .map(|e| e.trim().to_string())
            })
            .flatten()
    })
}

fn clamp_with_route_and_candidate(
    desired: &str,
    route_norm: &[String],
    candidate_pool: &[String],
) -> Option<String> {
    if route_norm.is_empty() {
        return clamp_effort(desired, candidate_pool);
    }
    if candidate_pool.is_empty() {
        return clamp_against_pool(desired, route_norm, true);
    }
    let overlap = effective_effort_pool(route_norm, candidate_pool);
    if !overlap.is_empty() {
        return clamp_against_pool(desired, &overlap, true);
    }
    // Disjoint pools: constrain to route range first, then clamp to candidate capability
    // so the final sent effort is always accepted by the upstream candidate.
    let route_clamped = clamp_against_pool(desired, route_norm, true)?;
    clamp_effort(&route_clamped, candidate_pool)
}

/// Resolve the effective `(inject, sent, trace)` reasoning effort for a candidate model from
/// inbound request effort, `ModelPolicy`, catalog capabilities/defaults, Tier 4 clamp cache,
/// and optional explicit route-level `reasoning_efforts`.
pub(super) fn resolve_candidate_reasoning_effort(
    input: CandidateEffortInput<'_>,
) -> ResolvedCandidateEffort {
    let route_norm = normalize_effort_list(input.route_efforts);
    let candidate_pool = input.cached_clamp.unwrap_or(input.model_efforts);
    let allow_route_override = !input.model_disables_reasoning || !candidate_pool.is_empty();
    let clean_default = input
        .model_default_effort
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty() && s != "default")
        .filter(|d| route_norm.is_empty() || route_norm.iter().any(|r| effort_token_matches(r, d)));

    if let Some(inb_raw) = input.inbound_effort {
        let inb = inb_raw.trim().to_ascii_lowercase();
        if !inb.is_empty() && inb != "default" {
            if allow_route_override
                && let Some(clamped) =
                    clamp_with_route_and_candidate(&inb, &route_norm, candidate_pool)
            {
                let inject = (clamped != inb).then(|| clamped.clone());
                return ResolvedCandidateEffort {
                    inject,
                    sent: Some(clamped.clone()),
                    trace: Some(clamped),
                };
            }
            return ResolvedCandidateEffort {
                inject: None,
                sent: Some(inb.clone()),
                trace: Some(inb),
            };
        }
    }

    if let Some(desired_raw) = input.policy_effort {
        let desired = desired_raw.trim().to_ascii_lowercase();
        if !desired.is_empty() && desired != "default" {
            if allow_route_override
                && let Some(clamped) =
                    clamp_with_route_and_candidate(&desired, &route_norm, candidate_pool)
            {
                return ResolvedCandidateEffort {
                    inject: Some(clamped.clone()),
                    sent: Some(clamped.clone()),
                    trace: Some(clamped),
                };
            }
            if route_norm.is_empty()
                && !input.model_known
                && !input.model_disables_reasoning
                && is_canonical_effort(&desired)
            {
                return ResolvedCandidateEffort {
                    inject: Some(desired.clone()),
                    sent: Some(desired.clone()),
                    trace: Some(desired),
                };
            }
        }
    }

    let trace = clean_default.or_else(|| input.model_disables_reasoning.then(|| "off".to_string()));
    ResolvedCandidateEffort {
        inject: None,
        sent: None,
        trace,
    }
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

pub(super) fn has_protocol_thinking_safety_disable(warnings: &[String]) -> bool {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_fallback_inbound_effort_covers_all_four_wire_shapes() {
        assert_eq!(
            extract_fallback_inbound_effort(&json!({"model": "m", "reasoning_effort": "HIGH"})),
            Some("high".into())
        );
        assert_eq!(
            extract_fallback_inbound_effort(
                &json!({"model": "m", "reasoning": {"effort": "xhigh"}})
            ),
            Some("xhigh".into())
        );
        assert_eq!(
            extract_fallback_inbound_effort(
                &json!({"model": "m", "output_config": {"effort": "max"}})
            ),
            Some("max".into())
        );
        assert_eq!(
            extract_fallback_inbound_effort(
                &json!({"model": "m", "thinking": {"type": "disabled"}})
            ),
            Some("off".into())
        );
        assert_eq!(
            extract_fallback_inbound_effort(
                &json!({"model": "m", "thinking": {"type": "enabled", "budget_tokens": 16000}})
            ),
            Some("budget:16k".into())
        );
        assert_eq!(
            extract_fallback_inbound_effort(&json!({
                "generationConfig": {"thinkingConfig": {"thinkingLevel": "MEDIUM"}}
            })),
            Some("medium".into())
        );
        assert_eq!(
            extract_fallback_inbound_effort(&json!({
                "generationConfig": {"thinkingConfig": {"thinkingBudget": 0}}
            })),
            Some("off".into())
        );
        assert_eq!(
            extract_fallback_inbound_effort(&json!({"model": "m", "reasoning_effort": "default"})),
            None
        );

        // Extended OpenAI-compat / vendor extension shapes (`thinking.effort`, `enable_thinking`,
        // `extra_body.*`, `chat_template_kwargs`, `extra_body.google.thinking_config`).
        assert_eq!(
            extract_fallback_inbound_effort(
                &json!({"model": "m", "thinking": {"type": "enabled", "effort": "MAX"}})
            ),
            Some("max".into())
        );
        assert_eq!(
            extract_fallback_inbound_effort(
                &json!({"model": "m", "extra_body": {"reasoning_effort": "xhigh"}})
            ),
            Some("xhigh".into())
        );
        assert_eq!(
            extract_fallback_inbound_effort(
                &json!({"model": "m", "extra_body": {"reasoning": {"effort": "low"}}})
            ),
            Some("low".into())
        );
        assert_eq!(
            extract_fallback_inbound_effort(
                &json!({"model": "m", "extra_body": {"thinking": {"type": "enabled", "budget_tokens": 8000}}})
            ),
            Some("budget:8k".into())
        );
        assert_eq!(
            extract_fallback_inbound_effort(
                &json!({"model": "m", "extra_body": {"thinking": {"type": "disabled"}}})
            ),
            Some("off".into())
        );
        assert_eq!(
            extract_fallback_inbound_effort(
                &json!({"model": "m", "enable_thinking": true, "thinking_budget": 12000})
            ),
            Some("budget:12k".into())
        );
        assert_eq!(
            extract_fallback_inbound_effort(&json!({"model": "m", "enable_thinking": true})),
            Some("auto".into())
        );
        assert_eq!(
            extract_fallback_inbound_effort(&json!({"model": "m", "enable_thinking": false})),
            Some("off".into())
        );
        assert_eq!(
            extract_fallback_inbound_effort(
                &json!({"model": "m", "extra_body": {"enable_thinking": true, "thinking_budget": 4096}})
            ),
            Some("budget:4k".into())
        );
        assert_eq!(
            extract_fallback_inbound_effort(
                &json!({"model": "m", "chat_template_kwargs": {"enable_thinking": false}})
            ),
            Some("off".into())
        );
        assert_eq!(
            extract_fallback_inbound_effort(
                &json!({"model": "m", "extra_body": {"chat_template_kwargs": {"enable_thinking": true}}})
            ),
            Some("auto".into())
        );
        assert_eq!(
            extract_fallback_inbound_effort(&json!({"model": "m", "thinking_budget": 0})),
            Some("off".into())
        );
        assert_eq!(
            extract_fallback_inbound_effort(&json!({
                "model": "m",
                "extra_body": {"google": {"thinking_config": {"thinking_level": "HIGH"}}}
            })),
            Some("high".into())
        );
        assert_eq!(
            extract_fallback_inbound_effort(&json!({
                "model": "m",
                "extra_body": {"google": {"thinking_config": {"include_thoughts": false, "thinking_level": "minimal"}}}
            })),
            Some("off".into())
        );
        assert_eq!(
            extract_fallback_inbound_effort(&json!({
                "model": "m",
                "google": {"thinking_config": {"include_thoughts": true}}
            })),
            Some("auto".into())
        );
        assert_eq!(
            extract_fallback_inbound_effort(
                &json!({"model": "m", "enable_thinking": true, "thinking_budget": 0})
            ),
            Some("auto".into())
        );
        assert_eq!(
            extract_fallback_inbound_effort(&json!({
                "model": "m",
                "extra_body": {"chat_template_kwargs": {"enable_thinking": true, "thinking_budget": 6000}}
            })),
            Some("budget:6k".into())
        );
        assert_eq!(
            extract_fallback_inbound_effort(
                &json!({"model": "m", "thinking": {"type": "ENABLED", "effort": "high"}})
            ),
            Some("high".into())
        );
        assert_eq!(
            extract_fallback_inbound_effort(
                &json!({"model": "m", "thinking": {"budget_tokens": 8000}})
            ),
            Some("budget:8k".into())
        );
    }

    #[test]
    fn resolve_candidate_reasoning_effort_covers_inbound_policy_default_and_non_reasoning() {
        let lhm = vec!["low".to_string(), "high".to_string(), "max".to_string()];
        let lmh = vec!["low".to_string(), "medium".to_string(), "high".to_string()];
        let run = |inbound, policy, known, disables, efforts, def, clamp| {
            resolve_candidate_reasoning_effort(CandidateEffortInput {
                inbound_effort: inbound,
                policy_effort: policy,
                model_known: known,
                model_disables_reasoning: disables,
                model_efforts: efforts,
                model_default_effort: def,
                cached_clamp: clamp,
                route_efforts: &[],
            })
        };

        // 1. Explicit inbound already supported -> sent & trace without rewrite.
        assert_eq!(
            run(Some("high"), Some("low"), true, false, &lhm, None, None),
            ResolvedCandidateEffort {
                inject: None,
                sent: Some("high".into()),
                trace: Some("high".into()),
            }
        );

        // 2. Explicit inbound clamped to supported pool -> inject + sent + trace updated.
        assert_eq!(
            run(Some("xhigh"), None, true, false, &lmh, None, None),
            ResolvedCandidateEffort {
                inject: Some("high".into()),
                sent: Some("high".into()),
                trace: Some("high".into()),
            }
        );

        // 3. No inbound effort + ModelPolicy on reasoning model -> clamped (tie goes up) & traced.
        assert_eq!(
            run(None, Some("medium"), true, false, &lhm, None, None),
            ResolvedCandidateEffort {
                inject: Some("high".into()),
                sent: Some("high".into()),
                trace: Some("high".into()),
            }
        );

        // 4. No inbound effort + ModelPolicy on uncached/custom model -> applied & traced.
        assert_eq!(
            run(None, Some("high"), false, false, &[], None, None),
            ResolvedCandidateEffort {
                inject: Some("high".into()),
                sent: Some("high".into()),
                trace: Some("high".into()),
            }
        );

        // 5. Known non-reasoning model (`capabilities.reasoning == false`) -> no wire injection, trace = "off".
        assert_eq!(
            run(None, Some("high"), true, true, &[], None, None),
            ResolvedCandidateEffort {
                inject: None,
                sent: None,
                trace: Some("off".into()),
            }
        );

        // 6. Model catalog `default_reasoning_effort` surfaces in trace when no inbound or policy override exists.
        assert_eq!(
            run(None, None, true, false, &lmh, Some("medium"), None),
            ResolvedCandidateEffort {
                inject: None,
                sent: None,
                trace: Some("medium".into()),
            }
        );

        // 7. Known levelless model (`reasoning_efforts` empty, `disables_reasoning` false) leaves trace `None`
        // so response telemetry (`reasoning_observed`) can distinguish always-thinking vs non-thinking.
        assert_eq!(
            run(None, Some("high"), true, false, &[], None, None),
            ResolvedCandidateEffort {
                inject: None,
                sent: None,
                trace: None,
            }
        );
    }

    #[tokio::test]
    async fn prepare_candidate_records_off_on_safety_skip_and_effective_policy_effort_in_observer_event()
     {
        use std::collections::BTreeSet;
        use std::sync::Arc;

        use zenpie_api::{NetworkZone, ProviderModelItem};
        use zenpie_host::Slot;
        use zenpie_host::bus::{BoxFuture, BusError, SlotHandler};

        use crate::gateway::inference::auth::{Caller, check_federation_headers_for};
        use crate::gateway::inference::dispatch::{DispatchMeta, DispatchState};
        use crate::gateway::inference::dispatch_provider_prep::prepare_provider_candidate;
        use crate::gateway::inference::route_resolve::{OutcomeSession, RouteCandidate};
        use crate::gateway::inference::telemetry::build_inference_observer_event;
        use crate::gateway::inference::tests_decision::make_shared;
        use crate::gateway::pipeline::b64;
        use crate::gateway::provider_models::ProviderMeta;
        use crate::gateway::trace::TraceBuilder;

        struct SafetySkipProtocol;

        impl SlotHandler for SafetySkipProtocol {
            fn invoke<'a>(
                &'a self,
                _ctx: &'a CallContext,
                method: &'a str,
                payload: &'a [u8],
            ) -> BoxFuture<'a, Result<Vec<u8>, BusError>> {
                let v: Value = serde_json::from_slice(payload).unwrap_or(Value::Null);
                let op = v.pointer("/ctx/op").and_then(Value::as_str).unwrap_or("");
                let out = match (method, op) {
                    ("translate-request", "") => json!({
                        "ok": {
                            "req": {
                                "method": "POST",
                                "url": "/v1/messages",
                                "headers": [],
                                "body": b64(br#"{"model":"deepseek-v4.1-flash","max_tokens":4096,"messages":[]}"#)
                            },
                            "meta": {},
                            "warnings": [
                                "dropped:thinking.unsigned_block",
                                "disabled:thinking_missing_history_signature"
                            ]
                        }
                    }),
                    ("translate-request", "prepare-same-protocol") => {
                        let eff = v
                            .pointer("/ctx/reasoning_effort")
                            .and_then(Value::as_str)
                            .unwrap_or("high");
                        json!({
                            "ok": {
                                "req": {
                                    "method": "POST",
                                    "url": "/v1/chat/completions",
                                    "headers": [],
                                    "body": b64(br#"{"model":"deepseek-v4.1-flash","reasoning_effort":"high","messages":[]}"#)
                                },
                                "meta": { "applied_reasoning_effort": eff },
                                "warnings": []
                            }
                        })
                    }
                    _ => json!({"err": {"code": "unsupported", "message": "unsupported"}}),
                };
                let bytes = serde_json::to_vec(&out).unwrap_or_default();
                Box::pin(async move { Ok(bytes) })
            }
        }

        let (_tmp, shared) = make_shared();
        shared
            .bus
            .activate(Slot::Protocol, "proto-test", Arc::new(SafetySkipProtocol))
            .expect("activate protocol");
        shared
            .bus
            .activate_multi(
                Slot::Provider,
                "provider-opendesign",
                Arc::new(SafetySkipProtocol),
            )
            .expect("activate provider stub");
        shared.provider_models.record_result(
            ProviderMeta {
                plugin_id: "provider-opendesign",
                provider_id: "opendesign",
                label: "Open Design",
                pool: "opendesign",
                protocols: &[
                    "anthropic".into(),
                    "openai".into(),
                    "openai_responses".into(),
                ],
            },
            Ok(vec![ProviderModelItem {
                id: "deepseek-v4.1-flash".into(),
                enabled: true,
                reasoning_efforts: vec!["low".into(), "high".into(), "max".into()],
                protocols: vec![
                    "anthropic".into(),
                    "openai".into(),
                    "openai_responses".into(),
                ],
                ..ProviderModelItem::default()
            }]),
            12,
            1_700_000_000,
        );
        shared
            .mutate_config("test.policy", |cfg| {
                cfg.model_policy
                    .per_agent_reasoning_effort
                    .insert("tool_a".into(), "high".into());
                Ok(())
            })
            .expect("policy");

        let cfg_snapshot = shared.config();
        let headers = HeaderMap::new();
        let oai = InboundProtocol::openai_chat();
        let fed = check_federation_headers_for(&shared, &headers, &oai).expect("fed");
        let caller = Caller {
            key_id: "key_test".into(),
            agent: Some("tool_a".into()),
            models: Vec::new(),
            allowed_zones: Vec::new(),
            allowed_envs: Vec::new(),
            profile: None,
        };
        let raw_body = Bytes::from_static(
            br#"{"model":"deepseek-v4.1-flash","messages":[{"role":"user","content":"hi"}]}"#,
        );
        let req_val: Value = serde_json::from_slice(&raw_body).expect("json");

        // Case A: Cross-protocol `OpenAI Chat -> Anthropic Messages` with `disabled:thinking_missing_history_signature`:
        // clears `sent_effort` and leaves `tb.trace.reasoning_effort = None` when `t.warnings` carries
        // `disabled:thinking_*` so `trace_drawer` renders `已自动关闭（协议兼容保护）`.
        let mut tb = TraceBuilder::new_at("inst_test", "inference", 1_000);
        tb.trace.agent = Some("tool_a".into());
        tb.trace.model = Some("deepseek-v4.1-flash".into());
        let mut state = DispatchState {
            s: Arc::clone(&shared),
            local_zone: NetworkZone::parse_lossy(&cfg_snapshot.zone),
            proto_cfg: cfg_snapshot.protocol.clone(),
            cfg_snapshot: cfg_snapshot.clone(),
            is_passthrough: false,
            caller: &caller,
            fed: &fed,
            effective_agent: Some("tool_a"),
            headers: &headers,
            body: raw_body.clone(),
            request: req_val.clone(),
            raw_body_model: Some("deepseek-v4.1-flash".into()),
            is_recursive_search: false,
            needs_synthetic_search_sanitize: false,
            inbound_web_search: None,
            inbound_effort: Some("high".into()),
            route_reasoning_efforts: Vec::new(),
            protocol: &oai,
            protocol_str: oai.as_str(),
            translatable_protocols: vec!["anthropic".into()],
            path: "/v1/chat/completions",
            path_target: None,
            model: "deepseek-v4.1-flash".into(),
            stream: false,
            forward: Vec::new(),
            ctx: CallContext::host(),
            outcome_session: OutcomeSession {
                session_key: String::new(),
                route_model: "deepseek-v4.1-flash".into(),
                first_user_hash: String::new(),
            },
            last: None,
            attempted_private_zone: false,
            exhausted_peers: BTreeSet::new(),
            had_target_failure: false,
            had_affinity_breaking_failure: false,
            cleared_affinity: false,
            attempted_any_candidate: false,
            tb: &mut tb,
        };
        let cross_cand = RouteCandidate {
            id: None,
            target: "provider".into(),
            plugin: String::new(),
            provider: "opendesign".into(),
            peer_id: None,
            model: Some("deepseek-v4.1-flash".into()),
            pool: Some("opendesign".into()),
            protocol: Some("anthropic".into()),
            allow_protocol_translation: true,
            allow_cross_zone_fallback: false,
        };
        let prepared_cross = prepare_provider_candidate(&mut state, &cross_cand)
            .await
            .unwrap_or_else(|_| panic!("cross-protocol prepare failed"));
        assert_eq!(prepared_cross.sent_effort, None);
        assert_eq!(tb.trace.reasoning_effort, None);

        // Case B: Same-protocol with `inbound_effort = None` + `per_agent_reasoning_effort` + empty `candidate.plugin`
        // resolves `sent_effort = Some("high")`, writes `tb.trace.reasoning_effort = Some("high")`,
        // and propagates `"reasoning_effort": "high"` into `request.completed` observer event!
        let mut tb2 = TraceBuilder::new_at("inst_test", "inference", 2_000);
        let mut state2 = DispatchState {
            s: Arc::clone(&shared),
            local_zone: NetworkZone::parse_lossy(&cfg_snapshot.zone),
            proto_cfg: cfg_snapshot.protocol.clone(),
            cfg_snapshot,
            is_passthrough: false,
            caller: &caller,
            fed: &fed,
            effective_agent: Some("tool_a"),
            headers: &headers,
            body: raw_body,
            request: req_val,
            raw_body_model: Some("deepseek-v4.1-flash".into()),
            is_recursive_search: false,
            needs_synthetic_search_sanitize: false,
            inbound_web_search: None,
            inbound_effort: None,
            route_reasoning_efforts: Vec::new(),
            protocol: &oai,
            protocol_str: oai.as_str(),
            translatable_protocols: Vec::new(),
            path: "/v1/chat/completions",
            path_target: None,
            model: "deepseek-v4.1-flash".into(),
            stream: false,
            forward: Vec::new(),
            ctx: CallContext::host(),
            outcome_session: OutcomeSession {
                session_key: String::new(),
                route_model: "deepseek-v4.1-flash".into(),
                first_user_hash: String::new(),
            },
            last: None,
            attempted_private_zone: false,
            exhausted_peers: BTreeSet::new(),
            had_target_failure: false,
            had_affinity_breaking_failure: false,
            cleared_affinity: false,
            attempted_any_candidate: false,
            tb: &mut tb2,
        };
        let same_cand = RouteCandidate {
            protocol: Some("openai".into()),
            ..cross_cand
        };
        let prepared_same = prepare_provider_candidate(&mut state2, &same_cand)
            .await
            .unwrap_or_else(|_| panic!("same-protocol prepare failed"));
        assert_eq!(prepared_same.sent_effort.as_deref(), Some("high"));
        assert_eq!(tb2.trace.reasoning_effort.as_deref(), Some("high"));
        let ev = build_inference_observer_event(
            &tb2.trace,
            &DispatchMeta::default(),
            "openai_chat",
            &[],
            200,
            true,
        );
        assert_eq!(ev["reasoning_effort"], json!("high"));
        assert_eq!(ev["reasoning_observed"], json!(false));
    }
}
