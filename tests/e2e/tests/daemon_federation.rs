//! Layer B/C（`daemon` + `desktop`）：多实例对等联邦全链路端到端验收（06-e2e-testing.md §2.5 `E2E-GATEWAY-006` / `E2E-FED-001`..`005`）。
//!
//! 全部拉起真实 `zenpied` 多节点进程 + 随机 `127.0.0.1:0` 双端口 + 本地 `axum` Fake 上游：零外网、零共享全局状态。

#![forbid(unsafe_code)]

use std::time::{Duration, Instant};

use desktop::federation::{
    DesktopNodeRecord, DesktopNodeStore, FederationWorkspace, InstanceScope,
};
use serde_json::{Value, json};
use zenpie_api::{
    AddPeerRequest, AddPoolKeyRequest, NetworkZone, NewKeyRequest, PeerHealth, federation_headers,
};
use zenpie_client::{AdminClient, InstanceConfig, NodeAccessMode};
use zenpie_e2e::daemon::{Daemon, DaemonOptions, http_client};
use zenpie_e2e::official::install_official;
use zenpie_e2e::upstream::{Reply, Upstream};

async fn post_json(
    url: &str,
    key: &str,
    extra: &[(&str, &str)],
    body: &Value,
) -> reqwest::Response {
    let mut req = http_client()
        .post(url)
        .header("authorization", format!("Bearer {key}"))
        .header("content-type", "application/json");
    for (k, v) in extra {
        req = req.header(*k, *v);
    }
    req.body(serde_json::to_vec(body).expect("json"))
        .send()
        .await
        .expect("send")
}

async fn get_json(url: &str, key: &str) -> Value {
    let resp = http_client()
        .get(url)
        .header("authorization", format!("Bearer {key}"))
        .send()
        .await
        .expect("get");
    resp_json(resp).await
}

async fn resp_json(resp: reqwest::Response) -> Value {
    let bytes = resp.bytes().await.expect("bytes");
    serde_json::from_slice(&bytes).expect("json")
}

fn peer_req(
    id: &str,
    name: &str,
    zone: NetworkZone,
    env: Option<&str>,
    inference_url: String,
    api_key: String,
) -> AddPeerRequest {
    AddPeerRequest {
        id: id.into(),
        name: name.into(),
        zone: Some(zone),
        env: env.map(str::to_string),
        inference_url,
        api_key,
        admin_url: None,
        proxy: Some("direct".into()),
        extra_roots: vec![],
        allow_insecure_http: true,
        enabled: true,
    }
}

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
}

async fn grant_local(admin: &AdminClient, id: &str) {
    let _: Value = admin
        .put(
            &format!("/api/v1/plugins/{id}/granted-hosts"),
            &json!({"hosts": ["127.0.0.1"]}),
        )
        .await
        .expect("grant");
}

async fn setup_provider_and_route(
    admin: &AdminClient,
    up_base: &str,
    prefix: &str,
    route_name: &str,
    upstream_model: &str,
    secret: &str,
) {
    activate(admin, "router-core").await;
    activate(admin, "provider-std").await;
    grant_local(admin, "provider-std").await;
    admin
        .put_settings(
            "provider-std",
            "default",
            &json!({"instances": {
                "openai": {"kind": "openai", "base_url": format!("{up_base}/{prefix}")}
            }}),
        )
        .await
        .expect("provider settings");
    admin
        .put_settings(
            "router-core",
            "default",
            &json!({"routes": [{
                "name": route_name,
                "candidates": [{
                    "plugin": "provider-std",
                    "provider": "openai",
                    "model": upstream_model
                }]
            }]}),
        )
        .await
        .expect("router settings");
    admin
        .add_pool_key(
            "provider-std",
            "openai",
            &AddPoolKeyRequest {
                label: secret.into(),
                secret: secret.into(),
                weight: 1,
                priority: 0,
            },
        )
        .await
        .expect("pool key");
}

