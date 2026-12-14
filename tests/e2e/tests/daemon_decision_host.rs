//! Layer B（`daemon`）：切片 1 宿主契约轻量夹具端到端验收。
//!
//! 在不依赖外仓 `router-core 0.4.0` 的前提下，用 `tests/e2e/fixtures/guest` 校验：
//! 1. 宿主侧 `E2E-DECISION-001`（静态组与单候选组 0 决策外呼、0 摘要提取、6 会话头透传、流式响应与低选路耗时）；
//! 2. 宿主侧 `E2E-DECISION-008`（5 类凭据脱敏为 `••••`、零提问原文落盘与日志隔离、`RequestTrace.decision`、
//!    `/api/v1/router/status`、`host_not_granted` 回落、以及开发态/生产态时钟偏移隔离）。

#![forbid(unsafe_code)]

use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use zenpie_api::{AddPoolKeyRequest, NewKeyRequest};
use zenpie_desktop::client::AdminClient;
use zenpie_e2e::daemon::{Daemon, DaemonOptions, http_client, install_plugin_dir};
use zenpie_e2e::upstream::{Reply, Upstream};
use zenpie_e2e::{GuestVariant, PluginSpec, guest_wasm};
use zenpie_host::{Activation, Slot};

async fn activate(admin: &AdminClient, id: &str) {
    admin.enable(id).await.expect("enable");
    let sha = admin
        .plugins()
        .await
        .expect("plugins")
        .into_iter()
        .find(|p| p.id == id)
        .and_then(|p| p.sha256)
        .expect("sha256");
    admin.confirm(id, &sha).await.expect("confirm");
    let info = admin
        .plugins()
        .await
        .expect("plugins")
        .into_iter()
        .find(|p| p.id == id)
        .expect("info");
    assert!(
        matches!(info.state, zenpie_api::PluginState::Active { .. }),
        "{id}: {:?}",
        info.state
    );
}

async fn grant_hosts(admin: &AdminClient, id: &str, hosts: &[&str]) {
    let _: Value = admin
        .put(
            &format!("/api/v1/plugins/{id}/granted-hosts"),
            &json!({"hosts": hosts}),
        )
        .await
        .expect("grant");
}

async fn api_key(admin: &AdminClient) -> String {
    admin
        .add_api_key(&NewKeyRequest {
            label: "decision-host-test".into(),
            ..NewKeyRequest::default()
        })
        .await
        .expect("api key")
        .secret
}

fn install_fixtures(home: &Path) {
    let wasm = guest_wasm(GuestVariant::Gateway).to_vec();
    let router = PluginSpec::new("fixture-router", Slot::Router)
        .activation(Activation::Eager)
        .with_storage(true)
        .entry_bytes(wasm.clone());
    let provider = PluginSpec::new("fixture-provider", Slot::Provider)
        .activation(Activation::Eager)
        .entry_bytes(wasm.clone());
    let usage = PluginSpec::new("fixture-usage", Slot::Observer)
        .activation(Activation::Eager)
        .with_storage(true)
        .entry_bytes(wasm);
    install_plugin_dir(home, &router);
    install_plugin_dir(home, &provider);
    install_plugin_dir(home, &usage);
}

async fn activate_usage_fixture(admin: &AdminClient) {
    activate(admin, "fixture-usage").await;
    admin
        .put_settings(
            "fixture-usage",
            "default",
            &json!({"mode": "usage_recorder"}),
        )
        .await
        .expect("usage settings");
}

async fn flush_usage_fixture(admin: &AdminClient) {
    let _: Value = admin
        .post("/api/v1/observers/fixture-usage/flush", &json!({}))
        .await
        .expect("flush usage observer");
}

fn contains_bytes_recursive(dir: &Path, needle: &[u8]) -> Vec<String> {
    let mut hits = Vec::new();
    let Ok(rd) = std::fs::read_dir(dir) else {
        return hits;
    };
    for entry in rd.flatten() {
        let p = entry.path();
        if p.is_dir() {
            hits.extend(contains_bytes_recursive(&p, needle));
        } else if p.is_file()
            && let Ok(bytes) = std::fs::read(&p)
            && bytes.windows(needle.len()).any(|w| w == needle)
        {
            hits.push(p.display().to_string());
        }
    }
    hits
}

