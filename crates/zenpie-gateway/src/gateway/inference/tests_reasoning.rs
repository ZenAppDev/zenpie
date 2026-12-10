//! 四协议推理强度注入、400 拒绝自适应钳制、未配置候选拦截与对等节点转发头测试。

use std::collections::{BTreeMap, BTreeSet};

use axum::http::{HeaderMap, HeaderValue};
use serde_json::json;

use super::InferenceProtocol;
use super::catalog::{CandidateOriginCheck, is_unconfigured_provider_candidate};
use super::reasoning::{
    extract_inbound_reasoning_effort, inject_reasoning_effort, parse_effort_refusal_accepted,
    should_skip_post_translation_effort,
};
use super::route_resolve::resolve_peer_forward_headers;
use crate::gateway::pipeline::b64;
use crate::gateway::provider_models::clamp_effort;

#[test]
fn four_protocol_reasoning_effort_parse_inject_and_http_400_clamp() {
    // Inbound parsing across all 4 protocols
    assert_eq!(
        extract_inbound_reasoning_effort(
            InferenceProtocol::OpenAiChat,
            &json!({"model": "gpt-5", "reasoning_effort": "XHigh"})
        )
        .as_deref(),
        Some("xhigh")
    );
    assert_eq!(
        extract_inbound_reasoning_effort(
            InferenceProtocol::OpenAiResponses,
            &json!({"model": "o3", "reasoning": {"effort": "high"}})
        )
        .as_deref(),
        Some("high")
    );
    assert_eq!(
        extract_inbound_reasoning_effort(
            InferenceProtocol::Anthropic,
            &json!({"thinking": {"type": "adaptive"}, "output_config": {"effort": "max"}})
        )
        .as_deref(),
        Some("max")
    );
    assert_eq!(
        extract_inbound_reasoning_effort(
            InferenceProtocol::Anthropic,
            &json!({"thinking": {"type": "enabled", "budget_tokens": 16000}})
        )
        .as_deref(),
        Some("budget:16k")
    );
    assert_eq!(
        extract_inbound_reasoning_effort(
            InferenceProtocol::Anthropic,
            &json!({"thinking": {"type": "disabled"}})
        )
        .as_deref(),
        Some("off")
    );
    assert_eq!(
        extract_inbound_reasoning_effort(
            InferenceProtocol::Gemini,
            &json!({"generationConfig": {"thinkingConfig": {"thinkingLevel": "HIGH"}}})
        )
        .as_deref(),
        Some("high")
    );
    assert_eq!(
        extract_inbound_reasoning_effort(
            InferenceProtocol::Gemini,
            &json!({"generationConfig": {"thinkingConfig": {"thinkingBudget": 0}}})
        )
        .as_deref(),
        Some("off")
    );

    // Wire injection per target protocol
    let mut oai_chat = json!({"model": "gpt-5", "messages": []});
    inject_reasoning_effort(&mut oai_chat, "openai_chat", "gpt-5", None, "high");
    assert_eq!(oai_chat["reasoning_effort"], "high");

    let mut oai_resp = json!({"model": "gpt-5", "input": "hi"});
    inject_reasoning_effort(&mut oai_resp, "openai_responses", "gpt-5", None, "xhigh");
    assert_eq!(oai_resp["reasoning"]["effort"], "xhigh");
    assert_eq!(oai_resp["reasoning"]["summary"], "auto");
    assert_eq!(oai_resp["include"], json!(["reasoning.encrypted_content"]));

    // Fixed-reasoning Responses models must omit reasoning on off/none rather than sending invalid "none".
    let mut o3_resp_off = json!({"model": "o3", "input": "hi", "reasoning": {"effort": "high"}});
    inject_reasoning_effort(&mut o3_resp_off, "openai_responses", "o3", None, "off");
    assert!(o3_resp_off.get("reasoning").is_none());

    // Legacy Anthropic budget_tokens must produce distinct tiers for low < medium < high < xhigh < max.
    let mut ant_med = json!({"model": "claude-3-7-sonnet", "max_tokens": 64_000});
    let mut ant_high = json!({"model": "claude-3-7-sonnet", "max_tokens": 64_000});
    let mut ant_xhigh = json!({"model": "claude-3-7-sonnet", "max_tokens": 64_000});
    inject_reasoning_effort(
        &mut ant_med,
        "anthropic",
        "claude-3-7-sonnet",
        Some(64_000),
        "medium",
    );
    inject_reasoning_effort(
        &mut ant_high,
        "anthropic",
        "claude-3-7-sonnet",
        Some(64_000),
        "high",
    );
    inject_reasoning_effort(
        &mut ant_xhigh,
        "anthropic",
        "claude-3-7-sonnet",
        Some(64_000),
        "xhigh",
    );
    assert_eq!(ant_med["thinking"]["budget_tokens"], 10_000);
    assert_eq!(ant_high["thinking"]["budget_tokens"], 24_000);
    assert_eq!(ant_xhigh["thinking"]["budget_tokens"], 28_000);

    // Anthropic GLM 5.3 uses enabled + output_config.effort (not adaptive) and omits disabled on off.
    let mut ant_glm = json!({"model": "z-ai/glm-5.3", "max_tokens": 8192});
    inject_reasoning_effort(&mut ant_glm, "anthropic", "z-ai/glm-5.3", None, "max");
    assert_eq!(ant_glm["thinking"], json!({"type": "enabled"}));
    assert_eq!(ant_glm["output_config"]["effort"], "max");
    inject_reasoning_effort(&mut ant_glm, "anthropic", "z-ai/glm-5.3", None, "off");
    assert!(ant_glm.get("thinking").is_none());

    // Claude Sonnet 5.5 uses between_tools on off; Claude Opus 5.5 omits thinking and drops effort to low.
    let mut ant_s55 = json!({"model": "claude-sonnet-5-5", "max_tokens": 8192});
    inject_reasoning_effort(&mut ant_s55, "anthropic", "claude-sonnet-5-5", None, "off");
    assert_eq!(ant_s55["thinking"]["type"], "between_tools");
    let mut ant_o55 =
        json!({"model": "claude-opus-5-5", "max_tokens": 8192, "thinking": {"type": "adaptive"}});
    inject_reasoning_effort(&mut ant_o55, "anthropic", "claude-opus-5-5", None, "off");
    assert!(ant_o55.get("thinking").is_none());
    assert_eq!(ant_o55["output_config"]["effort"], "low");

    // Gemini 4 Neon preserves xhigh; Gemini 3 Pro off uses low (not minimal); Gemini 2.5 Pro off uses 128.
    let mut gem4_neon = json!({"contents": []});
    inject_reasoning_effort(
        &mut gem4_neon,
        "gemini",
        "google/gemini-4-neon",
        None,
        "xhigh",
    );
    assert_eq!(
        gem4_neon["generationConfig"]["thinkingConfig"]["thinkingLevel"],
        "xhigh"
    );
    let mut gem3_off = json!({"contents": []});
    inject_reasoning_effort(&mut gem3_off, "gemini", "gemini-3-pro", None, "off");
    assert_eq!(
        gem3_off["generationConfig"]["thinkingConfig"]["thinkingLevel"],
        "low"
    );
    assert_eq!(
        gem3_off["generationConfig"]["thinkingConfig"]["includeThoughts"],
        false
    );
    let mut gem25_off = json!({"contents": []});
    inject_reasoning_effort(&mut gem25_off, "gemini", "gemini-2.5-pro", None, "off");
    assert_eq!(
        gem25_off["generationConfig"]["thinkingConfig"]["thinkingBudget"],
        128
    );
    assert_eq!(
        gem25_off["generationConfig"]["thinkingConfig"]["includeThoughts"],
        false
    );

    // OpenAI Chat vendor-aware injection: GLM 5.3 enabled+clear_thinking+effort, Gemini 4 Neon extra_body.
    let mut chat_glm = json!({"model": "z-ai/glm-5.3", "messages": []});
    inject_reasoning_effort(&mut chat_glm, "openai_chat", "z-ai/glm-5.3", None, "max");
    assert_eq!(
        chat_glm["thinking"],
        json!({"type": "enabled", "clear_thinking": false})
    );
    assert_eq!(chat_glm["reasoning_effort"], "max");
    let mut chat_gem = json!({"model": "google/gemini-4-neon", "messages": []});
    inject_reasoning_effort(
        &mut chat_gem,
        "openai_chat",
        "google/gemini-4-neon",
        None,
        "xhigh",
    );
    assert!(chat_gem.get("reasoning_effort").is_none());
    assert_eq!(
        chat_gem["extra_body"]["google"]["thinking_config"]["thinking_level"],
        "xhigh"
    );

    let mut ant_adapt = json!({"model": "claude-sonnet-4-6", "max_tokens": 8192});
    inject_reasoning_effort(
        &mut ant_adapt,
        "anthropic",
        "claude-sonnet-4-6",
        Some(64_000),
        "high",
    );
    assert_eq!(ant_adapt["thinking"]["type"], "adaptive");
    assert_eq!(ant_adapt["output_config"]["effort"], "high");

    let mut ant_legacy = json!({"model": "claude-3-7-sonnet", "max_tokens": 8192});
    inject_reasoning_effort(
        &mut ant_legacy,
        "anthropic",
        "claude-3-7-sonnet",
        Some(64_000),
        "max",
    );
    assert_eq!(ant_legacy["thinking"]["type"], "enabled");
    // Budget must stay strictly below body max_tokens (8192 -> 8191)
    assert_eq!(ant_legacy["thinking"]["budget_tokens"], 8191);

    let mut ant_off = json!({"model": "claude-sonnet-4-6", "output_config": {"effort": "high"}});
    inject_reasoning_effort(&mut ant_off, "anthropic", "claude-sonnet-4-6", None, "off");
    assert_eq!(ant_off["thinking"]["type"], "disabled");
    assert!(ant_off["output_config"].get("effort").is_none());

    let mut gem3 = json!({"contents": []});
    inject_reasoning_effort(&mut gem3, "gemini", "gemini-3-pro", None, "xhigh");
    assert_eq!(
        gem3["generationConfig"]["thinkingConfig"]["thinkingLevel"],
        "high"
    );
    assert_eq!(
        gem3["generationConfig"]["thinkingConfig"]["includeThoughts"],
        true
    );

    let mut gem2 = json!({"contents": []});
    inject_reasoning_effort(&mut gem2, "gemini", "gemini-2.5-pro", None, "high");
    assert_eq!(
        gem2["generationConfig"]["thinkingConfig"]["thinkingBudget"],
        16384
    );

    // Tier 4 HTTP 400 effort-refusal parsing
    let refusal = br#"{"error":{"message":"Invalid reasoning_effort 'xhigh'. Supported values are: low, medium, high"}}"#;
    let accepted = parse_effort_refusal_accepted(refusal, "xhigh").expect("parsed refusal");
    assert_eq!(accepted, vec!["low", "medium", "high"]);
    assert_eq!(clamp_effort("xhigh", &accepted).as_deref(), Some("high"));

    // Non-effort 400 error MUST NOT trigger effort clamping
    let unrelated = br#"{"error":{"message":"Invalid max_tokens value, must be low or high"}}"#;
    assert_eq!(parse_effort_refusal_accepted(unrelated, "xhigh"), None);
}

