//! 推理面（`127.0.0.1:3625`）：`/v1/*`、`/v1beta/*` 模型代理与 `/mcp` 聚合（§6、§1.2）。
//!
//! **模型代理**：API Key 鉴权（支持 `Authorization: Bearer`、`x-api-key`、`x-goog-api-key` 及 Gemini `?key=`，
//! 可绑定 Agent 与模型白名单）→ `router.select-candidates` 给出候选
//! → 依次调用 `provider.call`，`429` / `5xx` / 超时 / 额度耗尽时跨源回退到下一个候选（单源多 Key
//! 冷却由 provider 插件经宿主 KeyPool 回报完成）→ 上游响应体以 `BodyHandle` 直通流式转发。
//! 同协议直通：`/v1/chat/completions`（OpenAI 兼容）、`/v1/messages`（Anthropic）与
//! `/v1beta/models/{model}:generateContent` / `:streamGenerateContent`（含 `/v1/models/...`、
//! `/v1{,beta}/publishers/{publisher}/models/...` 别名，Gemini 原生协议）各自路由到声明了该协议的候选。
//!
//! **`/mcp`**（MCP Streamable HTTP 的 JSON 响应子集）：目录与调用唯一来自独占 `mcp` 插件
//! （`discover-catalog` / `load-tool-schema` / `call-tool`）；联网搜索 `web_search` / `fetch` 也是其中的
//! 普通 MCP 工具（07-websearch.md），网关不设旁路。条目已由插件按调用方 Agent 过滤（`Assignment`）；
//! `static` 条目直出完整 Schema，`dynamic` 条目只经 `zenpie_find_tools` 检索命中后才展开，调用前不懒启。
//!
//! **联邦（08-multi-instance-federation.md）**：模型候选可为单跳 Peer（`target = "peer"`）；对等节点导出的自有
//! MCP 工具经 `discover-catalog` 的 `ctx.peers` 交给独占 `mcp` 插件按三维矩阵过滤（§5.1，宿主不自行聚合），
//! 命中的 Peer 工具由宿主单跳转发。每次推理与工具调用都留下一条 [`RequestTrace`](zenpie_api::RequestTrace)（§6.2）。

mod auth;
mod catalog;
mod dispatch;
mod dispatch_peer;
mod dispatch_provider;
mod dispatch_provider_prep;
mod mcp;
mod reasoning;
mod route_resolve;
mod telemetry;
#[cfg(test)]
mod tests_core;
#[cfg(test)]
mod tests_decision;
#[cfg(test)]
mod tests_passthrough;
#[cfg(test)]
mod tests_reasoning;
#[cfg(test)]
mod tests_tools_limits;
mod web_search;

use std::sync::Arc;
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Path as UrlPath, RawQuery, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{Value, json};
use zenpie_api::paths;

pub(crate) use self::auth::Caller;
use self::auth::{attach_request_id, authenticate_for, check_federation_headers_for, error_for};
use self::catalog::{federation_catalog, gemini_models, models};
use self::dispatch::proxy;
use self::mcp::mcp;
use super::Shared;

/// 单次模型请求的宿主侧总预算。
pub(crate) const REQUEST_BUDGET: Duration = Duration::from_secs(600);
/// 控制面（路由、目录、工具调用）预算。
pub(crate) const CONTROL_BUDGET: Duration = Duration::from_secs(60);

/// 推理面支持的原生模型协议（对话生成协议支持经独占 `protocol` 槽位按需互转；非对话透传协议严格同协议直通）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InferenceProtocol {
    OpenAiChat,
    OpenAiResponses,
    Anthropic,
    Gemini,
    Embeddings,
    Rerank,
    SystemOne,
}

