//! `E2E-FED-006`、`E2E-FED-008` 与联邦单跳 Gemini 流式转发：MCP 三维矩阵、跨节点 `request_id` 追踪与原生协议路径改写。

use std::time::Duration;

use serde_json::{Value, json};
use zenpie_api::{AddPoolKeyRequest, NetworkZone, NewKeyRequest, PeerHealth, federation_headers};
use zenpie_desktop::client::InstanceConfig;
use zenpie_desktop::federation::{FederationWorkspace, trace_row};
use zenpie_e2e::daemon::http_client;
use zenpie_e2e::upstream::{Reply, Upstream};

use crate::{
    activate, add_api_key, get_json, grant_local, mcp_fake, peer_req, post_json, resp_json,
    setup_provider_and_route, start_node, wait_requests,
};

/// E2E-FED-006：联邦 MCP 三维矩阵（docs/architecture/06-multi-instance-federation.md 的「远程 MCP 工具」一节）——对等节点工具按 Agent 分配、动态渐进单跳调用、单节点离线隔离，
/// 且非传递：对端 `/v1/federation/catalog` 只导出自有工具。
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_fed_006_federated_mcp_matrix_dynamic_and_offline_isolation() {
    let up = Upstream::start().await;
    mcp_fake(
        &up,
        "mcp_corp",
        json!([{"name": "jira_lookup", "description": "Corp Jira search", "inputSchema": {"type": "object", "properties": {"q": {"type": "string"}}}}]),
    );
    mcp_fake(
        &up,
        "mcp_cloud",
        json!([{"name": "gh_search", "description": "GitHub code search", "inputSchema": {"type": "object"}}]),
    );
    let home_a = tempfile::tempdir().expect("a");
    let home_corp = tempfile::tempdir().expect("corp");
    let home_cloud = tempfile::tempdir().expect("cloud");
    let node_a = start_node(
        home_a.path(),
        "local",
        "mac",
        &["core/mcp-hub", "observers/usage"],
    );
    let node_corp = start_node(home_corp.path(), "intranet", "corp", &["core/mcp-hub"]);
    let node_cloud = start_node(home_cloud.path(), "external", "hk", &["core/mcp-hub"]);
    let admin_a = node_a.admin_client();
    for (node, prefix) in [(&node_corp, "mcp_corp"), (&node_cloud, "mcp_cloud")] {
        let admin = node.admin_client();
        activate(&admin, "mcp-hub").await;
        grant_local(&admin, "mcp-hub").await;
        admin
            .put_settings(
                "mcp-hub",
                "default",
                &json!({"servers": [{"id": "up", "url": format!("{}/{prefix}", up.base_url())}]}),
            )
            .await
            .expect("peer mcp settings");
    }
    activate(&admin_a, "mcp-hub").await;
    activate(&admin_a, "observer-usage").await;
    let key_claude = add_api_key(&admin_a, "claude", vec![]).await;
    let key_codex = admin_a
        .add_api_key(&NewKeyRequest {
            label: "codex".into(),
            agent: Some("codex".into()),
            ..NewKeyRequest::default()
        })
        .await
        .expect("codex key")
        .secret;
    for (id, zone, env, node) in [
        ("corp-gpu", NetworkZone::Intranet, "corp", &node_corp),
        ("cloud-hk", NetworkZone::External, "hk", &node_cloud),
    ] {
        let key = add_api_key(&node.admin_client(), id, vec![]).await;
        admin_a
            .add_peer(&peer_req(
                id,
                id,
                zone,
                Some(env),
                node.inference_url(),
                key,
            ))
            .await
            .expect("add peer");
    }
    // corp-gpu 只给 claude、静态常驻；cloud-hk 全局、动态渐进
    admin_a
        .put_settings(
            "mcp-hub",
            "default",
            &json!({"assignments": [
                {"id": "peer:corp-gpu", "targets": {"mode": "specific", "agents": ["claude"]}, "load_mode": "static"},
                {"id": "peer:cloud-hk", "targets": {"mode": "global"}, "load_mode": "dynamic"}
            ]}),
        )
        .await
        .expect("assign");

    let rpc = |key: String, body: Value| {
        let url = format!("{}/mcp", node_a.inference_url());
        async move { resp_json(post_json(&url, &key, &[], &body).await).await }
    };
    let names = |v: &Value| -> Vec<String> {
        v["result"]["tools"]
            .as_array()
            .expect("tools")
            .iter()
            .filter_map(|t| t["name"].as_str().map(str::to_string))
            .collect()
    };

    // 1. claude：corp 工具静态直出；cloud 工具动态，只露检索入口
    let list = rpc(
        key_claude.clone(),
        json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}),
    )
    .await;
    let n = names(&list);
    assert!(n.iter().any(|i: &String| i == "up__jira_lookup"), "{n:?}");
    assert!(
        !n.iter().any(|i: &String| i == "up__gh_search"),
        "动态工具不直出：{n:?}"
    );
    assert!(n.iter().any(|i: &String| i == "zenpie_find_tools"));
    // 2. codex 看不到只分配给 claude 的 corp 工具；未授权调用与不存在不可区分
    let list = rpc(
        key_codex.clone(),
        json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}),
    )
    .await;
    assert!(!names(&list).iter().any(|i: &String| i == "up__jira_lookup"));
    let denied = rpc(
        key_codex.clone(),
        json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {"name": "up__jira_lookup", "arguments": {}}}),
    )
    .await;
    assert_eq!(denied["error"]["message"], "未知工具 up__jira_lookup");
    // 3. 动态检索命中后单跳调用 cloud 工具
    let found = rpc(
        key_claude.clone(),
        json!({"jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": {"name": "zenpie_find_tools", "arguments": {"query": "github"}}}),
    )
    .await;
    assert!(found.to_string().contains("up__gh_search"), "{found}");
    let called = rpc(
        key_claude.clone(),
        json!({"jsonrpc": "2.0", "id": 5, "method": "tools/call", "params": {"name": "zenpie_call_tool", "arguments": {"name": "up__gh_search", "arguments": {"q": "zenpie"}}}}),
    )
    .await;
    assert!(
        called.to_string().contains("remote-mcp:gh_search"),
        "{called}"
    );
    // 4. 单节点离线隔离：corp 下线后只隔离它贡献的工具
    drop(node_corp);
    assert_eq!(
        admin_a.probe_peer("corp-gpu").await.expect("probe").health,
        PeerHealth::Unreachable
    );
    let list = rpc(
        key_claude.clone(),
        json!({"jsonrpc": "2.0", "id": 6, "method": "tools/list"}),
    )
    .await;
    let n = names(&list);
    assert!(!n.iter().any(|i: &String| i == "up__jira_lookup"), "{n:?}");
    assert!(
        n.iter().any(|i: &String| i == "zenpie_find_tools"),
        "cloud 动态工具仍可用：{n:?}"
    );
    // 5. 非传递：cloud 的联邦目录只有自有工具，不含它从别处拿到的任何工具
    let cloud_key = add_api_key(&node_cloud.admin_client(), "probe", vec![]).await;
    let cat = get_json(
        &format!("{}/v1/federation/catalog", node_cloud.inference_url()),
        &cloud_key,
    )
    .await;
    let tools: Vec<&str> = cat["mcp_tools"]
        .as_array()
        .expect("mcp_tools")
        .iter()
        .filter_map(|t| t["name"].as_str())
        .collect();
    assert_eq!(tools, ["up__gh_search"]);
    // 6. 工具调用留下追踪记录
    let traces = wait_requests(&admin_a, None, 20, 1).await;
    assert!(
        traces.iter().any(|t| t.kind == "mcp"
            && t.hops
                .iter()
                .any(|h| h.peer_id.as_deref() == Some("cloud-hk") && h.outcome == "ok")),
        "{traces:?}"
    );
}