fn mcp_fake(up: &Upstream, prefix: &str, tools: Value) {
    let p = prefix.to_string();
    up.handler("POST", &format!("/{p}"), move |seen| {
        let req = seen.json();
        let id = req["id"].clone();
        let result = match req["method"].as_str()? {
            "initialize" => json!({"protocolVersion": "2025-06-18", "capabilities": {"tools": {}}, "serverInfo": {"name": p}}),
            "notifications/initialized" => return Some(Reply::json(202, &json!({}))),
            "tools/list" => json!({"tools": tools}),
            "tools/call" => json!({"content": [{"type": "text", "text": format!("remote-mcp:{}:{}", req["params"]["name"].as_str()?, req["params"]["arguments"])}]}),
            _ => return None,
        };
        let mut r = Reply::sse(
            &[&json!({"jsonrpc": "2.0", "id": id, "result": result}).to_string()],
            Duration::ZERO,
        );
        r.headers.push(("mcp-session-id".into(), "sess-fed".into()));
        Some(r)
    });
}

fn start_node(home: &std::path::Path, zone: &str, env: &str, plugins: &[&str]) -> Daemon {
    for p in plugins {
        install_official(home, p);
    }
    let mut opts = DaemonOptions::default();
    opts.extra_args
        .extend(["--zone".into(), zone.into(), "--env".into(), env.into()]);
    Daemon::start(home, &opts)
}

async fn add_api_key(admin: &AdminClient, label: &str, allowed_zones: Vec<NetworkZone>) -> String {
    admin
        .add_api_key(&NewKeyRequest {
            label: label.into(),
            agent: Some("claude".into()),
            allowed_zones,
            ..NewKeyRequest::default()
        })
        .await
        .expect("api key")
        .secret
}

