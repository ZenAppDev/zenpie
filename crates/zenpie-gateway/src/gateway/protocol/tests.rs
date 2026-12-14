use std::sync::Arc;

use zenpie_api::ProtocolEndpointSpec;

use super::telemetry_spec::{TelemetrySpec, parse_telemetry_specs};
use super::{
    EndpointLookup, ErrorStyle, lookup_endpoint, merge_endpoint_specs, normalize_protocol,
    same_protocol,
};

pub(crate) fn test_telemetry_spec(protocol_id: &str) -> Arc<TelemetrySpec> {
    let raw = serde_json::json!({
        "telemetry_specs": {
            "openai_chat": {
                "tools_offered": {"array_path": "/tools"},
                "ttft_rules": [
                    {"each_at": ["/choices"], "any_non_empty_str": ["/delta/content", "/delta/reasoning_content", "/delta/reasoning"], "any_non_empty_array": ["/delta/tool_calls"], "any_non_null": ["/delta/function_call"]},
                    {"when": [["/type", ["response.output_text.delta", "response.reasoning_text.delta", "response.reasoning_summary_text.delta", "response.function_call_arguments.delta", "response.refusal.delta"]]], "any_non_empty_str": ["/delta"]},
                    {"when": [["/type", ["response.content_part.added"]]], "always": true}
                ],
                "reasoning_observed_rules": [
                    {"each_at": ["/choices"], "any_non_empty_str": ["/delta/reasoning_content", "/delta/reasoning", "/message/reasoning_content", "/message/reasoning"]},
                    {"when": [["/type", ["response.reasoning_text.delta", "response.reasoning_summary_text.delta"]]], "any_non_empty_str": ["/delta"]},
                    {"each_at": ["/output"], "item_when": [["/type", ["reasoning"]]], "always": true},
                    {"each_at": ["/response/output"], "item_when": [["/type", ["reasoning"]]], "always": true}
                ],
                "model_paths": ["/model", "/response/model"],
                "finish_reason_rules": [
                    {"each_at": ["/choices"], "paths": ["/finish_reason"]},
                    {"when": [["/type", ["response.completed", "response.incomplete", "response.failed"]]], "paths": ["/response/incomplete_details/reason", "/response/status"]},
                    {"when": [["/object", ["response"]]], "paths": ["/incomplete_details/reason", "/status"], "only_if_unset": true}
                ],
                "usage": {
                    "roots": ["/usage", "/response/usage"],
                    "merge": "max",
                    "input_tokens": ["/prompt_tokens", "/input_tokens"],
                    "output_tokens": ["/completion_tokens", "/output_tokens"],
                    "reasoning_tokens": ["/completion_tokens_details/reasoning_tokens", "/output_tokens_details/reasoning_tokens"],
                    "cache_read_tokens": ["/prompt_tokens_details/cached_tokens", "/prompt_tokens_details/cache_read_tokens", "/prompt_tokens_details/cache_read_input_tokens", "/input_tokens_details/cached_tokens", "/input_tokens_details/cache_read_tokens", "/input_tokens_details/cache_read_input_tokens", "/prompt_cache_hit_tokens", "/cache_read_input_tokens", "/cache_read_tokens", "/cached_tokens", "/num_cached_tokens"],
                    "cache_write_tokens": ["/prompt_tokens_details/cache_write_tokens", "/prompt_tokens_details/cache_creation_tokens", "/prompt_tokens_details/cache_creation_input_tokens", "/input_tokens_details/cache_write_tokens", "/input_tokens_details/cache_creation_tokens", "/input_tokens_details/cache_creation_input_tokens", "/cache_creation_input_tokens", "/cache_write_input_tokens", "/cache_write_tokens", "/cache_creation_tokens", {"sum": ["/cache_creation/ephemeral_5m_input_tokens", "/cache_creation/ephemeral_1h_input_tokens"]}],
                    "total_tokens": ["/total_tokens"],
                    "input_normalization": "add_cache_if_lt_cache_sum"
                },
                "tool_call_rules": [
                    {"each_at": ["/choices", "/delta/tool_calls"], "type_pointer": "/type", "kind_map": {"custom": "custom"}, "name_paths": ["/function/name", "/custom/name"], "dedup_group": "oai_chat_delta", "dedup_paths": ["/index", "/id"], "include_outer_pos": true, "dedup_fallback_pos": true},
                    {"each_at": ["/choices", "/message/tool_calls"], "type_pointer": "/type", "kind_map": {"custom": "custom"}, "name_paths": ["/function/name", "/custom/name"], "dedup_group": "oai_chat_msg", "dedup_paths": ["/id"], "include_outer_pos": true, "dedup_fallback_pos": true},
                    {"each_at": ["/choices"], "object_paths": ["/delta/function_call", "/message/function_call"], "name_paths": ["/name"], "dedup_group": "oai_chat_fn", "include_outer_pos": true},
                    {"when": [["/type", ["response.output_item.added", "response.output_item.done"]]], "object_paths": ["/item"], "type_pointer": "/type", "allowed_types": ["function_call", "custom_tool_call"], "kind_map": {"custom_tool_call": "custom"}, "name_paths": ["/name"], "dedup_group": "oai_resp", "dedup_paths": ["/id"], "root_dedup_paths": ["/output_index"], "dedup_fallback_pos": true},
                    {"each_at": ["/output"], "type_pointer": "/type", "allowed_types": ["function_call", "custom_tool_call"], "kind_map": {"custom_tool_call": "custom"}, "name_paths": ["/name"], "dedup_group": "oai_resp", "dedup_paths": ["/id"], "dedup_fallback_pos": true},
                    {"each_at": ["/response/output"], "type_pointer": "/type", "allowed_types": ["function_call", "custom_tool_call"], "kind_map": {"custom_tool_call": "custom"}, "name_paths": ["/name"], "dedup_group": "oai_resp", "dedup_paths": ["/id"], "dedup_fallback_pos": true}
                ]
            },
            "openai_responses": {
                "tools_offered": {"array_path": "/tools"},
                "ttft_rules": [
                    {"when": [["/type", ["response.output_text.delta", "response.reasoning_text.delta", "response.reasoning_summary_text.delta", "response.function_call_arguments.delta", "response.refusal.delta"]]], "any_non_empty_str": ["/delta"]},
                    {"when": [["/type", ["response.content_part.added"]]], "always": true}
                ],
                "reasoning_observed_rules": [
                    {"when": [["/type", ["response.reasoning_text.delta", "response.reasoning_summary_text.delta"]]], "any_non_empty_str": ["/delta"]},
                    {"each_at": ["/output"], "item_when": [["/type", ["reasoning"]]], "always": true},
                    {"each_at": ["/response/output"], "item_when": [["/type", ["reasoning"]]], "always": true}
                ],
                "model_paths": ["/response/model", "/model"],
                "finish_reason_rules": [
                    {"when": [["/type", ["response.completed", "response.incomplete", "response.failed"]]], "paths": ["/response/incomplete_details/reason", "/response/status"]},
                    {"when": [["/object", ["response"]]], "paths": ["/incomplete_details/reason", "/status"], "only_if_unset": true}
                ],
                "usage": {
                    "roots": ["/response/usage", "/usage"],
                    "merge": "max",
                    "input_tokens": ["/input_tokens", "/prompt_tokens"],
                    "output_tokens": ["/output_tokens", "/completion_tokens"],
                    "reasoning_tokens": ["/output_tokens_details/reasoning_tokens", "/completion_tokens_details/reasoning_tokens"],
                    "cache_read_tokens": ["/input_tokens_details/cached_tokens", "/input_tokens_details/cache_read_tokens", "/input_tokens_details/cache_read_input_tokens", "/prompt_tokens_details/cached_tokens", "/cached_tokens", "/cache_read_input_tokens", "/cache_read_tokens"],
                    "cache_write_tokens": ["/input_tokens_details/cache_write_tokens", "/input_tokens_details/cache_creation_tokens", "/input_tokens_details/cache_creation_input_tokens", "/cache_creation_input_tokens", "/cache_write_tokens"],
                    "total_tokens": ["/total_tokens"],
                    "input_normalization": "add_cache_if_lt_cache_sum"
                },
                "tool_call_rules": [
                    {"when": [["/type", ["response.output_item.added", "response.output_item.done"]]], "object_paths": ["/item"], "type_pointer": "/type", "allowed_types": ["function_call", "custom_tool_call"], "kind_map": {"custom_tool_call": "custom"}, "name_paths": ["/name"], "dedup_group": "oai_resp", "dedup_paths": ["/id"], "root_dedup_paths": ["/output_index"], "dedup_fallback_pos": true},
                    {"each_at": ["/output"], "type_pointer": "/type", "allowed_types": ["function_call", "custom_tool_call"], "kind_map": {"custom_tool_call": "custom"}, "name_paths": ["/name"], "dedup_group": "oai_resp", "dedup_paths": ["/id"], "dedup_fallback_pos": true},
                    {"each_at": ["/response/output"], "type_pointer": "/type", "allowed_types": ["function_call", "custom_tool_call"], "kind_map": {"custom_tool_call": "custom"}, "name_paths": ["/name"], "dedup_group": "oai_resp", "dedup_paths": ["/id"], "dedup_fallback_pos": true}
                ]
            },
            "anthropic": {
                "tools_offered": {"array_path": "/tools"},
                "ttft_rules": [
                    {"when": [["/type", ["content_block_delta"]]], "any_non_empty_str": ["/delta/text", "/delta/thinking", "/delta/partial_json"]},
                    {"when": [["/type", ["content_block_start"]], ["/content_block/type", ["tool_use", "server_tool_use"]]], "always": true}
                ],
                "reasoning_observed_rules": [
                    {"when": [["/type", ["content_block_delta"]]], "any_non_empty_str": ["/delta/thinking"]},
                    {"when": [["/type", ["content_block_start"]], ["/content_block/type", ["thinking", "redacted_thinking"]]], "always": true},
                    {"each_at": ["/content"], "item_when": [["/type", ["thinking", "redacted_thinking"]]], "always": true}
                ],
                "model_paths": ["/message/model", "/model"],
                "finish_reason_rules": [{"paths": ["/delta/stop_reason", "/message/stop_reason", "/stop_reason"]}],
                "usage": {
                    "roots": ["/message/usage", "/usage"],
                    "merge": "max",
                    "input_tokens": ["/input_tokens"],
                    "output_tokens": ["/output_tokens"],
                    "cache_read_tokens": ["/cache_read_input_tokens", "/prompt_tokens_details/cached_tokens", "/cache_read_tokens"],
                    "cache_write_tokens": ["/cache_creation_input_tokens", "/cache_write_input_tokens", "/cache_write_tokens", {"sum": ["/cache_creation/ephemeral_5m_input_tokens", "/cache_creation/ephemeral_1h_input_tokens"]}],
                    "input_normalization": "add_cache"
                },
                "tool_call_rules": [
                    {"when": [["/type", ["content_block_start"]]], "object_paths": ["/content_block"], "type_pointer": "/type", "allowed_types": ["tool_use", "server_tool_use"], "kind_map": {"server_tool_use": "server"}, "name_paths": ["/name"], "dedup_group": "anth", "dedup_paths": ["/id"], "root_dedup_paths": ["/index"], "dedup_fallback_pos": true},
                    {"each_at": ["/content"], "type_pointer": "/type", "allowed_types": ["tool_use", "server_tool_use"], "kind_map": {"server_tool_use": "server"}, "name_paths": ["/name"], "dedup_group": "anth", "dedup_paths": ["/id"], "dedup_fallback_pos": true}
                ],
                "web_search_rules": [
                    {"kind": "usage_u64", "usage_pointer": "/server_tool_use/web_search_requests"},
                    {"kind": "distinct_items", "when": [["/type", ["content_block_start"]]], "object_path": "/content_block", "item_when": [["/type", ["server_tool_use"]], ["/name", ["web_search", "deepseek_web_search"]]], "id_path": "/id", "fallback_prefix": "anth_ws"},
                    {"kind": "distinct_items", "each_at": ["/content"], "item_when": [["/type", ["server_tool_use"]], ["/name", ["web_search", "deepseek_web_search"]]], "id_path": "/id", "fallback_prefix": "anth_ws_body"}
                ]
            },
            "gemini": {
                "json_chunk_ttft_markers": ["\"text\"", "\"functionCall\"", "\"inlineData\""],
                "tools_offered": {"array_path": "/tools", "nested_array_paths": ["/functionDeclarations", "/function_declarations"], "count_non_empty_object_fallback": true},
                "ttft_rules": [{"each_at": ["/candidates", "/content/parts"], "any_non_empty_str": ["/text"], "any_non_null": ["/functionCall", "/inlineData"]}],
                "reasoning_observed_rules": [{"each_at": ["/candidates", "/content/parts"], "any_bool_true": ["/thought"]}],
                "model_paths": ["/modelVersion"],
                "finish_reason_rules": [{"each_at": ["/candidates"], "paths": ["/finishReason"]}],
                "usage": {
                    "roots": ["/usageMetadata"],
                    "merge": "max",
                    "input_tokens": ["/promptTokenCount"],
                    "output_tokens": [{"sum": ["/candidatesTokenCount", "/thoughtsTokenCount"]}],
                    "reasoning_tokens": ["/thoughtsTokenCount"],
                    "cache_read_tokens": ["/cachedContentTokenCount"],
                    "input_normalization": "direct"
                },
                "tool_call_rules": [
                    {"each_at": ["/candidates", "/content/parts"], "object_paths": ["/functionCall", "/function_call"], "name_paths": ["/name"], "dedup_group": "gemini", "dedup_paths": ["/id"]}
                ]
            }
        }
    });
    parse_telemetry_specs(&raw)
        .remove(protocol_id)
        .expect("test telemetry spec")
}

