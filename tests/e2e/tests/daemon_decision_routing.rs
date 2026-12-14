//! Layer B（`daemon`）：真实 `zenpie` 网关 + 真实官方 `router-core 1.2.0` + `protocol-bridge` + `provider-custom` + 本地假上游，
//! 完整端到端验收动态选模路由（`crates/zenpie-gateway/src/gateway/routing.rs`）全部场景 `E2E-DECISION-001` ~ `008`
//! 及 `zenpie-plugin::testing` 合规检查。

#![forbid(unsafe_code)]

mod daemon_decision_routing {
    mod affinity_lru;
    mod breaker_security;
}

use std::time::{Duration, Instant};

use serde_json::{Value, json};
use zenpie_api::{AddPoolKeyRequest, NewKeyRequest, RequestTrace, federation_headers};
use zenpie_desktop::client::AdminClient;
use zenpie_e2e::daemon::{Daemon, DaemonOptions, http_client};
use zenpie_e2e::official::{install_official, plugins_repo};
use zenpie_e2e::upstream::{Reply, Upstream};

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

pub(crate) struct Env {
    _home: tempfile::TempDir,
    pub(crate) home_path: std::path::PathBuf,
    pub(crate) up: Upstream,
    pub(crate) daemon: Daemon,
    pub(crate) admin: AdminClient,
    pub(crate) client: reqwest::Client,
    pub(crate) key: String,
    pub(crate) inf: String,
}

impl Env {
    pub(crate) async fn start(grant_router_local: bool) -> Self {
        let up = Upstream::start().await;
        let home = tempfile::tempdir().expect("tempdir");
        let home_path = home.path().to_path_buf();
        install_official(&home_path, "core/router-core");
        install_official(&home_path, "core/protocol-bridge");
        install_official(&home_path, "providers/custom");
        install_official(&home_path, "observers/usage");
        let daemon = Daemon::start(&home_path, &DaemonOptions::default());
        let admin = daemon.admin_client();
        activate(&admin, "router-core").await;
        activate(&admin, "protocol-bridge").await;
        activate(&admin, "provider-custom").await;
        activate(&admin, "observer-usage").await;
        grant_local(&admin, "provider-custom").await;
        if grant_router_local {
            grant_local(&admin, "router-core").await;
        }
        let base = up.base_url();
        admin
            .put_settings(
                "provider-custom",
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
            .expect("provider-custom settings");
        for inst in ["an-sonnet", "an-opus", "an-haiku", "oa-sonnet", "oa-opus"] {
            pool_key(&admin, "provider-custom", inst, &format!("sk-{inst}-test")).await;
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

    pub(crate) async fn post_messages(
        &self,
        session_id: Option<&str>,
        body: &Value,
    ) -> (u16, String, Vec<u8>) {
        self.post_endpoint("/v1/messages", session_id, body).await
    }

    pub(crate) async fn post_chat(
        &self,
        session_id: Option<&str>,
        body: &Value,
    ) -> (u16, String, Vec<u8>) {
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

    pub(crate) async fn trace_for(&self, req_id: &str) -> RequestTrace {
        for _ in 0..80 {
            let traces = self
                .admin
                .requests(Some(req_id), 5)
                .await
                .expect("requests");
            if let Some(t) = traces.into_iter().find(|t| t.request_id == req_id) {
                return t;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        panic!("未找到 request_id={req_id} 对应的 RequestTrace");
    }
}

pub(crate) fn jev_reply(choice: &str, prob: f64) -> Reply {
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

pub(crate) fn standard_anthropic_candidates() -> Value {
    json!([
        {
            "id": "sonnet-default",
            "description": "常规功能开发、单文件修改与日常调试",
            "plugin": "provider-custom",
            "provider": "an-sonnet",
            "model": "claude-sonnet-4-5",
            "protocol": "anthropic"
        },
        {
            "id": "opus-deep",
            "description": "跨模块架构设计、大规模重构或疑难并发排障",
            "plugin": "provider-custom",
            "provider": "an-opus",
            "model": "claude-opus-4-6",
            "protocol": "anthropic"
        },
        {
            "id": "text-fast",
            "description": "纯文本简单命令查询、语法解释或单行小改",
            "supports_images": false,
            "plugin": "provider-custom",
            "provider": "an-haiku",
            "model": "claude-haiku-4-5",
            "protocol": "anthropic"
        }
    ])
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
                            {"plugin": "provider-custom", "provider": "an-sonnet", "model": "claude-sonnet-4-5", "protocol": "anthropic"}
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
                            {"id": "sonnet-only", "description": "Anthropic 唯一候选", "plugin": "provider-custom", "provider": "an-sonnet", "model": "claude-sonnet-4-5", "protocol": "anthropic"},
                            {"id": "oa-other", "description": "仅 OpenAI", "plugin": "provider-custom", "provider": "oa-opus", "model": "gpt-4o", "protocol": "openai"}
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
    //    （剥离 provider-custom 与 loopback HTTP 干扰），同时在真实 zenpie 网关上确认静态组零 decision 追踪、零假决策命中。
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
                    {"plugin": "provider-custom", "provider": "an-sonnet", "model": "claude-sonnet-4-5", "protocol": "anthropic"}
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
        assert!(
            val["candidates"].is_array() && val["decision"].is_null(),
            "未开启决策路由组必须返回 decision=null 的候选信封：{val}"
        );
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

    // 4. 过滤后仅剩 1 个兼容候选的决策组：直接免决策返回 single_candidate，且不调假决策服务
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
                                "plugin": "provider-custom",
                                "provider": "oa-sonnet",
                                "model": "gpt-4o-mini",
                                "protocol": "openai"
                            },
                            {
                                "id": "oa-deep",
                                "description": "复杂架构设计",
                                "plugin": "provider-custom",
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

    // 第 2 轮：候选 A 持续返回 502（覆盖 #62 瞬态 2 次重试），网关顺延到候选 B（opus-deep）返回 200 并换绑亲和到 B
    for _ in 0..3 {
        env.up.once(
            "POST",
            "/an-sonnet/v1/messages",
            Reply::json(502, &json!({"error": "bad gateway"})),
        );
    }
    let (s2, _, b2) = env.post_messages(Some("sess-rebind"), &body_req).await;
    assert_eq!(s2, 200);
    assert!(String::from_utf8_lossy(&b2).contains("opus-ok"));
    let sonnet_hits_after_turn2 = env.up.hits("/an-sonnet/v1/messages").len();
    assert_eq!(sonnet_hits_after_turn2, 4);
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
