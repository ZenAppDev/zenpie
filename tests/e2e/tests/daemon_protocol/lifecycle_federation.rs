//! `E2E-PROTO-005`..`007` 与官方 `protocol-bridge` 冒烟：联邦入口转换、独占槽位热切换排空、并发取消与句柄回收。

use std::time::{Duration, Instant};

use serde_json::{Value, json};
use zenpie_api::{AddPeerRequest, NetworkZone, federation_headers};
use zenpie_e2e::daemon::{Daemon, DaemonOptions, http_client};
use zenpie_e2e::upstream::Reply;

use crate::{
    activate, activate_usage_fixture, install_gateway_plugin, install_protocol_plugin,
    install_usage_fixture, issue_api_key, raw_sse, resp_json, send_protocol_request,
    start_four_protocol_upstream, wait_requests,
};

/// E2E-PROTO-005：多实例对等联邦单跳入口节点兜底转换 + 安全域防外泄门禁优先于转换。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn e2e_proto_005_federated_peer_fallback_translation_and_zone_gate() {
    let (up, _) = start_four_protocol_upstream().await;
    up.handler("POST", "/peer-b-ant/v1/messages", |seen| {
        let model = seen.json()["model"]
            .as_str()
            .unwrap_or("claude-b")
            .to_string();
        Some(Reply::json(
            200,
            &json!({
                "id": "msg_peer_b",
                "type": "message",
                "role": "assistant",
                "model": model,
                "content": [{"type": "text", "text": "Hello from peer-b anthropic!"}],
                "stop_reason": "end_turn",
                "usage": {"input_tokens": 9, "output_tokens": 5}
            }),
        ))
    });

    // Peer Node B（内网节点，不装 protocol 插件，仅暴露 anthropic 模型 claude-remote）
    let home_b = tempfile::tempdir().expect("home_b");
    install_gateway_plugin(
        home_b.path(),
        "e2e-router",
        zenpie_host::Slot::Router,
        false,
    );
    install_gateway_plugin(
        home_b.path(),
        "e2e-provider",
        zenpie_host::Slot::Provider,
        true,
    );
    install_usage_fixture(home_b.path());
    let daemon_b = Daemon::start(home_b.path(), &DaemonOptions::default());
    let admin_b = daemon_b.admin_client();
    activate(&admin_b, "e2e-router").await;
    activate(&admin_b, "e2e-provider").await;
    activate_usage_fixture(&admin_b).await;
    admin_b
        .put_settings(
            "e2e-provider",
            "default",
            &json!({"base_url": format!("{}/peer-b-ant", up.base_url())}),
        )
        .await
        .expect("b provider");
    admin_b
        .put_settings(
            "e2e-router",
            "default",
            &json!({
                "routes": [{
                    "name": "claude-remote",
                    "candidates": [{
                        "plugin": "e2e-provider",
                        "provider": "passthrough",
                        "model": "claude-b",
                        "protocol": "anthropic"
                    }]
                }]
            }),
        )
        .await
        .expect("b router");
    let peer_b_key = issue_api_key(&admin_b, "from-entry").await;

    // Entry Node A（本机节点，激活 protocol 插件）
    let home_a = tempfile::tempdir().expect("home_a");
    install_gateway_plugin(
        home_a.path(),
        "e2e-router",
        zenpie_host::Slot::Router,
        false,
    );
    install_protocol_plugin(home_a.path(), "e2e-protocol");
    let daemon_a = Daemon::start(home_a.path(), &DaemonOptions::default());
    let admin_a = daemon_a.admin_client();
    activate(&admin_a, "e2e-router").await;
    activate(&admin_a, "e2e-protocol").await;

    admin_a
        .add_peer(&AddPeerRequest {
            id: "peer-b".into(),
            name: "Peer B".into(),
            zone: Some(NetworkZone::Intranet),
            env: Some("corp".into()),
            inference_url: daemon_b.inference_url(),
            api_key: peer_b_key.clone(),
            admin_url: None,
            proxy: Some("direct".into()),
            extra_roots: vec![],
            allow_insecure_http: true,
            enabled: true,
        })
        .await
        .expect("add peer-b");
    let refreshed = admin_a.probe_peer("peer-b").await.expect("refresh peer-b");
    assert!(
        refreshed.model_count >= 1,
        "peer-b 应上报 claude-remote 目录：{refreshed:?}"
    );

    admin_a
        .add_peer(&AddPeerRequest {
            id: "peer-down".into(),
            name: "Down Intranet".into(),
            zone: Some(NetworkZone::Intranet),
            env: None,
            inference_url: "http://127.0.0.1:1".into(),
            api_key: "sk-unused".into(),
            admin_url: None,
            proxy: Some("direct".into()),
            extra_roots: vec![],
            allow_insecure_http: true,
            enabled: false,
        })
        .await
        .expect("add peer-down");
    admin_a
        .add_peer(&AddPeerRequest {
            id: "peer-ext".into(),
            name: "External Peer".into(),
            zone: Some(NetworkZone::External),
            env: None,
            inference_url: daemon_b.inference_url(),
            api_key: peer_b_key,
            admin_url: None,
            proxy: Some("direct".into()),
            extra_roots: vec![],
            allow_insecure_http: true,
            enabled: true,
        })
        .await
        .expect("add peer-ext");
    admin_a
        .put_settings(
            "e2e-router",
            "default",
            &json!({
                "routes": [{
                    "name": "zone-guarded",
                    "candidates": [
                        {"target": "peer", "peer_id": "peer-down", "model": "claude-remote"},
                        {"target": "peer", "peer_id": "peer-ext", "model": "claude-remote", "protocol": "anthropic"}
                    ]
                }]
            }),
        )
        .await
        .expect("a router");
    let entry_key = issue_api_key(&admin_a, "entry-client").await;

    // 1. OpenAI Chat 请求 peer-b/claude-remote：入口节点 A 兜底转成 Anthropic 单跳发给 Peer B 并转回 OpenAI Chat
    let resp = send_protocol_request(
        &daemon_a.inference_url(),
        &entry_key,
        "openai_chat",
        "peer-b/claude-remote",
        false,
        json!({}),
    )
    .await;
    assert_eq!(resp.status(), 200);
    let body = resp_json(resp).await;
    assert_eq!(
        body["choices"][0]["message"]["content"],
        "Hello from peer-b anthropic!"
    );

    let traces_b = wait_requests(&admin_b, None, 5, 1).await;
    assert!(!traces_b.is_empty());
    assert_eq!(traces_b[0].via.len(), 1, "Peer B 应记录单跳 via");

    let st_after_ok = admin_a.protocol().await.expect("status a");
    assert_eq!(st_after_ok.translations_ok, 1);

    // 2. API Key 安全域门禁优先于转换：受限密钥拦截跳向 peer-ext，绝不触发 protocol 插件转换
    let restricted_key = admin_a
        .add_api_key(&zenpie_api::NewKeyRequest {
            label: "intranet-only".into(),
            allowed_zones: vec![NetworkZone::Local, NetworkZone::Intranet],
            ..zenpie_api::NewKeyRequest::default()
        })
        .await
        .expect("restricted key")
        .secret;
    let r_blocked = send_protocol_request(
        &daemon_a.inference_url(),
        &restricted_key,
        "openai_chat",
        "zone-guarded",
        false,
        json!({}),
    )
    .await;
    assert_eq!(r_blocked.status(), 403);
    let st_after_blocked = admin_a.protocol().await.expect("status a after block");
    assert_eq!(
        st_after_blocked.translations_ok, 1,
        "被安全域门禁拦截的候选不得调用转换插件"
    );
    assert_eq!(st_after_blocked.translations_failed, 0);

    // 3. 未限制安全域的密钥无需路线开关，peer-down 停用后可直接回退到 peer-ext 并完成跨协议转换
    let r_fallback = send_protocol_request(
        &daemon_a.inference_url(),
        &entry_key,
        "openai_chat",
        "zone-guarded",
        false,
        json!({}),
    )
    .await;
    assert_eq!(r_fallback.status(), 200);
    let fb_body = resp_json(r_fallback).await;
    assert_eq!(
        fb_body["choices"][0]["message"]["content"],
        "Hello from peer-b anthropic!"
    );
    let st_after_fallback = admin_a.protocol().await.expect("status a after fallback");
    assert_eq!(st_after_fallback.translations_ok, 2);
    let _ = federation_headers::HOPS_REMAINING;
}

