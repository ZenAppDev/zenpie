use axum::body::Bytes;

use super::*;

#[tokio::test]
async fn tap_upstream_served_model_captures_bytes_sse_and_json_array_zero_copy() {
    // 1) Body::Bytes single JSON (Anthropic message.model & Gemini modelVersion)
    let (body, slot) = tap_upstream_served_model(
        Body::from_bytes(r#"{"message":{"model":"actual-upstream-a"}}"#),
        None,
    );
    assert_eq!(
        slot.lock().expect("lock").as_deref(),
        Some("actual-upstream-a")
    );
    assert_eq!(
        body.collect().await.expect("collect"),
        br#"{"message":{"model":"actual-upstream-a"}}"#
    );

    let (body, slot) = tap_upstream_served_model(
        Body::from_bytes(r#"{"modelVersion":"actual-upstream-gm","candidates":[]}"#),
        None,
    );
    assert_eq!(
        slot.lock().expect("lock").as_deref(),
        Some("actual-upstream-gm")
    );
    assert!(!body.collect().await.expect("collect").is_empty());

    // 2) Body::Channel SSE stream forwards every chunk untouched and captures served_model
    let (tx, ch_body) = Body::channel(8);
    let (tapped, slot) = tap_upstream_served_model(ch_body, None);
    tx.send(Ok(Bytes::from_static(
        b"data: {\"id\":\"1\",\"model\":\"upstream-sse-v2\",\"choices\":[]}\n\n",
    )))
    .await
    .expect("send1");
    tx.send(Ok(Bytes::from_static(b"data: [DONE]\n\n")))
        .await
        .expect("send2");
    drop(tx);
    let collected = tapped.collect().await.expect("collect sse");
    assert_eq!(
        collected,
        b"data: {\"id\":\"1\",\"model\":\"upstream-sse-v2\",\"choices\":[]}\n\ndata: [DONE]\n\n"
    );
    assert_eq!(
        slot.lock().expect("lock").as_deref(),
        Some("upstream-sse-v2")
    );

    // 3) Body::Channel Gemini JSON-array stream captures modelVersion on first incomplete chunk
    let (tx, ch_body) = Body::channel(8);
    let (mut tapped, slot) = tap_upstream_served_model(ch_body, None);
    tx.send(Ok(Bytes::from_static(
        br#"[{"candidates":[],"modelVersion":"gm-stream-v3"},"#,
    )))
    .await
    .expect("send arr1");
    let first = tapped
        .next_chunk()
        .await
        .expect("chunk1")
        .expect("ok chunk1");
    assert_eq!(
        &first[..],
        br#"[{"candidates":[],"modelVersion":"gm-stream-v3"},"#
    );
    assert_eq!(slot.lock().expect("lock").as_deref(), Some("gm-stream-v3"));
    drop(tapped);
    // Dropping receiver must close upstream tx promptly
    tokio::time::timeout(std::time::Duration::from_secs(1), tx.closed())
        .await
        .expect("tap must abort promptly when downstream drops");
}

#[tokio::test]
async fn tap_upstream_served_model_handles_sse_keepalive_comment_and_field_prefixes() {
    let (tx, ch_body) = Body::channel(8);
    let (tapped, slot) = tap_upstream_served_model(ch_body, None);
    tx.send(Ok(Bytes::from_static(b": OPENROUTER PROCESSING\n\n")))
        .await
        .expect("send keepalive");
    tx.send(Ok(Bytes::from_static(
        b"data: {\"id\":\"1\",\"model\":\"upstream-keepalive-v3\",\"choices\":[]}\n\n",
    )))
    .await
    .expect("send data");
    tx.send(Ok(Bytes::from_static(b"data: [DONE]\n\n")))
        .await
        .expect("send done");
    drop(tx);

    let collected = tapped.collect().await.expect("collect");
    assert_eq!(
        collected,
        b": OPENROUTER PROCESSING\n\ndata: {\"id\":\"1\",\"model\":\"upstream-keepalive-v3\",\"choices\":[]}\n\ndata: [DONE]\n\n"
    );
    assert_eq!(
        slot.lock().expect("lock").as_deref(),
        Some("upstream-keepalive-v3")
    );

    // Also cover leading `id:` / `retry:` / `:` in sync byte extraction.
    for raw in [
        b": OPENROUTER PROCESSING\n\ndata: {\"model\":\"sync-comment-v1\"}\n\n".as_slice(),
        b"id: 42\ndata: {\"model\":\"sync-id-v2\"}\n\n".as_slice(),
        b"retry: 3000\ndata: {\"model\":\"sync-retry-v3\"}\n\n".as_slice(),
    ] {
        let captured = extract_served_model_from_bytes(raw, None);
        assert!(
            captured.as_deref().is_some_and(|m| m.starts_with("sync-")),
            "expected served_model from SSE prefix payload, got {captured:?}"
        );
    }
}

#[tokio::test]
async fn wrap_telemetry_body_client_disconnect_completes_499_immediately() {
    let (_tmp, shared) = crate::gateway::inference::tests_decision::make_shared();
    let (done_tx, done_rx) = tokio::sync::oneshot::channel::<Value>();
    let done_slot = Arc::new(Mutex::new(Some(done_tx)));
    let sink_slot = Arc::clone(&done_slot);
    shared.inflight.set_emit_sink(Arc::new(move |ev| {
        if ev["phase"] == "cancelled"
            && let Some(tx) = sink_slot
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take()
        {
            let _ = tx.send(ev);
        }
    }));

    let guard = shared.inflight.register(zenpie_api::InFlightRequest {
        request_id: "req_cancel_stream".into(),
        instance_id: shared.instance_id().to_string(),
        kind: "inference".into(),
        agent: Some("test-agent".into()),
        provider: Some("provider-a".into()),
        model: Some("model-1".into()),
        protocol: Some("openai_chat".into()),
        phase: RequestPhase::Routing,
        started_at_ms: shared.now_ms(),
        phase_since_ms: shared.now_ms(),
        ttft_ms: None,
        active_tool: None,
        output_tokens_est: None,
    });
    assert_eq!(shared.inflight.active_count(), 1);

    // Upstream never sends any bytes (simulating stuck Connecting before first chunk).
    let (upstream_tx, upstream_body) = Body::channel(8);
    let resp = PipelineResponse {
        status: axum::http::StatusCode::OK,
        headers: axum::http::HeaderMap::new(),
        body: upstream_body,
        hold: Vec::new(),
        leases: Vec::new(),
    };
    let wrapped = wrap_telemetry_body(
        Arc::clone(&shared),
        InboundProtocol::from_id("openai_chat"),
        None,
        Instant::now(),
        StreamCompletionContext {
            guard,
            trace: RequestTrace {
                request_id: "req_cancel_stream".into(),
                instance_id: shared.instance_id().to_string(),
                ..RequestTrace::default()
            },
            dmeta: DispatchMeta {
                provider_id: Some("provider-a".into()),
                stream: true,
                ..DispatchMeta::default()
            },
            middleware_trace: Vec::new(),
            extra_secrets: Vec::new(),
            inbound_protocol: "openai_chat".into(),
            hint_sse: true,
            expect_stream: true,
        },
        resp,
    );

    let started = Instant::now();
    drop(wrapped);

    let failed_ev = tokio::time::timeout(std::time::Duration::from_millis(500), done_rx)
        .await
        .expect("client drop must finish inflight immediately")
        .expect("failed event");
    assert!(
        started.elapsed() < std::time::Duration::from_millis(500),
        "disconnect cleanup took too long: {:?}",
        started.elapsed()
    );
    assert_eq!(failed_ev["status"], 499);
    assert_eq!(shared.inflight.active_count(), 0);
    tokio::time::timeout(std::time::Duration::from_millis(500), upstream_tx.closed())
        .await
        .expect("upstream channel must close immediately on client drop");
}

#[tokio::test]
async fn wrap_telemetry_body_prefers_pre_translation_upstream_served_model() {
    let (_tmp, shared) = crate::gateway::inference::tests_decision::make_shared();
    let (ev_tx, ev_rx) = tokio::sync::oneshot::channel::<(&'static str, Value)>();

    let guard = shared.inflight.register(zenpie_api::InFlightRequest {
        request_id: "req_served_override".into(),
        instance_id: shared.instance_id().to_string(),
        kind: "inference".into(),
        agent: None,
        provider: Some("provider-a".into()),
        model: Some("requested-model".into()),
        protocol: Some("openai_chat".into()),
        phase: RequestPhase::Routing,
        started_at_ms: shared.now_ms(),
        phase_since_ms: shared.now_ms(),
        ttft_ms: None,
        active_tool: None,
        output_tokens_est: None,
    });

    // Post-translation non-stream body echoes requested-model, while pre-translation tap captured upstream-real-v9.
    let (upstream_body, slot) = tap_upstream_served_model(
        Body::from_bytes(r#"{"modelVersion":"upstream-real-v9","candidates":[]}"#),
        None,
    );
    let _ = upstream_body.collect().await;

    let translated_resp = PipelineResponse {
        status: axum::http::StatusCode::OK,
        headers: axum::http::HeaderMap::new(),
        body: Body::from_bytes(
            r#"{"model":"requested-model","choices":[{"message":{"content":"hi"}}],"usage":{"prompt_tokens":10,"completion_tokens":5}}"#,
        ),
        hold: Vec::new(),
        leases: Vec::new(),
    };
    let wrapped = wrap_telemetry_body_inner(
        Arc::clone(&shared),
        InboundProtocol::from_id("openai_chat"),
        None,
        Instant::now(),
        StreamCompletionContext {
            guard,
            trace: RequestTrace {
                request_id: "req_served_override".into(),
                instance_id: shared.instance_id().to_string(),
                model: Some("requested-model".into()),
                ..RequestTrace::default()
            },
            dmeta: DispatchMeta {
                provider_id: Some("provider-a".into()),
                translated: true,
                stream: false,
                upstream_served_model: Some(slot),
                ..DispatchMeta::default()
            },
            middleware_trace: Vec::new(),
            extra_secrets: Vec::new(),
            inbound_protocol: "openai_chat".into(),
            hint_sse: false,
            expect_stream: false,
        },
        translated_resp,
        Some(ev_tx),
    );

    let body_bytes = wrapped.body.collect().await.expect("collect");
    assert!(!body_bytes.is_empty());

    let (ev_type, completed_payload) =
        tokio::time::timeout(std::time::Duration::from_secs(2), ev_rx)
            .await
            .expect("wrap_telemetry_body must emit completion event")
            .expect("event");
    assert_eq!(ev_type, "request.completed");
    assert_eq!(completed_payload["served_model"], "upstream-real-v9");
    assert!(
        completed_payload["ttft_ms"].is_null(),
        "non-stream JSON must not record bogus ttft_ms: {completed_payload}"
    );
}

async fn run_stream_disconnect_case(
    protocol_id: &str,
    spec: Option<Arc<TelemetrySpec>>,
    hint_sse: bool,
    expect_stream: bool,
    chunks: &[&[u8]],
    close_upstream_before_drop: bool,
) -> (
    (&'static str, Value),
    Value,
    tokio::sync::mpsc::Sender<Result<Bytes, zenpie_host::bus::PluginError>>,
) {
    let (_tmp, shared) = crate::gateway::inference::tests_decision::make_shared();
    let (ev_tx, ev_rx) = tokio::sync::oneshot::channel::<(&'static str, Value)>();
    let (phase_tx, phase_rx) = tokio::sync::oneshot::channel::<Value>();
    let phase_slot = Arc::new(Mutex::new(Some(phase_tx)));
    let sink_slot = Arc::clone(&phase_slot);
    shared.inflight.set_emit_sink(Arc::new(move |ev| {
        let phase = ev["phase"].as_str().unwrap_or("");
        if matches!(phase, "completed" | "cancelled" | "failed")
            && let Some(tx) = sink_slot
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take()
        {
            let _ = tx.send(ev);
        }
    }));

    let req_id = format!("req_{protocol_id}");
    let guard = shared.inflight.register(zenpie_api::InFlightRequest {
        request_id: req_id.clone(),
        instance_id: shared.instance_id().to_string(),
        kind: "inference".into(),
        agent: Some("pi".into()),
        provider: Some("provider-a".into()),
        model: Some("model-1".into()),
        protocol: Some(protocol_id.into()),
        phase: RequestPhase::Routing,
        started_at_ms: shared.now_ms(),
        phase_since_ms: shared.now_ms(),
        ttft_ms: None,
        active_tool: None,
        output_tokens_est: None,
    });

    let (upstream_tx, upstream_body) = Body::channel(8);
    let resp = PipelineResponse {
        status: axum::http::StatusCode::OK,
        headers: axum::http::HeaderMap::new(),
        body: upstream_body,
        hold: Vec::new(),
        leases: Vec::new(),
    };
    let mut wrapped = wrap_telemetry_body_inner(
        Arc::clone(&shared),
        InboundProtocol::from_id(protocol_id),
        spec,
        Instant::now(),
        StreamCompletionContext {
            guard,
            trace: RequestTrace {
                request_id: req_id,
                instance_id: shared.instance_id().to_string(),
                ..RequestTrace::default()
            },
            dmeta: DispatchMeta {
                provider_id: Some("provider-a".into()),
                stream: expect_stream,
                ..DispatchMeta::default()
            },
            middleware_trace: Vec::new(),
            extra_secrets: Vec::new(),
            inbound_protocol: protocol_id.into(),
            hint_sse,
            expect_stream,
        },
        resp,
        Some(ev_tx),
    );

    for chunk in chunks {
        upstream_tx
            .send(Ok(Bytes::copy_from_slice(chunk)))
            .await
            .expect("send upstream chunk");
        let got = wrapped
            .body
            .next_chunk()
            .await
            .expect("received chunk")
            .expect("ok chunk");
        assert_eq!(&got[..], *chunk);
    }

    // Optionally close upstream cleanly first, otherwise keep upstream open to simulate
    // remote server delaying HTTP chunked EOF while client already closed the socket.
    let keep_tx = if close_upstream_before_drop {
        drop(upstream_tx);
        // Yield so the background task can observe upstream EOF / channel close.
        tokio::task::yield_now().await;
        Body::channel(1).0
    } else {
        upstream_tx
    };

    drop(wrapped);

    let ev = tokio::time::timeout(std::time::Duration::from_secs(2), ev_rx)
        .await
        .expect("observer event emitted promptly")
        .expect("observer event");
    let phase_ev = tokio::time::timeout(std::time::Duration::from_secs(2), phase_rx)
        .await
        .expect("terminal phase emitted promptly")
        .expect("phase event");
    assert_eq!(shared.inflight.active_count(), 0);
    (ev, phase_ev, keep_tx)
}

#[tokio::test]
async fn client_disconnect_after_terminal_sse_frame_completes_200_across_protocols() {
    use crate::gateway::protocol::tests::test_telemetry_spec;

    // 1) OpenAI Chat: client aborts right after finish_reason + usage + [DONE] (before EOF)
    for spec in [None, Some(test_telemetry_spec("openai_chat"))] {
        let ((ev_type, payload), phase_ev, upstream_tx) = run_stream_disconnect_case(
            "openai_chat",
            spec,
            true,
            true,
            &[
                br#"data: {"model":"gpt-5","choices":[{"delta":{"content":"hello"}}]}

"#,
                br#"data: {"choices":[{"delta":{},"finish_reason":"stop"}],"usage":{"prompt_tokens":100,"completion_tokens":42}}

"#,
                b"data: [DONE]\n\n",
            ],
            false,
        )
        .await;
        assert_eq!(ev_type, "request.completed", "{payload}");
        assert_eq!(payload["status"], 200, "{payload}");
        assert_eq!(payload["stop_reason"], "stop", "{payload}");
        assert_eq!(payload["usage"]["output_tokens"], 42, "{payload}");
        assert!(payload["error_summary"].is_null(), "{payload}");
        assert_eq!(phase_ev["phase"], "completed", "{phase_ev}");
        assert_eq!(phase_ev["status"], 200, "{phase_ev}");
        tokio::time::timeout(std::time::Duration::from_millis(500), upstream_tx.closed())
            .await
            .expect("upstream channel must still close promptly");
    }

    // 2) Anthropic: client aborts right after message_delta(stop_reason) + message_stop
    for spec in [None, Some(test_telemetry_spec("anthropic"))] {
        let ((ev_type, payload), phase_ev, upstream_tx) = run_stream_disconnect_case(
            "anthropic",
            spec,
            true,
            true,
            &[
                b"event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"model\":\"claude-sonnet-4\",\"stop_reason\":null,\"usage\":{\"input_tokens\":80}}}\n\n",
                b"event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\"done\"}}\n\n",
                b"event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":19}}\n\n",
                b"event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n",
            ],
            false,
        )
        .await;
        assert_eq!(ev_type, "request.completed", "{payload}");
        assert_eq!(payload["status"], 200, "{payload}");
        assert_eq!(payload["stop_reason"], "end_turn", "{payload}");
        assert_eq!(payload["usage"]["output_tokens"], 19, "{payload}");
        assert_eq!(phase_ev["phase"], "completed", "{phase_ev}");
        tokio::time::timeout(std::time::Duration::from_millis(500), upstream_tx.closed())
            .await
            .expect("upstream closed");
    }

    // 3) OpenAI Responses: client aborts right after response.completed
    for spec in [None, Some(test_telemetry_spec("openai_responses"))] {
        let ((ev_type, payload), phase_ev, upstream_tx) = run_stream_disconnect_case(
            "openai_responses",
            spec,
            true,
            true,
            &[
                b"event: response.created\ndata: {\"type\":\"response.created\",\"response\":{\"status\":\"in_progress\",\"model\":\"gpt-5.4\"}}\n\n",
                b"event: response.output_text.delta\ndata: {\"type\":\"response.output_text.delta\",\"delta\":\"hi\"}\n\n",
                b"event: response.completed\ndata: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\",\"usage\":{\"input_tokens\":50,\"output_tokens\":12}}}\n\n",
            ],
            false,
        )
        .await;
        assert_eq!(ev_type, "request.completed", "{payload}");
        assert_eq!(payload["status"], 200, "{payload}");
        assert_eq!(payload["stop_reason"], "completed", "{payload}");
        assert_eq!(phase_ev["phase"], "completed", "{phase_ev}");
        tokio::time::timeout(std::time::Duration::from_millis(500), upstream_tx.closed())
            .await
            .expect("upstream closed");
    }

    // 4) Gemini SSE: STOP completes 200 even if trailing ProtoJSON chunk has FINISH_REASON_UNSPECIFIED
    for spec in [None, Some(test_telemetry_spec("gemini"))] {
        let ((ev_type, payload), phase_ev, upstream_tx) = run_stream_disconnect_case(
            "gemini",
            spec,
            true,
            true,
            &[
                b"data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"ok\"}]},\"finishReason\":\"STOP\"}],\"usageMetadata\":{\"promptTokenCount\":30,\"candidatesTokenCount\":7}}\n\n",
                b"data: {\"candidates\":[{\"finishReason\":\"FINISH_REASON_UNSPECIFIED\"}]}\n\n",
            ],
            false,
        )
        .await;
        assert_eq!(ev_type, "request.completed", "{payload}");
        assert_eq!(payload["status"], 200, "{payload}");
        assert_eq!(payload["stop_reason"], "STOP", "{payload}");
        assert_eq!(phase_ev["phase"], "completed", "{phase_ev}");
        tokio::time::timeout(std::time::Duration::from_millis(500), upstream_tx.closed())
            .await
            .expect("upstream closed");
    }
}

#[tokio::test]
async fn mid_stream_disconnect_with_non_terminal_placeholders_remains_499_cancelled() {
    use crate::gateway::protocol::tests::test_telemetry_spec;

    // OpenAI Responses mid-stream (`status: "in_progress"`) MUST still report 499 cancelled.
    for spec in [None, Some(test_telemetry_spec("openai_responses"))] {
        let ((ev_type, payload), phase_ev, _tx) = run_stream_disconnect_case(
            "openai_responses",
            spec,
            true,
            true,
            &[
                b"event: response.created\ndata: {\"type\":\"response.created\",\"response\":{\"status\":\"in_progress\"}}\n\n",
                b"event: response.output_text.delta\ndata: {\"type\":\"response.output_text.delta\",\"delta\":\"partial\"}\n\n",
            ],
            false,
        )
        .await;
        assert_eq!(ev_type, "request.failed", "{payload}");
        assert_eq!(payload["status"], 499, "{payload}");
        assert_eq!(payload["error_code"], "client_canceled", "{payload}");
        assert_eq!(phase_ev["phase"], "cancelled", "{phase_ev}");
    }

    // Gemini mid-stream (`finishReason: "FINISH_REASON_UNSPECIFIED"`) MUST still report 499 cancelled.
    for spec in [None, Some(test_telemetry_spec("gemini"))] {
        let ((ev_type, payload), phase_ev, _tx) = run_stream_disconnect_case(
            "gemini",
            spec,
            true,
            true,
            &[
                b"data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"partial\"}]},\"finishReason\":\"FINISH_REASON_UNSPECIFIED\"}]}\n\n",
            ],
            false,
        )
        .await;
        assert_eq!(ev_type, "request.failed", "{payload}");
        assert_eq!(payload["status"], 499, "{payload}");
        assert_eq!(phase_ev["phase"], "cancelled", "{phase_ev}");
    }

    // Anthropic mid-stream (`message_start` with null stop_reason + partial delta) MUST report 499.
    let ((ev_type, payload), phase_ev, _tx) = run_stream_disconnect_case(
        "anthropic",
        Some(test_telemetry_spec("anthropic")),
        true,
        true,
        &[
            b"event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"stop_reason\":null}}\n\n",
            b"event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\"half\"}}\n\n",
        ],
        false,
    )
    .await;
    assert_eq!(ev_type, "request.failed", "{payload}");
    assert_eq!(payload["status"], 499, "{payload}");
    assert_eq!(phase_ev["phase"], "cancelled", "{phase_ev}");
}

#[tokio::test]
async fn non_stream_json_channel_complete_vs_truncated_on_client_drop() {
    // Complete JSON delivered over Body::Channel then client closes before EOF -> 200 completed.
    let ((ev_type, payload), phase_ev, _tx) = run_stream_disconnect_case(
        "openai_chat",
        None,
        false,
        false,
        &[br#"{"model":"gpt-5","choices":[{"message":{"content":"ok"},"finish_reason":"stop"}],"usage":{"prompt_tokens":10,"completion_tokens":4}}"#],
        false,
    )
    .await;
    assert_eq!(ev_type, "request.completed", "{payload}");
    assert_eq!(payload["status"], 200, "{payload}");
    assert_eq!(phase_ev["phase"], "completed", "{phase_ev}");

    // Truncated JSON delivered over Body::Channel then client drops -> 499 cancelled.
    let ((ev_type, payload), phase_ev, _tx) = run_stream_disconnect_case(
        "openai_chat",
        None,
        false,
        false,
        &[br#"{"model":"gpt-5","choices":[{"message":{"content":"half"#],
        false,
    )
    .await;
    assert_eq!(ev_type, "request.failed", "{payload}");
    assert_eq!(payload["status"], 499, "{payload}");
    assert_eq!(phase_ev["phase"], "cancelled", "{phase_ev}");
}
