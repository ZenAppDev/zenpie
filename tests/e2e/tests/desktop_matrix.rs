//! Layer C（`zenpie-desktop`，无头）：`daemonctl` 托管真实 `zenpie` 网关，能力中心三维矩阵勾选后
//! 网关与内嵌 `zenpie-agent` 同步反映最新可见集（06-e2e-testing.md §2.4 `E2E-DESKTOP-002`）。
//!
//! 外部服务一律是本地 Fake 上游；`$HOME` 为沙箱目录。

#![forbid(unsafe_code)]

use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};
use zenpie_agent::{LocalHost, LocalState};
use zenpie_api::{AddMcpServerRequest, McpAuthHeaderInput, NewKeyRequest, UpdateMcpServerRequest};
use zenpie_decl::{LoadMode, Targets};
use zenpie_desktop::client::AdminClient;
use zenpie_desktop::daemonctl::{ADMIN_KEY_FILE, DaemonCtl, DaemonOptions};
use zenpie_desktop::matrix::{Capability, Matrix};
use zenpie_e2e::daemon::{TEST_MASTER_KEY, http_client, zenpie_bin};
use zenpie_e2e::official::install_official;
use zenpie_e2e::upstream::{Reply, Upstream};
use zenpie_host::wasm::FsLocalProbe;

fn options(home: &std::path::Path) -> DaemonOptions {
    let mut o = DaemonOptions::new(zenpie_bin());
    o.home = Some(home.to_path_buf());
    o.inference_addr = "127.0.0.1:0".into();
    o.admin_addr = "127.0.0.1:0".into();
    o.extra_args = vec!["--dev-allow-private-network".into()];
    o.env = vec![
        ("ZENPIE_MASTER_KEY".into(), TEST_MASTER_KEY.into()),
        ("ZENPIE_NO_UPDATE".into(), "1".into()),
        ("ZENPIE_LOG".into(), "warn".into()),
        ("NO_PROXY".into(), "localhost,127.0.0.1".into()),
        ("no_proxy".into(), "localhost,127.0.0.1".into()),
    ];
    o.kill_on_drop = true;
    o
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

async fn api_key(admin: &AdminClient, agent: &str) -> String {
    admin
        .add_api_key(&NewKeyRequest {
            label: agent.into(),
            agent: Some(agent.into()),
            ..NewKeyRequest::default()
        })
        .await
        .expect("api key")
        .secret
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
            _ => return None,
        };
        Some(Reply::json(
            200,
            &json!({"jsonrpc": "2.0", "id": id, "result": result}),
        ))
    });
}