/// E2E-PROTO-006：独占槽位热切换在途流排空 + 停用回退。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn e2e_proto_006_exclusive_hot_switch_drain_and_disable_fallback() {
    let (up, _) = start_four_protocol_upstream().await;
    up.handler("POST", "/ant-drain/v1/messages", |_| {
        let e1 = "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"id\":\"m_d\",\"model\":\"claude-d\",\"usage\":{\"input_tokens\":4,\"output_tokens\":0}}}\n\nevent: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"PART1_\"}}\n\n".to_string();
        let e2 = "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"PART2_DONE\"}}\n\n".to_string();
        let e3 = "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n".to_string();
        Some(raw_sse(vec![e1, e2, e3], Duration::from_millis(160)))
    });

    let home = tempfile::tempdir().expect("home");
    install_gateway_plugin(home.path(), "e2e-router", zenpie_host::Slot::Router, false);
    install_gateway_plugin(
        home.path(),
        "e2e-provider",
        zenpie_host::Slot::Provider,
        true,
    );
    install_protocol_plugin(home.path(), "e2e-protocol-v1");
    install_protocol_plugin(home.path(), "e2e-protocol-v2");

    let d = Daemon::start(home.path(), &DaemonOptions::default());
    let admin = d.admin_client();
    activate(&admin, "e2e-router").await;
    activate(&admin, "e2e-provider").await;
    activate(&admin, "e2e-protocol-v1").await;

    admin
        .put_settings(
            "e2e-provider",
            "default",
            &json!({"base_url": format!("{}/ant-drain", up.base_url())}),
        )
        .await
        .expect("provider");
    admin
        .put_settings(
            "e2e-router",
            "default",
            &json!({
                "routes": [{
                    "name": "claude-drain",
                    "candidates": [{
                        "plugin": "e2e-provider",
                        "provider": "passthrough",
                        "model": "claude-d",
                        "protocol": "anthropic"
                    }]
                }]
            }),
        )
        .await
        .expect("router");
    let key = issue_api_key(&admin, "proto-006").await;

    // 1. 发起长 SSE 流，并在收到首块后立即把独占 protocol 插件热切换为 e2e-protocol-v2
    let mut resp = send_protocol_request(
        &d.inference_url(),
        &key,
        "openai_chat",
        "claude-drain",
        true,
        json!({}),
    )
    .await;
    assert_eq!(resp.status(), 200);
    let mut full = String::new();
    let mut switched = false;
    let switch_admin = d.admin_client();
    let mut switch_handle = None;

    while let Some(bytes) = resp.chunk().await.expect("chunk") {
        full.push_str(&String::from_utf8_lossy(&bytes));
        if !switched && full.contains("PART1_") {
            switched = true;
            let a = switch_admin.clone();
            switch_handle = Some(tokio::spawn(async move {
                a.disable("e2e-protocol-v1").await.expect("disable v1");
                activate(&a, "e2e-protocol-v2").await;
            }));
        }
    }
    assert!(
        full.contains("PART1_") && full.contains("PART2_DONE"),
        "热切换期间在途 SSE 流必须完整排空：{full}"
    );
    switch_handle.expect("spawned switch").await.expect("join");

    // 2. 切换后新请求命中 e2e-protocol-v2
    let st_v2 = admin.protocol().await.expect("status v2");
    assert_eq!(st_v2.active_plugin.as_deref(), Some("e2e-protocol-v2"));
    let r_v2 = send_protocol_request(
        &d.inference_url(),
        &key,
        "openai_chat",
        "claude-drain",
        true,
        json!({}),
    )
    .await;
    assert_eq!(r_v2.status(), 200);
    let body_v2 = r_v2.text().await.expect("v2 body");
    assert!(body_v2.contains("PART2_DONE"));

    // 3. 停用全部 protocol 插件：/v1beta/models 立即收敛、/v1/models 去除 translated 标记且异协议请求回退为 404
    admin.disable("e2e-protocol-v2").await.expect("disable v2");
    let st_none = admin.protocol().await.expect("status none");
    assert!(st_none.active_plugin.is_none());

    let gem_models = resp_json(
        http_client()
            .get(format!("{}/v1beta/models", d.inference_url()))
            .header("x-goog-api-key", &key)
            .send()
            .await
            .expect("gemini models"),
    )
    .await;
    assert!(
        gem_models["models"].as_array().expect("models").is_empty(),
        "停用 protocol 后 /v1beta/models 应收敛掉 Anthropic-only 模型"
    );
    let models = resp_json(
        http_client()
            .get(format!("{}/v1/models", d.inference_url()))
            .header("authorization", format!("Bearer {key}"))
            .send()
            .await
            .expect("models"),
    )
    .await;
    assert!(
        models["data"]
            .as_array()
            .expect("data")
            .iter()
            .all(|m| m.get("translated").is_none()),
        "停用 protocol 后 /v1/models 不应再含 translated 标记"
    );
    let r_404 = send_protocol_request(
        &d.inference_url(),
        &key,
        "openai_chat",
        "claude-drain",
        false,
        json!({}),
    )
    .await;
    assert_eq!(r_404.status(), 404);
}

