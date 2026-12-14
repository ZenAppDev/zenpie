//! Gemini 原生协议端到端验收：非流式 + 工具调用/Thinking + SSE 流式 + 分块 JSON 流式 + 斜杠模型名 + 故障回退 + 错误映射 + `/v1beta/models` + 三协议原生 `User-Agent` 透传。

use std::time::Duration;

use serde_json::{Value, json};
use zenpie_e2e::daemon::http_client;
use zenpie_e2e::upstream::{Reply, Upstream};

use crate::{JsonBytes, activate, api_key, grant_local, pool_key, post, start};

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_gateway_gemini_protocol_streaming_failover_and_native_headers() {
    let up = Upstream::start().await;
    let home = tempfile::tempdir().expect("home");
    let d = start(
        home.path(),
        &[
            "core/router-core",
            "core/protocol-bridge",
            "providers/custom",
            "observers/usage",
        ],
    );
    let admin = d.admin_client();
    activate(&admin, "router-core").await;
    activate(&admin, "provider-custom").await;
    activate(&admin, "observer-usage").await;
    grant_local(&admin, "provider-custom").await;
    let base = up.base_url();

    admin
        .put_settings(
            "provider-custom",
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
                    {"plugin": "provider-custom", "provider": "openai", "model": "gpt-4o-mini"}
                ]},
                {"name": "claude", "candidates": [
                    {"plugin": "provider-custom", "provider": "claude", "model": "claude-sonnet-4-5", "protocol": "anthropic"}
                ]},
                {"name": "gemini-pro", "strategy": "failover", "candidates": [
                    {"plugin": "provider-custom", "provider": "gemini", "model": "gemini-2.5-pro", "protocol": "gemini"},
                    {"plugin": "provider-custom", "provider": "gemini-backup", "model": "gemini-2.5-flash", "protocol": "gemini"}
                ]},
                {"name": "google/gemini-2.5-pro", "candidates": [
                    {"plugin": "provider-custom", "provider": "gemini", "model": "google/gemini-2.5-pro", "protocols": ["gemini", "openai"]}
                ]}
            ]}),
        )
        .await
        .expect("router settings");

    pool_key(&admin, "provider-custom", "openai", "sk-oa-1", 0).await;
    pool_key(&admin, "provider-custom", "claude", "sk-an-1", 0).await;
    pool_key(&admin, "provider-custom", "gemini", "AIza-primary-1", 0).await;
    pool_key(
        &admin,
        "provider-custom",
        "gemini-backup",
        "AIza-backup-2",
        0,
    )
    .await;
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
        "provider-custom 原生 Gemini 走 x-goog-api-key 而非 Bearer"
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
    let mut traces = Vec::new();
    for _ in 0..80 {
        traces = admin.requests(None, 5).await.expect("traces");
        if !traces.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(!traces.is_empty(), "expected gemini trace");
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

    // 6. GET /v1beta/models（先验证未激活 protocol-bridge 时仅列原生 Gemini 路由，激活后列出 4x4 可互转路由）与 /v1/federation/catalog
    let gm_models_native = http_client()
        .get(format!("{inf}/v1beta/models"))
        .header("x-goog-api-key", &key)
        .send()
        .await
        .expect("gm models native")
        .json_bytes()
        .await;
    let gm_native_names: Vec<&str> = gm_models_native["models"]
        .as_array()
        .expect("models native")
        .iter()
        .filter_map(|m| m["name"].as_str())
        .collect();
    assert_eq!(
        gm_native_names,
        ["models/gemini-pro", "models/google/gemini-2.5-pro"],
        "未激活 protocol-bridge 时 /v1beta/models 仅列原生 Gemini 路由：{gm_models_native}"
    );

    activate(&admin, "protocol-bridge").await;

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
        [
            "models/gpt",
            "models/claude",
            "models/gemini-pro",
            "models/google/gemini-2.5-pro",
        ],
        "GET /v1beta/models 列出原生支持或可经 4x4 协议互转的对话路由：{gm_models}"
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
    let oa_hit = up
        .hits("/oa/v1/chat/completions")
        .into_iter()
        .last()
        .expect("oa hit");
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