/// E2E-DECISION-001（宿主侧夹具验收）：静态组与单候选组零决策外呼、零摘要构造、6 个会话头透传、流式响应正常且选路低开销。
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_decision_host_001_static_and_single_candidate_zero_digest_and_header_forwarding() {
    let up = Upstream::start().await;
    let home = tempfile::tempdir().expect("home");
    install_fixtures(home.path());
    let d = Daemon::start(home.path(), &DaemonOptions::default());
    let admin = d.admin_client();

    activate(&admin, "fixture-router").await;
    activate(&admin, "fixture-provider").await;
    activate_usage_fixture(&admin).await;
    grant_hosts(&admin, "fixture-router", &["127.0.0.1"]).await;
    grant_hosts(&admin, "fixture-provider", &["127.0.0.1"]).await;

    let base = up.base_url();
    admin
        .put_settings(
            "fixture-provider",
            "default",
            &json!({"provider_base": format!("{base}/up")}),
        )
        .await
        .expect("provider settings");
    admin
        .put_settings(
            "fixture-router",
            "default",
            &json!({
                "router_mode": "decision_fixture",
                "provider_plugin": "fixture-provider",
                "decision_url": format!("{base}/dec/systemone"),
                "ungranted_decision_url": "https://denied.example.com/systemone"
            }),
        )
        .await
        .expect("router settings");

    up.always(
        "POST",
        "/up/v1/chat/completions",
        Reply::sse(&["{\"d\":1}", "[DONE]"], Duration::ZERO),
    );
    up.always(
        "POST",
        "/dec/systemone",
        Reply::json(200, &json!({"ok": true})),
    );

    let key = api_key(&admin).await;
    let inf = d.inference_url();
    let client = http_client();

    // 连续请求静态组与单候选组，附带全部 6 个会话请求头
    for model in ["static-route", "single-decision"] {
        let t0 = Instant::now();
        let resp = client
            .post(format!("{inf}/v1/chat/completions"))
            .header("authorization", format!("Bearer {key}"))
            .header("content-type", "application/json")
            .header("session_id", "s-1")
            .header("session-id", "s-2")
            .header("x-session-id", "s-3")
            .header("x-claude-code-session-id", "s-4")
            .header("x-opencode-session", "s-5")
            .header("x-session-affinity", "s-6")
            .body(
                serde_json::to_vec(&json!({
                    "model": model,
                    "stream": true,
                    "messages": [{"role": "user", "content": "list files"}]
                }))
                .expect("json"),
            )
            .send()
            .await
            .expect("send");
        let elapsed = t0.elapsed();
        assert_eq!(resp.status(), 200);
        let _ = resp.bytes().await.expect("resp body");
        let text = resp.text().await.expect("body");
        assert!(text.contains("[DONE]"), "流式响应完整：{text}");
        assert!(
            elapsed < Duration::from_millis(500),
            "本地回环整链路耗时合理：{elapsed:?}"
        );
    }

    assert_eq!(up.hits("/dec/systemone").len(), 0, "假决策服务命中必须为 0");
    let status = admin.router_status().await.expect("router status");
    assert_eq!(status.plugin_id.as_deref(), Some("fixture-router"));
    assert_eq!(
        status.affinity.created, 0,
        "静态组与单候选组不得触发 prompt_digest 提取"
    );

    let up_hits = up.hits("/up/v1/chat/completions");
    assert_eq!(up_hits.len(), 2);
    for (hdr, expected) in [
        ("session_id", "s-1"),
        ("session-id", "s-2"),
        ("x-session-id", "s-3"),
        ("x-claude-code-session-id", "s-4"),
        ("x-opencode-session", "s-5"),
        ("x-session-affinity", "s-6"),
    ] {
        assert_eq!(
            up_hits[0].header(hdr).as_deref(),
            Some(expected),
            "会话请求头 {hdr} 必须透传给上游"
        );
    }

    // 校验 RequestTrace：静态组 decision == None，单候选组 decision.status == "single_candidate"
    flush_usage_fixture(&admin).await;
    let traces = admin.requests(None, 10).await.expect("requests");
    let static_t = traces
        .iter()
        .find(|t| t.model.as_deref() == Some("static-route"))
        .expect("static trace");
    assert!(static_t.decision.is_none());
    let single_t = traces
        .iter()
        .find(|t| t.model.as_deref() == Some("single-decision"))
        .expect("single trace");
    assert_eq!(
        single_t.decision.as_ref().map(|d| d.status.as_str()),
        Some("single_candidate")
    );
}

