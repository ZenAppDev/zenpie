//! 推理面（`127.0.0.1:3625`）：`/v1/*` 模型代理与 `/mcp` 聚合（§6、§1.2）。
//!
//! **模型代理**：API Key 鉴权（可绑定 Agent 与模型白名单）→ `router.select-candidates` 给出候选
//! → 依次调用 `provider.call`，`429` / `5xx` / 超时 / 额度耗尽时跨源回退到下一个候选（单源多 Key
//! 冷却由 provider 插件经宿主 KeyPool 回报完成）→ 上游响应体以 `BodyHandle` 直通流式转发。
//! 同协议直通：`/v1/chat/completions`（OpenAI 兼容）与 `/v1/messages`（Anthropic）各自路由到声明了该协议的候选。
//!
//! **`/mcp`**（MCP Streamable HTTP 的 JSON 响应子集）：目录来自独占 `mcp` 插件的 `discover-catalog`，
//! 再叠加独占 `websearch` 插件暴露的 `web_search` / `fetch`。条目按调用方 Agent 过滤（`Assignment`）；
//! `static` 条目直出完整 Schema，`dynamic` 条目只经 `zenpie_find_tools` 检索命中后才展开，调用前不懒启。

use std::sync::Arc;
use std::time::Duration;

use axum::body::{Body as AxumBody, Bytes};
use axum::extract::{DefaultBodyLimit, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::Engine as _;
use serde_json::{Value, json};
use zenpie_core::crypto::verify_secret;
use zenpie_decl::{Assignment, LoadMode, assignments_of};
use zenpie_host::Slot;
use zenpie_host::bus::{CallContext, ErrorCode, PluginError};
use zenpie_host::wasm::{Body, unwrap_result};

use super::Shared;

/// 单次模型请求的宿主侧总预算。
const REQUEST_BUDGET: Duration = Duration::from_secs(600);
/// 控制面（路由、目录、工具调用）预算。
const CONTROL_BUDGET: Duration = Duration::from_secs(60);

pub(crate) fn router(shared: Arc<Shared>) -> Router {
    Router::new()
        .route("/healthz", get(|| async { Json(json!({"ok": true})) }))
        .route("/v1/models", get(models))
        .route("/v1/chat/completions", post(chat_completions))
        .route("/v1/messages", post(messages))
        .route("/mcp", post(mcp))
        .layer(DefaultBodyLimit::max(16 << 20))
        .with_state(shared)
}

/// 已鉴权的调用方。
#[derive(Debug, Clone)]
pub(crate) struct Caller {
    pub(crate) key_id: String,
    pub(crate) agent: Option<String>,
    pub(crate) models: Vec<String>,
}

fn error(status: StatusCode, code: &str, message: impl Into<String>) -> Response {
    (
        status,
        Json(json!({"error": {"type": code, "code": code, "message": message.into()}})),
    )
        .into_response()
}

pub(crate) fn authenticate(s: &Shared, headers: &HeaderMap) -> Result<Caller, Response> {
    let bearer = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .or_else(|| headers.get("x-api-key").and_then(|v| v.to_str().ok()));
    let Some(presented) = bearer else {
        return Err(error(
            StatusCode::UNAUTHORIZED,
            "unauthorized",
            "缺少 API Key",
        ));
    };
    let cfg = s
        .config
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    cfg.api_keys
        .iter()
        .find(|k| verify_secret(presented.trim(), &k.sha256))
        .map(|k| Caller {
            key_id: k.id.clone(),
            agent: k.agent.clone(),
            models: k.models.clone(),
        })
        .ok_or_else(|| error(StatusCode::UNAUTHORIZED, "unauthorized", "API Key 无效"))
}

/// router 返回的一个候选。
#[derive(Debug, Clone, serde::Deserialize)]
struct RouteCandidate {
    plugin: String,
    provider: String,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    pool: Option<String>,
}

async fn ask_router(s: &Shared, ctx: Value) -> Result<Value, PluginError> {
    let payload = serde_json::to_vec(&json!({"route-ctx": ctx})).unwrap_or_default();
    let out = s
        .bus
        .invoke(
            &CallContext::host().with_budget(CONTROL_BUDGET),
            Slot::Router,
            "select-candidates",
            &payload,
        )
        .await
        .map_err(|e| e.into_plugin_error())?;
    serde_json::from_slice(&out)
        .map_err(|e| PluginError::internal(format!("router 返回值不是 JSON：{e}")))
}

async fn models(State(s): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    let caller = match authenticate(&s, &headers) {
        Ok(c) => c,
        Err(r) => return r,
    };
    match ask_router(&s, json!({"op": "list-models", "agent": caller.agent})).await {
        Ok(Value::Array(items)) => {
            let data: Vec<Value> = items
                .iter()
                .filter_map(|m| m.get("id").and_then(Value::as_str).or_else(|| m.as_str()))
                .filter(|id| caller.models.is_empty() || caller.models.iter().any(|m| m == id))
                .map(|id| json!({"id": id, "object": "model", "owned_by": "zenpie"}))
                .collect();
            Json(json!({"object": "list", "data": data})).into_response()
        }
        Ok(_) => Json(json!({"object": "list", "data": []})).into_response(),
        Err(e) => plugin_error_response(&e),
    }
}

fn plugin_error_response(e: &PluginError) -> Response {
    let status = match e.code {
        ErrorCode::QuotaExhausted => StatusCode::TOO_MANY_REQUESTS,
        ErrorCode::Unauthorized | ErrorCode::NeedsReauth | ErrorCode::AuthExpired => {
            StatusCode::BAD_GATEWAY
        }
        ErrorCode::InvalidInput => StatusCode::BAD_REQUEST,
        ErrorCode::Timeout => StatusCode::GATEWAY_TIMEOUT,
        ErrorCode::Unsupported => StatusCode::SERVICE_UNAVAILABLE,
        ErrorCode::CapabilityDenied => StatusCode::FORBIDDEN,
        _ => StatusCode::BAD_GATEWAY,
    };
    let mut resp = error(status, e.code.as_wit(), e.message.clone());
    if let Some(ms) = e.retry_after_ms
        && let Ok(v) = HeaderValue::from_str(&ms.div_ceil(1000).to_string())
    {
        resp.headers_mut().insert("retry-after", v);
    }
    resp
}

async fn chat_completions(
    State(s): State<Arc<Shared>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    proxy(s, headers, body, "openai", "/v1/chat/completions").await
}

async fn messages(State(s): State<Arc<Shared>>, headers: HeaderMap, body: Bytes) -> Response {
    proxy(s, headers, body, "anthropic", "/v1/messages").await
}

/// 透传给 provider 的客户端请求头（其余如 Authorization 由插件按 KeyPool 自行设置）。
const FORWARD_HEADERS: &[&str] = &[
    "content-type",
    "accept",
    "anthropic-version",
    "anthropic-beta",
    "openai-beta",
];

/// 不回传给客户端的上游响应头（逐跳与长度类由 axum 重新计算）。
const DROP_RESPONSE_HEADERS: &[&str] = &[
    "content-length",
    "transfer-encoding",
    "connection",
    "keep-alive",
    "set-cookie",
];

fn b64(v: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(v)
}

fn retryable(code: ErrorCode) -> bool {
    matches!(
        code,
        ErrorCode::QuotaExhausted
            | ErrorCode::Timeout
            | ErrorCode::DeviceUnavailable
            | ErrorCode::Internal
            | ErrorCode::Refused
            | ErrorCode::Unauthorized
            | ErrorCode::NeedsReauth
            | ErrorCode::AuthExpired
    )
}

async fn report_outcome(s: &Shared, candidate: &RouteCandidate, ok: bool, detail: &str) {
    let payload = json!({"outcome": {
        "plugin": candidate.plugin, "provider": candidate.provider, "model": candidate.model,
        "ok": ok, "detail": detail,
    }});
    let _ = s
        .bus
        .invoke(
            &CallContext::host().with_budget(Duration::from_secs(5)),
            Slot::Router,
            "on-outcome",
            &serde_json::to_vec(&payload).unwrap_or_default(),
        )
        .await;
}

async fn proxy(
    s: Arc<Shared>,
    headers: HeaderMap,
    body: Bytes,
    protocol: &str,
    path: &str,
) -> Response {
    let caller = match authenticate(&s, &headers) {
        Ok(c) => c,
        Err(r) => return r,
    };
    let mut request: Value = match serde_json::from_slice(&body) {
        Ok(v @ Value::Object(_)) => v,
        _ => {
            return error(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "请求体必须是 JSON 对象",
            );
        }
    };
    let model = request
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    if !caller.models.is_empty() && !caller.models.iter().any(|m| m == &model) {
        return error(
            StatusCode::FORBIDDEN,
            "model_not_allowed",
            format!("该 API Key 不允许使用模型 {model}"),
        );
    }
    let stream = request
        .get("stream")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    tracing::debug!(key = %caller.key_id, agent = ?caller.agent, %model, %protocol, "模型请求");
    let route_ctx = json!({"op": "route", "model": model, "protocol": protocol, "agent": caller.agent, "stream": stream});
    let candidates: Vec<RouteCandidate> = match ask_router(&s, route_ctx).await {
        Ok(v) => serde_json::from_value(v).unwrap_or_default(),
        Err(e) => return plugin_error_response(&e),
    };
    if candidates.is_empty() {
        return error(
            StatusCode::NOT_FOUND,
            "model_not_found",
            format!("没有可用路由：{model}"),
        );
    }
    let forward: Vec<Value> = FORWARD_HEADERS
        .iter()
        .filter_map(|name| {
            headers
                .get(*name)
                .map(|v| json!({"name": name, "value": b64(v.as_bytes())}))
        })
        .collect();

    let ctx = CallContext::host().with_budget(REQUEST_BUDGET);
    let mut last: Option<Response> = None;
    let total = candidates.len();
    for (i, candidate) in candidates.iter().enumerate() {
        let has_next = i + 1 < total;
        if let Some(upstream_model) = &candidate.model {
            request["model"] = Value::String(upstream_model.clone());
        }
        let plugin = match s.loader.plugin(&candidate.plugin).await {
            Ok(p) => p,
            Err(e) => {
                last = Some(error(
                    StatusCode::BAD_GATEWAY,
                    "provider_unavailable",
                    e.to_string(),
                ));
                continue;
            }
        };
        let req_body = Body::from_bytes(serde_json::to_vec(&request).unwrap_or_default());
        let pool = candidate
            .pool
            .clone()
            .unwrap_or_else(|| candidate.provider.clone());
        let headers_json = forward.clone();
        let provider = candidate.provider.clone();
        let call = plugin
            .call_with_bodies(&ctx, "provider", "call", vec![req_body], move |h| {
                serde_json::to_vec(&json!({
                    "provider-id": provider,
                    "cred": {"pool": pool},
                    "req": {"method": "POST", "url": path, "headers": headers_json, "body": h[0], "timeout-ms": 600_000},
                }))
                .unwrap_or_default()
            })
            .await;
        let out = match call {
            Ok(out) => out,
            Err(e) => {
                report_outcome(&s, candidate, false, &e.to_string()).await;
                last = Some(plugin_error_response(&e.into_plugin_error()));
                continue;
            }
        };
        let resp = match unwrap_result(out.value.clone().unwrap_or(Value::Null)) {
            Ok(r) => r,
            Err(e) => {
                report_outcome(&s, candidate, false, e.code.as_wit()).await;
                let retry = retryable(e.code);
                last = Some(plugin_error_response(&e));
                if retry {
                    continue;
                }
                break;
            }
        };
        let status = resp.get("status").and_then(Value::as_u64).unwrap_or(502) as u16;
        // 429 / 5xx / 凭证失效（401、403）都是「这个候选现在不可用」，换下一个候选；
        // 其余 4xx 是请求本身的问题，原样返回给客户端
        if (status == 429 || status == 401 || status == 403 || status >= 500) && has_next {
            report_outcome(&s, candidate, false, &format!("status {status}")).await;
            continue;
        }
        report_outcome(&s, candidate, status < 400, &format!("status {status}")).await;
        let handle = resp.get("body").and_then(Value::as_u64).unwrap_or(0) as u32;
        let upstream = out.take_body(handle).unwrap_or_else(Body::empty);
        let mut response = Response::builder()
            .status(StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_GATEWAY));
        if let Some(list) = resp.get("headers").and_then(Value::as_array) {
            for h in list {
                let (Some(name), Some(value)) = (
                    h.get("name").and_then(Value::as_str),
                    h.get("value").and_then(Value::as_str),
                ) else {
                    continue;
                };
                let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(value) else {
                    continue;
                };
                if DROP_RESPONSE_HEADERS
                    .iter()
                    .any(|d| d.eq_ignore_ascii_case(name))
                {
                    continue;
                }
                if let (Ok(n), Ok(v)) = (
                    HeaderName::from_bytes(name.as_bytes()),
                    HeaderValue::from_bytes(&bytes),
                ) {
                    response = response.header(n, v);
                }
            }
        }
        let stream = futures_util::stream::unfold((upstream, out), |(mut body, out)| async move {
            match body.next_chunk().await {
                Some(Ok(chunk)) => Some((Ok::<_, std::io::Error>(chunk), (body, out))),
                Some(Err(e)) => Some((Err(std::io::Error::other(e.message)), (body, out))),
                None => None,
            }
        });
        return response
            .body(AxumBody::from_stream(stream))
            .unwrap_or_else(|_| {
                error(StatusCode::BAD_GATEWAY, "bad_upstream", "上游响应头不合法")
            });
    }
    last.unwrap_or_else(|| {
        error(
            StatusCode::BAD_GATEWAY,
            "all_candidates_failed",
            "全部候选均失败",
        )
    })
}

