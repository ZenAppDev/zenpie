//! `E2E-DECISION-005`..`006`：带图能力/上下文压缩打破亲和重选、多会话并发隔离与精确 LRU 淘汰。

use std::time::Duration;

use serde_json::json;

use crate::{Env, jev_reply, standard_anthropic_candidates};

/// E2E-DECISION-005：带图能力不兼容与上下文压缩（含首条消息变更及 `is_compact`）打破亲和重选。
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_decision_005_image_capability_and_compaction_break_affinity() {
    let env = Env::start(true).await;
    let base = env.up.base_url();

    env.admin
        .put_settings(
            "router-core",
            "default",
            &json!({
                "routes": [{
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
                }]
            }),
        )
        .await
        .expect("settings");

    // 1. 首轮锁定纯文本候选 text-fast（supports_images = false）
    env.up
        .once("POST", "/jev/v1/systemone", jev_reply("text-fast", 0.9));
    let (s1, _, b1) = env
        .post_messages(
            Some("sess-break"),
            &json!({
                "model": "smart-coding",
                "max_tokens": 32,
                "messages": [{"role": "user", "content": "查一条 git 命令"}]
            }),
        )
        .await;
    assert_eq!(s1, 200);
    assert!(String::from_utf8_lossy(&b1).contains("haiku-ok"));

    // 2. 带图请求：触发 capability_mismatch 打破亲和，且发给 Jev 的 criteria 剔除 text-fast
    env.up
        .once("POST", "/jev/v1/systemone", jev_reply("opus-deep", 0.88));
    let (s2, rid2, b2) = env
        .post_messages(
            Some("sess-break"),
            &json!({
                "model": "smart-coding",
                "max_tokens": 32,
                "messages": [
                    {"role": "user", "content": "查一条 git 命令"},
                    {"role": "user", "content": [
                        {"type": "text", "text": "看这张架构图"},
                        {"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": "iVBORw0KGgo="}}
                    ]}
                ]
            }),
        )
        .await;
    assert_eq!(s2, 200);
    assert!(String::from_utf8_lossy(&b2).contains("opus-ok"));
    let t2 = env.trace_for(&rid2).await;
    let d2 = t2.decision.expect("image break trace");
    assert_eq!(d2.status, "selected");
    assert_eq!(d2.affinity.as_deref(), Some("broken"));
    assert_eq!(
        d2.affinity_break_reason.as_deref(),
        Some("capability_mismatch")
    );
    assert_eq!(d2.chosen_candidate.as_deref(), Some("opus-deep"));

    let jev_hits = env.up.hits("/jev/v1/systemone");
    assert_eq!(jev_hits.len(), 2);
    let criteria_img = &jev_hits[1].json()["questions"]["candidate"]["criteria"];
    assert!(
        criteria_img.get("text-fast").is_none(),
        "带图请求候选集合必须过滤 supports_images=false 的 text-fast：{criteria_img}"
    );
    assert_eq!(jev_hits[1].json()["state"]["has_images"], true);

    // 3a. 替换首条历史消息模拟上下文压缩：触发 context_compacted
    env.up.once(
        "POST",
        "/jev/v1/systemone",
        jev_reply("sonnet-default", 0.84),
    );
    let (s3, rid3, b3) = env
        .post_messages(
            Some("sess-break"),
            &json!({
                "model": "smart-coding",
                "max_tokens": 32,
                "messages": [
                    {"role": "user", "content": "[对话摘要] 已完成架构图分析，现进入单文件实现"},
                    {"role": "user", "content": "写一下这个 helper"}
                ]
            }),
        )
        .await;
    assert_eq!(s3, 200);
    assert!(String::from_utf8_lossy(&b3).contains("sonnet-ok"));
    let t3 = env.trace_for(&rid3).await;
    let d3 = t3.decision.expect("compact hash break trace");
    assert_eq!(d3.affinity.as_deref(), Some("broken"));
    assert_eq!(
        d3.affinity_break_reason.as_deref(),
        Some("context_compacted")
    );
    assert_eq!(d3.chosen_candidate.as_deref(), Some("sonnet-default"));

    // 3b. 显式 /compact 压缩指令（首条消息不变）同样触发 context_compacted
    env.up
        .once("POST", "/jev/v1/systemone", jev_reply("opus-deep", 0.91));
    let (s4, rid4, b4) = env
        .post_messages(
            Some("sess-break"),
            &json!({
                "model": "smart-coding",
                "max_tokens": 32,
                "messages": [
                    {"role": "user", "content": "[对话摘要] 已完成架构图分析，现进入单文件实现"},
                    {"role": "user", "content": "/compact focus on core refactor"}
                ]
            }),
        )
        .await;
    assert_eq!(s4, 200);
    assert!(String::from_utf8_lossy(&b4).contains("opus-ok"));
    let t4 = env.trace_for(&rid4).await;
    let d4 = t4.decision.expect("is_compact flag trace");
    assert_eq!(d4.affinity.as_deref(), Some("broken"));
    assert_eq!(
        d4.affinity_break_reason.as_deref(),
        Some("context_compacted")
    );
    assert_eq!(d4.chosen_candidate.as_deref(), Some("opus-deep"));
}