/// E2E-FED-001：两节点对等双向互联、非传递目录聚合、流式推理与 MCP 单跳汇聚。
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_fed_001_bidirectional_peer_single_hop_aggregation() {
    let up = Upstream::start().await;
    up.always(
        "POST",
        "/node_a/v1/chat/completions",
        Reply::sse(
            &[
                r#"{"id":"a1","choices":[{"delta":{"content":"from-node-a"}}]}"#,
                "[DONE]",
            ],
            Duration::ZERO,
        ),
    );
    up.always(
        "POST",
        "/node_b/v1/chat/completions",
        Reply::sse(
            &[
                r#"{"id":"b1","choices":[{"delta":{"content":"from-node-b"}}]}"#,
                "[DONE]",
            ],
            Duration::ZERO,
        ),
    );
    mcp_fake(
        &up,
        "mcp_b",
        json!([{"name": "corp_lookup", "description": "Corp DB lookup", "inputSchema": {"type": "object"}}]),
    );

    let home_a = tempfile::tempdir().expect("home_a");
    let home_b = tempfile::tempdir().expect("home_b");
    let node_a = start_node(
        home_a.path(),
        "local",
        "mac",
        &["core/router-core", "providers/std"],
    );
    let node_b = start_node(
        home_b.path(),
        "intranet",
        "corp",
        &["core/router-core", "providers/std", "core/mcp-hub"],
    );

    let admin_a = node_a.admin_client();
    let admin_b = node_b.admin_client();
    setup_provider_and_route(
        &admin_a,
        &up.base_url(),
        "node_a",
        "local-a",
        "gpt-a",
        "sk-a",
    )
    .await;
    setup_provider_and_route(
        &admin_b,
        &up.base_url(),
        "node_b",
        "gpu-b",
        "qwen-b",
        "sk-b",
    )
    .await;

    // 节点 B 开启本地 MCP 工具
    activate(&admin_b, "mcp-hub").await;
    grant_local(&admin_b, "mcp-hub").await;
    admin_b
        .put_settings(
            "mcp-hub",
            "default",
            &json!({
                "servers": [{
                    "id": "corp",
                    "url": format!("{}/mcp_b", up.base_url()),
                    "mode": "static",
                    "targets": "all"
                }]
            }),
        )
        .await
        .expect("mcp settings");

    let key_a = add_api_key(&admin_a, "peer-a", vec![]).await;
    let key_b = add_api_key(&admin_b, "peer-b", vec![]).await;

    // 双向互为对等节点（A ↔ B 无主从层级）
    let peer_b = admin_a
        .add_peer(&peer_req(
            "corp-gpu",
            "公司机房",
            NetworkZone::Intranet,
            Some("corp"),
            node_b.inference_url(),
            key_b.clone(),
        ))
        .await
        .expect("add peer b on a");
    assert_eq!(peer_b.health, PeerHealth::Online);

    let peer_a = admin_b
        .add_peer(&peer_req(
            "mac-local",
            "开发机",
            NetworkZone::Local,
            Some("mac"),
            node_a.inference_url(),
            key_a.clone(),
        ))
        .await
        .expect("add peer a on b");
    assert_eq!(peer_a.health, PeerHealth::Online);

    // 1. /v1/federation/catalog 严守只导出 origin = local
    let cat_b = get_json(
        &format!("{}/v1/federation/catalog", node_b.inference_url()),
        &key_b,
    )
    .await;
    let cat_models: Vec<&str> = cat_b["models"]
        .as_array()
        .expect("models")
        .iter()
        .filter_map(|m| m["id"].as_str())
        .collect();
    assert_eq!(cat_models, vec!["gpu-b"]);
    assert!(
        cat_b["mcp_tools"]
            .as_array()
            .expect("mcp_tools")
            .iter()
            .any(|t| t["name"] == "corp__corp_lookup"),
        "cat_b={cat_b}"
    );

    // 2. A 的 /v1/models 聚合到 corp-gpu/gpu-b，且 SSE 流式直通返回 from-node-b
    let models_a = get_json(&format!("{}/v1/models", node_a.inference_url()), &key_a).await;
    let ids_a: Vec<&str> = models_a["data"]
        .as_array()
        .expect("data")
        .iter()
        .filter_map(|m| m["id"].as_str())
        .collect();
    assert!(ids_a.contains(&"local-a"));
    assert!(ids_a.contains(&"corp-gpu/gpu-b"));

    let resp_ab = post_json(
        &format!("{}/v1/chat/completions", node_a.inference_url()),
        &key_a,
        &[],
        &json!({
            "model": "corp-gpu/gpu-b",
            "stream": true,
            "messages": [{"role": "user", "content": "hi"}]
        }),
    )
    .await;
    assert_eq!(resp_ab.status(), 200);
    let body_ab = resp_ab.text().await.expect("text");
    assert!(body_ab.contains("from-node-b"), "body={body_ab}");

    // 3. 反向 B -> A 同样可流畅调用
    let resp_ba = post_json(
        &format!("{}/v1/chat/completions", node_b.inference_url()),
        &key_b,
        &[],
        &json!({
            "model": "mac-local/local-a",
            "stream": true,
            "messages": [{"role": "user", "content": "reverse"}]
        }),
    )
    .await;
    assert_eq!(resp_ba.status(), 200);
    let body_ba = resp_ba.text().await.expect("text");
    assert!(body_ba.contains("from-node-a"), "body={body_ba}");

    // 4. A 通过 /mcp 透明汇聚并调用节点 B 的 MCP 工具
    let tools_list = resp_json(
        post_json(
            &format!("{}/mcp", node_a.inference_url()),
            &key_a,
            &[],
            &json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {}}),
        )
        .await,
    )
    .await;
    let names: Vec<&str> = tools_list["result"]["tools"]
        .as_array()
        .expect("tools")
        .iter()
        .filter_map(|t| t["name"].as_str())
        .collect();
    assert!(names.contains(&"corp__corp_lookup"), "names={names:?}");

    let call_res = resp_json(
        post_json(
            &format!("{}/mcp", node_a.inference_url()),
            &key_a,
            &[],
            &json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tools/call",
                "params": {"name": "corp__corp_lookup", "arguments": {"q": "zenpie"}}
            }),
        )
        .await,
    )
    .await;
    let text = call_res["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or_default();
    assert!(text.contains("remote-mcp:corp_lookup"), "call={call_res}");
}

