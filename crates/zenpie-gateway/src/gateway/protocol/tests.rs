use zenpie_api::ProtocolEndpointSpec;

use super::{
    EndpointLookup, ErrorStyle, lookup_endpoint, merge_endpoint_specs, normalize_protocol,
    same_protocol,
};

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
        ("Claude", "anthropic"),
        ("gemini", "gemini"),
        ("google", "gemini"),
        ("embeddings", "embeddings"),
        (" Embedding ", "embeddings"),
        ("openai_embeddings", "embeddings"),
        ("OPENAI-EMBEDDINGS", "embeddings"),
        ("rerank", "rerank"),
        ("reranking", "rerank"),
        ("openai_rerank", "rerank"),
        ("cohere_rerank", "rerank"),
        ("systemone", "systemone"),
        ("system_one", "systemone"),
        ("system-one", "systemone"),
        ("decisions", "systemone"),
        ("decision", "systemone"),
        ("JEV", "systemone"),
        ("images", "images"),
        ("images/generations", "images"),
        ("videos", "videos"),
    ] {
        assert_eq!(normalize_protocol(raw), expected, "alias `{raw}`");
    }
    assert!(same_protocol("OPENAI-EMBEDDINGS", "embedding"));
    assert!(same_protocol("cohere_rerank", "reranking"));
    assert!(same_protocol("JEV", "decisions"));
    assert!(!same_protocol("embeddings", "openai_chat"));
}

#[test]
fn dynamic_protocol_table_matches_builtin_passthrough_and_custom_plugin_endpoints() {
    let custom = vec![ProtocolEndpointSpec {
        id: "acme_chat".into(),
        aliases: vec!["acme".into()],
        method: "POST".into(),
        path: "/v1/acme/complete".into(),
        stream_path: None,
        path_prefixes: Vec::new(),
        stream_action_suffix: None,
        error_style: "openai".into(),
        supports_native_web_search_with_function_tools: true,
    }];
    let specs = merge_endpoint_specs(&custom, &[]);
    let translatable = vec!["acme_chat".to_string(), "openai_chat".to_string()];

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
