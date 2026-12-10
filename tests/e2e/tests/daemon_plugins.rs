//! Layer B（`daemon`）：真实 `zenpie` 网关 + 真实官方插件（插件仓现场编译）+ 本地 Fake 上游。
//!
//! 场景目录见 06-e2e-testing.md §2.3（E2E-GATEWAY-002 ~ 005）。

#![forbid(unsafe_code)]

use std::time::Duration;

use serde_json::{Value, json};
use zenpie_api::{AddPoolKeyRequest, NewKeyRequest};
use zenpie_client::AdminClient;
use zenpie_e2e::daemon::{Daemon, DaemonOptions, http_client};
use zenpie_e2e::official::install_official;
use zenpie_e2e::upstream::{Reply, Upstream};

/// 启用并确认插件（首次安装需要确认当前摘要）。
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
        .expect("grant");
}

async fn pool_key(admin: &AdminClient, plugin: &str, pool: &str, secret: &str, priority: u32) {
    admin
        .add_pool_key(
            plugin,
            pool,
            &AddPoolKeyRequest {
                label: secret.into(),
                secret: secret.into(),
                weight: 1,
                priority,
            },
        )
        .await
        .expect("pool key");
}

async fn api_key(admin: &AdminClient, agent: Option<&str>) -> String {
    admin
        .add_api_key(&NewKeyRequest {
            label: "test".into(),
            agent: agent.map(str::to_string),
            ..NewKeyRequest::default()
        })
        .await
        .expect("api key")
        .secret
}

async fn post(url: &str, key: &str, body: &Value) -> reqwest::Response {
    http_client()
        .post(url)
        .header("authorization", format!("Bearer {key}"))
        .header("content-type", "application/json")
        .body(serde_json::to_vec(body).expect("json"))
        .send()
        .await
        .expect("send")
}

fn start(home: &std::path::Path, plugins: &[&str]) -> Daemon {
    for p in plugins {
        install_official(home, p);
    }
    Daemon::start(home, &DaemonOptions::default())
}