/// E2E-FED-002：默认单跳非传递、防自连、防循环（`X-Zenpie-Via` / `508`）与重试风暴熔断（`X-Zenpie-Exhausted`）。
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_fed_002_non_transitive_hop_limit_loop_and_exhausted_guard() {
    let up = Upstream::start().await;
    up.always(
        "POST",
        "/node_c/v1/chat/completions",
        Reply::json(
            200,
            &json!({"id": "c1", "choices": [{"message": {"content": "from-c"}}]}),
        ),
    );
    // 节点 B 的本地模型始终返回 429 模拟凭据耗尽
    up.always(
        "POST",
        "/node_b_exhausted/v1/chat/completions",
        Reply::json(429, &json!({"error": {"message": "rate limited"}})),
    );

    let home_a = tempfile::tempdir().expect("a");
    let home_b = tempfile::tempdir().expect("b");
    let home_c = tempfile::tempdir().expect("c");
    let node_a = start_node(home_a.path(), "local", "a", &["core/router-core"]);
    let node_b = start_node(
        home_b.path(),
        "intranet",
        "b",
        &["core/router-core", "providers/std"],
    );
    let node_c = start_node(
        home_c.path(),
        "external",
        "c",
        &["core/router-core", "providers/std"],
    );

    let admin_a = node_a.admin_client();
    let admin_b = node_b.admin_client();
    let admin_c = node_c.admin_client();
    setup_provider_and_route(
        &admin_b,
        &up.base_url(),
        "node_b_exhausted",
        "b-busy",
        "gpt-busy",
        "sk-b1",
    )
    .await;
    setup_provider_and_route(
        &admin_c,
        &up.base_url(),
        "node_c",
        "c-model",
        "gpt-c",
        "sk-c",
    )
    .await;

    let key_a = add_api_key(&admin_a, "a", vec![]).await;
    let key_b = add_api_key(&admin_b, "b", vec![]).await;
    let key_c = add_api_key(&admin_c, "c", vec![]).await;

    // 1. 禁止节点将自己注册为 Peer（federation_self_peer）
    let self_err = admin_b
        .add_peer(&peer_req(
            "self-loop",
            "Self",
            NetworkZone::Local,
            None,
            node_b.inference_url(),
            key_b.clone(),
        ))
        .await
        .expect_err("self peer must fail");
    assert!(
        self_err.to_string().contains("federation_self_peer")
            || self_err.to_string().contains("自身"),
        "err={self_err}"
    );

    // 串联 A -> B -> C
    admin_b
        .add_peer(&peer_req(
            "peer-c",
            "Node C",
            NetworkZone::External,
            Some("c"),
            node_c.inference_url(),
            key_c.clone(),
        ))
        .await
        .expect("b->c");
    admin_a
        .add_peer(&peer_req(
            "peer-b",
            "Node B",
            NetworkZone::Intranet,
            Some("b"),
            node_b.inference_url(),
            key_b.clone(),
        ))
        .await
        .expect("a->b");

    // 2. 非传递性：A 的 /v1/models 里只能看到 peer-b/b-busy，绝不包含 peer-c 或 c-model
    let models_a = get_json(&format!("{}/v1/models", node_a.inference_url()), &key_a).await;
    let ids_a: Vec<&str> = models_a["data"]
        .as_array()
        .expect("data")
        .iter()
        .filter_map(|m| m["id"].as_str())
        .collect();
    assert!(ids_a.contains(&"peer-b/b-busy"), "ids={ids_a:?}");
    assert!(
        !ids_a
            .iter()
            .any(|id| id.contains("c-model") || id.contains("peer-c")),
        "must not leak 2-hop models: {ids_a:?}"
    );

    // 3. 单跳硬门禁：发给 B 且 X-Zenpie-Hops-Remaining: 0 请求 peer-c/c-model 返回 508 federation_hop_limit
    let hop_resp = post_json(
        &format!("{}/v1/chat/completions", node_b.inference_url()),
        &key_b,
        &[(federation_headers::HOPS_REMAINING, "0")],
        &json!({
            "model": "peer-c/c-model",
            "messages": [{"role": "user", "content": "hop2"}]
        }),
    )
    .await;
    assert_eq!(hop_resp.status(), 508);
    let hop_body = resp_json(hop_resp).await;
    assert_eq!(hop_body["error"]["code"], "federation_hop_limit");

    // 4. 伪造环路头 X-Zenpie-Via 包含节点 B 的 instance_id 时返回 508 federation_loop_detected
    let status_b = admin_b.status().await.expect("status b");
    let loop_resp = post_json(
        &format!("{}/v1/chat/completions", node_b.inference_url()),
        &key_b,
        &[(federation_headers::VIA, status_b.instance_id.as_str())],
        &json!({
            "model": "b-busy",
            "messages": [{"role": "user", "content": "loop"}]
        }),
    )
    .await;
    assert_eq!(loop_resp.status(), 508);
    let loop_body = resp_json(loop_resp).await;
    assert_eq!(loop_body["error"]["code"], "federation_loop_detected");

    // 5. 节点 B 上游 Key 全部耗尽（429）时返回 X-Zenpie-Exhausted: true，避免 A 发起重试风暴
    let exhausted_resp = post_json(
        &format!("{}/v1/chat/completions", node_a.inference_url()),
        &key_a,
        &[],
        &json!({
            "model": "peer-b/b-busy",
            "messages": [{"role": "user", "content": "exhaust"}]
        }),
    )
    .await;
    assert_eq!(exhausted_resp.status(), 429);
    assert_eq!(
        exhausted_resp
            .headers()
            .get(federation_headers::EXHAUSTED)
            .and_then(|v| v.to_str().ok()),
        Some("true")
    );
}