// ------------------------------------------------------------------ /mcp

/// 目录中的一个工具。
#[derive(Debug, Clone)]
struct CatalogEntry {
    id: String,
    name: String,
    description: String,
    load_mode: LoadMode,
    schema: Option<Value>,
    source: ToolSource,
    /// mcp-hub 对尚未展开的动态服务返回的占位（只表示「有可检索的工具」）。
    placeholder: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ToolSource {
    Mcp,
    WebSearch,
    WebFetch,
}

fn rpc_ok(id: &Value, result: Value) -> Response {
    Json(json!({"jsonrpc": "2.0", "id": id, "result": result})).into_response()
}

fn rpc_err(id: &Value, code: i64, message: impl Into<String>) -> Response {
    Json(json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message.into()}}))
        .into_response()
}

fn websearch_exposure(s: &Shared, agent: Option<&str>) -> Option<Assignment> {
    let active = s.bus.active(Slot::Websearch)?;
    let settings = s.config().settings(&active.plugin_id, "default");
    match assignments_of(&settings)
        .into_iter()
        .find(|a| a.id == "web_search")
    {
        Some(a) => a.visible_to(agent).then_some(a),
        // 未配置时按「全局默认、静态常驻」暴露（界面上即「全局默认」）
        None => Some(Assignment {
            id: "web_search".into(),
            label: "Web Search".into(),
            enabled: true,
            targets: zenpie_decl::Targets::Global,
            load_mode: LoadMode::Static,
        }),
    }
}

