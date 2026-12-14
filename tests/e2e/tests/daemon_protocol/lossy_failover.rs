//! `E2E-PROTO-003`..`004`：有损模式（`best_effort` vs `strict`）、错误体规范化、异构 Failover 与 Trap 故障隔离。

use std::sync::atomic::Ordering;
use std::time::Duration;

use serde_json::json;
use zenpie_api::{ProtocolConfig, ProtocolLossyMode, protocol_headers};
use zenpie_e2e::daemon::{Daemon, DaemonOptions};
use zenpie_e2e::upstream::Reply;

use crate::{
    activate, activate_usage_fixture, install_gateway_plugin, install_protocol_plugin,
    install_usage_fixture, issue_api_key, resp_json, send_protocol_request,
    start_four_protocol_upstream, wait_requests,
};

/// E2E-PROTO-003：`best_effort`（Trace + 告警头）vs `strict`（400 unsupported_feature）与非 2xx 错误体规范化。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn e2e_proto_003_lossy_modes_and_error_envelope_normalization() {
    let (up, hits) = start_four_protocol_upstream().await;
    up.handler("POST", "/anthropic-err/v1/messages", |_| {
        Some(Reply::json(
            400,
            &json!({
                "type": "error",
                "error": {"type": "invalid_request_error", "message": "upstream anthropic rejected prompt"}
            }),
        ))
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
    install_usage_fixture(home.path());

    let d = Daemon::start(home.path(), &DaemonOptions::default());
    let admin = d.admin_client();
    activate(&admin, "e2e-router").await;
    activate(&admin, "e2e-provider").await;
    activate(&admin, "e2e-protocol").await;
    activate_usage_fixture(&admin).await;

    admin
        .put_settings(
            "e2e-provider",
            "default",
            &json!({
                "providers_map": {
                    "anthropic": format!("{}/anthropic", up.base_url()),
                    "anthropic_err": format!("{}/anthropic-err", up.base_url()),
                }
            }),
        )
        .await
        .expect("provider");
    admin
        .put_settings(
            "e2e-router",
            "default",
            &json!({
                "routes": [
                    {"name": "claude-ok", "candidates": [
                        {"plugin": "e2e-provider", "provider": "anthropic", "model": "claude-up", "protocol": "anthropic"}
                    ]},
                    {"name": "claude-err", "candidates": [
                        {"plugin": "e2e-provider", "provider": "anthropic_err", "model": "claude-up", "protocol": "anthropic"}
                    ]}
                ]
            }),
        )
        .await
        .expect("router");
    let key = issue_api_key(&admin, "proto-003").await;

    // 1. best_effort（默认 expose_warning_header = true）：透传成功并附带告警头 + Trace 记录
    let resp = send_protocol_request(
        &d.inference_url(),
        &key,
        "openai_chat",
        "claude-ok",
        false,
        json!({"logprobs": true, "seed": 42}),
    )
    .await;
    assert_eq!(resp.status(), 200);
    let warn_hdr = resp
        .headers()
        .get(protocol_headers::TRANSLATION_WARNINGS)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    assert!(
        warn_hdr.contains("dropped:logprobs"),
        "应暴露 X-Zenpie-Translation-Warnings，实得：{warn_hdr:?}"
    );
    let traces = wait_requests(&admin, None, 5, 1).await;
    let latest = &traces[0];
    let hop = latest.hops.first().expect("hop");
    assert!(hop.translated);
    assert_eq!(hop.upstream_protocol.as_deref(), Some("anthropic"));
    assert!(
        hop.translation_warnings
            .iter()
            .any(|w| w == "dropped:logprobs")
    );

    // 2. 切换至 strict 模式：同样请求直接返回 400 unsupported_feature 且不打上游
    let before_hits = hits.load(Ordering::SeqCst);
    admin
        .put_protocol(&ProtocolConfig {
            lossy_mode: ProtocolLossyMode::Strict,
            expose_warning_header: true,
            max_instances: 32,
        })
        .await
        .expect("put strict");
    let r_strict = send_protocol_request(
        &d.inference_url(),
        &key,
        "openai_chat",
        "claude-ok",
        false,
        json!({"logprobs": true}),
    )
    .await;
    assert_eq!(r_strict.status(), 400);
    let strict_json = resp_json(r_strict).await;
    assert_eq!(strict_json["error"]["code"], "unsupported_feature");
    assert_eq!(
        hits.load(Ordering::SeqCst),
        before_hits,
        "strict 拒绝后不应请求上游"
    );

    // 3. 切回 best_effort 且关闭 expose_warning_header：成功但响应头不暴露警告
    admin
        .put_protocol(&ProtocolConfig {
            lossy_mode: ProtocolLossyMode::BestEffort,
            expose_warning_header: false,
            max_instances: 32,
        })
        .await
        .expect("put best_effort no header");
    let r_quiet = send_protocol_request(
        &d.inference_url(),
        &key,
        "openai_chat",
        "claude-ok",
        false,
        json!({"logprobs": true}),
    )
    .await;
    assert_eq!(r_quiet.status(), 200);
    assert!(
        r_quiet
            .headers()
            .get(protocol_headers::TRANSLATION_WARNINGS)
            .is_none()
    );

    // 4. 非 2xx 上游错误体规范化：Anthropic 400 -> OpenAI Chat / Gemini 错误结构
    let r_oa_err = send_protocol_request(
        &d.inference_url(),
        &key,
        "openai_chat",
        "claude-err",
        false,
        json!({}),
    )
    .await;
    assert_eq!(r_oa_err.status(), 400);
    let oa_err = resp_json(r_oa_err).await;
    assert!(
        oa_err["error"]["message"]
            .as_str()
            .unwrap_or("")
            .contains("upstream anthropic rejected prompt")
    );

    let r_gem_err = send_protocol_request(
        &d.inference_url(),
        &key,
        "gemini",
        "claude-err",
        false,
        json!({}),
    )
    .await;
    assert_eq!(r_gem_err.status(), 400);
    let gem_err = resp_json(r_gem_err).await;
    assert_eq!(gem_err["error"]["code"], 400);
    assert_eq!(gem_err["error"]["status"], "INVALID_ARGUMENT");
    assert!(
        gem_err["error"]["message"]
            .as_str()
            .unwrap_or("")
            .contains("upstream anthropic rejected prompt")
    );
}

/// E2E-PROTO-004：异构 Failover（Anthropic 429 → OpenAI Chat 200）与转换插件 Trap 故障隔离。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn e2e_proto_004_heterogeneous_failover_and_fault_isolation() {
    let (up, _) = start_four_protocol_upstream().await;
    up.handler("POST", "/anthropic-429/v1/messages", |_| {
        Some(Reply::json(
            429,
            &json!({"type": "error", "error": {"type": "rate_limit_error", "message": "busy"}}),
        ))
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
    install_usage_fixture(home.path());

    let d = Daemon::start(home.path(), &DaemonOptions::default());
    let admin = d.admin_client();
    activate(&admin, "e2e-router").await;
    activate(&admin, "e2e-provider").await;
    activate(&admin, "e2e-protocol").await;
    activate_usage_fixture(&admin).await;

    admin
        .put_settings(
            "e2e-provider",
            "default",
            &json!({
                "providers_map": {
                    "anthropic_429": format!("{}/anthropic-429", up.base_url()),
                    "anthropic": format!("{}/anthropic", up.base_url()),
                    "openai": format!("{}/openai", up.base_url()),
                }
            }),
        )
        .await
        .expect("provider");
    admin
        .put_settings(
            "e2e-router",
            "default",
            &json!({
                "routes": [
                    {"name": "hetero-failover", "candidates": [
                        {"plugin": "e2e-provider", "provider": "anthropic_429", "model": "claude-up", "protocol": "anthropic"},
                        {"plugin": "e2e-provider", "provider": "openai", "model": "gpt-up", "protocol": "openai_chat"}
                    ]},
                    {"name": "trap-fallback", "candidates": [
                        {"plugin": "e2e-provider", "provider": "anthropic", "model": "claude-up", "protocol": "anthropic"},
                        {"plugin": "e2e-provider", "provider": "openai", "model": "gpt-up", "protocol": "openai_chat"}
                    ]}
                ]
            }),
        )
        .await
        .expect("router");
    let key = issue_api_key(&admin, "proto-004").await;

    // 1. 异构 Failover：入站 openai_responses → 主候选 anthropic 返回 429 → 自动基于原始请求回退到备候选 openai_chat 返回 200
    let r_fo = send_protocol_request(
        &d.inference_url(),
        &key,
        "openai_responses",
        "hetero-failover",
        false,
        json!({}),
    )
    .await;
    assert_eq!(r_fo.status(), 200);
    let body_fo = r_fo.text().await.expect("body");
    assert!(
        body_fo.contains("from-openai!"),
        "回退至 openai_chat 后应返回其内容：{body_fo}"
    );
    let traces = wait_requests(&admin, None, 5, 1).await;
    assert_eq!(traces[0].hops.len(), 2, "应记录 2 跳（429 + 200）");
    assert_eq!(traces[0].hops[0].status, Some(429));
    assert_eq!(traces[0].hops[1].status, Some(200));

    // 2. 注入 trap_request：两候选均需转换时干净返回 502 translation_failed，同协议直通候选不受转换故障影响
    admin
        .put_settings("e2e-protocol", "default", &json!({"mode": "trap_request"}))
        .await
        .expect("set trap_request");
    let r_same = send_protocol_request(
        &d.inference_url(),
        &key,
        "openai_chat",
        "trap-fallback",
        false,
        json!({}),
    )
    .await;
    assert_eq!(r_same.status(), 200, "同协议直通候选不受转换插件故障影响");

    let r_trap_all = send_protocol_request(
        &d.inference_url(),
        &key,
        "openai_responses",
        "trap-fallback",
        false,
        json!({}),
    )
    .await;
    assert_eq!(r_trap_all.status(), 502);
    let trap_err = resp_json(r_trap_all).await;
    assert_eq!(trap_err["error"]["code"], "translation_failed");

    // 3. 注入 trap_response_header：响应头未发出前 Trap 同样干净返回 502 translation_failed
    admin
        .put_settings(
            "e2e-protocol",
            "default",
            &json!({"mode": "trap_response_header"}),
        )
        .await
        .expect("set trap_response_header");
    let r_trap_hdr = send_protocol_request(
        &d.inference_url(),
        &key,
        "openai_responses",
        "trap-fallback",
        false,
        json!({}),
    )
    .await;
    assert_eq!(r_trap_hdr.status(), 502);

    // 4. 注入 trap_response_stream：响应头已发出后中途 Trap，流干净中止且不泄漏 BodyHandle
    admin
        .put_settings(
            "e2e-protocol",
            "default",
            &json!({"mode": "trap_response_stream"}),
        )
        .await
        .expect("set trap_response_stream");
    let mut r_trap_stream = send_protocol_request(
        &d.inference_url(),
        &key,
        "openai_responses",
        "trap-fallback",
        true,
        json!({}),
    )
    .await;
    assert_eq!(r_trap_stream.status(), 200);
    let mut got_partial = false;
    let mut got_err = false;
    while let Some(item) = r_trap_stream.chunk().await.transpose() {
        match item {
            Ok(b) => {
                if String::from_utf8_lossy(&b).contains("partial") {
                    got_partial = true;
                }
            }
            Err(_) => {
                got_err = true;
                break;
            }
        }
    }
    assert!(got_partial, "流中途 Trap 前已写出的首块应先到达客户端");
    assert!(got_err, "流中途 Trap 必须以错误中止流而非伪装为正常 EOF");

    tokio::time::sleep(Duration::from_millis(80)).await;
    let pipe = admin.pipeline().await.expect("pipeline");
    assert_eq!(pipe.live_body_handles, 0, "流中途 Trap 后句柄必须归零");
    let st = admin.protocol().await.expect("protocol status");
    assert!(st.translations_failed >= 2);
}