/// E2E-FED-003：网络切换离线 0ms 快速失败、安全域防外泄（默认禁止内网静默回退到外网）与显式放行回退。
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_fed_003_network_switch_and_zone_anti_exfiltration() {
    let up = Upstream::start().await;
    up.always(
        "POST",
        "/corp/v1/chat/completions",
        Reply::json(
            200,
            &json!({"id": "corp1", "choices": [{"message": {"content": "from-corp"}}]}),
        ),
    );
    up.always(
        "POST",
        "/cloud/v1/chat/completions",
        Reply::json(
            200,
            &json!({"id": "cloud1", "choices": [{"message": {"content": "from-cloud"}}]}),
        ),
    );

    let home_local = tempfile::tempdir().expect("local");
    let home_corp = tempfile::tempdir().expect("corp");
    let home_cloud = tempfile::tempdir().expect("cloud");

    let node_local = start_node(home_local.path(), "local", "mac", &["core/router-core"]);
    let node_corp = start_node(
        home_corp.path(),
        "intranet",
        "corp",
        &["core/router-core", "providers/std"],
    );
    let node_cloud = start_node(
        home_cloud.path(),
        "external",
        "hk",
        &["core/router-core", "providers/std"],
    );

    let admin_local = node_local.admin_client();
    let admin_corp = node_corp.admin_client();
    let admin_cloud = node_cloud.admin_client();
    activate(&admin_local, "router-core").await;
    setup_provider_and_route(
        &admin_corp,
        &up.base_url(),
        "corp",
        "corp-code",
        "qwen",
        "sk-corp",
    )
    .await;
    setup_provider_and_route(
        &admin_cloud,
        &up.base_url(),
        "cloud",
        "cloud-code",
        "gpt-hk",
        "sk-cloud",
    )
    .await;

    let key_local = add_api_key(&admin_local, "local", vec![]).await;
    let key_corp = add_api_key(&admin_corp, "corp", vec![]).await;
    let key_cloud = add_api_key(&admin_cloud, "cloud", vec![]).await;

    admin_local
        .add_peer(&peer_req(
            "corp-gpu",
            "公司机房",
            NetworkZone::Intranet,
            Some("corp"),
            node_corp.inference_url(),
            key_corp,
        ))
        .await
        .expect("add corp");
    admin_local
        .add_peer(&peer_req(
            "cloud-hk",
            "香港云",
            NetworkZone::External,
            Some("hk"),
            node_cloud.inference_url(),
            key_cloud,
        ))
        .await
        .expect("add cloud");

    // 默认不开启 allow_cross_zone_fallback：corp-gpu（intranet）在前，cloud-hk（external）在后
    admin_local
        .put_settings(
            "router-core",
            "default",
            &json!({"routes": [{
                "name": "code-model",
                "candidates": [
                    {"plugin": "peer", "provider": "corp-gpu", "model": "corp-code"},
                    {"plugin": "peer", "provider": "cloud-hk", "model": "cloud-code"}
                ]
            }]}),
        )
        .await
        .expect("route");

    // 模拟下班断内网：停掉 corp-gpu 并触发一次探活使其标记为 Unreachable
    drop(node_corp);
    let probed = admin_local.probe_peer("corp-gpu").await.expect("probe");
    assert_eq!(probed.health, PeerHealth::Unreachable);

    // 1. 请求 code-model：必须快速失败 503 peer_unreachable，绝不静默外泄到 cloud-hk
    let t0 = Instant::now();
    let denied = post_json(
        &format!("{}/v1/chat/completions", node_local.inference_url()),
        &key_local,
        &[],
        &json!({
            "model": "code-model",
            "messages": [{"role": "user", "content": "confidential corp code"}]
        }),
    )
    .await;
    let elapsed = t0.elapsed();
    assert_eq!(denied.status(), 503);
    assert!(
        elapsed < Duration::from_secs(2),
        "unreachable peer should fast-fail, took {elapsed:?}"
    );
    let body = resp_json(denied).await;
    assert_eq!(body["error"]["code"], "peer_unreachable");
    assert!(
        up.hits("/cloud/").is_empty(),
        "private corp request must NEVER leak to external cloud-hk"
    );

    // 2. 显式开启 allow_cross_zone_fallback = true 后允许回退到 cloud-hk
    admin_local
        .put_settings(
            "router-core",
            "default",
            &json!({"routes": [{
                "name": "code-model",
                "candidates": [
                    {"plugin": "peer", "provider": "corp-gpu", "model": "corp-code"},
                    {"plugin": "peer", "provider": "cloud-hk", "model": "cloud-code", "pool": "allow_cross_zone_fallback"}
                ]
            }]}),
        )
        .await
        .expect("route allow fallback");
    let ok = post_json(
        &format!("{}/v1/chat/completions", node_local.inference_url()),
        &key_local,
        &[],
        &json!({
            "model": "code-model",
            "messages": [{"role": "user", "content": "non-sensitive"}]
        }),
    )
    .await;
    assert_eq!(ok.status(), 200);
    let ok_text = ok.text().await.expect("text");
    assert!(ok_text.contains("from-cloud"), "body={ok_text}");
}