/// E2E-GATEWAY-002：router-core + provider-std + provider-copilot 的流式推理全通；
/// SSE 逐块直通、两种协议各自路由、订阅插件设备码登录后可用、客户端中途断开不影响后续请求。
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_gateway_002_streaming_inference_through_official_plugins() {
    let up = Upstream::start().await;
    let home = tempfile::tempdir().expect("home");
    let d = start(
        home.path(),
        &["core/router-core", "providers/std", "providers/copilot"],
    );
    let admin = d.admin_client();
    for id in ["router-core", "provider-std", "provider-copilot"] {
        activate(&admin, id).await;
    }
    grant_local(&admin, "provider-std").await;
    grant_local(&admin, "provider-copilot").await;
    let base = up.base_url();
    admin
        .put_settings(
            "provider-std",
            "default",
            &json!({"instances": {
                "openai": {"kind": "openai", "base_url": format!("{base}/oa")},
                "claude": {"kind": "anthropic", "base_url": format!("{base}/an")}
            }}),
        )
        .await
        .expect("settings");
    admin
        .put_settings("provider-copilot", "default", &json!({
            "client_id": "zenpie-test", "github_base": format!("{base}/gh"), "api_base": format!("{base}/api"), "copilot_base": format!("{base}/cp")
        }))
        .await
        .expect("settings");
    admin
        .put_settings("router-core", "default", &json!({"routes": [
            {"name": "gpt", "candidates": [{"plugin": "provider-std", "provider": "openai", "model": "gpt-4o-mini"}]},
            {"name": "claude", "candidates": [{"plugin": "provider-std", "provider": "claude", "model": "claude-x", "protocol": "anthropic"}]},
            {"name": "copilot", "candidates": [{"plugin": "provider-copilot", "provider": "copilot", "model": "gpt-4o"}]}
        ]}))
        .await
        .expect("routes");
    pool_key(&admin, "provider-std", "openai", "sk-openai-1", 0).await;
    pool_key(&admin, "provider-std", "claude", "sk-ant-1", 0).await;
    let key = api_key(&admin, Some("claude")).await;
    let inf = d.inference_url();

    // /v1/models 来自路由别名
    let models: Value = http_client()
        .get(format!("{inf}/v1/models"))
        .header("authorization", format!("Bearer {key}"))
        .send()
        .await
        .expect("models")
        .json_bytes()
        .await;
    let ids: Vec<&str> = models["data"]
        .as_array()
        .expect("data")
        .iter()
        .filter_map(|m| m["id"].as_str())
        .collect();
    assert_eq!(ids, ["gpt", "claude", "copilot"]);

    // OpenAI 协议流式：上游 3 个 SSE 事件间隔 50ms，客户端原样逐块收到
    up.once(
        "POST",
        "/oa/v1/chat/completions",
        Reply::sse(
            &["{\"d\":1}", "{\"d\":2}", "[DONE]"],
            Duration::from_millis(50),
        ),
    );
    let resp = post(
        &format!("{inf}/v1/chat/completions"),
        &key,
        &json!({"model": "gpt", "stream": true, "messages": []}),
    )
    .await;
    assert_eq!(resp.status(), 200);
    assert_eq!(
        resp.headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok()),
        Some("text/event-stream")
    );
    let mut resp = resp;
    let mut frames = Vec::new();
    while let Some(chunk) = resp.chunk().await.expect("chunk") {
        frames.push(String::from_utf8_lossy(&chunk).into_owned());
    }
    assert_eq!(
        frames.concat(),
        "data: {\"d\":1}\n\ndata: {\"d\":2}\n\ndata: [DONE]\n\n"
    );
    assert!(frames.len() >= 2, "应当逐块到达而非整体缓冲：{frames:?}");
    let seen = up.hits("/oa/v1/chat/completions");
    assert_eq!(
        seen[0].header("authorization").as_deref(),
        Some("Bearer sk-openai-1"),
        "网关 Key 换成上游 Key"
    );
    assert_eq!(
        seen[0].json()["model"],
        "gpt-4o-mini",
        "模型别名映射到上游模型"
    );

    // Anthropic 协议：/v1/messages 只路由到声明了 anthropic 协议的候选
    up.once(
        "POST",
        "/an/v1/messages",
        Reply::json(
            200,
            &json!({"type": "message", "content": [{"type": "text", "text": "hi"}]}),
        ),
    );
    let resp = post(
        &format!("{inf}/v1/messages"),
        &key,
        &json!({"model": "claude", "max_tokens": 8, "messages": []}),
    )
    .await;
    assert_eq!(resp.status(), 200);
    let an = up.hits("/an/v1/messages");
    assert_eq!(an[0].header("x-api-key").as_deref(), Some("sk-ant-1"));
    assert_eq!(
        an[0].header("anthropic-version").as_deref(),
        Some("2023-06-01")
    );

    // 客户端中途断开：上游慢流，读一块就丢弃响应；之后请求照常
    up.once(
        "POST",
        "/oa/v1/chat/completions",
        Reply::sse(&["a", "b", "c", "d"], Duration::from_millis(200)),
    );
    let mut resp = post(
        &format!("{inf}/v1/chat/completions"),
        &key,
        &json!({"model": "gpt", "stream": true}),
    )
    .await;
    let _ = resp.chunk().await;
    drop(resp);
    up.once(
        "POST",
        "/oa/v1/chat/completions",
        Reply::json(200, &json!({"ok": true})),
    );
    let resp = post(
        &format!("{inf}/v1/chat/completions"),
        &key,
        &json!({"model": "gpt"}),
    )
    .await;
    assert_eq!(resp.status(), 200, "断开后的请求不受影响");

    // 订阅插件：设备码登录 → 凭据加密入 KeyPool → 换短期 token → 401 自动刷新重试
    up.once("POST", "/gh/login/device/code", Reply::json(200, &json!({"device_code": "dev-1", "user_code": "ABCD-1234", "verification_uri": "https://github.com/login/device", "interval": 5})));
    let auth: Value = admin
        .post(
            "/api/v1/providers/provider-copilot/copilot/authorize",
            &json!({}),
        )
        .await
        .expect("authorize");
    assert_eq!(auth["user_code"], "ABCD-1234");
    up.once(
        "POST",
        "/gh/login/oauth/access_token",
        Reply::json(200, &json!({"error": "authorization_pending"})),
    );
    let pending = admin
        .post::<_, Value>(
            "/api/v1/providers/provider-copilot/copilot/finish",
            &json!({"auth_id": "dev-1"}),
        )
        .await
        .expect_err("用户尚未授权");
    assert!(pending.to_string().contains("refused"), "{pending}");
    up.once(
        "POST",
        "/gh/login/oauth/access_token",
        Reply::json(200, &json!({"access_token": "gho_secret"})),
    );
    let _: Value = admin
        .post(
            "/api/v1/providers/provider-copilot/copilot/finish",
            &json!({"auth_id": "dev-1"}),
        )
        .await
        .expect("finish");
    let cfg = std::fs::read_to_string(home.path().join("data/gateway.json")).expect("config");
    assert!(!cfg.contains("gho_secret"), "订阅凭据必须加密落盘");
    up.once(
        "GET",
        "/api/copilot_internal/v2/token",
        Reply::json(200, &json!({"token": "cp-old"})),
    );
    up.once(
        "GET",
        "/api/copilot_internal/v2/token",
        Reply::json(200, &json!({"token": "cp-new"})),
    );
    up.once(
        "POST",
        "/cp/chat/completions",
        Reply::json(401, &json!({"error": "expired"})),
    );
    up.once(
        "POST",
        "/cp/chat/completions",
        Reply::sse(&["{\"c\":1}"], Duration::ZERO),
    );
    let mut resp = post(
        &format!("{inf}/v1/chat/completions"),
        &key,
        &json!({"model": "copilot", "stream": true}),
    )
    .await;
    assert_eq!(resp.status(), 200);
    let body = resp.chunk().await.expect("chunk").expect("data");
    assert_eq!(String::from_utf8_lossy(&body), "data: {\"c\":1}\n\n");
    let cp = up.hits("/cp/chat/completions");
    assert_eq!(
        cp[0].header("authorization").as_deref(),
        Some("Bearer cp-old")
    );
    assert_eq!(
        cp[1].header("authorization").as_deref(),
        Some("Bearer cp-new"),
        "401 后刷新 token 重试"
    );
    assert_eq!(
        up.hits("/api/copilot_internal/v2/token")[0]
            .header("authorization")
            .as_deref(),
        Some("token gho_secret")
    );
}

