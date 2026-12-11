//! 四协议推理强度（Reasoning Effort）入站解析、跨协议安全注入与 HTTP 400 自适应钳制缓存。

use serde_json::{Value, json};

use super::InferenceProtocol;
use crate::gateway::Shared;
use crate::gateway::protocol::normalize_protocol;
use crate::gateway::provider_models::{
    EFFORT_ORDER, is_anthropic_adaptive_model, is_claude_4_6_model,
    is_claude_always_thinking_model, is_claude_sonnet_5_5_model, is_gemini_3_or_newer,
    is_gemini_4_xhigh_model, is_glm_always_thinking_model, is_glm_effort_model,
    is_minimax_fixed_thinking_model, is_openai_adaptive_none_model, normalize_effort_list,
};

/// Parse inbound reasoning/thinking effort from any of the 4 supported protocols.
pub(super) fn extract_inbound_reasoning_effort(
    protocol: InferenceProtocol,
    req: &Value,
) -> Option<String> {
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
    match protocol {
        InferenceProtocol::OpenAiChat => clean(req.get("reasoning_effort"))
            .or_else(|| clean(req.pointer("/reasoning/effort")))
            .or_else(|| clean(req.pointer("/output_config/effort"))),
        InferenceProtocol::OpenAiResponses => {
            clean(req.pointer("/reasoning/effort")).or_else(|| clean(req.get("reasoning_effort")))
        }
        InferenceProtocol::Anthropic => {
            if let Some(e) = clean(req.pointer("/output_config/effort")) {
                return Some(e);
            }
            let thinking = req.get("thinking")?;
            match thinking.get("type").and_then(Value::as_str) {
                Some("disabled") => Some("off".to_string()),
                Some("adaptive") => Some("auto".to_string()),
                Some("enabled") => thinking
                    .get("budget_tokens")
                    .and_then(Value::as_i64)
                    .and_then(format_budget)
                    .or_else(|| Some("auto".to_string())),
                _ => None,
            }
        }
        InferenceProtocol::Gemini => {
            let tc = req
                .pointer("/generationConfig/thinkingConfig")
                .or_else(|| req.pointer("/generationConfig/thinking_config"))
                .or_else(|| req.pointer("/generation_config/thinking_config"))?;
            if let Some(lvl) = clean(tc.get("thinkingLevel").or_else(|| tc.get("thinking_level"))) {
                return Some(lvl);
            }
            tc.get("thinkingBudget")
                .or_else(|| tc.get("thinking_budget"))
                .and_then(Value::as_i64)
                .and_then(format_budget)
        }
        InferenceProtocol::Embeddings
        | InferenceProtocol::Rerank
        | InferenceProtocol::SystemOne => None,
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

fn anthropic_has_forced_tool_choice(obj: &serde_json::Map<String, Value>) -> bool {
    let Some(tc) = obj.get("tool_choice") else {
        return false;
    };
    let raw_type = tc
        .as_object()
        .and_then(|m| m.get("type").and_then(Value::as_str))
        .or_else(|| tc.as_str());
    raw_type.is_some_and(|ty| {
        matches!(
            ty.trim().to_ascii_lowercase().as_str(),
            "any" | "tool" | "required"
        )
    })
}

/// Check whether the active tool-call loop at the tail of Anthropic `messages` contains an
/// `assistant` turn with `tool_use` whose content blocks do NOT start with `"thinking"` or
/// `"redacted_thinking"`.
fn anthropic_tail_tool_loop_missing_thinking(obj: &serde_json::Map<String, Value>) -> bool {
    let Some(messages) = obj.get("messages").and_then(Value::as_array) else {
        return false;
    };
    let mut idx = messages.len();
    while idx > 0 {
        let role = messages[idx - 1]
            .get("role")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if role == "user" {
            let end = idx;
            while idx > 0 && messages[idx - 1].get("role").and_then(Value::as_str) == Some("user") {
                idx -= 1;
            }
            let has_tool_result = messages[idx..end].iter().any(|m| {
                m.get("content")
                    .and_then(Value::as_array)
                    .is_some_and(|blocks| {
                        blocks
                            .iter()
                            .any(|b| b.get("type").and_then(Value::as_str) == Some("tool_result"))
                    })
            });
            if !has_tool_result {
                break;
            }
        } else if role == "assistant" {
            idx -= 1;
            let Some(blocks) = messages[idx].get("content").and_then(Value::as_array) else {
                break;
            };
            let has_tool_use = blocks.iter().any(|b| {
                matches!(
                    b.get("type").and_then(Value::as_str),
                    Some("tool_use" | "server_tool_use" | "mcp_tool_use")
                )
            });
            if !has_tool_use {
                break;
            }
            let starts_with_thinking = blocks.first().is_some_and(|first| {
                matches!(
                    first.get("type").and_then(Value::as_str),
                    Some("thinking" | "redacted_thinking")
                )
            });
            if !starts_with_thinking {
                return true;
            }
        } else {
            break;
        }
    }
    false
}

fn bare_model_lower_for_inject(model_id: &str) -> String {
    let mut s = model_id.trim().to_ascii_lowercase();
    if s.starts_with('[')
        && let Some(end) = s.find(']')
    {
        let tail = s[end + 1..].trim();
        if !tail.is_empty() {
            s = tail.to_string();
        }
    }
    s.rsplit_once('/')
        .map_or(s.as_str(), |(_, t)| t)
        .to_string()
}

fn legacy_budget_for_effort(eff: &str) -> u64 {
    match eff {
        "minimal" => 1_024,
        "low" => 4_096,
        "medium" => 10_000,
        "high" => 24_000,
        "xhigh" => 28_000,
        "max" => 31_999,
        _ => 10_000,
    }
}

fn is_responses_none_capable(model_id: &str) -> bool {
    if is_openai_adaptive_none_model(model_id) {
        return true;
    }
    let bare = bare_model_lower_for_inject(model_id);
    bare.starts_with("gpt-5.3-codex")
        || bare.starts_with("gpt-5.4-codex")
        || bare.starts_with("gpt-5.5-codex")
}

fn ensure_include_encrypted_reasoning(obj: &mut serde_json::Map<String, Value>) {
    let entry = obj
        .entry("include".to_string())
        .or_insert_with(|| json!([]));
    if !entry.is_array() {
        *entry = json!([]);
    }
    if let Some(arr) = entry.as_array_mut()
        && !arr
            .iter()
            .any(|v| v.as_str() == Some("reasoning.encrypted_content"))
    {
        arr.push(json!("reasoning.encrypted_content"));
    }
}

/// Inject a canonical reasoning effort level into an outbound JSON body formatted for `target_protocol`.
pub(super) fn inject_reasoning_effort(
    body: &mut Value,
    target_protocol: &str,
    model_id: &str,
    max_output: Option<u64>,
    effort: &str,
) {
    let Some(obj) = body.as_object_mut() else {
        return;
    };
    let eff = effort.trim().to_ascii_lowercase();
    if eff.is_empty() || eff == "default" {
        return;
    }
    let is_off = eff == "off" || eff == "none";
    let bare = bare_model_lower_for_inject(model_id);
    let proto = normalize_protocol(target_protocol);
    match proto.as_str() {
        "openai_chat" => {
            if bare.starts_with("glm-") {
                if is_off {
                    obj.remove("reasoning_effort");
                    if is_glm_always_thinking_model(model_id) {
                        obj.remove("thinking");
                    } else {
                        obj.insert("thinking".into(), json!({"type": "disabled"}));
                    }
                } else if is_glm_effort_model(model_id) {
                    obj.insert(
                        "thinking".into(),
                        json!({"type": "enabled", "clear_thinking": false}),
                    );
                    obj.insert("reasoning_effort".into(), json!(eff));
                } else {
                    obj.remove("reasoning_effort");
                    obj.insert("thinking".into(), json!({"type": "enabled"}));
                }
            } else if bare.starts_with("deepseek-") {
                let is_always =
                    bare.starts_with("deepseek-r1") || bare.starts_with("deepseek-reasoner");
                let is_effort =
                    bare.starts_with("deepseek-v4") || bare.starts_with("deepseek-flash");
                if is_off {
                    obj.remove("reasoning_effort");
                    if is_always || bare.ends_with("-chat") {
                        obj.remove("thinking");
                    } else {
                        obj.insert("thinking".into(), json!({"type": "disabled"}));
                    }
                } else {
                    obj.insert("thinking".into(), json!({"type": "enabled"}));
                    if is_effort {
                        obj.insert("reasoning_effort".into(), json!(eff));
                    } else {
                        obj.remove("reasoning_effort");
                    }
                }
            } else if bare.starts_with("qwen") || bare.starts_with("qwq") || bare.starts_with("qvq")
            {
                obj.remove("reasoning_effort");
                let stream = obj.get("stream").and_then(Value::as_bool).unwrap_or(false);
                if !stream || is_off {
                    obj.insert("enable_thinking".into(), json!(false));
                    obj.remove("thinking_budget");
                } else {
                    obj.insert("enable_thinking".into(), json!(true));
                    obj.insert(
                        "thinking_budget".into(),
                        json!(legacy_budget_for_effort(&eff)),
                    );
                }
            } else if bare.starts_with("gemini-") {
                obj.remove("reasoning_effort");
                let is_flash = bare.contains("flash");
                let tc = if is_off {
                    if is_gemini_3_or_newer(model_id) {
                        let lvl = if is_flash { "minimal" } else { "low" };
                        json!({"include_thoughts": false, "thinking_level": lvl})
                    } else if bare.contains("gemini-2.5-pro") {
                        json!({"include_thoughts": false, "thinking_budget": 128})
                    } else {
                        json!({"include_thoughts": false, "thinking_budget": 0})
                    }
                } else if is_gemini_3_or_newer(model_id) {
                    let lvl = match eff.as_str() {
                        "minimal" => {
                            if is_flash {
                                "minimal"
                            } else {
                                "low"
                            }
                        }
                        "low" => "low",
                        "medium" => "medium",
                        "xhigh" | "max" if is_gemini_4_xhigh_model(model_id) => "xhigh",
                        _ => "high",
                    };
                    json!({"include_thoughts": true, "thinking_level": lvl})
                } else {
                    let budget: i64 = match eff.as_str() {
                        "minimal" => 1024,
                        "low" => 4096,
                        "medium" => 8192,
                        "high" => 16384,
                        _ => 24576,
                    };
                    json!({"include_thoughts": true, "thinking_budget": budget})
                };
                let eb = obj
                    .entry("extra_body".to_string())
                    .or_insert_with(|| json!({}));
                if !eb.is_object() {
                    *eb = json!({});
                }
                if let Some(eb_obj) = eb.as_object_mut() {
                    let g = eb_obj
                        .entry("google".to_string())
                        .or_insert_with(|| json!({}));
                    if !g.is_object() {
                        *g = json!({});
                    }
                    if let Some(g_obj) = g.as_object_mut() {
                        g_obj.insert("thinking_config".into(), tc);
                    }
                }
            } else if bare.starts_with("kimi-") {
                let is_toggle = bare.starts_with("kimi-k2.5")
                    || bare.starts_with("kimi-k2-5")
                    || bare.starts_with("kimi-k2.6")
                    || bare.starts_with("kimi-k2-6")
                    || bare.starts_with("kimi-for-coding");
                let is_k3 = bare.starts_with("kimi-k3");
                if is_toggle {
                    obj.remove("reasoning_effort");
                    obj.insert(
                        "thinking".into(),
                        json!({"type": if is_off { "disabled" } else { "enabled" }}),
                    );
                } else if is_k3 {
                    if is_off {
                        obj.remove("reasoning_effort");
                        obj.insert("thinking".into(), json!({"type": "disabled"}));
                    } else {
                        obj.remove("thinking");
                        obj.insert("reasoning_effort".into(), json!(eff));
                    }
                } else {
                    obj.remove("reasoning_effort");
                }
            } else if is_off {
                if is_openai_adaptive_none_model(model_id) {
                    obj.insert("reasoning_effort".into(), json!("none"));
                } else {
                    obj.remove("reasoning_effort");
                }
            } else {
                obj.insert("reasoning_effort".into(), json!(eff));
            }
        }
        "openai_responses" => {
            if is_off {
                if is_responses_none_capable(model_id) {
                    let reasoning = obj
                        .entry("reasoning".to_string())
                        .or_insert_with(|| json!({}));
                    if !reasoning.is_object() {
                        *reasoning = json!({});
                    }
                    if let Some(r_obj) = reasoning.as_object_mut() {
                        r_obj.insert("effort".into(), json!("none"));
                    }
                } else {
                    obj.remove("reasoning");
                }
            } else {
                let reasoning = obj
                    .entry("reasoning".to_string())
                    .or_insert_with(|| json!({}));
                if !reasoning.is_object() {
                    *reasoning = json!({});
                }
                if let Some(r_obj) = reasoning.as_object_mut() {
                    r_obj.insert("effort".into(), json!(eff));
                    if !r_obj.contains_key("summary") {
                        r_obj.insert("summary".into(), json!("auto"));
                    }
                }
                ensure_include_encrypted_reasoning(obj);
            }
        }
        "anthropic" => {
            if is_off {
                if is_claude_sonnet_5_5_model(model_id) {
                    obj.insert("thinking".into(), json!({"type": "between_tools"}));
                    if let Some(oc) = obj.get_mut("output_config").and_then(Value::as_object_mut) {
                        oc.remove("effort");
                    }
                } else if is_claude_always_thinking_model(model_id) {
                    obj.remove("thinking");
                    let oc = obj
                        .entry("output_config".to_string())
                        .or_insert_with(|| json!({}));
                    if !oc.is_object() {
                        *oc = json!({});
                    }
                    if let Some(oc_obj) = oc.as_object_mut() {
                        oc_obj.insert("effort".into(), json!("low"));
                    }
                } else if is_glm_always_thinking_model(model_id)
                    || is_minimax_fixed_thinking_model(model_id)
                {
                    obj.remove("thinking");
                    if let Some(oc) = obj.get_mut("output_config").and_then(Value::as_object_mut) {
                        oc.remove("effort");
                    }
                } else {
                    obj.insert("thinking".into(), json!({"type": "disabled"}));
                    if let Some(oc) = obj.get_mut("output_config").and_then(Value::as_object_mut) {
                        oc.remove("effort");
                    }
                }
            } else {
                let adaptive = is_anthropic_adaptive_model(model_id);
                let glm_effort = is_glm_effort_model(model_id);
                let max_tokens_too_small = !adaptive
                    && !glm_effort
                    && obj
                        .get("max_tokens")
                        .filter(|v| !v.is_null())
                        .is_some_and(|v| {
                            v.as_u64().map_or_else(
                                || v.as_i64().is_some_and(|n| n <= 1024),
                                |n| n <= 1024,
                            )
                        });
                if anthropic_has_forced_tool_choice(obj)
                    || anthropic_tail_tool_loop_missing_thinking(obj)
                    || max_tokens_too_small
                {
                    return;
                }
                obj.remove("temperature");
                obj.remove("top_p");
                obj.remove("top_k");
                if adaptive {
                    let display = obj
                        .get("thinking")
                        .and_then(|t| t.get("display"))
                        .filter(|v| !v.is_null() && v.as_str().is_none_or(|s| !s.trim().is_empty()))
                        .cloned()
                        .unwrap_or_else(|| json!("summarized"));
                    obj.insert(
                        "thinking".into(),
                        json!({"type": "adaptive", "display": display}),
                    );
                    let effective_eff = if eff == "xhigh" && is_claude_4_6_model(model_id) {
                        "high"
                    } else {
                        eff.as_str()
                    };
                    let oc = obj
                        .entry("output_config".to_string())
                        .or_insert_with(|| json!({}));
                    if !oc.is_object() {
                        *oc = json!({});
                    }
                    if let Some(oc_obj) = oc.as_object_mut() {
                        oc_obj.insert("effort".into(), json!(effective_eff));
                    }
                } else if glm_effort {
                    obj.insert("thinking".into(), json!({"type": "enabled"}));
                    let glm_eff = match eff.as_str() {
                        "minimal" | "low" | "medium" => "low",
                        "high" | "xhigh" => "high",
                        "max" => "max",
                        _ => "high",
                    };
                    let oc = obj
                        .entry("output_config".to_string())
                        .or_insert_with(|| json!({}));
                    if !oc.is_object() {
                        *oc = json!({});
                    }
                    if let Some(oc_obj) = oc.as_object_mut() {
                        oc_obj.insert("effort".into(), json!(glm_eff));
                    }
                } else {
                    let body_max = obj.get("max_tokens").and_then(Value::as_u64);
                    let ceiling = max_output
                        .or(body_max)
                        .map(|m| m.saturating_sub(1))
                        .unwrap_or(31_999)
                        .clamp(1024, 31_999);
                    let mut budget = legacy_budget_for_effort(&eff).clamp(1024, ceiling);
                    if let Some(mt) = body_max
                        && mt > 1024
                    {
                        budget = budget.min(mt - 1).max(1024);
                    }
                    obj.insert(
                        "thinking".into(),
                        json!({"type": "enabled", "budget_tokens": budget}),
                    );
                }
            }
        }
        "gemini" => {
            let is_flash = bare.contains("flash");
            let gen_cfg = obj
                .entry("generationConfig".to_string())
                .or_insert_with(|| json!({}));
            if !gen_cfg.is_object() {
                *gen_cfg = json!({});
            }
            if let Some(gc_obj) = gen_cfg.as_object_mut() {
                let tc = gc_obj
                    .entry("thinkingConfig".to_string())
                    .or_insert_with(|| json!({}));
                if !tc.is_object() {
                    *tc = json!({});
                }
                if let Some(tc_obj) = tc.as_object_mut() {
                    if is_off {
                        if is_gemini_3_or_newer(model_id) {
                            let lvl = if is_flash { "minimal" } else { "low" };
                            tc_obj.remove("thinkingBudget");
                            tc_obj.insert("thinkingLevel".into(), json!(lvl));
                            tc_obj.insert("includeThoughts".into(), json!(false));
                        } else {
                            let off_budget: i64 = if bare.contains("gemini-2.5-pro") {
                                128
                            } else {
                                0
                            };
                            tc_obj.remove("thinkingLevel");
                            tc_obj.insert("thinkingBudget".into(), json!(off_budget));
                            tc_obj.insert("includeThoughts".into(), json!(false));
                        }
                    } else if is_gemini_3_or_newer(model_id) {
                        let lvl = match eff.as_str() {
                            "minimal" => {
                                if is_flash {
                                    "minimal"
                                } else {
                                    "low"
                                }
                            }
                            "low" => "low",
                            "medium" => "medium",
                            "xhigh" | "max" if is_gemini_4_xhigh_model(model_id) => "xhigh",
                            _ => "high",
                        };
                        tc_obj.remove("thinkingBudget");
                        tc_obj.insert("thinkingLevel".into(), json!(lvl));
                        tc_obj.insert("includeThoughts".into(), json!(true));
                    } else {
                        let budget: i64 = match eff.as_str() {
                            "minimal" => 1024,
                            "low" => 4096,
                            "medium" => 8192,
                            "high" => 16384,
                            _ => 24576,
                        };
                        tc_obj.remove("thinkingLevel");
                        tc_obj.insert("thinkingBudget".into(), json!(budget));
                        tc_obj.insert("includeThoughts".into(), json!(true));
                    }
                }
            }
        }
        _ => {}
    }
}

/// Clamp outbound token limit fields (`max_tokens`, `max_completion_tokens`, `max_output_tokens`,
/// `generationConfig.maxOutputTokens`) via `min(requested, real_limit)` ("谁小为准"), and enforce
/// thinking budget invariants (`budget_tokens < max_tokens`, `thinkingBudget < maxOutputTokens`)
/// universally across all providers and models. Returns `true` if `body` was modified.
pub(super) fn clamp_request_token_limits(
    target_protocol: &str,
    body: &mut Value,
    model_max_output: Option<u64>,
    effective_context_cap: Option<u64>,
) -> bool {
    let Some(obj) = body.as_object_mut() else {
        return false;
    };
    let effective_output_cap = match (model_max_output, effective_context_cap) {
        (Some(o), Some(c)) if o > 0 && c > 0 => Some(o.min(c)),
        (Some(o), _) if o > 0 => Some(o),
        (_, Some(c)) if c > 0 => Some(c),
        _ => None,
    };
    let mut changed = false;
    let clamp_u64 =
        |map: &mut serde_json::Map<String, Value>, key: &str, cap: u64, changed: &mut bool| {
            if let Some(cur) = map.get(key).and_then(Value::as_u64)
                && cur > cap
            {
                map.insert(key.to_string(), json!(cap));
                *changed = true;
            }
        };
    let proto = normalize_protocol(target_protocol);
    match proto.as_str() {
        "openai_chat" => {
            if let Some(cap) = effective_output_cap {
                clamp_u64(obj, "max_tokens", cap, &mut changed);
                clamp_u64(obj, "max_completion_tokens", cap, &mut changed);
            }
            let body_max = obj
                .get("max_completion_tokens")
                .or_else(|| obj.get("max_tokens"))
                .and_then(Value::as_u64);
            if let Some(mt) = body_max
                && let Some(tb) = obj.get("thinking_budget").and_then(Value::as_u64)
                && tb > 0
                && tb >= mt
            {
                obj.insert("thinking_budget".into(), json!(mt.saturating_sub(1).max(1)));
                changed = true;
            }
        }
        "openai_responses" => {
            if let Some(cap) = effective_output_cap {
                clamp_u64(obj, "max_output_tokens", cap, &mut changed);
            }
        }
        "anthropic" => {
            if let Some(cap) = effective_output_cap {
                clamp_u64(obj, "max_tokens", cap, &mut changed);
            }
            if let Some(mt) = obj.get("max_tokens").and_then(Value::as_u64)
                && let Some(thinking) = obj.get("thinking").and_then(Value::as_object)
                && thinking.get("type").and_then(Value::as_str) == Some("enabled")
                && let Some(budget) = thinking.get("budget_tokens").and_then(Value::as_u64)
            {
                if mt <= 1024 {
                    obj.remove("thinking");
                    changed = true;
                } else if budget >= mt {
                    let clamped_budget = (mt - 1).max(1024);
                    if let Some(t_obj) = obj.get_mut("thinking").and_then(Value::as_object_mut) {
                        t_obj.insert("budget_tokens".into(), json!(clamped_budget));
                        changed = true;
                    }
                }
            }
        }
        "gemini" => {
            let gc_key = if obj.contains_key("generationConfig") {
                Some("generationConfig")
            } else if obj.contains_key("generation_config") {
                Some("generation_config")
            } else {
                None
            };
            if let Some(gk) = gc_key
                && let Some(gc) = obj.get_mut(gk).and_then(Value::as_object_mut)
            {
                if let Some(cap) = effective_output_cap {
                    clamp_u64(gc, "maxOutputTokens", cap, &mut changed);
                    clamp_u64(gc, "max_output_tokens", cap, &mut changed);
                }
                let body_max = gc
                    .get("maxOutputTokens")
                    .or_else(|| gc.get("max_output_tokens"))
                    .and_then(Value::as_u64);
                let tc_key = if gc.contains_key("thinkingConfig") {
                    Some("thinkingConfig")
                } else if gc.contains_key("thinking_config") {
                    Some("thinking_config")
                } else {
                    None
                };
                if let Some(mt) = body_max
                    && let Some(tk) = tc_key
                    && let Some(tc) = gc.get_mut(tk).and_then(Value::as_object_mut)
                {
                    for key in ["thinkingBudget", "thinking_budget"] {
                        if let Some(b) = tc.get(key).and_then(Value::as_i64)
                            && b > 0
                            && (b as u64) >= mt
                        {
                            let clamped = if mt <= 128 { 0 } else { (mt - 1) as i64 };
                            tc.insert(key.to_string(), json!(clamped));
                            changed = true;
                        }
                    }
                }
            }
        }
        _ => {}
    }
    changed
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

/// Inspect an upstream HTTP 400 body to detect an effort-level refusal and extract the supported
/// canonical effort values named in the error message (Magpie `effort_clamp.go` Tier 4 pattern).
pub(super) fn parse_effort_refusal_accepted(body: &[u8], sent_effort: &str) -> Option<Vec<String>> {
    let text = std::str::from_utf8(body).ok()?;
    let lower = text.to_ascii_lowercase();
    let mentions_effort = lower.contains("effort")
        || lower.contains("reasoning")
        || lower.contains("thinking_level")
        || lower.contains("thinkinglevel")
        || lower.contains("thinking");
    if !mentions_effort {
        return None;
    }
    let sent = sent_effort.trim().to_ascii_lowercase();
    // Focus on the clause after keywords like "supported", "allowed", "valid", "one of", "expected",
    // falling back to the full error text if none of those markers appear.
    let search_slice = [
        "must be one of",
        "one of",
        "supported values",
        "allowed values",
        "valid values",
        "supported",
        "allowed",
        "expected",
    ]
    .iter()
    .find_map(|marker| lower.find(marker).map(|idx| &lower[idx + marker.len()..]))
    .unwrap_or(&lower);

    let mut found = Vec::new();
    for token in search_slice.split(|c: char| !c.is_ascii_alphanumeric()) {
        if token.is_empty() || token == sent {
            continue;
        }
        if EFFORT_ORDER.contains(&token) {
            found.push(token.to_string());
        }
    }
    let normalized = normalize_effort_list(&found);
    (!normalized.is_empty()).then_some(normalized)
}
