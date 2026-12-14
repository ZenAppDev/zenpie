//! Gemini 路径解析、鉴权提取、透传头清洗、动态工具检索与三协议流式遥测单元测试。

use std::sync::Arc;
use std::time::Instant;

use axum::http::{HeaderMap, HeaderValue, StatusCode};
use base64::Engine as _;
use serde_json::Value;

use super::auth::{error_payload, presented_api_key, presented_api_key_for};
use super::mcp::matches_find_tools_query;
use super::route_resolve::collect_forward_headers_with_extra;
use super::telemetry::{StreamTelemetryTracker, count_offered_tools};
use super::{InboundProtocol, sanitize_query_api_key};
use crate::gateway::protocol::table::{ActionParseArgs, parse_action_path_target};
use crate::gateway::protocol::tests::test_telemetry_spec;

fn parse_gemini_target(
    publisher: Option<&str>,
    rest: &str,
    sanitized_query: Option<String>,
    query_api_key: Option<String>,
) -> Result<super::PathModelTarget, String> {
    parse_action_path_target(ActionParseArgs {
        publisher,
        rest,
        non_stream_action: "generateContent",
        stream_action: "streamGenerateContent",
        canonical_template: "/v1beta/models/{model}:{action}",
        sanitized_query,
        query_api_key,
    })
}

fn sanitize_gemini_query(raw: Option<&str>) -> (Option<String>, Option<String>) {
    sanitize_query_api_key(raw)
}

fn proto_oai_chat() -> InboundProtocol {
    InboundProtocol::openai_chat()
}

fn proto_oai_resp() -> InboundProtocol {
    InboundProtocol::from_id("openai_responses")
}

fn proto_anthropic() -> InboundProtocol {
    InboundProtocol::from_id("anthropic")
}

fn proto_gemini() -> InboundProtocol {
    InboundProtocol {
        id: "gemini".into(),
        error_style: crate::gateway::protocol::ErrorStyle::GoogleRpc,
        is_passthrough: false,
        auth_headers: vec!["x-goog-api-key".into()],
        allow_query_api_key: true,
        supports_native_web_search_with_function_tools: false,
        model_in_path: true,
    }
}

#[test]
fn gemini_target_parses_standard_slashed_encoded_and_publisher_paths() {
    let (q, k) = sanitize_gemini_query(Some("alt=sse&key=zpk_secret_123&foo=bar"));
    assert_eq!(q.as_deref(), Some("alt=sse&foo=bar"));
    assert_eq!(k.as_deref(), Some("zpk_secret_123"));

    let t = parse_gemini_target(None, "gemini-2.5-pro:streamGenerateContent", q, k)
        .expect("standard gemini path");
    assert_eq!(t.model, "gemini-2.5-pro");
    assert_eq!(t.action, "streamGenerateContent");
    assert!(t.is_stream());
    assert_eq!(
        t.canonical_path("google/gemini-2.5-pro"),
        "/v1beta/models/google/gemini-2.5-pro:streamGenerateContent?alt=sse&foo=bar"
    );

    let t2 = parse_gemini_target(None, "google/gemini-2.5-pro:generateContent", None, None)
        .expect("slashed model id");
    assert_eq!(t2.model, "google/gemini-2.5-pro");
    assert!(!t2.is_stream());
    assert_eq!(
        t2.canonical_path(&t2.model),
        "/v1beta/models/google/gemini-2.5-pro:generateContent"
    );

    let t3 = parse_gemini_target(
        None,
        "google%2Fgemini-2.5-flash:streamGenerateContent",
        Some("alt=sse".into()),
        None,
    )
    .expect("percent-encoded slash");
    assert_eq!(t3.model, "google/gemini-2.5-flash");

    let t4 = parse_gemini_target(Some("google"), "gemini-2.5-pro:generateContent", None, None)
        .expect("vertex publisher path");
    assert_eq!(t4.model, "google/gemini-2.5-pro");

    let t5 = parse_gemini_target(None, "models/gemini-2.5-pro:generateContent", None, None)
        .expect("duplicate models prefix normalized");
    assert_eq!(t5.model, "gemini-2.5-pro");
}

#[test]
fn gemini_target_rejects_traversal_unknown_actions_and_malformed_inputs() {
    for bad in [
        "gemini-2.5-pro",
        "gemini-2.5-pro:countTokens",
        "gemini-2.5-pro:embedContent",
        ":generateContent",
        "../secret:generateContent",
        "google/../secret:generateContent",
        "google//gemini:generateContent",
        "/gemini-2.5-pro:generateContent",
        "google/gemini%2F..:generateContent",
        "google/gemini%00:generateContent",
        "bad:model:generateContent",
        "bad%ZZ:generateContent",
    ] {
        assert!(
            parse_gemini_target(None, bad, None, None).is_err(),
            "should reject `{bad}`"
        );
    }
    assert!(
        parse_gemini_target(Some("../bad"), "gemini-2.5-pro:generateContent", None, None).is_err()
    );
    assert!(
        parse_gemini_target(
            Some("google"),
            "nested/gemini-2.5-pro:generateContent",
            None,
            None
        )
        .is_err()
    );
}

#[test]
fn sanitize_query_strips_all_key_params_case_insensitively() {
    let (q, k) = sanitize_gemini_query(Some("key=zpk_first&alt=sse&KEY=zpk_second"));
    assert_eq!(q.as_deref(), Some("alt=sse"));
    assert_eq!(k.as_deref(), Some("zpk_first"));

    let (q2, k2) = sanitize_gemini_query(Some("key=zpk_only"));
    assert_eq!(q2, None);
    assert_eq!(k2.as_deref(), Some("zpk_only"));
}