/// E2E-GATEWAY-003：`429 Retry-After` 冷却切 Key、跨源回退、`401` 失效摘除、全部不可用时 429。
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_gateway_003_keypool_cooldown_and_cross_source_fallback() {
    let up = Upstream::start().await;
    let home = tempfile::tempdir().expect("home");
    let d = start(home.path(), &["core/router-core", "providers/std"]);
    let admin = d.admin_client();
    activate(&admin, "router-core").await;
    activate(&admin, "provider-std").await;
    grant_local(&admin, "provider-std").await;
    let base = up.base_url();
    admin
        .put_settings(
            "provider-std",
            "default",
            &json!({"instances": {
                "a": {"kind": "openai", "base_url": format!("{base}/a")},
                "b": {"kind": "openai", "base_url": format!("{base}/b")}
            }}),
        )
        .await
        .expect("settings");
    admin
        .put_settings(
            "router-core",
            "default",
            &json!({"routes": [{"name": "m", "strategy": "failover", "candidates": [
                {"plugin": "provider-std", "provider": "a", "model": "x"},
                {"plugin": "provider-std", "provider": "b", "model": "y"}
            ]}]}),
        )
        .await
        .expect("routes");
    // a 池两把 Key（failover：k1 优先），b 池一把
    let _: Value = admin
        .put(
            "/api/v1/keypools/provider-std/a/strategy",
            &json!({"strategy": "failover"}),
        )
        .await
        .expect("strategy");
    pool_key(&admin, "provider-std", "a", "sk-a-primary", 1).await;
    pool_key(&admin, "provider-std", "a", "sk-a-backup", 2).await;
    pool_key(&admin, "provider-std", "b", "sk-b-only", 1).await;
    let key = api_key(&admin, None).await;
    let url = format!("{}/v1/chat/completions", d.inference_url());
    let body = json!({"model": "m"});

    // 1. a 的主 Key 被 429（Retry-After 60）→ 本次跨源回退到 b
    up.once(
        "POST",
        "/a/v1/chat/completions",
        Reply::json(429, &json!({"error": "rate"})).header("retry-after", "60"),
    );
    up.once(
        "POST",
        "/b/v1/chat/completions",
        Reply::json(200, &json!({"src": "b"})),
    );
    let r = post(&url, &key, &body).await;
    assert_eq!(r.status(), 200);
    assert_eq!(r.json_bytes().await["src"], "b", "跨源回退");

    // 2. 主 Key 冷却中：a 改用备用 Key
    up.once(
        "POST",
        "/a/v1/chat/completions",
        Reply::json(200, &json!({"src": "a"})),
    );
    let r = post(&url, &key, &body).await;
    assert_eq!(r.json_bytes().await["src"], "a");
    let a_hits = up.hits("/a/v1/chat/completions");
    assert_eq!(
        a_hits[0].header("authorization").as_deref(),
        Some("Bearer sk-a-primary")
    );
    assert_eq!(
        a_hits[1].header("authorization").as_deref(),
        Some("Bearer sk-a-backup"),
        "冷却期间切到同源下一把 Key"
    );

    // 3. 备用 Key 401 → 立即摘除；b 成功
    up.once(
        "POST",
        "/a/v1/chat/completions",
        Reply::json(401, &json!({"error": "bad key"})),
    );
    up.once(
        "POST",
        "/b/v1/chat/completions",
        Reply::json(200, &json!({"src": "b"})),
    );
    assert_eq!(post(&url, &key, &body).await.json_bytes().await["src"], "b");
    let pools = admin.keypools().await.expect("pools");
    let a = pools.iter().find(|p| p.pool == "a").expect("pool a");
    let health: Vec<(&str, &str)> = a
        .keys
        .iter()
        .map(|k| (k.label.as_str(), k.health.as_str()))
        .collect();
    assert_eq!(
        health,
        [("sk-a-primary", "cooldown"), ("sk-a-backup", "invalid")]
    );
    assert!(
        a.keys[0].cooldown_secs.is_some_and(|s| s > 50 && s <= 60),
        "遵循 Retry-After：{:?}",
        a.keys[0]
    );

    // 4. a 池无可用 Key、b 也 429 → 客户端收到 429
    up.once(
        "POST",
        "/b/v1/chat/completions",
        Reply::json(429, &json!({"error": "rate"})).header("retry-after", "30"),
    );
    let r = post(&url, &key, &body).await;
    assert_eq!(r.status(), 429, "全部候选限流时如实返回 429");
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
            "tools/call" => json!({"content": [{"type": "text", "text": format!("{}:{}", req["params"]["name"].as_str()?, req["params"]["arguments"])}]}),
            _ => return None,
        };
        // 以 SSE 形式回包，覆盖 Streamable HTTP 的事件流响应
        let mut r = Reply::sse(&[&json!({"jsonrpc": "2.0", "id": id, "result": result}).to_string()], Duration::ZERO);
        r.headers.push(("mcp-session-id".into(), "sess-1".into()));
        Some(r)
    });
}

async fn rpc(inf: &str, key: &str, method: &str, params: Value) -> Value {
    post(
        &format!("{inf}/mcp"),
        key,
        &json!({"jsonrpc": "2.0", "id": 7, "method": method, "params": params}),
    )
    .await
    .json_bytes()
    .await
}

