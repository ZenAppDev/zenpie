use serde_json::json;
use zenpie_decl::LoadMode;

use super::CatalogEntry;
use super::progressive::{
    FIND_TOOLS_DESC_MAX_CHARS, HUB_LINE_MAX_CHARS, INSTRUCTIONS_MAX_CHARS,
    build_initialize_instructions, build_meta_tools, build_zero_hit_catalog_summary,
    matches_find_tools_query, resolve_callable_entry, score_find_tools_query,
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

fn sample_placeholder_entry(server_id: &str, label: &str) -> CatalogEntry {
    CatalogEntry {
        id: format!("{server_id}::*"),
        name: server_id.to_string(),
        title: None,
        description: label.to_string(),
        load_mode: LoadMode::Dynamic,
        schema: None,
        annotations: None,
        placeholder: true,
        plugin_tool: None,
        peer: None,
    }
}

#[test]
fn initialize_instructions_and_find_tools_expose_dynamic_media_and_servers() {
    let entries = vec![
        sample_plugin_entry(
            "tools-media-gen",
            "generate_image",
            "Generate an image from a text prompt, or edit/combine reference_images, using an image model configured in ZenPie.",
            LoadMode::Dynamic,
        ),
        sample_plugin_entry(
            "tools-media-gen",
            "generate_video",
            "Generate a short video from a text prompt using a video model configured in ZenPie.",
            LoadMode::Dynamic,
        ),
        sample_plugin_entry(
            "tools-web-search",
            "web_search",
            "Search the web and return ranked results.",
            LoadMode::Dynamic,
        ),
        sample_placeholder_entry("mcp-github-mcp-server", "GitHub"),
    ];

    let instr = build_initialize_instructions(&entries).expect("instructions");
    let first_line = instr.lines().next().expect("first line");
    assert!(
        first_line.chars().count() <= HUB_LINE_MAX_CHARS,
        "opening summary line must fit Pi's 250-char budget: len={}",
        first_line.chars().count()
    );
    assert!(instr.chars().count() <= INSTRUCTIONS_MAX_CHARS);
    assert!(first_line.contains("generate_image"), "{first_line}");
    assert!(instr.contains("zenpie_find_tools"), "{instr}");
    assert!(instr.contains("GitHub"), "{instr}");

    let dyn_refs: Vec<&CatalogEntry> = entries.iter().collect();
    let meta = build_meta_tools(&dyn_refs);
    assert_eq!(meta.len(), 2);
    let find_desc = meta[0]["description"].as_str().expect("find desc");
    assert!(find_desc.chars().count() <= FIND_TOOLS_DESC_MAX_CHARS);
    assert!(find_desc.contains("generate_image"), "{find_desc}");
    assert!(find_desc.contains("generate_video"), "{find_desc}");
    assert!(find_desc.contains("web_search"), "{find_desc}");
    assert!(find_desc.contains("GitHub"), "{find_desc}");
}

#[test]
fn bilingual_and_stemmed_find_tools_ranking_handles_image_queries_and_rejects_unrelated() {
    let img_desc = "Generate an image from a text prompt, or edit/combine reference_images, using an image model configured in ZenPie.";
    let vid_desc =
        "Generate a short video from a text prompt using a video model configured in ZenPie.";
    let res_desc =
        "Wait for a pending image or video job returned by generate_image or generate_video.";

    for q in [
        "image",
        "image generation",
        "generate images",
        "text to image",
        "生图",
        "图片生成",
        "帮我画图",
    ] {
        assert!(
            matches_find_tools_query(q, "generate_image", img_desc),
            "query `{q}` must match generate_image"
        );
    }

    let img_score = score_find_tools_query("image generation", "generate_image", img_desc)
        .expect("image score");
    let res_score =
        score_find_tools_query("image generation", "generation_result", res_desc).unwrap_or(0);
    let vid_score =
        score_find_tools_query("image generation", "generate_video", vid_desc).unwrap_or(0);
    assert!(
        img_score > res_score && img_score > vid_score,
        "generate_image ({img_score}) should outrank generation_result ({res_score}) and generate_video ({vid_score})"
    );
    assert!(!matches_find_tools_query(
        "database sql migration",
        "generate_image",
        img_desc
    ));
}

#[test]
fn resolve_callable_entry_accepts_client_prefixed_names_and_zero_hit_catalog_is_non_empty() {
    let entries = vec![
        sample_plugin_entry(
            "tools-media-gen",
            "generate_image",
            "Generate an image from a text prompt.",
            LoadMode::Dynamic,
        ),
        sample_plugin_entry(
            "tools-web-search",
            "web_search",
            "Search the web.",
            LoadMode::Dynamic,
        ),
    ];

    assert_eq!(
        resolve_callable_entry(&entries, "generate_image").map(|e| e.name.as_str()),
        Some("generate_image")
    );
    assert_eq!(
        resolve_callable_entry(&entries, "mcp__zenpie__generate_image").map(|e| e.name.as_str()),
        Some("generate_image")
    );
    assert_eq!(
        resolve_callable_entry(&entries, "tool:tools-media-gen::generate_image")
            .map(|e| e.name.as_str()),
        Some("generate_image")
    );
    assert!(resolve_callable_entry(&entries, "nonexistent_tool").is_none());

    let refs: Vec<&CatalogEntry> = entries.iter().collect();
    let fallback = build_zero_hit_catalog_summary(&refs);
    assert_eq!(fallback.len(), 2);
    assert_eq!(fallback[0]["name"], "generate_image");
}

#[test]
fn tool_telemetry_extracts_strips_meta_and_records_two_hop_provider_trace() {
    let entry = sample_plugin_entry(
        "tools-media-gen",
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
    assert_eq!(trace.hops[0].plugin.as_deref(), Some("tools-media-gen"));
    assert_eq!(trace.hops[1].target, "provider");
    assert_eq!(trace.hops[1].provider.as_deref(), Some("zenmux-builder"));
    assert_eq!(
        trace.hops[1].model.as_deref(),
        Some("google/gemini-nano-banana-3")
    );
}