#[test]
fn normalize_protocol_reuses_core_canonical_aliases() {
    for (raw, expected) in [
        ("openai", "openai_chat"),
        ("OpenAI_Chat", "openai_chat"),
        ("openai-chat", "openai_chat"),
        ("chat", "openai_chat"),
        ("responses", "openai_responses"),
        ("OPENAI_RESPONSES", "openai_responses"),
        ("anthropic", "anthropic"),
        ("Messages", "anthropic"),
        ("gemini", "gemini"),
        ("embeddings", "embeddings"),
        (" Embedding ", "embeddings"),
        ("openai_embeddings", "embeddings"),
        ("OPENAI-EMBEDDINGS", "embeddings"),
        ("rerank", "rerank"),
        ("reranking", "rerank"),
        ("openai_rerank", "rerank"),
        ("images", "images"),
        ("images/generations", "images"),
        ("videos", "videos"),
    ] {
        assert_eq!(normalize_protocol(raw), expected, "alias `{raw}`");
    }
    assert!(same_protocol("OPENAI-EMBEDDINGS", "embedding"));
    assert!(same_protocol("openai_rerank", "reranking"));
    assert!(!same_protocol("embeddings", "openai_chat"));
}

#[test]
fn dynamic_protocol_table_matches_builtin_passthrough_and_custom_plugin_endpoints() {
    let custom = vec![
        ProtocolEndpointSpec {
            id: "acme_chat".into(),
            aliases: vec!["acme".into()],
            method: "POST".into(),
            path: "/v1/acme/complete".into(),
            error_style: "openai".into(),
            supports_native_web_search_with_function_tools: Some(true),
            ..Default::default()
        },
        ProtocolEndpointSpec {
            id: "systemone".into(),
            aliases: vec!["decisions".into(), "jev".into()],
            method: "POST".into(),
            path: "/v1/systemone".into(),
            error_style: "openai".into(),
            is_passthrough: Some(true),
            supports_native_web_search_with_function_tools: Some(false),
            ..Default::default()
        },
    ];
    let specs = merge_endpoint_specs(&custom, &[]);
    let translatable = vec!["acme_chat".to_string(), "openai_chat".to_string()];

    let compiled = super::CompiledProtocolTable::build(
        None,
        None,
        Some(&zenpie_api::ProtocolCapabilities {
            protocols: translatable.clone(),
            endpoints: custom,
            ..Default::default()
        }),
        &[],
        &[],
    );
    assert_eq!(compiled.normalize_protocol("JEV"), "systemone");
    assert_eq!(compiled.normalize_protocol("decisions"), "systemone");

    match lookup_endpoint(&specs, &translatable, "POST", "/v1/acme/complete", None) {
        EndpointLookup::Matched {
            protocol,
            canonical_path,
            path_target,
        } => {
            assert_eq!(protocol.as_str(), "acme_chat");
            assert!(!protocol.is_passthrough());
            assert_eq!(canonical_path, "/v1/acme/complete");
            assert!(path_target.is_none());
        }
        other => panic!("expected custom endpoint match, got {other:?}"),
    }

    for (path, expected_id, expected_passthrough) in [
        ("/v1/chat/completions", "openai_chat", false),
        ("/v1/responses", "openai_responses", false),
        ("/v1/messages", "anthropic", false),
        ("/v1/embeddings", "embeddings", true),
        ("/v1/rerank", "rerank", true),
        ("/v1/systemone", "systemone", true),
        ("/v1/images/generations", "images", true),
        ("/v1/images/edits", "images", true),
        ("/v1/videos", "videos", true),
        ("/v1/videos/generations", "videos", true),
    ] {
        match lookup_endpoint(&specs, &translatable, "POST", path, None) {
            EndpointLookup::Matched { protocol, .. } => {
                assert_eq!(protocol.as_str(), expected_id, "path `{path}`");
                assert_eq!(
                    protocol.is_passthrough(),
                    expected_passthrough,
                    "path `{path}`"
                );
            }
            other => panic!("expected match for `{path}`, got {other:?}"),
        }
    }

    match lookup_endpoint(
        &specs,
        &translatable,
        "POST",
        "/v1beta/models/google/gemini-2.5-pro:streamGenerateContent",
        Some("alt=sse&key=zpk_secret"),
    ) {
        EndpointLookup::Matched {
            protocol,
            canonical_path,
            path_target,
        } => {
            assert_eq!(protocol.as_str(), "gemini");
            assert_eq!(protocol.error_style, ErrorStyle::GoogleRpc);
            assert!(!protocol.supports_native_web_search_with_function_tools);
            let t = path_target.expect("gemini path target");
            assert_eq!(t.model, "google/gemini-2.5-pro");
            assert!(t.is_stream());
            assert_eq!(t.query_api_key.as_deref(), Some("zpk_secret"));
            assert_eq!(
                canonical_path,
                "/v1beta/models/google/gemini-2.5-pro:streamGenerateContent?alt=sse"
            );
        }
        other => panic!("expected gemini match, got {other:?}"),
    }

    assert!(matches!(
        lookup_endpoint(&specs, &translatable, "POST", "/v1/does-not-exist", None),
        EndpointLookup::NotFound
    ));
}