#[test]
fn api_key_extraction_supports_bearer_x_api_key_x_goog_api_key_and_query() {
    let gemini = proto_gemini();
    let mut h = HeaderMap::new();
    h.insert("x-goog-api-key", HeaderValue::from_static("zpk_goog"));
    assert_eq!(presented_api_key(&h), None);
    assert_eq!(presented_api_key_for(&h, None, &gemini), Some("zpk_goog"));
    assert_eq!(
        presented_api_key_for(&h, Some("zpk_query"), &gemini),
        Some("zpk_goog"),
        "header takes precedence over query param"
    );

    let empty = HeaderMap::new();
    assert_eq!(
        presented_api_key_for(&empty, Some("zpk_query"), &gemini),
        Some("zpk_query")
    );
}

#[test]
fn gemini_error_payload_uses_google_status_and_numeric_code() {
    let err = error_payload(
        &proto_gemini(),
        StatusCode::NOT_FOUND,
        "model_not_found",
        "missing".into(),
    );
    assert_eq!(err["error"]["code"], 404);
    assert_eq!(err["error"]["status"], "NOT_FOUND");
    assert_eq!(err["error"]["type"], "model_not_found");
    assert_eq!(err["error"]["message"], "missing");

    let oa = error_payload(
        &proto_oai_chat(),
        StatusCode::NOT_FOUND,
        "model_not_found",
        "missing".into(),
    );
    assert_eq!(oa["error"]["code"], "model_not_found");
    assert_eq!(oa["error"]["type"], "model_not_found");
}

#[test]
fn forward_headers_preserve_native_user_agent_and_strip_credentials_and_hop_headers() {
    let mut h = HeaderMap::new();
    h.insert(
        "user-agent",
        HeaderValue::from_static("claude-cli/2.1.0 (external, cli)"),
    );
    h.insert("content-type", HeaderValue::from_static("application/json"));
    h.insert("accept", HeaderValue::from_static("text/event-stream"));
    h.insert(
        "anthropic-beta",
        HeaderValue::from_static("prompt-caching-2024-07-31"),
    );
    h.insert(
        "x-goog-api-client",
        HeaderValue::from_static("genai-js/0.24.0"),
    );
    h.insert("x-stainless-os", HeaderValue::from_static("Windows"));
    h.insert("originator", HeaderValue::from_static("codex_cli_rs"));
    // 凭据、逐跳、压缩与内部联邦头不得透传
    h.insert("authorization", HeaderValue::from_static("Bearer zpk_gw"));
    h.insert("x-api-key", HeaderValue::from_static("zpk_gw"));
    h.insert("x-goog-api-key", HeaderValue::from_static("zpk_gw"));
    h.insert("cookie", HeaderValue::from_static("sid=1"));
    h.insert("host", HeaderValue::from_static("127.0.0.1:3625"));
    h.insert("content-length", HeaderValue::from_static("42"));
    h.insert("accept-encoding", HeaderValue::from_static("gzip, br"));
    h.insert("x-zenpie-via", HeaderValue::from_static("inst_a"));

    let extra_auth = vec!["x-goog-api-key".to_string()];
    let forwarded = collect_forward_headers_with_extra(&h, &extra_auth);
    let names: Vec<&str> = forwarded
        .iter()
        .filter_map(|v| v.get("name").and_then(Value::as_str))
        .collect();
    for kept in [
        "user-agent",
        "content-type",
        "accept",
        "anthropic-beta",
        "x-goog-api-client",
        "x-stainless-os",
        "originator",
    ] {
        assert!(
            names.contains(&kept),
            "should preserve `{kept}`, got {names:?}"
        );
    }
    for dropped in [
        "authorization",
        "x-api-key",
        "x-goog-api-key",
        "cookie",
        "host",
        "content-length",
        "accept-encoding",
        "x-zenpie-via",
    ] {
        assert!(
            !names.contains(&dropped),
            "should strip `{dropped}`, got {names:?}"
        );
    }
    let ua_b64 = forwarded
        .iter()
        .find(|v| v.get("name").and_then(Value::as_str) == Some("user-agent"))
        .and_then(|v| v.get("value").and_then(Value::as_str))
        .expect("ua");
    let ua_decoded = base64::engine::general_purpose::STANDARD
        .decode(ua_b64)
        .expect("b64");
    assert_eq!(
        String::from_utf8(ua_decoded).expect("utf8"),
        "claude-cli/2.1.0 (external, cli)"
    );
}

#[test]
fn find_tools_query_matches_dynamic_web_search_and_web_fetch_queries() {
    let ws_desc = "Search the web (web_search) and return ranked results.";
    let fetch_desc = "Fetch and extract readable content from a web page URL (web_fetch / fetch).";

    for q in ["", "web_search", "web search", "search web", "SEARCH"] {
        assert!(
            matches_find_tools_query(q, "web_search", ws_desc),
            "query `{q}` should match web_search"
        );
    }
    for q in [
        "",
        "fetch",
        "web_fetch",
        "web fetch",
        "fetch url",
        "extract",
    ] {
        assert!(
            matches_find_tools_query(q, "fetch", fetch_desc),
            "query `{q}` should match fetch"
        );
    }
    assert!(!matches_find_tools_query(
        "database sql",
        "fetch",
        fetch_desc
    ));
}