#[test]
fn unconfigured_provider_candidate_guard_excludes_siblings_and_legacy_bare_routes() {
    let mut cfg = zenpie_core::config::GatewayConfig::default();
    let master = zenpie_core::crypto::MasterKey::generate().expect("master key");
    cfg.add_pool_key(
        &master,
        "provider-glm",
        "glm-bigmodel-coding",
        zenpie_core::config::NewPoolKey {
            label: "coding",
            secret: "sk-coding",
            weight: 1,
            priority: 0,
        },
    )
    .expect("add key");
    let active_plugins =
        BTreeSet::from(["provider-glm".to_string(), "provider-copilot".to_string()]);
    let empty_pm = zenpie_api::ProviderModelsResponse::default();

    // Configured variant is allowed.
    assert!(!is_unconfigured_provider_candidate(
        &cfg,
        &active_plugins,
        &empty_pm,
        CandidateOriginCheck {
            plugin: "provider-glm",
            provider: "glm-bigmodel-coding",
            pool: "glm-bigmodel-coding",
            auto_discovered: true,
            route_name: "glm-5.4",
            up_model: "glm-5.4",
        },
    ));
    // Unconfigured sibling variant (Pay-As-You-Go) is ALWAYS excluded, even on manual routes.
    assert!(is_unconfigured_provider_candidate(
        &cfg,
        &active_plugins,
        &empty_pm,
        CandidateOriginCheck {
            plugin: "provider-glm",
            provider: "glm-bigmodel",
            pool: "glm-bigmodel",
            auto_discovered: false,
            route_name: "my-glm",
            up_model: "glm-5.4",
        },
    ));
    // Legacy pre-auto_discovered bare model route (`route_name == up_model`) without keys is excluded.
    assert!(is_unconfigured_provider_candidate(
        &cfg,
        &active_plugins,
        &empty_pm,
        CandidateOriginCheck {
            plugin: "provider-copilot",
            provider: "copilot",
            pool: "copilot",
            auto_discovered: false,
            route_name: "gpt-4o",
            up_model: "gpt-4o",
        },
    ));
    // Manual pre-login alias (`route_name != up_model`, `auto_discovered == false`, no sibling keys)
    // stays visible (preserves pre-OAuth manual alias compatibility).
    assert!(!is_unconfigured_provider_candidate(
        &cfg,
        &active_plugins,
        &empty_pm,
        CandidateOriginCheck {
            plugin: "provider-copilot",
            provider: "copilot",
            pool: "copilot",
            auto_discovered: false,
            route_name: "copilot",
            up_model: "gpt-4o",
        },
    ));
}

