use std::sync::{Arc, Mutex};

use serde_json::{Value, json};
use zenpie_core::config::{ApiKeyRecord, GatewayConfig};
use zenpie_core::crypto::{MasterKey, hash_secret};
use zenpie_decl::LoadMode;
use zenpie_host::bus::{BoxFuture, BusError, CallContext, SlotHandler};
use zenpie_host::probe::CrashGuard;
use zenpie_host::wasm::HttpPolicy;
use zenpie_host::{HostPolicy, Slot};
use zenpie_x::dirs::Dirs;

use super::progressive::{
    fallback_find_tools, fallback_instructions, fallback_meta_tools, fallback_resolve_entry,
    matches_find_tools_query, validate_find_response, validate_resolve_response,
};
use super::telemetry::{
    META_TELEMETRY, apply_tool_telemetry_to_trace, extract_and_strip_tool_telemetry,
};
use super::{CatalogEntry, build_mcp_completed_payload, extract_mcp_called_tool_name};
use crate::gateway::inference::router;
use crate::gateway::trace::TraceBuilder;
use crate::gateway::{Shared, SharedInit};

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

#[test]
fn mcp_tool_extraction_and_completed_payload_ignore_handshake_and_carry_tool_name() {
    assert_eq!(extract_mcp_called_tool_name("initialize", &json!({})), None);
    assert_eq!(
        extract_mcp_called_tool_name("notifications/initialized", &json!({})),
        None
    );
    assert_eq!(extract_mcp_called_tool_name("ping", &json!({})), None);
    assert_eq!(extract_mcp_called_tool_name("tools/list", &json!({})), None);
    assert_eq!(
        extract_mcp_called_tool_name(
            "tools/call",
            &json!({"name": "zenpie_find_tools", "arguments": {"query": "search"}}),
        ),
        None
    );
    assert_eq!(
        extract_mcp_called_tool_name(
            "tools/call",
            &json!({"name": "web_search", "arguments": {"q": "rust"}}),
        )
        .as_deref(),
        Some("web_search")
    );
    assert_eq!(
        extract_mcp_called_tool_name(
            "tools/call",
            &json!({
                "name": "zenpie_call_tool",
                "arguments": {"name": "up__gh_search", "arguments": {"q": "zenpie"}}
            }),
        )
        .as_deref(),
        Some("up__gh_search")
    );
    assert_eq!(
        extract_mcp_called_tool_name(
            "tools/call",
            &json!({
                "name": "zenpie_call_tool",
                "arguments": "{\"name\":\"generate_image\",\"arguments\":{}}"
            }),
        )
        .as_deref(),
        Some("generate_image")
    );

    let mut tb = TraceBuilder::new("inst_local", "mcp");
    tb.trace.request_id = "req_mcp_tool_1".into();
    tb.trace.agent = Some("pi".into());
    tb.trace.key_id = Some("key_pi".into());
    tb.trace.model = None;
    let trace_without_model = tb.finish(200, None);
    let fallback_payload = build_mcp_completed_payload(
        (1_700_000_000_000, "local", 42, Vec::new()),
        (
            "tool:sample-search-plugin::web_search".into(),
            "web_search".into(),
            None,
        ),
        trace_without_model,
    );
    assert_eq!(fallback_payload["target_id"], "web_search");
    assert_eq!(fallback_payload["tool"], "web_search");
    assert_eq!(fallback_payload["model"], "tool:web_search");

    let mut tb2 = TraceBuilder::new("inst_local", "mcp");
    tb2.trace.request_id = "req_mcp_tool_2".into();
    tb2.trace.agent = Some("pi".into());
    tb2.trace.key_id = Some("key_pi".into());
    tb2.trace.model = Some("web_search".into());
    let trace_with_model = tb2.finish(200, None);
    let normal_payload = build_mcp_completed_payload(
        (1_700_000_000_000, "local", 35, Vec::new()),
        (
            "tool:sample-search-plugin::web_search".into(),
            "web_search".into(),
            None,
        ),
        trace_with_model,
    );
    assert_eq!(normal_payload["target_id"], "web_search");
    assert_eq!(normal_payload["tool"], "web_search");
    assert_eq!(normal_payload["model"], "web_search");
}