#[test]
fn telemetry_openai_streaming_and_non_streaming_extracts_ttft_tokens_and_cache() {
    let mut tracker = StreamTelemetryTracker::with_spec(
        proto_oai_chat(),
        Some(test_telemetry_spec("openai_chat")),
        true,
        Instant::now(),
    );
    // 首包仅含 role 预热，不应误判为首字 TTFT
    assert!(!tracker.feed_at(
        b"data: {\"choices\":[{\"delta\":{\"role\":\"assistant\",\"content\":\"\"}}]}\n\n",
        120
    ));
    assert_eq!(tracker.ttft_ms, None);

    // 跨分片边界到达的首个真实内容块触发 TTFT
    assert!(!tracker.feed_at(b"data: {\"choices\":[{\"delta\":{\"con", 210));
    assert!(tracker.feed_at(b"tent\":\"Hello\"}}]}\n\n", 260));
    assert_eq!(tracker.ttft_ms, Some(260));

    // 尾包携带 usage + prompt_tokens_details.cached_tokens
    assert!(!tracker.feed_at(
        b"data: {\"choices\":[],\"usage\":{\"prompt_tokens\":1200,\"completion_tokens\":180,\"prompt_tokens_details\":{\"cached_tokens\":900,\"cache_creation_tokens\":100}}}\n\ndata: [DONE]\n\n",
        1_460
    ));
    let tel = tracker.finish_at(1_500);
    assert_eq!(tel.ttft_ms, Some(260));
    assert_eq!(tel.total_ms, Some(1_500));
    assert_eq!(tel.input_tokens, Some(1_200));
    assert_eq!(tel.output_tokens, Some(180));
    assert_eq!(tel.cache_read_tokens, Some(900));
    assert_eq!(tel.cache_write_tokens, Some(100));

    // OpenAI Responses API 流式事件
    let mut resp_api = StreamTelemetryTracker::with_spec(
        proto_oai_chat(),
        Some(test_telemetry_spec("openai_chat")),
        true,
        Instant::now(),
    );
    assert!(!resp_api.feed_at(b"data: {\"type\":\"response.created\"}\n\n", 80));
    assert!(resp_api.feed_at(
        b"data: {\"type\":\"response.output_text.delta\",\"delta\":\"Hi\"}\n\n",
        310
    ));
    resp_api.feed_at(
        b"data: {\"type\":\"response.completed\",\"response\":{\"usage\":{\"input_tokens\":500,\"output_tokens\":90,\"input_tokens_details\":{\"cached_tokens\":400}}}}\n\n",
        980,
    );
    let rtel = resp_api.finish_at(1_000);
    assert_eq!(rtel.ttft_ms, Some(310));
    assert_eq!(rtel.input_tokens, Some(500));
    assert_eq!(rtel.output_tokens, Some(90));
    assert_eq!(rtel.cache_read_tokens, Some(400));

    // 非流式 JSON（含 DeepSeek prompt_cache_hit_tokens 变体）
    let mut non_stream = StreamTelemetryTracker::with_spec(
        proto_oai_chat(),
        Some(test_telemetry_spec("openai_chat")),
        false,
        Instant::now(),
    );
    non_stream.feed_at(
        br#"{"id":"cmpl_1","choices":[{"message":{"content":"ok"}}],"usage":{"prompt_tokens":800,"completion_tokens":64,"prompt_cache_hit_tokens":640}}"#,
        720,
    );
    let ntel = non_stream.finish_at(730);
    assert_eq!(ntel.ttft_ms, None);
    assert_eq!(ntel.total_ms, Some(730));
    assert_eq!(ntel.input_tokens, Some(800));
    assert_eq!(ntel.output_tokens, Some(64));
    assert_eq!(ntel.cache_read_tokens, Some(640));
}

#[test]
fn telemetry_anthropic_streaming_and_non_streaming_normalizes_cache_tokens() {
    let mut tracker = StreamTelemetryTracker::with_spec(
        proto_anthropic(),
        Some(test_telemetry_spec("anthropic")),
        true,
        Instant::now(),
    );
    // message_start 仅含元数据和初始 input/cache usage，不应触发 TTFT
    assert!(!tracker.feed_at(
        b"event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":50,\"cache_creation_input_tokens\":200,\"cache_read_input_tokens\":750,\"output_tokens\":1}}}\n\n",
        140
    ));
    assert_eq!(tracker.ttft_ms, None);

    // content_block_delta 首个文本块触发 TTFT
    assert!(tracker.feed_at(
        b"event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\"Hello\"}}\n\n",
        320
    ));
    // message_delta 回传最终累计 output_tokens
    assert!(!tracker.feed_at(
        b"event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":160}}\n\n",
        1_320
    ));
    let tel = tracker.finish_at(1_320);
    assert_eq!(tel.ttft_ms, Some(320));
    assert_eq!(tel.total_ms, Some(1_320));
    // 统一归一化总输入 Token = 50 + 200 + 750 = 1000
    assert_eq!(tel.input_tokens, Some(1_000));
    assert_eq!(tel.output_tokens, Some(160));
    assert_eq!(tel.cache_read_tokens, Some(750));
    assert_eq!(tel.cache_write_tokens, Some(200));

    // 非流式 /v1/messages JSON
    let mut non_stream = StreamTelemetryTracker::with_spec(
        proto_anthropic(),
        Some(test_telemetry_spec("anthropic")),
        false,
        Instant::now(),
    );
    non_stream.feed_at(
        br#"{"id":"msg_1","content":[{"type":"text","text":"done"}],"usage":{"input_tokens":100,"cache_read_input_tokens":300,"cache_creation_input_tokens":100,"output_tokens":45}}"#,
        850,
    );
    let ntel = non_stream.finish_at(860);
    assert_eq!(ntel.ttft_ms, None);
    assert_eq!(ntel.input_tokens, Some(500));
    assert_eq!(ntel.output_tokens, Some(45));
    assert_eq!(ntel.cache_read_tokens, Some(300));
    assert_eq!(ntel.cache_write_tokens, Some(100));
}