#[test]
fn post_translation_safety_warnings_block_enabling_effort_override() {
    for code in [
        "disabled:thinking_with_forced_tool_choice",
        "disabled:thinking_missing_history_signature",
        "disabled:thinking_max_tokens_too_small",
        "disabled:thinking_missing_history_signature: assistant turn 2",
    ] {
        let warnings = vec!["dropped:cache_control".to_string(), code.to_string()];
        for enabling in ["minimal", "low", "medium", "high", "xhigh", "max", "auto"] {
            assert!(
                should_skip_post_translation_effort(&warnings, enabling),
                "warning `{code}` must block enabling effort `{enabling}`"
            );
        }
        for disabling in ["off", "none", "default", ""] {
            assert!(
                !should_skip_post_translation_effort(&warnings, disabling),
                "warning `{code}` must not block non-enabling effort `{disabling}`"
            );
        }
    }
    let benign = vec!["dropped:cache_control".to_string()];
    assert!(!should_skip_post_translation_effort(&benign, "high"));
}

#[test]
fn inject_reasoning_effort_hardens_anthropic_safety_sampling_and_adaptive_claude() {
    // 1) Forced tool_choice (`any` / `tool`) skips enabling thinking and preserves temperature
    for tc in [
        json!({"type": "any"}),
        json!({"type": "tool", "name": "bash"}),
    ] {
        let mut body = json!({
            "model": "claude-sonnet-4-6",
            "max_tokens": 8192,
            "temperature": 0.2,
            "tool_choice": tc,
            "messages": [{"role": "user", "content": "run tool"}]
        });
        inject_reasoning_effort(&mut body, "anthropic", "claude-sonnet-4-6", None, "high");
        assert!(
            body.get("thinking").is_none(),
            "must not enable thinking when tool_choice forces tool use"
        );
        assert_eq!(body["temperature"], 0.2);
    }

    // `tool_choice: auto` allows enabling thinking and strips sampling parameters
    let mut auto_tc = json!({
        "model": "claude-sonnet-4-6",
        "max_tokens": 8192,
        "temperature": 0.7,
        "top_p": 0.9,
        "top_k": 40,
        "tool_choice": {"type": "auto"},
        "messages": [{"role": "user", "content": "hi"}]
    });
    inject_reasoning_effort(
        &mut auto_tc,
        "anthropic",
        "claude-sonnet-4-6",
        None,
        "xhigh",
    );
    assert_eq!(
        auto_tc["thinking"],
        json!({"type": "adaptive", "display": "summarized"})
    );
    // Claude 4.6 clamps `xhigh` -> `high`
    assert_eq!(auto_tc["output_config"]["effort"], "high");
    assert!(auto_tc.get("temperature").is_none());
    assert!(auto_tc.get("top_p").is_none());
    assert!(auto_tc.get("top_k").is_none());

    // Dot-versioned Claude 4.6 also clamps `xhigh` -> `high`, while preserving existing `thinking.display`
    let mut dot_46 = json!({
        "model": "claude-opus-4.6",
        "thinking": {"type": "adaptive", "display": "omitted"},
        "temperature": 0.5
    });
    inject_reasoning_effort(&mut dot_46, "anthropic", "claude-opus-4.6", None, "xhigh");
    assert_eq!(
        dot_46["thinking"],
        json!({"type": "adaptive", "display": "omitted"})
    );
    assert_eq!(dot_46["output_config"]["effort"], "high");
    assert!(dot_46.get("temperature").is_none());

    // Claude 4.7+ preserves `xhigh`
    let mut c47 = json!({"model": "claude-opus-4-7", "temperature": 1.0});
    inject_reasoning_effort(&mut c47, "anthropic", "claude-opus-4-7", None, "xhigh");
    assert_eq!(
        c47["thinking"],
        json!({"type": "adaptive", "display": "summarized"})
    );
    assert_eq!(c47["output_config"]["effort"], "xhigh");
    assert!(c47.get("temperature").is_none());

    // 2) Active tail tool-call loop with `tool_use` not starting with `thinking` / `redacted_thinking`
    let mut unsigned_loop = json!({
        "model": "claude-sonnet-4-6",
        "temperature": 0.2,
        "messages": [
            {"role": "user", "content": "list files"},
            {"role": "assistant", "content": [
                {"type": "text", "text": "Checking..."},
                {"type": "tool_use", "id": "toolu_1", "name": "ls", "input": {}}
            ]},
            {"role": "user", "content": [
                {"type": "tool_result", "tool_use_id": "toolu_1", "content": "a.rs"}
            ]}
        ]
    });
    inject_reasoning_effort(
        &mut unsigned_loop,
        "anthropic",
        "claude-sonnet-4-6",
        None,
        "high",
    );
    assert!(
        unsigned_loop.get("thinking").is_none(),
        "must skip enabling thinking when active tool loop assistant turn lacks leading thinking block"
    );
    assert_eq!(unsigned_loop["temperature"], 0.2);

    // Active tail tool-call loop starting with `redacted_thinking` is valid -> enables thinking
    let mut signed_loop = json!({
        "model": "claude-sonnet-4-6",
        "temperature": 0.2,
        "messages": [
            {"role": "user", "content": "list files"},
            {"role": "assistant", "content": [
                {"type": "redacted_thinking", "data": "enc_blob"},
                {"type": "tool_use", "id": "toolu_1", "name": "ls", "input": {}}
            ]},
            {"role": "user", "content": [
                {"type": "tool_result", "tool_use_id": "toolu_1", "content": "a.rs"}
            ]}
        ]
    });
    inject_reasoning_effort(
        &mut signed_loop,
        "anthropic",
        "claude-sonnet-4-6",
        None,
        "high",
    );
    assert_eq!(signed_loop["thinking"]["type"], "adaptive");
    assert!(signed_loop.get("temperature").is_none());

    // Earlier closed tool loop without thinking followed by a new user turn DOES allow thinking
    let mut new_turn = json!({
        "model": "claude-sonnet-4-6",
        "temperature": 0.3,
        "messages": [
            {"role": "user", "content": "list files"},
            {"role": "assistant", "content": [
                {"type": "tool_use", "id": "toolu_1", "name": "ls", "input": {}}
            ]},
            {"role": "user", "content": [
                {"type": "tool_result", "tool_use_id": "toolu_1", "content": "a.rs"}
            ]},
            {"role": "assistant", "content": "Found a.rs."},
            {"role": "user", "content": "Now explain it deeply"}
        ]
    });
    inject_reasoning_effort(
        &mut new_turn,
        "anthropic",
        "claude-sonnet-4-6",
        None,
        "high",
    );
    assert_eq!(new_turn["thinking"]["type"], "adaptive");
    assert!(new_turn.get("temperature").is_none());

    // 3) Non-adaptive budget model with explicit `max_tokens <= 1024` skips enabling thinking
    for small_max in [512, 1024] {
        let mut small_budget = json!({
            "model": "claude-sonnet-4-5",
            "max_tokens": small_max,
            "temperature": 0.4,
            "messages": [{"role": "user", "content": "short"}]
        });
        inject_reasoning_effort(
            &mut small_budget,
            "anthropic",
            "claude-sonnet-4-5",
            Some(64_000),
            "high",
        );
        assert!(
            small_budget.get("thinking").is_none(),
            "non-adaptive model with max_tokens={small_max} must skip enabling thinking"
        );
        assert_eq!(small_budget["temperature"], 0.4);
    }

    // Non-adaptive budget model with `max_tokens > 1024` enables thinking and removes sampling params
    let mut valid_budget = json!({
        "model": "claude-sonnet-4-5",
        "max_tokens": 4096,
        "temperature": 0.4,
        "top_p": 0.95,
        "top_k": 20
    });
    inject_reasoning_effort(
        &mut valid_budget,
        "anthropic",
        "claude-sonnet-4-5",
        Some(64_000),
        "high",
    );
    assert_eq!(valid_budget["thinking"]["type"], "enabled");
    assert!(
        valid_budget["thinking"]["budget_tokens"]
            .as_u64()
            .expect("budget_tokens")
            < 4096
    );
    assert!(valid_budget.get("temperature").is_none());
    assert!(valid_budget.get("top_p").is_none());
    assert!(valid_budget.get("top_k").is_none());
}

