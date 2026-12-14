//! Layer B/C（`daemon` + `desktop`）：多实例对等联邦全链路端到端验收（用例 `E2E-GATEWAY-006` / `E2E-FED-001`..`008`，测试规则见 docs/architecture/05-e2e-testing.md 的「写测试的规则」一节）。
//!
//! 全部拉起真实 `zenpie serve` 多节点进程 + 随机 `127.0.0.1:0` 双端口 + 本地 `axum` Fake 上游：零外网、零共享全局状态。

#![forbid(unsafe_code)]

mod daemon_federation {
    mod mcp_tracing;
    mod security_desktop;
}

use std::time::{Duration, Instant};

use serde_json::{Value, json};
use zenpie_api::{
    AddPeerRequest, AddPoolKeyRequest, NetworkZone, NewKeyRequest, PeerHealth, federation_headers,
};
use zenpie_desktop::client::AdminClient;
use zenpie_e2e::daemon::{Daemon, DaemonOptions, http_client};
use zenpie_e2e::official::install_official;
use zenpie_e2e::upstream::{Reply, Upstream};

pub(crate) async fn post_json(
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

pub(crate) async fn get_json(url: &str, key: &str) -> Value {
    let resp = http_client()
        .get(url)
        .header("authorization", format!("Bearer {key}"))
        .send()
        .await
        .expect("get");
    resp_json(resp).await
}

pub(crate) async fn resp_json(resp: reqwest::Response) -> Value {
    let bytes = resp.bytes().await.expect("bytes");
    serde_json::from_slice(&bytes).expect("json")
}

pub(crate) fn peer_req(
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

pub(crate) async fn activate(admin: &AdminClient, id: &str) {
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

pub(crate) async fn grant_local(admin: &AdminClient, id: &str) {
    let _: Value = admin
        .put(
            &format!("/api/v1/plugins/{id}/granted-hosts"),
            &json!({"hosts": ["127.0.0.1"]}),
        )
        .await
        .expect("grant");
}

pub(crate) async fn setup_provider_and_route(
    admin: &AdminClient,
    up_base: &str,
    prefix: &str,
    route_name: &str,
    upstream_model: &str,
    secret: &str,
) {
    activate(admin, "router-core").await;
    activate(admin, "provider-custom").await;
    grant_local(admin, "provider-custom").await;
    admin
        .put_settings(
            "provider-custom",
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
                    "plugin": "provider-custom",
                    "provider": "openai",
                    "model": upstream_model
                }]
            }]}),
        )
        .await
        .expect("router settings");
    admin
        .add_pool_key(
            "provider-custom",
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

pub(crate) fn mcp_fake(up: &Upstream, prefix: &str, tools: Value) {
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

pub(crate) async fn wait_requests(
    admin: &AdminClient,
    req_id: Option<&str>,
    limit: usize,
    min_len: usize,
) -> Vec<zenpie_api::RequestTrace> {
    let mut last = Vec::new();
    for _ in 0..80 {
        last = admin.requests(req_id, limit).await.expect("requests");
        if last.len() >= min_len {
            return last;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    last
}

pub(crate) fn start_node(
    home: &std::path::Path,
    zone: &str,
    env: &str,
    plugins: &[&str],
) -> Daemon {
    for p in plugins {
        install_official(home, p);
    }
    let mut opts = DaemonOptions::default();
    opts.extra_args
        .extend(["--zone".into(), zone.into(), "--env".into(), env.into()]);
    Daemon::start(home, &opts)
}

pub(crate) async fn add_api_key(
    admin: &AdminClient,
    label: &str,
    allowed_zones: Vec<NetworkZone>,
) -> String {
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
        &["core/router-core", "providers/custom", "core/mcp-hub"],
    );
    let node_b = start_node(
        home_b.path(),
        "intranet",
        "corp",
        &["core/router-core", "providers/custom", "core/mcp-hub"],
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

    // 4. 对等节点工具归 A 的 mcp-hub 三维矩阵管理（docs/architecture/06-multi-instance-federation.md 的「远程 MCP 工具」一节）：未分配前默认不可见
    activate(&admin_a, "mcp-hub").await;
    let list_a = || async {
        resp_json(
            post_json(
                &format!("{}/mcp", node_a.inference_url()),
                &key_a,
                &[],
                &json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {}}),
            )
            .await,
        )
        .await
    };
    let hidden = list_a().await;
    assert!(
        !hidden.to_string().contains("corp__corp_lookup"),
        "未分配的对等节点工具不得出现：{hidden}"
    );
    admin_a
        .put_settings(
            "mcp-hub",
            "default",
            &json!({"assignments": [
                {"id": "peer:corp-gpu", "targets": {"mode": "specific", "agents": ["claude"]}, "load_mode": "static"}
            ]}),
        )
        .await
        .expect("assign peer tools");

    // 5. A 通过 /mcp 透明汇聚并调用节点 B 的 MCP 工具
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
        &["core/router-core", "providers/custom"],
    );
    let node_c = start_node(
        home_c.path(),
        "external",
        "c",
        &["core/router-core", "providers/custom"],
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

    let node_local = start_node(
        home_local.path(),
        "local",
        "mac",
        &["core/router-core", "observers/usage"],
    );
    let node_corp = start_node(
        home_corp.path(),
        "intranet",
        "corp",
        &["core/router-core", "providers/custom"],
    );
    let node_cloud = start_node(
        home_cloud.path(),
        "external",
        "hk",
        &["core/router-core", "providers/custom"],
    );

    let admin_local = node_local.admin_client();
    let admin_corp = node_corp.admin_client();
    let admin_cloud = node_cloud.admin_client();
    activate(&admin_local, "router-core").await;
    activate(&admin_local, "observer-usage").await;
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
    // 排除 node_cloud 在添加 KeyPool 后自身触发的后台模型目录发现（GET /cloud/v1/models），
    // 确保绝没有任何推理请求外泄到 cloud-hk。
    let leaked: Vec<_> = up
        .hits("/cloud/")
        .into_iter()
        .filter(|s| !(s.method == "GET" && s.path == "/cloud/v1/models"))
        .collect();
    assert!(
        leaked.is_empty(),
        "private corp request must NEVER leak to external cloud-hk: {leaked:?}"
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
                    {"target": "peer", "peer_id": "cloud-hk", "model": "cloud-code", "allow_cross_zone_fallback": true}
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
    let ok_rid = ok
        .headers()
        .get(federation_headers::REQUEST_ID)
        .and_then(|v| v.to_str().ok())
        .expect("request id")
        .to_string();
    let ok_text = ok.text().await.expect("text");
    assert!(ok_text.contains("from-cloud"), "body={ok_text}");

    // 3. 显式放行的跨安全域回退在追踪记录里明确标注（docs/architecture/06-multi-instance-federation.md 的「网络范围」一节），被拦截的那次也留下 blocked 跳
    let traces = wait_requests(&admin_local, Some(&ok_rid), 5, 1).await;
    assert_eq!(traces.len(), 1);
    assert!(traces[0].cross_zone_fallback);
    let outcomes: Vec<&str> = traces[0].hops.iter().map(|h| h.outcome.as_str()).collect();
    assert_eq!(outcomes, ["skipped", "ok"], "hops={:?}", traces[0].hops);
    let all = wait_requests(&admin_local, None, 10, 2).await;
    assert!(
        all.iter()
            .any(|t| t.hops.iter().any(|h| h.outcome == "blocked")),
        "默认拦截的那次请求应记录 blocked 跳：{all:?}"
    );
}