#[test]
fn telemetry_gemini_sse_and_json_array_extracts_usage_metadata_and_cache() {
    // 1) ?alt=sse 流式响应
    let mut sse = StreamTelemetryTracker::with_spec(
        proto_gemini(),
        Some(test_telemetry_spec("gemini")),
        true,
        Instant::now(),
    );
    assert!(sse.feed_at(
        b"data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"Hi\"}]}}],\"usageMetadata\":{\"promptTokenCount\":900,\"candidatesTokenCount\":10,\"cachedContentTokenCount\":600}}\n\n",
        280
    ));
    sse.feed_at(
        b"data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\" there\"}]}}],\"usageMetadata\":{\"promptTokenCount\":900,\"candidatesTokenCount\":120,\"thoughtsTokenCount\":30,\"cachedContentTokenCount\":600}}\n\n",
        1_080
    );
    let stel = sse.finish_at(1_100);
    assert_eq!(stel.ttft_ms, Some(280));
    assert_eq!(stel.input_tokens, Some(900));
    assert_eq!(stel.output_tokens, Some(150));
    assert_eq!(stel.cache_read_tokens, Some(600));

    // 2) 无 ?alt=sse 的 JSON 数组流式响应（expect_stream = true 必须保留首块 TTFT）
    let mut arr = StreamTelemetryTracker::with_spec(
        proto_gemini(),
        Some(test_telemetry_spec("gemini")),
        false,
        Instant::now(),
    )
    .with_expect_stream(true);
    assert!(arr.feed_at(
        br#"[{"candidates":[{"content":{"parts":[{"text":"A"}]}}]},"#,
        190
    ));
    arr.feed_at(
        br#"{"candidates":[{"content":{"parts":[{"text":"B"}]}}],"usageMetadata":{"promptTokenCount":400,"candidatesTokenCount":50,"cachedContentTokenCount":250}}]"#,
        690,
    );
    let atel = arr.finish_at(700);
    assert_eq!(atel.ttft_ms, Some(190));
    assert_eq!(atel.input_tokens, Some(400));
    assert_eq!(atel.output_tokens, Some(50));
    assert_eq!(atel.cache_read_tokens, Some(250));

    // 3) 非流式 Gemini JSON 响应（expect_stream = false）绝不触发 json_chunk_ttft_markers 或首块兜底
    let mut non_stream_gm = StreamTelemetryTracker::with_spec(
        proto_gemini(),
        Some(test_telemetry_spec("gemini")),
        false,
        Instant::now(),
    );
    assert!(!non_stream_gm.feed_at(
        br#"{"modelVersion":"gm-2.5-pro","candidates":[{"content":{"parts":[{"text":"Done"}]}}],"usageMetadata":{"promptTokenCount":200,"candidatesTokenCount":40}}"#,
        4_800
    ));
    let ngtel = non_stream_gm.finish_at(4_810);
    assert_eq!(ngtel.ttft_ms, None);
    assert_eq!(ngtel.total_ms, Some(4_810));
    assert_eq!(ngtel.served_model.as_deref(), Some("gm-2.5-pro"));
    assert_eq!(ngtel.output_tokens, Some(40));
}

#[test]
fn telemetry_captures_served_model_reasoning_tokens_observed_and_stop_reason_across_protocols() {
    // 1) OpenAI Chat streaming with reasoning_content + completion_tokens_details.reasoning_tokens
    let mut oai = StreamTelemetryTracker::with_spec(
        proto_oai_chat(),
        Some(test_telemetry_spec("openai_chat")),
        true,
        Instant::now(),
    );
    oai.feed_at(
        b"data: {\"model\":\"o3-2025-04-16\",\"choices\":[{\"delta\":{\"reasoning_content\":\"hmm\"}}]}\n\n",
        100,
    );
    oai.feed_at(
        b"data: {\"model\":\"o3-2025-04-16\",\"choices\":[{\"delta\":{\"content\":\"42\"},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":100,\"completion_tokens\":80,\"completion_tokens_details\":{\"reasoning_tokens\":60}}}\n\n",
        500,
    );
    let otel = oai.finish_at(520);
    assert_eq!(otel.served_model.as_deref(), Some("o3-2025-04-16"));
    assert_eq!(otel.reasoning_tokens, Some(60));
    assert!(otel.reasoning_observed);
    assert_eq!(otel.stop_reason.as_deref(), Some("stop"));

    // 2) OpenAI Responses API with output_tokens_details.reasoning_tokens
    let mut resp = StreamTelemetryTracker::with_spec(
        proto_oai_resp(),
        Some(test_telemetry_spec("openai_responses")),
        true,
        Instant::now(),
    );
    resp.feed_at(
        b"data: {\"type\":\"response.reasoning_text.delta\",\"delta\":\"plan\"}\n\n",
        120,
    );
    resp.feed_at(
        b"data: {\"type\":\"response.completed\",\"response\":{\"model\":\"gpt-5-2026-01-01\",\"status\":\"completed\",\"usage\":{\"input_tokens\":200,\"output_tokens\":90,\"output_tokens_details\":{\"reasoning_tokens\":50}}}}\n\n",
        800,
    );
    let rtel = resp.finish_at(820);
    assert_eq!(rtel.served_model.as_deref(), Some("gpt-5-2026-01-01"));
    assert_eq!(rtel.reasoning_tokens, Some(50));
    assert!(rtel.reasoning_observed);
    assert_eq!(rtel.stop_reason.as_deref(), Some("completed"));

    // 3) Anthropic Messages streaming with thinking delta (no separate reasoning token count)
    let mut ant = StreamTelemetryTracker::with_spec(
        proto_anthropic(),
        Some(test_telemetry_spec("anthropic")),
        true,
        Instant::now(),
    );
    ant.feed_at(
        b"data: {\"type\":\"message_start\",\"message\":{\"model\":\"claude-sonnet-4-6-20260201\",\"usage\":{\"input_tokens\":100,\"output_tokens\":1}}}\n\n",
        100,
    );
    ant.feed_at(
        b"data: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"thinking_delta\",\"thinking\":\"step 1\"}}\n\n",
        200,
    );
    ant.feed_at(
        b"data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":75}}\n\n",
        900,
    );
    let atel = ant.finish_at(920);
    assert_eq!(
        atel.served_model.as_deref(),
        Some("claude-sonnet-4-6-20260201")
    );
    assert_eq!(atel.reasoning_tokens, None);
    assert!(atel.reasoning_observed);
    assert_eq!(atel.stop_reason.as_deref(), Some("end_turn"));

    // 4) Gemini SSE with modelVersion + thoughtsTokenCount + finishReason
    let mut gem = StreamTelemetryTracker::with_spec(
        proto_gemini(),
        Some(test_telemetry_spec("gemini")),
        true,
        Instant::now(),
    );
    gem.feed_at(
        b"data: {\"modelVersion\":\"gemini-2.5-pro-001\",\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"done\"}]},\"finishReason\":\"STOP\"}],\"usageMetadata\":{\"promptTokenCount\":300,\"candidatesTokenCount\":50,\"thoughtsTokenCount\":120}}\n\n",
        600,
    );
    let gtel = gem.finish_at(620);
    assert_eq!(gtel.served_model.as_deref(), Some("gemini-2.5-pro-001"));
    assert_eq!(gtel.reasoning_tokens, Some(120));
    assert!(gtel.reasoning_observed);
    assert_eq!(gtel.stop_reason.as_deref(), Some("STOP"));
}

