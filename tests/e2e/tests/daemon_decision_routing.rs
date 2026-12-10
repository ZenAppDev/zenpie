//! Layer B（`daemon`）：真实 `zenpie` 网关 + 真实官方 `router-core 1.2.0` + `provider-std` + 本地假上游，
//! 完整端到端验收 `docs/specs/decision-routing-scope.md` 第 4 节全部场景 `E2E-DECISION-001` ~ `008`
//! 及 `zenpie-plugin-test` 合规检查。

#![forbid(unsafe_code)]

use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use zenpie_api::{AddPoolKeyRequest, NewKeyRequest, RequestTrace, federation_headers};
use zenpie_client::AdminClient;
use zenpie_decl::{DeclNode, PageLayout};
use zenpie_e2e::daemon::{Daemon, DaemonOptions, http_client};
use zenpie_e2e::official::{install_official, plugins_repo};
use zenpie_e2e::upstream::{Reply, Upstream};
use zenpie_plugin_test::{ConformanceSuite, ManifestCheckInput, PluginCapabilitiesSpec};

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

async fn grant_local(admin: &AdminClient, id: &str) {
    let _: Value = admin
        .put(
            &format!("/api/v1/plugins/{id}/granted-hosts"),
            &json!({"hosts": ["127.0.0.1"]}),
        )
        .await
        .expect("grant local host");
}

async fn pool_key(admin: &AdminClient, plugin: &str, pool: &str, secret: &str) {
    admin
        .add_pool_key(
            plugin,
            pool,
            &AddPoolKeyRequest {
                label: secret.into(),
                secret: secret.into(),
                weight: 1,
                priority: 0,
            },
        )
        .await
        .expect("add pool key");
}

async fn api_key(admin: &AdminClient, agent: Option<&str>) -> String {
    admin
        .add_api_key(&NewKeyRequest {
            label: "decision-e2e".into(),
            agent: agent.map(str::to_string),
            ..NewKeyRequest::default()
        })
        .await
        .expect("add api key")
        .secret
}

struct Env {
    _home: tempfile::TempDir,
    home_path: std::path::PathBuf,
    up: Upstream,
    daemon: Daemon,
    admin: AdminClient,
    client: reqwest::Client,
    key: String,
    inf: String,
}

impl Env {
    async fn start(grant_router_local: bool) -> Self {
        let up = Upstream::start().await;
        let home = tempfile::tempdir().expect("tempdir");
        let home_path = home.path().to_path_buf();
        install_official(&home_path, "core/router-core");
        install_official(&home_path, "providers/std");
        let daemon = Daemon::start(&home_path, &DaemonOptions::default());
        let admin = daemon.admin_client();
        activate(&admin, "router-core").await;
        activate(&admin, "provider-std").await;
        grant_local(&admin, "provider-std").await;
        if grant_router_local {
            grant_local(&admin, "router-core").await;
        }
        let base = up.base_url();
        admin
            .put_settings(
                "provider-std",
                "default",
                &json!({"instances": {
                    "an-sonnet": {"kind": "anthropic", "base_url": format!("{base}/an-sonnet")},
                    "an-opus":   {"kind": "anthropic", "base_url": format!("{base}/an-opus")},
                    "an-haiku":  {"kind": "anthropic", "base_url": format!("{base}/an-haiku")},
                    "oa-sonnet": {"kind": "openai",    "base_url": format!("{base}/oa-sonnet")},
                    "oa-opus":   {"kind": "openai",    "base_url": format!("{base}/oa-opus")}
                }}),
            )
            .await
            .expect("provider-std settings");
        for inst in ["an-sonnet", "an-opus", "an-haiku", "oa-sonnet", "oa-opus"] {
            pool_key(&admin, "provider-std", inst, &format!("sk-{inst}-test")).await;
        }
        pool_key(&admin, "router-core", "jev-main", "sk-jev-decision-test").await;
        pool_key(&admin, "router-core", "oai-main", "sk-oai-decision-test").await;

        // 默认所有推理上游返回正常 200 JSON，单测可按需用 once() 覆写失败/SSE
        up.always(
            "POST",
            "/an-sonnet/v1/messages",
            Reply::json(
                200,
                &json!({"id": "m-sonnet", "type": "message", "content": [{"type": "text", "text": "sonnet-ok"}]}),
            ),
        );
        up.always(
            "POST",
            "/an-opus/v1/messages",
            Reply::json(
                200,
                &json!({"id": "m-opus", "type": "message", "content": [{"type": "text", "text": "opus-ok"}]}),
            ),
        );
        up.always(
            "POST",
            "/an-haiku/v1/messages",
            Reply::json(
                200,
                &json!({"id": "m-haiku", "type": "message", "content": [{"type": "text", "text": "haiku-ok"}]}),
            ),
        );
        up.always(
            "POST",
            "/oa-sonnet/v1/chat/completions",
            Reply::json(
                200,
                &json!({"id": "c-sonnet", "choices": [{"message": {"role": "assistant", "content": "oa-sonnet-ok"}}]}),
            ),
        );
        up.always(
            "POST",
            "/oa-opus/v1/chat/completions",
            Reply::json(
                200,
                &json!({"id": "c-opus", "choices": [{"message": {"role": "assistant", "content": "oa-opus-ok"}}]}),
            ),
        );

        let key = api_key(&admin, Some("claude")).await;
        let inf = daemon.inference_url();
        let client = http_client();
        Self {
            _home: home,
            home_path,
            up,
            daemon,
            admin,
            client,
            key,
            inf,
        }
    }