/// E2E-FED-008：全链路追踪（docs/architecture/06-multi-instance-federation.md 的「转发规则与防环」一节）——入口节点与对端节点共用 X-Zenpie-Request-Id，
/// 桌面端在全部受管节点上按 ID 串起完整调用链并展示每跳延迟。
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_fed_008_request_id_links_cross_node_traces() {
    let up = Upstream::start().await;
    up.always(
        "POST",
        "/remote/v1/chat/completions",
        Reply::json(
            200,
            &json!({"id": "r1", "choices": [{"message": {"content": "from-remote"}}]}),
        ),
    );
    let home_local = tempfile::tempdir().expect("local");
    let home_remote = tempfile::tempdir().expect("remote");
    let node_local = start_node(
        home_local.path(),
        "local",
        "mac",
        &["core/router-core", "observers/usage"],
    );
    let node_remote = start_node(
        home_remote.path(),
        "intranet",
        "corp",
        &["core/router-core", "providers/custom", "observers/usage"],
    );
    let admin_local = node_local.admin_client();
    let admin_remote = node_remote.admin_client();
    activate(&admin_local, "router-core").await;
    activate(&admin_local, "observer-usage").await;
    activate(&admin_remote, "observer-usage").await;
    setup_provider_and_route(
        &admin_remote,
        &up.base_url(),
        "remote",
        "corp-qwen",
        "qwen-72b",
        "sk-r",
    )
    .await;
    let remote_key = add_api_key(&admin_remote, "peer", vec![]).await;
    admin_local
        .add_peer(&peer_req(
            "corp-gpu",
            "公司机房",
            NetworkZone::Intranet,
            Some("corp"),
            node_remote.inference_url(),
            remote_key,
        ))
        .await
        .expect("peer");
    // 逻辑别名：Agent 写死无前缀模型名，由 router-core 绑定到对端
    admin_local
        .put_settings(
            "router-core",
            "default",
            &json!({"routes": [], "aliases": {"qwen": "corp-gpu/corp-qwen"}}),
        )
        .await
        .expect("alias");
    let key = add_api_key(&admin_local, "claude", vec![]).await;
    let resp = post_json(
        &format!("{}/v1/chat/completions", node_local.inference_url()),
        &key,
        &[(federation_headers::REQUEST_ID, "req_e2e_trace")],
        &json!({"model": "qwen", "messages": [{"role": "user", "content": "trace me"}]}),
    )
    .await;
    assert_eq!(resp.status(), 200);
    assert_eq!(
        resp.headers()
            .get(federation_headers::REQUEST_ID)
            .and_then(|v| v.to_str().ok()),
        Some("req_e2e_trace")
    );
    assert!(resp.text().await.expect("text").contains("from-remote"));
    let models = get_json(&format!("{}/v1/models", node_local.inference_url()), &key).await;
    assert!(
        models.to_string().contains("\"qwen\""),
        "别名出现在模型列表：{models}"
    );

    // 两端同一 request_id 各有一条记录；对端 via 含入口 instance_id
    let local_traces = wait_requests(&admin_local, Some("req_e2e_trace"), 5, 1).await;
    let remote_traces = wait_requests(&admin_remote, Some("req_e2e_trace"), 5, 1).await;
    assert_eq!(local_traces.len(), 1);
    assert_eq!(remote_traces.len(), 1);
    let local_iid = admin_local.status().await.expect("status").instance_id;
    assert!(local_traces[0].via.is_empty());
    assert_eq!(remote_traces[0].via, vec![local_iid]);
    assert_eq!(local_traces[0].hops[0].peer_id.as_deref(), Some("corp-gpu"));
    assert_eq!(remote_traces[0].hops[0].provider.as_deref(), Some("openai"));

    // 桌面端联邦视图：在全部受管节点上按 ID 关联，拼出带每跳延迟的完整调用链
    let mut ws = FederationWorkspace::new();
    ws.register_local(
        "本机",
        node_local.inference_url(),
        format!("http://{}", node_local.admin),
        admin_local.clone(),
    );
    ws.add_managed_node(
        InstanceConfig {
            id: "corp-gpu".into(),
            name: "公司机房".into(),
            zone: NetworkZone::Intranet,
            env: Some("corp".into()),
            inference_url: node_remote.inference_url(),
            admin_url: Some(format!("http://{}", node_remote.admin)),
            is_local: false,
        },
        admin_remote.clone(),
    );
    let linked = ws.trace_request("req_e2e_trace").await;
    assert_eq!(linked.len(), 2);
    assert!(linked[0].trace.via.is_empty(), "入口节点排在前面");
    let row = trace_row(&local_traces[0], &linked);
    assert!(row.linked);
    assert!(
        row.chain.contains("corp-gpu/corp-qwen 200·")
            && row
                .chain
                .contains("⟶ [公司机房] provider-custom/openai:qwen-72b 200·"),
        "chain={}",
        row.chain
    );
}