#[test]
fn telemetry_extracts_tool_calls_across_all_four_protocols_and_counts_offered_tools() {
    use serde_json::json;
    use zenpie_api::TraceToolCall;

    let tc = |name: &str, kind: &str, count: u32| TraceToolCall {
        name: name.into(),
        kind: kind.into(),
        count,
    };

    let oai_spec = test_telemetry_spec("openai_chat");
    let resp_spec = test_telemetry_spec("openai_responses");
    let ant_spec = test_telemetry_spec("anthropic");
    let gem_spec = test_telemetry_spec("gemini");

    // 0) Inbound tools_offered counting
    assert_eq!(
        count_offered_tools(&proto_oai_chat(), Some(&oai_spec), &json!({})),
        None
    );
    assert_eq!(
        count_offered_tools(&proto_oai_chat(), Some(&oai_spec), &json!({"tools": []})),
        None
    );
    assert_eq!(
        count_offered_tools(
            &proto_oai_chat(),
            Some(&oai_spec),
            &json!({"tools": [{"type": "function"}, {"type": "function"}]})
        ),
        Some(2)
    );
    assert_eq!(
        count_offered_tools(
            &proto_oai_resp(),
            Some(&resp_spec),
            &json!({"tools": [{"type": "function"}, {"type": "custom"}, {"type": "web_search"}]})
        ),
        Some(3)
    );
    assert_eq!(
        count_offered_tools(
            &proto_anthropic(),
            Some(&ant_spec),
            &json!({"tools": [{"name": "read"}]})
        ),
        Some(1)
    );
    assert_eq!(
        count_offered_tools(
            &proto_gemini(),
            Some(&gem_spec),
            &json!({"tools": [{"functionDeclarations": [{"name": "a"}, {"name": "b"}]}, {"googleSearch": {}}]})
        ),
        Some(3)
    );

    // 1) OpenAI Chat streaming (dedup by index across chunks) & non-streaming
    let mut oai_sse = StreamTelemetryTracker::with_spec(
        proto_oai_chat(),
        Some(oai_spec.clone()),
        true,
        Instant::now(),
    );
    oai_sse.feed_at(
        br#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_1","type":"function","function":{"name":"read","arguments":""}}]}}]}"#,
        100,
    );
    oai_sse.feed_at(b"\n\n", 100);
    oai_sse.feed_at(
        br#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"name":"read","arguments":"{\"p\":1}"}}]}}]}"#,
        120,
    );
    oai_sse.feed_at(b"\n\n", 120);
    oai_sse.feed_at(
        br#"data: {"choices":[{"delta":{"tool_calls":[{"index":1,"id":"call_2","type":"function","function":{"name":"grep","arguments":"{}"}}]}}]}"#,
        140,
    );
    oai_sse.feed_at(b"\n\n", 140);
    oai_sse.feed_at(
        br#"data: {"choices":[{"delta":{"tool_calls":[{"index":2,"id":"call_3","type":"function","function":{"name":"read","arguments":"{}"}}]}}]}"#,
        160,
    );
    oai_sse.feed_at(b"\n\n", 160);
    assert_eq!(
        oai_sse.finish_at(200).tool_calls,
        vec![tc("read", "function", 2), tc("grep", "function", 1)]
    );

    let mut oai_json = StreamTelemetryTracker::with_spec(
        proto_oai_chat(),
        Some(oai_spec.clone()),
        false,
        Instant::now(),
    );
    oai_json.feed_at(
        br#"{"choices":[{"message":{"tool_calls":[{"id":"c1","type":"function","function":{"name":"bash"}},{"id":"c2","type":"function","function":{"name":"bash"}}]}}]}"#,
        100,
    );
    assert_eq!(
        oai_json.finish_at(120).tool_calls,
        vec![tc("bash", "function", 2)]
    );

    // 2) OpenAI Responses streaming (dedup across added/done/completed) & non-streaming
    let mut resp_sse = StreamTelemetryTracker::with_spec(
        proto_oai_resp(),
        Some(resp_spec.clone()),
        true,
        Instant::now(),
    );
    resp_sse.feed_at(
        br#"data: {"type":"response.output_item.added","output_index":0,"item":{"id":"fc_1","type":"function_call","name":"read"}}"#,
        100,
    );
    resp_sse.feed_at(b"\n\n", 100);
    resp_sse.feed_at(
        br#"data: {"type":"response.output_item.done","output_index":0,"item":{"id":"fc_1","type":"function_call","name":"read"}}"#,
        120,
    );
    resp_sse.feed_at(b"\n\n", 120);
    resp_sse.feed_at(
        br#"data: {"type":"response.output_item.done","output_index":1,"item":{"id":"ct_1","type":"custom_tool_call","name":"apply_patch"}}"#,
        140,
    );
    resp_sse.feed_at(b"\n\n", 140);
    resp_sse.feed_at(
        br#"data: {"type":"response.completed","response":{"status":"completed","output":[{"id":"fc_1","type":"function_call","name":"read"},{"id":"ct_1","type":"custom_tool_call","name":"apply_patch"}]}}"#,
        160,
    );
    resp_sse.feed_at(b"\n\n", 160);
    assert_eq!(
        resp_sse.finish_at(180).tool_calls,
        vec![tc("read", "function", 1), tc("apply_patch", "custom", 1)]
    );

    let mut resp_json =
        StreamTelemetryTracker::with_spec(proto_oai_resp(), Some(resp_spec), false, Instant::now());
    resp_json.feed_at(
        br#"{"object":"response","status":"completed","output":[{"id":"fc_a","type":"function_call","name":"edit"},{"id":"fc_b","type":"custom_tool_call","name":"patch"}]}"#,
        100,
    );
    assert_eq!(
        resp_json.finish_at(120).tool_calls,
        vec![tc("edit", "function", 1), tc("patch", "custom", 1)]
    );

    // 3) Anthropic streaming & non-streaming (tool_use + server_tool_use)
    let mut ant_sse = StreamTelemetryTracker::with_spec(
        proto_anthropic(),
        Some(ant_spec.clone()),
        true,
        Instant::now(),
    );
    ant_sse.feed_at(
        br#"data: {"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"tu_1","name":"read"}}"#,
        100,
    );
    ant_sse.feed_at(b"\n\n", 100);
    ant_sse.feed_at(
        br#"data: {"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"tu_1","name":"read"}}"#,
        110,
    );
    ant_sse.feed_at(b"\n\n", 110);
    ant_sse.feed_at(
        br#"data: {"type":"content_block_start","index":1,"content_block":{"type":"server_tool_use","id":"stu_1","name":"web_search"}}"#,
        120,
    );
    ant_sse.feed_at(b"\n\n", 120);
    assert_eq!(
        ant_sse.finish_at(150).tool_calls,
        vec![tc("read", "function", 1), tc("web_search", "server", 1)]
    );

    let mut ant_json =
        StreamTelemetryTracker::with_spec(proto_anthropic(), Some(ant_spec), false, Instant::now());
    ant_json.feed_at(
        br#"{"content":[{"type":"tool_use","id":"t1","name":"grep"},{"type":"server_tool_use","id":"t2","name":"web_search"},{"type":"tool_use","id":"t3","name":"grep"}]}"#,
        100,
    );
    assert_eq!(
        ant_json.finish_at(120).tool_calls,
        vec![tc("grep", "function", 2), tc("web_search", "server", 1)]
    );

    // 4) Gemini streaming & non-streaming
    let mut gem_sse = StreamTelemetryTracker::with_spec(
        proto_gemini(),
        Some(gem_spec.clone()),
        true,
        Instant::now(),
    );
    gem_sse.feed_at(
        br#"data: {"candidates":[{"content":{"parts":[{"functionCall":{"name":"search","args":{}}}]}}]}"#,
        100,
    );
    gem_sse.feed_at(b"\n\n", 100);
    gem_sse.feed_at(
        br#"data: {"candidates":[{"content":{"parts":[{"functionCall":{"name":"search","args":{}}},{"functionCall":{"name":"read","args":{}}}]}}]}"#,
        120,
    );
    gem_sse.feed_at(b"\n\n", 120);
    assert_eq!(
        gem_sse.finish_at(140).tool_calls,
        vec![tc("search", "function", 2), tc("read", "function", 1)]
    );

    let mut gem_json =
        StreamTelemetryTracker::with_spec(proto_gemini(), Some(gem_spec), false, Instant::now());
    gem_json.feed_at(
        br#"{"candidates":[{"content":{"parts":[{"functionCall":{"id":"g1","name":"ls"}},{"functionCall":{"id":"g1","name":"ls"}}]}}]}"#,
        100,
    );
    assert_eq!(
        gem_json.finish_at(120).tool_calls,
        vec![tc("ls", "function", 1)]
    );
}