/// 工具目录。`include_dynamic` 为假时动态服务只给占位、不连接上游（命中才展开）。
async fn catalog(
    s: &Shared,
    agent: Option<&str>,
    include_dynamic: bool,
) -> Result<Vec<CatalogEntry>, PluginError> {
    let mut out = Vec::new();
    if s.bus.active(Slot::Mcp).is_some() {
        let payload = serde_json::to_vec(
            &json!({"ctx": {"agent": agent, "include_dynamic": include_dynamic}}),
        )
        .unwrap_or_default();
        let v = s
            .bus
            .invoke(
                &CallContext::host().with_budget(CONTROL_BUDGET),
                Slot::Mcp,
                "discover-catalog",
                &payload,
            )
            .await
            .map_err(|e| e.into_plugin_error())?;
        let items: Value = serde_json::from_slice(&v).unwrap_or(Value::Null);
        for t in items.as_array().cloned().unwrap_or_default() {
            let Some(id) = t.get("id").and_then(Value::as_str) else {
                continue;
            };
            out.push(CatalogEntry {
                id: id.to_string(),
                name: t
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or(id)
                    .to_string(),
                description: t
                    .get("description")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                load_mode: serde_json::from_value(
                    t.get("load_mode").cloned().unwrap_or(Value::Null),
                )
                .unwrap_or_default(),
                schema: t.get("input_schema").cloned().filter(|v| !v.is_null()),
                source: ToolSource::Mcp,
                placeholder: t
                    .get("placeholder")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
            });
        }
    }
    if let Some(exposure) = websearch_exposure(s, agent) {
        out.push(CatalogEntry {
            id: "web_search".into(),
            name: "web_search".into(),
            description: "Search the web and return ranked results.".into(),
            load_mode: exposure.load_mode,
            schema: Some(json!({"type": "object", "properties": {
                "query": {"type": "string"}, "max_results": {"type": "integer", "minimum": 1, "maximum": 20}
            }, "required": ["query"]})),
            source: ToolSource::WebSearch,
            placeholder: false,
        });
        out.push(CatalogEntry {
            id: "fetch".into(),
            name: "fetch".into(),
            description: "Fetch a web page and return readable text.".into(),
            load_mode: exposure.load_mode,
            schema: Some(json!({"type": "object", "properties": {"url": {"type": "string"}}, "required": ["url"]})),
            source: ToolSource::WebFetch,
            placeholder: false,
        });
    }
    Ok(out)
}