fn tool_names(v: &Value) -> Vec<String> {
    v["result"]["tools"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|t| t["name"].as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

/// E2E-GATEWAY-004 / E2E-WEBSEARCH-001·002·005：联网搜索反射为 `mcp-hub` 的 MCP 工具（07-websearch.md）。
/// 只装 `mcp-hub`：多源搜索与 Key 池轮换、`fetch` 经 Tavily extract 代抓、按 Agent 可见性过滤、
/// 私网目标拒绝、非可重试 4xx 不回退、全源失败聚合报错。
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_gateway_004_websearch_as_mcp_tools() {
    let up = Upstream::start().await;
    let home = tempfile::tempdir().expect("home");
    let d = start(home.path(), &["core/mcp-hub"]);
    let admin = d.admin_client();
    activate(&admin, "mcp-hub").await;
    grant_local(&admin, "mcp-hub").await;
    let base = up.base_url();
    admin
        .put_settings("mcp-hub", "default", &json!({
            "search": {"sources": [
                {"id": "tavily", "kind": "tavily", "base_url": format!("{base}/tv")},
                {"id": "searx", "kind": "searxng", "base_url": format!("{base}/sx")}
            ]},
            "assignments": [
                {"id": "web_search", "targets": {"mode": "specific", "agents": ["claude"]}, "load_mode": "static"},
                {"id": "fetch", "targets": {"mode": "specific", "agents": ["claude"]}, "load_mode": "static"}
            ]
        }))
        .await
        .expect("settings");
    pool_key(&admin, "mcp-hub", "tavily", "tvly-111", 0).await;
    pool_key(&admin, "mcp-hub", "tavily", "tvly-222", 0).await;
    let claude = api_key(&admin, Some("claude")).await;
    let codex = api_key(&admin, Some("codex")).await;
    let global = api_key(&admin, None).await;
    let inf = d.inference_url();

    // 可见性：claude 有搜索工具；codex 与未绑定 Agent 的 Key 完全看不到，也调不动（与不存在的工具同一错误）
    let listed = rpc(&inf, &claude, "tools/list", json!({})).await;
    assert_eq!(tool_names(&listed), ["web_search", "fetch"]);
    assert_eq!(
        listed["result"]["tools"][0]["inputSchema"]["required"],
        json!(["query"]),
        "static 直出完整 Schema"
    );
    assert!(tool_names(&rpc(&inf, &codex, "tools/list", json!({})).await).is_empty());
    assert!(tool_names(&rpc(&inf, &global, "tools/list", json!({})).await).is_empty());
    let denied = rpc(
        &inf,
        &codex,
        "tools/call",
        json!({"name": "web_search", "arguments": {"query": "x"}}),
    )
    .await;
    let missing = rpc(
        &inf,
        &codex,
        "tools/call",
        json!({"name": "no_such_tool", "arguments": {}}),
    )
    .await;
    assert_eq!(
        denied["error"]["code"], missing["error"]["code"],
        "{denied}"
    );
    assert!(
        denied["error"]["message"]
            .as_str()
            .is_some_and(|m| m.contains("web_search"))
    );

    let call = |name: &'static str, args: Value| {
        let (inf, claude) = (inf.clone(), claude.clone());
        async move {
            let r = rpc(
                &inf,
                &claude,
                "tools/call",
                json!({"name": name, "arguments": args}),
            )
            .await;
            let text = r["result"]["content"][0]["text"]
                .as_str()
                .unwrap_or_else(|| panic!("{r}"))
                .to_string();
            (r["result"]["isError"].as_bool().unwrap_or(false), text)
        }
    };

    // 搜索：Tavily 第一把 Key 429 → 换源到 SearXNG；下一次 Tavily 轮询到第二把 Key
    up.once(
        "POST",
        "/tv/search",
        Reply::json(429, &json!({})).header("retry-after", "30"),
    );
    up.once(
        "GET",
        "/sx/search",
        Reply::json(
            200,
            &json!({"results": [{"title": "S", "url": "https://s", "content": "from searx"}]}),
        ),
    );
    let (err, text) = call("web_search", json!({"query": "zen pie"})).await;
    assert!(!err, "{text}");
    let parsed: Value = serde_json::from_str(&text).expect("json");
    assert_eq!(parsed["source"], "searx");
    assert_eq!(parsed["results"][0]["snippet"], "from searx");
    up.once(
        "POST",
        "/tv/search",
        Reply::json(
            200,
            &json!({"results": [{"title": "T", "url": "https://t", "content": "tav"}]}),
        ),
    );
    let (_, text) = call("web_search", json!({"query": "again"})).await;
    let parsed: Value = serde_json::from_str(&text).expect("json");
    assert_eq!(parsed["source"], "tavily");
    let tv = up.hits("/tv/search");
    assert_eq!(
        tv[0].header("authorization").as_deref(),
        Some("Bearer tvly-111")
    );
    assert_eq!(
        tv[1].header("authorization").as_deref(),
        Some("Bearer tvly-222"),
        "冷却后用同源另一把 Key"
    );
    assert!(up.hits("/sx/search")[0].path.contains("q=zen%20pie"));

    // fetch：经 Tavily extract 代抓，插件不直连目标网页
    up.once(
        "POST",
        "/tv/extract",
        Reply::json(
            200,
            &json!({"results": [{"url": "https://example.com/a", "raw_content": "hello page"}]}),
        ),
    );
    let (err, text) = call("fetch", json!({"url": "https://example.com/a"})).await;
    assert!(!err, "{text}");
    let page: Value = serde_json::from_str(&text).expect("json");
    assert_eq!(
        (
            page["source"].as_str(),
            page["content"].as_str(),
            page["truncated"].as_bool()
        ),
        (Some("tavily"), Some("hello page"), Some(false))
    );
    let ex = up.hits("/tv/extract");
    assert_eq!(ex.len(), 1);
    assert_eq!(ex[0].json()["urls"], json!(["https://example.com/a"]));
    assert!(
        !ex[0].header("authorization").unwrap_or_default().is_empty(),
        "extract 请求带上 KeyPool 领取的 Key"
    );

    // fetch 私网 / 回环目标：直接拒绝，不触达任何搜索源
    for bad in [
        "http://127.0.0.1:8080/admin",
        "http://169.254.169.254/latest",
        "file:///etc/passwd",
    ] {
        let (err, text) = call("fetch", json!({"url": bad})).await;
        assert!(err, "{bad}: {text}");
    }
    assert_eq!(up.hits("/tv/extract").len(), 1, "被拒的目标不得转交服务商");

    // 非可重试 4xx（参数 / 配置错误）不盲目回退到下一个源
    let sx_before = up.hits("/sx/search").len();
    up.once(
        "POST",
        "/tv/search",
        Reply::json(400, &json!({"error": "bad"})),
    );
    let (err, text) = call("web_search", json!({"query": "bad"})).await;
    assert!(err && text.contains("400"), "{text}");
    assert_eq!(up.hits("/sx/search").len(), sx_before, "400 不换源");

    // 全源失败：聚合报错，不返回空成功
    up.once("POST", "/tv/search", Reply::json(503, &json!({})));
    up.once("GET", "/sx/search", Reply::json(503, &json!({})));
    let (err, text) = call("web_search", json!({"query": "down"})).await;
    assert!(err, "{text}");
    assert!(text.contains("tavily") && text.contains("searx"), "{text}");
    assert!(!text.contains("tvly-"), "错误信息不得泄露 Key：{text}");
}

/// E2E-GATEWAY-005：static 直出完整 Schema；dynamic 只露检索入口、命中后才连接上游并展开；按 Agent 分配。
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_gateway_005_mcp_static_and_dynamic_progressive_loading() {
    let up = Upstream::start().await;
    let home = tempfile::tempdir().expect("home");
    let d = start(home.path(), &["core/mcp-hub"]);
    let admin = d.admin_client();
    activate(&admin, "mcp-hub").await;
    grant_local(&admin, "mcp-hub").await;
    mcp_fake(
        &up,
        "docs",
        json!([{"name": "search", "description": "Search docs", "inputSchema": {"type": "object", "properties": {"q": {"type": "string"}}}}]),
    );
    mcp_fake(
        &up,
        "lab",
        json!([{"name": "run", "description": "Run lab experiment", "inputSchema": {"type": "object", "properties": {"n": {"type": "integer"}}}}]),
    );
    let base = up.base_url();
    admin
        .put_settings("mcp-hub", "default", &json!({
            "servers": [{"id": "docs", "url": format!("{base}/docs")}, {"id": "lab", "label": "Lab", "url": format!("{base}/lab")}],
            "assignments": [{"id": "lab", "targets": {"mode": "specific", "agents": ["claude"]}, "load_mode": "dynamic"}]
        }))
        .await
        .expect("settings");
    let claude = api_key(&admin, Some("claude")).await;
    let codex = api_key(&admin, Some("codex")).await;
    let inf = d.inference_url();

    let init = rpc(
        &inf,
        &claude,
        "initialize",
        json!({"protocolVersion": "2025-06-18"}),
    )
    .await;
    assert_eq!(init["result"]["serverInfo"]["name"], "zenpie");

    // claude：docs 静态直出 Schema；lab 动态只露检索入口，且此时 lab 上游一次都没被连接
    let list = rpc(&inf, &claude, "tools/list", json!({})).await;
    assert_eq!(
        tool_names(&list),
        ["docs__search", "zenpie_find_tools", "zenpie_call_tool"]
    );
    assert_eq!(
        list["result"]["tools"][0]["inputSchema"]["properties"]["q"]["type"],
        "string"
    );
    assert!(
        up.hits("/lab").is_empty(),
        "动态服务在检索命中前不得连接上游"
    );

    // 检索命中 → 展开 Schema
    let found = rpc(
        &inf,
        &claude,
        "tools/call",
        json!({"name": "zenpie_find_tools", "arguments": {"query": "experiment"}}),
    )
    .await;
    let hits: Value = serde_json::from_str(
        found["result"]["content"][0]["text"]
            .as_str()
            .expect("text"),
    )
    .expect("json");
    assert_eq!(hits["tools"][0]["name"], "lab__run");
    assert_eq!(
        hits["tools"][0]["inputSchema"]["properties"]["n"]["type"],
        "integer"
    );
    assert!(!up.hits("/lab").is_empty());
    let called = rpc(&inf, &claude, "tools/call", json!({"name": "zenpie_call_tool", "arguments": {"name": "lab__run", "arguments": {"n": 3}}})).await;
    assert_eq!(called["result"]["content"][0]["text"], "run:{\"n\":3}");
    let direct = rpc(
        &inf,
        &claude,
        "tools/call",
        json!({"name": "docs__search", "arguments": {"q": "wasmi"}}),
    )
    .await;
    assert_eq!(
        direct["result"]["content"][0]["text"],
        "search:{\"q\":\"wasmi\"}"
    );
    assert_eq!(
        up.hits("/docs")[0].header("accept").as_deref(),
        Some("application/json, text/event-stream")
    );
    assert!(
        up.hits("/docs")
            .iter()
            .any(|s| s.header("mcp-session-id").as_deref() == Some("sess-1")),
        "后续请求带会话"
    );

    // codex：看不到 lab，也没有检索入口；直接调用 lab 工具被拒
    assert_eq!(
        tool_names(&rpc(&inf, &codex, "tools/list", json!({})).await),
        ["docs__search"]
    );
    let denied = rpc(
        &inf,
        &codex,
        "tools/call",
        json!({"name": "lab__run", "arguments": {}}),
    )
    .await;
    assert!(denied["error"].is_object(), "{denied}");

    // 切换为静态：下一次 tools/list 直接出现 lab__run（即时生效，无需重启）
    admin
        .put_settings("mcp-hub", "default", &json!({
            "servers": [{"id": "docs", "url": format!("{base}/docs")}, {"id": "lab", "url": format!("{base}/lab")}],
            "assignments": [{"id": "lab", "targets": {"mode": "specific", "agents": ["claude"]}, "load_mode": "static"}]
        }))
        .await
        .expect("settings");
    assert_eq!(
        tool_names(&rpc(&inf, &claude, "tools/list", json!({})).await),
        ["docs__search", "lab__run"]
    );
}

/// Gemini 原生协议端到端验收：非流式 + 工具调用/Thinking + SSE 流式 + 分块 JSON 流式 +
/// 斜杠模型名（ZenMux 风格）+ 故障回退 + 错误映射 + `/v1beta/models` + 三协议原生 `User-Agent` 透传。
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_gateway_gemini_protocol_streaming_failover_and_native_headers() {
    let up = Upstream::start().await;
    let home = tempfile::tempdir().expect("home");
    let d = start(home.path(), &["core/router-core", "providers/std"]);
    let admin = d.admin_client();
    activate(&admin, "router-core").await;
    activate(&admin, "provider-std").await;
    grant_local(&admin, "provider-std").await;
    let base = up.base_url();

    admin
        .put_settings(
            "provider-std",
            "default",
            &json!({"instances": {
                "openai": {"kind": "openai", "base_url": format!("{base}/oa")},
                "claude": {"kind": "anthropic", "base_url": format!("{base}/an")},
                "gemini": {"kind": "gemini", "base_url": format!("{base}/gm")},
                "gemini-backup": {"kind": "gemini", "base_url": format!("{base}/gm2")}
            }}),
        )
        .await
        .expect("provider settings");
    admin
        .put_settings(
            "router-core",
            "default",
            &json!({"routes": [
                {"name": "gpt", "candidates": [
                    {"plugin": "provider-std", "provider": "openai", "model": "gpt-4o-mini"}
                ]},
                {"name": "claude", "candidates": [
                    {"plugin": "provider-std", "provider": "claude", "model": "claude-sonnet-4-5", "protocol": "anthropic"}
                ]},
                {"name": "gemini-pro", "strategy": "failover", "candidates": [
                    {"plugin": "provider-std", "provider": "gemini", "model": "gemini-2.5-pro", "protocol": "gemini"},
                    {"plugin": "provider-std", "provider": "gemini-backup", "model": "gemini-2.5-flash", "protocol": "gemini"}
                ]},
                {"name": "google/gemini-2.5-pro", "candidates": [
                    {"plugin": "provider-std", "provider": "gemini", "model": "google/gemini-2.5-pro", "protocols": ["gemini", "openai"]}
                ]}
            ]}),
        )
        .await
        .expect("router settings");

    pool_key(&admin, "provider-std", "openai", "sk-oa-1", 0).await;
    pool_key(&admin, "provider-std", "claude", "sk-an-1", 0).await;
    pool_key(&admin, "provider-std", "gemini", "AIza-primary-1", 0).await;
    pool_key(&admin, "provider-std", "gemini-backup", "AIza-backup-2", 0).await;
    let key = api_key(&admin, Some("opencode")).await;
    let inf = d.inference_url();

    // 1. 非流式 Gemini（x-goog-api-key 鉴权 + 工具调用 + Thinking + 原生 User-Agent 透传）
    up.once(
        "POST",
        "/gm/v1beta/models/gemini-2.5-pro:generateContent",
        Reply::json(
            200,
            &json!({
                "candidates": [{
                    "content": {
                        "role": "model",
                        "parts": [
                            {"thought": true, "text": "checking weather tool"},
                            {"functionCall": {"name": "get_weather", "args": {"city": "Tokyo"}}}
                        ]
                    },
                    "finishReason": "STOP"
                }],
                "usageMetadata": {"promptTokenCount": 12, "candidatesTokenCount": 8, "totalTokenCount": 20}
            }),
        ),
    );
    let gemini_req = json!({
        "systemInstruction": {"parts": [{"text": "be concise"}]},
        "contents": [{"role": "user", "parts": [{"text": "Weather in Tokyo?"}]}],
        "tools": [{"functionDeclarations": [{"name": "get_weather", "parameters": {"type": "OBJECT"}}]}],
        "generationConfig": {"thinkingConfig": {"includeThoughts": true, "thinkingBudget": 1024}}
    });
    let resp = http_client()
        .post(format!("{inf}/v1beta/models/gemini-pro:generateContent"))
        .header("x-goog-api-key", &key)
        .header("user-agent", "gemini-cli/1.8.0 (windows; x64)")
        .header("x-goog-api-client", "genai-js/0.24.0")
        .header("content-type", "application/json")
        .body(serde_json::to_vec(&gemini_req).expect("json"))
        .send()
        .await
        .expect("send");
    assert_eq!(resp.status(), 200);
    let body = resp.json_bytes().await;
    assert_eq!(
        body["candidates"][0]["content"]["parts"][1]["functionCall"]["name"],
        "get_weather"
    );
    assert_eq!(body["usageMetadata"]["totalTokenCount"], 20);

    let gm_hits = up.hits("/gm/v1beta/models/gemini-2.5-pro:generateContent");
    assert_eq!(gm_hits.len(), 1);
    assert_eq!(
        gm_hits[0].header("x-goog-api-key").as_deref(),
        Some("AIza-primary-1"),
        "网关 Key 必须替换为上游 Gemini Key"
    );
    assert!(
        gm_hits[0].header("authorization").is_none(),
        "provider-std 原生 Gemini 走 x-goog-api-key 而非 Bearer"
    );
    assert_eq!(
        gm_hits[0].header("user-agent").as_deref(),
        Some("gemini-cli/1.8.0 (windows; x64)"),
        "原生 Agent User-Agent 必须原样透传"
    );
    assert_eq!(
        gm_hits[0].headers.get_all("user-agent").iter().count(),
        1,
        "不得重复注入 zenpie User-Agent"
    );
    assert_eq!(
        gm_hits[0].header("x-goog-api-client").as_deref(),
        Some("genai-js/0.24.0")
    );
    assert!(
        gm_hits[0].json().get("model").is_none(),
        "Gemini 请求体绝不能注入顶层 model 字段"
    );
    assert_eq!(
        gm_hits[0].json()["generationConfig"]["thinkingConfig"]["thinkingBudget"],
        1024
    );

    // 追踪记录必须标明 protocol = "gemini"
    let traces = admin.requests(None, 5).await.expect("traces");
    assert_eq!(traces[0].protocol.as_deref(), Some("gemini"));
    assert_eq!(traces[0].model.as_deref(), Some("gemini-pro"));

    // 2. 流式 SSE（?alt=sse + ?key= 鉴权参数必须剥离，且逐块流式直通）
    up.once(
        "POST",
        "/gm/v1beta/models/gemini-2.5-pro:streamGenerateContent",
        Reply::sse(
            &[
                r#"{"candidates":[{"content":{"parts":[{"thought":true,"text":"step"}]}}]}"#,
                r#"{"candidates":[{"content":{"parts":[{"text":"hello"}]}}]}"#,
                r#"{"usageMetadata":{"totalTokenCount":9}}"#,
            ],
            Duration::from_millis(40),
        ),
    );
    let mut sse_resp = http_client()
        .post(format!(
            "{inf}/v1beta/models/gemini-pro:streamGenerateContent?alt=sse&key={key}"
        ))
        .header("user-agent", "ai-sdk-google/2.0.0")
        .header("content-type", "application/json")
        .body(serde_json::to_vec(&gemini_req).expect("json"))
        .send()
        .await
        .expect("sse send");
    assert_eq!(sse_resp.status(), 200);
    assert_eq!(
        sse_resp
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok()),
        Some("text/event-stream")
    );
    let mut frames = Vec::new();
    while let Some(chunk) = sse_resp.chunk().await.expect("chunk") {
        frames.push(String::from_utf8_lossy(&chunk).into_owned());
    }
    assert!(frames.len() >= 2, "SSE 应逐块到达：{frames:?}");
    let joined = frames.concat();
    assert!(joined.contains("\"thought\":true") && joined.contains("\"hello\""));
    let sse_hits = up.hits("/gm/v1beta/models/gemini-2.5-pro:streamGenerateContent");
    assert_eq!(
        sse_hits[0].path, "/gm/v1beta/models/gemini-2.5-pro:streamGenerateContent?alt=sse",
        "?key= 必须剥离且 ?alt=sse 必须保留"
    );
    assert_eq!(
        sse_hits[0].header("user-agent").as_deref(),
        Some("ai-sdk-google/2.0.0")
    );

    // 3. 非 SSE 分块 JSON 流 + /v1/models/{publisher}/{model} + /v1/publishers/{pub}/models/{model} + %2F 编码斜杠
    let chunked_json = Reply {
        status: 200,
        headers: vec![("content-type".into(), "application/json".into())],
        chunks: vec![
            axum::body::Bytes::from_static(
                br#"[{"candidates":[{"content":{"parts":[{"text":"a"}]}}]},"#,
            ),
            axum::body::Bytes::from_static(
                br#"{"candidates":[{"content":{"parts":[{"text":"b"}]}}]}]"#,
            ),
        ],
        delay: Duration::from_millis(30),
        head_delay: Duration::ZERO,
    };
    up.once(
        "POST",
        "/gm/v1beta/models/google/gemini-2.5-pro:streamGenerateContent",
        chunked_json,
    );
    let mut chunk_resp = http_client()
        .post(format!(
            "{inf}/v1/models/google/gemini-2.5-pro:streamGenerateContent"
        ))
        .header("authorization", format!("Bearer {key}"))
        .header("content-type", "application/json")
        .body(serde_json::to_vec(&gemini_req).expect("json"))
        .send()
        .await
        .expect("chunked json");
    assert_eq!(chunk_resp.status(), 200);
    let mut json_chunks = Vec::new();
    while let Some(c) = chunk_resp.chunk().await.expect("c") {
        json_chunks.push(String::from_utf8_lossy(&c).into_owned());
    }
    let parsed_arr: Value = serde_json::from_str(&json_chunks.concat()).expect("json array");
    assert_eq!(parsed_arr.as_array().expect("arr").len(), 2);

    up.once(
        "POST",
        "/gm/v1beta/models/google/gemini-2.5-pro:generateContent",
        Reply::json(
            200,
            &json!({"candidates": [{"content": {"parts": [{"text": "pub"}]}}]}),
        ),
    );
    let pub_resp = http_client()
        .post(format!(
            "{inf}/v1/publishers/google/models/gemini-2.5-pro:generateContent"
        ))
        .header("x-goog-api-key", &key)
        .header("content-type", "application/json")
        .body(serde_json::to_vec(&gemini_req).expect("json"))
        .send()
        .await
        .expect("pub");
    assert_eq!(pub_resp.status(), 200);
    assert_eq!(
        pub_resp.json_bytes().await["candidates"][0]["content"]["parts"][0]["text"],
        "pub"
    );

    up.once(
        "POST",
        "/gm/v1beta/models/google/gemini-2.5-pro:generateContent",
        Reply::json(
            200,
            &json!({"candidates": [{"content": {"parts": [{"text": "enc"}]}}]}),
        ),
    );
    let enc_resp = http_client()
        .post(format!(
            "{inf}/v1beta/models/google%2Fgemini-2.5-pro:generateContent"
        ))
        .header("x-goog-api-key", &key)
        .header("content-type", "application/json")
        .body(serde_json::to_vec(&gemini_req).expect("json"))
        .send()
        .await
        .expect("enc");
    assert_eq!(enc_resp.status(), 200);

    // 4. 跨源故障回退：主候选 429 → 自动切到备用候选 gemini-backup（重写模型为 gemini-2.5-flash）
    up.once(
        "POST",
        "/gm/v1beta/models/gemini-2.5-pro:generateContent",
        Reply::json(
            429,
            &json!({"error": {"code": 429, "status": "RESOURCE_EXHAUSTED"}}),
        ),
    );
    up.once(
        "POST",
        "/gm2/v1beta/models/gemini-2.5-flash:generateContent",
        Reply::json(
            200,
            &json!({"candidates": [{"content": {"parts": [{"text": "from-backup"}]}}]}),
        ),
    );
    let fb_resp = http_client()
        .post(format!("{inf}/v1beta/models/gemini-pro:generateContent"))
        .header("x-goog-api-key", &key)
        .header("content-type", "application/json")
        .body(serde_json::to_vec(&gemini_req).expect("json"))
        .send()
        .await
        .expect("failover");
    assert_eq!(fb_resp.status(), 200);
    assert_eq!(
        fb_resp.json_bytes().await["candidates"][0]["content"]["parts"][0]["text"],
        "from-backup"
    );
    assert_eq!(
        up.hits("/gm2/v1beta/models/gemini-2.5-flash:generateContent")[0]
            .header("x-goog-api-key")
            .as_deref(),
        Some("AIza-backup-2")
    );

    // 5. 错误格式与协议隔离
    let unauth = http_client()
        .post(format!("{inf}/v1beta/models/gemini-pro:generateContent"))
        .header("content-type", "application/json")
        .body(r#"{"contents":[]}"#)
        .send()
        .await
        .expect("unauth");
    assert_eq!(unauth.status(), 401);
    let unauth_body = unauth.json_bytes().await;
    assert_eq!(unauth_body["error"]["code"], 401);
    assert_eq!(unauth_body["error"]["status"], "UNAUTHENTICATED");

    let bad_action = http_client()
        .post(format!("{inf}/v1beta/models/gemini-pro:countTokens"))
        .header("x-goog-api-key", &key)
        .header("content-type", "application/json")
        .body(r#"{"contents":[]}"#)
        .send()
        .await
        .expect("bad action");
    assert_eq!(bad_action.status(), 400);
    assert_eq!(
        bad_action.json_bytes().await["error"]["status"],
        "INVALID_ARGUMENT"
    );

    // 协议隔离：OpenAI 专属路由拒绝 Gemini 请求，Gemini 专属路由拒绝 OpenAI 请求
    let wrong_proto = http_client()
        .post(format!("{inf}/v1beta/models/gpt:generateContent"))
        .header("x-goog-api-key", &key)
        .header("content-type", "application/json")
        .body(r#"{"contents":[]}"#)
        .send()
        .await
        .expect("wrong proto");
    assert_eq!(wrong_proto.status(), 404);
    assert_eq!(
        wrong_proto.json_bytes().await["error"]["status"],
        "NOT_FOUND"
    );

    let oa_on_gemini_only = post(
        &format!("{inf}/v1/chat/completions"),
        &key,
        &json!({"model": "gemini-pro", "messages": []}),
    )
    .await;
    assert_eq!(oa_on_gemini_only.status(), 404);

    // 6. GET /v1beta/models 与 /v1/federation/catalog 协议上报
    let gm_models = http_client()
        .get(format!("{inf}/v1beta/models"))
        .header("x-goog-api-key", &key)
        .send()
        .await
        .expect("gm models")
        .json_bytes()
        .await;
    let gm_names: Vec<&str> = gm_models["models"]
        .as_array()
        .expect("models")
        .iter()
        .filter_map(|m| m["name"].as_str())
        .collect();
    assert_eq!(
        gm_names,
        ["models/gemini-pro", "models/google/gemini-2.5-pro"],
        "GET /v1beta/models 只列出支持 gemini 的路由：{gm_models}"
    );

    let fed_cat = http_client()
        .get(format!("{inf}/v1/federation/catalog"))
        .header("authorization", format!("Bearer {key}"))
        .send()
        .await
        .expect("catalog")
        .json_bytes()
        .await;
    let gemini_cat = fed_cat["models"]
        .as_array()
        .expect("cat models")
        .iter()
        .find(|m| m["id"] == "gemini-pro")
        .expect("gemini-pro in catalog");
    assert_eq!(gemini_cat["protocols"], json!(["gemini"]));

    // 7. 回归验证 OpenAI / Anthropic 同样完整透传原生 Agent 的 User-Agent
    up.once(
        "POST",
        "/oa/v1/chat/completions",
        Reply::json(200, &json!({"id": "oa-1"})),
    );
    let oa_resp = http_client()
        .post(format!("{inf}/v1/chat/completions"))
        .header("authorization", format!("Bearer {key}"))
        .header("user-agent", "opencode/2.4.6")
        .header("originator", "opencode_cli")
        .header("content-type", "application/json")
        .body(r#"{"model":"gpt","messages":[]}"#)
        .send()
        .await
        .expect("oa");
    assert_eq!(oa_resp.status(), 200);
    let oa_hit = &up.hits("/oa/v1/chat/completions")[0];
    assert_eq!(
        oa_hit.header("user-agent").as_deref(),
        Some("opencode/2.4.6")
    );
    assert_eq!(oa_hit.header("originator").as_deref(), Some("opencode_cli"));

    up.once(
        "POST",
        "/an/v1/messages",
        Reply::json(200, &json!({"type": "message"})),
    );
    let an_resp = http_client()
        .post(format!("{inf}/v1/messages"))
        .header("x-api-key", &key)
        .header("user-agent", "claude-cli/2.1.0 (external, cli)")
        .header("content-type", "application/json")
        .body(r#"{"model":"claude","max_tokens":8,"messages":[]}"#)
        .send()
        .await
        .expect("an");
    assert_eq!(an_resp.status(), 200);
    assert_eq!(
        up.hits("/an/v1/messages")[0]
            .header("user-agent")
            .as_deref(),
        Some("claude-cli/2.1.0 (external, cli)")
    );
}

/// reqwest 没有开 `json` 特性：读完正文再解析。
trait JsonBytes {
    async fn json_bytes(self) -> Value;
}

impl JsonBytes for reqwest::Response {
    async fn json_bytes(self) -> Value {
        let b = self.bytes().await.expect("bytes");
        serde_json::from_slice(&b)
            .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&b).into_owned()))
    }
}