#[test]
fn telemetry_cache_read_write_aliases_monotonic_merge_and_openai_input_normalization() {
    // 1) OpenAI Chat with protocol-bridge prompt_tokens_details.cache_write_tokens + trailing 0 chunk
    let mut oai_chat = StreamTelemetryTracker::with_spec(
        proto_oai_chat(),
        Some(test_telemetry_spec("openai_chat")),
        true,
        Instant::now(),
    );
    oai_chat.feed_at(
        br#"data: {"choices":[{"delta":{"content":"hi"}}],"usage":{"prompt_tokens":1000,"completion_tokens":20,"prompt_tokens_details":{"cached_tokens":600,"cache_write_tokens":250}}}"#,
        100,
    );
    oai_chat.feed_at(b"\n\n", 100);
    oai_chat.feed_at(
        br#"data: {"choices":[],"usage":{"prompt_tokens":0,"completion_tokens":25,"prompt_tokens_details":{"cached_tokens":0,"cache_write_tokens":0}}}"#,
        200,
    );
    oai_chat.feed_at(b"\n\n", 200);
    let t1 = oai_chat.finish_at(220);
    assert_eq!(t1.input_tokens, Some(1000));
    assert_eq!(t1.output_tokens, Some(25));
    assert_eq!(t1.cache_read_tokens, Some(600));
    assert_eq!(t1.cache_write_tokens, Some(250));

    // 2) OpenAI Responses with input_tokens_details.cache_write_tokens & uncached-only input_tokens normalization
    let mut oai_resp = StreamTelemetryTracker::with_spec(
        proto_oai_resp(),
        Some(test_telemetry_spec("openai_responses")),
        false,
        Instant::now(),
    );
    oai_resp.feed_at(
        br#"{"object":"response","status":"completed","usage":{"input_tokens":120,"output_tokens":40,"input_tokens_details":{"cached_tokens":800,"cache_write_tokens":300}}}"#,
        100,
    );
    let t2 = oai_resp.finish_at(150);
    // 120 < (800 + 300), so normalized total input = 120 + 800 + 300 = 1220
    assert_eq!(t2.input_tokens, Some(1220));
    assert_eq!(t2.cache_read_tokens, Some(800));
    assert_eq!(t2.cache_write_tokens, Some(300));

    // 3) Anthropic message_start with ephemeral_5m + ephemeral_1h cache_creation, followed by message_delta with 0s
    let mut ant = StreamTelemetryTracker::with_spec(
        proto_anthropic(),
        Some(test_telemetry_spec("anthropic")),
        true,
        Instant::now(),
    );
    ant.feed_at(
        br#"data: {"type":"message_start","message":{"usage":{"input_tokens":150,"output_tokens":1,"cache_read_input_tokens":500,"cache_creation":{"ephemeral_5m_input_tokens":200,"ephemeral_1h_input_tokens":100}}}}"#,
        100,
    );
    ant.feed_at(b"\n\n", 100);
    ant.feed_at(
        br#"data: {"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"input_tokens":0,"output_tokens":88,"cache_read_input_tokens":0,"cache_creation_input_tokens":0}}"#,
        300,
    );
    ant.feed_at(b"\n\n", 300);
    let t3 = ant.finish_at(320);
    assert_eq!(t3.cache_read_tokens, Some(500));
    assert_eq!(t3.cache_write_tokens, Some(300));
    assert_eq!(t3.input_tokens, Some(950));
    assert_eq!(t3.output_tokens, Some(88));

    // 4) JSON null short-circuit and zero-shadowing must NOT hide real non-zero fallback fields
    let mut oai_null_zero = StreamTelemetryTracker::with_spec(
        proto_oai_chat(),
        Some(test_telemetry_spec("openai_chat")),
        false,
        Instant::now(),
    );
    oai_null_zero.feed_at(
        br#"{"usage":{"prompt_tokens":null,"input_tokens":1000,"completion_tokens":null,"output_tokens":50,"prompt_tokens_details":{"cached_tokens":null,"cache_write_tokens":0},"cache_read_input_tokens":600,"cache_creation_input_tokens":200}}"#,
        100,
    );
    let t4 = oai_null_zero.finish_at(120);
    assert_eq!(t4.input_tokens, Some(1000));
    assert_eq!(t4.output_tokens, Some(50));
    assert_eq!(t4.cache_read_tokens, Some(600));
    assert_eq!(t4.cache_write_tokens, Some(200));

    let mut ant_zero_shadow = StreamTelemetryTracker::with_spec(
        proto_anthropic(),
        Some(test_telemetry_spec("anthropic")),
        false,
        Instant::now(),
    );
    ant_zero_shadow.feed_at(
        br#"{"usage":{"input_tokens":100,"output_tokens":30,"cache_read_input_tokens":null,"cache_read_tokens":450,"cache_creation_input_tokens":0,"cache_creation":{"ephemeral_5m_input_tokens":180,"ephemeral_1h_input_tokens":70}}}"#,
        100,
    );
    let t5 = ant_zero_shadow.finish_at(120);
    assert_eq!(t5.cache_read_tokens, Some(450));
    assert_eq!(t5.cache_write_tokens, Some(250));
    assert_eq!(t5.input_tokens, Some(800));
}