async fn tool_schema(s: &Shared, agent: Option<&str>, entry: &CatalogEntry) -> Value {
    if let Some(schema) = &entry.schema {
        return schema.clone();
    }
    let payload = serde_json::to_vec(&json!({"ctx": {"agent": agent}, "tool-id": entry.id}))
        .unwrap_or_default();
    s.bus
        .invoke(
            &CallContext::host().with_budget(CONTROL_BUDGET),
            Slot::Mcp,
            "load-tool-schema",
            &payload,
        )
        .await
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_else(|| json!({"type": "object"}))
}

fn tool_json(entry: &CatalogEntry, schema: Value) -> Value {
    json!({"name": entry.name, "description": entry.description, "inputSchema": schema})
}

fn meta_tools() -> Vec<Value> {
    vec![
        json!({"name": "zenpie_find_tools", "description": "Search the progressively-loaded tool catalog. Returns matching tools with their input schemas.",
               "inputSchema": {"type": "object", "properties": {"query": {"type": "string"}}, "required": ["query"]}}),
        json!({"name": "zenpie_call_tool", "description": "Call a tool found via zenpie_find_tools.",
               "inputSchema": {"type": "object", "properties": {"name": {"type": "string"}, "arguments": {"type": "object"}}, "required": ["name"]}}),
    ]
}