#[test]
fn inject_reasoning_effort_openai_chat_off_only_sends_none_for_adaptive_openai_models() {
    for adaptive in [
        "gpt-5.1",
        "gpt-5.2-mini",
        "gpt-5.3",
        "gpt-6",
        "openai/gpt-5.2",
    ] {
        let mut body = json!({"model": adaptive, "messages": []});
        inject_reasoning_effort(&mut body, "openai_chat", adaptive, None, "off");
        assert_eq!(
            body["reasoning_effort"], "none",
            "`{adaptive}` should receive reasoning_effort=none"
        );
    }

    for incompatible in [
        "gpt-5",
        "gpt-5.1-codex",
        "gpt-5.2-pro",
        "gpt-5.1-chat-latest",
        "o1",
        "o3",
        "o4-mini",
        "deepseek-reasoner",
        "deepseek-chat",
        "glm-5",
        "qwen3-max",
        "MiniMax-M2.5",
        "kimi-k2.5",
        "mistral-large",
        "grok-3",
    ] {
        let mut body = json!({"model": incompatible, "messages": []});
        inject_reasoning_effort(&mut body, "openai_chat", incompatible, None, "off");
        assert!(
            body.get("reasoning_effort").is_none(),
            "`{incompatible}` must omit reasoning_effort=none"
        );
        inject_reasoning_effort(&mut body, "openai_chat", incompatible, None, "none");
        assert!(
            body.get("reasoning_effort").is_none(),
            "`{incompatible}` must omit explicit none effort"
        );
    }
}