impl InferenceProtocol {
    /// 规范协议标识（14-protocol-translation.md §2.1–§2.2）。
    fn as_str(self) -> &'static str {
        match self {
            Self::OpenAiChat => "openai_chat",
            Self::OpenAiResponses => "openai_responses",
            Self::Anthropic => "anthropic",
            Self::Gemini => "gemini",
            Self::Embeddings => "embeddings",
            Self::Rerank => "rerank",
            Self::SystemOne => "systemone",
        }
    }

    /// 兼容旧版 `router-core v0.1.x` 的 `route_ctx.protocol` 标识（新版同时读取 `canonical_protocol`）。
    fn router_compat_str(self) -> &'static str {
        match self {
            Self::OpenAiChat => "openai",
            Self::OpenAiResponses => "openai_responses",
            Self::Anthropic => "anthropic",
            Self::Gemini => "gemini",
            Self::Embeddings => "embeddings",
            Self::Rerank => "rerank",
            Self::SystemOne => "systemone",
        }
    }

    /// 是否属于严格限制同协议直通的非对话协议（`PASSTHROUGH_PROTOCOLS`）。
    fn is_passthrough(self) -> bool {
        matches!(self, Self::Embeddings | Self::Rerank | Self::SystemOne)
    }
}

/// 解析后的 Gemini 推理目标（模型名与动作来自 URL 路径而非 JSON 请求体）。
#[derive(Debug, Clone, PartialEq, Eq)]
struct GeminiTarget {
    /// 逻辑模型名（可含 `/`，如 `google/gemini-2.5-pro` 或联邦 `<peer_id>/<model>`）。
    model: String,
    /// 动作名：`generateContent` 或 `streamGenerateContent`。
    action: &'static str,
    /// 剥离 `key` 鉴权参数后的查询串（如 `alt=sse`）。
    query: Option<String>,
    /// 从 `?key=...` 提取的网关 API Key（仅用于入站鉴权，绝不转发或落日志）。
    query_api_key: Option<String>,
}

impl GeminiTarget {
    fn is_stream(&self) -> bool {
        self.action == "streamGenerateContent"
    }

    /// 构造发往 provider 插件、中间件或对等节点的规范路径（不含 `key` 参数）。
    fn canonical_path(&self, model: &str) -> String {
        gemini_canonical_path(model, self.action, self.query.as_deref())
    }
}

fn gemini_canonical_path(model: &str, action: &str, query: Option<&str>) -> String {
    match query {
        Some(q) if !q.is_empty() => format!("/v1beta/models/{model}:{action}?{q}"),
        _ => format!("/v1beta/models/{model}:{action}"),
    }
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn percent_decode_utf8(input: &str) -> Result<String, &'static str> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return Err("URL 百分号编码不完整");
            }
            let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) else {
                return Err("URL 百分号编码含非法十六进制字符");
            };
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).map_err(|_| "URL 解码结果不是合法 UTF-8")
}

fn validate_gemini_segment(seg: &str) -> Result<(), &'static str> {
    if seg.is_empty() || seg == "." || seg == ".." {
        return Err("模型路径段不能为空或包含 . / ..");
    }
    if seg.bytes().any(|b| {
        b < 0x20
            || b == 0x7f
            || b.is_ascii_whitespace()
            || matches!(b, b'/' | b'\\' | b'?' | b'#' | b':')
    }) {
        return Err("模型路径段包含非法字符");
    }
    Ok(())
}

/// 校验 Gemini 模型标识（允许用 `/` 分隔多段，如 `google/gemini-2.5-pro` 或 `<peer_id>/<model>`）。
fn validate_gemini_model(model: &str) -> Result<(), &'static str> {
    if model.is_empty() || model.starts_with('/') || model.ends_with('/') {
        return Err("模型名不能为空或以 / 开头结尾");
    }
    for seg in model.split('/') {
        validate_gemini_segment(seg)?;
    }
    Ok(())
}