fn text_result(v: &Value, is_error: bool) -> Value {
    json!({"content": [{"type": "text", "text": if let Some(s) = v.as_str() { s.to_string() } else { v.to_string() }}], "isError": is_error})
}

async fn call_tool(s: &Shared, agent: Option<&str>, entry: &CatalogEntry, args: Value) -> Value {
    let ctx = CallContext::host().with_budget(CONTROL_BUDGET);
    let (slot, method, payload) = match entry.source {
        ToolSource::Mcp => (
            Slot::Mcp,
            "call-tool",
            json!({"ctx": {"agent": agent}, "tool-id": entry.id, "args": args}),
        ),
        ToolSource::WebSearch => (Slot::Websearch, "search", json!({"query": args})),
        ToolSource::WebFetch => (Slot::Websearch, "fetch", json!({"req": args})),
    };
    match s
        .bus
        .invoke(
            &ctx,
            slot,
            method,
            &serde_json::to_vec(&payload).unwrap_or_default(),
        )
        .await
    {
        Ok(bytes) => {
            let v: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
            if entry.source == ToolSource::Mcp && v.get("content").is_some() {
                v
            } else {
                text_result(&v, false)
            }
        }
        Err(e) => {
            let e = e.into_plugin_error();
            text_result(&json!(format!("[{}] {}", e.code.as_wit(), e.message)), true)
        }
    }
}

