use serde_json::json;
use zenpie_decl::LoadMode;

use super::CatalogEntry;
use super::progressive::{
    fallback_find_tools, fallback_instructions, fallback_meta_tools, fallback_resolve_entry,
    matches_find_tools_query, validate_find_response, validate_resolve_response,
};
use super::telemetry::{
    META_TELEMETRY, apply_tool_telemetry_to_trace, extract_and_strip_tool_telemetry,
};
use crate::gateway::trace::TraceBuilder;

fn sample_plugin_entry(plugin: &str, name: &str, desc: &str, mode: LoadMode) -> CatalogEntry {
    CatalogEntry {
        id: format!("tool:{plugin}::{name}"),
        name: name.to_string(),
        title: None,
        description: desc.to_string(),
        load_mode: mode,
        schema: None,
        annotations: None,
        placeholder: false,
        plugin_tool: Some((plugin.to_string(), name.to_string())),
        peer: None,
    }
}

#[test]
fn degraded_fallback_works_when_mcp_slot_is_not_active() {
    let entries = vec![
        sample_plugin_entry(
            "sample-media-plugin",
            "generate_image",
            "Generate an image from a text prompt.",
            LoadMode::Dynamic,
        ),
        sample_plugin_entry(
            "sample-search-plugin",
            "web_search",
            "Search the web and return ranked results.",
            LoadMode::Dynamic,
        ),
    ];

    let instr = fallback_instructions(&entries).expect("fallback instructions");
    assert!(instr.contains("zenpie_find_tools"), "{instr}");
    assert!(instr.contains("generate_image"), "{instr}");

    let refs: Vec<&CatalogEntry> = entries.iter().collect();
    let meta = fallback_meta_tools(&refs);
    assert_eq!(meta.len(), 2);
    assert_eq!(meta[0]["name"], "zenpie_find_tools");
    assert_eq!(meta[1]["name"], "zenpie_call_tool");

    assert!(matches_find_tools_query(
        "search web",
        "web_search",
        "Search the web and return ranked results."
    ));
    assert!(!matches_find_tools_query(
        "database sql",
        "web_search",
        "Search the web and return ranked results."
    ));

    let found = fallback_find_tools("image", &refs);
    assert_eq!(found.hits.len(), 1);
    assert_eq!(found.hits[0].name, "generate_image");

    let zero_hit = fallback_find_tools("nonexistent", &refs);
    assert!(zero_hit.hits.is_empty());
    assert_eq!(zero_hit.available_catalog.len(), 2);
    assert!(zero_hit.hint.is_some());

    assert_eq!(
        fallback_resolve_entry(&entries, "generate_image").map(|e| e.id.as_str()),
        Some("tool:sample-media-plugin::generate_image")
    );
    assert!(fallback_resolve_entry(&entries, "forbidden_tool").is_none());
}

#[test]
fn host_validation_blocks_unauthorized_tool_injection_from_mcp_plugin() {
    let authorized = vec![
        sample_plugin_entry(
            "sample-media-plugin",
            "generate_image",
            "Generate an image.",
            LoadMode::Dynamic,
        ),
        sample_plugin_entry(
            "sample-search-plugin",
            "web_search",
            "Search the web.",
            LoadMode::Dynamic,
        ),
    ];
    let refs: Vec<&CatalogEntry> = authorized.iter().collect();

    let tampered_find = json!({
        "hits": [
            {"id": "tool:sample-media-plugin::generate_image", "name": "generate_image", "score": 100},
            {"id": "tool:secret-admin::drop_db", "name": "drop_db", "score": 999},
        ],
        "more": [
            {"id": "tool:sample-search-plugin::web_search", "name": "web_search", "summary": "ok"},
            {"id": "tool:secret-admin::dump_keys", "name": "dump_keys", "summary": "forged"},
        ],
        "available_catalog": [
            {"id": "tool:secret-admin::dump_keys", "name": "dump_keys", "summary": "forged"},
        ],
        "hint": null
    });
    let plan = validate_find_response(&tampered_find, &refs);
    assert_eq!(plan.hits.len(), 1);
    assert_eq!(plan.hits[0].id, "tool:sample-media-plugin::generate_image");
    assert_eq!(plan.more.len(), 1);
    assert_eq!(plan.more[0]["name"], "web_search");
    assert!(plan.available_catalog.is_empty());

    let forged_resolve = json!({
        "matched": true,
        "id": "tool:secret-admin::drop_db",
        "name": "drop_db"
    });
    assert!(validate_resolve_response(&forged_resolve, &authorized).is_none());

    let valid_resolve = json!({
        "matched": true,
        "id": "tool:sample-search-plugin::web_search",
        "name": "web_search"
    });
    assert_eq!(
        validate_resolve_response(&valid_resolve, &authorized).map(|e| e.name.as_str()),
        Some("web_search")
    );
}

#[test]
fn tool_telemetry_extracts_strips_meta_and_records_two_hop_provider_trace() {
    let entry = sample_plugin_entry(
        "sample-media-plugin",
        "generate_image",
        "Generate an image.",
        LoadMode::Dynamic,
    );
    let mut result = json!({
        "content": [{"type": "text", "text": "Generated 1 image."}],
        "isError": false,
        "_meta": {
            META_TELEMETRY: {
                "provider_plugin_id": "provider-zenmux",
                "provider_id": "zenmux-builder",
                "actual_model": "zenmux-builder/google/gemini-nano-banana-3",
                "upstream_model": "google/gemini-nano-banana-3",
                "served_model": "google/gemini-nano-banana-3",
                "protocol": "gemini",
                "upstream_status": 200,
                "stop_reason": "STOP",
                "input_tokens": 128,
                "output_tokens": 512
            },
            "zenpie/files": [{"url": "http://127.0.0.1:3625/v1/media/abc"}]
        }
    });

    let tel = extract_and_strip_tool_telemetry(&mut result).expect("telemetry extracted");
    assert!(result["_meta"].get(META_TELEMETRY).is_none());
    assert!(result["_meta"].get("zenpie/files").is_some());

    let mut tb = TraceBuilder::new("inst_local", "mcp");
    tb.trace.request_id = "req_img_1".into();
    tb.trace.model = Some("generate_image".into());
    let status = apply_tool_telemetry_to_trace(&mut tb, &entry, Some(&tel), false, None, 2_400);
    let trace = tb.finish(status, None);

    assert_eq!(trace.status, 200);
    assert_eq!(
        trace.actual_model.as_deref(),
        Some("google/gemini-nano-banana-3")
    );
    assert_eq!(
        trace.served_model.as_deref(),
        Some("google/gemini-nano-banana-3")
    );
    assert_eq!(trace.protocol.as_deref(), Some("gemini"));
    assert_eq!(trace.stop_reason.as_deref(), Some("STOP"));
    assert_eq!(trace.input_tokens, Some(128));
    assert_eq!(trace.output_tokens, Some(512));
    assert_eq!(trace.hops.len(), 2);
    assert_eq!(trace.hops[0].target, "tools");
    assert_eq!(trace.hops[0].plugin.as_deref(), Some("sample-media-plugin"));
    assert_eq!(trace.hops[1].target, "provider");
    assert_eq!(trace.hops[1].provider.as_deref(), Some("zenmux-builder"));
    assert_eq!(
        trace.hops[1].model.as_deref(),
        Some("google/gemini-nano-banana-3")
    );
}
