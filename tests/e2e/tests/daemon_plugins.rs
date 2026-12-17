#![forbid(unsafe_code)]

mod daemon_plugins {
    mod gemini;
}

use std::time::Duration;

use serde_json::{Value, json};
use zenpie_api::{AddPoolKeyRequest, NewKeyRequest};
use zenpie_desktop::client::AdminClient;
use zenpie_e2e::daemon::{Daemon, DaemonOptions, http_client};
use zenpie_e2e::official::install_official;
use zenpie_e2e::upstream::{Reply, Upstream};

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

pub(crate) async fn grant_local(admin: &AdminClient, id: &str) {
    let _: Value = admin
        .put(
            &format!("/api/v1/plugins/{id}/granted-hosts"),
            &json!({"hosts": ["127.0.0.1"]}),
        )
        .await
        .expect("grant");
}

pub(crate) async fn pool_key(
    admin: &AdminClient,
    plugin: &str,
    pool: &str,
    secret: &str,
    priority: u32,
) {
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

pub(crate) async fn api_key(admin: &AdminClient, agent: Option<&str>) -> String {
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

pub(crate) async fn post(url: &str, key: &str, body: &Value) -> reqwest::Response {
    http_client()
        .post(url)
        .header("authorization", format!("Bearer {key}"))
        .header("content-type", "application/json")
        .body(serde_json::to_vec(body).expect("json"))
        .send()
        .await
        .expect("send")
}

pub(crate) fn start(home: &std::path::Path, plugins: &[&str]) -> Daemon {
    for p in plugins {
        install_official(home, p);
    }
    Daemon::start(home, &DaemonOptions::default())
}

pub(crate) trait JsonBytes {
    async fn json_bytes(self) -> Value;
}

impl JsonBytes for reqwest::Response {
    async fn json_bytes(self) -> Value {
        let b = self.bytes().await.expect("bytes");
        serde_json::from_slice(&b)
            .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&b).into_owned()))
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_gateway_002_streaming_inference_through_official_plugins() {
    let up = Upstream::start().await;
    let home = tempfile::tempdir().expect("home");
    let d = start(
        home.path(),
        &["core/router-core", "providers/custom", "providers/copilot"],
    );
    let admin = d.admin_client();
    for id in ["router-core", "provider-custom", "provider-copilot"] {
        activate(&admin, id).await;
    }
    grant_local(&admin, "provider-custom").await;
    grant_local(&admin, "provider-copilot").await;
    let base = up.base_url();
    admin
        .put_settings(
            "provider-custom",
            "default",
            &json!({"instances": {
                "openai": {"kind": "openai", "base_url": format!("{base}/oa")},
                "claude": {"kind": "anthropic", "base_url": format!("{base}/an")}
            }}),
        )
        .await
        .expect("settings");
    admin
        .put_settings(
            "provider-copilot",
            "default",
            &json!({
                "client_id": "zenpie-test", "github_base": format!("{base}/gh"), "api_base": format!("{base}/api"), "copilot_base": format!("{base}/cp")
            }),
        )
        .await
        .expect("settings");
    admin
        .put_settings(
            "router-core",
            "default",
            &json!({"routes": [
                {"name": "gpt", "candidates": [{"plugin": "provider-custom", "provider": "openai", "model": "gpt-4o-mini"}]},
                {"name": "claude", "candidates": [{"plugin": "provider-custom", "provider": "claude", "model": "claude-x", "protocol": "anthropic"}]},
                {"name": "copilot", "candidates": [{"plugin": "provider-copilot", "provider": "copilot", "model": "gpt-4o"}]}
            ]}),
        )
        .await
        .expect("routes");
    pool_key(&admin, "provider-custom", "openai", "sk-openai-1", 0).await;
    pool_key(&admin, "provider-custom", "claude", "sk-ant-1", 0).await;
    let key = api_key(&admin, Some("claude")).await;
    let inf = d.inference_url();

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

    up.once(
        "POST",
        "/gh/login/device/code",
        Reply::json(
            200,
            &json!({"device_code": "dev-1", "user_code": "ABCD-1234", "verification_uri": "https://github.com/login/device", "interval": 5}),
        ),
    );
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

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_gateway_003_keypool_cooldown_and_cross_source_fallback() {
    let up = Upstream::start().await;
    let home = tempfile::tempdir().expect("home");
    let d = start(home.path(), &["core/router-core", "providers/custom"]);
    let admin = d.admin_client();
    activate(&admin, "router-core").await;
    activate(&admin, "provider-custom").await;
    grant_local(&admin, "provider-custom").await;
    let base = up.base_url();
    admin
        .put_settings(
            "provider-custom",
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
                {"plugin": "provider-custom", "provider": "a", "model": "x"},
                {"plugin": "provider-custom", "provider": "b", "model": "y"}
            ]}]}),
        )
        .await
        .expect("routes");
    let _: Value = admin
        .put(
            "/api/v1/keypools/provider-custom/a/strategy",
            &json!({"strategy": "failover"}),
        )
        .await
        .expect("strategy");
    pool_key(&admin, "provider-custom", "a", "sk-a-primary", 1).await;
    pool_key(&admin, "provider-custom", "a", "sk-a-backup", 2).await;
    pool_key(&admin, "provider-custom", "b", "sk-b-only", 1).await;
    let key = api_key(&admin, None).await;
    let url = format!("{}/v1/chat/completions", d.inference_url());
    let body = json!({"model": "m"});

    up.once(
        "POST",
        "/a/v1/chat/completions",
        Reply::json(
            429,
            &json!({"error": {"code": "insufficient_quota", "message": "quota exceeded"}}),
        )
        .header("retry-after", "60"),
    );
    up.once(
        "POST",
        "/a/v1/chat/completions",
        Reply::json(200, &json!({"src": "a"})),
    );
    let r = post(&url, &key, &body).await;
    assert_eq!(r.status(), 200);
    assert_eq!(
        r.json_bytes().await["src"],
        "a",
        "主 Key 额度耗尽时即时同池轮换"
    );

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

    for _ in 0..2 {
        up.once(
            "POST",
            "/b/v1/chat/completions",
            Reply::json(429, &json!({"error": "rate"})).header("retry-after", "1"),
        );
    }
    let r = post(&url, &key, &body).await;
    assert_eq!(r.status(), 429, "全部候选限流时如实返回 429");
    let pools_after = admin.keypools().await.expect("pools after transient 429");
    let b = pools_after.iter().find(|p| p.pool == "b").expect("pool b");
    assert_eq!(
        b.keys[0].health, "healthy",
        "瞬态 RPM/TPM 429 不得将健康密钥拉入冷却"
    );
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
        let mut r = Reply::sse(
            &[&json!({"jsonrpc": "2.0", "id": id, "result": result}).to_string()],
            Duration::ZERO,
        );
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

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_gateway_004_websearch_as_mcp_tools() {
    let up = Upstream::start().await;
    let home = tempfile::tempdir().expect("home");
    let d = start(home.path(), &["core/mcp-hub", "tools/web-search"]);
    let admin = d.admin_client();
    activate(&admin, "mcp-hub").await;
    activate(&admin, "tools-web-search").await;
    grant_local(&admin, "tools-web-search").await;
    let base = up.base_url();
    admin
        .put_settings(
            "tools-web-search",
            "default",
            &json!({
                "sources": [
                    {"id": "tavily", "kind": "tavily", "base_url": format!("{base}/tv")},
                    {"id": "searx", "kind": "searxng", "base_url": format!("{base}/sx")}
                ]
            }),
        )
        .await
        .expect("tools-web-search settings");
    admin
        .put_settings(
            "mcp-hub",
            "default",
            &json!({
                "assignments": [
                    {"id": "tool:tools-web-search::web_search", "targets": {"mode": "specific", "agents": ["claude"]}, "load_mode": "static"},
                    {"id": "tool:tools-web-search::fetch", "targets": {"mode": "specific", "agents": ["claude"]}, "load_mode": "static"}
                ]
            }),
        )
        .await
        .expect("mcp-hub settings");
    pool_key(&admin, "tools-web-search", "tavily", "tvly-111", 0).await;
    pool_key(&admin, "tools-web-search", "tavily", "tvly-222", 0).await;
    let claude = api_key(&admin, Some("claude")).await;
    let codex = api_key(&admin, Some("codex")).await;
    let global = api_key(&admin, None).await;
    let inf = d.inference_url();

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

    up.once(
        "POST",
        "/tv/search",
        Reply::json(
            429,
            &json!({"error": {"code": "insufficient_quota", "message": "quota exceeded"}}),
        )
        .header("retry-after", "30"),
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

    for bad in [
        "http://127.0.0.1:8080/admin",
        "http://169.254.169.254/latest",
        "file:///etc/passwd",
    ] {
        let (err, text) = call("fetch", json!({"url": bad})).await;
        assert!(err, "{bad}: {text}");
    }
    assert_eq!(up.hits("/tv/extract").len(), 1, "被拒的目标不得转交服务商");

    let sx_before = up.hits("/sx/search").len();
    up.once(
        "POST",
        "/tv/search",
        Reply::json(400, &json!({"error": "bad"})),
    );
    let (err, text) = call("web_search", json!({"query": "bad"})).await;
    assert!(err && text.contains("400"), "{text}");
    assert_eq!(up.hits("/sx/search").len(), sx_before, "400 不换源");

    up.once("POST", "/tv/search", Reply::json(503, &json!({})));
    up.once("GET", "/sx/search", Reply::json(503, &json!({})));
    let (err, text) = call("web_search", json!({"query": "down"})).await;
    assert!(err, "{text}");
    assert!(text.contains("tavily") && text.contains("searx"), "{text}");
    assert!(!text.contains("tvly-"), "错误信息不得泄露 Key：{text}");
}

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
        .put_settings(
            "mcp-hub",
            "default",
            &json!({
                "servers": [{"id": "docs", "url": format!("{base}/docs")}, {"id": "lab", "label": "Lab", "url": format!("{base}/lab")}],
                "assignments": [{"id": "lab", "targets": {"mode": "specific", "agents": ["claude"]}, "load_mode": "dynamic"}]
            }),
        )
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
    let called = rpc(
        &inf,
        &claude,
        "tools/call",
        json!({"name": "zenpie_call_tool", "arguments": {"name": "lab__run", "arguments": {"n": 3}}}),
    )
    .await;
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

    admin
        .put_settings(
            "mcp-hub",
            "default",
            &json!({
                "servers": [{"id": "docs", "url": format!("{base}/docs")}, {"id": "lab", "url": format!("{base}/lab")}],
                "assignments": [{"id": "lab", "targets": {"mode": "specific", "agents": ["claude"]}, "load_mode": "static"}]
            }),
        )
        .await
        .expect("settings");
    assert_eq!(
        tool_names(&rpc(&inf, &claude, "tools/list", json!({})).await),
        ["docs__search", "lab__run"]
    );
}