    async fn post_messages(
        &self,
        session_id: Option<&str>,
        body: &Value,
    ) -> (u16, String, Vec<u8>) {
        self.post_endpoint("/v1/messages", session_id, body).await
    }

    async fn post_chat(&self, session_id: Option<&str>, body: &Value) -> (u16, String, Vec<u8>) {
        self.post_endpoint("/v1/chat/completions", session_id, body)
            .await
    }

    async fn post_endpoint(
        &self,
        path: &str,
        session_id: Option<&str>,
        body: &Value,
    ) -> (u16, String, Vec<u8>) {
        let mut req = self
            .client
            .post(format!("{}{path}", self.inf))
            .header("authorization", format!("Bearer {}", self.key))
            .header("content-type", "application/json");
        if let Some(sid) = session_id {
            req = req.header("x-session-id", sid);
        }
        let resp = req
            .body(serde_json::to_vec(body).expect("json"))
            .send()
            .await
            .expect("send inference");
        let status = resp.status().as_u16();
        let req_id = resp
            .headers()
            .get(federation_headers::REQUEST_ID)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_string();
        let bytes = resp.bytes().await.expect("read body").to_vec();
        (status, req_id, bytes)
    }

    async fn trace_for(&self, req_id: &str) -> RequestTrace {
        for _ in 0..40 {
            let traces = self
                .admin
                .requests(Some(req_id), 5)
                .await
                .expect("requests");
            if let Some(t) = traces.into_iter().find(|t| t.request_id == req_id) {
                return t;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
        panic!("未找到 request_id={req_id} 对应的 RequestTrace");
    }
}

fn jev_reply(choice: &str, prob: f64) -> Reply {
    Reply::json(
        200,
        &json!({
            "model": "jev-1.13.0",
            "answers": {
                "candidate": {
                    "type": "choice",
                    "choice": choice,
                    "probabilities": { choice: prob },
                    "confidence": prob
                }
            }
        }),
    )
}

fn oai_decision_reply(candidate: &str, confidence: f64) -> Reply {
    let content = json!({"candidate": candidate, "confidence": confidence}).to_string();
    Reply::json(
        200,
        &json!({
            "choices": [{
                "message": {"role": "assistant", "content": content}
            }]
        }),
    )
}

fn standard_anthropic_candidates() -> Value {
    json!([
        {
            "id": "sonnet-default",
            "description": "常规功能开发、单文件修改与日常调试",
            "plugin": "provider-std",
            "provider": "an-sonnet",
            "model": "claude-sonnet-4-5",
            "protocol": "anthropic"
        },
        {
            "id": "opus-deep",
            "description": "跨模块架构设计、大规模重构或疑难并发排障",
            "plugin": "provider-std",
            "provider": "an-opus",
            "model": "claude-opus-4-6",
            "protocol": "anthropic"
        },
        {
            "id": "text-fast",
            "description": "纯文本简单命令查询、语法解释或单行小改",
            "supports_images": false,
            "plugin": "provider-std",
            "provider": "an-haiku",
            "model": "claude-haiku-4-5",
            "protocol": "anthropic"
        }
    ])
}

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

/// E2E-DECISION-001：未开启决策零额外开销、单候选免决策、流式直通与静态选路延迟断言。
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_decision_001_static_zero_overhead_and_single_candidate_shortcut() {
    let env = Env::start(true).await;
    let base = env.up.base_url();

    // 若静态或单候选组误调用假决策服务，600ms 延迟会立刻暴露额外开销
    env.up.always(
        "POST",
        "/jev/v1/systemone",
        jev_reply("opus-deep", 0.95).with_head_delay(Duration::from_millis(600)),
    );

    env.admin
        .put_settings(
            "router-core",
            "default",
            &json!({
                "routes": [
                    {
                        "name": "static-route",
                        "strategy": "failover",
                        "candidates": [
                            {"plugin": "provider-std", "provider": "an-sonnet", "model": "claude-sonnet-4-5", "protocol": "anthropic"}
                        ]
                    },
                    {
                        "name": "single-proto-decision",
                        "strategy": "failover",
                        "allow_protocol_translation": false,
                        "decision": {
                            "enabled": true,
                            "kind": "systemone",
                            "base_url": format!("{base}/jev/v1"),
                            "model": "jev-latest",
                            "pool": "jev-main",
                            "timeout_ms": 800
                        },
                        "candidates": [
                            {"id": "sonnet-only", "description": "Anthropic 唯一候选", "plugin": "provider-std", "provider": "an-sonnet", "model": "claude-sonnet-4-5", "protocol": "anthropic"},
                            {"id": "oa-other", "description": "仅 OpenAI", "plugin": "provider-std", "provider": "oa-opus", "model": "gpt-4o", "protocol": "openai"}
                        ]
                    },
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
                    }
                ]
            }),
        )
        .await
        .expect("router-core settings");

    // 1. 普通静态路由组（含 SSE 流式直通）
    env.up.once(
        "POST",
        "/an-sonnet/v1/messages",
        Reply::sse(
            &[
                "{\"type\":\"content_block_delta\",\"text\":\"hi\"}",
                "[DONE]",
            ],
            Duration::from_millis(5),
        ),
    );
    let (status, req_id, body) = env
        .post_messages(
            Some("sess-static"),
            &json!({"model": "static-route", "stream": true, "max_tokens": 16, "messages": [{"role": "user", "content": "hello"}]}),
        )
        .await;
    assert_eq!(status, 200);
    assert!(String::from_utf8_lossy(&body).contains("content_block_delta"));
    let t_static = env.trace_for(&req_id).await;
    assert!(
        t_static.decision.is_none(),
        "未开启决策的静态路由组不应产生 decision 追踪：{:?}",
        t_static.decision
    );

    // 2. 非决策路由组选路开销断言：对真实编译的 router-core.wasm 做热身后 5 次静态 select-candidates 调用
    //    （剥离 provider-std 与 loopback HTTP 干扰），同时在真实 zenpie 网关上确认静态组零 decision 追踪、零假决策命中。
    let wasm_bytes = std::fs::read(plugins_repo().join("core/router-core/plugin.wasm"))
        .expect("read router-core plugin.wasm");
    let manifest_text =
        std::fs::read_to_string(plugins_repo().join("core/router-core/plugin.toml"))
            .expect("read router-core plugin.toml");
    let manifest = zenpie_host::Manifest::parse(&manifest_text).expect("manifest");
    let rt = zenpie_host::wasm::WasmRuntime::default();
    let module = rt
        .compile(&wasm_bytes, &manifest)
        .expect("compile router-core");
    let settings = zenpie_host::wasm::MemorySettings::default();
    settings.set(
        "router-core",
        "default",
        json!({
            "routes": [{
                "name": "static-route",
                "strategy": "failover",
                "candidates": [
                    {"plugin": "provider-std", "provider": "an-sonnet", "model": "claude-sonnet-4-5", "protocol": "anthropic"}
                ]
            }]
        }),
    );
    let plugin = rt.plugin(
        module,
        &manifest,
        zenpie_host::wasm::HostServices {
            settings: Some(std::sync::Arc::new(settings)),
            ..zenpie_host::wasm::HostServices::default()
        },
    );
    plugin.warm_up().expect("warm up router-core");
    let select_args = serde_json::to_vec(&json!({
        "route-ctx": {
            "op": "route",
            "model": "static-route",
            "protocol": "anthropic",
            "agent": "claude",
            "stream": false,
            "now_ms": 1_000,
            "session_key": "sk_static_bench",
            "first_user_hash": "",
            "has_images": false,
            "is_compact": false,
            "prompt_digest": Value::Null
        }
    }))
    .expect("args");
    // 预热 1 次消除首次线性内存页初始化抖动
    let _ = plugin
        .call(
            &zenpie_host::bus::CallContext::host(),
            "router",
            "select-candidates",
            select_args.clone(),
        )
        .await
        .expect("warmup call");
    let mut static_select_ms = Vec::with_capacity(5);
    for _ in 0..5 {
        let t0 = Instant::now();
        let out = plugin
            .call(
                &zenpie_host::bus::CallContext::host(),
                "router",
                "select-candidates",
                select_args.clone(),
            )
            .await
            .expect("static select-candidates");
        let elapsed_ms = t0.elapsed().as_millis() as u64;
        let val = zenpie_host::wasm::unwrap_result(out.value.unwrap_or(Value::Null))
            .expect("static route ok");
        assert!(val.is_array(), "未开启决策路由组必须原样返回数组：{val}");
        static_select_ms.push(elapsed_ms);
    }
    static_select_ms.sort_unstable();
    let min_select_ms = static_select_ms[0];
    eprintln!(
        "[E2E-DECISION-001] router-core.wasm static select-candidates debug samples={static_select_ms:?}ms (min={min_select_ms}ms)"
    );
    // debug 模式 wasmi 解释器比 release 慢约 30x，这里用宽松简单上界防止 CI 波动，
    // 同时远低于任何外部 HTTP/决策延迟（600ms）
    assert!(
        min_select_ms < 300,
        "未开启决策的静态路由组选路耗时异常偏高：samples={static_select_ms:?}ms"
    );

    // 3. 真实 zenpie 网关静态路由组零 decision 追踪验证
    for i in 0..3 {
        let (st, rid, _) = env
            .post_messages(
                Some("sess-static-bench"),
                &json!({"model": "static-route", "max_tokens": 16, "messages": [{"role": "user", "content": format!("ping {i}")}]}),
            )
            .await;
        assert_eq!(st, 200);
        let tr = env.trace_for(&rid).await;
        assert!(tr.decision.is_none());
    }

    // 3. 过滤后仅剩 1 个兼容候选的决策组：直接免决策返回 single_candidate，且不调假决策服务
    let (st2, rid2, _) = env
        .post_messages(
            Some("sess-single"),
            &json!({"model": "single-proto-decision", "max_tokens": 16, "messages": [{"role": "user", "content": "single candidate"}]}),
        )
        .await;
    assert_eq!(st2, 200);
    let t_single = env.trace_for(&rid2).await;
    let dec = t_single.decision.expect("single_candidate decision trace");
    assert_eq!(dec.status, "single_candidate");
    assert_eq!(dec.affinity.as_deref(), Some("created"));
    assert_eq!(dec.chosen_candidate.as_deref(), Some("sonnet-only"));
    assert!(
        dec.latency_ms < 10,
        "单候选免决策选路耗时应 < 10ms，实测 {}ms",
        dec.latency_ms
    );

    assert_eq!(
        env.up.hits("/jev/v1/systemone").len(),
        0,
        "静态组与单候选组均不得命中假决策服务"
    );
}

/// E2E-DECISION-002：Jev（`systemone`）与 OpenAI 兼容（`openai_chat`）双协议选模成功。
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_decision_002_jev_and_openai_chat_protocols_select_successfully() {
    let env = Env::start(true).await;
    let base = env.up.base_url();

    env.admin
        .put_settings(
            "router-core",
            "default",
            &json!({
                "routes": [
                    {
                        "name": "smart-jev",
                        "strategy": "failover",
                        "decision": {
                            "enabled": true,
                            "kind": "systemone",
                            "base_url": format!("{base}/jev/v1"),
                            "model": "jev-latest",
                            "pool": "jev-main",
                            "timeout_ms": 800,
                            "min_confidence": 0.6,
                            "instructions": "拿不准一律选 __none__"
                        },
                        "candidates": standard_anthropic_candidates()
                    },
                    {
                        "name": "smart-oai",
                        "strategy": "failover",
                        "decision": {
                            "enabled": true,
                            "kind": "openai_chat",
                            "base_url": format!("{base}/oai/v1"),
                            "model": "gpt-4.1-nano",
                            "pool": "oai-main",
                            "timeout_ms": 800,
                            "min_confidence": 0.6
                        },
                        "candidates": [
                            {
                                "id": "oa-fast",
                                "description": "常规任务",
                                "plugin": "provider-std",
                                "provider": "oa-sonnet",
                                "model": "gpt-4o-mini",
                                "protocol": "openai"
                            },
                            {
                                "id": "oa-deep",
                                "description": "复杂架构设计",
                                "plugin": "provider-std",
                                "provider": "oa-opus",
                                "model": "gpt-4.1",
                                "protocol": "openai"
                            }
                        ]
                    }
                ]
            }),
        )
        .await
        .expect("router-core settings");

    env.up
        .once("POST", "/jev/v1/systemone", jev_reply("opus-deep", 0.89));
    env.up.once(
        "POST",
        "/oai/v1/chat/completions",
        oai_decision_reply("oa-deep", 0.85),
    );

    // 1. Jev 协议
    let (st1, rid1, body1) = env
        .post_messages(
            Some("sess-jev-1"),
            &json!({
                "model": "smart-jev",
                "max_tokens": 32,
                "messages": [{"role": "user", "content": "请设计跨模块热重载并发围栏方案"}]
            }),
        )
        .await;
    assert_eq!(st1, 200);
    assert!(String::from_utf8_lossy(&body1).contains("opus-ok"));
    assert_eq!(env.up.hits("/an-opus/v1/messages").len(), 1);
    assert_eq!(env.up.hits("/an-sonnet/v1/messages").len(), 0);

    let jev_hits = env.up.hits("/jev/v1/systemone");
    assert_eq!(jev_hits.len(), 1);
    let jev_req = jev_hits[0].json();
    assert_eq!(jev_req["model"], "jev-latest");
    assert_eq!(jev_req["state"]["protocol"], "anthropic");
    assert_eq!(jev_req["state"]["has_images"], false);
    assert_eq!(
        jev_req["state"]["last_user"],
        "请设计跨模块热重载并发围栏方案"
    );
    assert_eq!(jev_req["questions"]["candidate"]["type"], "choice");
    assert!(jev_req["questions"]["candidate"]["criteria"]["opus-deep"].is_string());
    assert!(jev_req["questions"]["candidate"]["criteria"]["__none__"].is_string());

    let t1 = env.trace_for(&rid1).await;
    let d1 = t1.decision.expect("jev decision trace");
    assert_eq!(d1.status, "selected");
    assert_eq!(d1.affinity.as_deref(), Some("created"));
    assert_eq!(d1.chosen_candidate.as_deref(), Some("opus-deep"));
    assert!((d1.confidence.expect("confidence") - 0.89).abs() < 1e-6);

    // 2. OpenAI 兼容协议
    let (st2, rid2, body2) = env
        .post_chat(
            Some("sess-oai-1"),
            &json!({
                "model": "smart-oai",
                "messages": [{"role": "user", "content": "设计分布式一致性架构"}]
            }),
        )
        .await;
    assert_eq!(st2, 200);
    assert!(String::from_utf8_lossy(&body2).contains("oa-opus-ok"));
    assert_eq!(env.up.hits("/oa-opus/v1/chat/completions").len(), 1);
    assert_eq!(env.up.hits("/oa-sonnet/v1/chat/completions").len(), 0);

    let oai_hits = env.up.hits("/oai/v1/chat/completions");
    assert_eq!(oai_hits.len(), 1);
    let oai_req = oai_hits[0].json();
    assert_eq!(oai_req["model"], "gpt-4.1-nano");
    assert_eq!(oai_req["stream"], false);
    assert_eq!(oai_req["temperature"], 0);
    assert_eq!(oai_req["max_tokens"], 64);
    assert_eq!(oai_req["response_format"]["type"], "json_object");
    assert_eq!(oai_req["messages"].as_array().expect("messages").len(), 2);

    let t2 = env.trace_for(&rid2).await;
    let d2 = t2.decision.expect("oai decision trace");
    assert_eq!(d2.status, "selected");
    assert_eq!(d2.affinity.as_deref(), Some("created"));
    assert_eq!(d2.chosen_candidate.as_deref(), Some("oa-deep"));
    assert!((d2.confidence.expect("confidence") - 0.85).abs() < 1e-6);
}

/// E2E-DECISION-003：同会话连续 5 轮亲和锁定（含 tool 回传与故意命中他模型描述的追问）与 `/api/v1/router/status` 指标。
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_decision_003_session_affinity_5_turns_with_tool_turn_and_status_metrics() {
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
                        "timeout_ms": 800,
                        "affinity_ttl_secs": 3600
                    },
                    "candidates": standard_anthropic_candidates()
                }]
            }),
        )
        .await
        .expect("settings");

    // 仅给第 1 轮排队 1 次 Jev 响应；若后 4 轮再调 Jev 会收到 404 或增加命中数
    env.up
        .once("POST", "/jev/v1/systemone", jev_reply("opus-deep", 0.92));

    let first_msg = json!({"role": "user", "content": "重构网关核心热重载管线"});
    let turns = [
        vec![first_msg.clone()],
        vec![
            first_msg.clone(),
            json!({"role": "assistant", "content": "好的，我们先看现状。"}),
            json!({"role": "user", "content": "继续拆解锁顺序"}),
        ],
        vec![
            first_msg.clone(),
            json!({"role": "assistant", "content": "正在读取文件"}),
            json!({"role": "tool", "content": "fn reload() { /* tool output */ }"}),
            json!({"role": "user", "content": "纯文本简单命令查询、语法解释或单行小改"}),
        ],
        vec![
            first_msg.clone(),
            json!({"role": "user", "content": "再帮我解释一个简单 shell 命令用法"}),
        ],
        vec![
            first_msg.clone(),
            json!({"role": "user", "content": "最后总结一下修改清单"}),
        ],
    ];

    for (idx, msgs) in turns.iter().enumerate() {
        let (st, rid, body) = env
            .post_messages(
                Some("sess-5turns"),
                &json!({"model": "smart-coding", "max_tokens": 32, "messages": msgs}),
            )
            .await;
        assert_eq!(st, 200, "turn {} failed", idx + 1);
        assert!(String::from_utf8_lossy(&body).contains("opus-ok"));
        let tr = env.trace_for(&rid).await;
        let dec = tr.decision.expect("decision trace");
        assert_eq!(dec.chosen_candidate.as_deref(), Some("opus-deep"));
        if idx == 0 {
            assert_eq!(dec.status, "selected");
            assert_eq!(dec.affinity.as_deref(), Some("created"));
        } else {
            assert_eq!(dec.status, "affinity_hit", "turn {} 应命中亲和", idx + 1);
            assert_eq!(dec.affinity.as_deref(), Some("hit"));
        }
    }

    assert_eq!(env.up.hits("/an-opus/v1/messages").len(), 5);
    assert_eq!(env.up.hits("/an-sonnet/v1/messages").len(), 0);
    assert_eq!(env.up.hits("/an-haiku/v1/messages").len(), 0);
    assert_eq!(
        env.up.hits("/jev/v1/systemone").len(),
        1,
        "后 4 轮命中亲和，假决策服务新增命中必须为 0"
    );

    let status = env.admin.router_status().await.expect("router_status");
    assert_eq!(status.affinity.entries, 1);
    assert_eq!(status.affinity.created, 1);
    assert_eq!(status.affinity.hits, 4);
    assert_eq!(status.affinity.broken, 0);
    assert!(
        (status.affinity.hit_rate - 0.8).abs() < 1e-6,
        "hit_rate 应为 0.8，实测 {}",
        status.affinity.hit_rate
    );
}