#[test]
fn peer_forward_headers_use_translated_headers_when_present_and_fallback_when_none() {
    let mut inbound = HeaderMap::new();
    inbound.insert("user-agent", HeaderValue::from_static("codex-cli/0.1"));
    inbound.insert("openai-beta", HeaderValue::from_static("assistants=v2"));
    inbound.insert(
        "anthropic-beta",
        HeaderValue::from_static("prompt-caching-2024-07-31"),
    );
    inbound.insert("authorization", HeaderValue::from_static("Bearer zpk_in"));
    inbound.insert("x-zenpie-via", HeaderValue::from_static("forged_node"));
    inbound.insert("content-type", HeaderValue::from_static("application/json"));

    // Translated path: `translate-request` stripped `openai-beta` / `anthropic-beta` and added `anthropic-version`,
    // plus we test defense-in-depth stripping if a plugin emitted hop/auth/x-zenpie-* headers.
    let translated_wire = vec![
        json!({"name": "user-agent", "value": b64(b"codex-cli/0.1")}),
        json!({"name": "anthropic-version", "value": b64(b"2023-06-01")}),
        json!({"name": "authorization", "value": b64(b"Bearer leaked")}),
        json!({"name": "x-api-key", "value": b64(b"leaked")}),
        json!({"name": "host", "value": b64(b"evil.example")}),
        json!({"name": "x-zenpie-hops-remaining", "value": b64(b"9")}),
        json!({"name": "content-type", "value": b64(b"application/json")}),
    ];
    let resolved = resolve_peer_forward_headers(&inbound, Some(&translated_wire));
    let map: BTreeMap<String, String> = resolved
        .into_iter()
        .map(|(k, v)| {
            (
                k.as_str().to_string(),
                v.to_str().expect("ascii header").to_string(),
            )
        })
        .collect();
    assert_eq!(
        map.get("anthropic-version").map(String::as_str),
        Some("2023-06-01")
    );
    assert_eq!(
        map.get("user-agent").map(String::as_str),
        Some("codex-cli/0.1")
    );
    assert!(
        !map.contains_key("openai-beta"),
        "must not leak stripped source header"
    );
    assert!(
        !map.contains_key("anthropic-beta"),
        "must not leak stripped source header"
    );
    assert!(!map.contains_key("authorization"));
    assert!(!map.contains_key("x-api-key"));
    assert!(!map.contains_key("host"));
    assert!(!map.contains_key("x-zenpie-hops-remaining"));
    assert!(!map.contains_key("content-type"));

    // Untranslated passthrough fallback: forwards sanitized inbound headers
    let passthrough = resolve_peer_forward_headers(&inbound, None);
    let pt_map: BTreeMap<String, String> = passthrough
        .into_iter()
        .map(|(k, v)| {
            (
                k.as_str().to_string(),
                v.to_str().expect("ascii header").to_string(),
            )
        })
        .collect();
    assert_eq!(
        pt_map.get("user-agent").map(String::as_str),
        Some("codex-cli/0.1")
    );
    assert_eq!(
        pt_map.get("openai-beta").map(String::as_str),
        Some("assistants=v2")
    );
    assert!(!pt_map.contains_key("authorization"));
    assert!(!pt_map.contains_key("x-zenpie-via"));
    assert!(!pt_map.contains_key("content-type"));
}