async fn mcp(State(s): State<Arc<Shared>>, headers: HeaderMap, Json(req): Json<Value>) -> Response {
    let caller = match authenticate(&s, &headers) {
        Ok(c) => c,
        Err(r) => return r,
    };
    let agent = caller.agent.as_deref();
    let id = req.get("id").cloned().unwrap_or(Value::Null);
    let method = req
        .get("method")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let params = req.get("params").cloned().unwrap_or(Value::Null);
    match method {
        "initialize" => rpc_ok(
            &id,
            json!({
                "protocolVersion": params.get("protocolVersion").and_then(Value::as_str).unwrap_or("2025-06-18"),
                "capabilities": {"tools": {"listChanged": false}},
                "serverInfo": {"name": "zenpie", "version": env!("CARGO_PKG_VERSION")},
            }),
        ),
        m if m.starts_with("notifications/") => StatusCode::ACCEPTED.into_response(),
        "ping" => rpc_ok(&id, json!({})),
        "tools/list" => match catalog(&s, agent, false).await {
            Ok(entries) => {
                let mut tools = Vec::new();
                let mut any_dynamic = false;
                for e in &entries {
                    match e.load_mode {
                        LoadMode::Dynamic => any_dynamic = true,
                        _ => tools.push(tool_json(e, tool_schema(&s, agent, e).await)),
                    }
                }
                if any_dynamic {
                    tools.extend(meta_tools());
                }
                rpc_ok(&id, json!({"tools": tools}))
            }
            Err(e) => rpc_err(&id, -32603, e.to_string()),
        },
        "tools/call" => {
            let name = params
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let args = params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            // 检索与调用才展开动态服务（会连接其上游）；占位条目本身不可调用
            let entries: Vec<CatalogEntry> = match catalog(&s, agent, true).await {
                Ok(e) => e.into_iter().filter(|e| !e.placeholder).collect(),
                Err(e) => return rpc_err(&id, -32603, e.to_string()),
            };
            if name == "zenpie_find_tools" {
                let q = args
                    .get("query")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_lowercase();
                let mut hits = Vec::new();
                for e in entries.iter().filter(|e| e.load_mode == LoadMode::Dynamic) {
                    if q.is_empty()
                        || e.name.to_lowercase().contains(&q)
                        || e.description.to_lowercase().contains(&q)
                    {
                        hits.push(tool_json(e, tool_schema(&s, agent, e).await));
                    }
                }
                return rpc_ok(&id, text_result(&json!({"tools": hits}), false));
            }
            let (target, args) = if name == "zenpie_call_tool" {
                (
                    args.get("name")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string(),
                    args.get("arguments").cloned().unwrap_or_else(|| json!({})),
                )
            } else {
                (name, args)
            };
            match entries.iter().find(|e| e.name == target) {
                Some(entry) => rpc_ok(&id, call_tool(&s, agent, entry, args).await),
                // 不可见与不存在不区分，避免向未授权 Agent 泄露工具是否存在
                None => rpc_err(&id, -32602, format!("未知工具 {target}")),
            }
        }
        other => rpc_err(&id, -32601, format!("不支持的方法 {other}")),
    }
}