/// E2E-DECISION-006：多会话并发隔离与小容量精确 LRU（32 条容量写入 40 会话，近期 8 条全命中、最早 8 条平稳淘汰重选）。
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_decision_006_multi_session_isolation_and_lru_eviction() {
    let env = Env::start(true).await;
    let base = env.up.base_url();

    env.admin
        .put_settings(
            "router-core",
            "default",
            &json!({
                "routes": [{
                    "name": "smart-lru",
                    "strategy": "failover",
                    "decision": {
                        "enabled": true,
                        "kind": "systemone",
                        "base_url": format!("{base}/jev/v1"),
                        "model": "jev-latest",
                        "pool": "jev-main",
                        "timeout_ms": 800,
                        "affinity_capacity": 32
                    },
                    "candidates": standard_anthropic_candidates()
                }]
            }),
        )
        .await
        .expect("settings");

    // 确定性决策规则：偶数会话选 opus-deep，奇数会话选 sonnet-default
    env.up.handler("POST", "/jev/v1/systemone", |seen| {
        let last = seen.json()["state"]["last_user"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        if last.contains("PICK_OPUS") {
            Some(jev_reply("opus-deep", 0.91))
        } else {
            Some(jev_reply("sonnet-default", 0.91))
        }
    });

    // 分 5 波并发写入 40 个不同会话（每波 8 并发），既验证多实例并发 CAS 写无丢失，
    // 又保证 wave 0（0..8）严格早于 wave 1..4（8..40）
    for wave in 0..5usize {
        let mut handles = Vec::with_capacity(8);
        for offset in 0..8usize {
            let idx = wave * 8 + offset;
            let inf = env.inf.clone();
            let key = env.key.clone();
            let client = env.client.clone();
            handles.push(tokio::spawn(async move {
                let sid = format!("sess-lru-{idx:02}");
                let tag = if idx % 2 == 0 {
                    "PICK_OPUS"
                } else {
                    "PICK_SONNET"
                };
                let body = json!({
                    "model": "smart-lru",
                    "max_tokens": 16,
                    "messages": [{"role": "user", "content": format!("session {idx} {tag}")}]
                });
                let resp = client
                    .post(format!("{inf}/v1/messages"))
                    .header("authorization", format!("Bearer {key}"))
                    .header("content-type", "application/json")
                    .header("x-session-id", sid)
                    .body(serde_json::to_vec(&body).expect("json"))
                    .send()
                    .await
                    .expect("send");
                assert_eq!(resp.status(), 200);
                let text = resp.text().await.expect("text");
                if idx % 2 == 0 {
                    assert!(text.contains("opus-ok"), "sess {idx} 串台：{text}");
                } else {
                    assert!(text.contains("sonnet-ok"), "sess {idx} 串台：{text}");
                }
            }));
        }
        for h in handles {
            h.await.expect("wave join");
        }
        // 波次间推进逻辑时钟 10ms，确保波次时间戳单调可分
        let _ = env.daemon.advance_clock(Duration::from_millis(10)).await;
    }

    assert_eq!(env.up.hits("/jev/v1/systemone").len(), 40);
    let st_mid = env.admin.router_status().await.expect("status");
    assert_eq!(st_mid.affinity.capacity, 32);
    assert_eq!(st_mid.affinity.entries, 32);

    // 重访最近 8 个会话（32..40）：全部命中亲和且不串台、0 次新增决策
    for idx in 32..40usize {
        let sid = format!("sess-lru-{idx:02}");
        let tag = if idx % 2 == 0 {
            "PICK_OPUS"
        } else {
            "PICK_SONNET"
        };
        let (st, rid, body) = env
            .post_messages(
                Some(&sid),
                &json!({
                    "model": "smart-lru",
                    "max_tokens": 16,
                    "messages": [{"role": "user", "content": format!("session {idx} {tag}")}]
                }),
            )
            .await;
        assert_eq!(st, 200);
        let text = String::from_utf8_lossy(&body);
        let expected_cand = if idx % 2 == 0 {
            assert!(text.contains("opus-ok"));
            "opus-deep"
        } else {
            assert!(text.contains("sonnet-ok"));
            "sonnet-default"
        };
        let tr = env.trace_for(&rid).await;
        let dec = tr.decision.expect("recent decision");
        assert_eq!(dec.status, "affinity_hit", "最近会话 {sid} 不得被误淘汰");
        assert_eq!(dec.chosen_candidate.as_deref(), Some(expected_cand));
    }
    assert_eq!(
        env.up.hits("/jev/v1/systemone").len(),
        40,
        "重访最近 8 个会话不得触发新决策"
    );

    // 重访最早 8 个会话（0..8）：已被 32 条 LRU 平稳淘汰，全部重新触发决策
    for idx in 0..8usize {
        let sid = format!("sess-lru-{idx:02}");
        let tag = if idx % 2 == 0 {
            "PICK_OPUS"
        } else {
            "PICK_SONNET"
        };
        let (st, rid, body) = env
            .post_messages(
                Some(&sid),
                &json!({
                    "model": "smart-lru",
                    "max_tokens": 16,
                    "messages": [{"role": "user", "content": format!("session {idx} {tag}")}]
                }),
            )
            .await;
        assert_eq!(st, 200);
        let text = String::from_utf8_lossy(&body);
        if idx % 2 == 0 {
            assert!(text.contains("opus-ok"));
        } else {
            assert!(text.contains("sonnet-ok"));
        }
        let tr = env.trace_for(&rid).await;
        let dec = tr.decision.expect("evicted decision");
        assert_eq!(dec.status, "selected", "最早会话 {sid} 应已淘汰并重选");
        assert_eq!(dec.affinity.as_deref(), Some("created"));
    }
    assert_eq!(env.up.hits("/jev/v1/systemone").len(), 48);
}