async fn tools(inf: &str, key: &str) -> Vec<String> {
    let resp = http_client()
        .post(format!("{inf}/mcp"))
        .header("authorization", format!("Bearer {key}"))
        .header("content-type", "application/json")
        .body(r#"{"jsonrpc":"2.0","id":1,"method":"tools/list","params":{}}"#)
        .send()
        .await
        .expect("send");
    let v: Value = serde_json::from_slice(&resp.bytes().await.expect("bytes")).expect("json");
    v["result"]["tools"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|t| t["name"].as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

async fn skill_ids(host: &LocalHost, agent: &str) -> Vec<(String, bool)> {
    let idx = host
        .call_skills("list-index", json!({"scope": {"agent": agent}}))
        .await
        .expect("list-index");
    idx["skills"]
        .as_array()
        .expect("skills")
        .iter()
        .map(|s| {
            (
                s["id"].as_str().unwrap_or_default().to_string(),
                s.get("files").is_some(),
            )
        })
        .collect()
}

/// E2E-DESKTOP-002：daemonctl 拉起 / 接管 / 排空网关；矩阵勾选 MCP（含内置 `web_search` / `fetch`）/ Skills 的「加载什么 × 给谁 × 静动态」
/// 后，`zenpie` 网关广播 `plugin.settings_changed` 且 `/mcp` 按 Agent 立即反映，内嵌 `zenpie-agent` 的 Skills 索引同步更新。
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_desktop_002_capability_matrix_syncs_both_hosts() {
    let up = Upstream::start().await;
    mcp_fake(
        &up,
        "docs",
        json!([{"name": "search", "description": "Search docs", "inputSchema": {"type": "object"}}]),
    );
    mcp_fake(
        &up,
        "lab",
        json!([{"name": "run", "description": "Run lab experiment", "inputSchema": {"type": "object"}}]),
    );
    let root = tempfile::tempdir().expect("root");
    let sandbox_home = tempfile::tempdir().expect("home");
    let home = root.path();
    for rel in ["core/mcp-hub", "tools/web-search", "core/skills-hub"] {
        install_official(home, rel);
    }

    // ---- daemonctl：未运行时拉起，经 IPC 签发并保存桌面端管理 Key
    let ctl = DaemonCtl::start(&options(home)).await.expect("start");
    assert!(!ctl.attached());
    assert!(home.join("data").join(ADMIN_KEY_FILE).is_file());
    let admin = ctl.admin().clone();
    activate(&admin, "mcp-hub").await;
    activate(&admin, "tools-web-search").await;
    let _: Value = admin
        .put(
            "/api/v1/plugins/mcp-hub/granted-hosts",
            &json!({"hosts": ["127.0.0.1"]}),
        )
        .await
        .expect("grant");
    let _: Value = admin
        .put(
            "/api/v1/plugins/tools-web-search/granted-hosts",
            &json!({"hosts": ["127.0.0.1"]}),
        )
        .await
        .expect("grant tools-web-search");
    let base = up.base_url();
    admin
        .put_settings(
            "mcp-hub",
            "default",
            &json!({
                "servers": [
                    {"id": "docs", "url": format!("{base}/docs")},
                    {"id": "lab", "label": "Lab", "url": format!("{base}/lab")}
                ]
            }),
        )
        .await
        .expect("mcp settings");
    admin
        .put_settings(
            "tools-web-search",
            "default",
            &json!({
                "sources": [
                    {"id": "searx", "kind": "searxng", "base_url": format!("{base}/sx")},
                    {"id": "tavily", "kind": "tavily", "base_url": format!("{base}/tv")}
                ]
            }),
        )
        .await
        .expect("tools-web-search settings");

    // ---- 内嵌 zenpie-agent：与网关共用插件目录，各管各的槽位
    let agent = Arc::new(
        LocalHost::open(
            home.join("data"),
            FsLocalProbe::new(sandbox_home.path()).with_path_env(None),
        )
        .expect("open agent host"),
    );
    agent.refresh().await.expect("refresh");
    agent.set_enabled("skills-hub", true).await.expect("enable");
    let sha = agent
        .plugins()
        .into_iter()
        .find(|p| p.id == "skills-hub")
        .and_then(|p| p.sha256)
        .expect("sha");
    agent.confirm("skills-hub", &sha).await.expect("confirm");
    assert_eq!(
        agent
            .plugins()
            .into_iter()
            .find(|p| p.id == "skills-hub")
            .map(|p| p.state),
        Some(LocalState::Active)
    );
    agent
        .set_settings(
            "skills-hub",
            "default",
            json!({"skills": [
                {"id": "pdf", "name": "PDF", "files": {"SKILL.md": "# pdf\n"}},
                {"id": "web", "name": "Web", "files": {"SKILL.md": "# web\n"}}
            ]}),
        )
        .expect("skills settings");

    let matrix = Matrix::new(admin.clone(), Some(Arc::clone(&agent)));
    let rows = matrix.rows().await.expect("rows");
    let ids: Vec<(Capability, String)> = rows
        .iter()
        .map(|r| (r.capability, r.assignment.id.clone()))
        .collect();
    assert_eq!(
        ids,
        [
            (Capability::Mcp, "docs".to_string()),
            (Capability::Mcp, "lab".to_string()),
            (
                Capability::Mcp,
                "tool:tools-web-search::web_search".to_string()
            ),
            (Capability::Mcp, "tool:tools-web-search::fetch".to_string()),
            (Capability::Skills, "pdf".to_string()),
            (Capability::Skills, "web".to_string()),
        ]
    );
    for r in &rows {
        let reflected = r.assignment.id.starts_with("tool:");
        assert_eq!(
            r.assignment.enabled, !reflected,
            "未配置时上游服务与 Skills 为「全局默认、静态常驻」，反射工具默认不可见：{r:?}"
        );
        assert_eq!(r.assignment.targets, Targets::Global);
    }

    let claude = api_key(&admin, "claude").await;
    let codex = api_key(&admin, "codex").await;
    let inf = ctl.inference_url().to_string();
    let before = tools(&inf, &codex).await;
    assert!(
        before.iter().any(|i: &String| i == "lab__run"),
        "{before:?}"
    );
    assert!(
        !before.iter().any(|i: &String| i == "web_search")
            && !before.iter().any(|i: &String| i == "fetch"),
        "搜索工具未分配前谁也看不到：{before:?}"
    );

    // ---- MCP：lab 只给 claude、动态渐进
    let mut events = admin.events().await.expect("events");
    let mut lab = rows[1].assignment.clone();
    lab.targets = Targets::Specific {
        agents: vec!["claude".into()],
    };
    lab.load_mode = LoadMode::Dynamic;
    matrix.set(Capability::Mcp, lab).await.expect("set lab");
    let changed = tokio::time::timeout(Duration::from_secs(10), async {
        while let Some(Ok(e)) = events.next().await {
            if e.event == "plugin.settings_changed" && e.data["id"] == "mcp-hub" {
                return true;
            }
        }
        false
    })
    .await;
    assert_eq!(changed, Ok(true), "网关广播 plugin.settings_changed");
    let claude_tools = tools(&inf, &claude).await;
    assert!(claude_tools.iter().any(|i: &String| i == "docs__search"));
    assert!(
        claude_tools
            .iter()
            .any(|i: &String| i == "zenpie_find_tools"),
        "{claude_tools:?}"
    );
    assert!(
        !claude_tools.iter().any(|i: &String| i == "lab__run"),
        "动态条目不直出 Schema"
    );
    let codex_tools = tools(&inf, &codex).await;
    assert!(
        !codex_tools.iter().any(|i: &String| i == "lab__run"),
        "{codex_tools:?}"
    );
    assert!(
        !codex_tools
            .iter()
            .any(|i: &String| i == "zenpie_find_tools"),
        "{codex_tools:?}"
    );

    // ---- MCP：关掉 docs（加载什么）
    let mut docs = rows[0].assignment.clone();
    docs.enabled = false;
    matrix.set(Capability::Mcp, docs).await.expect("set docs");
    assert!(
        !tools(&inf, &codex)
            .await
            .iter()
            .any(|i: &String| i == "docs__search")
    );

    // ---- MCP 内置搜索工具：web_search 只给 codex，fetch 只给 claude（各自独立授权）
    let mut ws = rows[2].assignment.clone();
    ws.enabled = true;
    ws.targets = Targets::Specific {
        agents: vec!["codex".into()],
    };
    matrix
        .set(Capability::Mcp, ws)
        .await
        .expect("set web_search");
    let mut fetch = rows[3].assignment.clone();
    fetch.enabled = true;
    fetch.targets = Targets::Specific {
        agents: vec!["claude".into()],
    };
    matrix.set(Capability::Mcp, fetch).await.expect("set fetch");
    let codex_tools = tools(&inf, &codex).await;
    assert!(
        codex_tools.iter().any(|i: &String| i == "web_search"),
        "{codex_tools:?}"
    );
    assert!(
        !codex_tools.iter().any(|i: &String| i == "fetch"),
        "{codex_tools:?}"
    );
    let claude_tools = tools(&inf, &claude).await;
    assert!(
        !claude_tools.iter().any(|i: &String| i == "web_search"),
        "{claude_tools:?}"
    );
    assert!(
        claude_tools.iter().any(|i: &String| i == "fetch"),
        "{claude_tools:?}"
    );

    // ---- Skills（本机）：pdf 只给 codex 静态；web 动态给全部
    let mut pdf = rows[4].assignment.clone();
    pdf.targets = Targets::Specific {
        agents: vec!["codex".into()],
    };
    matrix.set(Capability::Skills, pdf).await.expect("set pdf");
    let mut web = rows[5].assignment.clone();
    web.load_mode = LoadMode::Dynamic;
    matrix.set(Capability::Skills, web).await.expect("set web");
    assert_eq!(
        skill_ids(&agent, "codex").await,
        [("pdf".to_string(), true), ("web".to_string(), false)],
        "静态带文件，动态只给索引"
    );
    assert_eq!(
        skill_ids(&agent, "claude").await,
        [("web".to_string(), false)]
    );
    assert!(
        matrix
            .set(
                Capability::Skills,
                zenpie_decl::Assignment {
                    id: "nope".into(),
                    label: String::new(),
                    enabled: true,
                    targets: Targets::Global,
                    load_mode: LoadMode::Static,
                }
            )
            .await
            .is_err(),
        "未知条目被拒"
    );

    // 本机设置持久化：重开宿主后仍生效
    drop(matrix);
    drop(agent);
    let reopened = LocalHost::open(
        home.join("data"),
        FsLocalProbe::new(sandbox_home.path()).with_path_env(None),
    )
    .expect("reopen");
    reopened.refresh().await.expect("refresh");
    assert_eq!(
        skill_ids(&reopened, "claude").await,
        [("web".to_string(), false)]
    );

    // ---- daemonctl：再次启动只接管、复用管理 Key；排空退出
    let key_before = std::fs::read(home.join("data").join(ADMIN_KEY_FILE)).expect("key");
    let second = DaemonCtl::start(&options(home)).await.expect("attach");
    assert!(second.attached());
    assert_eq!(
        std::fs::read(home.join("data").join(ADMIN_KEY_FILE)).expect("key"),
        key_before,
        "有效的管理 Key 被复用"
    );
    drop(second);
    ctl.stop().await.expect("stop");
    assert!(!DaemonCtl::probe(Some(home)).await, "排空后网关已退出");
}

async fn find_tools(inf: &str, key: &str, query: &str) -> Vec<String> {
    let body = json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "tools/call",
        "params": {
            "name": "zenpie_find_tools",
            "arguments": {"query": query}
        }
    });
    let resp = http_client()
        .post(format!("{inf}/mcp"))
        .header("authorization", format!("Bearer {key}"))
        .header("content-type", "application/json")
        .body(body.to_string())
        .send()
        .await
        .expect("send find_tools");
    let v: Value = serde_json::from_slice(&resp.bytes().await.expect("bytes")).expect("json");
    let text = v["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or_default();
    let parsed: Value = serde_json::from_str(text).unwrap_or(Value::Null);
    parsed["tools"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(|t| t["name"].as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

/// 验证：1) `web_search` 与 `fetch` 切为 `Dynamic` 时隐藏出顶层 `tools/list`，归入 `zenpie_find_tools` 按需发现；
/// 2) `/api/v1/mcp/servers` 手动新增、查看掩码密钥、原地轮换密钥、删除并清理 KeyPool。
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_mcp_servers_crud_and_dynamic_web_search_find_tools() {
    let up = Upstream::start().await;
    mcp_fake(
        &up,
        "ctx7",
        json!([{"name": "resolve_lib", "description": "Resolve library docs", "inputSchema": {"type": "object"}}]),
    );
    let root = tempfile::tempdir().expect("root");
    let home = root.path();
    install_official(home, "core/mcp-hub");
    install_official(home, "tools/web-search");

    let ctl = DaemonCtl::start(&options(home)).await.expect("start");
    let admin = ctl.admin().clone();
    activate(&admin, "mcp-hub").await;
    activate(&admin, "tools-web-search").await;

    let base = up.base_url();
    // 1. 手动新增带自定义头 CONTEXT7_API_KEY 的远程 MCP 服务
    let created = admin
        .add_mcp_server(&AddMcpServerRequest {
            id: Some("context7".into()),
            label: "Context7".into(),
            url: format!("{base}/ctx7"),
            auth_headers: vec![McpAuthHeaderInput {
                name: "CONTEXT7_API_KEY".into(),
                bearer: false,
                pool: None,
                secret: Some("ctx7sk-initial-1234".into()),
                label: Some("main".into()),
            }],
            agents: vec!["claude".into()],
            ..AddMcpServerRequest::default()
        })
        .await
        .expect("add mcp server");
    assert_eq!(created.id, "context7");
    assert_eq!(created.auth_headers.len(), 1);
    assert_eq!(created.auth_headers[0].name, "context7_api_key");
    assert!(created.auth_headers[0].keys[0].masked.ends_with("1234"));

    // 2. 原地轮换密钥并重命名
    let pool_name = created.auth_headers[0].pool.clone();
    let updated = admin
        .update_mcp_server(
            "context7",
            &UpdateMcpServerRequest {
                label: Some("Context7 Pro".into()),
                url: None,
                auth_headers: Some(vec![McpAuthHeaderInput {
                    name: "CONTEXT7_API_KEY".into(),
                    bearer: false,
                    pool: Some(pool_name),
                    secret: Some("ctx7sk-rotated-8888".into()),
                    label: Some("rotated".into()),
                }]),
                ..UpdateMcpServerRequest::default()
            },
        )
        .await
        .expect("update mcp server");
    assert_eq!(updated.label, "Context7 Pro");
    assert!(updated.auth_headers[0].keys[0].masked.ends_with("8888"));

    // 3. 在 tools-web-search 配置搜索源并将反射的 web_search & fetch 设为动态渐进（LoadMode::Dynamic）
    admin
        .put_settings(
            "tools-web-search",
            "default",
            &json!({"sources": [{"id": "anysearch", "kind": "anysearch"}]}),
        )
        .await
        .expect("save search source");
    let matrix = Matrix::new(admin.clone(), None);
    let rows = matrix.rows().await.expect("rows");
    for tool_id in [
        "tool:tools-web-search::web_search",
        "tool:tools-web-search::fetch",
    ] {
        let mut a = rows
            .iter()
            .find(|r| r.assignment.id == tool_id)
            .expect("search tool row")
            .assignment
            .clone();
        a.enabled = true;
        a.targets = Targets::Specific {
            agents: vec!["claude".into()],
        };
        a.load_mode = LoadMode::Dynamic;
        matrix.set(Capability::Mcp, a).await.expect("set dynamic");
    }

    let claude = api_key(&admin, "claude").await;
    let inf = ctl.inference_url().to_string();
    let top_tools = tools(&inf, &claude).await;
    assert!(
        top_tools.iter().any(|i: &String| i == "zenpie_find_tools"),
        "动态模式下应暴露 zenpie_find_tools：{top_tools:?}"
    );
    assert!(
        !top_tools.iter().any(|i: &String| i == "web_search")
            && !top_tools.iter().any(|i: &String| i == "fetch"),
        "动态模式下 web_search / fetch 不应出现在顶层 tools/list：{top_tools:?}"
    );

    let ws_hits = find_tools(&inf, &claude, "web search").await;
    assert!(
        ws_hits.iter().any(|i: &String| i == "web_search"),
        "zenpie_find_tools(\"web search\") 应命中 web_search：{ws_hits:?}"
    );
    let fetch_hits = find_tools(&inf, &claude, "web_fetch").await;
    assert!(
        fetch_hits.iter().any(|i: &String| i == "fetch"),
        "zenpie_find_tools(\"web_fetch\") 应命中 fetch：{fetch_hits:?}"
    );

    // 4. 删除 MCP 服务并验证关联凭据池一并清理
    admin.delete_mcp_server("context7").await.expect("delete");
    assert!(admin.mcp_servers().await.expect("list").is_empty());
    assert!(
        !admin
            .keypools()
            .await
            .expect("pools")
            .iter()
            .any(|p| p.plugin == "mcp-hub")
    );

    ctl.stop().await.expect("stop");
}