#[tokio::test]
async fn mcp_handshake_and_discovery_do_not_emit_inflight_noise_while_tool_call_tracks_tool_name() {
    struct MockSearchTools;
    impl SlotHandler for MockSearchTools {
        fn invoke<'a>(
            &'a self,
            _ctx: &'a CallContext,
            op: &'a str,
            payload: &'a [u8],
        ) -> BoxFuture<'a, Result<Vec<u8>, BusError>> {
            let req: Value = serde_json::from_slice(payload).unwrap_or(Value::Null);
            let out = match op {
                "discover-tools" => json!([{
                    "name": "web_search",
                    "description": "Search the web",
                    "input_schema": {"type": "object"}
                }]),
                "load-tool-schema" => json!({
                    "type": "object",
                    "properties": {"q": {"type": "string"}}
                }),
                "call-tool" => {
                    let q = req["arguments"]["q"].as_str().unwrap_or("");
                    json!({
                        "content": [{"type": "text", "text": format!("results for {q}")}],
                        "isError": false
                    })
                }
                _ => return Box::pin(async { Err(BusError::NoActivePlugin(Slot::Tools)) }),
            };
            let bytes = serde_json::to_vec(&out).unwrap_or_default();
            Box::pin(async move { Ok(bytes) })
        }
    }

    let tmp = tempfile::tempdir().expect("tempdir");
    let dirs = Dirs::under(tmp.path());
    dirs.ensure().expect("ensure dirs");
    let key = MasterKey::generate().expect("key");
    let mut cfg = GatewayConfig::default();
    let api_secret = "zp_test_mcp_secret";
    cfg.api_keys.push(ApiKeyRecord {
        id: "key_pi".into(),
        label: "pi".into(),
        sha256: hash_secret(api_secret),
        agent: Some("pi".into()),
        models: Vec::new(),
        allowed_zones: Vec::new(),
        allowed_envs: Vec::new(),
        profile: None,
        created_at: 1,
    });
    let guard = Arc::new(CrashGuard::open(&dirs.state).expect("guard"));
    let shared = Shared::new(SharedInit {
        dirs,
        instance_id: "inst-mcp-noise-test".into(),
        key,
        config: cfg,
        host_policy: HostPolicy::default(),
        http_policy: HttpPolicy::default(),
        allow_stdio_mcp: false,
        guard,
        safe_mode: false,
    })
    .expect("shared");

    let phases: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let phases_sink = Arc::clone(&phases);
    shared.inflight.set_emit_sink(Arc::new(move |ev| {
        phases_sink.lock().expect("lock").push(ev);
    }));
    shared
        .bus
        .activate_multi(
            Slot::Tools,
            "sample-search-plugin",
            Arc::new(MockSearchTools),
        )
        .expect("activate sample-search-plugin");

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    let mcp_url = format!("http://{addr}/mcp");
    let app = router(Arc::clone(&shared));
    let srv = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let client =
        zenpie_core::net::http_client(&zenpie_core::net::NetConfig::default()).expect("client");

    for payload in [
        json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-06-18"}}),
        json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
        json!({"jsonrpc": "2.0", "id": 2, "method": "ping"}),
        json!({"jsonrpc": "2.0", "id": 3, "method": "tools/list"}),
        json!({"jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": {"name": "zenpie_find_tools", "arguments": {"query": "search"}}}),
    ] {
        let resp = client
            .post(&mcp_url)
            .header("authorization", format!("Bearer {api_secret}"))
            .header("content-type", "application/json")
            .body(payload.to_string())
            .send()
            .await
            .expect("send control");
        assert!(resp.status().is_success(), "method failed: {payload}");
    }

    assert!(
        phases.lock().expect("lock").is_empty(),
        "MCP handshake/discovery must not register or flash in-flight items"
    );
    assert_eq!(shared.inflight.active_count(), 0);

    let call_resp = client
        .post(&mcp_url)
        .header("authorization", format!("Bearer {api_secret}"))
        .header("content-type", "application/json")
        .body(
            json!({
                "jsonrpc": "2.0",
                "id": 5,
                "method": "tools/call",
                "params": {"name": "web_search", "arguments": {"q": "zenpie"}}
            })
            .to_string(),
        )
        .send()
        .await
        .expect("send tools/call");
    assert_eq!(call_resp.status(), reqwest::StatusCode::OK);
    let call_body: Value =
        serde_json::from_slice(&call_resp.bytes().await.expect("bytes")).expect("json");
    assert_eq!(
        call_body["result"]["content"][0]["text"],
        "results for zenpie"
    );

    let recorded_phases = phases.lock().expect("lock").clone();
    assert!(
        !recorded_phases.is_empty(),
        "actual tools/call should emit in-flight phase tracking"
    );
    assert!(
        recorded_phases.iter().all(|ev| ev["model"] == "web_search"),
        "in-flight events for tools/call must carry concrete tool name, got {recorded_phases:?}"
    );
    assert_eq!(shared.inflight.active_count(), 0);

    srv.abort();
}