/// E2E-DECISION-004：目标故障自动换绑且旧目标恢复后不回切。
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_decision_004_target_failover_rebinds_and_never_switches_back() {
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

    // 第 1 轮选定候选 A（sonnet-default）
    env.up.once(
        "POST",
        "/jev/v1/systemone",
        jev_reply("sonnet-default", 0.91),
    );
    let body_req = json!({
        "model": "smart-coding",
        "max_tokens": 32,
        "messages": [{"role": "user", "content": "日常功能开发"}]
    });

    let (s1, _, b1) = env.post_messages(Some("sess-rebind"), &body_req).await;
    assert_eq!(s1, 200);
    assert!(String::from_utf8_lossy(&b1).contains("sonnet-ok"));
    assert_eq!(env.up.hits("/an-sonnet/v1/messages").len(), 1);
    assert_eq!(env.up.hits("/an-opus/v1/messages").len(), 0);

    // 第 2 轮：候选 A 返回 502，网关顺延到候选 B（opus-deep）返回 200 并换绑亲和到 B
    env.up.once(
        "POST",
        "/an-sonnet/v1/messages",
        Reply::json(502, &json!({"error": "bad gateway"})),
    );
    let (s2, _, b2) = env.post_messages(Some("sess-rebind"), &body_req).await;
    assert_eq!(s2, 200);
    assert!(String::from_utf8_lossy(&b2).contains("opus-ok"));
    let sonnet_hits_after_turn2 = env.up.hits("/an-sonnet/v1/messages").len();
    assert_eq!(sonnet_hits_after_turn2, 2);
    assert_eq!(env.up.hits("/an-opus/v1/messages").len(), 1);

    // 第 3 轮：候选 A 已恢复 200（always），同会话继续走 B，不回切到 A
    let (s3, rid3, b3) = env.post_messages(Some("sess-rebind"), &body_req).await;
    assert_eq!(s3, 200);
    assert!(String::from_utf8_lossy(&b3).contains("opus-ok"));
    assert_eq!(
        env.up.hits("/an-sonnet/v1/messages").len(),
        sonnet_hits_after_turn2,
        "第 3 轮不得切回旧候选 A"
    );
    assert_eq!(env.up.hits("/an-opus/v1/messages").len(), 2);
    assert_eq!(env.up.hits("/jev/v1/systemone").len(), 1);

    let t3 = env.trace_for(&rid3).await;
    let d3 = t3.decision.expect("turn3 decision");
    assert_eq!(d3.status, "affinity_hit");
    assert_eq!(d3.chosen_candidate.as_deref(), Some("opus-deep"));
}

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

/// 联合验收 `router-core 1.2.0` 实机 `describe()` 6 列表格与 `zenpie-plugin-test::ConformanceSuite` 7/7 合规。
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
            "策略",
            "候选链",
            "跨安全域回退",
            "动态决策",
            "会话亲和"
        ])
    );

    let manifest_text =
        std::fs::read_to_string(plugins_repo().join("core/router-core/plugin.toml"))
            .expect("read router-core plugin.toml");
    let manifest =
        zenpie_host::Manifest::parse(&manifest_text).expect("parse router-core manifest");
    assert_eq!(manifest.id, "router-core");
    assert_eq!(manifest.version, "1.2.0");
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
        },
        decl_layout,
        decl_nodes,
    };
    let report = ConformanceSuite::run(&input);
    assert_eq!(report.checks.len(), 7);
    assert!(
        report.all_passed(),
        "router-core 1.2.0 conformance checks failed: {:?}",
        report.failed_checks()
    );
}