#[test]
fn generic_path_template_matches_custom_action_and_publisher_endpoints_without_hardcoding() {
    let custom = vec![
        ProtocolEndpointSpec {
            id: "acme_gen".into(),
            method: "POST".into(),
            path: "/v2/engines/{model}:infer".into(),
            stream_path: Some("/v2/engines/{model}:streamInfer".into()),
            stream_action_suffix: Some(":streamInfer".into()),
            error_style: "openai".into(),
            supports_native_web_search_with_function_tools: Some(true),
            ..Default::default()
        },
        ProtocolEndpointSpec {
            id: "vertex_like".into(),
            method: "POST".into(),
            path: "/v3/publishers/{publisher}/models/{model}:predict".into(),
            stream_path: Some("/v3/publishers/{publisher}/models/{model}:streamPredict".into()),
            stream_action_suffix: Some(":streamPredict".into()),
            error_style: "google_rpc".into(),
            supports_native_web_search_with_function_tools: Some(false),
            ..Default::default()
        },
    ];
    let specs = merge_endpoint_specs(&custom, &[]);
    let translatable = vec!["acme_gen".to_string(), "vertex_like".to_string()];

    match lookup_endpoint(
        &specs,
        &translatable,
        "POST",
        "/v2/engines/acme/fast-1:streamInfer",
        Some("key=zpk_k1&trace=1"),
    ) {
        EndpointLookup::Matched {
            protocol,
            canonical_path,
            path_target,
        } => {
            assert_eq!(protocol.as_str(), "acme_gen");
            let t = path_target.expect("target");
            assert_eq!(t.model, "acme/fast-1");
            assert_eq!(t.action, "streamInfer");
            assert!(t.is_stream());
            assert_eq!(t.query_api_key.as_deref(), Some("zpk_k1"));
            assert_eq!(
                canonical_path,
                "/v2/engines/acme/fast-1:streamInfer?trace=1"
            );
            assert_eq!(
                t.canonical_path("downstream-m"),
                "/v2/engines/downstream-m:streamInfer?trace=1"
            );
        }
        other => panic!("expected acme_gen template match, got {other:?}"),
    }

    match lookup_endpoint(
        &specs,
        &translatable,
        "POST",
        "/v3/publishers/meta/models/llama-4:predict",
        None,
    ) {
        EndpointLookup::Matched {
            protocol,
            canonical_path,
            path_target,
        } => {
            assert_eq!(protocol.as_str(), "vertex_like");
            assert_eq!(protocol.error_style, ErrorStyle::GoogleRpc);
            let t = path_target.expect("target");
            assert_eq!(t.model, "meta/llama-4");
            assert!(!t.is_stream());
            assert_eq!(canonical_path, "/v3/publishers/meta/models/llama-4:predict");
        }
        other => panic!("expected vertex_like template match, got {other:?}"),
    }

    assert!(matches!(
        lookup_endpoint(
            &specs,
            &translatable,
            "POST",
            "/v2/engines/acme/fast-1:unknownAct",
            None
        ),
        EndpointLookup::InvalidPath { .. }
    ));
}
