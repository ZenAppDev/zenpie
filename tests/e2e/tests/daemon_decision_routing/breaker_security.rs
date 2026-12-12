//! `E2E-DECISION-007`..`008` 与 `router-core 1.2.0` 合规套件：动态超时收紧、高延迟熔断恢复、安全回落脱敏、零原文落盘与 UI/Manifest 校验。

use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use zenpie_decl::{DeclNode, PageLayout};
use zenpie_e2e::official::plugins_repo;
use zenpie_e2e::upstream::Reply;
use zenpie_plugin::testing::{ConformanceSuite, ManifestCheckInput, PluginCapabilitiesSpec};

use crate::{Env, jev_reply, standard_anthropic_candidates};

fn walk_files(root: &Path, out: &mut Vec<std::path::PathBuf>) {
    let Ok(rd) = std::fs::read_dir(root) else {
        return;
    };
    for entry in rd.flatten() {
        let p = entry.path();
        if p.is_dir() {
            walk_files(&p, out);
        } else if p.is_file() {
            out.push(p);
        }
    }
}

/// E2E-DECISION-007：动态超时收紧（800ms→200ms）、`p50 > 400ms` 延迟过高熔断、0ms 短路与冷却 30s 单探测恢复。
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_decision_007_dynamic_timeout_tightening_p50_breaker_and_half_open_recovery() {
    let env = Env::start(true).await;
    let base = env.up.base_url();

    env.admin
        .put_settings(
            "router-core",
            "default",
            &json!({
                "routes": [
                    {
                        "name": "smart-tighten",
                        "strategy": "failover",
                        "decision": {
                            "enabled": true,
                            "kind": "systemone",
                            "base_url": format!("{base}/jev-tighten/v1"),
                            "model": "jev-latest",
                            "pool": "jev-main",
                            "timeout_ms": 800,
                            "cooldown_secs": 30
                        },
                        "candidates": standard_anthropic_candidates()
                    },
                    {
                        "name": "smart-p50",
                        "strategy": "failover",
                        "decision": {
                            "enabled": true,
                            "kind": "systemone",
                            "base_url": format!("{base}/jev-p50/v1"),
                            "model": "jev-latest",
                            "pool": "jev-main",
                            "timeout_ms": 800,
                            "cooldown_secs": 30
                        },
                        "candidates": standard_anthropic_candidates()
                    }
                ]
            }),
        )
        .await
        .expect("settings");

    // ── 步骤 ①：12 次 80ms 正常假决策建立窗口，将 effective_timeout_ms 从 800ms 收紧到 ~200ms，再注入 450ms 慢响应
    for _ in 0..12 {
        env.up.once(
            "POST",
            "/jev-tighten/v1/systemone",
            jev_reply("opus-deep", 0.9).with_head_delay(Duration::from_millis(80)),
        );
    }
    for i in 0..12 {
        let (st, rid, _) = env
            .post_messages(
                Some(&format!("sess-fast-{i}")),
                &json!({"model": "smart-tighten", "max_tokens": 16, "messages": [{"role": "user", "content": "fast sample"}]}),
            )
            .await;
        assert_eq!(st, 200);
        let tr = env.trace_for(&rid).await;
        assert_eq!(tr.decision.expect("dec").status, "selected");
    }

    let status_after_fast = env.admin.router_status().await.expect("status");
    let g_tighten = status_after_fast
        .groups
        .iter()
        .find(|g| g.name == "smart-tighten")
        .expect("smart-tighten group");
    assert_eq!(g_tighten.sample_count, 12);
    assert_eq!(g_tighten.breaker_state, "closed");
    assert!(
        g_tighten.effective_timeout_ms <= 260,
        "12 次 80ms 后动态超时应显著收紧（约 200ms），实测 {}ms (p90={:?}ms)",
        g_tighten.effective_timeout_ms,
        g_tighten.p90_ms
    );
    let tightened_timeout = g_tighten.effective_timeout_ms;

    // 注入 1 次 450ms 慢响应：必须在收紧后的 effective_timeout_ms 左右即超时回落，而不等满 800ms
    env.up.once(
        "POST",
        "/jev-tighten/v1/systemone",
        jev_reply("opus-deep", 0.9).with_head_delay(Duration::from_millis(450)),
    );
    let t0 = Instant::now();
    let (st_slow, rid_slow, body_slow) = env
        .post_messages(
            Some("sess-slow-cut"),
            &json!({"model": "smart-tighten", "max_tokens": 16, "messages": [{"role": "user", "content": "slow cut"}]}),
        )
        .await;
    let wall_ms = t0.elapsed().as_millis() as u64;
    assert_eq!(st_slow, 200);
    assert!(
        String::from_utf8_lossy(&body_slow).contains("sonnet-ok"),
        "超时后应退回默认首位 sonnet-default"
    );
    let tr_slow = env.trace_for(&rid_slow).await;
    let d_slow = tr_slow.decision.expect("slow trace");
    let slow_hop_ms: u64 = tr_slow.hops.iter().map(|h| h.latency_ms).sum();
    let slow_routing_ms = tr_slow.total_ms.saturating_sub(slow_hop_ms);
    eprintln!(
        "[E2E-DECISION-007] tightened_timeout={tightened_timeout}ms, decision.latency_ms={}ms, routing_ms={slow_routing_ms}ms, wall_ms={wall_ms}ms, hop_ms={slow_hop_ms}ms",
        d_slow.latency_ms
    );
    assert_eq!(d_slow.status, "fallback");
    assert_eq!(d_slow.fallback_reason.as_deref(), Some("timeout"));
    assert_eq!(d_slow.effective_timeout_ms, Some(tightened_timeout));
    assert!(
        d_slow.latency_ms <= tightened_timeout + 150 && d_slow.latency_ms < 400,
        "决策阶段应在收紧阈值（{tightened_timeout}ms）附近及时超时，不应等满 450ms/800ms，实测 decision.latency_ms={}ms",
        d_slow.latency_ms
    );

    // ── 步骤 ②：独立决策组冷启动（上限 800ms）持续注入 10 次 500ms 慢响应（全部成功、连续失败=0），
    // 严格由 p50 > 400ms 触发熔断
    for _ in 0..10 {
        env.up.once(
            "POST",
            "/jev-p50/v1/systemone",
            jev_reply("opus-deep", 0.9).with_head_delay(Duration::from_millis(500)),
        );
    }
    for i in 0..10 {
        let (st, rid, _) = env
            .post_messages(
                Some(&format!("sess-p50-{i}")),
                &json!({"model": "smart-p50", "max_tokens": 16, "messages": [{"role": "user", "content": "slow p50"}]}),
            )
            .await;
        assert_eq!(st, 200);
        let tr = env.trace_for(&rid).await;
        assert_eq!(
            tr.decision.expect("p50 sample").status,
            "selected",
            "500ms < 800ms 应成功选模并记入高延迟样本"
        );
    }

    let status_open = env.admin.router_status().await.expect("status open");
    let g_p50 = status_open
        .groups
        .iter()
        .find(|g| g.name == "smart-p50")
        .expect("smart-p50 group");
    assert_eq!(g_p50.sample_count, 10);
    assert!(
        g_p50.p50_ms.unwrap_or(0) > 400,
        "p50 应 > 400ms，实测 {:?}",
        g_p50.p50_ms
    );
    assert_eq!(g_p50.breaker_state, "open", "p50 > 400ms 必须打开熔断");
    assert!(g_p50.cooldown_remaining_ms > 0);

    // 冷却期内新请求：0ms 跳过决策，假决策命中数不变
    let hits_before_skip = env.up.hits("/jev-p50/v1/systemone").len();
    let (st_skip, rid_skip, body_skip) = env
        .post_messages(
            Some("sess-p50-skip"),
            &json!({"model": "smart-p50", "max_tokens": 16, "messages": [{"role": "user", "content": "during cooldown"}]}),
        )
        .await;
    assert_eq!(st_skip, 200);
    assert!(String::from_utf8_lossy(&body_skip).contains("sonnet-ok"));
    assert_eq!(
        env.up.hits("/jev-p50/v1/systemone").len(),
        hits_before_skip,
        "熔断冷却期内不得发起任何外部决策调用"
    );
    let tr_skip = env.trace_for(&rid_skip).await;
    let d_skip = tr_skip.decision.expect("skip trace");
    assert_eq!(d_skip.status, "fallback");
    assert_eq!(d_skip.fallback_reason.as_deref(), Some("breaker_open"));
    assert!(
        d_skip.latency_ms < 20,
        "熔断跳过应近乎 0ms：{}",
        d_skip.latency_ms
    );

    // ── 步骤 ③：通过开发态时钟推进 30 秒后恢复 80ms 假决策发探测请求，成功即关闭熔断并清空旧慢样本
    let _ = env.daemon.advance_clock(Duration::from_secs(30)).await;
    env.up.once(
        "POST",
        "/jev-p50/v1/systemone",
        jev_reply("opus-deep", 0.93).with_head_delay(Duration::from_millis(80)),
    );
    let (st_probe, rid_probe, body_probe) = env
        .post_messages(
            Some("sess-p50-probe"),
            &json!({"model": "smart-p50", "max_tokens": 16, "messages": [{"role": "user", "content": "half open probe"}]}),
        )
        .await;
    assert_eq!(st_probe, 200);
    assert!(String::from_utf8_lossy(&body_probe).contains("opus-ok"));
    let tr_probe = env.trace_for(&rid_probe).await;
    let d_probe = tr_probe.decision.expect("probe trace");
    assert_eq!(d_probe.status, "selected");
    assert_eq!(d_probe.chosen_candidate.as_deref(), Some("opus-deep"));

    let status_recovered = env.admin.router_status().await.expect("status recovered");
    let g_rec = status_recovered
        .groups
        .iter()
        .find(|g| g.name == "smart-p50")
        .expect("smart-p50 recovered");
    assert_eq!(g_rec.breaker_state, "closed", "探测成功后应关闭熔断");
    assert_eq!(
        g_rec.sample_count, 1,
        "恢复必须清空历史旧慢样本仅留本次探测"
    );
    assert_eq!(g_rec.cooldown_remaining_ms, 0);
}