/// E2E-PROTO-007：高并发流式跨协议（20 路并发含 4 路中途取消）稳定性、指标与句柄归零验证。
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_proto_007_concurrent_sse_streams_cancellation_and_handle_leak_check() {
    let (up, _) = start_four_protocol_upstream().await;
    up.handler("POST", "/ant-conc/v1/messages", |_| {
        let mut chunks = vec![
            "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"id\":\"m_c\",\"model\":\"claude-c\",\"usage\":{\"input_tokens\":10,\"output_tokens\":0}}}\n\n".to_string(),
        ];
        for i in 0..8 {
            chunks.push(format!(
                "event: content_block_delta\ndata: {{\"type\":\"content_block_delta\",\"index\":0,\"delta\":{{\"type\":\"text_delta\",\"text\":\"tok{i}_\"}}}}\n\n"
            ));
        }
        chunks.push(
            "event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":8}}\n\nevent: message_stop\ndata: {\"type\":\"message_stop\"}\n\n".to_string(),
        );
        Some(raw_sse(chunks, Duration::from_millis(12)))
    });

    let home = tempfile::tempdir().expect("home");
    install_gateway_plugin(home.path(), "e2e-router", zenpie_host::Slot::Router, false);
    install_gateway_plugin(
        home.path(),
        "e2e-provider",
        zenpie_host::Slot::Provider,
        true,
    );
    install_protocol_plugin(home.path(), "e2e-protocol");

    let d = Daemon::start(home.path(), &DaemonOptions::default());
    let admin = d.admin_client();
    activate(&admin, "e2e-router").await;
    activate(&admin, "e2e-provider").await;
    activate(&admin, "e2e-protocol").await;

    admin
        .put_settings(
            "e2e-provider",
            "default",
            &json!({"base_url": format!("{}/ant-conc", up.base_url())}),
        )
        .await
        .expect("provider");
    admin
        .put_settings(
            "e2e-router",
            "default",
            &json!({
                "routes": [{
                    "name": "claude-conc",
                    "candidates": [{
                        "plugin": "e2e-provider",
                        "provider": "passthrough",
                        "model": "claude-c",
                        "protocol": "anthropic"
                    }]
                }]
            }),
        )
        .await
        .expect("router");
    let key = issue_api_key(&admin, "proto-007").await;

    let mut tasks = Vec::new();
    for i in 0..20usize {
        let inf = d.inference_url();
        let k = key.clone();
        let cancel_early = i < 4;
        tasks.push(tokio::spawn(async move {
            let mut resp =
                send_protocol_request(&inf, &k, "openai_chat", "claude-conc", true, json!({}))
                    .await;
            assert_eq!(resp.status(), 200);
            if cancel_early {
                let _ = resp.chunk().await;
                drop(resp);
                return;
            }
            let mut body = String::new();
            while let Some(bytes) = resp.chunk().await.expect("chunk") {
                body.push_str(&String::from_utf8_lossy(&bytes));
            }
            assert!(
                body.contains("tok0_") && body.contains("tok7_"),
                "stream #{i}: {body}"
            );
        }));
    }
    for t in tasks {
        t.await.expect("join");
    }

    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let pipe = admin.pipeline().await.expect("pipeline");
        let st = admin.protocol().await.expect("protocol");
        if pipe.live_body_handles == 0 && st.active_streams == 0 {
            assert!(st.translations_ok >= 16);
            assert_eq!(st.translations_failed, 0);
            break;
        }
        assert!(
            Instant::now() < deadline,
            "句柄或活跃流未归零：handles={}, active_streams={}",
            pipe.live_body_handles,
            st.active_streams
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// 官方 `protocol-bridge` + `router-core` + `provider-custom` 联合实测冒烟：
/// 当旁路 `zenpie-plugins` 仓已包含 `core/protocol-bridge/plugin.toml` 时执行，CI 若检出旧版 `zenpie-plugins@main` 则优雅跳过。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn e2e_proto_official_protocol_bridge_and_router_core_smoke() {
    let repo = zenpie_e2e::official::plugins_repo();
    if !repo.join("core/protocol-bridge/plugin.toml").is_file() {
        eprintln!(
            "skip official protocol-bridge smoke: {} does not contain core/protocol-bridge yet",
            repo.display()
        );
        return;
    }

    let (up, _) = start_four_protocol_upstream().await;
    let home = tempfile::tempdir().expect("home");
    zenpie_e2e::official::install_official(home.path(), "core/router-core");
    zenpie_e2e::official::install_official(home.path(), "core/protocol-bridge");
    zenpie_e2e::official::install_official(home.path(), "providers/custom");

    let d = Daemon::start(home.path(), &DaemonOptions::default());
    let admin = d.admin_client();
    activate(&admin, "router-core").await;
    activate(&admin, "protocol-bridge").await;
    activate(&admin, "provider-custom").await;
    let _: Value = admin
        .put(
            "/api/v1/plugins/provider-custom/granted-hosts",
            &json!({"hosts": ["127.0.0.1"]}),
        )
        .await
        .expect("grant host");
    admin
        .put_settings(
            "provider-custom",
            "default",
            &json!({
                "instances": {
                    "claude": {"kind": "anthropic", "base_url": format!("{}/anthropic", up.base_url())},
                    "gemini": {"kind": "gemini", "base_url": format!("{}/gemini", up.base_url())}
                }
            }),
        )
        .await
        .expect("provider-custom settings");
    for (pool, secret) in [("claude", "sk-ant-test"), ("gemini", "sk-gem-test")] {
        admin
            .add_pool_key(
                "provider-custom",
                pool,
                &zenpie_api::AddPoolKeyRequest {
                    label: pool.into(),
                    secret: secret.into(),
                    weight: 1,
                    priority: 0,
                },
            )
            .await
            .expect("pool key");
    }
    admin
        .put_settings(
            "router-core",
            "default",
            &json!({
                "routes": [
                    {"name": "claude-official", "candidates": [
                        {"plugin": "provider-custom", "provider": "claude", "model": "claude-up", "protocol": "anthropic"}
                    ]},
                    {"name": "gemini-official", "candidates": [
                        {"plugin": "provider-custom", "provider": "gemini", "model": "gemini-up", "protocol": "gemini"}
                    ]}
                ]
            }),
        )
        .await
        .expect("router-core settings");
    let key = issue_api_key(&admin, "official-proto").await;

    // 1. OpenAI Chat -> Anthropic（非流式 + 流式 SSE）
    let r1 = send_protocol_request(
        &d.inference_url(),
        &key,
        "openai_chat",
        "claude-official",
        false,
        json!({}),
    )
    .await;
    assert_eq!(r1.status(), 200);
    let b1 = resp_json(r1).await;
    assert_eq!(
        b1["choices"][0]["message"]["content"],
        "Hello from-anthropic!"
    );
    assert_eq!(
        b1["choices"][0]["message"]["tool_calls"][0]["function"]["name"],
        "get_weather"
    );

    let r1s = send_protocol_request(
        &d.inference_url(),
        &key,
        "openai_chat",
        "claude-official",
        true,
        json!({}),
    )
    .await;
    assert_eq!(r1s.status(), 200);
    let b1s = r1s.text().await.expect("sse");
    assert!(b1s.contains("Hello ") && b1s.contains("from-anthropic!"));

    // 2. OpenAI Responses -> Gemini（非流式 + 流式 SSE）
    let r2 = send_protocol_request(
        &d.inference_url(),
        &key,
        "openai_responses",
        "gemini-official",
        false,
        json!({}),
    )
    .await;
    assert_eq!(r2.status(), 200);
    let b2 = resp_json(r2).await;
    assert_eq!(b2["output_text"], "Hello from-gemini!");

    let r2s = send_protocol_request(
        &d.inference_url(),
        &key,
        "openai_responses",
        "gemini-official",
        true,
        json!({}),
    )
    .await;
    assert_eq!(r2s.status(), 200);
    let b2s = r2s.text().await.expect("sse");
    assert!(b2s.contains("Hello ") && b2s.contains("from-gemini!"));

    let st = admin.protocol().await.expect("status");
    assert_eq!(st.active_plugin.as_deref(), Some("protocol-bridge"));
    assert_eq!(st.translations_ok, 4);
    assert_eq!(st.translations_failed, 0);
}