/// E2E-DECISION-008（宿主侧夹具验收）：5 类凭据打码、零提问原文落盘与日志、未授权域名回落及开发/生产时钟偏移隔离。
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_decision_host_008_redaction_zero_prompt_persistence_and_clock_isolation() {
    let up = Upstream::start().await;
    let home = tempfile::tempdir().expect("home");
    install_fixtures(home.path());
    let d = Daemon::start(home.path(), &DaemonOptions::default());
    let admin = d.admin_client();

    activate(&admin, "fixture-router").await;
    activate(&admin, "fixture-provider").await;
    activate_usage_fixture(&admin).await;
    grant_hosts(&admin, "fixture-router", &["127.0.0.1"]).await;
    grant_hosts(&admin, "fixture-provider", &["127.0.0.1"]).await;

    // 向宿主 KeyPool 登记一把池密钥，验证 HostKeyPools::redact 生效
    admin
        .add_pool_key(
            "fixture-router",
            "jev-main",
            &AddPoolKeyRequest {
                label: "pool-key".into(),
                secret: "pool-secret-token-7788".into(),
                weight: 1,
                priority: 0,
            },
        )
        .await
        .expect("pool key");

    let base = up.base_url();
    admin
        .put_settings(
            "fixture-provider",
            "default",
            &json!({"provider_base": format!("{base}/up")}),
        )
        .await
        .expect("provider settings");
    admin
        .put_settings(
            "fixture-router",
            "default",
            &json!({
                "router_mode": "decision_fixture",
                "provider_plugin": "fixture-provider",
                "decision_url": format!("{base}/dec/systemone"),
                "ungranted_decision_url": "https://denied.example.com/systemone"
            }),
        )
        .await
        .expect("router settings");

    up.always(
        "POST",
        "/dec/systemone",
        Reply::json(200, &json!({"choice": "cand-b"})).with_head_delay(Duration::from_millis(60)),
    );
    up.always(
        "POST",
        "/up/v1/chat/completions",
        Reply::json(200, &json!({"id": "ok"})),
    );

    let key = api_key(&admin).await;
    let inf = d.inference_url();
    let client = http_client();

    let marker = "PROMPT_RAW_CHECK_9941";
    let prompt_with_secrets = format!(
        "{marker} pool=pool-secret-token-7788 sk=sk-live-secret1234567890 auth=Bearer eyJhbGciOiJIUzI1NiJ9.secret zpk=zpk_test_secret_999 enc=enc:v1:ciphertext1234"
    );

    // 1. 触发两步决策并验证脱敏摘要与 elapsed-ms
    let resp = client
        .post(format!("{inf}/v1/chat/completions"))
        .header("authorization", format!("Bearer {key}"))
        .header("content-type", "application/json")
        .body(
            serde_json::to_vec(&json!({
                "model": "two-step-decision",
                "messages": [{"role": "user", "content": prompt_with_secrets}]
            }))
            .expect("json"),
        )
        .send()
        .await
        .expect("send");
    assert_eq!(resp.status(), 200);
    let _ = resp.bytes().await.expect("resp body");

    let dec_hits = up.hits("/dec/systemone");
    assert_eq!(dec_hits.len(), 1);
    let sent_body = String::from_utf8_lossy(&dec_hits[0].body);
    for leaked in [
        "pool-secret-token-7788",
        "sk-live-secret1234567890",
        "eyJhbGciOiJIUzI1NiJ9",
        "zpk_test_secret_999",
        "enc:v1:ciphertext1234",
    ] {
        assert!(
            !sent_body.contains(leaked),
            "发往决策服务的摘要泄露了凭据 {leaked}: {sent_body}"
        );
    }
    assert!(
        sent_body.contains("••••"),
        "摘要必须包含脱敏占位符：{sent_body}"
    );

    // 2. 未授权域名回落，主请求依然 200 且记录 host_not_granted
    let resp2 = client
        .post(format!("{inf}/v1/chat/completions"))
        .header("authorization", format!("Bearer {key}"))
        .header("content-type", "application/json")
        .body(
            serde_json::to_vec(&json!({
                "model": "ungranted-decision",
                "messages": [{"role": "user", "content": prompt_with_secrets}]
            }))
            .expect("json"),
        )
        .send()
        .await
        .expect("send ungranted");
    assert_eq!(resp2.status(), 200);
    let _ = resp2.bytes().await.expect("resp2 body");

    // 3. 验证 RequestTrace.decision 与全量零原文泄露（/api/v1/requests、/api/v1/logs、全部磁盘文件）
    flush_usage_fixture(&admin).await;
    let traces = admin.requests(None, 20).await.expect("requests");
    let traces_json = serde_json::to_string(&traces).expect("ser traces");
    assert!(!traces_json.contains(marker), "requests 不得含提问原文");
    assert!(!traces_json.contains("sk-live-secret1234567890"));

    let selected_t = traces
        .iter()
        .find(|t| t.model.as_deref() == Some("two-step-decision"))
        .expect("selected trace");
    let dec = selected_t.decision.as_ref().expect("decision");
    assert_eq!(dec.status, "selected");
    assert_eq!(dec.chosen_candidate.as_deref(), Some("cand-b"));
    assert!(
        dec.latency_ms >= 50,
        "elapsed-ms 应反映 60ms 延迟：{}",
        dec.latency_ms
    );

    let ungranted_t = traces
        .iter()
        .find(|t| t.model.as_deref() == Some("ungranted-decision"))
        .expect("ungranted trace");
    assert_eq!(
        ungranted_t
            .decision
            .as_ref()
            .and_then(|d| d.fallback_reason.as_deref()),
        Some("host_not_granted")
    );

    let logs = admin.logs().await.expect("logs");
    let logs_json = serde_json::to_string(&logs).expect("ser logs");
    assert!(!logs_json.contains(marker), "logs 不得含提问原文");
    assert!(!logs_json.contains("sk-live-secret1234567890"));

    let disk_marker_hits = contains_bytes_recursive(home.path(), marker.as_bytes());
    assert!(
        disk_marker_hits.is_empty(),
        "实例目录磁盘文件不得含提问原文：{disk_marker_hits:?}"
    );
    let disk_secret_hits = contains_bytes_recursive(home.path(), b"sk-live-secret1234567890");
    assert!(
        disk_secret_hits.is_empty(),
        "实例目录磁盘文件不得含明文密钥：{disk_secret_hits:?}"
    );

    // 4. 验证开发态 IPC 时钟推进 30s 生效
    let before_status = admin.router_status().await.expect("status before");
    let before_now = before_status.groups[0].p50_ms.expect("recorded now_ms");
    let advanced = d.advance_clock(Duration::from_secs(30)).await;
    assert!(advanced >= before_now + 30_000);
    // 再发一轮请求确认插件收到的 now_ms 前进了 >= 30_000ms
    let _ = client
        .post(format!("{inf}/v1/chat/completions"))
        .header("authorization", format!("Bearer {key}"))
        .header("content-type", "application/json")
        .body(
            serde_json::to_vec(&json!({
                "model": "static-route",
                "messages": [{"role": "user", "content": "ping"}]
            }))
            .expect("json"),
        )
        .send()
        .await
        .expect("send after clock");
    let after_status = admin.router_status().await.expect("status after");
    let after_now = after_status.groups[0].p50_ms.expect("recorded now_ms");
    assert!(
        after_now >= before_now + 30_000,
        "插件收到的 now_ms 应前进 >= 30_000ms：before={before_now}, after={after_now}"
    );

    // 5. 生产配置（不传 --dev-allow-private-network）必须拒绝 dev.advance-clock
    let prod_home = tempfile::tempdir().expect("prod home");
    let prod_opts = DaemonOptions {
        extra_args: Vec::new(),
        ..DaemonOptions::default()
    };
    let prod_daemon = Daemon::start(prod_home.path(), &prod_opts);
    let err = prod_daemon
        .ipc_call(&json!({"cmd": "dev.advance-clock", "ms": 30_000}))
        .await
        .expect_err("生产配置必须拒绝时钟推进");
    assert!(err.contains("开发测试模式"), "意外错误信息：{err}");
}