#[tokio::test]
async fn telemetry_generic_fallback_and_protocol_manager_spec_cache_work_end_to_end() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use zenpie_host::Slot;
    use zenpie_host::bus::{BoxFuture, BusError, CallContext, SlotHandler};

    // 1) Generic fallback without any protocol plugin captures standard usage, model & finish_reason
    let mut generic = StreamTelemetryTracker::new(proto_oai_chat(), true, Instant::now());
    generic.feed_at(
        br#"data: {"model":"gpt-5","choices":[{"delta":{"content":"ok"},"finish_reason":"stop"}],"usage":{"prompt_tokens":40,"completion_tokens":10,"prompt_tokens_details":{"cached_tokens":15}}}"#,
        120,
    );
    generic.feed_at(b"\n\n", 120);
    let gtel = generic.finish_at(140);
    assert_eq!(gtel.ttft_ms, Some(120));
    assert_eq!(gtel.served_model.as_deref(), Some("gpt-5"));
    assert_eq!(gtel.stop_reason.as_deref(), Some("stop"));
    assert_eq!(gtel.input_tokens, Some(40));
    assert_eq!(gtel.output_tokens, Some(10));
    assert_eq!(gtel.cache_read_tokens, Some(15));

    // 2) ProtocolManager caches declarative telemetry_specs per plugin generation (1 call total)
    struct CapsOnlyProto(Arc<AtomicUsize>);
    impl SlotHandler for CapsOnlyProto {
        fn invoke<'a>(
            &'a self,
            _ctx: &'a CallContext,
            method: &'a str,
            _payload: &'a [u8],
        ) -> BoxFuture<'a, Result<Vec<u8>, BusError>> {
            if method == "capabilities" {
                self.0.fetch_add(1, Ordering::SeqCst);
            }
            let out = serde_json::json!({
                "schema_version": 1,
                "protocols": ["openai_chat", "rerank"],
                "pairs": [],
                "supports_strict": true,
                "telemetry_specs": {
                    "openai_chat": {
                        "force_json": false,
                        "model_paths": ["/model"],
                        "error_message_rules": [{"require_pointer": "/error", "paths": ["/error/message"]}],
                        "usage": {
                            "roots": ["/usage"],
                            "merge": "replace",
                            "input_tokens": ["/prompt_tokens", "/input_tokens"],
                            "output_tokens": ["/completion_tokens", "/output_tokens"],
                            "total_tokens": ["/total_tokens"],
                            "input_normalization": "direct",
                            "total_tokens_fallback": true
                        }
                    },
                    "rerank": {
                        "force_json": true,
                        "model_paths": ["/model"],
                        "error_message_rules": [{"require_pointer": "/error", "paths": ["/error/message"]}],
                        "usage": {
                            "roots": ["/meta/billed_units", "/usage"],
                            "merge": "max",
                            "input_tokens": ["/input_tokens", "/search_units"],
                            "output_tokens": ["/output_tokens"],
                            "total_tokens": ["/total_tokens"],
                            "input_normalization": "direct",
                            "total_tokens_fallback": true
                        }
                    }
                }
            });
            let bytes = serde_json::to_vec(&out).unwrap_or_default();
            Box::pin(async move { Ok(bytes) })
        }
    }

    let (_tmp, shared) = super::tests_decision::make_shared();
    let cap_calls = Arc::new(AtomicUsize::new(0));
    shared
        .bus
        .activate(
            Slot::Protocol,
            "custom-proto",
            Arc::new(CapsOnlyProto(Arc::clone(&cap_calls))),
        )
        .expect("activate");

    let s1 = shared
        .protocol
        .telemetry_spec(&shared, "rerank")
        .await
        .expect("rerank spec");
    let s2 = shared
        .protocol
        .telemetry_spec(&shared, "rerank")
        .await
        .expect("cached rerank spec");
    assert_eq!(cap_calls.load(Ordering::SeqCst), 1);
    assert!(Arc::ptr_eq(&s1, &s2));

    let mut rr = StreamTelemetryTracker::with_spec(
        InboundProtocol::from_id("rerank"),
        Some(s1.clone()),
        false,
        Instant::now(),
    );
    rr.feed_at(
        br#"{"model":"rerank-v4","meta":{"billed_units":{"search_units":3}}}"#,
        80,
    );
    let rtel = rr.finish_at(90);
    assert_eq!(rtel.served_model.as_deref(), Some("rerank-v4"));
    assert_eq!(rtel.input_tokens, Some(3));

    let s_oai = shared
        .protocol
        .telemetry_spec(&shared, "openai_chat")
        .await
        .expect("openai_chat spec");
    let mut sse_err =
        StreamTelemetryTracker::with_spec(proto_oai_chat(), Some(s_oai), true, Instant::now());
    sse_err.feed_at(b"data: {\"error\":{\"message\":\"soft warn\"}}\n\n", 50);
    assert_eq!(sse_err.error_message.as_deref(), Some("soft warn"));
}