/// E2E-FED-004：双凭据彻底隔离（Peer 推理 Key 访问管理面 401）与 API Key `allowed_zones` 权限收窄。
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_fed_004_dual_credential_isolation_and_scope_narrowing() {
    let up = Upstream::start().await;
    up.always(
        "POST",
        "/ext/v1/chat/completions",
        Reply::json(
            200,
            &json!({"id": "e1", "choices": [{"message": {"content": "ext"}}]}),
        ),
    );

    let home_a = tempfile::tempdir().expect("a");
    let home_ext = tempfile::tempdir().expect("ext");
    let node_a = start_node(home_a.path(), "local", "mac", &["core/router-core"]);
    let node_ext = start_node(
        home_ext.path(),
        "external",
        "cloud",
        &["core/router-core", "providers/std"],
    );

    let admin_a = node_a.admin_client();
    let admin_ext = node_ext.admin_client();
    setup_provider_and_route(
        &admin_ext,
        &up.base_url(),
        "ext",
        "ext-llm",
        "gpt-ext",
        "sk-ext",
    )
    .await;

    let ext_inference_key = add_api_key(&admin_ext, "peer-only", vec![]).await;

    // 1. 推理 Key 访问对端管理面 /api/v1/status 和 /api/v1/keypools 必须返回 401
    for path in ["/api/v1/status", "/api/v1/keypools"] {
        let resp = http_client()
            .get(format!("http://{}{path}", node_ext.admin))
            .header("authorization", format!("Bearer {ext_inference_key}"))
            .send()
            .await
            .expect("admin probe");
        assert_eq!(
            resp.status(),
            401,
            "inference key must be rejected on {path}"
        );
    }

    admin_a
        .add_peer(&peer_req(
            "cloud-ext",
            "公网节点",
            NetworkZone::External,
            Some("cloud"),
            node_ext.inference_url(),
            ext_inference_key,
        ))
        .await
        .expect("add ext");

    // 2. 仅允许 local + intranet 的受限 API Key：看不到 external 模型，直接点名也返回 403 zone_not_allowed
    let restricted_key = add_api_key(
        &admin_a,
        "intranet-only-agent",
        vec![NetworkZone::Local, NetworkZone::Intranet],
    )
    .await;

    let models = get_json(
        &format!("{}/v1/models", node_a.inference_url()),
        &restricted_key,
    )
    .await;
    assert!(
        !models["data"]
            .as_array()
            .expect("data")
            .iter()
            .any(|m| m["id"] == "cloud-ext/ext-llm"),
        "restricted key must not see external models: {models}"
    );

    let forbidden = post_json(
        &format!("{}/v1/chat/completions", node_a.inference_url()),
        &restricted_key,
        &[],
        &json!({
            "model": "cloud-ext/ext-llm",
            "messages": [{"role": "user", "content": "forbidden"}]
        }),
    )
    .await;
    assert_eq!(forbidden.status(), 403);
    let body = resp_json(forbidden).await;
    assert_eq!(body["error"]["code"], "zone_not_allowed");
}