/// 联邦单跳 Gemini 原生协议流式转发 + 路径模型改写（不污染 JSON 正文）+ 原生 `User-Agent` 跨节点透传。
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_fed_gemini_single_hop_streaming_and_user_agent() {
    let up = Upstream::start().await;
    up.always(
        "POST",
        "/node_b/v1beta/models/gemini-2.5-pro:streamGenerateContent",
        Reply::sse(
            &[r#"{"candidates":[{"content":{"parts":[{"text":"from-peer-gemini"}]}}]}"#],
            Duration::ZERO,
        ),
    );

    let home_a = tempfile::tempdir().expect("home_a");
    let home_b = tempfile::tempdir().expect("home_b");
    let node_a = start_node(home_a.path(), "local", "mac", &["core/router-core"]);
    let node_b = start_node(
        home_b.path(),
        "intranet",
        "corp",
        &["core/router-core", "providers/custom"],
    );

    let admin_a = node_a.admin_client();
    let admin_b = node_b.admin_client();
    activate(&admin_a, "router-core").await;
    activate(&admin_b, "router-core").await;
    activate(&admin_b, "provider-custom").await;
    grant_local(&admin_b, "provider-custom").await;
    admin_b
        .put_settings(
            "provider-custom",
            "default",
            &json!({"instances": {
                "gemini": {"kind": "gemini", "base_url": format!("{}/node_b", up.base_url())}
            }}),
        )
        .await
        .expect("provider settings");
    admin_b
        .put_settings(
            "router-core",
            "default",
            &json!({"routes": [{
                "name": "gemini-b",
                "candidates": [{
                    "plugin": "provider-custom",
                    "provider": "gemini",
                    "model": "gemini-2.5-pro",
                    "protocol": "gemini"
                }]
            }]}),
        )
        .await
        .expect("router settings");
    admin_b
        .add_pool_key(
            "provider-custom",
            "gemini",
            &AddPoolKeyRequest {
                label: "g-key".into(),
                secret: "AIza-peer-b".into(),
                weight: 1,
                priority: 0,
            },
        )
        .await
        .expect("pool key");

    let key_a = add_api_key(&admin_a, "peer-a", vec![]).await;
    let key_b = add_api_key(&admin_b, "peer-b", vec![]).await;
    let peer = admin_a
        .add_peer(&peer_req(
            "corp-gpu",
            "公司机房",
            NetworkZone::Intranet,
            Some("corp"),
            node_b.inference_url(),
            key_b,
        ))
        .await
        .expect("add peer");
    assert_eq!(peer.health, PeerHealth::Online);

    // 节点 A 的 /v1beta/models 自动聚合对端的 Gemini 模型
    let models_a = http_client()
        .get(format!("{}/v1beta/models", node_a.inference_url()))
        .header("x-goog-api-key", &key_a)
        .send()
        .await
        .expect("gm models");
    let models_json = resp_json(models_a).await;
    assert!(
        models_json["models"]
            .as_array()
            .expect("models")
            .iter()
            .any(|m| m["name"] == "models/corp-gpu/gemini-b"),
        "{models_json}"
    );

    // 通过节点 A 流式调用 corp-gpu/gemini-b，验证路径改写与 User-Agent 跨跳保留
    let resp = http_client()
        .post(format!(
            "{}/v1beta/models/corp-gpu/gemini-b:streamGenerateContent?alt=sse",
            node_a.inference_url()
        ))
        .header("x-goog-api-key", &key_a)
        .header("user-agent", "gemini-federated-agent/1.0")
        .header("content-type", "application/json")
        .body(r#"{"contents":[{"role":"user","parts":[{"text":"hi"}]}]}"#)
        .send()
        .await
        .expect("fed gemini");
    assert_eq!(resp.status(), 200);
    let text = resp.text().await.expect("text");
    assert!(text.contains("from-peer-gemini"), "{text}");

    let hits = up.hits("/node_b/v1beta/models/gemini-2.5-pro:streamGenerateContent");
    assert_eq!(hits.len(), 1);
    assert_eq!(
        hits[0].path,
        "/node_b/v1beta/models/gemini-2.5-pro:streamGenerateContent?alt=sse"
    );
    assert_eq!(
        hits[0].header("user-agent").as_deref(),
        Some("gemini-federated-agent/1.0"),
        "跨对等节点转发后仍须保留原生 Agent User-Agent"
    );
    assert!(
        hits[0].json().get("model").is_none(),
        "联邦转发 Gemini 请求时也不得向 JSON 正文注入 model 字段"
    );
}
