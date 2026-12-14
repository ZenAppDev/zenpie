//! `Slot::Protocol` 推理元信息探测、400 拒绝钳制委托、未配置候选拦截与对等节点转发头测试。

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use axum::body::Bytes;
use axum::http::{HeaderMap, HeaderValue};
use serde_json::{Value, json};
use zenpie_host::Slot;
use zenpie_host::bus::{BoxFuture, BusError, CallContext, SlotHandler};

use super::InboundProtocol;
use super::catalog::{CandidateOriginCheck, is_unconfigured_provider_candidate};
use super::reasoning::{
    body_mentions_reasoning, inspect_inbound, parse_effort_refusal_accepted,
    should_skip_post_translation_effort,
};
use super::route_resolve::resolve_peer_forward_headers;
use super::tests_decision::make_shared;
use crate::gateway::pipeline::b64;
use crate::gateway::provider_models::clamp_effort;

struct MockControlProtocol;

impl SlotHandler for MockControlProtocol {
    fn invoke<'a>(
        &'a self,
        _ctx: &'a CallContext,
        method: &'a str,
        payload: &'a [u8],
    ) -> BoxFuture<'a, Result<Vec<u8>, BusError>> {
        let v: Value = serde_json::from_slice(payload).unwrap_or(Value::Null);
        let op = v.pointer("/ctx/op").and_then(Value::as_str).unwrap_or("");
        let out = match (method, op) {
            ("translate-request", "inspect-inbound") => json!({
                "ok": {
                    "req": {"method": "POST", "url": "/", "headers": [], "body": ""},
                    "meta": {
                        "reasoning_effort": "xhigh",
                        "web_search": {
                            "max_uses": 3,
                            "allowed_domains": ["rust-lang.org"],
                            "blocked_domains": [],
                            "has_function_tools": true
                        }
                    },
                    "warnings": []
                }
            }),
            ("translate-response", "parse-effort-refusal") => {
                let raw = v
                    .pointer("/resp/body")
                    .and_then(Value::as_str)
                    .and_then(|s| {
                        base64::Engine::decode(&base64::engine::general_purpose::STANDARD, s).ok()
                    })
                    .unwrap_or_default();
                let text = String::from_utf8_lossy(&raw).to_ascii_lowercase();
                let resp_json = if text.contains("reasoning_effort") {
                    json!({"accepted": ["high", "low", "medium"]})
                } else {
                    json!({"accepted": Value::Null})
                };
                json!({
                    "ok": {
                        "resp": {
                            "status": 200,
                            "headers": [],
                            "body": b64(&serde_json::to_vec(&resp_json).unwrap_or_default())
                        },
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

#[tokio::test]
async fn inspect_inbound_and_effort_refusal_delegate_to_protocol_plugin_and_degrade_when_absent() {
    let (_tmp, shared) = make_shared();
    let ctx = CallContext::host();
    let oai = InboundProtocol::openai_chat();
    let raw_req = Bytes::from_static(
        br#"{"model":"gpt-5","reasoning_effort":"xhigh","tools":[{"type":"web_search"}]}"#,
    );
    let reasoning_markers = vec![
        "reasoning_effort".to_string(),
        "thinking".to_string(),
        "reasoning".to_string(),
    ];
    assert!(body_mentions_reasoning(&raw_req, &reasoning_markers));
    assert!(!body_mentions_reasoning(
        br#"{"model":"gpt-5","messages":[]}"#,
        &reasoning_markers,
    ));

    // Without Slot::Protocol active, both control ops degrade gracefully to empty / None.
    let headers = axum::http::HeaderMap::new();
    let empty = inspect_inbound(
        &shared,
        &ctx,
        &oai,
        "/v1/chat/completions",
        &headers,
        &raw_req,
        super::reasoning::InspectOptions::default(),
    )
    .await;
    assert_eq!(empty.reasoning_effort, None);
    assert_eq!(empty.web_search, None);
    assert_eq!(empty.routing_features, None);
    let refusal = br#"{"error":{"message":"Invalid reasoning_effort 'xhigh'. Supported: low, medium, high"}}"#;
    assert_eq!(
        parse_effort_refusal_accepted(&shared, &ctx, refusal, "xhigh").await,
        None
    );

    // With Slot::Protocol active, host delegates inspection & refusal parsing cleanly.
    shared
        .bus
        .activate(
            Slot::Protocol,
            "protocol-bridge",
            Arc::new(MockControlProtocol),
        )
        .expect("activate");
    let info = inspect_inbound(
        &shared,
        &ctx,
        &oai,
        "/v1/chat/completions",
        &headers,
        &raw_req,
        super::reasoning::InspectOptions::default(),
    )
    .await;
    assert_eq!(info.reasoning_effort.as_deref(), Some("xhigh"));
    let ws = info.web_search.expect("ws metadata");
    assert_eq!(ws.max_uses, Some(3));
    assert_eq!(ws.allowed_domains, vec!["rust-lang.org"]);
    assert!(ws.has_function_tools);

    let accepted = parse_effort_refusal_accepted(&shared, &ctx, refusal, "xhigh")
        .await
        .expect("parsed refusal");
    assert_eq!(accepted, vec!["low", "medium", "high"]);
    assert_eq!(clamp_effort("xhigh", &accepted).as_deref(), Some("high"));

    let unrelated = br#"{"error":{"message":"Invalid max_tokens value"}}"#;
    assert_eq!(
        parse_effort_refusal_accepted(&shared, &ctx, unrelated, "xhigh").await,
        None
    );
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

    let translated_wire = vec![
        json!({"name": "user-agent", "value": b64(b"codex-cli/0.1")}),
        json!({"name": "anthropic-version", "value": b64(b"2023-06-01")}),
        json!({"name": "authorization", "value": b64(b"Bearer leaked")}),
        json!({"name": "x-api-key", "value": b64(b"leaked")}),
        json!({"name": "host", "value": b64(b"evil.example")}),
        json!({"name": "x-zenpie-hops-remaining", "value": b64(b"9")}),
        json!({"name": "content-type", "value": b64(b"application/json")}),
    ];
    let resolved = resolve_peer_forward_headers(&inbound, Some(&translated_wire), &[]);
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
    assert!(!map.contains_key("openai-beta"));
    assert!(!map.contains_key("anthropic-beta"));
    assert!(!map.contains_key("authorization"));
    assert!(!map.contains_key("x-api-key"));
    assert!(!map.contains_key("host"));
    assert!(!map.contains_key("x-zenpie-hops-remaining"));
    assert!(!map.contains_key("content-type"));

    let passthrough = resolve_peer_forward_headers(&inbound, None, &[]);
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

#[test]
fn telemetry_phase_rules_and_any_bool_not_true_guard_distinguish_gemini_thoughts() {
    use std::time::Instant;

    use zenpie_api::RequestPhase;

    use super::telemetry::StreamTelemetryTracker;
    use crate::gateway::protocol::InboundProtocol;

    let raw = json!({
        "telemetry_specs": {
            "gemini": {
                "ttft_rules": [
                    {"each_at": ["/candidates", "/content/parts"], "any_non_empty_str": ["/text"], "any_non_null": ["/functionCall"]}
                ],
                "phase_rules": {
                    "thinking_rules": [
                        {"each_at": ["/candidates", "/content/parts"], "any_bool_true": ["/thought"]}
                    ],
                    "tool_calling_rules": [
                        {"each_at": ["/candidates", "/content/parts"], "any_non_null": ["/functionCall"]}
                    ],
                    "answering_rules": [
                        {"each_at": ["/candidates", "/content/parts"], "any_bool_not_true": ["/thought"], "any_non_empty_str": ["/text"]}
                    ]
                },
                "tool_call_rules": [
                    {"each_at": ["/candidates", "/content/parts"], "object_paths": ["/functionCall"], "name_paths": ["/name"], "dedup_group": "gm_fc", "dedup_fallback_pos": true}
                ],
                "model_paths": ["/modelVersion"]
            }
        }
    });
    let spec = crate::gateway::protocol::parse_telemetry_specs_for_test(&raw)
        .remove("gemini")
        .expect("gemini spec");
    let mut tracker = StreamTelemetryTracker::with_spec(
        InboundProtocol::from_id("gemini"),
        Some(spec),
        true,
        Instant::now(),
    );

    // 1. thought: true with text must classify as Thinking, NEVER Answering
    tracker.feed_at(
        b"data: {\"modelVersion\":\"gemini-2.5-pro\",\"candidates\":[{\"content\":{\"parts\":[{\"thought\":true,\"text\":\"let me plan\"}]}}]}\n\n",
        100,
    );
    assert_eq!(tracker.current_phase, Some(RequestPhase::Thinking));
    assert_eq!(tracker.active_tool, None);

    // 2. functionCall must transition to ToolCalling and capture active_tool
    tracker.feed_at(
        b"data: {\"candidates\":[{\"content\":{\"parts\":[{\"functionCall\":{\"name\":\"Read\",\"args\":{}}}]}}]}\n\n",
        150,
    );
    assert_eq!(tracker.current_phase, Some(RequestPhase::ToolCalling));
    assert_eq!(tracker.active_tool.as_deref(), Some("Read"));

    // 3. normal text (thought absent or false) transitions cleanly to Answering
    tracker.feed_at(
        b"data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"Here is the answer.\"}]}}]}\n\n",
        200,
    );
    assert_eq!(tracker.current_phase, Some(RequestPhase::Answering));
    assert_eq!(tracker.active_tool, None);
}