#[test]
fn extract_mcp_called_tool_name_filters_noise_and_strips_plugin_prefix() {
    // Valid direct, prefixed, and unwrapped tool calls
    assert_eq!(
        extract_mcp_called_tool_name("tools/call", &json!({"name": "web_search"})).as_deref(),
        Some("web_search")
    );
    assert_eq!(
        extract_mcp_called_tool_name(
            "tools/call",
            &json!({"name": "tool:sample-plugin::web_search"})
        )
        .as_deref(),
        Some("web_search")
    );
    assert_eq!(
        extract_mcp_called_tool_name(
            "tools/call",
            &json!({
                "name": "zenpie_call_tool",
                "arguments": {"name": "tool:sample-plugin::fetch_page", "arguments": {}}
            })
        )
        .as_deref(),
        Some("fetch_page")
    );

    // Non-tools/call MCP control methods must never register as tool calls
    for method in [
        "initialize",
        "ping",
        "tools/list",
        "resources/list",
        "resources/templates/list",
        "prompts/list",
        "roots/list",
        "logging/setLevel",
        "completion/complete",
        "notifications/initialized",
        "notifications/tools/list_changed",
    ] {
        assert_eq!(
            extract_mcp_called_tool_name(method, &json!({"name": "web_search"})),
            None,
            "control method {method} must be rejected"
        );
    }

    // Blank, placeholder, control, and meta-discovery targets rejected both directly & wrapped
    for noisy in [
        "",
        "   ",
        "—",
        "–",
        "-",
        "tools/call",
        "zenpie_find_tools",
        "initialize",
        "ping",
        "tools/list",
        "resources/list",
        "resources/templates/list",
        "prompts/list",
        "roots/list",
        "logging/setLevel",
        "completion/complete",
        "notifications/initialized",
        "tool:sample-plugin::",
        "tool:sample-plugin::zenpie_find_tools",
        "tool:sample-plugin::—",
    ] {
        assert_eq!(
            extract_mcp_called_tool_name("tools/call", &json!({"name": noisy})),
            None,
            "direct noisy target {noisy:?} must be rejected"
        );
        assert_eq!(
            extract_mcp_called_tool_name(
                "tools/call",
                &json!({"name": "zenpie_call_tool", "arguments": {"name": noisy}})
            ),
            None,
            "wrapped noisy target {noisy:?} must be rejected"
        );
    }
}