#[test]
fn generic_fallback_captures_extended_model_paths_and_omits_non_stream_ttft() {
    for (payload, expected) in [
        (
            br#"{"message":{"model":"msg-model-v1"},"usage":{"input_tokens":10,"output_tokens":5}}"#
                .as_slice(),
            "msg-model-v1",
        ),
        (
            br#"{"modelVersion":"ver-model-v2","usage":{"prompt_tokens":12,"completion_tokens":6}}"#
                .as_slice(),
            "ver-model-v2",
        ),
        (
            br#"{"model_version":"snake-model-v3","usage":{"input_tokens":8,"output_tokens":4}}"#
                .as_slice(),
            "snake-model-v3",
        ),
    ] {
        let mut tracker = StreamTelemetryTracker::new(proto_oai_chat(), false, Instant::now());
        tracker.feed_at(payload, 900);
        let tel = tracker.finish_at(910);
        assert_eq!(tel.served_model.as_deref(), Some(expected));
        assert_eq!(tel.ttft_ms, None);
    }
}

#[test]
fn telemetry_auto_mode_detects_sse_keepalive_comment_prefix() {
    let mut tracker = StreamTelemetryTracker::with_spec(
        proto_oai_chat(),
        Some(test_telemetry_spec("openai_chat")),
        false,
        Instant::now(),
    )
    .with_expect_stream(true);

    // Leading SSE comment keepalive must switch Auto -> Sse without triggering TTFT.
    assert!(!tracker.feed_at(b": OPENROUTER PROCESSING\n\n", 50));
    assert_eq!(tracker.ttft_ms, None);

    assert!(tracker.feed_at(
        b"data: {\"model\":\"served-after-keepalive\",\"choices\":[{\"delta\":{\"content\":\"Hi\"}}]}\n\n",
        240
    ));
    let tel = tracker.finish_at(300);
    assert_eq!(tel.ttft_ms, Some(240));
    assert_eq!(tel.served_model.as_deref(), Some("served-after-keepalive"));
}