/// E2E-DECISION-008：低置信度、`__none__`、非法 JSON、未授权域名回落、密钥打码与全实例零原文落盘。
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_decision_008_fallbacks_redaction_and_zero_prompt_persistence() {
    let env = Env::start(true).await;
    let base = env.up.base_url();

    env.admin
        .put_settings(
            "router-core",
            "default",
            &json!({
                "routes": [
                    {
                        "name": "smart-fallback",
                        "strategy": "failover",
                        "decision": {
                            "enabled": true,
                            "kind": "systemone",
                            "base_url": format!("{base}/jev/v1"),
                            "model": "jev-latest",
                            "pool": "jev-main",
                            "timeout_ms": 800,
                            "min_confidence": 0.6
                        },
                        "candidates": standard_anthropic_candidates()
                    },
                    {
                        "name": "smart-ungranted",
                        "strategy": "failover",
                        "decision": {
                            "enabled": true,
                            "kind": "systemone",
                            "base_url": "https://ungranted.decision.invalid/v1",
                            "model": "jev-latest",
                            "pool": "jev-main",
                            "timeout_ms": 800
                        },
                        "candidates": standard_anthropic_candidates()
                    }
                ]
            }),
        )
        .await
        .expect("settings");

    let secret = "sk-live-secret1234567890";
    let marker = "PROMPT_RAW_CHECK_9941";
    let make_prompt = |tag: &str| {
        json!({
            "model": "smart-fallback",
            "max_tokens": 16,
            "messages": [{"role": "user", "content": format!("case {tag} {marker} key={secret}")}]
        })
    };

    // 1. 低置信度 0.3
    env.up
        .once("POST", "/jev/v1/systemone", jev_reply("opus-deep", 0.3));
    let (s1, rid1, b1) = env
        .post_messages(Some("sess-fb-low"), &make_prompt("low"))
        .await;
    assert_eq!(s1, 200);
    assert!(String::from_utf8_lossy(&b1).contains("sonnet-ok"));
    let d1 = env.trace_for(&rid1).await.decision.expect("d1");
    assert_eq!(d1.status, "fallback");
    assert_eq!(d1.fallback_reason.as_deref(), Some("low_confidence"));

    // 2. __none__
    env.up
        .once("POST", "/jev/v1/systemone", jev_reply("__none__", 0.95));
    let (s2, rid2, b2) = env
        .post_messages(Some("sess-fb-none"), &make_prompt("none"))
        .await;
    assert_eq!(s2, 200);
    assert!(String::from_utf8_lossy(&b2).contains("sonnet-ok"));
    let d2 = env.trace_for(&rid2).await.decision.expect("d2");
    assert_eq!(d2.status, "fallback");
    assert_eq!(d2.fallback_reason.as_deref(), Some("none_matched"));

    // 3. 非法 JSON（故意在响应体中回显 marker，验证日志绝不落盘原文）
    env.up.once(
        "POST",
        "/jev/v1/systemone",
        Reply::bytes(200, format!("not-json-response {marker}")),
    );
    let (s3, rid3, b3) = env
        .post_messages(Some("sess-fb-bad"), &make_prompt("bad"))
        .await;
    assert_eq!(s3, 200);
    assert!(String::from_utf8_lossy(&b3).contains("sonnet-ok"));
    let d3 = env.trace_for(&rid3).await.decision.expect("d3");
    assert_eq!(d3.status, "fallback");
    assert_eq!(d3.fallback_reason.as_deref(), Some("invalid_output"));

    // 4. 未授权域名（不发任何外网流量，直接 capability-denied -> host_not_granted）
    let (s4, rid4, b4) = env
        .post_messages(
            Some("sess-fb-host"),
            &json!({
                "model": "smart-ungranted",
                "max_tokens": 16,
                "messages": [{"role": "user", "content": format!("ungranted {marker} key={secret}")}]
            }),
        )
        .await;
    assert_eq!(s4, 200);
    assert!(String::from_utf8_lossy(&b4).contains("sonnet-ok"));
    let d4 = env.trace_for(&rid4).await.decision.expect("d4");
    assert_eq!(d4.status, "fallback");
    assert_eq!(d4.fallback_reason.as_deref(), Some("host_not_granted"));

    // 以上 4 类场景均不得误触发熔断
    let rstatus = env.admin.router_status().await.expect("status");
    for g in &rstatus.groups {
        assert_eq!(
            g.breaker_state, "closed",
            "路由组 {} 不应因业务回落或未授权域名误熔断",
            g.name
        );
    }

    // 发往假决策服务的摘要已将密钥打码为 ••••
    let jev_hits = env.up.hits("/jev/v1/systemone");
    assert_eq!(jev_hits.len(), 3);
    for hit in &jev_hits {
        let raw = String::from_utf8_lossy(&hit.body);
        assert!(raw.contains("••••"), "决策摘要必须包含打码掩码：{raw}");
        assert!(
            !raw.contains(secret),
            "发往假决策服务的摘要严禁泄露明文密钥：{raw}"
        );
    }

    // 遍历 /api/v1/requests、/api/v1/logs 与实例目录全部文件均搜不到 PROMPT_RAW_CHECK_9941 与明文密钥
    let reqs_json = serde_json::to_string(&env.admin.requests(None, 100).await.expect("requests"))
        .expect("serialize requests");
    assert!(
        !reqs_json.contains(marker) && !reqs_json.contains(secret),
        "/api/v1/requests 不得包含提问原文或密钥"
    );

    let logs_json =
        serde_json::to_string(&env.admin.logs().await.expect("logs")).expect("serialize logs");
    assert!(
        !logs_json.contains(marker) && !logs_json.contains(secret),
        "/api/v1/logs 不得包含提问原文或密钥：{logs_json}"
    );

    let mut files = Vec::new();
    walk_files(&env.home_path, &mut files);
    assert!(!files.is_empty());
    for file in files {
        let bytes = std::fs::read(&file).expect("read home file");
        let text = String::from_utf8_lossy(&bytes);
        assert!(
            !text.contains(marker),
            "实例目录文件 {} 不得落盘提问标记词 {marker}",
            file.display()
        );
        assert!(
            !text.contains(secret),
            "实例目录文件 {} 不得落盘明文密钥",
            file.display()
        );
    }
}