/// 剥离查询串中的 `key` 鉴权参数，同时保留 `alt=sse` 等其余查询参数。
fn sanitize_gemini_query(raw_query: Option<&str>) -> (Option<String>, Option<String>) {
    let Some(raw) = raw_query.filter(|q| !q.is_empty()) else {
        return (None, None);
    };
    let mut kept = Vec::new();
    let mut api_key: Option<String> = None;
    for part in raw.split('&') {
        if part.is_empty() {
            continue;
        }
        let (k, v_opt) = match part.split_once('=') {
            Some((k, v)) => (k, Some(v)),
            None => (part, None),
        };
        if k.eq_ignore_ascii_case("key") {
            if api_key.is_none()
                && let Some(v) = v_opt
                && let Ok(decoded) = percent_decode_utf8(v)
            {
                let trimmed = decoded.trim();
                if !trimmed.is_empty() {
                    api_key = Some(trimmed.to_string());
                }
            }
            continue;
        }
        kept.push(part);
    }
    let sanitized = (!kept.is_empty()).then(|| kept.join("&"));
    (sanitized, api_key)
}

fn parse_gemini_target(
    publisher: Option<&str>,
    rest: &str,
    sanitized_query: Option<String>,
    query_api_key: Option<String>,
) -> Result<GeminiTarget, String> {
    let Some((raw_model, raw_action)) = rest.rsplit_once(':') else {
        return Err(
            "Gemini 路径缺少动作后缀（需为 :generateContent 或 :streamGenerateContent）".into(),
        );
    };
    let action = match raw_action {
        "generateContent" => "generateContent",
        "streamGenerateContent" => "streamGenerateContent",
        other => {
            return Err(format!(
                "不支持的 Gemini 动作 `{other}`，仅支持 generateContent 与 streamGenerateContent"
            ));
        }
    };
    let decoded_model = percent_decode_utf8(raw_model).map_err(str::to_string)?;
    let model = match publisher {
        Some(raw_pub) => {
            let decoded_pub = percent_decode_utf8(raw_pub).map_err(str::to_string)?;
            validate_gemini_segment(&decoded_pub).map_err(str::to_string)?;
            validate_gemini_segment(&decoded_model).map_err(str::to_string)?;
            format!("{decoded_pub}/{decoded_model}")
        }
        None => {
            let normalized = decoded_model
                .strip_prefix("models/")
                .filter(|s| !s.is_empty())
                .unwrap_or(&decoded_model);
            validate_gemini_model(normalized).map_err(str::to_string)?;
            normalized.to_string()
        }
    };
    Ok(GeminiTarget {
        model,
        action,
        query: sanitized_query,
        query_api_key,
    })
}

async fn inference_root() -> Json<Value> {
    Json(json!({
        "service": "zenpied",
        "surface": "inference",
        "ok": true,
        "version": env!("CARGO_PKG_VERSION"),
        "endpoints": [
            "/healthz",
            "/v1/models",
            "/v1beta/models",
            "/v1/chat/completions",
            "/v1/responses",
            "/v1/messages",
            "/v1/embeddings",
            "/v1/rerank",
            "/v1/systemone",
            "/v1beta/models/{model}:generateContent",
            "/v1beta/models/{model}:streamGenerateContent",
            "/v1/media/{id}",
            "/v1/videos/{id}/content",
            "/mcp"
        ],
    }))
}

pub(crate) fn router(shared: Arc<Shared>) -> Router {
    Router::new()
        .route("/", get(inference_root))
        .route("/healthz", get(|| async { Json(json!({"ok": true})) }))
        .route("/v1/models", get(models))
        .route("/v1beta/models", get(gemini_models))
        .route(paths::FEDERATION_CATALOG, get(federation_catalog))
        .route("/v1/chat/completions", post(chat_completions))
        .route("/v1/responses", post(responses))
        .route("/v1/messages", post(messages))
        .route("/v1/embeddings", post(embeddings))
        .route("/v1/rerank", post(rerank))
        .route("/v1/systemone", post(systemone))
        .route("/v1beta/models/{*rest}", post(gemini_models_action))
        .route("/v1/models/{*rest}", post(gemini_models_action))
        .route(
            "/v1beta/publishers/{publisher}/models/{*rest}",
            post(gemini_publisher_action),
        )
        .route(
            "/v1/publishers/{publisher}/models/{*rest}",
            post(gemini_publisher_action),
        )
        .route("/mcp", post(mcp))
        .merge(super::media::routes())
        .layer(DefaultBodyLimit::max(16 << 20))
        .with_state(shared)
}