/// E2E-FED-005：Layer C 桌面端多节点零黑盒直管、远端 KeyPool 实时编辑、只读节点降级、D5 边界与凭据文件隔离。
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_fed_005_desktop_federation_zero_blackbox_management() {
    let up = Upstream::start().await;
    let home_local = tempfile::tempdir().expect("local");
    let home_remote = tempfile::tempdir().expect("remote");
    let node_local = start_node(home_local.path(), "local", "mac", &["core/router-core"]);
    let node_remote = start_node(
        home_remote.path(),
        "intranet",
        "corp",
        &["core/router-core", "providers/std"],
    );

    let admin_remote = node_remote.admin_client();
    setup_provider_and_route(
        &admin_remote,
        &up.base_url(),
        "remote",
        "corp-qwen",
        "qwen-72b",
        "sk-remote-initial",
    )
    .await;

    let mut ws = FederationWorkspace::new();
    ws.register_local(
        "本机 Mac",
        node_local.inference_url(),
        format!("http://{}", node_local.admin),
        node_local.admin_client(),
    );
    ws.add_managed_node(
        InstanceConfig {
            id: "corp-gpu".into(),
            name: "公司机房 GPU".into(),
            zone: NetworkZone::Intranet,
            env: Some("corp".into()),
            inference_url: node_remote.inference_url(),
            admin_url: Some(format!("http://{}", node_remote.admin)),
            is_local: false,
        },
        node_remote.admin_client(),
    );
    ws.add_inference_only_node(InstanceConfig {
        id: "partner-ro".into(),
        name: "只读伙伴节点".into(),
        zone: NetworkZone::External,
        env: Some("partner".into()),
        inference_url: "https://partner.example.com".into(),
        admin_url: None,
        is_local: false,
    });

    let snaps = ws.refresh_all().await;
    assert_eq!(snaps.len(), 3);
    assert_eq!(ws.online_summary(), (2, 1));

    // 分组严格按 本机 -> 内网 -> 远端
    let groups = ws.grouped_nodes();
    assert_eq!(groups.len(), 3);
    assert_eq!(groups[0].zone, NetworkZone::Local);
    assert_eq!(groups[1].zone, NetworkZone::Intranet);
    assert_eq!(groups[2].zone, NetworkZone::External);

    // 零黑盒直视远端节点 KeyPool 明细
    let remote_pools = ws.aggregated_keypools(Some(NetworkZone::Intranet));
    assert_eq!(remote_pools.len(), 1);
    assert_eq!(remote_pools[0].node_id, "corp-gpu");
    assert_eq!(remote_pools[0].pool.keys.len(), 1);
    assert_eq!(remote_pools[0].access, NodeAccessMode::Managed);

    // 直连远端节点实时编辑策略并新增一把 Key
    ws.edit_node_pool_strategy("corp-gpu", "provider-std", "openai", "round_robin")
        .await
        .expect("edit strategy");
    ws.add_node_pool_key(
        "corp-gpu",
        "provider-std",
        "openai",
        &AddPoolKeyRequest {
            label: "backup-key".into(),
            secret: "sk-remote-second".into(),
            weight: 2,
            priority: 1,
        },
    )
    .await
    .expect("add remote key");

    let updated = ws.aggregated_keypools(Some(NetworkZone::Intranet));
    assert_eq!(updated[0].pool.strategy, "round_robin");
    assert_eq!(updated[0].pool.keys.len(), 2);

    // 仅推理只读节点写操作优雅拒绝
    let ro_err = ws
        .edit_node_pool_strategy("partner-ro", "provider-std", "openai", "failover")
        .await
        .expect_err("readonly must fail");
    assert!(ro_err.to_string().contains("只读"));

    // 切到远端节点作用域：D5 边界禁止本机 Agent 同步 + 顶部提示条 + 高危确认头含真实 instance_id
    assert!(ws.set_scope(InstanceScope::Node("corp-gpu".into())));
    assert!(!ws.agent_sync_allowed_in_scope());
    assert!(ws.active_node_banner().is_some());
    let header = ws.target_node_dialog_header("corp-gpu").expect("header");
    assert!(header.instance_id.as_deref().is_some_and(|s| !s.is_empty()));

    // 桌面端节点清单独立落盘于 desktop-nodes.json，绝不污染 gateway.json
    let store = DesktopNodeStore::in_data_dir(home_local.path().join("data"));
    store
        .save(&[DesktopNodeRecord {
            id: "corp-gpu".into(),
            name: "公司机房 GPU".into(),
            zone: NetworkZone::Intranet,
            env: Some("corp".into()),
            inference_url: node_remote.inference_url(),
            admin_url: Some(format!("http://{}", node_remote.admin)),
            admin_key: Some("desktop-only-admin-key".into()),
        }])
        .expect("save desktop nodes");
    let gw_json =
        std::fs::read_to_string(home_local.path().join("data/gateway.json")).unwrap_or_default();
    assert!(!gw_json.contains("desktop-only-admin-key"));
}