/// 联合验收 `router-core 1.2.0` 实机 `describe()` 6 列表格与 `zenpie_plugin::testing::ConformanceSuite` 7/7 合规。
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_decision_conformance_router_core_040_suite_and_decl() {
    let env = Env::start(true).await;
    let base = env.up.base_url();

    env.admin
        .put_settings(
            "router-core",
            "default",
            &json!({
                "routes": [
                    {
                        "name": "smart-coding",
                        "strategy": "failover",
                        "decision": {
                            "enabled": true,
                            "kind": "systemone",
                            "base_url": format!("{base}/jev/v1"),
                            "model": "jev-latest",
                            "pool": "jev-main",
                            "timeout_ms": 800
                        },
                        "candidates": standard_anthropic_candidates()
                    },
                    {
                        "name": "static-route",
                        "strategy": "failover",
                        "candidates": [
                            {"plugin": "provider-std", "provider": "an-sonnet", "model": "claude-sonnet-4-5", "protocol": "anthropic"}
                        ]
                    }
                ]
            }),
        )
        .await
        .expect("settings");

    let described: Value = env
        .admin
        .post("/api/v1/plugins/router-core/ui/describe", &json!({}))
        .await
        .expect("router-core describe");
    assert_eq!(described["layout"], "form_settings");
    let table = &described["nodes"][0]["children"][0];
    assert_eq!(
        table["columns"],
        json!([
            "模型别名",
            "分配方式",
            "备用顺序",
            "切换到远程服务器备用",
            "智能选路",
            "连续对话保持"
        ])
    );

    let manifest_text =
        std::fs::read_to_string(plugins_repo().join("core/router-core/plugin.toml"))
            .expect("read router-core plugin.toml");
    let manifest =
        zenpie_host::Manifest::parse(&manifest_text).expect("parse router-core manifest");
    assert_eq!(manifest.id, "router-core");
    assert!(!manifest.version.is_empty());
    assert!(manifest.capabilities.http_allow_hosts.is_empty());
    assert!(manifest.capabilities.storage);

    let decl_layout: PageLayout =
        serde_json::from_value(described["layout"].clone()).expect("PageLayout");
    let decl_nodes: Vec<DeclNode> =
        serde_json::from_value(described["nodes"].clone()).expect("Vec<DeclNode>");
    let input = ManifestCheckInput {
        id: manifest.id.clone(),
        version: manifest.version.clone(),
        abi_version: manifest.abi_version.clone(),
        decl_version: manifest
            .decl_version
            .clone()
            .unwrap_or_else(|| "1.0".into()),
        slots: manifest
            .modules
            .iter()
            .map(|m| m.slot.as_str().to_string())
            .collect(),
        worlds: vec!["router-plugin".into()],
        capabilities: PluginCapabilitiesSpec {
            http_allow_hosts: manifest.capabilities.http_allow_hosts.clone(),
            storage: manifest.capabilities.storage,
            use_slots: manifest
                .capabilities
                .use_slots
                .iter()
                .map(|s| s.as_str().to_string())
                .collect(),
            agent_paths: manifest.capabilities.agent_paths.clone(),
            browser_relay: manifest.capabilities.browser_relay,
        },
        decl_layout,
        decl_nodes,
    };
    let report = ConformanceSuite::run(&input);
    assert_eq!(report.checks.len(), 7);
    assert!(
        report.all_passed(),
        "router-core 0.0.1 conformance checks failed: {:?}",
        report.failed_checks()
    );
}