async fn chat_completions(
    State(s): State<Arc<Shared>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    proxy(
        s,
        headers,
        body,
        InferenceProtocol::OpenAiChat,
        "/v1/chat/completions",
        None,
    )
    .await
}

async fn responses(State(s): State<Arc<Shared>>, headers: HeaderMap, body: Bytes) -> Response {
    proxy(
        s,
        headers,
        body,
        InferenceProtocol::OpenAiResponses,
        "/v1/responses",
        None,
    )
    .await
}

async fn messages(State(s): State<Arc<Shared>>, headers: HeaderMap, body: Bytes) -> Response {
    proxy(
        s,
        headers,
        body,
        InferenceProtocol::Anthropic,
        "/v1/messages",
        None,
    )
    .await
}

async fn embeddings(State(s): State<Arc<Shared>>, headers: HeaderMap, body: Bytes) -> Response {
    proxy(
        s,
        headers,
        body,
        InferenceProtocol::Embeddings,
        "/v1/embeddings",
        None,
    )
    .await
}

async fn rerank(State(s): State<Arc<Shared>>, headers: HeaderMap, body: Bytes) -> Response {
    proxy(
        s,
        headers,
        body,
        InferenceProtocol::Rerank,
        "/v1/rerank",
        None,
    )
    .await
}

async fn systemone(State(s): State<Arc<Shared>>, headers: HeaderMap, body: Bytes) -> Response {
    proxy(
        s,
        headers,
        body,
        InferenceProtocol::SystemOne,
        "/v1/systemone",
        None,
    )
    .await
}

async fn gemini_models_action(
    State(s): State<Arc<Shared>>,
    UrlPath(rest): UrlPath<String>,
    RawQuery(raw_query): RawQuery,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    gemini_proxy(s, None, &rest, raw_query.as_deref(), headers, body).await
}

async fn gemini_publisher_action(
    State(s): State<Arc<Shared>>,
    UrlPath((publisher, rest)): UrlPath<(String, String)>,
    RawQuery(raw_query): RawQuery,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    gemini_proxy(
        s,
        Some(&publisher),
        &rest,
        raw_query.as_deref(),
        headers,
        body,
    )
    .await
}

async fn gemini_proxy(
    s: Arc<Shared>,
    publisher: Option<&str>,
    rest: &str,
    raw_query: Option<&str>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let (sanitized_query, query_api_key) = sanitize_gemini_query(raw_query);
    if let Err(resp) = authenticate_for(
        &s,
        &headers,
        query_api_key.as_deref(),
        InferenceProtocol::Gemini,
    ) {
        return resp;
    }
    let target = match parse_gemini_target(publisher, rest, sanitized_query, query_api_key) {
        Ok(t) => t,
        Err(msg) => {
            let fed = match check_federation_headers_for(&s, &headers, InferenceProtocol::Gemini) {
                Ok(f) => f,
                Err(r) => return r,
            };
            return attach_request_id(
                error_for(
                    InferenceProtocol::Gemini,
                    StatusCode::BAD_REQUEST,
                    "invalid_request",
                    msg,
                ),
                &fed.request_id,
            );
        }
    };
    let canonical = target.canonical_path(&target.model);
    proxy(
        s,
        headers,
        body,
        InferenceProtocol::Gemini,
        &canonical,
        Some(target),
    )
    .await
}
