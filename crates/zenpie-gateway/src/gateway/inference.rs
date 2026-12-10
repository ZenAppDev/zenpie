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

use std::sync::Arc;
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Path as UrlPath, RawQuery, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::Engine as _;
use futures_util::StreamExt;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::time::Instant;
use zenpie_api::{
    FEDERATION_PROTOCOL_VERSION, FederationCatalog, FederationMcpTool, FederationModel,
    ModelProviderOrigin, NetworkZone, PeerHealth, PipelineSurface, ProviderModelFetchStatus,
    ProviderModelLimit, RouteDecisionTrace, TraceHop, federation_headers, paths,
};
use zenpie_core::crypto::{generate_secret, verify_secret};
use zenpie_decl::LoadMode;
use zenpie_host::Slot;
use zenpie_host::bus::{CallContext, ErrorCode, PluginError};
use zenpie_host::wasm::{Body, unwrap_result};

use super::Shared;
use super::federation::build_peer_http;
use super::pipeline::{
    MiddlewareContext, OnRequestOutcome, PipelineRequest, PipelineResponse, fail_closed_response,
    redact_observer_text, scope_violation_response,
};
use super::protocol::{TranslationError, attach_warning_header, normalize_protocol, same_protocol};
use super::provider_models::{
    EFFORT_ORDER, active_provider_plugins, clamp_effort, has_configured_key,
    is_anthropic_adaptive_model, is_claude_4_6_model, is_claude_always_thinking_model,
    is_claude_sonnet_5_5_model, is_gemini_3_or_newer, is_gemini_4_xhigh_model,
    is_glm_always_thinking_model, is_glm_effort_model, is_minimax_fixed_thinking_model,
    is_openai_adaptive_none_model, normalize_effort_list,
};
use super::routing::{
    RouteFeatures, RouterStepReply, build_prompt_digest, extract_route_features,
    parse_router_reply, passthrough_route_features, should_break_affinity,
};
use super::trace::{TraceBuilder, TraceTelemetry, hop};

/// 单次模型请求的宿主侧总预算。
pub(crate) const REQUEST_BUDGET: Duration = Duration::from_secs(600);
/// 控制面（路由、目录、工具调用）预算。
const CONTROL_BUDGET: Duration = Duration::from_secs(60);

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
    /// 规范协议标识（14 规范 §2.1、passthrough-protocols-scope.md §2.1）。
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
        .layer(DefaultBodyLimit::max(16 << 20))
        .with_state(shared)
}

/// 已鉴权的调用方。
#[derive(Debug, Clone)]
pub(crate) struct Caller {
    pub(crate) key_id: String,
    pub(crate) agent: Option<String>,
    pub(crate) models: Vec<String>,
    pub(crate) allowed_zones: Vec<String>,
    pub(crate) allowed_envs: Vec<String>,
    /// API Key 绑定的安全域 Profile（08 规范 §4.4）；与 Key 自身白名单取交集。
    pub(crate) profile: Option<ZoneScope>,
}

/// 解析后的安全域 Profile。
#[derive(Debug, Clone)]
pub(crate) struct ZoneScope {
    pub(crate) zones: Vec<String>,
    pub(crate) envs: Vec<String>,
    /// Key 指向的 Profile 已不存在：fail-closed，拒绝一切安全域。
    pub(crate) missing: bool,
}

/// 白名单为空表示该维度不限；设了环境标签白名单时，没有环境标签的节点不放行。
fn zone_env_allowed(
    zones: &[String],
    envs: &[String],
    zone: NetworkZone,
    env: Option<&str>,
) -> bool {
    if !zones.is_empty() && !zones.iter().any(|z| z.eq_ignore_ascii_case(zone.as_str())) {
        return false;
    }
    if !envs.is_empty() {
        let Some(e) = env else {
            return false;
        };
        if !envs.iter().any(|allowed| allowed == e) {
            return false;
        }
    }
    true
}

impl Caller {
    fn allows_zone_env(&self, zone: NetworkZone, env: Option<&str>) -> bool {
        if !zone_env_allowed(&self.allowed_zones, &self.allowed_envs, zone, env) {
            return false;
        }
        match &self.profile {
            None => true,
            Some(p) if p.missing => false,
            Some(p) => zone_env_allowed(&p.zones, &p.envs, zone, env),
        }
    }
}

/// 联邦入站上下文（纵深防环、单跳止步、共享追踪与预算透传）。
#[derive(Debug, Clone)]
struct FederationContext {
    via: Vec<String>,
    no_peer_forward: bool,
    request_id: String,
    budget: Duration,
    agent_hint: Option<String>,
}

fn check_federation_headers_for(
    s: &Shared,
    headers: &HeaderMap,
    protocol: InferenceProtocol,
) -> Result<FederationContext, Response> {
    let via: Vec<String> = headers
        .get(federation_headers::VIA)
        .and_then(|v| v.to_str().ok())
        .map(|raw| {
            raw.split(',')
                .map(str::trim)
                .filter(|x| !x.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    if via.iter().any(|id| id == s.instance_id()) {
        return Err(error_for(
            protocol,
            StatusCode::LOOP_DETECTED,
            "federation_loop_detected",
            "检测到跨节点环路请求（X-Zenpie-Via 包含本节点 instance_id）",
        ));
    }
    let hops_remaining = headers
        .get(federation_headers::HOPS_REMAINING)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<u32>().ok());
    let no_peer_forward = hops_remaining == Some(0);
    let request_id = headers
        .get(federation_headers::REQUEST_ID)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| {
            generate_secret("req")
                .map(|r| r.chars().take(20).collect())
                .unwrap_or_else(|_| "req_local".into())
        });
    let budget = headers
        .get(federation_headers::DEADLINE_MS)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<u64>().ok())
        .map(|ms| Duration::from_millis(ms.max(100)).min(REQUEST_BUDGET))
        .unwrap_or(REQUEST_BUDGET);
    let agent_hint = headers
        .get(federation_headers::AGENT)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_string);
    Ok(FederationContext {
        via,
        no_peer_forward,
        request_id,
        budget,
        agent_hint,
    })
}

fn check_federation_headers(
    s: &Shared,
    headers: &HeaderMap,
) -> Result<FederationContext, Response> {
    check_federation_headers_for(s, headers, InferenceProtocol::OpenAiChat)
}

fn attach_request_id(mut resp: Response, request_id: &str) -> Response {
    if let Ok(v) = HeaderValue::from_str(request_id) {
        resp.headers_mut()
            .insert(HeaderName::from_static(federation_headers::REQUEST_ID), v);
    }
    resp
}

fn google_error_status(status: StatusCode) -> &'static str {
    match status {
        StatusCode::BAD_REQUEST => "INVALID_ARGUMENT",
        StatusCode::UNAUTHORIZED => "UNAUTHENTICATED",
        StatusCode::FORBIDDEN => "PERMISSION_DENIED",
        StatusCode::NOT_FOUND => "NOT_FOUND",
        StatusCode::TOO_MANY_REQUESTS => "RESOURCE_EXHAUSTED",
        StatusCode::INTERNAL_SERVER_ERROR => "INTERNAL",
        StatusCode::BAD_GATEWAY | StatusCode::SERVICE_UNAVAILABLE => "UNAVAILABLE",
        StatusCode::GATEWAY_TIMEOUT => "DEADLINE_EXCEEDED",
        StatusCode::LOOP_DETECTED => "ABORTED",
        _ => "UNKNOWN",
    }
}

fn error_payload(
    protocol: InferenceProtocol,
    status: StatusCode,
    code: &str,
    message: String,
) -> Value {
    match protocol {
        InferenceProtocol::Gemini => json!({
            "error": {
                "code": status.as_u16(),
                "status": google_error_status(status),
                "type": code,
                "message": message,
            }
        }),
        InferenceProtocol::OpenAiChat
        | InferenceProtocol::OpenAiResponses
        | InferenceProtocol::Anthropic
        | InferenceProtocol::Embeddings
        | InferenceProtocol::Rerank
        | InferenceProtocol::SystemOne => {
            json!({"error": {"type": code, "code": code, "message": message}})
        }
    }
}

fn error_for(
    protocol: InferenceProtocol,
    status: StatusCode,
    code: &str,
    message: impl Into<String>,
) -> Response {
    (
        status,
        Json(error_payload(protocol, status, code, message.into())),
    )
        .into_response()
}

fn error(status: StatusCode, code: &str, message: impl Into<String>) -> Response {
    error_for(InferenceProtocol::OpenAiChat, status, code, message)
}

fn pipeline_error_for(
    protocol: InferenceProtocol,
    status: StatusCode,
    code: &str,
    message: impl Into<String>,
) -> PipelineResponse {
    let body = serde_json::to_vec(&error_payload(protocol, status, code, message.into()))
        .unwrap_or_default();
    let mut headers = HeaderMap::new();
    headers.insert("content-type", HeaderValue::from_static("application/json"));
    PipelineResponse::from_bytes(status, headers, Bytes::from(body))
}

fn presented_api_key_with_query<'a>(
    headers: &'a HeaderMap,
    query_key: Option<&'a str>,
) -> Option<&'a str> {
    headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .or_else(|| headers.get("x-api-key").and_then(|v| v.to_str().ok()))
        .or_else(|| headers.get("x-goog-api-key").and_then(|v| v.to_str().ok()))
        .or(query_key)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn presented_api_key(headers: &HeaderMap) -> Option<&str> {
    presented_api_key_with_query(headers, None)
}

fn authenticate_for(
    s: &Shared,
    headers: &HeaderMap,
    query_key: Option<&str>,
    protocol: InferenceProtocol,
) -> Result<Caller, Response> {
    let Some(presented) = presented_api_key_with_query(headers, query_key) else {
        return Err(error_for(
            protocol,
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
        .find(|k| verify_secret(presented, &k.sha256))
        .map(|k| Caller {
            key_id: k.id.clone(),
            agent: k.agent.clone(),
            models: k.models.clone(),
            allowed_zones: k.allowed_zones.clone(),
            allowed_envs: k.allowed_envs.clone(),
            profile: k.profile.as_ref().map(|pid| {
                match cfg.zone_profiles.iter().find(|p| &p.id == pid) {
                    Some(p) => ZoneScope {
                        zones: p.allowed_zones.clone(),
                        envs: p.allowed_envs.clone(),
                        missing: false,
                    },
                    None => ZoneScope {
                        zones: Vec::new(),
                        envs: Vec::new(),
                        missing: true,
                    },
                }
            }),
        })
        .ok_or_else(|| {
            error_for(
                protocol,
                StatusCode::UNAUTHORIZED,
                "unauthorized",
                "API Key 无效",
            )
        })
}

pub(crate) fn authenticate(s: &Shared, headers: &HeaderMap) -> Result<Caller, Response> {
    authenticate_for(s, headers, None, InferenceProtocol::OpenAiChat)
}

fn default_target() -> String {
    "provider".into()
}

fn default_true() -> bool {
    true
}

fn deserialize_null_string<'de, D>(deserializer: D) -> Result<String, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(<Option<String> as serde::Deserialize>::deserialize(deserializer)?.unwrap_or_default())
}

/// router 返回的一个候选（支持本机 `provider` 与单跳 `peer`，08 规范 §4.2、14 规范 §5.1）。
///
/// 同时兼容新版 `target = "peer"` 字段以及 `router-core v0.1.x` 的
/// `plugin = "peer", provider = "<peer_id>"` 紧凑透传写法。
#[derive(Debug, Clone, serde::Deserialize)]
struct RouteCandidate {
    #[serde(default)]
    id: Option<String>,
    #[serde(default = "default_target")]
    target: String,
    #[serde(default, deserialize_with = "deserialize_null_string")]
    plugin: String,
    #[serde(default, deserialize_with = "deserialize_null_string")]
    provider: String,
    #[serde(default)]
    peer_id: Option<String>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    pool: Option<String>,
    /// 目标上游协议（缺省表示与入站协议一致；与入站不同时触发独占 `protocol` 槽位转换，14 规范 §5.1）。
    #[serde(default)]
    protocol: Option<String>,
    /// 是否允许跨协议转换（缺省 `true`，设为 `false` 时宿主二次防御拦截异协议转换）。
    #[serde(default = "default_true")]
    allow_protocol_translation: bool,
    /// 默认 `false`：严禁从本机/内网静默回退到外部公网节点（08 规范 §4.3）。
    #[serde(default)]
    allow_cross_zone_fallback: bool,
}

impl RouteCandidate {
    fn is_peer(&self) -> bool {
        self.target == "peer" || self.plugin == "peer"
    }

    fn resolved_peer_id(&self) -> Option<&str> {
        self.peer_id
            .as_deref()
            .filter(|s| !s.is_empty())
            .or_else(|| (!self.provider.is_empty()).then_some(self.provider.as_str()))
    }

    fn allows_cross_zone_fallback(&self) -> bool {
        self.allow_cross_zone_fallback
    }
}

async fn ask_router(s: &Shared, ctx: Value) -> Result<Value, PluginError> {
    if s.bus.active(Slot::Router).is_some() {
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
        return serde_json::from_slice(&out)
            .map_err(|e| PluginError::internal(format!("router 返回值不是 JSON：{e}")));
    }
    let cfg = s.config();
    let router_cfg = if !cfg.router.is_empty() {
        cfg.router
    } else {
        zenpie_core::router::RouterConfig::from_legacy_value(
            &cfg.settings("router-core", "default"),
        )
    };
    let op = ctx.get("op").and_then(Value::as_str).unwrap_or("route");
    if op == "list-models" {
        let models = zenpie_core::router::RouterEngine::list_models(&router_cfg);
        return serde_json::to_value(models)
            .map_err(|e| PluginError::internal(format!("内置 router 序列化模型列表失败：{e}")));
    }
    let model = ctx.get("model").and_then(Value::as_str).unwrap_or_default();
    let proto = ctx
        .get("canonical_protocol")
        .or_else(|| ctx.get("protocol"))
        .and_then(Value::as_str)
        .unwrap_or("openai_chat");
    let translatable: Vec<String> = ctx
        .get("translatable_protocols")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let exact_only = ctx
        .get("exact_only")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let default_only = ctx
        .get("default_only")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let selected = {
        let mut engine = super::lock(&s.router_engine);
        if default_only {
            engine.select_default_candidates(&router_cfg, proto, &translatable)
        } else if exact_only {
            engine.select_candidates_exact(&router_cfg, model, proto, &translatable)
        } else {
            engine.select_candidates(&router_cfg, model, proto, &translatable)
        }
    };
    if selected.is_empty()
        && !default_only
        && let Some(target) = router_cfg.aliases.get(model)
        && let Some((peer_id, remote_model)) = target.split_once('/')
        && cfg.peers.iter().any(|p| p.id == peer_id)
    {
        let allow_tx = !zenpie_core::router::is_passthrough_only_protocol(proto);
        return Ok(json!([{
            "target": "peer",
            "peer_id": peer_id,
            "model": remote_model,
            "allow_protocol_translation": allow_tx,
            "allow_cross_zone_fallback": false,
        }]));
    }
    serde_json::to_value(selected)
        .map_err(|e| PluginError::internal(format!("内置 router 序列化候选失败：{e}")))
}

/// Resolve unambiguous provider-qualified model IDs (`{provider_id}/{model_id}` or
/// `{plugin_id}/{provider_id}/{model_id}`) directly from enabled discovered provider models.
fn resolve_provider_qualified_candidates(
    s: &Shared,
    cfg: &zenpie_core::config::GatewayConfig,
    model: &str,
    inbound_protocol: &str,
    translatable_protocols: &[String],
) -> Vec<RouteCandidate> {
    let active_plugins = active_provider_plugins(s);
    let Some((entry, item)) = s
        .provider_models
        .find_by_provider_qualified_for_active_plugins(cfg, &active_plugins, model)
    else {
        return Vec::new();
    };
    let raw_protos = if item.protocols.is_empty() {
        &entry.protocols
    } else {
        &item.protocols
    };
    let mut norm_protos: Vec<String> = raw_protos
        .iter()
        .map(|p| normalize_protocol(p))
        .filter(|p| !p.is_empty())
        .collect();
    if norm_protos.is_empty() {
        norm_protos.push("openai_chat".to_string());
    }
    let inbound = normalize_protocol(inbound_protocol);
    let allow_tx = !zenpie_core::router::is_passthrough_only_protocol(&inbound);
    let chosen_proto = if norm_protos.iter().any(|p| p == &inbound) {
        Some(inbound)
    } else {
        translatable_protocols
            .iter()
            .map(|p| normalize_protocol(p))
            .find(|tp| norm_protos.iter().any(|cp| cp == tp))
    };
    let Some(target_proto) = chosen_proto else {
        return Vec::new();
    };
    vec![RouteCandidate {
        id: None,
        target: "provider".into(),
        plugin: entry.plugin_id,
        provider: entry.provider_id,
        peer_id: None,
        model: Some(item.id),
        pool: (!entry.pool.is_empty()).then_some(entry.pool),
        protocol: Some(target_proto),
        allow_protocol_translation: allow_tx,
        allow_cross_zone_fallback: false,
    }]
}

/// 两步按需选路：Step 1 固定 `prompt_digest: null`；仅当插件返回 `{"need_prompt_digest": true}`
/// 时构造一次脱敏摘要并重入，严格限制最多调用 2 次防止死循环。
#[allow(clippy::too_many_arguments)]
async fn resolve_route_candidates(
    s: &Shared,
    request: &Value,
    protocol: InferenceProtocol,
    translatable_protocols: &[String],
    model: &str,
    agent: Option<&str>,
    stream: bool,
    exact_only: bool,
    now_ms: u64,
    features: &RouteFeatures,
) -> (Vec<RouteCandidate>, Option<RouteDecisionTrace>) {
    let protocol_str = protocol.as_str();
    // 兼容旧版 router-core v0.1.x：`protocol` 对 OpenAI Chat 传 `"openai"`，同时附带 `canonical_protocol` 与 `translatable_protocols`
    let mut route_ctx = json!({
        "op": "route",
        "model": model,
        "protocol": protocol.router_compat_str(),
        "canonical_protocol": protocol_str,
        "translatable_protocols": translatable_protocols,
        "agent": agent,
        "stream": stream,
        "exact_only": exact_only,
        "now_ms": now_ms,
        "session_key": features.session_key,
        "first_user_hash": features.first_user_hash,
        "has_images": features.has_images,
        "is_compact": features.is_compact,
        "prompt_digest": Value::Null,
    });
    let Ok(step1) = ask_router(s, route_ctx.clone()).await else {
        return (Vec::new(), None);
    };
    match parse_router_reply::<RouteCandidate>(step1) {
        RouterStepReply::Resolved {
            candidates,
            decision,
        } => (candidates, decision),
        RouterStepReply::NeedPromptDigest => {
            if protocol.is_passthrough() {
                tracing::debug!(
                    %model,
                    protocol = %protocol_str,
                    "透传协议禁止构造 prompt_digest 与二次选路重入，已忽略 need_prompt_digest"
                );
                return (Vec::new(), None);
            }
            let digest = build_prompt_digest(request, protocol_str, &s.keypools);
            route_ctx["prompt_digest"] = serde_json::to_value(&digest).unwrap_or(Value::Null);
            let Ok(step2) = ask_router(s, route_ctx).await else {
                return (Vec::new(), None);
            };
            match parse_router_reply::<RouteCandidate>(step2) {
                RouterStepReply::Resolved {
                    candidates,
                    decision,
                } => (candidates, decision),
                RouterStepReply::NeedPromptDigest => {
                    tracing::warn!(
                        %model,
                        "router 插件在第二步仍返回 need_prompt_digest，已中止重入"
                    );
                    (Vec::new(), None)
                }
            }
        }
    }
}

/// 路由返回的一条本节点自有模型及其支持的协议与供应商元数据。
#[derive(Debug, Clone)]
struct LocalModelEntry {
    id: String,
    protocols: Vec<String>,
    allow_protocol_translation: bool,
    providers: Vec<ModelProviderOrigin>,
    limit: Option<ProviderModelLimit>,
    reasoning_efforts: Vec<String>,
    default_reasoning_effort: Option<String>,
}

fn default_protocols() -> Vec<String> {
    vec![
        "openai_chat".into(),
        "openai_responses".into(),
        "anthropic".into(),
        "gemini".into(),
    ]
}

/// Determine whether a route candidate targeting `(plugin, provider, pool)` comes from an
/// unconfigured active provider plugin and therefore must not leak into model catalogs.
///
/// Preserves explicit manual user aliases to a plugin that has no configured pools yet (such as
/// pre-login OAuth aliases where `route_name != up_model` and `auto_discovered == false`), while
/// strictly excluding auto-discovered routes, bare model routes (`route_name == up_model`), and
/// unconfigured sibling variants of a plugin that already has another configured pool (e.g.
/// unconfigured `glm-bigmodel` Pay-As-You-Go alongside configured `glm-bigmodel-coding`).
#[allow(clippy::too_many_arguments)]
fn is_unconfigured_provider_candidate(
    cfg: &zenpie_core::config::GatewayConfig,
    active_plugins: &BTreeSet<String>,
    pm_snap: &zenpie_api::ProviderModelsResponse,
    plugin: &str,
    provider: &str,
    pool: &str,
    auto_discovered: bool,
    route_name: &str,
    up_model: &str,
) -> bool {
    if plugin.is_empty() || provider.is_empty() || !active_plugins.contains(plugin) {
        return false;
    }
    let effective_pool = if pool.trim().is_empty() {
        provider
    } else {
        pool.trim()
    };
    if has_configured_key(cfg, plugin, effective_pool) {
        return false;
    }
    if auto_discovered || route_name == up_model {
        return true;
    }
    let sibling_pool_configured = cfg
        .keypools
        .get(plugin)
        .is_some_and(|pools| pools.values().any(|p| !p.keys.is_empty()));
    if sibling_pool_configured {
        return true;
    }
    pm_snap.providers.iter().any(|e| {
        e.plugin_id == plugin
            && e.provider_id == provider
            && e.status == ProviderModelFetchStatus::Unconfigured
    })
}

/// 收集本节点自有模型、支持协议、供应商来源与能力元数据（过滤停用模型与未配置供应商，不含任何 Peer 模型，
/// 用于 `/v1/models`、`/v1beta/models` 与 `/v1/federation/catalog`）。
async fn local_models(s: &Shared, caller: &Caller, agent: Option<&str>) -> Vec<LocalModelEntry> {
    let cfg = s.config();
    let active_plugins = active_provider_plugins(s);
    let pm_snap =
        s.provider_models
            .snapshot_for_active_plugins(super::now_secs(), &cfg, &active_plugins);
    let router_cfg = if !cfg.router.is_empty() {
        cfg.router.clone()
    } else {
        zenpie_core::router::RouterConfig::from_legacy_value(
            &cfg.settings("router-core", "default"),
        )
    };

    let mut provider_labels: BTreeMap<(String, String), String> = BTreeMap::new();
    let mut provider_only_labels: BTreeMap<String, String> = BTreeMap::new();
    let mut provider_only_plugins: BTreeMap<String, String> = BTreeMap::new();
    let mut model_meta: BTreeMap<(String, String, String), zenpie_api::ProviderModelItem> =
        BTreeMap::new();
    let mut model_id_index: BTreeMap<
        String,
        Vec<(String, String, String, zenpie_api::ProviderModelItem)>,
    > = BTreeMap::new();
    for entry in &pm_snap.providers {
        if entry.status == ProviderModelFetchStatus::Unconfigured {
            continue;
        }
        let lbl = if entry.label.trim().is_empty() {
            entry.provider_id.clone()
        } else {
            entry.label.clone()
        };
        provider_labels.insert(
            (entry.plugin_id.clone(), entry.provider_id.clone()),
            lbl.clone(),
        );
        provider_only_labels
            .entry(entry.provider_id.clone())
            .or_insert_with(|| lbl.clone());
        provider_only_plugins
            .entry(entry.provider_id.clone())
            .or_insert_with(|| entry.plugin_id.clone());
        for item in &entry.models {
            model_meta.insert(
                (
                    entry.plugin_id.clone(),
                    entry.provider_id.clone(),
                    item.id.clone(),
                ),
                item.clone(),
            );
            model_id_index.entry(item.id.clone()).or_default().push((
                entry.plugin_id.clone(),
                entry.provider_id.clone(),
                lbl.clone(),
                item.clone(),
            ));
        }
    }

    let mut out: Vec<LocalModelEntry> = Vec::new();
    let mut seen_ids: BTreeSet<String> = BTreeSet::new();
    let mut bare_providers: BTreeMap<String, BTreeSet<(String, String)>> = BTreeMap::new();

    if let Ok(Value::Array(items)) =
        ask_router(s, json!({"op": "list-models", "agent": agent})).await
    {
        for m in &items {
            let Some(id) = m.get("id").and_then(Value::as_str).or_else(|| m.as_str()) else {
                continue;
            };
            if !caller.models.is_empty() && !caller.models.iter().any(|allowed| allowed == id) {
                continue;
            }
            let protocols: Vec<String> = m
                .get("protocols")
                .and_then(Value::as_array)
                .map(|arr| normalize_protocol_list(arr.iter().filter_map(Value::as_str)))
                .filter(|v: &Vec<String>| !v.is_empty())
                .unwrap_or_else(default_protocols);
            let pure_passthrough = is_pure_passthrough_slice(&protocols);
            let allow_protocol_translation = !pure_passthrough
                && m.get("allow_protocol_translation")
                    .and_then(Value::as_bool)
                    .unwrap_or(true);
            let exact_route = router_cfg.resolve_route_exact(id);
            let route_auto_discovered = exact_route.as_ref().is_some_and(|r| r.auto_discovered);
            let mut raw_origins: Vec<(String, String, String, String)> = m
                .get("origins")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|o| {
                            let provider = o.get("provider")?.as_str()?.trim().to_string();
                            if provider.is_empty() {
                                return None;
                            }
                            let plugin = o
                                .get("plugin")
                                .and_then(Value::as_str)
                                .unwrap_or_default()
                                .trim()
                                .to_string();
                            let up_model = o
                                .get("model")
                                .and_then(Value::as_str)
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .unwrap_or(id)
                                .to_string();
                            let pool = o
                                .get("pool")
                                .and_then(Value::as_str)
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .map(str::to_string)
                                .or_else(|| {
                                    exact_route.as_ref().and_then(|r| {
                                        r.candidates
                                            .iter()
                                            .find(|c| {
                                                !c.is_peer()
                                                    && c.provider.as_deref()
                                                        == Some(provider.as_str())
                                                    && (plugin.is_empty()
                                                        || c.plugin.as_deref()
                                                            == Some(plugin.as_str()))
                                            })
                                            .and_then(|c| c.pool.clone())
                                            .filter(|s| !s.trim().is_empty())
                                    })
                                })
                                .unwrap_or_else(|| provider.clone());
                            Some((plugin, provider, pool, up_model))
                        })
                        .collect()
                })
                .unwrap_or_default();
            let mut has_peer_candidates = m
                .get("has_peer_candidates")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if raw_origins.is_empty()
                && let Some(route) = &exact_route
            {
                for c in &route.candidates {
                    if c.is_peer() {
                        has_peer_candidates = true;
                        continue;
                    }
                    let plugin = c.plugin.as_deref().unwrap_or_default().trim().to_string();
                    let provider = c.provider.as_deref().unwrap_or_default().trim().to_string();
                    let pool = c
                        .pool
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .unwrap_or(&provider)
                        .to_string();
                    let up_model = if c.model.trim().is_empty() {
                        id.to_string()
                    } else {
                        c.model.trim().to_string()
                    };
                    if !provider.is_empty() {
                        raw_origins.push((plugin, provider, pool, up_model));
                    }
                }
            }

            let mut enabled_providers: Vec<ModelProviderOrigin> = Vec::new();
            let mut merged_limit: Option<ProviderModelLimit> = None;
            let mut merged_efforts: Vec<String> = Vec::new();
            let mut default_effort: Option<String> = None;

            if !raw_origins.is_empty() {
                for (plugin, provider, pool, up_model) in &raw_origins {
                    let eff_plugin = if !plugin.is_empty() {
                        plugin.clone()
                    } else {
                        provider_only_plugins
                            .get(provider)
                            .cloned()
                            .unwrap_or_default()
                    };
                    if !eff_plugin.is_empty()
                        && !provider.is_empty()
                        && !cfg.is_model_enabled(&eff_plugin, provider, up_model)
                    {
                        continue;
                    }
                    if is_unconfigured_provider_candidate(
                        &cfg,
                        &active_plugins,
                        &pm_snap,
                        &eff_plugin,
                        provider,
                        pool,
                        route_auto_discovered,
                        id,
                        up_model,
                    ) {
                        continue;
                    }
                    let label = provider_labels
                        .get(&(eff_plugin.clone(), provider.clone()))
                        .or_else(|| provider_only_labels.get(provider))
                        .cloned()
                        .unwrap_or_else(|| provider.clone());
                    let origin = ModelProviderOrigin {
                        plugin: eff_plugin.clone(),
                        provider: provider.clone(),
                        label,
                    };
                    if !enabled_providers.contains(&origin) {
                        enabled_providers.push(origin);
                    }
                    bare_providers
                        .entry(up_model.clone())
                        .or_default()
                        .insert((eff_plugin.clone(), provider.clone()));
                    if let Some(meta) =
                        model_meta.get(&(eff_plugin.clone(), provider.clone(), up_model.clone()))
                    {
                        if merged_limit.is_none() && meta.limit.is_some() {
                            merged_limit = meta.limit.clone();
                        }
                        merged_efforts.extend(meta.reasoning_efforts.iter().cloned());
                        if default_effort.is_none() && meta.default_reasoning_effort.is_some() {
                            default_effort = meta.default_reasoning_effort.clone();
                        }
                    }
                }
                if enabled_providers.is_empty() && !has_peer_candidates {
                    continue;
                }
            } else if let Some(matches) = model_id_index.get(id) {
                let any_enabled = matches.iter().any(|(_, _, _, item)| item.enabled);
                if !any_enabled && !has_peer_candidates {
                    continue;
                }
                for (plugin, provider, label, item) in matches {
                    if !item.enabled {
                        continue;
                    }
                    let origin = ModelProviderOrigin {
                        plugin: plugin.clone(),
                        provider: provider.clone(),
                        label: label.clone(),
                    };
                    if !enabled_providers.contains(&origin) {
                        enabled_providers.push(origin);
                    }
                    bare_providers
                        .entry(id.to_string())
                        .or_default()
                        .insert((plugin.clone(), provider.clone()));
                    if merged_limit.is_none() && item.limit.is_some() {
                        merged_limit = item.limit.clone();
                    }
                    merged_efforts.extend(item.reasoning_efforts.iter().cloned());
                    if default_effort.is_none() && item.default_reasoning_effort.is_some() {
                        default_effort = item.default_reasoning_effort.clone();
                    }
                }
            }

            if pure_passthrough {
                merged_efforts.clear();
                default_effort = None;
            }
            if seen_ids.insert(id.to_string()) {
                out.push(LocalModelEntry {
                    id: id.to_string(),
                    protocols,
                    allow_protocol_translation,
                    providers: enabled_providers,
                    limit: merged_limit,
                    reasoning_efforts: normalize_effort_list(&merged_efforts),
                    default_reasoning_effort: default_effort,
                });
            }
        }
    }

    // Disambiguate colliding enabled models via `{provider_id}/{model_id}` whenever
    // 2+ configured enabled providers expose the same bare model ID, or when an enabled configured
    // provider is not yet covered by a bare route candidate.
    let mut enabled_provider_count: BTreeMap<String, usize> = BTreeMap::new();
    for entry in &pm_snap.providers {
        if entry.status != ProviderModelFetchStatus::Ok {
            continue;
        }
        for item in &entry.models {
            if item.enabled && !item.id.trim().is_empty() {
                *enabled_provider_count.entry(item.id.clone()).or_insert(0) += 1;
            }
        }
    }
    for entry in &pm_snap.providers {
        if entry.status != ProviderModelFetchStatus::Ok {
            continue;
        }
        let label = if entry.label.trim().is_empty() {
            entry.provider_id.clone()
        } else {
            entry.label.clone()
        };
        for item in &entry.models {
            if !item.enabled || item.id.trim().is_empty() {
                continue;
            }
            let collides = enabled_provider_count.get(&item.id).copied().unwrap_or(0) >= 2;
            let already_on_bare = bare_providers.get(&item.id).is_some_and(|set| {
                set.contains(&(entry.plugin_id.clone(), entry.provider_id.clone()))
            });
            if already_on_bare && !collides {
                continue;
            }
            let qualified = format!("{}/{}", entry.provider_id, item.id);
            if !caller.models.is_empty()
                && !caller
                    .models
                    .iter()
                    .any(|allowed| allowed == &qualified || allowed == &item.id)
            {
                continue;
            }
            if !seen_ids.insert(qualified.clone()) {
                continue;
            }
            let mut protocols = normalize_protocol_list(item.protocols.iter().map(String::as_str));
            if protocols.is_empty() {
                protocols = normalize_protocol_list(entry.protocols.iter().map(String::as_str));
            }
            if protocols.is_empty() {
                protocols.push("openai_chat".to_string());
            }
            let pure_passthrough = is_pure_passthrough_slice(&protocols);
            out.push(LocalModelEntry {
                id: qualified,
                protocols,
                allow_protocol_translation: !pure_passthrough,
                providers: vec![ModelProviderOrigin {
                    plugin: entry.plugin_id.clone(),
                    provider: entry.provider_id.clone(),
                    label: label.clone(),
                }],
                limit: item.limit.clone(),
                reasoning_efforts: if pure_passthrough {
                    Vec::new()
                } else {
                    item.reasoning_efforts.clone()
                },
                default_reasoning_effort: if pure_passthrough {
                    None
                } else {
                    item.default_reasoning_effort.clone()
                },
            });
        }
    }

    out
}

fn normalize_protocol_list<'a>(iter: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let mut out = Vec::new();
    for raw in iter {
        let norm = normalize_protocol(raw);
        if !norm.is_empty() && !out.contains(&norm) {
            out.push(norm);
        }
    }
    out
}

fn is_pure_passthrough_slice(protocols: &[String]) -> bool {
    !protocols.is_empty()
        && protocols
            .iter()
            .all(|p| zenpie_core::router::is_passthrough_only_protocol(p))
}
fn supports_any(declared: &[String], targets: &[&str]) -> bool {
    declared
        .iter()
        .any(|p| targets.iter().any(|t| same_protocol(p, t)))
}

fn reachable_via_translation(
    declared: &[String],
    allow_translation: bool,
    translatable: &[String],
) -> bool {
    allow_translation
        && !translatable.is_empty()
        && !is_pure_passthrough_slice(declared)
        && declared
            .iter()
            .any(|p| translatable.iter().any(|t| same_protocol(p, t)))
}

/// `GET /v1/federation/catalog`：只导出本节点自有模型与自有 MCP 工具（`origin = local`），绝不二次转售其他 Peer。
async fn federation_catalog(State(s): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    let caller = match authenticate(&s, &headers) {
        Ok(c) => c,
        Err(r) => return r,
    };
    let fed = match check_federation_headers(&s, &headers) {
        Ok(f) => f,
        Err(r) => return r,
    };
    let effective_agent = caller.agent.as_deref().or(fed.agent_hint.as_deref());
    let cfg = s.config();
    let local_zone = NetworkZone::parse_lossy(&cfg.zone);

    let local_models = local_models(&s, &caller, effective_agent)
        .await
        .into_iter()
        .map(|m| FederationModel {
            id: m.id,
            protocols: m.protocols,
            health: "healthy".into(),
            upstream_summary: None,
        })
        .collect();

    // 只导出自有工具：不向 mcp 插件下发任何 Peer（非传递单跳，§3.1），并防御性丢弃带 peer 标记的条目
    let local_tools = match local_mcp_catalog(&s, effective_agent, false, json!([])).await {
        Ok(entries) => entries
            .into_iter()
            .filter(|e| !e.placeholder && e.peer.is_none())
            .map(|e| FederationMcpTool {
                id: e.id,
                name: e.name,
                description: e.description,
                suggested_load_mode: e.load_mode,
                input_schema: e.schema,
            })
            .collect(),
        Err(_) => Vec::new(),
    };

    let cat = FederationCatalog {
        protocol_version: FEDERATION_PROTOCOL_VERSION,
        instance_id: s.instance_id().to_string(),
        name: cfg.env.clone().unwrap_or_else(|| "zenpied".into()),
        zone: local_zone,
        env: cfg.env.clone(),
        revision: s.revision(),
        capabilities: vec!["inference".into(), "mcp".into(), "catalog".into()],
        models: local_models,
        mcp_tools: local_tools,
    };
    attach_request_id(Json(cat).into_response(), &fed.request_id)
}

async fn models(State(s): State<Arc<Shared>>, headers: HeaderMap) -> Response {
    let caller = match authenticate(&s, &headers) {
        Ok(c) => c,
        Err(r) => return r,
    };
    let fed = match check_federation_headers(&s, &headers) {
        Ok(f) => f,
        Err(r) => return r,
    };
    let effective_agent = caller.agent.as_deref().or(fed.agent_hint.as_deref());
    let cfg = s.config();
    let local_zone = NetworkZone::parse_lossy(&cfg.zone);
    let mut openai_targets = s.protocol.translatable_targets(&s, "openai_chat").await;
    for t in s
        .protocol
        .translatable_targets(&s, "openai_responses")
        .await
    {
        if !openai_targets.contains(&t) {
            openai_targets.push(t);
        }
    }
    let mut data: Vec<Value> = Vec::new();
    if caller.allows_zone_env(local_zone, cfg.env.as_deref()) {
        for m in local_models(&s, &caller, effective_agent).await {
            let native = supports_any(&m.protocols, &["openai_chat", "openai_responses"]);
            let translated = !native
                && reachable_via_translation(
                    &m.protocols,
                    m.allow_protocol_translation,
                    &openai_targets,
                );
            let owned_by = if m.providers.len() == 1 {
                if !m.providers[0].label.is_empty() {
                    m.providers[0].label.as_str()
                } else {
                    m.providers[0].provider.as_str()
                }
            } else {
                "zenpie"
            };
            let mut item = json!({
                "id": m.id,
                "object": "model",
                "owned_by": owned_by,
                "zone": local_zone.as_str(),
            });
            if !m.protocols.is_empty() {
                item["protocols"] = json!(m.protocols);
            }
            if !m.providers.is_empty() {
                item["providers"] =
                    serde_json::to_value(&m.providers).unwrap_or(Value::Array(vec![]));
            }
            if !m.reasoning_efforts.is_empty() {
                item["reasoning_efforts"] = json!(m.reasoning_efforts);
            }
            if let Some(def) = &m.default_reasoning_effort {
                item["default_reasoning_effort"] = json!(def);
            }
            if let Some(lim) = &m.limit {
                let capped_ctx = cfg.model_policy.cap_context(effective_agent, lim.context);
                if capped_ctx.is_some() || lim.output.is_some() {
                    let mut lim_obj = serde_json::Map::new();
                    if let Some(ctx) = capped_ctx {
                        lim_obj.insert("context".into(), json!(ctx));
                    }
                    if let Some(out_tok) = lim.output {
                        lim_obj.insert("output".into(), json!(out_tok));
                    }
                    item["limit"] = Value::Object(lim_obj);
                }
            }
            if translated {
                item["translated"] = Value::Bool(true);
            }
            data.push(item);
        }
    }
    if !fed.no_peer_forward {
        let catalogs = s.peers.catalogs();
        for peer in cfg.peers.iter().filter(|p| p.enabled) {
            let pzone = NetworkZone::parse_lossy(&peer.zone);
            if !caller.allows_zone_env(pzone, peer.env.as_deref()) {
                continue;
            }
            let Some((health, cat)) = catalogs.get(&peer.id) else {
                continue;
            };
            if *health == PeerHealth::Unreachable {
                continue;
            }
            for m in &cat.models {
                let norm_protos = normalize_protocol_list(m.protocols.iter().map(String::as_str));
                let native = norm_protos.is_empty()
                    || supports_any(&norm_protos, &["openai_chat", "openai_responses"]);
                let translated =
                    !native && reachable_via_translation(&norm_protos, true, &openai_targets);
                let qualified = format!("{}/{}", peer.id, m.id);
                if !caller.models.is_empty()
                    && !caller
                        .models
                        .iter()
                        .any(|allowed| allowed == &qualified || allowed == &m.id)
                {
                    continue;
                }
                let mut item = json!({
                    "id": qualified,
                    "object": "model",
                    "owned_by": format!("peer:{}", peer.id),
                    "zone": pzone.as_str(),
                    "env": peer.env,
                });
                if !norm_protos.is_empty() {
                    item["protocols"] = json!(norm_protos);
                }
                if translated {
                    item["translated"] = Value::Bool(true);
                }
                data.push(item);
            }
        }
    }
    attach_request_id(
        Json(json!({"object": "list", "data": data})).into_response(),
        &fed.request_id,
    )
}

fn gemini_model_entry(id: &str) -> Value {
    json!({
        "name": format!("models/{id}"),
        "baseModelId": id,
        "displayName": id,
        "supportedGenerationMethods": ["generateContent", "streamGenerateContent"],
    })
}

/// `GET /v1beta/models`：Gemini 原生模型列表（支持 `x-goog-api-key`、`Bearer` 与 `?key=` 鉴权）。
async fn gemini_models(
    State(s): State<Arc<Shared>>,
    headers: HeaderMap,
    RawQuery(raw_query): RawQuery,
) -> Response {
    let (_, query_key) = sanitize_gemini_query(raw_query.as_deref());
    let caller = match authenticate_for(
        &s,
        &headers,
        query_key.as_deref(),
        InferenceProtocol::Gemini,
    ) {
        Ok(c) => c,
        Err(r) => return r,
    };
    let fed = match check_federation_headers_for(&s, &headers, InferenceProtocol::Gemini) {
        Ok(f) => f,
        Err(r) => return r,
    };
    let effective_agent = caller.agent.as_deref().or(fed.agent_hint.as_deref());
    let cfg = s.config();
    let local_zone = NetworkZone::parse_lossy(&cfg.zone);
    let gemini_targets = s.protocol.translatable_targets(&s, "gemini").await;
    let mut items: Vec<Value> = Vec::new();
    if caller.allows_zone_env(local_zone, cfg.env.as_deref()) {
        for m in local_models(&s, &caller, effective_agent).await {
            let native = supports_any(&m.protocols, &["gemini"]);
            let translated = !native
                && reachable_via_translation(
                    &m.protocols,
                    m.allow_protocol_translation,
                    &gemini_targets,
                );
            if native || translated {
                items.push(gemini_model_entry(&m.id));
            }
        }
    }
    if !fed.no_peer_forward {
        let catalogs = s.peers.catalogs();
        for peer in cfg.peers.iter().filter(|p| p.enabled) {
            let pzone = NetworkZone::parse_lossy(&peer.zone);
            if !caller.allows_zone_env(pzone, peer.env.as_deref()) {
                continue;
            }
            let Some((health, cat)) = catalogs.get(&peer.id) else {
                continue;
            };
            if *health == PeerHealth::Unreachable {
                continue;
            }
            for m in &cat.models {
                let norm_protos = normalize_protocol_list(m.protocols.iter().map(String::as_str));
                let native = norm_protos.is_empty() || supports_any(&norm_protos, &["gemini"]);
                let translated =
                    !native && reachable_via_translation(&norm_protos, true, &gemini_targets);
                if !native && !translated {
                    continue;
                }
                let qualified = format!("{}/{}", peer.id, m.id);
                if !caller.models.is_empty()
                    && !caller
                        .models
                        .iter()
                        .any(|allowed| allowed == &qualified || allowed == &m.id)
                {
                    continue;
                }
                items.push(gemini_model_entry(&qualified));
            }
        }
    }
    attach_request_id(
        Json(json!({"models": items})).into_response(),
        &fed.request_id,
    )
}

fn plugin_error_pipeline(protocol: InferenceProtocol, e: &PluginError) -> PipelineResponse {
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
    let mut resp = pipeline_error_for(protocol, status, e.code.as_wit(), e.message.clone());
    if let Some(ms) = e.retry_after_ms
        && let Ok(v) = HeaderValue::from_str(&ms.div_ceil(1000).to_string())
    {
        resp.headers.insert("retry-after", v);
    }
    resp
}

fn attach_pipeline_request_id(mut resp: PipelineResponse, request_id: &str) -> PipelineResponse {
    if let Ok(v) = HeaderValue::from_str(request_id) {
        resp.headers
            .insert(HeaderName::from_static(federation_headers::REQUEST_ID), v);
    }
    resp
}

fn attach_pipeline_exhausted(mut resp: PipelineResponse) -> PipelineResponse {
    resp.headers.insert(
        HeaderName::from_static(federation_headers::EXHAUSTED),
        HeaderValue::from_static("true"),
    );
    resp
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

/// 转发给 provider / 对等节点时必须剥离的客户端请求头（其余如 `User-Agent`、6 家 Agent 会话头与协议头一律原样透传）。
///
/// 包含客户端凭据、`x-zenpie-*` 联邦内部头、宿主保留的逐跳/传输头（与 `zenpie-host` 的 `RESERVED_HEADERS` 对齐），
/// 以及 `accept-encoding`（避免上游返回压缩字节导致中间件或 403 错误体解析失效）。
const STRIP_FORWARD_HEADERS: &[&str] = &[
    "authorization",
    "proxy-authorization",
    "x-api-key",
    "x-goog-api-key",
    "x-zenpie-admin-key",
    "cookie",
    "host",
    "content-length",
    "transfer-encoding",
    "connection",
    "keep-alive",
    "upgrade",
    "te",
    "trailer",
    "proxy-connection",
    "expect",
    "accept-encoding",
];

fn should_forward_client_header(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    !lower.starts_with("x-zenpie-") && !STRIP_FORWARD_HEADERS.contains(&lower.as_str())
}

fn collect_forward_headers(headers: &HeaderMap) -> Vec<Value> {
    headers
        .iter()
        .filter(|(k, _)| should_forward_client_header(k.as_str()))
        .map(|(k, v)| json!({"name": k.as_str(), "value": b64(v.as_bytes())}))
        .collect()
}

/// 组装转发给联邦对等节点的非保留请求头：
/// - 发生跨协议请求转换（`translated_headers` 为 `Some`）时，转发 `translate-request` 产出的请求头，
///   保留其注入的目标协议头（如 `anthropic-version`）且不泄漏其已剥离的源协议专有头；
/// - 未发生转换时回退至入站 `inbound_headers`；
/// - 两种路径均通过 [`should_forward_client_header`] 剥离凭据、逐跳、`x-zenpie-*` 与 `content-type`。
fn resolve_peer_forward_headers(
    inbound_headers: &HeaderMap,
    translated_headers: Option<&[Value]>,
) -> Vec<(HeaderName, HeaderValue)> {
    let mut out = Vec::new();
    match translated_headers {
        Some(wire_list) => {
            for item in wire_list {
                let (Some(name), Some(val_b64)) = (
                    item.get("name").and_then(Value::as_str),
                    item.get("value").and_then(Value::as_str),
                ) else {
                    continue;
                };
                if name.eq_ignore_ascii_case("content-type") || !should_forward_client_header(name)
                {
                    continue;
                }
                let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(val_b64) else {
                    continue;
                };
                if let (Ok(hn), Ok(hv)) = (
                    HeaderName::from_bytes(name.as_bytes()),
                    HeaderValue::from_bytes(&bytes),
                ) {
                    out.push((hn, hv));
                }
            }
        }
        None => {
            for (k, val) in inbound_headers {
                let name = k.as_str();
                if !name.eq_ignore_ascii_case("content-type") && should_forward_client_header(name)
                {
                    out.push((k.clone(), val.clone()));
                }
            }
        }
    }
    out
}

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

#[derive(Debug, Clone)]
struct OutcomeSession {
    session_key: String,
    route_model: String,
    first_user_hash: String,
}

struct OutcomeArgs<'a> {
    ok: bool,
    detail: &'a str,
    status: Option<u16>,
    error_code: Option<&'a str>,
    affinity_break: bool,
    failover_rebind: bool,
    clear_affinity: bool,
}

async fn report_outcome(
    s: &Shared,
    candidate: &RouteCandidate,
    session: &OutcomeSession,
    args: OutcomeArgs<'_>,
) {
    if s.bus.active(Slot::Router).is_some() {
        let now_ms = s.now_ms();
        let payload = if candidate.is_peer() {
            json!({"outcome": {
                "target": "peer",
                "peer_id": candidate.resolved_peer_id(),
                "model": candidate.model,
                "id": candidate.id,
                "ok": args.ok,
                "detail": args.detail,
                "status": args.status,
                "error_code": args.error_code,
                "session_key": session.session_key,
                "route_model": session.route_model,
                "first_user_hash": session.first_user_hash,
                "now_ms": now_ms,
                "affinity_break": args.affinity_break,
                "failover_rebind": args.failover_rebind,
                "clear_affinity": args.clear_affinity,
            }})
        } else {
            json!({"outcome": {
                "target": "provider",
                "plugin": candidate.plugin,
                "provider": candidate.provider,
                "model": candidate.model,
                "id": candidate.id,
                "ok": args.ok,
                "detail": args.detail,
                "status": args.status,
                "error_code": args.error_code,
                "session_key": session.session_key,
                "route_model": session.route_model,
                "first_user_hash": session.first_user_hash,
                "now_ms": now_ms,
                "affinity_break": args.affinity_break,
                "failover_rebind": args.failover_rebind,
                "clear_affinity": args.clear_affinity,
            }})
        };
        let _ = s
            .bus
            .invoke(
                &CallContext::host().with_budget(Duration::from_secs(5)),
                Slot::Router,
                "on-outcome",
                &serde_json::to_vec(&payload).unwrap_or_default(),
            )
            .await;
        return;
    }
    let outcome = zenpie_core::router::RouteOutcome {
        target: if candidate.is_peer() {
            "peer".into()
        } else {
            "provider".into()
        },
        plugin: (!candidate.plugin.is_empty()).then(|| candidate.plugin.clone()),
        provider: (!candidate.provider.is_empty()).then(|| candidate.provider.clone()),
        peer_id: candidate.resolved_peer_id().map(str::to_string),
        model: candidate.model.clone().unwrap_or_default(),
        ok: args.ok,
    };
    super::lock(&s.router_engine).record_outcome(&outcome);
}

async fn report_clear_affinity(s: &Shared, session: &OutcomeSession, detail: &str) {
    if s.bus.active(Slot::Router).is_none() {
        return;
    }
    let payload = json!({"outcome": {
        "target": "route",
        "ok": false,
        "detail": detail,
        "session_key": session.session_key,
        "route_model": session.route_model,
        "first_user_hash": session.first_user_hash,
        "now_ms": s.now_ms(),
        "affinity_break": true,
        "failover_rebind": false,
        "clear_affinity": true,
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

fn peer_hop(peer_id: &str, model: Option<&str>, outcome: &str, detail: Option<String>) -> TraceHop {
    TraceHop {
        peer_id: Some(peer_id.to_string()),
        model: model.map(str::to_string),
        detail,
        ..hop("peer", outcome)
    }
}

fn provider_hop(c: &RouteCandidate, outcome: &str, detail: Option<String>) -> TraceHop {
    TraceHop {
        plugin: Some(c.plugin.clone()).filter(|p| !p.is_empty()),
        provider: Some(c.provider.clone()).filter(|p| !p.is_empty()),
        model: c.model.clone(),
        detail,
        ..hop("provider", outcome)
    }
}

fn ms_since(t0: Instant) -> u64 {
    t0.elapsed().as_millis() as u64
}

/// SSE 单行缓冲上限，避免畸形超长行导致内存膨胀。
const MAX_SSE_LINE_BYTES: usize = 512 * 1024;
/// 非流式 JSON 响应遥测缓冲上限（超出后继续原样转发，但停止缓存解析）。
const MAX_JSON_TELEMETRY_BYTES: usize = 4 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TelemetryMode {
    Auto,
    Sse,
    Json,
}

/// 零延迟透传遥测跟踪器：边转发响应块边提取首字速度（TTFT）、Token 与 Cache 命中。
struct StreamTelemetryTracker {
    protocol: InferenceProtocol,
    mode: TelemetryMode,
    req_t0: Instant,
    first_chunk_ms: Option<u64>,
    ttft_ms: Option<u64>,
    line_buf: Vec<u8>,
    line_overflow: bool,
    json_buf: Vec<u8>,
    json_overflow: bool,
    input_tokens: Option<u64>,
    anthropic_uncached_input: Option<u64>,
    output_tokens: Option<u64>,
    cache_read_tokens: Option<u64>,
    cache_write_tokens: Option<u64>,
    served_model: Option<String>,
    reasoning_tokens: Option<u64>,
    reasoning_observed: bool,
    stop_reason: Option<String>,
    web_search_requests: Option<u32>,
    counted_ws_ids: BTreeSet<String>,
    gemini_ws_counted: bool,
}

impl StreamTelemetryTracker {
    fn new(protocol: InferenceProtocol, hint_sse: bool, req_t0: Instant) -> Self {
        Self {
            protocol,
            mode: if protocol.is_passthrough() {
                TelemetryMode::Json
            } else if hint_sse {
                TelemetryMode::Sse
            } else {
                TelemetryMode::Auto
            },
            req_t0,
            first_chunk_ms: None,
            ttft_ms: None,
            line_buf: Vec::new(),
            line_overflow: false,
            json_buf: Vec::new(),
            json_overflow: false,
            input_tokens: None,
            anthropic_uncached_input: None,
            output_tokens: None,
            cache_read_tokens: None,
            cache_write_tokens: None,
            served_model: None,
            reasoning_tokens: None,
            reasoning_observed: false,
            stop_reason: None,
            web_search_requests: None,
            counted_ws_ids: BTreeSet::new(),
            gemini_ws_counted: false,
        }
    }

    fn feed(&mut self, chunk: &[u8]) -> bool {
        self.feed_at(chunk, ms_since(self.req_t0))
    }

    /// 喂入一段原始响应字节；若本块首次观测到真实首字（TTFT 从 `None` 变为 `Some`）则返回 `true`。
    fn feed_at(&mut self, chunk: &[u8], now_ms: u64) -> bool {
        if chunk.is_empty() {
            return false;
        }
        let had_ttft = self.ttft_ms.is_some();
        self.first_chunk_ms.get_or_insert(now_ms);

        if self.mode == TelemetryMode::Auto {
            if let Some(pos) = chunk.iter().position(|b| !b.is_ascii_whitespace()) {
                let tail = &chunk[pos..];
                if tail.starts_with(b"data:") || tail.starts_with(b"event:") {
                    self.mode = TelemetryMode::Sse;
                } else {
                    self.mode = TelemetryMode::Json;
                }
            } else {
                return false;
            }
        }

        match self.mode {
            TelemetryMode::Sse => self.feed_sse(chunk, now_ms),
            TelemetryMode::Json => self.feed_json(chunk, now_ms),
            TelemetryMode::Auto => {}
        }

        !had_ttft && self.ttft_ms.is_some()
    }

    fn feed_sse(&mut self, chunk: &[u8], now_ms: u64) {
        for &b in chunk {
            if b == b'\n' {
                if !self.line_overflow && !self.line_buf.is_empty() {
                    let line = std::mem::take(&mut self.line_buf);
                    self.inspect_sse_line(&line, now_ms);
                } else {
                    self.line_buf.clear();
                    self.line_overflow = false;
                }
            } else if !self.line_overflow {
                if self.line_buf.len() < MAX_SSE_LINE_BYTES {
                    self.line_buf.push(b);
                } else {
                    self.line_overflow = true;
                    self.line_buf.clear();
                }
            }
        }
    }

    fn inspect_sse_line(&mut self, raw: &[u8], now_ms: u64) {
        let trimmed = raw.strip_suffix(b"\r").unwrap_or(raw);
        let Ok(line) = std::str::from_utf8(trimmed) else {
            return;
        };
        let Some(rest) = line.strip_prefix("data:") else {
            return;
        };
        let payload = rest.trim();
        if payload.is_empty() || payload == "[DONE]" {
            return;
        }
        if let Ok(val) = serde_json::from_str::<Value>(payload) {
            self.inspect_json_value(&val, now_ms, true);
        }
    }

    fn feed_json(&mut self, chunk: &[u8], now_ms: u64) {
        if !self.json_overflow {
            if self.json_buf.len().saturating_add(chunk.len()) <= MAX_JSON_TELEMETRY_BYTES {
                self.json_buf.extend_from_slice(chunk);
            } else {
                self.json_overflow = true;
                self.json_buf.clear();
            }
        }
        // Gemini 非 SSE 流式返回（JSON 数组分块）在首个内容块到达时即刻记录 TTFT
        if self.protocol == InferenceProtocol::Gemini
            && self.ttft_ms.is_none()
            && let Ok(s) = std::str::from_utf8(chunk)
            && (s.contains("\"text\"")
                || s.contains("\"functionCall\"")
                || s.contains("\"inlineData\""))
        {
            self.ttft_ms = Some(now_ms);
        }
    }

    fn inspect_json_value(&mut self, val: &Value, now_ms: u64, detect_ttft: bool) {
        match self.protocol {
            InferenceProtocol::OpenAiChat | InferenceProtocol::OpenAiResponses => {
                self.inspect_openai(val, now_ms, detect_ttft)
            }
            InferenceProtocol::Embeddings | InferenceProtocol::SystemOne => {
                self.inspect_passthrough_openai(val, now_ms, detect_ttft)
            }
            InferenceProtocol::Rerank => self.inspect_rerank(val, now_ms, detect_ttft),
            InferenceProtocol::Anthropic => self.inspect_anthropic(val, now_ms, detect_ttft),
            InferenceProtocol::Gemini => self.inspect_gemini(val, now_ms, detect_ttft),
        }
    }

    fn inspect_passthrough_openai(&mut self, val: &Value, now_ms: u64, detect_ttft: bool) {
        self.inspect_openai(val, now_ms, detect_ttft);
        if self.input_tokens.is_none()
            && self.output_tokens.is_none()
            && let Some(total) = val
                .get("usage")
                .or_else(|| val.pointer("/response/usage"))
                .and_then(|u| u.get("total_tokens"))
                .and_then(Value::as_u64)
        {
            self.input_tokens = Some(total);
        }
    }

    fn inspect_rerank(&mut self, val: &Value, now_ms: u64, detect_ttft: bool) {
        self.inspect_openai(val, now_ms, detect_ttft);
        if let Some(tokens) = val.pointer("/meta/tokens").filter(|v| v.is_object()) {
            if self.input_tokens.is_none()
                && let Some(v) = tokens.get("input_tokens").and_then(Value::as_u64)
            {
                self.input_tokens = Some(v);
            }
            if self.output_tokens.is_none()
                && let Some(v) = tokens.get("output_tokens").and_then(Value::as_u64)
            {
                self.output_tokens = Some(v);
            }
        }
        if self.input_tokens.is_none()
            && self.output_tokens.is_none()
            && let Some(total) = val
                .get("usage")
                .or_else(|| val.pointer("/response/usage"))
                .or_else(|| val.pointer("/meta/tokens"))
                .and_then(|u| u.get("total_tokens"))
                .and_then(Value::as_u64)
        {
            self.input_tokens = Some(total);
        }
    }

    fn inspect_openai(&mut self, val: &Value, now_ms: u64, detect_ttft: bool) {
        if detect_ttft && self.ttft_ms.is_none() && openai_has_first_token(val) {
            self.ttft_ms = Some(now_ms);
        }
        if let Some(m) = val
            .get("model")
            .or_else(|| val.pointer("/response/model"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            self.served_model = Some(m.to_string());
        }
        if let Some(choices) = val.get("choices").and_then(Value::as_array) {
            for ch in choices {
                if let Some(reason) = ch
                    .get("finish_reason")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    self.stop_reason = Some(reason.to_string());
                }
                for container in [ch.get("delta"), ch.get("message")].into_iter().flatten() {
                    if non_empty_str(container.get("reasoning_content"))
                        || non_empty_str(container.get("reasoning"))
                    {
                        self.reasoning_observed = true;
                    }
                }
            }
        }
        if let Some(kind) = val.get("type").and_then(Value::as_str) {
            if matches!(
                kind,
                "response.reasoning_text.delta" | "response.reasoning_summary_text.delta"
            ) && non_empty_str(val.get("delta"))
            {
                self.reasoning_observed = true;
            }
            if kind == "response.output_item.done"
                && let Some(item) = val.get("item")
                && item.get("type").and_then(Value::as_str) == Some("web_search_call")
            {
                let key = item
                    .get("id")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .unwrap_or_else(|| format!("ws_{}", self.counted_ws_ids.len()));
                if self.counted_ws_ids.insert(key) {
                    let next = self.counted_ws_ids.len() as u32;
                    self.web_search_requests =
                        Some(self.web_search_requests.map_or(next, |p| p.max(next)));
                }
            }
            if matches!(
                kind,
                "response.completed" | "response.incomplete" | "response.failed"
            ) && let Some(reason) = val
                .pointer("/response/incomplete_details/reason")
                .or_else(|| val.pointer("/response/status"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                self.stop_reason = Some(reason.to_string());
            }
        }
        if let Some(outputs) = val
            .get("output")
            .or_else(|| val.pointer("/response/output"))
            .and_then(Value::as_array)
        {
            if outputs
                .iter()
                .any(|o| o.get("type").and_then(Value::as_str) == Some("reasoning"))
            {
                self.reasoning_observed = true;
            }
            for (idx, item) in outputs.iter().enumerate() {
                if item.get("type").and_then(Value::as_str) == Some("web_search_call") {
                    let key = item
                        .get("id")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                        .unwrap_or_else(|| format!("ws_out_{idx}"));
                    if self.counted_ws_ids.insert(key) {
                        let next = self.counted_ws_ids.len() as u32;
                        self.web_search_requests =
                            Some(self.web_search_requests.map_or(next, |p| p.max(next)));
                    }
                }
            }
        }
        if self.stop_reason.is_none()
            && val.get("object").and_then(Value::as_str) == Some("response")
            && let Some(reason) = val
                .pointer("/incomplete_details/reason")
                .or_else(|| val.get("status"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
        {
            self.stop_reason = Some(reason.to_string());
        }
        let usage = val.get("usage").or_else(|| val.pointer("/response/usage"));
        if let Some(u) = usage.filter(|v| v.is_object()) {
            if let Some(v) = u
                .get("prompt_tokens")
                .or_else(|| u.get("input_tokens"))
                .and_then(Value::as_u64)
            {
                self.input_tokens = Some(v);
            }
            if let Some(v) = u
                .get("completion_tokens")
                .or_else(|| u.get("output_tokens"))
                .and_then(Value::as_u64)
            {
                self.output_tokens = Some(v);
            }
            if let Some(v) = u
                .pointer("/completion_tokens_details/reasoning_tokens")
                .or_else(|| u.pointer("/output_tokens_details/reasoning_tokens"))
                .and_then(Value::as_u64)
            {
                self.reasoning_tokens = Some(v);
                if v > 0 {
                    self.reasoning_observed = true;
                }
            }
            if let Some(v) = u
                .pointer("/prompt_tokens_details/cached_tokens")
                .or_else(|| u.pointer("/input_tokens_details/cached_tokens"))
                .or_else(|| u.get("prompt_cache_hit_tokens"))
                .or_else(|| u.get("cache_read_input_tokens"))
                .or_else(|| u.get("cached_tokens"))
                .and_then(Value::as_u64)
            {
                self.cache_read_tokens = Some(v);
            }
            if let Some(v) = u
                .pointer("/prompt_tokens_details/cache_creation_tokens")
                .or_else(|| u.pointer("/input_tokens_details/cache_creation_tokens"))
                .or_else(|| u.get("cache_creation_input_tokens"))
                .or_else(|| u.get("cache_write_input_tokens"))
                .and_then(Value::as_u64)
            {
                self.cache_write_tokens = Some(v);
            }
        }
    }

    fn inspect_anthropic(&mut self, val: &Value, now_ms: u64, detect_ttft: bool) {
        if detect_ttft && self.ttft_ms.is_none() && anthropic_has_first_token(val) {
            self.ttft_ms = Some(now_ms);
        }
        if let Some(m) = val
            .pointer("/message/model")
            .or_else(|| val.get("model"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            self.served_model = Some(m.to_string());
        }
        match val.get("type").and_then(Value::as_str) {
            Some("content_block_delta") => {
                if non_empty_str(val.pointer("/delta/thinking")) {
                    self.reasoning_observed = true;
                }
            }
            Some("content_block_start") => {
                let bty = val.pointer("/content_block/type").and_then(Value::as_str);
                if matches!(bty, Some("thinking" | "redacted_thinking")) {
                    self.reasoning_observed = true;
                }
                if bty == Some("server_tool_use")
                    && matches!(
                        val.pointer("/content_block/name").and_then(Value::as_str),
                        Some("web_search" | "deepseek_web_search")
                    )
                {
                    let key = val
                        .pointer("/content_block/id")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                        .unwrap_or_else(|| format!("anth_ws_{}", self.counted_ws_ids.len()));
                    if self.counted_ws_ids.insert(key) {
                        let next = self.counted_ws_ids.len() as u32;
                        self.web_search_requests =
                            Some(self.web_search_requests.map_or(next, |p| p.max(next)));
                    }
                }
            }
            _ => {}
        }
        if let Some(blocks) = val.get("content").and_then(Value::as_array) {
            if blocks.iter().any(|b| {
                matches!(
                    b.get("type").and_then(Value::as_str),
                    Some("thinking" | "redacted_thinking")
                )
            }) {
                self.reasoning_observed = true;
            }
            for (idx, b) in blocks.iter().enumerate() {
                if b.get("type").and_then(Value::as_str) == Some("server_tool_use")
                    && matches!(
                        b.get("name").and_then(Value::as_str),
                        Some("web_search" | "deepseek_web_search")
                    )
                {
                    let key = b
                        .get("id")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                        .unwrap_or_else(|| format!("anth_ws_body_{idx}"));
                    if self.counted_ws_ids.insert(key) {
                        let next = self.counted_ws_ids.len() as u32;
                        self.web_search_requests =
                            Some(self.web_search_requests.map_or(next, |p| p.max(next)));
                    }
                }
            }
        }
        if let Some(reason) = val
            .pointer("/delta/stop_reason")
            .or_else(|| val.pointer("/message/stop_reason"))
            .or_else(|| val.get("stop_reason"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            self.stop_reason = Some(reason.to_string());
        }
        for u in [val.pointer("/message/usage"), val.get("usage")]
            .into_iter()
            .flatten()
            .filter(|v| v.is_object())
        {
            if let Some(v) = u.get("input_tokens").and_then(Value::as_u64) {
                self.anthropic_uncached_input = Some(v);
            }
            if let Some(v) = u.get("output_tokens").and_then(Value::as_u64) {
                self.output_tokens = Some(self.output_tokens.map_or(v, |prev| prev.max(v)));
            }
            if let Some(v) = u
                .get("cache_read_input_tokens")
                .or_else(|| u.pointer("/prompt_tokens_details/cached_tokens"))
                .and_then(Value::as_u64)
            {
                self.cache_read_tokens = Some(v);
            }
            if let Some(v) = u.get("cache_creation_input_tokens").and_then(Value::as_u64) {
                self.cache_write_tokens = Some(v);
            }
            if let Some(ws) = u
                .pointer("/server_tool_use/web_search_requests")
                .and_then(Value::as_u64)
                .filter(|&n| n > 0)
            {
                let count = ws.min(u64::from(u32::MAX)) as u32;
                self.web_search_requests = Some(
                    self.web_search_requests
                        .map_or(count, |prev| prev.max(count)),
                );
            }
        }
    }

    fn inspect_gemini(&mut self, val: &Value, now_ms: u64, detect_ttft: bool) {
        if detect_ttft && self.ttft_ms.is_none() && gemini_has_first_token(val) {
            self.ttft_ms = Some(now_ms);
        }
        if let Some(m) = val
            .get("modelVersion")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            self.served_model = Some(m.to_string());
        }
        if let Some(cands) = val.get("candidates").and_then(Value::as_array) {
            for c in cands {
                if let Some(reason) = c
                    .get("finishReason")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    self.stop_reason = Some(reason.to_string());
                }
                if let Some(parts) = c.pointer("/content/parts").and_then(Value::as_array)
                    && parts
                        .iter()
                        .any(|p| p.get("thought").and_then(Value::as_bool) == Some(true))
                {
                    self.reasoning_observed = true;
                }
                if !self.gemini_ws_counted
                    && let Some(gm) = c
                        .get("groundingMetadata")
                        .or_else(|| c.get("grounding_metadata"))
                {
                    let q_count = gm
                        .get("webSearchQueries")
                        .or_else(|| gm.get("web_search_queries"))
                        .and_then(Value::as_array)
                        .map_or(0, Vec::len);
                    let has_chunks = gm
                        .get("groundingChunks")
                        .or_else(|| gm.get("grounding_chunks"))
                        .and_then(Value::as_array)
                        .is_some_and(|a| !a.is_empty());
                    let count = q_count.max(usize::from(has_chunks)) as u32;
                    if count > 0 {
                        self.gemini_ws_counted = true;
                        self.web_search_requests = Some(
                            self.web_search_requests
                                .map_or(count, |prev| prev.max(count)),
                        );
                    }
                }
            }
        }
        if let Some(um) = val.get("usageMetadata").filter(|v| v.is_object()) {
            if let Some(v) = um.get("promptTokenCount").and_then(Value::as_u64) {
                self.input_tokens = Some(v);
            }
            let cand = um.get("candidatesTokenCount").and_then(Value::as_u64);
            let thoughts = um.get("thoughtsTokenCount").and_then(Value::as_u64);
            if let Some(t) = thoughts {
                self.reasoning_tokens = Some(t);
                if t > 0 {
                    self.reasoning_observed = true;
                }
            }
            if cand.is_some() || thoughts.is_some() {
                self.output_tokens = Some(cand.unwrap_or(0).saturating_add(thoughts.unwrap_or(0)));
            }
            if let Some(v) = um.get("cachedContentTokenCount").and_then(Value::as_u64) {
                self.cache_read_tokens = Some(v);
            }
        }
    }

    fn resolved_input_tokens(&self) -> Option<u64> {
        match self.protocol {
            InferenceProtocol::Anthropic => {
                if self.anthropic_uncached_input.is_some()
                    || self.cache_read_tokens.is_some()
                    || self.cache_write_tokens.is_some()
                {
                    Some(
                        self.anthropic_uncached_input
                            .unwrap_or(0)
                            .saturating_add(self.cache_read_tokens.unwrap_or(0))
                            .saturating_add(self.cache_write_tokens.unwrap_or(0)),
                    )
                } else {
                    None
                }
            }
            InferenceProtocol::OpenAiChat
            | InferenceProtocol::OpenAiResponses
            | InferenceProtocol::Gemini
            | InferenceProtocol::Embeddings
            | InferenceProtocol::Rerank
            | InferenceProtocol::SystemOne => self.input_tokens,
        }
    }

    fn snapshot_in_flight(&self) -> TraceTelemetry {
        TraceTelemetry {
            total_ms: None,
            ttft_ms: self.ttft_ms,
            input_tokens: self.resolved_input_tokens(),
            output_tokens: self.output_tokens,
            cache_read_tokens: self.cache_read_tokens,
            cache_write_tokens: self.cache_write_tokens,
            served_model: self.served_model.clone(),
            reasoning_tokens: self.reasoning_tokens,
            reasoning_observed: self.reasoning_observed,
            stop_reason: self.stop_reason.clone(),
            web_search_requests: self.web_search_requests,
            web_search_mode: None,
        }
    }

    fn finish(self) -> TraceTelemetry {
        let end_ms = ms_since(self.req_t0);
        self.finish_at(end_ms)
    }

    fn finish_at(mut self, end_ms: u64) -> TraceTelemetry {
        match self.mode {
            TelemetryMode::Sse => {
                if !self.line_overflow && !self.line_buf.is_empty() {
                    let line = std::mem::take(&mut self.line_buf);
                    self.inspect_sse_line(&line, end_ms);
                }
            }
            TelemetryMode::Json => {
                if !self.json_overflow && !self.json_buf.is_empty() {
                    let raw = std::mem::take(&mut self.json_buf);
                    if let Ok(val) = serde_json::from_slice::<Value>(&raw) {
                        match val {
                            Value::Array(items) => {
                                for item in &items {
                                    self.inspect_json_value(item, end_ms, false);
                                }
                            }
                            other => self.inspect_json_value(&other, end_ms, false),
                        }
                    }
                }
            }
            TelemetryMode::Auto => {}
        }
        TraceTelemetry {
            total_ms: Some(end_ms),
            ttft_ms: self.ttft_ms.or(self.first_chunk_ms),
            input_tokens: self.resolved_input_tokens(),
            output_tokens: self.output_tokens,
            cache_read_tokens: self.cache_read_tokens,
            cache_write_tokens: self.cache_write_tokens,
            served_model: self.served_model,
            reasoning_tokens: self.reasoning_tokens,
            reasoning_observed: self.reasoning_observed,
            stop_reason: self.stop_reason,
            web_search_requests: self.web_search_requests,
            web_search_mode: None,
        }
    }
}

fn non_empty_str(v: Option<&Value>) -> bool {
    v.and_then(Value::as_str).is_some_and(|s| !s.is_empty())
}

fn openai_has_first_token(val: &Value) -> bool {
    if let Some(choices) = val.get("choices").and_then(Value::as_array) {
        for ch in choices {
            if let Some(delta) = ch.get("delta")
                && (non_empty_str(delta.get("content"))
                    || non_empty_str(delta.get("reasoning_content"))
                    || non_empty_str(delta.get("reasoning"))
                    || delta
                        .get("tool_calls")
                        .and_then(Value::as_array)
                        .is_some_and(|a| !a.is_empty())
                    || delta.get("function_call").is_some_and(|v| !v.is_null()))
            {
                return true;
            }
        }
    }
    if let Some(kind) = val.get("type").and_then(Value::as_str) {
        if matches!(
            kind,
            "response.output_text.delta"
                | "response.reasoning_text.delta"
                | "response.reasoning_summary_text.delta"
                | "response.function_call_arguments.delta"
                | "response.refusal.delta"
        ) {
            return non_empty_str(val.get("delta"));
        }
        if kind == "response.content_part.added" {
            return true;
        }
    }
    false
}

fn anthropic_has_first_token(val: &Value) -> bool {
    match val.get("type").and_then(Value::as_str) {
        Some("content_block_delta") => {
            let Some(delta) = val.get("delta") else {
                return false;
            };
            non_empty_str(delta.get("text"))
                || non_empty_str(delta.get("thinking"))
                || non_empty_str(delta.get("partial_json"))
        }
        Some("content_block_start") => {
            matches!(
                val.pointer("/content_block/type").and_then(Value::as_str),
                Some("tool_use" | "server_tool_use")
            )
        }
        _ => false,
    }
}

fn gemini_has_first_token(val: &Value) -> bool {
    val.get("candidates")
        .and_then(Value::as_array)
        .is_some_and(|cands| {
            cands.iter().any(|c| {
                c.pointer("/content/parts")
                    .and_then(Value::as_array)
                    .is_some_and(|parts| {
                        parts.iter().any(|p| {
                            non_empty_str(p.get("text"))
                                || p.get("functionCall").is_some_and(|v| !v.is_null())
                                || p.get("inlineData").is_some_and(|v| !v.is_null())
                        })
                    })
            })
        })
}

/// Parse inbound reasoning/thinking effort from any of the 4 supported protocols.
fn extract_inbound_reasoning_effort(protocol: InferenceProtocol, req: &Value) -> Option<String> {
    let clean = |v: Option<&Value>| -> Option<String> {
        v.and_then(Value::as_str)
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty() && s != "default")
    };
    let format_budget = |budget: i64| -> Option<String> {
        if budget == 0 {
            Some("off".to_string())
        } else if budget < 0 {
            Some("auto".to_string())
        } else if budget >= 1000 {
            Some(format!("budget:{}k", budget / 1000))
        } else {
            Some(format!("budget:{budget}"))
        }
    };
    match protocol {
        InferenceProtocol::OpenAiChat => clean(req.get("reasoning_effort"))
            .or_else(|| clean(req.pointer("/reasoning/effort")))
            .or_else(|| clean(req.pointer("/output_config/effort"))),
        InferenceProtocol::OpenAiResponses => {
            clean(req.pointer("/reasoning/effort")).or_else(|| clean(req.get("reasoning_effort")))
        }
        InferenceProtocol::Anthropic => {
            if let Some(e) = clean(req.pointer("/output_config/effort")) {
                return Some(e);
            }
            let thinking = req.get("thinking")?;
            match thinking.get("type").and_then(Value::as_str) {
                Some("disabled") => Some("off".to_string()),
                Some("adaptive") => Some("auto".to_string()),
                Some("enabled") => thinking
                    .get("budget_tokens")
                    .and_then(Value::as_i64)
                    .and_then(format_budget)
                    .or_else(|| Some("auto".to_string())),
                _ => None,
            }
        }
        InferenceProtocol::Gemini => {
            let tc = req
                .pointer("/generationConfig/thinkingConfig")
                .or_else(|| req.pointer("/generationConfig/thinking_config"))
                .or_else(|| req.pointer("/generation_config/thinking_config"))?;
            if let Some(lvl) = clean(tc.get("thinkingLevel").or_else(|| tc.get("thinking_level"))) {
                return Some(lvl);
            }
            tc.get("thinkingBudget")
                .or_else(|| tc.get("thinking_budget"))
                .and_then(Value::as_i64)
                .and_then(format_budget)
        }
        InferenceProtocol::Embeddings
        | InferenceProtocol::Rerank
        | InferenceProtocol::SystemOne => None,
    }
}

/// Safety-disable warning codes emitted by `protocol.translate-request` when target-protocol
/// invariants forbid enabling extended thinking on the translated payload.
const PROTOCOL_THINKING_SAFETY_DISABLE_WARNINGS: &[&str] = &[
    "disabled:thinking_with_forced_tool_choice",
    "disabled:thinking_missing_history_signature",
    "disabled:thinking_max_tokens_too_small",
];

fn is_enabling_reasoning_effort(effort: &str) -> bool {
    let eff = effort.trim().to_ascii_lowercase();
    !eff.is_empty() && !matches!(eff.as_str(), "default" | "off" | "none")
}

fn has_protocol_thinking_safety_disable(warnings: &[String]) -> bool {
    warnings.iter().any(|w| {
        let trimmed = w.trim();
        PROTOCOL_THINKING_SAFETY_DISABLE_WARNINGS
            .iter()
            .any(|code| {
                trimmed == *code
                    || trimmed
                        .strip_prefix(code)
                        .is_some_and(|rest| rest.starts_with(':') || rest.starts_with(' '))
            })
    })
}

fn should_skip_post_translation_effort(warnings: &[String], effort: &str) -> bool {
    has_protocol_thinking_safety_disable(warnings) && is_enabling_reasoning_effort(effort)
}

fn anthropic_has_forced_tool_choice(obj: &serde_json::Map<String, Value>) -> bool {
    let Some(tc) = obj.get("tool_choice") else {
        return false;
    };
    let raw_type = tc
        .as_object()
        .and_then(|m| m.get("type").and_then(Value::as_str))
        .or_else(|| tc.as_str());
    raw_type.is_some_and(|ty| {
        matches!(
            ty.trim().to_ascii_lowercase().as_str(),
            "any" | "tool" | "required"
        )
    })
}

/// Check whether the active tool-call loop at the tail of Anthropic `messages` contains an
/// `assistant` turn with `tool_use` whose content blocks do NOT start with `"thinking"` or
/// `"redacted_thinking"`.
fn anthropic_tail_tool_loop_missing_thinking(obj: &serde_json::Map<String, Value>) -> bool {
    let Some(messages) = obj.get("messages").and_then(Value::as_array) else {
        return false;
    };
    let mut idx = messages.len();
    while idx > 0 {
        let role = messages[idx - 1]
            .get("role")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if role == "user" {
            let end = idx;
            while idx > 0 && messages[idx - 1].get("role").and_then(Value::as_str) == Some("user") {
                idx -= 1;
            }
            let has_tool_result = messages[idx..end].iter().any(|m| {
                m.get("content")
                    .and_then(Value::as_array)
                    .is_some_and(|blocks| {
                        blocks
                            .iter()
                            .any(|b| b.get("type").and_then(Value::as_str) == Some("tool_result"))
                    })
            });
            if !has_tool_result {
                break;
            }
        } else if role == "assistant" {
            idx -= 1;
            let Some(blocks) = messages[idx].get("content").and_then(Value::as_array) else {
                break;
            };
            let has_tool_use = blocks.iter().any(|b| {
                matches!(
                    b.get("type").and_then(Value::as_str),
                    Some("tool_use" | "server_tool_use" | "mcp_tool_use")
                )
            });
            if !has_tool_use {
                break;
            }
            let starts_with_thinking = blocks.first().is_some_and(|first| {
                matches!(
                    first.get("type").and_then(Value::as_str),
                    Some("thinking" | "redacted_thinking")
                )
            });
            if !starts_with_thinking {
                return true;
            }
        } else {
            break;
        }
    }
    false
}

fn bare_model_lower_for_inject(model_id: &str) -> String {
    let mut s = model_id.trim().to_ascii_lowercase();
    if s.starts_with('[')
        && let Some(end) = s.find(']')
    {
        let tail = s[end + 1..].trim();
        if !tail.is_empty() {
            s = tail.to_string();
        }
    }
    s.rsplit_once('/')
        .map_or(s.as_str(), |(_, t)| t)
        .to_string()
}

fn legacy_budget_for_effort(eff: &str) -> u64 {
    match eff {
        "minimal" => 1_024,
        "low" => 4_096,
        "medium" => 10_000,
        "high" => 24_000,
        "xhigh" => 28_000,
        "max" => 31_999,
        _ => 10_000,
    }
}

fn is_responses_none_capable(model_id: &str) -> bool {
    if is_openai_adaptive_none_model(model_id) {
        return true;
    }
    let bare = bare_model_lower_for_inject(model_id);
    bare.starts_with("gpt-5.3-codex")
        || bare.starts_with("gpt-5.4-codex")
        || bare.starts_with("gpt-5.5-codex")
}

fn ensure_include_encrypted_reasoning(obj: &mut serde_json::Map<String, Value>) {
    let entry = obj
        .entry("include".to_string())
        .or_insert_with(|| json!([]));
    if !entry.is_array() {
        *entry = json!([]);
    }
    if let Some(arr) = entry.as_array_mut()
        && !arr
            .iter()
            .any(|v| v.as_str() == Some("reasoning.encrypted_content"))
    {
        arr.push(json!("reasoning.encrypted_content"));
    }
}

/// Inject a canonical reasoning effort level into an outbound JSON body formatted for `target_protocol`.
fn inject_reasoning_effort(
    body: &mut Value,
    target_protocol: &str,
    model_id: &str,
    max_output: Option<u64>,
    effort: &str,
) {
    let Some(obj) = body.as_object_mut() else {
        return;
    };
    let eff = effort.trim().to_ascii_lowercase();
    if eff.is_empty() || eff == "default" {
        return;
    }
    let is_off = eff == "off" || eff == "none";
    let bare = bare_model_lower_for_inject(model_id);
    let proto = normalize_protocol(target_protocol);
    match proto.as_str() {
        "openai_chat" => {
            if bare.starts_with("glm-") {
                if is_off {
                    obj.remove("reasoning_effort");
                    if is_glm_always_thinking_model(model_id) {
                        obj.remove("thinking");
                    } else {
                        obj.insert("thinking".into(), json!({"type": "disabled"}));
                    }
                } else if is_glm_effort_model(model_id) {
                    obj.insert(
                        "thinking".into(),
                        json!({"type": "enabled", "clear_thinking": false}),
                    );
                    obj.insert("reasoning_effort".into(), json!(eff));
                } else {
                    obj.remove("reasoning_effort");
                    obj.insert("thinking".into(), json!({"type": "enabled"}));
                }
            } else if bare.starts_with("deepseek-") {
                let is_always =
                    bare.starts_with("deepseek-r1") || bare.starts_with("deepseek-reasoner");
                let is_effort =
                    bare.starts_with("deepseek-v4") || bare.starts_with("deepseek-flash");
                if is_off {
                    obj.remove("reasoning_effort");
                    if is_always || bare.ends_with("-chat") {
                        obj.remove("thinking");
                    } else {
                        obj.insert("thinking".into(), json!({"type": "disabled"}));
                    }
                } else {
                    obj.insert("thinking".into(), json!({"type": "enabled"}));
                    if is_effort {
                        obj.insert("reasoning_effort".into(), json!(eff));
                    } else {
                        obj.remove("reasoning_effort");
                    }
                }
            } else if bare.starts_with("qwen") || bare.starts_with("qwq") || bare.starts_with("qvq")
            {
                obj.remove("reasoning_effort");
                let stream = obj.get("stream").and_then(Value::as_bool).unwrap_or(false);
                if !stream || is_off {
                    obj.insert("enable_thinking".into(), json!(false));
                    obj.remove("thinking_budget");
                } else {
                    obj.insert("enable_thinking".into(), json!(true));
                    obj.insert(
                        "thinking_budget".into(),
                        json!(legacy_budget_for_effort(&eff)),
                    );
                }
            } else if bare.starts_with("gemini-") {
                obj.remove("reasoning_effort");
                let is_flash = bare.contains("flash");
                let tc = if is_off {
                    if is_gemini_3_or_newer(model_id) {
                        let lvl = if is_flash { "minimal" } else { "low" };
                        json!({"include_thoughts": false, "thinking_level": lvl})
                    } else if bare.contains("gemini-2.5-pro") {
                        json!({"include_thoughts": false, "thinking_budget": 128})
                    } else {
                        json!({"include_thoughts": false, "thinking_budget": 0})
                    }
                } else if is_gemini_3_or_newer(model_id) {
                    let lvl = match eff.as_str() {
                        "minimal" => {
                            if is_flash {
                                "minimal"
                            } else {
                                "low"
                            }
                        }
                        "low" => "low",
                        "medium" => "medium",
                        "xhigh" | "max" if is_gemini_4_xhigh_model(model_id) => "xhigh",
                        _ => "high",
                    };
                    json!({"include_thoughts": true, "thinking_level": lvl})
                } else {
                    let budget: i64 = match eff.as_str() {
                        "minimal" => 1024,
                        "low" => 4096,
                        "medium" => 8192,
                        "high" => 16384,
                        _ => 24576,
                    };
                    json!({"include_thoughts": true, "thinking_budget": budget})
                };
                let eb = obj
                    .entry("extra_body".to_string())
                    .or_insert_with(|| json!({}));
                if !eb.is_object() {
                    *eb = json!({});
                }
                if let Some(eb_obj) = eb.as_object_mut() {
                    let g = eb_obj
                        .entry("google".to_string())
                        .or_insert_with(|| json!({}));
                    if !g.is_object() {
                        *g = json!({});
                    }
                    if let Some(g_obj) = g.as_object_mut() {
                        g_obj.insert("thinking_config".into(), tc);
                    }
                }
            } else if bare.starts_with("kimi-") {
                let is_toggle = bare.starts_with("kimi-k2.5")
                    || bare.starts_with("kimi-k2-5")
                    || bare.starts_with("kimi-k2.6")
                    || bare.starts_with("kimi-k2-6")
                    || bare.starts_with("kimi-for-coding");
                let is_k3 = bare.starts_with("kimi-k3");
                if is_toggle {
                    obj.remove("reasoning_effort");
                    obj.insert(
                        "thinking".into(),
                        json!({"type": if is_off { "disabled" } else { "enabled" }}),
                    );
                } else if is_k3 {
                    if is_off {
                        obj.remove("reasoning_effort");
                        obj.insert("thinking".into(), json!({"type": "disabled"}));
                    } else {
                        obj.remove("thinking");
                        obj.insert("reasoning_effort".into(), json!(eff));
                    }
                } else {
                    obj.remove("reasoning_effort");
                }
            } else if is_off {
                if is_openai_adaptive_none_model(model_id) {
                    obj.insert("reasoning_effort".into(), json!("none"));
                } else {
                    obj.remove("reasoning_effort");
                }
            } else {
                obj.insert("reasoning_effort".into(), json!(eff));
            }
        }
        "openai_responses" => {
            if is_off {
                if is_responses_none_capable(model_id) {
                    let reasoning = obj
                        .entry("reasoning".to_string())
                        .or_insert_with(|| json!({}));
                    if !reasoning.is_object() {
                        *reasoning = json!({});
                    }
                    if let Some(r_obj) = reasoning.as_object_mut() {
                        r_obj.insert("effort".into(), json!("none"));
                    }
                } else {
                    obj.remove("reasoning");
                }
            } else {
                let reasoning = obj
                    .entry("reasoning".to_string())
                    .or_insert_with(|| json!({}));
                if !reasoning.is_object() {
                    *reasoning = json!({});
                }
                if let Some(r_obj) = reasoning.as_object_mut() {
                    r_obj.insert("effort".into(), json!(eff));
                    if !r_obj.contains_key("summary") {
                        r_obj.insert("summary".into(), json!("auto"));
                    }
                }
                ensure_include_encrypted_reasoning(obj);
            }
        }
        "anthropic" => {
            if is_off {
                if is_claude_sonnet_5_5_model(model_id) {
                    obj.insert("thinking".into(), json!({"type": "between_tools"}));
                    if let Some(oc) = obj.get_mut("output_config").and_then(Value::as_object_mut) {
                        oc.remove("effort");
                    }
                } else if is_claude_always_thinking_model(model_id) {
                    obj.remove("thinking");
                    let oc = obj
                        .entry("output_config".to_string())
                        .or_insert_with(|| json!({}));
                    if !oc.is_object() {
                        *oc = json!({});
                    }
                    if let Some(oc_obj) = oc.as_object_mut() {
                        oc_obj.insert("effort".into(), json!("low"));
                    }
                } else if is_glm_always_thinking_model(model_id)
                    || is_minimax_fixed_thinking_model(model_id)
                {
                    obj.remove("thinking");
                    if let Some(oc) = obj.get_mut("output_config").and_then(Value::as_object_mut) {
                        oc.remove("effort");
                    }
                } else {
                    obj.insert("thinking".into(), json!({"type": "disabled"}));
                    if let Some(oc) = obj.get_mut("output_config").and_then(Value::as_object_mut) {
                        oc.remove("effort");
                    }
                }
            } else {
                let adaptive = is_anthropic_adaptive_model(model_id);
                let glm_effort = is_glm_effort_model(model_id);
                let max_tokens_too_small = !adaptive
                    && !glm_effort
                    && obj
                        .get("max_tokens")
                        .filter(|v| !v.is_null())
                        .is_some_and(|v| {
                            v.as_u64().map_or_else(
                                || v.as_i64().is_some_and(|n| n <= 1024),
                                |n| n <= 1024,
                            )
                        });
                if anthropic_has_forced_tool_choice(obj)
                    || anthropic_tail_tool_loop_missing_thinking(obj)
                    || max_tokens_too_small
                {
                    return;
                }
                obj.remove("temperature");
                obj.remove("top_p");
                obj.remove("top_k");
                if adaptive {
                    let display = obj
                        .get("thinking")
                        .and_then(|t| t.get("display"))
                        .filter(|v| !v.is_null() && v.as_str().is_none_or(|s| !s.trim().is_empty()))
                        .cloned()
                        .unwrap_or_else(|| json!("summarized"));
                    obj.insert(
                        "thinking".into(),
                        json!({"type": "adaptive", "display": display}),
                    );
                    let effective_eff = if eff == "xhigh" && is_claude_4_6_model(model_id) {
                        "high"
                    } else {
                        eff.as_str()
                    };
                    let oc = obj
                        .entry("output_config".to_string())
                        .or_insert_with(|| json!({}));
                    if !oc.is_object() {
                        *oc = json!({});
                    }
                    if let Some(oc_obj) = oc.as_object_mut() {
                        oc_obj.insert("effort".into(), json!(effective_eff));
                    }
                } else if glm_effort {
                    obj.insert("thinking".into(), json!({"type": "enabled"}));
                    let glm_eff = match eff.as_str() {
                        "minimal" | "low" | "medium" => "low",
                        "high" | "xhigh" => "high",
                        "max" => "max",
                        _ => "high",
                    };
                    let oc = obj
                        .entry("output_config".to_string())
                        .or_insert_with(|| json!({}));
                    if !oc.is_object() {
                        *oc = json!({});
                    }
                    if let Some(oc_obj) = oc.as_object_mut() {
                        oc_obj.insert("effort".into(), json!(glm_eff));
                    }
                } else {
                    let body_max = obj.get("max_tokens").and_then(Value::as_u64);
                    let ceiling = max_output
                        .or(body_max)
                        .map(|m| m.saturating_sub(1))
                        .unwrap_or(31_999)
                        .clamp(1024, 31_999);
                    let mut budget = legacy_budget_for_effort(&eff).clamp(1024, ceiling);
                    if let Some(mt) = body_max
                        && mt > 1024
                    {
                        budget = budget.min(mt - 1).max(1024);
                    }
                    obj.insert(
                        "thinking".into(),
                        json!({"type": "enabled", "budget_tokens": budget}),
                    );
                }
            }
        }
        "gemini" => {
            let is_flash = bare.contains("flash");
            let gen_cfg = obj
                .entry("generationConfig".to_string())
                .or_insert_with(|| json!({}));
            if !gen_cfg.is_object() {
                *gen_cfg = json!({});
            }
            if let Some(gc_obj) = gen_cfg.as_object_mut() {
                let tc = gc_obj
                    .entry("thinkingConfig".to_string())
                    .or_insert_with(|| json!({}));
                if !tc.is_object() {
                    *tc = json!({});
                }
                if let Some(tc_obj) = tc.as_object_mut() {
                    if is_off {
                        if is_gemini_3_or_newer(model_id) {
                            let lvl = if is_flash { "minimal" } else { "low" };
                            tc_obj.remove("thinkingBudget");
                            tc_obj.insert("thinkingLevel".into(), json!(lvl));
                            tc_obj.insert("includeThoughts".into(), json!(false));
                        } else {
                            let off_budget: i64 = if bare.contains("gemini-2.5-pro") {
                                128
                            } else {
                                0
                            };
                            tc_obj.remove("thinkingLevel");
                            tc_obj.insert("thinkingBudget".into(), json!(off_budget));
                            tc_obj.insert("includeThoughts".into(), json!(false));
                        }
                    } else if is_gemini_3_or_newer(model_id) {
                        let lvl = match eff.as_str() {
                            "minimal" => {
                                if is_flash {
                                    "minimal"
                                } else {
                                    "low"
                                }
                            }
                            "low" => "low",
                            "medium" => "medium",
                            "xhigh" | "max" if is_gemini_4_xhigh_model(model_id) => "xhigh",
                            _ => "high",
                        };
                        tc_obj.remove("thinkingBudget");
                        tc_obj.insert("thinkingLevel".into(), json!(lvl));
                        tc_obj.insert("includeThoughts".into(), json!(true));
                    } else {
                        let budget: i64 = match eff.as_str() {
                            "minimal" => 1024,
                            "low" => 4096,
                            "medium" => 8192,
                            "high" => 16384,
                            _ => 24576,
                        };
                        tc_obj.remove("thinkingLevel");
                        tc_obj.insert("thinkingBudget".into(), json!(budget));
                        tc_obj.insert("includeThoughts".into(), json!(true));
                    }
                }
            }
        }
        _ => {}
    }
}

/// Maximum number of `(provider_id, model)` entries held in the Tier 4 HTTP 400 effort clamp cache.
const MAX_EFFORT_CLAMP_ENTRIES: usize = 512;

fn effort_clamp_get(s: &Shared, provider_id: &str, model_id: &str) -> Option<Vec<String>> {
    super::lock(&s.effort_clamp)
        .get(&(provider_id.to_string(), model_id.to_string()))
        .cloned()
}

fn effort_clamp_put(s: &Shared, provider_id: &str, model_id: &str, accepted: Vec<String>) {
    if accepted.is_empty() {
        return;
    }
    let mut cache = super::lock(&s.effort_clamp);
    if cache.len() >= MAX_EFFORT_CLAMP_ENTRIES
        && !cache.contains_key(&(provider_id.to_string(), model_id.to_string()))
        && let Some(first_key) = cache.keys().next().cloned()
    {
        cache.remove(&first_key);
    }
    cache.insert((provider_id.to_string(), model_id.to_string()), accepted);
}

/// Inspect an upstream HTTP 400 body to detect an effort-level refusal and extract the supported
/// canonical effort values named in the error message (Magpie `effort_clamp.go` Tier 4 pattern).
fn parse_effort_refusal_accepted(body: &[u8], sent_effort: &str) -> Option<Vec<String>> {
    let text = std::str::from_utf8(body).ok()?;
    let lower = text.to_ascii_lowercase();
    let mentions_effort = lower.contains("effort")
        || lower.contains("reasoning")
        || lower.contains("thinking_level")
        || lower.contains("thinkinglevel")
        || lower.contains("thinking");
    if !mentions_effort {
        return None;
    }
    let sent = sent_effort.trim().to_ascii_lowercase();
    // Focus on the clause after keywords like "supported", "allowed", "valid", "one of", "expected",
    // falling back to the full error text if none of those markers appear.
    let search_slice = [
        "must be one of",
        "one of",
        "supported values",
        "allowed values",
        "valid values",
        "supported",
        "allowed",
        "expected",
    ]
    .iter()
    .find_map(|marker| lower.find(marker).map(|idx| &lower[idx + marker.len()..]))
    .unwrap_or(&lower);

    let mut found = Vec::new();
    for token in search_slice.split(|c: char| !c.is_ascii_alphanumeric()) {
        if token.is_empty() || token == sent {
            continue;
        }
        if EFFORT_ORDER.contains(&token) {
            found.push(token.to_string());
        }
    }
    let normalized = normalize_effort_list(&found);
    (!normalized.is_empty()).then_some(normalized)
}

fn summarize_error_text(s: &Shared, extra_secrets: &[&str], raw: &str) -> String {
    let redacted = redact_observer_text(&s.keypools, extra_secrets, raw);
    let compact: String = redacted.split_whitespace().collect::<Vec<_>>().join(" ");
    compact.chars().take(240).collect()
}

/// 用零缓冲透传通道包裹响应体：每个字节块立即转发给客户端，同时提取 TTFT / Token / Cache 回填追踪。
fn wrap_telemetry_body(
    s: Arc<Shared>,
    request_id: String,
    protocol: InferenceProtocol,
    hint_sse: bool,
    req_t0: Instant,
    mut resp: PipelineResponse,
) -> PipelineResponse {
    if !resp.status.is_success() {
        return resp;
    }
    let mut inner_body = std::mem::replace(&mut resp.body, Body::empty());
    let inner_hold = std::mem::take(&mut resp.hold);
    let (tx, observed_body) = Body::channel(zenpie_host::wasm::PIPE_CAPACITY);
    let instance_id = s.instance_id().to_string();
    tokio::spawn(async move {
        let _hold = inner_hold;
        let mut tracker = StreamTelemetryTracker::new(protocol, hint_sse, req_t0);
        let mut pushed_ttft = false;
        while let Some(item) = inner_body.next_chunk().await {
            match item {
                Ok(chunk) => {
                    let newly_got_ttft = tracker.feed(&chunk);
                    let send_ok = tx.send(Ok(chunk)).await.is_ok();
                    if newly_got_ttft && !pushed_ttft && tracker.mode == TelemetryMode::Sse {
                        pushed_ttft = true;
                        s.traces.update_telemetry(
                            &request_id,
                            &instance_id,
                            tracker.snapshot_in_flight(),
                        );
                    }
                    if !send_ok {
                        break;
                    }
                }
                Err(e) => {
                    let _ = tx.send(Err(e)).await;
                    break;
                }
            }
        }
        let final_tel = tracker.finish();
        s.traces
            .update_telemetry(&request_id, &instance_id, final_tel);
    });
    resp.body = observed_body;
    resp
}

/// 模型代理入口：处理请求并为通过鉴权的调用留下一条追踪记录（08 规范 §6.2）。
async fn proxy(
    s: Arc<Shared>,
    headers: HeaderMap,
    body: Bytes,
    protocol: InferenceProtocol,
    path: &str,
    gemini: Option<GeminiTarget>,
) -> Response {
    let mut tb = TraceBuilder::new_at(s.instance_id(), "inference", s.now_ms());
    tb.trace.protocol = Some(protocol.as_str().to_string());
    let mut trace_pushed = false;
    let resp = proxy_inner(
        Arc::clone(&s),
        headers,
        body,
        protocol,
        path,
        gemini.as_ref(),
        &mut tb,
        &mut trace_pushed,
    )
    .await;
    // 未通过鉴权的请求不记录，避免匿名请求冲刷环形缓冲；已由流式遥测前推入的不再重复写入
    if !trace_pushed && tb.trace.key_id.is_some() {
        let rid = resp
            .headers()
            .get(federation_headers::REQUEST_ID)
            .and_then(|v| v.to_str().ok())
            .map(str::to_string);
        s.traces
            .push(tb.finish(resp.status().as_u16(), rid.as_deref()));
    }
    resp
}

struct DispatchMeta {
    target_type: &'static str,
    target_id: Option<String>,
    zone: String,
    cross_zone_fallback: bool,
    upstream_protocol: Option<String>,
    translated: bool,
    stream: bool,
}

#[allow(clippy::too_many_arguments)]
async fn proxy_inner(
    s: Arc<Shared>,
    mut headers: HeaderMap,
    mut body: Bytes,
    protocol: InferenceProtocol,
    path: &str,
    gemini: Option<&GeminiTarget>,
    tb: &mut TraceBuilder,
    trace_pushed: &mut bool,
) -> Response {
    let query_key = gemini.and_then(|g| g.query_api_key.as_deref());
    let caller = match authenticate_for(&s, &headers, query_key, protocol) {
        Ok(c) => c,
        Err(r) => return r,
    };
    let req_t0 = Instant::now();
    let presented_key = presented_api_key_with_query(&headers, query_key).map(str::to_string);
    let extra_secrets: Vec<&str> = presented_key.iter().map(String::as_str).collect();
    tb.trace.key_id = Some(caller.key_id.clone());
    let fed = match check_federation_headers_for(&s, &headers, protocol) {
        Ok(f) => f,
        Err(r) => return r,
    };
    let effective_agent = caller.agent.clone().or_else(|| fed.agent_hint.clone());
    tb.trace.request_id = fed.request_id.clone();
    tb.trace.via = fed.via.clone();
    tb.trace.agent = effective_agent.clone();

    let orig_model = match gemini {
        Some(g) => Some(g.model.clone()),
        None => serde_json::from_slice::<Value>(&body)
            .ok()
            .and_then(|v| v.get("model").and_then(Value::as_str).map(str::to_string)),
    };

    s.pipeline.emit_event(
        &s,
        "request.started",
        json!({
            "request_id": fed.request_id,
            "surface": "inference",
            "agent_id": effective_agent,
            "model": orig_model,
        }),
        &extra_secrets,
    );

    let cfg_zone = s.config().zone;
    let mut mw_ctx = MiddlewareContext {
        request_id: fed.request_id.clone(),
        surface: PipelineSurface::Inference,
        agent_id: effective_agent.clone(),
        model: orig_model.clone(),
        target_zone: Some(cfg_zone.clone()),
        short_circuited_by: None,
        middleware_meta: BTreeMap::new(),
        trace_ids: Vec::new(),
    };

    let mut passed_mws = Vec::new();
    let mut mw_rewrote_request = false;
    if s.pipeline
        .has_active_middlewares(&s, PipelineSurface::Inference)
    {
        let p_req = PipelineRequest {
            method: "POST".into(),
            url: path.to_string(),
            headers,
            body,
        };
        match s.pipeline.run_on_request(&s, p_req, mw_ctx).await {
            OnRequestOutcome::Continue { req, ctx, passed } => {
                headers = req.headers;
                body = req.body;
                mw_ctx = ctx;
                passed_mws = passed;
                mw_rewrote_request = !passed_mws.is_empty();
            }
            OnRequestOutcome::ShortCircuit {
                resp,
                ctx,
                passed,
                by,
            } => {
                let final_resp = s.pipeline.run_on_response(resp, &ctx, passed).await;
                let final_resp = attach_pipeline_request_id(final_resp, &fed.request_id);
                let status = final_resp.status.as_u16();
                s.pipeline.emit_event(
                    &s,
                    "request.completed",
                    json!({
                        "request_id": fed.request_id,
                        "surface": "inference",
                        "agent_id": effective_agent,
                        "model": ctx.model,
                        "target_type": "short_circuit",
                        "target_id": by,
                        "zone": cfg_zone,
                        "cross_zone_fallback": false,
                        "status": status,
                        "ttft_ms": ms_since(req_t0),
                        "latency_ms": ms_since(req_t0),
                        "middleware_trace": ctx.trace_ids,
                    }),
                    &extra_secrets,
                );
                return final_resp.into_axum();
            }
            OnRequestOutcome::FailClosed { plugin_id, message } => {
                s.pipeline.emit_event(
                    &s,
                    "request.failed",
                    json!({
                        "request_id": fed.request_id,
                        "surface": "inference",
                        "agent_id": effective_agent,
                        "error_code": "middleware_failed",
                        "plugin_id": plugin_id,
                        "stage": "middleware.on_request",
                        "latency_ms": ms_since(req_t0),
                    }),
                    &extra_secrets,
                );
                return attach_pipeline_request_id(
                    fail_closed_response(&plugin_id, &message),
                    &fed.request_id,
                )
                .into_axum();
            }
            OnRequestOutcome::ScopeViolation { plugin_id, message } => {
                s.pipeline.emit_event(
                    &s,
                    "request.failed",
                    json!({
                        "request_id": fed.request_id,
                        "surface": "inference",
                        "agent_id": effective_agent,
                        "error_code": "scope_violation",
                        "plugin_id": plugin_id,
                        "stage": "middleware.on_request",
                        "latency_ms": ms_since(req_t0),
                    }),
                    &extra_secrets,
                );
                return attach_pipeline_request_id(
                    scope_violation_response(&plugin_id, &message),
                    &fed.request_id,
                )
                .into_axum();
            }
        }
    }

    let (p_resp, dmeta) = proxy_dispatch(
        Arc::clone(&s),
        &caller,
        &fed,
        effective_agent.as_deref(),
        &headers,
        &body,
        protocol,
        path,
        gemini,
        mw_rewrote_request,
        orig_model.as_deref(),
        tb,
    )
    .await;

    let final_resp = if passed_mws.is_empty() {
        p_resp
    } else {
        mw_ctx.target_zone = Some(dmeta.zone.clone());
        s.pipeline
            .run_on_response(p_resp, &mw_ctx, passed_mws)
            .await
    };
    let final_resp = attach_pipeline_request_id(final_resp, &fed.request_id);
    let status = final_resp.status.as_u16();
    let elapsed = ms_since(req_t0);
    if status < 400 {
        s.pipeline.emit_event(
            &s,
            "request.completed",
            json!({
                "request_id": fed.request_id,
                "surface": "inference",
                "agent_id": effective_agent,
                "model": tb.trace.model,
                "inbound_protocol": protocol.as_str(),
                "upstream_protocol": dmeta.upstream_protocol.as_deref().unwrap_or(protocol.as_str()),
                "translated": dmeta.translated,
                "target_type": dmeta.target_type,
                "target_id": dmeta.target_id,
                "zone": dmeta.zone,
                "cross_zone_fallback": dmeta.cross_zone_fallback,
                "status": status,
                "ttft_ms": elapsed,
                "latency_ms": elapsed,
                "middleware_trace": mw_ctx.trace_ids,
            }),
            &extra_secrets,
        );
    } else {
        s.pipeline.emit_event(
            &s,
            "request.failed",
            json!({
                "request_id": fed.request_id,
                "surface": "inference",
                "agent_id": effective_agent,
                "model": tb.trace.model,
                "inbound_protocol": protocol.as_str(),
                "upstream_protocol": dmeta.upstream_protocol.as_deref().unwrap_or(protocol.as_str()),
                "translated": dmeta.translated,
                "error_code": format!("http_{status}"),
                "stage": dmeta.target_type,
                "latency_ms": elapsed,
            }),
            &extra_secrets,
        );
    }
    // 先把初始追踪写入环形缓冲，再启动零缓冲遥测透传任务，确保 update_telemetry 绝不早于 push
    let mut init_trace = tb.trace.clone();
    init_trace.status = status;
    init_trace.total_ms = elapsed;
    if status >= 400 && init_trace.error_summary.is_none() {
        let raw_err = init_trace
            .hops
            .iter()
            .rev()
            .find_map(|h| h.detail.clone())
            .unwrap_or_else(|| format!("HTTP {status}"));
        init_trace.error_summary = Some(summarize_error_text(&s, &extra_secrets, &raw_err));
    }
    if init_trace.request_id.is_empty() {
        init_trace.request_id = fed.request_id.clone();
    }
    s.traces.push(init_trace);
    *trace_pushed = true;

    // 仅在响应头显式声明 text/event-stream 时直接锁定 SSE；否则交由 Auto 依据首字节识别
    // SSE（含漏设 Content-Type 的 OpenAI 代理）与 JSON / Gemini 非 SSE 数组流。
    let hint_sse = final_resp
        .headers
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|ct| ct.to_ascii_lowercase().contains("text/event-stream"));
    let _ = dmeta.stream;
    let final_resp = wrap_telemetry_body(
        Arc::clone(&s),
        fed.request_id.clone(),
        protocol,
        hint_sse,
        req_t0,
        final_resp,
    );
    final_resp.into_axum()
}

fn headers_map_to_wire(headers: &HeaderMap) -> Vec<Value> {
    headers
        .iter()
        .map(|(k, v)| json!({"name": k.as_str(), "value": b64(v.as_bytes())}))
        .collect()
}

/// 解析 Peer 候选的目标上游协议（14 规范 §5.2 / D5）：
/// - 路由候选显式指定 `protocol` 时直接采用；
/// - 否则查 Peer 目录中该模型原生支持的协议：若包含入站协议 `inbound` 则同协议直通；
///   若仅支持其他协议 `N` 且入口节点激活了可转换 `inbound -> N` 的 `protocol` 插件，则选用 `N` 做入口兜底转换。
fn resolve_peer_target_protocol(
    s: &Shared,
    peer_id: &str,
    remote_model: &str,
    candidate_protocol: Option<&str>,
    inbound: &str,
    translatable_targets: &[String],
) -> String {
    if let Some(p) = candidate_protocol.filter(|p| !p.trim().is_empty()) {
        return normalize_protocol(p);
    }
    let catalogs = s.peers.catalogs();
    let Some((_, cat)) = catalogs.get(peer_id) else {
        return inbound.to_string();
    };
    let Some(entry) = cat.models.iter().find(|m| m.id == remote_model) else {
        return inbound.to_string();
    };
    if entry.protocols.is_empty() || supports_any(&entry.protocols, &[inbound]) {
        return inbound.to_string();
    }
    for target in translatable_targets {
        if entry.protocols.iter().any(|p| same_protocol(p, target)) {
            return target.clone();
        }
    }
    inbound.to_string()
}

/// 核对联邦 Peer 的 `FederationCatalog` 是否允许以非对话透传协议 `inbound` 单跳转发 `remote_model`
/// （passthrough-protocols-scope.md §3.1.2）：
/// - 对端尚未缓存目录、对端目录未列出该限定名，或对端该模型条目 `protocols` 为空（未限制协议）时放行单跳；
/// - 对端目录明确声明了该模型的 `protocols` 列表时，必须包含相同入站协议 `inbound`。
fn peer_catalog_supports_passthrough(
    s: &Shared,
    peer_id: &str,
    remote_model: &str,
    inbound: &str,
) -> bool {
    let catalogs = s.peers.catalogs();
    let Some((_, cat)) = catalogs.get(peer_id) else {
        return true;
    };
    let Some(entry) = cat.models.iter().find(|m| m.id == remote_model) else {
        return true;
    };
    entry.protocols.is_empty() || supports_any(&entry.protocols, &[inbound])
}

fn is_passthrough_candidate_compatible(
    s: &Shared,
    candidate: &RouteCandidate,
    inbound_model: &str,
    inbound_protocol: &str,
) -> bool {
    if let Some(p) = candidate
        .protocol
        .as_deref()
        .filter(|p| !p.trim().is_empty())
        && !same_protocol(p, inbound_protocol)
    {
        return false;
    }
    if candidate.is_peer()
        && let Some(peer_id) = candidate.resolved_peer_id()
    {
        let eff_model = candidate
            .model
            .as_deref()
            .filter(|m| !m.is_empty())
            .unwrap_or(inbound_model);
        if !peer_catalog_supports_passthrough(s, peer_id, eff_model, inbound_protocol) {
            return false;
        }
    }
    true
}

#[allow(clippy::too_many_arguments)]
async fn proxy_dispatch(
    s: Arc<Shared>,
    caller: &Caller,
    fed: &FederationContext,
    effective_agent: Option<&str>,
    headers: &HeaderMap,
    body: &Bytes,
    protocol: InferenceProtocol,
    path: &str,
    gemini: Option<&GeminiTarget>,
    mw_rewrote_request: bool,
    orig_model: Option<&str>,
    tb: &mut TraceBuilder,
) -> (PipelineResponse, DispatchMeta) {
    let cfg_snapshot = s.config();
    let local_zone = NetworkZone::parse_lossy(&cfg_snapshot.zone);
    let proto_cfg = cfg_snapshot.protocol.clone();
    let is_passthrough = protocol.is_passthrough();
    let default_meta = DispatchMeta {
        target_type: "provider",
        target_id: None,
        zone: local_zone.as_str().to_string(),
        cross_zone_fallback: false,
        upstream_protocol: None,
        translated: false,
        stream: false,
    };

    let mut request: Value = match serde_json::from_slice(body) {
        Ok(v @ Value::Object(_)) => v,
        _ => {
            return (
                pipeline_error_for(
                    protocol,
                    StatusCode::BAD_REQUEST,
                    "invalid_request",
                    "请求体必须是 JSON 对象",
                ),
                default_meta,
            );
        }
    };
    let is_recursive_search = headers.get(federation_headers::SEARCHING).is_some();
    let sanitized_body_owned: Option<Bytes> = if !is_passthrough
        && web_search::body_mentions_synthetic_search(body)
        && web_search::sanitize_synthetic_search_history(protocol, &mut request)
    {
        serde_json::to_vec(&request).ok().map(Bytes::from)
    } else {
        None
    };
    let body: &Bytes = sanitized_body_owned.as_ref().unwrap_or(body);
    let inbound_web_search = if !is_passthrough && web_search::body_mentions_web_search(body) {
        web_search::extract_inbound_web_search(protocol, &request)
    } else {
        None
    };
    let raw_body_model = request.get("model").and_then(Value::as_str);
    if is_passthrough && raw_body_model.is_none_or(|m| m.trim().is_empty()) {
        return (
            pipeline_error_for(
                protocol,
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "请求体必须包含非空字符串字段 model",
            ),
            default_meta,
        );
    }
    let model = match gemini {
        Some(g) => g.model.clone(),
        None if is_passthrough => raw_body_model.unwrap_or_default().trim().to_string(),
        None => raw_body_model.unwrap_or_default().to_string(),
    };
    tb.trace.model = Some(model.clone()).filter(|m| !m.is_empty());
    let mw_changed_model = mw_rewrote_request && orig_model.map(str::trim) != Some(model.trim());
    if !caller.models.is_empty() && !caller.models.iter().any(|m| m == &model) {
        let code = if mw_changed_model {
            "scope_violation"
        } else {
            "model_not_allowed"
        };
        return (
            pipeline_error_for(
                protocol,
                StatusCode::FORBIDDEN,
                code,
                format!("该 API Key 不允许使用模型 {model}"),
            ),
            default_meta,
        );
    }
    // 中间件改写为越界安全域的 Peer 模型时，立即以 scope_violation 拦截（12 规范 §3.5）
    if mw_changed_model
        && let Some((peer_id, _)) = model.split_once('/')
        && let Some(peer) = cfg_snapshot.peers.iter().find(|p| p.id == peer_id)
    {
        let pzone = NetworkZone::parse_lossy(&peer.zone);
        if !caller.allows_zone_env(pzone, peer.env.as_deref()) {
            return (
                scope_violation_response(
                    "middleware",
                    &format!(
                        "中间件改写目标模型 `{model}` 越出允许的安全域 {}",
                        pzone.as_str()
                    ),
                ),
                default_meta,
            );
        }
    }
    let stream = if is_passthrough {
        false
    } else {
        match gemini {
            Some(g) => g.is_stream(),
            None => request
                .get("stream")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        }
    };
    let inbound_effort = if is_passthrough {
        None
    } else {
        extract_inbound_reasoning_effort(protocol, &request)
    };
    tb.trace.reasoning_effort = inbound_effort.clone();
    let protocol_str = protocol.as_str();
    let translatable_protocols = if is_passthrough {
        Vec::new()
    } else {
        s.protocol.translatable_targets(&s, protocol_str).await
    };
    tracing::debug!(key = %caller.key_id, agent = ?effective_agent, %model, protocol = %protocol_str, req_id = %fed.request_id, "模型请求");

    // Resolution priority:
    // 1. Exact route / alias / route-candidate provider-qualified match (without falling back to default_route)
    // 2. Discovered enabled provider-qualified `{provider_id}/{model_id}` match
    // 3. Direct peer-qualified `{peer_id}/{remote_model}` match
    // 4. Built-in `default_route` fallback
    let has_external_router = s.bus.active(Slot::Router).is_some();
    let route_now_ms = s.now_ms();
    let features = if is_passthrough {
        passthrough_route_features(headers, &caller.key_id, &model)
    } else {
        extract_route_features(&request, headers, protocol_str, &caller.key_id, &model)
    };
    let (mut candidates, decision_trace) = resolve_route_candidates(
        &s,
        &request,
        protocol,
        &translatable_protocols,
        &model,
        effective_agent,
        stream,
        !has_external_router,
        route_now_ms,
        &features,
    )
    .await;
    tb.trace.decision = decision_trace;
    if candidates.is_empty() {
        candidates = resolve_provider_qualified_candidates(
            &s,
            &cfg_snapshot,
            &model,
            protocol_str,
            &translatable_protocols,
        );
    }
    if candidates.is_empty()
        && let Some((peer_id, remote_model)) = model.split_once('/')
        && cfg_snapshot.peers.iter().any(|p| p.id == peer_id)
    {
        candidates.push(RouteCandidate {
            id: None,
            target: "peer".into(),
            plugin: String::new(),
            provider: String::new(),
            peer_id: Some(peer_id.to_string()),
            model: Some(remote_model.to_string()),
            pool: None,
            protocol: None,
            allow_protocol_translation: !is_passthrough,
            allow_cross_zone_fallback: false,
        });
    }
    if candidates.is_empty() && !has_external_router {
        let router_cfg_for_exact = if !cfg_snapshot.router.is_empty() {
            cfg_snapshot.router.clone()
        } else {
            zenpie_core::router::RouterConfig::from_legacy_value(
                &cfg_snapshot.settings("router-core", "default"),
            )
        };
        let active_plugins = active_provider_plugins(&s);
        let matched_known_model = router_cfg_for_exact.resolve_route_exact(&model).is_some()
            || s.provider_models
                .find_by_provider_qualified_for_active_plugins(
                    &cfg_snapshot,
                    &active_plugins,
                    &model,
                )
                .is_some()
            || s.provider_models
                .snapshot_for_active_plugins(super::now_secs(), &cfg_snapshot, &active_plugins)
                .providers
                .iter()
                .any(|e| e.models.iter().any(|m| m.enabled && m.id == model));
        if !matched_known_model {
            let default_ctx = json!({
                "op": "route",
                "model": model,
                "protocol": protocol.router_compat_str(),
                "canonical_protocol": protocol_str,
                "translatable_protocols": translatable_protocols,
                "agent": effective_agent,
                "stream": stream,
                "default_only": true,
            });
            if let Ok(v) = ask_router(&s, default_ctx).await {
                candidates = serde_json::from_value(v).unwrap_or_default();
            }
        }
    }
    if candidates.is_empty() {
        tb.trace.error_summary = Some(format!("没有可用路由：{model}"));
        return (
            pipeline_error_for(
                protocol,
                StatusCode::NOT_FOUND,
                "model_not_found",
                format!("没有可用路由：{model}"),
            ),
            default_meta,
        );
    }
    // 原样透传原生 Agent 的 User-Agent、协议头及自定义业务头，仅剥离凭据、逐跳与 x-zenpie-* 内部头
    let forward = collect_forward_headers(headers);

    let ctx = CallContext::host().with_budget(fed.budget);
    let mut last: Option<PipelineResponse> = None;
    let total = candidates.len();
    let mut attempted_private_zone = false;
    let mut exhausted_peers: BTreeSet<String> = BTreeSet::new();

    let outcome_session = OutcomeSession {
        session_key: features.session_key.clone(),
        route_model: model.clone(),
        first_user_hash: features.first_user_hash.clone(),
    };
    let mut had_target_failure = false;
    let mut had_affinity_breaking_failure = false;
    let mut cleared_affinity = false;
    let mut attempted_any_candidate = false;

    for (i, candidate) in candidates.iter().enumerate() {
        let has_next = if is_passthrough {
            candidates[i + 1..]
                .iter()
                .any(|next_c| is_passthrough_candidate_compatible(&s, next_c, &model, protocol_str))
        } else {
            i + 1 < total
        };
        if candidate.is_peer() {
            // 单跳非传递硬门禁（08 规范 §3.1）：收到 X-Zenpie-Hops-Remaining: 0 严禁再次转发给其他 Peer
            if fed.no_peer_forward {
                return (
                    pipeline_error_for(
                        protocol,
                        StatusCode::LOOP_DETECTED,
                        "federation_hop_limit",
                        "联邦单跳非传递限制：禁止二次转发至其他对等节点",
                    ),
                    DispatchMeta {
                        target_type: "peer",
                        ..default_meta
                    },
                );
            }
            let Some(peer_id) = candidate.resolved_peer_id() else {
                tb.hop(TraceHop {
                    detail: Some("路由候选缺少 peer_id".into()),
                    ..hop("peer", "failed")
                });
                last = Some(pipeline_error_for(
                    protocol,
                    StatusCode::BAD_GATEWAY,
                    "invalid_peer_candidate",
                    "路由候选缺少 peer_id",
                ));
                continue;
            };
            let cand_model = candidate.model.as_deref();
            if exhausted_peers.contains(peer_id) {
                tb.hop(peer_hop(
                    peer_id,
                    cand_model,
                    "skipped",
                    Some("对端已回报 X-Zenpie-Exhausted，不重复重试".into()),
                ));
                continue;
            }
            let Ok((rec, secret)) = s.peer_record_and_key(peer_id) else {
                had_target_failure = true;
                had_affinity_breaking_failure = true;
                tb.hop(peer_hop(
                    peer_id,
                    cand_model,
                    "failed",
                    Some("对等节点不存在".into()),
                ));
                last = Some(pipeline_error_for(
                    protocol,
                    StatusCode::SERVICE_UNAVAILABLE,
                    "peer_unreachable",
                    format!("对等节点 {peer_id} 不存在"),
                ));
                continue;
            };
            let peer_zone = NetworkZone::parse_lossy(&rec.zone);
            if !caller.allows_zone_env(peer_zone, rec.env.as_deref()) {
                tb.hop(peer_hop(
                    peer_id,
                    cand_model,
                    "blocked",
                    Some(format!("API Key 不允许安全域 {}", peer_zone.as_str())),
                ));
                last = Some(pipeline_error_for(
                    protocol,
                    StatusCode::FORBIDDEN,
                    "zone_not_allowed",
                    format!("当前 API Key 不允许访问安全域 {}", peer_zone.as_str()),
                ));
                continue;
            }
            // 安全域防外泄硬门禁（08 规范 §4.3）：本机/内网失败后默认严禁静默回退至公网 external 节点
            if attempted_private_zone
                && peer_zone == NetworkZone::External
                && !candidate.allows_cross_zone_fallback()
            {
                tb.hop(peer_hop(
                    peer_id,
                    cand_model,
                    "blocked",
                    Some("未开启跨安全域回退，拦截从本机/内网回退到远端".into()),
                ));
                return (
                    pipeline_error_for(
                        protocol,
                        StatusCode::SERVICE_UNAVAILABLE,
                        "peer_unreachable",
                        format!(
                            "本地/内网节点不可达，且未开启跨安全域回退，已拦截发往远端节点 `{peer_id}` 的回退请求"
                        ),
                    ),
                    DispatchMeta {
                        target_type: "peer",
                        target_id: Some(peer_id.to_string()),
                        zone: peer_zone.as_str().to_string(),
                        cross_zone_fallback: false,
                        upstream_protocol: None,
                        translated: false,
                        stream,
                    },
                );
            }
            let crossing_zone = attempted_private_zone && peer_zone == NetworkZone::External;
            let is_private_peer = matches!(peer_zone, NetworkZone::Local | NetworkZone::Intranet);
            let rt = s.peers.runtime(peer_id);
            // 0 ms 快速失败（08 规范 §4.5）：已判定 Unreachable 或已停用的 Peer 绝不白等 TCP 超时
            if !rec.enabled || rt.health == PeerHealth::Unreachable {
                had_target_failure = true;
                had_affinity_breaking_failure = true;
                if is_private_peer {
                    attempted_private_zone = true;
                }
                tb.hop(peer_hop(
                    peer_id,
                    cand_model,
                    "skipped",
                    Some(if rec.enabled {
                        "节点不可达（0 ms 快速失败）".into()
                    } else {
                        "节点已停用".into()
                    }),
                ));
                last = Some(pipeline_error_for(
                    protocol,
                    StatusCode::SERVICE_UNAVAILABLE,
                    "peer_unreachable",
                    format!(
                        "节点 `{peer_id}`（{}）当前不可达",
                        rec.env.as_deref().unwrap_or(peer_zone.label())
                    ),
                ));
                continue;
            }
            let eff_model = candidate
                .model
                .as_deref()
                .filter(|m| !m.is_empty())
                .unwrap_or(&model);
            if is_passthrough {
                if let Some(p) = candidate
                    .protocol
                    .as_deref()
                    .filter(|p| !p.trim().is_empty())
                    && !same_protocol(p, protocol_str)
                {
                    tb.hop(peer_hop(
                        peer_id,
                        cand_model,
                        "skipped",
                        Some(format!(
                            "透传协议 `{protocol_str}` 仅允许同协议直通，跳过 `{}` 候选",
                            normalize_protocol(p)
                        )),
                    ));
                    continue;
                }
                if !peer_catalog_supports_passthrough(&s, peer_id, eff_model, protocol_str) {
                    tb.hop(peer_hop(
                        peer_id,
                        cand_model,
                        "skipped",
                        Some(format!(
                            "对端目录模型 `{eff_model}` 不支持透传协议 `{protocol_str}`"
                        )),
                    ));
                    continue;
                }
            } else {
                if let Some(p) = candidate
                    .protocol
                    .as_deref()
                    .filter(|p| !p.trim().is_empty())
                    && zenpie_core::router::is_passthrough_only_protocol(p)
                {
                    tb.hop(peer_hop(
                        peer_id,
                        cand_model,
                        "skipped",
                        Some(format!(
                            "对话协议 `{protocol_str}` 不能转换至透传协议 `{}`",
                            normalize_protocol(p)
                        )),
                    ));
                    continue;
                }
                if let Some((_, cat)) = s.peers.catalogs().get(peer_id)
                    && let Some(entry) = cat.models.iter().find(|m| m.id == eff_model)
                    && is_pure_passthrough_slice(&normalize_protocol_list(
                        entry.protocols.iter().map(String::as_str),
                    ))
                {
                    tb.hop(peer_hop(
                        peer_id,
                        cand_model,
                        "skipped",
                        Some(format!(
                            "对端模型 `{eff_model}` 为纯透传模型，不支持对话协议 `{protocol_str}`"
                        )),
                    ));
                    continue;
                }
            }
            attempted_any_candidate = true;
            let peer_target_protocol = if is_passthrough {
                protocol_str.to_string()
            } else {
                resolve_peer_target_protocol(
                    &s,
                    peer_id,
                    eff_model,
                    candidate.protocol.as_deref(),
                    protocol_str,
                    &translatable_protocols,
                )
            };
            let needs_peer_translation = !same_protocol(protocol_str, &peer_target_protocol);
            if needs_peer_translation && !candidate.allow_protocol_translation {
                if is_private_peer {
                    attempted_private_zone = true;
                }
                tb.hop(peer_hop(
                    peer_id,
                    cand_model,
                    "blocked",
                    Some("该路由候选已禁用跨协议转换".into()),
                ));
                last = Some(pipeline_error_for(
                    protocol,
                    StatusCode::BAD_REQUEST,
                    "protocol_translation_disabled",
                    "该路由候选已禁用跨协议转换",
                ));
                continue;
            }
            let (target_url, peer_body, peer_translated_headers, peer_translated) =
                if needs_peer_translation {
                    let req_ctx = json!({
                        "schema_version": 1,
                        "request_id": fed.request_id,
                        "from_protocol": protocol_str,
                        "to_protocol": peer_target_protocol,
                        "inbound_model": model,
                        "upstream_model": eff_model,
                        "stream": stream,
                        "lossy_mode": proto_cfg.lossy_mode,
                        "agent_id": effective_agent,
                    });
                    let translated = match s
                        .protocol
                        .translate_request(
                            &s,
                            &ctx,
                            req_ctx,
                            "POST",
                            path,
                            forward.clone(),
                            body.clone(),
                            fed.budget.as_millis() as u64,
                        )
                        .await
                    {
                        Ok(t) => t,
                        Err(TranslationError::Rejected(msg)) => {
                            if is_private_peer {
                                attempted_private_zone = true;
                            }
                            tb.hop(TraceHop {
                                upstream_protocol: Some(peer_target_protocol.clone()),
                                translated: true,
                                ..peer_hop(peer_id, cand_model, "failed", Some(msg.clone()))
                            });
                            last = Some(pipeline_error_for(
                                protocol,
                                StatusCode::BAD_REQUEST,
                                "unsupported_feature",
                                msg,
                            ));
                            continue;
                        }
                        Err(TranslationError::Failed(msg)) => {
                            if is_private_peer {
                                attempted_private_zone = true;
                            }
                            tb.hop(TraceHop {
                                upstream_protocol: Some(peer_target_protocol.clone()),
                                translated: true,
                                ..peer_hop(
                                    peer_id,
                                    cand_model,
                                    "failed",
                                    Some(format!("protocol_translation_failed: {msg}")),
                                )
                            });
                            last = Some(pipeline_error_for(
                                protocol,
                                StatusCode::BAD_GATEWAY,
                                "translation_failed",
                                msg,
                            ));
                            continue;
                        }
                    };
                    let super::protocol::TranslatedRequest {
                        lease,
                        url: translated_path,
                        headers: translated_headers,
                        body: translated_body,
                        meta: req_meta,
                        warnings: req_warnings,
                        _hold: req_hold,
                    } = translated;
                    let body_bytes = match translated_body.collect().await {
                        Ok(b) => b,
                        Err(e) => {
                            if is_private_peer {
                                attempted_private_zone = true;
                            }
                            tb.hop(TraceHop {
                                upstream_protocol: Some(peer_target_protocol.clone()),
                                translated: true,
                                ..peer_hop(peer_id, cand_model, "failed", Some(e.message.clone()))
                            });
                            last = Some(pipeline_error_for(
                                protocol,
                                StatusCode::BAD_GATEWAY,
                                "translation_failed",
                                e.message,
                            ));
                            continue;
                        }
                    };
                    drop(req_hold);
                    (
                        format!(
                            "{}{translated_path}",
                            rec.inference_url.trim_end_matches('/')
                        ),
                        Bytes::from(body_bytes),
                        Some(translated_headers),
                        Some((lease, req_meta, req_warnings)),
                    )
                } else {
                    let (u, b) = match gemini {
                        Some(g) => {
                            if let Err(reason) = validate_gemini_model(eff_model) {
                                if is_private_peer {
                                    attempted_private_zone = true;
                                }
                                tb.hop(peer_hop(
                                    peer_id,
                                    cand_model,
                                    "failed",
                                    Some(reason.to_string()),
                                ));
                                last = Some(pipeline_error_for(
                                    protocol,
                                    StatusCode::BAD_GATEWAY,
                                    "invalid_candidate_model",
                                    format!("路由候选模型 `{eff_model}` 不合法：{reason}"),
                                ));
                                continue;
                            }
                            let peer_path = g.canonical_path(eff_model);
                            (
                                format!("{}{peer_path}", rec.inference_url.trim_end_matches('/')),
                                body.clone(),
                            )
                        }
                        None => {
                            let payload = if raw_body_model == Some(eff_model) {
                                body.clone()
                            } else {
                                let mut peer_req = request.clone();
                                peer_req["model"] = Value::String(eff_model.to_string());
                                Bytes::from(serde_json::to_vec(&peer_req).unwrap_or_default())
                            };
                            (
                                format!("{}{path}", rec.inference_url.trim_end_matches('/')),
                                payload,
                            )
                        }
                    };
                    (u, b, None, None)
                };
            let client = match build_peer_http(&s.dirs, &cfg_snapshot.net, &rec) {
                Ok(c) => c,
                Err(e) => {
                    had_target_failure = true;
                    had_affinity_breaking_failure = true;
                    if is_private_peer {
                        attempted_private_zone = true;
                    }
                    tb.hop(peer_hop(peer_id, cand_model, "failed", Some(e.to_string())));
                    last = Some(pipeline_error_for(
                        protocol,
                        StatusCode::BAD_GATEWAY,
                        "peer_client_error",
                        e.to_string(),
                    ));
                    continue;
                }
            };
            let via_val = if fed.via.is_empty() {
                s.instance_id().to_string()
            } else {
                format!("{},{}", fed.via.join(","), s.instance_id())
            };
            let mut builder = client
                .post(&target_url)
                .header("authorization", format!("Bearer {secret}"))
                .header("content-type", "application/json")
                .header(federation_headers::VIA, via_val)
                .header(federation_headers::HOPS_REMAINING, "0")
                .header(federation_headers::REQUEST_ID, &fed.request_id)
                .header(
                    federation_headers::DEADLINE_MS,
                    fed.budget.as_millis().to_string(),
                )
                .timeout(fed.budget);
            if let Some(ag) = effective_agent {
                builder = builder.header(federation_headers::AGENT, ag);
            }
            if is_recursive_search {
                builder = builder.header(federation_headers::SEARCHING, "1");
            }
            for (hn, hv) in
                resolve_peer_forward_headers(headers, peer_translated_headers.as_deref())
            {
                builder = builder.header(hn, hv);
            }
            if crossing_zone {
                // 用户显式放行的跨安全域回退：日志与追踪里都要明确标注（08 规范 §4.3）
                tb.trace.cross_zone_fallback = true;
                tracing::warn!(peer = %peer_id, req_id = %fed.request_id, "触发跨安全域回退：本机/内网候选失败后转发到远端节点");
            }
            let t0 = Instant::now();
            match builder.body(peer_body).send().await {
                Ok(resp) => {
                    let latency = t0.elapsed().as_millis() as u64;
                    let status = resp.status();
                    let exhausted = resp
                        .headers()
                        .get(federation_headers::EXHAUSTED)
                        .and_then(|v| v.to_str().ok())
                        .is_some_and(|v| v.eq_ignore_ascii_case("true"));
                    if exhausted {
                        exhausted_peers.insert(peer_id.to_string());
                    }
                    if (status == StatusCode::TOO_MANY_REQUESTS
                        || status == StatusCode::UNAUTHORIZED
                        || status == StatusCode::FORBIDDEN
                        || status.is_server_error())
                        && has_next
                    {
                        had_target_failure = true;
                        had_affinity_breaking_failure = true;
                        if is_private_peer {
                            attempted_private_zone = true;
                        }
                        s.peers.record_outcome(
                            peer_id,
                            PeerHealth::Degraded,
                            Some(latency),
                            Some(format!("HTTP {}", status.as_u16())),
                        );
                        tb.hop(TraceHop {
                            status: Some(status.as_u16()),
                            latency_ms: latency,
                            upstream_protocol: needs_peer_translation
                                .then(|| peer_target_protocol.clone()),
                            translated: needs_peer_translation,
                            ..peer_hop(peer_id, cand_model, "failed", None)
                        });
                        report_outcome(
                            &s,
                            candidate,
                            &outcome_session,
                            OutcomeArgs {
                                ok: false,
                                detail: &format!("peer status {}", status.as_u16()),
                                status: Some(status.as_u16()),
                                error_code: None,
                                affinity_break: true,
                                failover_rebind: false,
                                clear_affinity: false,
                            },
                        )
                        .await;
                        continue;
                    }
                    if status.is_success() {
                        s.peers
                            .record_outcome(peer_id, PeerHealth::Online, Some(latency), None);
                    } else if status.is_server_error() || status == StatusCode::TOO_MANY_REQUESTS {
                        s.peers.record_outcome(
                            peer_id,
                            PeerHealth::Degraded,
                            Some(latency),
                            Some(format!("HTTP {}", status.as_u16())),
                        );
                    }
                    let is_ok = status.is_success();
                    let aff_break = !is_ok && should_break_affinity(Some(status.as_u16()), None);
                    let clear = aff_break;
                    let rebind = is_ok && had_target_failure;
                    report_outcome(
                        &s,
                        candidate,
                        &outcome_session,
                        OutcomeArgs {
                            ok: is_ok,
                            detail: &format!("peer {}", status.as_u16()),
                            status: Some(status.as_u16()),
                            error_code: None,
                            affinity_break: aff_break,
                            failover_rebind: rebind,
                            clear_affinity: clear,
                        },
                    )
                    .await;
                    let mut out_headers = HeaderMap::new();
                    for (k, v) in resp.headers() {
                        if DROP_RESPONSE_HEADERS
                            .iter()
                            .any(|d| d.eq_ignore_ascii_case(k.as_str()))
                        {
                            continue;
                        }
                        out_headers.append(k.clone(), v.clone());
                    }
                    let (tx, body_stream) = Body::channel(zenpie_host::wasm::PIPE_CAPACITY);
                    let mut byte_stream = resp.bytes_stream();
                    let shared_stream = Arc::clone(&s);
                    let cand_stream = candidate.clone();
                    let sess_stream = outcome_session.clone();
                    tokio::spawn(async move {
                        while let Some(item) = byte_stream.next().await {
                            match item {
                                Ok(chunk) => {
                                    if tx.send(Ok(chunk)).await.is_err() {
                                        return;
                                    }
                                }
                                Err(e) => {
                                    let _ =
                                        tx.send(Err(PluginError::internal(e.to_string()))).await;
                                    if is_ok {
                                        report_outcome(
                                            &shared_stream,
                                            &cand_stream,
                                            &sess_stream,
                                            OutcomeArgs {
                                                ok: false,
                                                detail: "stream_interrupted",
                                                status: None,
                                                error_code: Some("device-unavailable"),
                                                affinity_break: true,
                                                failover_rebind: false,
                                                clear_affinity: true,
                                            },
                                        )
                                        .await;
                                    }
                                    return;
                                }
                            }
                        }
                    });
                    if let Some((lease, req_meta, mut warnings)) = peer_translated {
                        let resp_ctx = json!({
                            "schema_version": 1,
                            "request_id": fed.request_id,
                            "from_protocol": peer_target_protocol,
                            "to_protocol": protocol_str,
                            "inbound_model": model,
                            "upstream_model": eff_model,
                            "stream": stream && status.is_success(),
                            "lossy_mode": proto_cfg.lossy_mode,
                            "is_error": !status.is_success(),
                            "request_meta": req_meta,
                        });
                        match s
                            .protocol
                            .translate_response(
                                lease,
                                &ctx,
                                resp_ctx,
                                status.as_u16(),
                                headers_map_to_wire(&out_headers),
                                body_stream,
                                DROP_RESPONSE_HEADERS,
                            )
                            .await
                        {
                            Ok(mut tr) => {
                                for w in tr.warnings {
                                    if !warnings.contains(&w) {
                                        warnings.push(w);
                                    }
                                }
                                attach_warning_header(
                                    &mut tr.headers,
                                    &warnings,
                                    proto_cfg.expose_warning_header,
                                );
                                tb.trace.actual_model = Some(eff_model.to_string());
                                tb.hop(TraceHop {
                                    status: Some(tr.status),
                                    latency_ms: latency,
                                    upstream_protocol: Some(peer_target_protocol.clone()),
                                    translated: true,
                                    translation_warnings: warnings,
                                    ..peer_hop(
                                        peer_id,
                                        cand_model,
                                        if tr.status < 400 { "ok" } else { "failed" },
                                        exhausted.then(|| "对端 KeyPool 已耗尽".to_string()),
                                    )
                                });
                                return (
                                    PipelineResponse {
                                        status: StatusCode::from_u16(tr.status)
                                            .unwrap_or(StatusCode::BAD_GATEWAY),
                                        headers: tr.headers,
                                        body: tr.body,
                                        hold: tr.hold_output.into_iter().collect(),
                                        leases: tr.hold_lease.into_iter().collect(),
                                    },
                                    DispatchMeta {
                                        target_type: "peer",
                                        target_id: Some(peer_id.to_string()),
                                        zone: peer_zone.as_str().to_string(),
                                        cross_zone_fallback: crossing_zone,
                                        upstream_protocol: Some(peer_target_protocol),
                                        translated: true,
                                        stream,
                                    },
                                );
                            }
                            Err(e) => {
                                tb.hop(TraceHop {
                                    status: Some(status.as_u16()),
                                    latency_ms: latency,
                                    upstream_protocol: Some(peer_target_protocol.clone()),
                                    translated: true,
                                    ..peer_hop(
                                        peer_id,
                                        cand_model,
                                        "failed",
                                        Some(format!(
                                            "protocol_translation_failed: {}",
                                            e.message()
                                        )),
                                    )
                                });
                                last = Some(pipeline_error_for(
                                    protocol,
                                    StatusCode::BAD_GATEWAY,
                                    "translation_failed",
                                    e.message(),
                                ));
                                continue;
                            }
                        }
                    }
                    tb.trace.actual_model = Some(eff_model.to_string());
                    tb.hop(TraceHop {
                        status: Some(status.as_u16()),
                        latency_ms: latency,
                        ..peer_hop(
                            peer_id,
                            cand_model,
                            if status.is_success() { "ok" } else { "failed" },
                            exhausted.then(|| "对端 KeyPool 已耗尽".to_string()),
                        )
                    });
                    return (
                        PipelineResponse {
                            status,
                            headers: out_headers,
                            body: body_stream,
                            hold: Vec::new(),
                            leases: Vec::new(),
                        },
                        DispatchMeta {
                            target_type: "peer",
                            target_id: Some(peer_id.to_string()),
                            zone: peer_zone.as_str().to_string(),
                            cross_zone_fallback: crossing_zone,
                            upstream_protocol: Some(protocol_str.to_string()),
                            translated: false,
                            stream,
                        },
                    );
                }
                Err(e) => {
                    had_target_failure = true;
                    had_affinity_breaking_failure = true;
                    if is_private_peer {
                        attempted_private_zone = true;
                    }
                    tb.hop(TraceHop {
                        latency_ms: ms_since(t0),
                        ..peer_hop(
                            peer_id,
                            cand_model,
                            "failed",
                            Some(format!("转发失败：{e}")),
                        )
                    });
                    s.peers.record_outcome(
                        peer_id,
                        PeerHealth::Unreachable,
                        None,
                        Some(format!("转发失败：{e}")),
                    );
                    let clear = !has_next;
                    if clear {
                        cleared_affinity = true;
                    }
                    report_outcome(
                        &s,
                        candidate,
                        &outcome_session,
                        OutcomeArgs {
                            ok: false,
                            detail: "peer_unreachable",
                            status: None,
                            error_code: Some("device-unavailable"),
                            affinity_break: true,
                            failover_rebind: false,
                            clear_affinity: clear,
                        },
                    )
                    .await;
                    last = Some(pipeline_error_for(
                        protocol,
                        StatusCode::SERVICE_UNAVAILABLE,
                        "peer_unreachable",
                        format!("对等节点 `{peer_id}` 不可达：{e}"),
                    ));
                    continue;
                }
            }
        }

        // 本节点自有 provider 候选
        let eff_model = candidate
            .model
            .as_deref()
            .filter(|m| !m.is_empty())
            .unwrap_or(&model);
        let target_protocol = candidate
            .protocol
            .as_deref()
            .filter(|p| !p.trim().is_empty())
            .map(normalize_protocol)
            .unwrap_or_else(|| protocol_str.to_string());
        let needs_translation = !same_protocol(protocol_str, &target_protocol);
        if (is_passthrough && needs_translation)
            || (!is_passthrough
                && zenpie_core::router::is_passthrough_only_protocol(&target_protocol))
        {
            tb.hop(provider_hop(
                candidate,
                "skipped",
                Some(format!(
                    "协议 `{protocol_str}` 与 `{target_protocol}` 严禁跨类转换，已跳过候选"
                )),
            ));
            continue;
        }
        if !caller.allows_zone_env(local_zone, cfg_snapshot.env.as_deref()) {
            tb.hop(provider_hop(
                candidate,
                "blocked",
                Some(format!("API Key 不允许安全域 {}", local_zone.as_str())),
            ));
            last = Some(pipeline_error_for(
                protocol,
                StatusCode::FORBIDDEN,
                "zone_not_allowed",
                format!("当前 API Key 不允许访问安全域 {}", local_zone.as_str()),
            ));
            continue;
        }
        let is_private_local = matches!(local_zone, NetworkZone::Local | NetworkZone::Intranet);
        let eff_plugin = if !candidate.plugin.is_empty() {
            candidate.plugin.clone()
        } else {
            s.provider_models
                .resolve_plugin_for_provider(&candidate.provider)
                .unwrap_or_default()
        };
        if !eff_plugin.is_empty()
            && !candidate.provider.is_empty()
            && !cfg_snapshot.is_model_enabled(&eff_plugin, &candidate.provider, eff_model)
        {
            tb.hop(provider_hop(
                candidate,
                "skipped",
                Some("模型已在供应商配置中停用".into()),
            ));
            last = Some(pipeline_error_for(
                protocol,
                StatusCode::NOT_FOUND,
                "model_disabled",
                format!(
                    "模型 `{eff_model}` 已在供应商 `{}` 中停用",
                    candidate.provider
                ),
            ));
            continue;
        }
        attempted_any_candidate = true;
        if needs_translation && !candidate.allow_protocol_translation {
            if is_private_local {
                attempted_private_zone = true;
            }
            tb.hop(provider_hop(
                candidate,
                "blocked",
                Some("该路由候选已禁用跨协议转换".into()),
            ));
            last = Some(pipeline_error_for(
                protocol,
                StatusCode::BAD_REQUEST,
                "protocol_translation_disabled",
                "该路由候选已禁用跨协议转换",
            ));
            continue;
        }
        // Determine effective reasoning effort + model WebSearch capability metadata.
        // Non-chat passthrough protocols strictly skip reasoning effort & WebSearch interception.
        let (model_max_output, model_web_search, inject_effort, mut sent_effort) = if is_passthrough
        {
            (None, None, None, None)
        } else {
            let model_meta = s
                .provider_models
                .find_model(&candidate.plugin, &candidate.provider, eff_model)
                .map(|(_, item)| item);
            let model_efforts = model_meta
                .as_ref()
                .map(|m| m.reasoning_efforts.clone())
                .unwrap_or_default();
            let max_output = model_meta
                .as_ref()
                .and_then(|m| m.limit.as_ref())
                .and_then(|l| l.output);
            let model_ws = model_meta.as_ref().and_then(|m| m.web_search.clone());
            let cached_clamp = effort_clamp_get(&s, &candidate.provider, eff_model);
            let (inject, sent) = match inbound_effort.as_deref() {
                None => {
                    let desired = cfg_snapshot
                        .model_policy
                        .reasoning_effort_for_agent(effective_agent);
                    let supported_pool = cached_clamp.as_deref().unwrap_or(&model_efforts);
                    if let Some(desired) = desired
                        && let Some(clamped) = clamp_effort(desired, supported_pool)
                    {
                        (Some(clamped.clone()), Some(clamped))
                    } else {
                        (None, None)
                    }
                }
                Some(inb) => {
                    let supported_pool = cached_clamp.as_deref().unwrap_or(&model_efforts);
                    if !supported_pool.is_empty()
                        && let Some(clamped) = clamp_effort(inb, supported_pool)
                        && clamped != inb
                    {
                        (Some(clamped.clone()), Some(clamped))
                    } else {
                        (None, Some(inb.to_string()))
                    }
                }
            };
            (max_output, model_ws, inject, sent)
        };
        if let Some(ref eff) = sent_effort {
            tb.trace.reasoning_effort = Some(eff.clone());
        }
        let ws_action = inbound_web_search.as_ref().map(|inb_ws| {
            let policy_mode =
                cfg_snapshot.effective_web_search_mode(&eff_plugin, &candidate.provider);
            let can_emulate = !is_recursive_search && s.bus.active(Slot::Mcp).is_some();
            let action = web_search::resolve_web_search_action(
                policy_mode,
                &target_protocol,
                eff_model,
                model_web_search.as_ref(),
                inb_ws,
                can_emulate,
            );
            tb.trace.web_search_mode = Some(action.trace_label().to_string());
            action
        });
        let (
            upstream_path,
            req_headers,
            req_body,
            wire_body_for_retry,
            translated_ctx,
            emulated_round0,
        ) = if needs_translation {
            let mut req_ctx = json!({
                "schema_version": 1,
                "request_id": fed.request_id,
                "from_protocol": protocol_str,
                "to_protocol": target_protocol,
                "inbound_model": model,
                "upstream_model": eff_model,
                "stream": stream,
                "lossy_mode": proto_cfg.lossy_mode,
                "agent_id": effective_agent,
            });
            match ws_action.as_ref() {
                Some(web_search::ResolvedWebSearchAction::Native(quirks)) => {
                    req_ctx["web_search_mode"] = json!("native");
                    if !quirks.is_empty() {
                        req_ctx["web_search_quirks"] = json!(quirks);
                    }
                }
                Some(web_search::ResolvedWebSearchAction::Emulate) => {
                    req_ctx["web_search_mode"] = json!("emulate");
                }
                Some(web_search::ResolvedWebSearchAction::Strip) => {
                    req_ctx["web_search_mode"] = json!("drop");
                }
                None => {}
            }
            match s
                .protocol
                .translate_request(
                    &s,
                    &ctx,
                    req_ctx,
                    "POST",
                    path,
                    forward.clone(),
                    body.clone(),
                    600_000,
                )
                .await
            {
                Ok(t) => {
                    let effective_inject = inject_effort
                        .as_deref()
                        .filter(|eff| !should_skip_post_translation_effort(&t.warnings, eff));
                    if let Some(ref sent) = sent_effort
                        && should_skip_post_translation_effort(&t.warnings, sent)
                    {
                        sent_effort = None;
                        tb.trace.reasoning_effort = None;
                    }
                    let want_emulate = matches!(
                        ws_action,
                        Some(web_search::ResolvedWebSearchAction::Emulate)
                    );
                    if want_emulate || effective_inject.is_some() || sent_effort.is_some() {
                        match t.body.collect().await {
                            Ok(mut bytes) => {
                                let mut parsed_opt = serde_json::from_slice::<Value>(&bytes).ok();
                                if let Some(eff) = effective_inject
                                    && let Some(parsed) = parsed_opt.as_mut()
                                {
                                    inject_reasoning_effort(
                                        parsed,
                                        &target_protocol,
                                        eff_model,
                                        model_max_output,
                                        eff,
                                    );
                                    if let Ok(rewritten) = serde_json::to_vec(parsed) {
                                        bytes = rewritten;
                                    }
                                }
                                let emulated_info = if want_emulate
                                    && let Some(mut parsed) = parsed_opt
                                {
                                    let standin = t
                                        .meta
                                        .as_ref()
                                        .and_then(|m| {
                                            m.get("emulated_search_tool").and_then(Value::as_str)
                                        })
                                        .filter(|s| !s.is_empty())
                                        .map(str::to_string)
                                        .unwrap_or_else(|| {
                                            // Built-in fallback codec drops native search; inject stand-in directly.
                                            let inb_ws = inbound_web_search
                                                .as_ref()
                                                .expect("emulate implies inbound_web_search");
                                            web_search::inject_target_standin_tool(
                                                &target_protocol,
                                                &mut parsed,
                                                inb_ws,
                                            )
                                        });
                                    Some((parsed, standin))
                                } else {
                                    None
                                };
                                let bytes = Bytes::from(bytes);
                                let retry_buf = sent_effort.as_ref().map(|_| bytes.clone());
                                (
                                    t.url,
                                    t.headers,
                                    Body::from_bytes(bytes),
                                    retry_buf,
                                    Some((t.lease, t.meta, t.warnings, t._hold)),
                                    emulated_info,
                                )
                            }
                            Err(e) => {
                                if is_private_local {
                                    attempted_private_zone = true;
                                }
                                tb.hop(TraceHop {
                                    upstream_protocol: Some(target_protocol.clone()),
                                    translated: true,
                                    ..provider_hop(
                                        candidate,
                                        "failed",
                                        Some(format!("protocol_translation_failed: {}", e.message)),
                                    )
                                });
                                last = Some(pipeline_error_for(
                                    protocol,
                                    StatusCode::BAD_GATEWAY,
                                    "translation_failed",
                                    e.message,
                                ));
                                continue;
                            }
                        }
                    } else {
                        (
                            t.url,
                            t.headers,
                            t.body,
                            None,
                            Some((t.lease, t.meta, t.warnings, t._hold)),
                            None,
                        )
                    }
                }
                Err(TranslationError::Rejected(msg)) => {
                    if is_private_local {
                        attempted_private_zone = true;
                    }
                    tb.hop(TraceHop {
                        upstream_protocol: Some(target_protocol.clone()),
                        translated: true,
                        ..provider_hop(candidate, "failed", Some(msg.clone()))
                    });
                    last = Some(pipeline_error_for(
                        protocol,
                        StatusCode::BAD_REQUEST,
                        "unsupported_feature",
                        msg,
                    ));
                    continue;
                }
                Err(TranslationError::Failed(msg)) => {
                    if is_private_local {
                        attempted_private_zone = true;
                    }
                    tb.hop(TraceHop {
                        upstream_protocol: Some(target_protocol.clone()),
                        translated: true,
                        ..provider_hop(
                            candidate,
                            "failed",
                            Some(format!("protocol_translation_failed: {msg}")),
                        )
                    });
                    last = Some(pipeline_error_for(
                        protocol,
                        StatusCode::BAD_GATEWAY,
                        "translation_failed",
                        msg,
                    ));
                    continue;
                }
            }
        } else {
            if matches!(ws_action, Some(web_search::ResolvedWebSearchAction::Strip))
                && proto_cfg.lossy_mode.eq_ignore_ascii_case("strict")
            {
                if is_private_local {
                    attempted_private_zone = true;
                }
                let msg = "unsupported_feature (dropped:hosted_tool:web_search): target provider does not support native web_search".to_string();
                tb.hop(provider_hop(candidate, "failed", Some(msg.clone())));
                last = Some(pipeline_error_for(
                    protocol,
                    StatusCode::BAD_REQUEST,
                    "unsupported_feature",
                    msg,
                ));
                continue;
            }
            let mut emulated_info: Option<(Value, String)> = None;
            let ws_needs_rewrite = matches!(
                ws_action.as_ref(),
                Some(web_search::ResolvedWebSearchAction::Strip)
                    | Some(web_search::ResolvedWebSearchAction::Emulate)
            ) || matches!(
                ws_action.as_ref(),
                Some(web_search::ResolvedWebSearchAction::Native(q)) if !q.is_empty()
            );
            let (p, bytes) = match gemini {
                Some(g) => {
                    if let Err(reason) = validate_gemini_model(eff_model) {
                        if is_private_local {
                            attempted_private_zone = true;
                        }
                        tb.hop(provider_hop(candidate, "failed", Some(reason.to_string())));
                        last = Some(pipeline_error_for(
                            protocol,
                            StatusCode::BAD_GATEWAY,
                            "invalid_candidate_model",
                            format!("路由候选模型 `{eff_model}` 不合法：{reason}"),
                        ));
                        continue;
                    }
                    let raw_bytes = if inject_effort.is_some() || ws_needs_rewrite {
                        let mut candidate_req = request.clone();
                        if let Some(ref eff) = inject_effort {
                            inject_reasoning_effort(
                                &mut candidate_req,
                                &target_protocol,
                                eff_model,
                                model_max_output,
                                eff,
                            );
                        }
                        match ws_action.as_ref() {
                            Some(web_search::ResolvedWebSearchAction::Strip) => {
                                web_search::strip_native_web_search_in_place(
                                    protocol,
                                    &mut candidate_req,
                                );
                            }
                            Some(web_search::ResolvedWebSearchAction::Native(quirks)) => {
                                web_search::apply_same_protocol_native_quirks(
                                    &target_protocol,
                                    eff_model,
                                    quirks,
                                    &mut candidate_req,
                                );
                            }
                            Some(web_search::ResolvedWebSearchAction::Emulate) => {
                                let inb_ws = inbound_web_search
                                    .as_ref()
                                    .expect("emulate implies inbound_web_search");
                                let standin = web_search::inject_target_standin_tool(
                                    &target_protocol,
                                    &mut candidate_req,
                                    inb_ws,
                                );
                                emulated_info = Some((candidate_req.clone(), standin));
                            }
                            None => {}
                        }
                        Bytes::from(
                            serde_json::to_vec(&candidate_req).unwrap_or_else(|_| body.to_vec()),
                        )
                    } else {
                        body.clone()
                    };
                    (g.canonical_path(eff_model), raw_bytes)
                }
                None => {
                    let raw_bytes = if inject_effort.is_none()
                        && !ws_needs_rewrite
                        && raw_body_model == Some(eff_model)
                    {
                        body.clone()
                    } else {
                        let mut candidate_req = request.clone();
                        if raw_body_model != Some(eff_model) {
                            candidate_req["model"] = Value::String(eff_model.to_string());
                        }
                        if let Some(ref eff) = inject_effort {
                            inject_reasoning_effort(
                                &mut candidate_req,
                                &target_protocol,
                                eff_model,
                                model_max_output,
                                eff,
                            );
                        }
                        match ws_action.as_ref() {
                            Some(web_search::ResolvedWebSearchAction::Strip) => {
                                web_search::strip_native_web_search_in_place(
                                    protocol,
                                    &mut candidate_req,
                                );
                            }
                            Some(web_search::ResolvedWebSearchAction::Native(quirks)) => {
                                web_search::apply_same_protocol_native_quirks(
                                    &target_protocol,
                                    eff_model,
                                    quirks,
                                    &mut candidate_req,
                                );
                            }
                            Some(web_search::ResolvedWebSearchAction::Emulate) => {
                                let inb_ws = inbound_web_search
                                    .as_ref()
                                    .expect("emulate implies inbound_web_search");
                                let standin = web_search::inject_target_standin_tool(
                                    &target_protocol,
                                    &mut candidate_req,
                                    inb_ws,
                                );
                                emulated_info = Some((candidate_req.clone(), standin));
                            }
                            None => {}
                        }
                        Bytes::from(serde_json::to_vec(&candidate_req).unwrap_or_default())
                    };
                    (path.to_string(), raw_bytes)
                }
            };
            let retry_buf = if is_passthrough {
                None
            } else {
                sent_effort.as_ref().map(|_| bytes.clone())
            };
            (
                p,
                forward.clone(),
                Body::from_bytes(bytes),
                retry_buf,
                None,
                emulated_info,
            )
        };
        let plugin = match s.loader.plugin(&candidate.plugin).await {
            Ok(p) => p,
            Err(e) => {
                had_target_failure = true;
                had_affinity_breaking_failure = true;
                if is_private_local {
                    attempted_private_zone = true;
                }
                tb.hop(provider_hop(candidate, "failed", Some(e.to_string())));
                last = Some(pipeline_error_for(
                    protocol,
                    StatusCode::BAD_GATEWAY,
                    "provider_unavailable",
                    e.to_string(),
                ));
                continue;
            }
        };
        let pool = candidate
            .pool
            .clone()
            .unwrap_or_else(|| candidate.provider.clone());
        if let Some((round0_req_json, standin_tool_name)) = emulated_round0
            && let Some(inb_ws) = inbound_web_search.as_ref()
        {
            let t0 = Instant::now();
            match web_search::execute_emulated_web_search(web_search::EmulateParams {
                shared: Arc::clone(&s),
                plugin: Arc::clone(&plugin),
                ctx: ctx.clone(),
                provider: candidate.provider.clone(),
                pool: pool.clone(),
                upstream_path: upstream_path.clone(),
                headers_json: req_headers.clone(),
                inbound_protocol: protocol,
                target_protocol: target_protocol.clone(),
                inbound_model: model.clone(),
                request_id: fed.request_id.clone(),
                effective_agent: effective_agent.map(str::to_string),
                stream,
                has_next,
                standin_tool_name,
                inbound_ws: inb_ws.clone(),
                round0_req_json,
            })
            .await
            {
                Ok(emulated_resp) => {
                    let is_ok = emulated_resp.status.is_success();
                    let status_code = emulated_resp.status.as_u16();
                    let aff_break = !is_ok && should_break_affinity(Some(status_code), None);
                    tb.trace.actual_model = Some(eff_model.to_string());
                    tb.hop(TraceHop {
                        status: Some(status_code),
                        latency_ms: ms_since(t0),
                        upstream_protocol: needs_translation.then(|| target_protocol.clone()),
                        translated: needs_translation,
                        ..provider_hop(candidate, if is_ok { "ok" } else { "failed" }, None)
                    });
                    report_outcome(
                        &s,
                        candidate,
                        &outcome_session,
                        OutcomeArgs {
                            ok: is_ok,
                            detail: &format!("status {status_code}"),
                            status: Some(status_code),
                            error_code: None,
                            affinity_break: aff_break,
                            failover_rebind: is_ok && had_target_failure,
                            clear_affinity: aff_break,
                        },
                    )
                    .await;
                    return (
                        emulated_resp,
                        DispatchMeta {
                            target_type: "provider",
                            target_id: Some(format!("{}:{}", candidate.plugin, candidate.provider)),
                            zone: local_zone.as_str().to_string(),
                            cross_zone_fallback: false,
                            upstream_protocol: Some(target_protocol),
                            translated: needs_translation,
                            stream,
                        },
                    );
                }
                Err(web_search::EmulateDispatchError::RetryStatus(status_code)) => {
                    had_target_failure = true;
                    had_affinity_breaking_failure = true;
                    if is_private_local {
                        attempted_private_zone = true;
                    }
                    tb.hop(TraceHop {
                        status: Some(status_code),
                        latency_ms: ms_since(t0),
                        upstream_protocol: needs_translation.then(|| target_protocol.clone()),
                        translated: needs_translation,
                        ..provider_hop(candidate, "failed", None)
                    });
                    report_outcome(
                        &s,
                        candidate,
                        &outcome_session,
                        OutcomeArgs {
                            ok: false,
                            detail: &format!("status {status_code}"),
                            status: Some(status_code),
                            error_code: None,
                            affinity_break: true,
                            failover_rebind: false,
                            clear_affinity: false,
                        },
                    )
                    .await;
                    continue;
                }
                Err(web_search::EmulateDispatchError::Plugin(pe, detail)) => {
                    let aff_break = should_break_affinity(None, Some(pe.code));
                    let retry = retryable(pe.code);
                    had_target_failure = true;
                    had_affinity_breaking_failure |= aff_break;
                    let clear = (!retry || !has_next) && aff_break;
                    if clear {
                        cleared_affinity = true;
                    }
                    if is_private_local {
                        attempted_private_zone = true;
                    }
                    tb.hop(TraceHop {
                        latency_ms: ms_since(t0),
                        upstream_protocol: needs_translation.then(|| target_protocol.clone()),
                        translated: needs_translation,
                        ..provider_hop(candidate, "failed", Some(detail.clone()))
                    });
                    report_outcome(
                        &s,
                        candidate,
                        &outcome_session,
                        OutcomeArgs {
                            ok: false,
                            detail: &detail,
                            status: None,
                            error_code: Some(pe.code.as_wit()),
                            affinity_break: aff_break,
                            failover_rebind: false,
                            clear_affinity: clear,
                        },
                    )
                    .await;
                    last = Some(plugin_error_pipeline(protocol, &pe));
                    if retry {
                        continue;
                    }
                    break;
                }
            }
        }
        let headers_json = req_headers;
        let provider = candidate.provider.clone();
        let t0 = Instant::now();
        let call_upstream_path = upstream_path.clone();
        let call_headers_json = headers_json.clone();
        let call_provider = provider.clone();
        let call_pool = pool.clone();
        let call = plugin
            .call_with_bodies(&ctx, "provider", "call", vec![req_body], move |h| {
                serde_json::to_vec(&json!({
                    "provider-id": call_provider,
                    "cred": {"pool": call_pool},
                    "req": {"method": "POST", "url": call_upstream_path, "headers": call_headers_json, "body": h[0], "timeout-ms": 600_000},
                }))
                .unwrap_or_default()
            })
            .await;
        let mut out = match call {
            Ok(out) => out,
            Err(e) => {
                let detail = e.to_string();
                let pe = e.into_plugin_error();
                let aff_break = should_break_affinity(None, Some(pe.code));
                had_target_failure = true;
                had_affinity_breaking_failure |= aff_break;
                let clear = !has_next && aff_break;
                if clear {
                    cleared_affinity = true;
                }
                if is_private_local {
                    attempted_private_zone = true;
                }
                tb.hop(TraceHop {
                    latency_ms: ms_since(t0),
                    upstream_protocol: needs_translation.then(|| target_protocol.clone()),
                    translated: needs_translation,
                    ..provider_hop(candidate, "failed", Some(detail.clone()))
                });
                report_outcome(
                    &s,
                    candidate,
                    &outcome_session,
                    OutcomeArgs {
                        ok: false,
                        detail: &detail,
                        status: None,
                        error_code: Some(pe.code.as_wit()),
                        affinity_break: aff_break,
                        failover_rebind: false,
                        clear_affinity: clear,
                    },
                )
                .await;
                last = Some(plugin_error_pipeline(protocol, &pe));
                continue;
            }
        };
        let mut resp = match unwrap_result(out.value.clone().unwrap_or(Value::Null)) {
            Ok(r) => r,
            Err(e) => {
                let aff_break = should_break_affinity(None, Some(e.code));
                let retry = retryable(e.code);
                had_target_failure = true;
                had_affinity_breaking_failure |= aff_break;
                let clear = (!retry || !has_next) && aff_break;
                if clear {
                    cleared_affinity = true;
                }
                if is_private_local {
                    attempted_private_zone = true;
                }
                tb.hop(TraceHop {
                    latency_ms: ms_since(t0),
                    upstream_protocol: needs_translation.then(|| target_protocol.clone()),
                    translated: needs_translation,
                    ..provider_hop(candidate, "failed", Some(e.code.as_wit().to_string()))
                });
                report_outcome(
                    &s,
                    candidate,
                    &outcome_session,
                    OutcomeArgs {
                        ok: false,
                        detail: e.code.as_wit(),
                        status: None,
                        error_code: Some(e.code.as_wit()),
                        affinity_break: aff_break,
                        failover_rebind: false,
                        clear_affinity: clear,
                    },
                )
                .await;
                last = Some(plugin_error_pipeline(protocol, &e));
                if retry {
                    continue;
                }
                break;
            }
        };
        let mut status = resp.get("status").and_then(Value::as_u64).unwrap_or(502) as u16;
        // 429 / 5xx / 凭证失效（401、403）都是「这个候选现在不可用」，换下一个候选；
        // 其余 4xx 是请求本身的问题，原样返回给客户端
        if (status == 429 || status == 401 || status == 403 || status >= 500) && has_next {
            had_target_failure = true;
            had_affinity_breaking_failure = true;
            if is_private_local {
                attempted_private_zone = true;
            }
            tb.hop(TraceHop {
                status: Some(status),
                latency_ms: ms_since(t0),
                upstream_protocol: needs_translation.then(|| target_protocol.clone()),
                translated: needs_translation,
                ..provider_hop(candidate, "failed", None)
            });
            report_outcome(
                &s,
                candidate,
                &outcome_session,
                OutcomeArgs {
                    ok: false,
                    detail: &format!("status {status}"),
                    status: Some(status),
                    error_code: None,
                    affinity_break: true,
                    failover_rebind: false,
                    clear_affinity: false,
                },
            )
            .await;
            continue;
        }
        let handle = resp.get("body").and_then(Value::as_u64).unwrap_or(0) as u32;
        let mut upstream = out.take_body(handle).unwrap_or_else(Body::empty);
        let mut upstream_headers_wire = resp
            .get("headers")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        // Tier 4: HTTP 400 effort-refusal clamp cache & single retry (Magpie effort_clamp pattern).
        if !is_passthrough
            && status == 400
            && let Some(sent) = sent_effort.clone()
            && let Some(orig_bytes) = wire_body_for_retry
        {
            match upstream.collect().await {
                Ok(err_bytes) => {
                    if let Some(accepted) = parse_effort_refusal_accepted(&err_bytes, &sent)
                        && let Some(clamped) = clamp_effort(&sent, &accepted)
                        && clamped != sent
                        && let Ok(mut retry_json) = serde_json::from_slice::<Value>(&orig_bytes)
                    {
                        effort_clamp_put(&s, &candidate.provider, eff_model, accepted);
                        inject_reasoning_effort(
                            &mut retry_json,
                            &target_protocol,
                            eff_model,
                            model_max_output,
                            &clamped,
                        );
                        if let Ok(retry_bytes) = serde_json::to_vec(&retry_json) {
                            sent_effort = Some(clamped.clone());
                            tb.trace.reasoning_effort = Some(clamped);
                            let retry_provider = provider.clone();
                            let retry_pool = pool.clone();
                            let retry_path = upstream_path.clone();
                            let retry_headers = headers_json.clone();
                            if let Ok(retry_out) = plugin
                                .call_with_bodies(
                                    &ctx,
                                    "provider",
                                    "call",
                                    vec![Body::from_bytes(retry_bytes)],
                                    move |h| {
                                        serde_json::to_vec(&json!({
                                            "provider-id": retry_provider,
                                            "cred": {"pool": retry_pool},
                                            "req": {"method": "POST", "url": retry_path, "headers": retry_headers, "body": h[0], "timeout-ms": 600_000},
                                        }))
                                        .unwrap_or_default()
                                    },
                                )
                                .await
                                && let Ok(retry_resp) =
                                    unwrap_result(retry_out.value.clone().unwrap_or(Value::Null))
                            {
                                out = retry_out;
                                resp = retry_resp;
                                status = resp.get("status").and_then(Value::as_u64).unwrap_or(502)
                                    as u16;
                                let h2 =
                                    resp.get("body").and_then(Value::as_u64).unwrap_or(0) as u32;
                                upstream = out.take_body(h2).unwrap_or_else(Body::empty);
                                upstream_headers_wire = resp
                                    .get("headers")
                                    .and_then(Value::as_array)
                                    .cloned()
                                    .unwrap_or_default();
                            } else {
                                upstream = Body::from_bytes(err_bytes);
                            }
                        } else {
                            upstream = Body::from_bytes(err_bytes);
                        }
                    } else {
                        upstream = Body::from_bytes(err_bytes);
                    }
                }
                Err(_) => {
                    upstream = Body::empty();
                }
            }
        }
        let _ = sent_effort;
        let is_ok = status < 400;
        let aff_break = !is_ok && should_break_affinity(Some(status), None);
        let clear = aff_break;
        let rebind = is_ok && had_target_failure;
        tb.trace.actual_model = Some(eff_model.to_string());
        if let Some((lease, req_meta, mut warnings, _req_hold)) = translated_ctx {
            let resp_ctx = json!({
                "schema_version": 1,
                "request_id": fed.request_id,
                "from_protocol": target_protocol,
                "to_protocol": protocol_str,
                "inbound_model": model,
                "upstream_model": eff_model,
                "stream": stream && status < 400,
                "lossy_mode": proto_cfg.lossy_mode,
                "is_error": status >= 400,
                "request_meta": req_meta,
            });
            match s
                .protocol
                .translate_response(
                    lease,
                    &ctx,
                    resp_ctx,
                    status,
                    upstream_headers_wire,
                    upstream,
                    DROP_RESPONSE_HEADERS,
                )
                .await
            {
                Ok(mut tr) => {
                    for w in tr.warnings {
                        if !warnings.contains(&w) {
                            warnings.push(w);
                        }
                    }
                    if status == 429 || status >= 500 {
                        tr.headers.insert(
                            HeaderName::from_static(federation_headers::EXHAUSTED),
                            HeaderValue::from_static("true"),
                        );
                    }
                    attach_warning_header(
                        &mut tr.headers,
                        &warnings,
                        proto_cfg.expose_warning_header,
                    );
                    let tr_ok = tr.status < 400;
                    let tr_aff_break = !tr_ok && should_break_affinity(Some(tr.status), None);
                    tb.hop(TraceHop {
                        status: Some(tr.status),
                        latency_ms: ms_since(t0),
                        upstream_protocol: Some(target_protocol.clone()),
                        translated: true,
                        translation_warnings: warnings,
                        ..provider_hop(candidate, if tr_ok { "ok" } else { "failed" }, None)
                    });
                    let mut hold = vec![out];
                    if let Some(h) = tr.hold_output {
                        hold.push(h);
                    }
                    report_outcome(
                        &s,
                        candidate,
                        &outcome_session,
                        OutcomeArgs {
                            ok: tr_ok,
                            detail: &format!("status {}", tr.status),
                            status: Some(tr.status),
                            error_code: None,
                            affinity_break: tr_aff_break,
                            failover_rebind: tr_ok && had_target_failure,
                            clear_affinity: tr_aff_break,
                        },
                    )
                    .await;
                    let body_for_pipeline = if tr_ok && !outcome_session.session_key.is_empty() {
                        let (tx, wrapped) = Body::channel(zenpie_host::wasm::PIPE_CAPACITY);
                        let shared_stream = Arc::clone(&s);
                        let cand_stream = candidate.clone();
                        let sess_stream = outcome_session.clone();
                        let mut body = tr.body;
                        tokio::spawn(async move {
                            while let Some(item) = body.next_chunk().await {
                                match item {
                                    Ok(chunk) => {
                                        if tx.send(Ok(chunk)).await.is_err() {
                                            return;
                                        }
                                    }
                                    Err(e) => {
                                        let code_str = e.code.as_wit().to_string();
                                        let _ = tx.send(Err(e)).await;
                                        report_outcome(
                                            &shared_stream,
                                            &cand_stream,
                                            &sess_stream,
                                            OutcomeArgs {
                                                ok: false,
                                                detail: "stream_interrupted",
                                                status: None,
                                                error_code: Some(&code_str),
                                                affinity_break: true,
                                                failover_rebind: false,
                                                clear_affinity: true,
                                            },
                                        )
                                        .await;
                                        return;
                                    }
                                }
                            }
                        });
                        wrapped
                    } else {
                        tr.body
                    };
                    return (
                        PipelineResponse {
                            status: StatusCode::from_u16(tr.status)
                                .unwrap_or(StatusCode::BAD_GATEWAY),
                            headers: tr.headers,
                            body: body_for_pipeline,
                            hold,
                            leases: tr.hold_lease.into_iter().collect(),
                        },
                        DispatchMeta {
                            target_type: "provider",
                            target_id: Some(format!("{}:{}", candidate.plugin, candidate.provider)),
                            zone: local_zone.as_str().to_string(),
                            cross_zone_fallback: false,
                            upstream_protocol: Some(target_protocol),
                            translated: true,
                            stream,
                        },
                    );
                }
                Err(e) => {
                    had_target_failure = true;
                    had_affinity_breaking_failure = true;
                    let clear_tr = !has_next;
                    if clear_tr {
                        cleared_affinity = true;
                    }
                    tb.hop(TraceHop {
                        status: Some(status),
                        latency_ms: ms_since(t0),
                        upstream_protocol: Some(target_protocol.clone()),
                        translated: true,
                        ..provider_hop(
                            candidate,
                            "failed",
                            Some(format!("protocol_translation_failed: {}", e.message())),
                        )
                    });
                    report_outcome(
                        &s,
                        candidate,
                        &outcome_session,
                        OutcomeArgs {
                            ok: false,
                            detail: "protocol_translation_failed",
                            status: Some(status),
                            error_code: None,
                            affinity_break: true,
                            failover_rebind: false,
                            clear_affinity: clear_tr,
                        },
                    )
                    .await;
                    last = Some(pipeline_error_for(
                        protocol,
                        StatusCode::BAD_GATEWAY,
                        "translation_failed",
                        e.message(),
                    ));
                    continue;
                }
            }
        }
        tb.hop(TraceHop {
            status: Some(status),
            latency_ms: ms_since(t0),
            ..provider_hop(candidate, if is_ok { "ok" } else { "failed" }, None)
        });
        report_outcome(
            &s,
            candidate,
            &outcome_session,
            OutcomeArgs {
                ok: is_ok,
                detail: &format!("status {status}"),
                status: Some(status),
                error_code: None,
                affinity_break: aff_break,
                failover_rebind: rebind,
                clear_affinity: clear,
            },
        )
        .await;
        let mut resp_headers = HeaderMap::new();
        for h in &upstream_headers_wire {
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
                resp_headers.append(n, v);
            }
        }
        if status == 429 || status >= 500 {
            resp_headers.insert(
                HeaderName::from_static(federation_headers::EXHAUSTED),
                HeaderValue::from_static("true"),
            );
        }
        let body_for_pipeline = if is_ok && !outcome_session.session_key.is_empty() {
            let (tx, wrapped) = Body::channel(zenpie_host::wasm::PIPE_CAPACITY);
            let shared_stream = Arc::clone(&s);
            let cand_stream = candidate.clone();
            let sess_stream = outcome_session.clone();
            tokio::spawn(async move {
                let mut body = upstream;
                while let Some(item) = body.next_chunk().await {
                    match item {
                        Ok(chunk) => {
                            if tx.send(Ok(chunk)).await.is_err() {
                                return;
                            }
                        }
                        Err(e) => {
                            let code_str = e.code.as_wit().to_string();
                            let _ = tx.send(Err(e)).await;
                            report_outcome(
                                &shared_stream,
                                &cand_stream,
                                &sess_stream,
                                OutcomeArgs {
                                    ok: false,
                                    detail: "stream_interrupted",
                                    status: None,
                                    error_code: Some(&code_str),
                                    affinity_break: true,
                                    failover_rebind: false,
                                    clear_affinity: true,
                                },
                            )
                            .await;
                            return;
                        }
                    }
                }
            });
            wrapped
        } else {
            upstream
        };
        return (
            PipelineResponse {
                status: StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_GATEWAY),
                headers: resp_headers,
                body: body_for_pipeline,
                hold: vec![out],
                leases: Vec::new(),
            },
            DispatchMeta {
                target_type: "provider",
                target_id: Some(format!("{}:{}", candidate.plugin, candidate.provider)),
                zone: local_zone.as_str().to_string(),
                cross_zone_fallback: false,
                upstream_protocol: Some(protocol_str.to_string()),
                translated: false,
                stream,
            },
        );
    }
    if had_affinity_breaking_failure && !cleared_affinity {
        report_clear_affinity(&s, &outcome_session, "all_candidates_failed").await;
    }
    if !attempted_any_candidate && last.is_none() {
        tb.trace.error_summary = Some(format!("没有可用路由：{model}"));
        return (
            pipeline_error_for(
                protocol,
                StatusCode::NOT_FOUND,
                "model_not_found",
                format!("没有可用路由：{model}"),
            ),
            default_meta,
        );
    }
    let failed = last.unwrap_or_else(|| {
        pipeline_error_for(
            protocol,
            StatusCode::BAD_GATEWAY,
            "all_candidates_failed",
            "全部候选均失败",
        )
    });
    (attach_pipeline_exhausted(failed), default_meta)
}

// ------------------------------------------------------------------ /mcp

/// 目录中的一个工具（本机自有或单跳对等节点镜像）。
#[derive(Debug, Clone)]
struct CatalogEntry {
    id: String,
    name: String,
    description: String,
    load_mode: LoadMode,
    schema: Option<Value>,
    /// mcp-hub 对尚未展开的动态服务返回的占位（只表示「有可检索的工具」）。
    placeholder: bool,
    /// 若来自对等节点，记录 `(peer_id, remote_tool_name)`；本机自有为 `None`。
    peer: Option<(String, String)>,
}

fn rpc_ok(id: &Value, result: Value) -> Response {
    Json(json!({"jsonrpc": "2.0", "id": id, "result": result})).into_response()
}

fn rpc_err(id: &Value, code: i64, message: impl Into<String>) -> Response {
    Json(json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message.into()}}))
        .into_response()
}

/// 调用独占 `mcp` 插件的 `discover-catalog`。
///
/// `peers` 为宿主下发的对等节点自有工具（`ctx.peers`，08 规范 §5.1）；插件按三维矩阵过滤后，
/// Peer 条目带 `peer: {id, tool}` 回来，由 [`catalog`] 校验后交给宿主单跳转发。
async fn local_mcp_catalog(
    s: &Shared,
    agent: Option<&str>,
    include_dynamic: bool,
    peers: Value,
) -> Result<Vec<CatalogEntry>, PluginError> {
    let raw_items: Vec<Value> = if s.bus.active(Slot::Mcp).is_some() {
        let payload = serde_json::to_vec(
            &json!({"ctx": {"agent": agent, "include_dynamic": include_dynamic, "peers": peers}}),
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
        items.as_array().cloned().unwrap_or_default()
    } else {
        Vec::new()
    };

    let mut out = Vec::new();
    for t in raw_items {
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
            load_mode: serde_json::from_value(t.get("load_mode").cloned().unwrap_or(Value::Null))
                .unwrap_or_default(),
            schema: t.get("input_schema").cloned().filter(|v| !v.is_null()),
            placeholder: t
                .get("placeholder")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            peer: t.get("peer").and_then(|p| {
                Some((
                    p.get("id")?.as_str()?.to_string(),
                    p.get("tool")?.as_str()?.to_string(),
                ))
            }),
        });
    }
    Ok(out)
}

/// Peer 工具下发表：`(peer_id, 对端工具名) → 对端 Schema`，用于校验插件回传的 Peer 条目与补全动态条目 Schema。
type PeerToolIndex = BTreeMap<(String, String), Option<Value>>;

/// 组装 `ctx.peers`：只含已启用、在线（非 Unreachable）、且调用方安全域允许的对等节点的自有工具。
fn peer_ctx(s: &Shared, caller: &Caller) -> (Value, PeerToolIndex) {
    let cfg = s.config();
    let catalogs = s.peers.catalogs();
    let mut list = Vec::new();
    let mut index = PeerToolIndex::new();
    for peer in cfg.peers.iter().filter(|p| p.enabled) {
        let pzone = NetworkZone::parse_lossy(&peer.zone);
        if !caller.allows_zone_env(pzone, peer.env.as_deref()) {
            continue;
        }
        let Some((health, cat)) = catalogs.get(&peer.id) else {
            continue;
        };
        // 单节点离线隔离（§5.1）：不可达节点的工具整体不下发，不阻塞其他节点
        if *health == PeerHealth::Unreachable || cat.mcp_tools.is_empty() {
            continue;
        }
        let tools: Vec<Value> = cat
            .mcp_tools
            .iter()
            .map(|t| {
                index.insert((peer.id.clone(), t.name.clone()), t.input_schema.clone());
                json!({
                    "name": t.name,
                    "description": t.description,
                    "suggested_load_mode": t.suggested_load_mode,
                    "input_schema": t.input_schema,
                })
            })
            .collect();
        list.push(json!({
            "id": peer.id,
            "name": if peer.name.is_empty() { &peer.id } else { &peer.name },
            "zone": pzone.as_str(),
            "env": peer.env,
            "tools": tools,
        }));
    }
    (Value::Array(list), index)
}

/// 聚合目录：本机自有工具 +（允许单跳联邦时）经 `mcp` 插件三维矩阵放行的对等节点工具（08 规范 §5.1）。
///
/// 宿主只负责下发与转发：哪些 Peer 工具对哪个 Agent 可见、静态还是动态、叫什么名字都由插件决定；
/// 插件回传的 Peer 条目必须能在下发表里找到，否则丢弃（插件无法借此让宿主转发到任意节点或工具）。
async fn catalog(
    s: &Shared,
    caller: &Caller,
    agent: Option<&str>,
    include_dynamic: bool,
    include_peers: bool,
) -> Result<Vec<CatalogEntry>, PluginError> {
    let cfg = s.config();
    let local_zone = NetworkZone::parse_lossy(&cfg.zone);
    let local_ok = caller.allows_zone_env(local_zone, cfg.env.as_deref());
    let (peers, index) = if include_peers {
        peer_ctx(s, caller)
    } else {
        (json!([]), PeerToolIndex::new())
    };
    if !local_ok && index.is_empty() {
        return Ok(Vec::new());
    }
    let entries = local_mcp_catalog(s, agent, include_dynamic, peers).await?;
    Ok(entries
        .into_iter()
        .filter_map(|mut e| match e.peer.clone() {
            None => local_ok.then_some(e),
            Some(key) => match index.get(&key) {
                Some(schema) => {
                    if e.schema.is_none() {
                        e.schema = schema.clone().or_else(|| Some(json!({"type": "object"})));
                    }
                    Some(e)
                }
                None => {
                    tracing::warn!(peer = %key.0, tool = %key.1, "mcp 插件回传了未下发的对等节点工具，已丢弃");
                    None
                }
            },
        })
        .collect())
}

async fn tool_schema(s: &Shared, agent: Option<&str>, entry: &CatalogEntry) -> Value {
    if let Some(schema) = &entry.schema {
        return schema.clone();
    }
    if s.bus.active(Slot::Mcp).is_some() {
        let payload = serde_json::to_vec(&json!({"ctx": {"agent": agent}, "tool-id": entry.id}))
            .unwrap_or_default();
        return s
            .bus
            .invoke(
                &CallContext::host().with_budget(CONTROL_BUDGET),
                Slot::Mcp,
                "load-tool-schema",
                &payload,
            )
            .await
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_else(|| json!({"type": "object"}));
    }
    json!({"type": "object"})
}

fn tool_json(entry: &CatalogEntry, schema: Value) -> Value {
    json!({"name": entry.name, "description": entry.description, "inputSchema": schema})
}

fn meta_tools() -> Vec<Value> {
    vec![
        json!({"name": "zenpie_find_tools", "description": "Search the progressively-loaded tool catalog (including dynamic MCP servers, web_search, and fetch / web_fetch when set to dynamic). Returns matching tools with their input schemas.",
               "inputSchema": {"type": "object", "properties": {"query": {"type": "string"}}, "required": ["query"]}}),
        json!({"name": "zenpie_call_tool", "description": "Call a tool found via zenpie_find_tools.",
               "inputSchema": {"type": "object", "properties": {"name": {"type": "string"}, "arguments": {"type": "object"}}, "required": ["name"]}}),
    ]
}

fn matches_find_tools_query(query: &str, name: &str, description: &str) -> bool {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return true;
    }
    let haystack = format!("{} {}", name.to_lowercase(), description.to_lowercase());
    if haystack.contains(&q) {
        return true;
    }
    let tokens: Vec<&str> = q
        .split(|c: char| c.is_whitespace() || matches!(c, '_' | '-' | '/' | ':' | '.'))
        .filter(|t| !t.is_empty())
        .collect();
    !tokens.is_empty() && tokens.iter().all(|tok| haystack.contains(tok))
}

fn text_result(v: &Value, is_error: bool) -> Value {
    json!({"content": [{"type": "text", "text": if let Some(s) = v.as_str() { s.to_string() } else { v.to_string() }}], "isError": is_error})
}

async fn call_tool(
    s: &Shared,
    fed: &FederationContext,
    agent: Option<&str>,
    entry: &CatalogEntry,
    args: Value,
) -> Value {
    if let Some((peer_id, remote_name)) = &entry.peer {
        let Ok((rec, secret)) = s.peer_record_and_key(peer_id) else {
            return text_result(
                &json!(format!("[peer_unreachable] 对等节点 {peer_id} 不存在")),
                true,
            );
        };
        if !rec.enabled || s.peers.runtime(peer_id).health == PeerHealth::Unreachable {
            return text_result(
                &json!(format!("[peer_unreachable] 对等节点 {peer_id} 当前不可达")),
                true,
            );
        }
        let client = match build_peer_http(&s.dirs, &s.config().net, &rec) {
            Ok(c) => c,
            Err(e) => return text_result(&json!(format!("[internal] {e}")), true),
        };
        let via_val = if fed.via.is_empty() {
            s.instance_id().to_string()
        } else {
            format!("{},{}", fed.via.join(","), s.instance_id())
        };
        let rpc_body = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {"name": remote_name, "arguments": args},
        });
        let mut req = client
            .post(format!("{}/mcp", rec.inference_url.trim_end_matches('/')))
            .header("authorization", format!("Bearer {secret}"))
            .header("content-type", "application/json")
            .header(federation_headers::VIA, via_val)
            .header(federation_headers::HOPS_REMAINING, "0")
            .header(federation_headers::REQUEST_ID, &fed.request_id)
            .timeout(CONTROL_BUDGET);
        if let Some(ag) = agent {
            req = req.header(federation_headers::AGENT, ag);
        }
        return match req
            .body(serde_json::to_vec(&rpc_body).unwrap_or_default())
            .send()
            .await
        {
            Ok(resp) if resp.status().is_success() => {
                let bytes = resp.bytes().await.unwrap_or_default();
                let v: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
                if let Some(res) = v.get("result") {
                    res.clone()
                } else if let Some(err) = v.get("error") {
                    text_result(
                        &json!(
                            err.get("message")
                                .and_then(Value::as_str)
                                .unwrap_or("对端调用失败")
                        ),
                        true,
                    )
                } else {
                    text_result(&v, false)
                }
            }
            Ok(resp) => text_result(
                &json!(format!(
                    "[peer_error] 对端返回 HTTP {}",
                    resp.status().as_u16()
                )),
                true,
            ),
            Err(e) => {
                s.peers
                    .record_outcome(peer_id, PeerHealth::Unreachable, None, Some(e.to_string()));
                text_result(&json!(format!("[peer_unreachable] {e}")), true)
            }
        };
    }

    if s.bus.active(Slot::Mcp).is_some() {
        let ctx = CallContext::host().with_budget(CONTROL_BUDGET);
        let payload = json!({"ctx": {"agent": agent}, "tool-id": entry.id, "args": args});
        return match s
            .bus
            .invoke(
                &ctx,
                Slot::Mcp,
                "call-tool",
                &serde_json::to_vec(&payload).unwrap_or_default(),
            )
            .await
        {
            Ok(bytes) => {
                let v: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
                // 插件已按 MCP `CallToolResult` 形态回包（`content` 为内容块数组，可带 `isError`）时原样透传；
                // 其余 JSON（如 `fetch` 结果里字符串形态的 `content` 正文）一律包成文本内容块
                if v.get("content").is_some_and(Value::is_array) {
                    v
                } else {
                    text_result(&v, false)
                }
            }
            Err(e) => {
                let e = e.into_plugin_error();
                text_result(&json!(format!("[{}] {}", e.code.as_wit(), e.message)), true)
            }
        };
    }

    text_result(&json!("[capability_denied] MCP 插件未激活"), true)
}

/// 一次 MCP 工具调用的追踪记录（本机 MCP 总控或单跳 Peer）。
#[allow(clippy::too_many_arguments)]
fn mcp_trace(
    s: &Shared,
    caller: &Caller,
    fed: &FederationContext,
    agent: Option<&str>,
    exposed: &str,
    entry: &CatalogEntry,
    result: &Value,
    t0: Instant,
) -> zenpie_api::RequestTrace {
    let is_error = result
        .get("isError")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let outcome = if is_error { "failed" } else { "ok" };
    let detail = is_error
        .then(|| {
            result["content"][0]["text"]
                .as_str()
                .map(|t| t.chars().take(160).collect::<String>())
        })
        .flatten();
    let mut h = match &entry.peer {
        Some((peer_id, tool)) => peer_hop(peer_id, Some(tool), outcome, detail),
        None => TraceHop {
            model: Some(entry.id.clone()),
            detail,
            ..hop("mcp", outcome)
        },
    };
    h.latency_ms = ms_since(t0);
    let mut tb = TraceBuilder::new(s.instance_id(), "mcp");
    tb.trace.request_id = fed.request_id.clone();
    tb.trace.via = fed.via.clone();
    tb.trace.agent = agent.map(str::to_string);
    tb.trace.key_id = Some(caller.key_id.clone());
    tb.trace.model = Some(exposed.to_string());
    tb.hop(h);
    tb.finish(200, None)
}

async fn mcp(State(s): State<Arc<Shared>>, headers: HeaderMap, mut body: Bytes) -> Response {
    let caller = match authenticate(&s, &headers) {
        Ok(c) => c,
        Err(r) => return r,
    };
    let req_t0 = Instant::now();
    let presented_key = presented_api_key(&headers).map(str::to_string);
    let extra_secrets: Vec<&str> = presented_key.iter().map(String::as_str).collect();
    let fed = match check_federation_headers(&s, &headers) {
        Ok(f) => f,
        Err(r) => return r,
    };
    let agent = caller.agent.as_deref().or(fed.agent_hint.as_deref());
    let cfg_zone = s.config().zone;

    s.pipeline.emit_event(
        &s,
        "request.started",
        json!({
            "request_id": fed.request_id,
            "surface": "mcp",
            "agent_id": agent,
            "model": Value::Null,
        }),
        &extra_secrets,
    );

    let mut mw_ctx = MiddlewareContext {
        request_id: fed.request_id.clone(),
        surface: PipelineSurface::Mcp,
        agent_id: agent.map(str::to_string),
        model: None,
        target_zone: Some(cfg_zone.clone()),
        short_circuited_by: None,
        middleware_meta: BTreeMap::new(),
        trace_ids: Vec::new(),
    };
    let mut passed_mws = Vec::new();
    if s.pipeline.has_active_middlewares(&s, PipelineSurface::Mcp) {
        let p_req = PipelineRequest {
            method: "POST".into(),
            url: "/mcp".into(),
            headers,
            body,
        };
        match s.pipeline.run_on_request(&s, p_req, mw_ctx).await {
            OnRequestOutcome::Continue { req, ctx, passed } => {
                body = req.body;
                mw_ctx = ctx;
                passed_mws = passed;
            }
            OnRequestOutcome::ShortCircuit {
                resp,
                ctx,
                passed,
                by,
            } => {
                let final_resp = s.pipeline.run_on_response(resp, &ctx, passed).await;
                let final_resp = attach_pipeline_request_id(final_resp, &fed.request_id);
                let status = final_resp.status.as_u16();
                s.pipeline.emit_event(
                    &s,
                    "request.completed",
                    json!({
                        "request_id": fed.request_id,
                        "surface": "mcp",
                        "agent_id": agent,
                        "target_type": "short_circuit",
                        "target_id": by,
                        "zone": cfg_zone,
                        "status": status,
                        "latency_ms": ms_since(req_t0),
                        "middleware_trace": ctx.trace_ids,
                    }),
                    &extra_secrets,
                );
                return final_resp.into_axum();
            }
            OnRequestOutcome::FailClosed { plugin_id, message } => {
                s.pipeline.emit_event(
                    &s,
                    "request.failed",
                    json!({
                        "request_id": fed.request_id,
                        "surface": "mcp",
                        "agent_id": agent,
                        "error_code": "middleware_failed",
                        "plugin_id": plugin_id,
                        "stage": "middleware.on_request",
                        "latency_ms": ms_since(req_t0),
                    }),
                    &extra_secrets,
                );
                return attach_pipeline_request_id(
                    fail_closed_response(&plugin_id, &message),
                    &fed.request_id,
                )
                .into_axum();
            }
            OnRequestOutcome::ScopeViolation { plugin_id, message } => {
                s.pipeline.emit_event(
                    &s,
                    "request.failed",
                    json!({
                        "request_id": fed.request_id,
                        "surface": "mcp",
                        "agent_id": agent,
                        "error_code": "scope_violation",
                        "plugin_id": plugin_id,
                        "stage": "middleware.on_request",
                        "latency_ms": ms_since(req_t0),
                    }),
                    &extra_secrets,
                );
                return attach_pipeline_request_id(
                    scope_violation_response(&plugin_id, &message),
                    &fed.request_id,
                )
                .into_axum();
            }
        }
    }

    let req: Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(_) => {
            let err_resp = error(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "MCP 请求体必须是合法 JSON",
            );
            s.pipeline.emit_event(
                &s,
                "request.failed",
                json!({
                    "request_id": fed.request_id,
                    "surface": "mcp",
                    "agent_id": agent,
                    "error_code": "invalid_request",
                    "stage": "mcp",
                    "latency_ms": ms_since(req_t0),
                }),
                &extra_secrets,
            );
            return attach_request_id(err_resp, &fed.request_id);
        }
    };

    let id = req.get("id").cloned().unwrap_or(Value::Null);
    let method = req
        .get("method")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let params = req.get("params").cloned().unwrap_or(Value::Null);
    let resp = match method {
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
        "tools/list" => match catalog(&s, &caller, agent, false, !fed.no_peer_forward).await {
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
            match catalog(&s, &caller, agent, true, !fed.no_peer_forward).await {
                Err(e) => rpc_err(&id, -32603, e.to_string()),
                Ok(raw_entries) => {
                    let entries: Vec<CatalogEntry> =
                        raw_entries.into_iter().filter(|e| !e.placeholder).collect();
                    if name == "zenpie_find_tools" {
                        let q = args
                            .get("query")
                            .and_then(Value::as_str)
                            .unwrap_or_default();
                        let mut hits = Vec::new();
                        for e in entries.iter().filter(|e| e.load_mode == LoadMode::Dynamic) {
                            if matches_find_tools_query(q, &e.name, &e.description) {
                                hits.push(tool_json(e, tool_schema(&s, agent, e).await));
                            }
                        }
                        rpc_ok(&id, text_result(&json!({"tools": hits}), false))
                    } else {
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
                            Some(entry) => {
                                let t0 = Instant::now();
                                let result = call_tool(&s, &fed, agent, entry, args).await;
                                let tool_ms = ms_since(t0);
                                let ok = !result
                                    .get("isError")
                                    .and_then(Value::as_bool)
                                    .unwrap_or(false);
                                s.traces.push(mcp_trace(
                                    &s, &caller, &fed, agent, &target, entry, &result, t0,
                                ));
                                s.pipeline.emit_event(
                                    &s,
                                    "mcp.tool_called",
                                    json!({
                                        "request_id": fed.request_id,
                                        "agent_id": agent,
                                        "tool_id": entry.id,
                                        "source": entry.peer.as_ref().map_or("local".to_string(), |(pid, _)| format!("peer:{pid}")),
                                        "load_mode": format!("{:?}", entry.load_mode).to_lowercase(),
                                        "latency_ms": tool_ms,
                                        "ok": ok,
                                    }),
                                    &extra_secrets,
                                );
                                rpc_ok(&id, result)
                            }
                            // 不可见与不存在不区分，避免向未授权 Agent 泄露工具是否存在
                            None => rpc_err(&id, -32602, format!("未知工具 {target}")),
                        }
                    }
                }
            }
        }
        other => rpc_err(&id, -32601, format!("不支持的方法 {other}")),
    };

    let final_resp = if passed_mws.is_empty() {
        attach_request_id(resp, &fed.request_id)
    } else {
        let p_resp = PipelineResponse::from_axum(resp);
        let after = s
            .pipeline
            .run_on_response(p_resp, &mw_ctx, passed_mws)
            .await;
        attach_pipeline_request_id(after, &fed.request_id).into_axum()
    };

    let status = final_resp.status().as_u16();
    let elapsed = ms_since(req_t0);
    if status < 400 {
        s.pipeline.emit_event(
            &s,
            "request.completed",
            json!({
                "request_id": fed.request_id,
                "surface": "mcp",
                "agent_id": agent,
                "target_type": "mcp",
                "target_id": method,
                "zone": cfg_zone,
                "cross_zone_fallback": false,
                "status": status,
                "latency_ms": elapsed,
                "middleware_trace": mw_ctx.trace_ids,
            }),
            &extra_secrets,
        );
    } else {
        s.pipeline.emit_event(
            &s,
            "request.failed",
            json!({
                "request_id": fed.request_id,
                "surface": "mcp",
                "agent_id": agent,
                "error_code": format!("http_{status}"),
                "stage": "mcp",
                "latency_ms": elapsed,
            }),
            &extra_secrets,
        );
    }
    final_resp
}

mod web_search {
    use std::collections::{BTreeMap, BTreeSet};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU64, Ordering};

    use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode};
    use futures_util::future::join_all;
    use serde_json::{Map, Value, json};
    use zenpie_api::ModelWebSearchCapability;
    use zenpie_core::config::WebSearchMode;
    use zenpie_host::Slot;
    use zenpie_host::bus::{CallContext, PluginError};
    use zenpie_host::wasm::{Body, CallOutput, WasmPlugin, unwrap_result};

    use super::{
        CONTROL_BUDGET, DROP_RESPONSE_HEADERS, InferenceProtocol, PipelineResponse, Shared,
        normalize_protocol, same_protocol,
    };

    const MAX_EMULATED_ROUNDS: usize = 6;
    const MAX_HIT_SNIPPET_BYTES: usize = 1500;
    const MAX_CITED_TEXT_CHARS: usize = 150;
    const SYNTHETIC_ID_PREFIX: &str = "srvtoolu_zp_";

    static SYNTH_SEQ: AtomicU64 = AtomicU64::new(1);

    fn contains_subslice(haystack: &[u8], needle: &[u8]) -> bool {
        if needle.is_empty() || haystack.len() < needle.len() {
            return false;
        }
        haystack.windows(needle.len()).any(|w| w == needle)
    }

    /// Zero-allocation fast pre-scan on raw inbound bytes to avoid JSON inspection when absent.
    pub(super) fn body_mentions_web_search(raw: &[u8]) -> bool {
        contains_subslice(raw, b"web_search")
            || contains_subslice(raw, b"googleSearch")
            || contains_subslice(raw, b"google_search")
    }

    /// Zero-allocation fast pre-scan for ZenPie synthetic server-tool IDs in conversation history.
    pub(super) fn body_mentions_synthetic_search(raw: &[u8]) -> bool {
        contains_subslice(raw, b"srvtoolu_zp_") || contains_subslice(raw, b"ws_zp_")
    }

    fn is_synthetic_id(id: &str) -> bool {
        id.starts_with(SYNTHETIC_ID_PREFIX) || id.starts_with("ws_zp_")
    }

    fn mint_synthetic_search_id() -> String {
        let seq = SYNTH_SEQ.fetch_add(1, Ordering::Relaxed);
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0u128, |d| d.as_nanos());
        let hi = (now as u64) ^ seq.wrapping_mul(0x9E37_79B9_7F4A_7C15);
        let lo = ((now >> 64) as u32) ^ (seq as u32);
        format!("{SYNTHETIC_ID_PREFIX}{hi:016x}{lo:08x}")
    }

    fn is_image_generation_model(model_id: &str) -> bool {
        let lower = model_id.trim().to_ascii_lowercase();
        let bare = lower.rsplit_once('/').map_or(lower.as_str(), |(_, b)| b);
        bare.contains("-image")
            || bare.contains("imagen")
            || bare.contains("dall-e")
            || bare.contains("gpt-image")
            || bare.contains("-tts")
    }

    fn is_deepseek_flash_model(model_id: &str) -> bool {
        let lower = model_id.trim().to_ascii_lowercase();
        let bare = lower.rsplit_once('/').map_or(lower.as_str(), |(_, b)| b);
        bare == "deepseek-flash"
            || bare.starts_with("deepseek-flash-")
            || bare.starts_with("deepseek-v4.1-flash")
            || bare.starts_with("deepseek-v4-flash")
    }

    fn parse_str_list(v: Option<&Value>) -> Vec<String> {
        let Some(arr) = v.and_then(Value::as_array) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for item in arr {
            if let Some(s) = item.as_str().map(str::trim).filter(|s| !s.is_empty())
                && !out.iter().any(|existing: &String| existing == s)
            {
                out.push(s.to_string());
            }
        }
        out
    }

    fn is_anthropic_ws_type(ty: &str) -> bool {
        matches!(
            ty,
            "web_search_20250305"
                | "web_search_20260209"
                | "web_search_20260318"
                | "deepseek_web_search"
        ) || ty.starts_with("web_search_")
    }

    fn is_responses_ws_type(ty: &str) -> bool {
        matches!(
            ty,
            "web_search"
                | "web_search_2025_08_26"
                | "web_search_preview"
                | "web_search_preview_2025_03_11"
        ) || ty.starts_with("web_search_")
    }

    /// Strip ZenPie's synthetic `srvtoolu_zp_*` / `ws_zp_*` cards (and client-rewritten `tool_use` /
    /// `tool_result` pairs + empty-`encrypted_index` citations) before forwarding to native upstreams.
    pub(super) fn sanitize_synthetic_search_history(
        protocol: InferenceProtocol,
        req: &mut Value,
    ) -> bool {
        let Some(obj) = req.as_object_mut() else {
            return false;
        };
        let mut changed = false;
        match protocol {
            InferenceProtocol::Anthropic => {
                let Some(messages) = obj.get_mut("messages").and_then(Value::as_array_mut) else {
                    return false;
                };
                let mut ids = BTreeSet::new();
                for msg in messages.iter() {
                    if let Some(blocks) = msg.get("content").and_then(Value::as_array) {
                        for b in blocks {
                            let ty = b.get("type").and_then(Value::as_str).unwrap_or("");
                            if matches!(ty, "server_tool_use" | "tool_use")
                                && let Some(id) = b.get("id").and_then(Value::as_str)
                                && is_synthetic_id(id)
                            {
                                ids.insert(id.to_string());
                            }
                            if matches!(
                                ty,
                                "web_search_tool_result" | "web_fetch_tool_result" | "tool_result"
                            ) && let Some(tid) = b.get("tool_use_id").and_then(Value::as_str)
                                && is_synthetic_id(tid)
                            {
                                ids.insert(tid.to_string());
                            }
                        }
                    }
                }
                messages.retain_mut(|msg| {
                    let Some(blocks) = msg.get_mut("content").and_then(Value::as_array_mut) else {
                        return true;
                    };
                    for b in blocks.iter_mut() {
                        let Some(bobj) = b.as_object_mut() else {
                            continue;
                        };
                        if bobj.get("type").and_then(Value::as_str) == Some("text")
                            && let Some(cits) =
                                bobj.get_mut("citations").and_then(Value::as_array_mut)
                        {
                            let before = cits.len();
                            cits.retain(|c| {
                                !(c.get("type").and_then(Value::as_str)
                                    == Some("web_search_result_location")
                                    && c.get("encrypted_index")
                                        .and_then(Value::as_str)
                                        .is_some_and(str::is_empty))
                            });
                            if cits.len() != before {
                                changed = true;
                            }
                            if cits.is_empty() {
                                bobj.remove("citations");
                            }
                        }
                    }
                    if ids.is_empty() {
                        return true;
                    }
                    let orig = blocks.len();
                    blocks.retain(|b| {
                        let ty = b.get("type").and_then(Value::as_str).unwrap_or("");
                        match ty {
                            "server_tool_use" | "tool_use" => !b
                                .get("id")
                                .and_then(Value::as_str)
                                .is_some_and(|id| ids.contains(id)),
                            "web_search_tool_result" | "web_fetch_tool_result" | "tool_result" => {
                                !b.get("tool_use_id")
                                    .and_then(Value::as_str)
                                    .is_some_and(|id| ids.contains(id))
                            }
                            _ => true,
                        }
                    });
                    if blocks.len() != orig {
                        changed = true;
                    }
                    !(orig > 0 && blocks.is_empty())
                });
            }
            InferenceProtocol::OpenAiResponses => {
                if let Some(items) = obj.get_mut("input").and_then(Value::as_array_mut) {
                    let orig = items.len();
                    items.retain(|item| {
                        let ty = item.get("type").and_then(Value::as_str).unwrap_or("");
                        match ty {
                            "web_search_call" => !item
                                .get("id")
                                .and_then(Value::as_str)
                                .is_some_and(is_synthetic_id),
                            "function_call" | "function_call_output" => !item
                                .get("call_id")
                                .and_then(Value::as_str)
                                .is_some_and(is_synthetic_id),
                            _ => true,
                        }
                    });
                    if items.len() != orig {
                        changed = true;
                    }
                }
            }
            _ => {}
        }
        changed
    }

    #[derive(Debug, Clone, Default, PartialEq, Eq)]
    pub(super) struct InboundWebSearchInfo {
        pub(super) max_uses: Option<u64>,
        pub(super) allowed_domains: Vec<String>,
        pub(super) blocked_domains: Vec<String>,
        pub(super) has_function_tools: bool,
    }

    /// Inspect parsed inbound JSON body for native WebSearch declarations across all 4 protocols.
    pub(super) fn extract_inbound_web_search(
        protocol: InferenceProtocol,
        req: &Value,
    ) -> Option<InboundWebSearchInfo> {
        let obj = req.as_object()?;
        match protocol {
            InferenceProtocol::Anthropic => {
                let tools = obj.get("tools").and_then(Value::as_array)?;
                let mut found: Option<InboundWebSearchInfo> = None;
                let mut has_fn = false;
                for t in tools {
                    let ty = t.get("type").and_then(Value::as_str).unwrap_or("");
                    if is_anthropic_ws_type(ty) {
                        found = Some(InboundWebSearchInfo {
                            max_uses: t.get("max_uses").and_then(Value::as_u64),
                            allowed_domains: parse_str_list(t.get("allowed_domains")),
                            blocked_domains: parse_str_list(t.get("blocked_domains")),
                            has_function_tools: false,
                        });
                    } else if t.get("input_schema").is_some() || ty.is_empty() || ty == "custom" {
                        has_fn = true;
                    }
                }
                let tc_none =
                    req.pointer("/tool_choice/type").and_then(Value::as_str) == Some("none");
                found.map(|mut info| {
                    info.has_function_tools = has_fn && !tc_none;
                    info
                })
            }
            InferenceProtocol::OpenAiResponses => {
                let tools = obj.get("tools").and_then(Value::as_array)?;
                let mut found: Option<InboundWebSearchInfo> = None;
                let mut has_fn = false;
                for t in tools {
                    let ty = t.get("type").and_then(Value::as_str).unwrap_or("function");
                    if is_responses_ws_type(ty) {
                        found = Some(InboundWebSearchInfo {
                            max_uses: None,
                            allowed_domains: parse_str_list(t.pointer("/filters/allowed_domains")),
                            blocked_domains: Vec::new(),
                            has_function_tools: false,
                        });
                    } else if matches!(ty, "function" | "custom" | "namespace") {
                        has_fn = true;
                    }
                }
                let tc_none = obj.get("tool_choice").and_then(Value::as_str) == Some("none");
                found.map(|mut info| {
                    info.has_function_tools = has_fn && !tc_none;
                    info
                })
            }
            InferenceProtocol::OpenAiChat => {
                let mut found = false;
                if obj.get("web_search_options").is_some_and(Value::is_object) {
                    found = true;
                }
                if !found
                    && let Some(plugins) = obj.get("plugins").and_then(Value::as_array)
                    && plugins
                        .iter()
                        .any(|p| p.get("id").and_then(Value::as_str) == Some("web"))
                {
                    found = true;
                }
                let mut has_fn = false;
                if let Some(tools) = obj.get("tools").and_then(Value::as_array) {
                    for t in tools {
                        let ty = t.get("type").and_then(Value::as_str).unwrap_or("function");
                        if (ty == "web_search" || ty.starts_with("web_search_"))
                            && t.get("function").is_none()
                        {
                            found = true;
                        } else {
                            has_fn = true;
                        }
                    }
                }
                if !found {
                    return None;
                }
                let tc_none = obj.get("tool_choice").and_then(Value::as_str) == Some("none");
                Some(InboundWebSearchInfo {
                    max_uses: None,
                    allowed_domains: Vec::new(),
                    blocked_domains: Vec::new(),
                    has_function_tools: has_fn && !tc_none,
                })
            }
            InferenceProtocol::Gemini => {
                let tools = obj.get("tools").and_then(Value::as_array)?;
                let mut found = false;
                let mut has_fn = false;
                for group in tools {
                    if let Some(g) = group.as_object() {
                        if g.contains_key("googleSearch") || g.contains_key("google_search") {
                            found = true;
                        }
                        if g.get("functionDeclarations")
                            .or_else(|| g.get("function_declarations"))
                            .and_then(Value::as_array)
                            .is_some_and(|a| !a.is_empty())
                        {
                            has_fn = true;
                        }
                    }
                }
                if !found {
                    return None;
                }
                let tc_none = req
                    .pointer("/toolConfig/functionCallingConfig/mode")
                    .or_else(|| req.pointer("/tool_config/function_calling_config/mode"))
                    .and_then(Value::as_str)
                    .is_some_and(|m| m.eq_ignore_ascii_case("none"));
                Some(InboundWebSearchInfo {
                    max_uses: None,
                    allowed_domains: Vec::new(),
                    blocked_domains: Vec::new(),
                    has_function_tools: has_fn && !tc_none,
                })
            }
            _ => None,
        }
    }

    #[derive(Debug, Clone, PartialEq, Eq)]
    pub(super) enum ResolvedWebSearchAction {
        Native(Vec<String>),
        Emulate,
        Strip,
    }

    impl ResolvedWebSearchAction {
        pub(super) fn trace_label(&self) -> &'static str {
            match self {
                Self::Native(_) => "native",
                Self::Emulate => "emulated",
                Self::Strip => "stripped",
            }
        }
    }

    /// Resolve whether this candidate should execute WebSearch natively, emulate via `Slot::Mcp`,
    /// or strip the unsupported search tool cleanly.
    pub(super) fn resolve_web_search_action(
        policy: WebSearchMode,
        target_protocol: &str,
        model_id: &str,
        model_ws: Option<&ModelWebSearchCapability>,
        inbound: &InboundWebSearchInfo,
        can_emulate: bool,
    ) -> ResolvedWebSearchAction {
        let target_norm = normalize_protocol(target_protocol);
        let native_supported = model_ws.is_some_and(|cap| {
            let proto_ok = cap.protocols.iter().any(|p| same_protocol(p, &target_norm));
            if !proto_ok {
                return false;
            }
            if target_norm == "gemini"
                && (inbound.has_function_tools || is_image_generation_model(model_id))
            {
                return false;
            }
            if inbound.has_function_tools && !cap.with_function_tools {
                return false;
            }
            true
        });
        let quirks = model_ws.map(|c| c.quirks.clone()).unwrap_or_default();

        match policy {
            WebSearchMode::Off => ResolvedWebSearchAction::Strip,
            WebSearchMode::NativeOnly => {
                if native_supported {
                    ResolvedWebSearchAction::Native(quirks)
                } else {
                    ResolvedWebSearchAction::Strip
                }
            }
            WebSearchMode::Emulate => {
                if can_emulate {
                    ResolvedWebSearchAction::Emulate
                } else if native_supported {
                    ResolvedWebSearchAction::Native(quirks)
                } else {
                    ResolvedWebSearchAction::Strip
                }
            }
            WebSearchMode::Auto => {
                if native_supported {
                    ResolvedWebSearchAction::Native(quirks)
                } else if can_emulate {
                    ResolvedWebSearchAction::Emulate
                } else {
                    ResolvedWebSearchAction::Strip
                }
            }
        }
    }

    /// Apply provider-specific native search quirks on same-protocol requests.
    pub(super) fn apply_same_protocol_native_quirks(
        target_protocol: &str,
        model_id: &str,
        quirks: &[String],
        req: &mut Value,
    ) {
        let Some(obj) = req.as_object_mut() else {
            return;
        };
        let norm = normalize_protocol(target_protocol);
        let has_quirk = |tag: &str| quirks.iter().any(|q| q.eq_ignore_ascii_case(tag));
        match norm.as_str() {
            "openai_responses" => {
                let ark = has_quirk("ark_minimal_tool");
                let omit_sources = ark || has_quirk("omit_include_sources");
                if omit_sources
                    && let Some(inc) = obj.get_mut("include").and_then(Value::as_array_mut)
                {
                    inc.retain(|v| v.as_str() != Some("web_search_call.action.sources"));
                    if inc.is_empty() {
                        obj.remove("include");
                    }
                }
                if ark && let Some(tools) = obj.get_mut("tools").and_then(Value::as_array_mut) {
                    for t in tools.iter_mut() {
                        let Some(tobj) = t.as_object_mut() else {
                            continue;
                        };
                        let ty = tobj.get("type").and_then(Value::as_str).unwrap_or("");
                        if is_responses_ws_type(ty) {
                            tobj.insert("type".into(), json!("web_search"));
                            tobj.remove("filters");
                            tobj.remove("search_context_size");
                            tobj.remove("external_web_access");
                            if let Some(loc) =
                                tobj.get_mut("user_location").and_then(Value::as_object_mut)
                            {
                                loc.remove("timezone");
                            }
                        }
                    }
                }
            }
            "openai_chat" => {
                if has_quirk("openrouter_web_plugin") {
                    obj.remove("web_search_options");
                    let plugins = obj
                        .entry("plugins".to_string())
                        .or_insert_with(|| json!([]));
                    if let Some(arr) = plugins.as_array_mut()
                        && !arr
                            .iter()
                            .any(|p| p.get("id").and_then(Value::as_str) == Some("web"))
                    {
                        arr.push(json!({"id": "web"}));
                    }
                }
            }
            "anthropic"
                if has_quirk("deepseek_native_web_tools") && is_deepseek_flash_model(model_id) =>
            {
                let tc_auto = obj
                    .get("tool_choice")
                    .and_then(|tc| tc.get("type"))
                    .and_then(Value::as_str)
                    .is_none_or(|t| t == "auto");
                let has_domains = obj
                    .get("tools")
                    .and_then(Value::as_array)
                    .is_some_and(|arr| {
                        arr.iter().any(|t| {
                            t.get("type")
                                .and_then(Value::as_str)
                                .is_some_and(is_anthropic_ws_type)
                                && (t
                                    .get("allowed_domains")
                                    .and_then(Value::as_array)
                                    .is_some_and(|a| !a.is_empty())
                                    || t.get("blocked_domains")
                                        .and_then(Value::as_array)
                                        .is_some_and(|a| !a.is_empty()))
                        })
                    });
                if tc_auto
                    && !has_domains
                    && let Some(tools) = obj.get_mut("tools").and_then(Value::as_array_mut)
                {
                    let had_ws = tools.iter().any(|t| {
                        t.get("type")
                            .and_then(Value::as_str)
                            .is_some_and(is_anthropic_ws_type)
                    });
                    if had_ws {
                        tools.retain(|t| {
                            !t.get("type")
                                .and_then(Value::as_str)
                                .is_some_and(is_anthropic_ws_type)
                        });
                        tools.push(json!({"type": "deepseek_web_search", "name": "web_search"}));
                        tools.push(json!({"type": "deepseek_read_url", "name": "read_url"}));
                        if let Some(oc) =
                            obj.get_mut("output_config").and_then(Value::as_object_mut)
                        {
                            oc.remove("effort");
                            if oc.is_empty() {
                                obj.remove("output_config");
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }

    /// Remove native web-search declarations in place when `Strip` is chosen on same-protocol requests.
    pub(super) fn strip_native_web_search_in_place(protocol: InferenceProtocol, req: &mut Value) {
        let Some(obj) = req.as_object_mut() else {
            return;
        };
        match protocol {
            InferenceProtocol::Anthropic => {
                if let Some(tools) = obj.get_mut("tools").and_then(Value::as_array_mut) {
                    tools.retain(|t| {
                        !t.get("type")
                            .and_then(Value::as_str)
                            .is_some_and(is_anthropic_ws_type)
                    });
                    if tools.is_empty() {
                        obj.remove("tools");
                        obj.remove("tool_choice");
                    }
                }
            }
            InferenceProtocol::OpenAiResponses => {
                if let Some(tools) = obj.get_mut("tools").and_then(Value::as_array_mut) {
                    tools.retain(|t| {
                        !t.get("type")
                            .and_then(Value::as_str)
                            .is_some_and(is_responses_ws_type)
                    });
                    if tools.is_empty() {
                        obj.remove("tools");
                    }
                }
                if let Some(inc) = obj.get_mut("include").and_then(Value::as_array_mut) {
                    inc.retain(|v| v.as_str() != Some("web_search_call.action.sources"));
                    if inc.is_empty() {
                        obj.remove("include");
                    }
                }
            }
            InferenceProtocol::OpenAiChat => {
                obj.remove("web_search_options");
                if let Some(plugins) = obj.get_mut("plugins").and_then(Value::as_array_mut) {
                    plugins.retain(|p| p.get("id").and_then(Value::as_str) != Some("web"));
                    if plugins.is_empty() {
                        obj.remove("plugins");
                    }
                }
                if let Some(tools) = obj.get_mut("tools").and_then(Value::as_array_mut) {
                    tools.retain(|t| {
                        let ty = t.get("type").and_then(Value::as_str).unwrap_or("function");
                        !((ty == "web_search" || ty.starts_with("web_search_"))
                            && t.get("function").is_none())
                    });
                    if tools.is_empty() {
                        obj.remove("tools");
                    }
                }
            }
            InferenceProtocol::Gemini => {
                if let Some(tools) = obj.get_mut("tools").and_then(Value::as_array_mut) {
                    for g in tools.iter_mut() {
                        if let Some(gobj) = g.as_object_mut() {
                            gobj.remove("googleSearch");
                            gobj.remove("google_search");
                        }
                    }
                    tools.retain(|g| g.as_object().is_some_and(|m| !m.is_empty()));
                    if tools.is_empty() {
                        obj.remove("tools");
                    }
                }
            }
            _ => {}
        }
    }

    fn standin_schema_and_desc(inb: &InboundWebSearchInfo) -> (String, Value) {
        let mut desc = String::from(
            "Search the web. Returns what the pages found say, with their URLs. Cite the URLs you use.",
        );
        if !inb.allowed_domains.is_empty() {
            desc.push_str(" Allowed domains: ");
            desc.push_str(&inb.allowed_domains.join(", "));
            desc.push('.');
        } else if !inb.blocked_domains.is_empty() {
            desc.push_str(" Excluded domains: ");
            desc.push_str(&inb.blocked_domains.join(", "));
            desc.push('.');
        }
        let schema = json!({
            "type": "object",
            "properties": {
                "query": {"type": "string", "description": "Search query to look up on the web."},
                "count": {"type": "integer", "description": "Number of search results to return (1-20)."},
                "allowed_domains": {"type": "array", "items": {"type": "string"}},
                "blocked_domains": {"type": "array", "items": {"type": "string"}}
            },
            "required": ["query"]
        });
        (desc, schema)
    }

    fn pick_standin_name(existing: &BTreeSet<String>) -> String {
        if !existing.contains("web_search") {
            return "web_search".into();
        }
        if !existing.contains("zenpie_web_search") {
            return "zenpie_web_search".into();
        }
        for n in 2..=64 {
            let cand = format!("zenpie_web_search_{n}");
            if !existing.contains(&cand) {
                return cand;
            }
        }
        "zenpie_web_search".into()
    }

    /// Strip native web-search tools and inject a collision-safe stand-in function tool in `target_protocol`.
    pub(super) fn inject_target_standin_tool(
        target_protocol: &str,
        req: &mut Value,
        inb: &InboundWebSearchInfo,
    ) -> String {
        let norm = normalize_protocol(target_protocol);
        match norm.as_str() {
            "anthropic" => strip_native_web_search_in_place(InferenceProtocol::Anthropic, req),
            "openai_responses" => {
                strip_native_web_search_in_place(InferenceProtocol::OpenAiResponses, req)
            }
            "openai_chat" => strip_native_web_search_in_place(InferenceProtocol::OpenAiChat, req),
            "gemini" => strip_native_web_search_in_place(InferenceProtocol::Gemini, req),
            _ => {}
        }
        let Some(obj) = req.as_object_mut() else {
            return "web_search".into();
        };
        let mut existing = BTreeSet::new();
        if let Some(tools) = obj.get("tools").and_then(Value::as_array) {
            for t in tools {
                if let Some(n) = t
                    .get("name")
                    .or_else(|| t.pointer("/function/name"))
                    .and_then(Value::as_str)
                {
                    existing.insert(n.to_string());
                }
                if let Some(decls) = t
                    .get("functionDeclarations")
                    .or_else(|| t.get("function_declarations"))
                    .and_then(Value::as_array)
                {
                    for d in decls {
                        if let Some(n) = d.get("name").and_then(Value::as_str) {
                            existing.insert(n.to_string());
                        }
                    }
                }
            }
        }
        let standin = pick_standin_name(&existing);
        let (desc, schema) = standin_schema_and_desc(inb);
        match norm.as_str() {
            "anthropic" => {
                let tools = obj.entry("tools".to_string()).or_insert_with(|| json!([]));
                if let Some(arr) = tools.as_array_mut() {
                    arr.push(json!({
                        "name": standin,
                        "description": desc,
                        "input_schema": schema,
                    }));
                }
            }
            "openai_responses" => {
                let tools = obj.entry("tools".to_string()).or_insert_with(|| json!([]));
                if let Some(arr) = tools.as_array_mut() {
                    arr.push(json!({
                        "type": "function",
                        "name": standin,
                        "description": desc,
                        "parameters": schema,
                        "strict": false,
                    }));
                }
            }
            "openai_chat" => {
                let tools = obj.entry("tools".to_string()).or_insert_with(|| json!([]));
                if let Some(arr) = tools.as_array_mut() {
                    arr.push(json!({
                        "type": "function",
                        "function": {
                            "name": standin,
                            "description": desc,
                            "parameters": schema,
                        }
                    }));
                }
            }
            "gemini" => {
                let decl = json!({
                    "name": standin,
                    "description": desc,
                    "parameters": schema,
                });
                let tools = obj.entry("tools".to_string()).or_insert_with(|| json!([]));
                if let Some(arr) = tools.as_array_mut() {
                    if let Some(first_decls) = arr.iter_mut().find_map(|g| {
                        g.get_mut("functionDeclarations")
                            .and_then(Value::as_array_mut)
                    }) {
                        first_decls.push(decl);
                    } else {
                        arr.push(json!({"functionDeclarations": [decl]}));
                    }
                }
            }
            _ => {}
        }
        standin
    }

    fn remove_standin_tool_from_target(target_protocol: &str, req: &mut Value, standin: &str) {
        let Some(obj) = req.as_object_mut() else {
            return;
        };
        let norm = normalize_protocol(target_protocol);
        match norm.as_str() {
            "anthropic" | "openai_responses" => {
                if let Some(arr) = obj.get_mut("tools").and_then(Value::as_array_mut) {
                    arr.retain(|t| t.get("name").and_then(Value::as_str) != Some(standin));
                    if arr.is_empty() {
                        obj.remove("tools");
                        obj.remove("tool_choice");
                    }
                }
            }
            "openai_chat" => {
                if let Some(arr) = obj.get_mut("tools").and_then(Value::as_array_mut) {
                    arr.retain(|t| {
                        t.pointer("/function/name").and_then(Value::as_str) != Some(standin)
                    });
                    if arr.is_empty() {
                        obj.remove("tools");
                        obj.remove("tool_choice");
                    }
                }
            }
            "gemini" => {
                if let Some(arr) = obj.get_mut("tools").and_then(Value::as_array_mut) {
                    for g in arr.iter_mut() {
                        if let Some(decls) = g
                            .get_mut("functionDeclarations")
                            .and_then(Value::as_array_mut)
                        {
                            decls
                                .retain(|d| d.get("name").and_then(Value::as_str) != Some(standin));
                        }
                    }
                    arr.retain(|g| {
                        g.get("functionDeclarations")
                            .and_then(Value::as_array)
                            .is_none_or(|d| !d.is_empty())
                    });
                    if arr.is_empty() {
                        obj.remove("tools");
                        obj.remove("toolConfig");
                    }
                }
            }
            _ => {}
        }
    }

    #[derive(Debug, Clone)]
    pub(super) struct EmulateParams {
        pub(super) shared: Arc<Shared>,
        pub(super) plugin: Arc<WasmPlugin>,
        pub(super) ctx: CallContext,
        pub(super) provider: String,
        pub(super) pool: String,
        pub(super) upstream_path: String,
        pub(super) headers_json: Vec<Value>,
        pub(super) inbound_protocol: InferenceProtocol,
        pub(super) target_protocol: String,
        pub(super) inbound_model: String,
        pub(super) request_id: String,
        pub(super) effective_agent: Option<String>,
        pub(super) stream: bool,
        pub(super) has_next: bool,
        pub(super) standin_tool_name: String,
        pub(super) inbound_ws: InboundWebSearchInfo,
        pub(super) round0_req_json: Value,
    }

    #[derive(Debug)]
    pub(super) enum EmulateDispatchError {
        RetryStatus(u16),
        Plugin(PluginError, String),
    }

    #[derive(Debug, Clone, Default)]
    pub(super) struct SearchHit {
        pub(super) title: String,
        pub(super) url: String,
        pub(super) snippet: String,
        pub(super) page_age: Option<String>,
    }

    #[derive(Debug, Clone, Default)]
    struct RoundToolCall {
        id: String,
        name: String,
        args_raw: String,
        thought_signature: Option<String>,
    }

    #[derive(Debug, Clone, Default)]
    pub(super) struct RoundUsage {
        input_tokens: u64,
        output_tokens: u64,
        cache_read_tokens: u64,
        cache_write_tokens: u64,
        reasoning_tokens: u64,
        web_search_requests: u32,
    }

    impl RoundUsage {
        fn accumulate(&mut self, other: &Self) {
            self.input_tokens = self.input_tokens.saturating_add(other.input_tokens);
            self.output_tokens = self.output_tokens.saturating_add(other.output_tokens);
            self.cache_read_tokens = self
                .cache_read_tokens
                .saturating_add(other.cache_read_tokens);
            self.cache_write_tokens = self
                .cache_write_tokens
                .saturating_add(other.cache_write_tokens);
            self.reasoning_tokens = self.reasoning_tokens.saturating_add(other.reasoning_tokens);
            self.web_search_requests = self
                .web_search_requests
                .saturating_add(other.web_search_requests);
        }
    }

    #[derive(Debug, Clone, Default)]
    struct RoundParsed {
        thinking: String,
        thinking_signature: Option<String>,
        text: String,
        standin_calls: Vec<RoundToolCall>,
        client_calls: Vec<RoundToolCall>,
        finish_reason: String,
        usage: RoundUsage,
    }

    #[derive(Debug, Clone)]
    pub(super) struct MatchedCitation {
        url: String,
        title: Option<String>,
        cited_text: String,
        start_index: usize,
        end_index: usize,
    }

    fn clip_chars(s: &str, max_chars: usize) -> String {
        if s.chars().count() <= max_chars {
            return s.to_string();
        }
        s.chars().take(max_chars).collect()
    }

    fn clip_bytes(s: &str, max_bytes: usize) -> String {
        if s.len() <= max_bytes {
            return s.to_string();
        }
        let mut end = max_bytes;
        while end > 0 && !s.is_char_boundary(end) {
            end -= 1;
        }
        s[..end].to_string()
    }

    fn canonical_url_key(url: &str) -> String {
        let trimmed = url.trim();
        let no_scheme = trimmed
            .strip_prefix("https://")
            .or_else(|| trimmed.strip_prefix("http://"))
            .unwrap_or(trimmed);
        let no_frag = no_scheme.split_once('#').map_or(no_scheme, |(h, _)| h);
        let no_slash = no_frag.trim_end_matches('/');
        if let Some((host, rest)) = no_slash.split_once('/') {
            format!("{}/{}", host.to_ascii_lowercase(), rest)
        } else {
            no_slash.to_ascii_lowercase()
        }
    }

    /// Line-buffered URL citation matcher for emulated WebSearch output.
    #[derive(Debug, Default)]
    pub(super) struct EmulatedLineCiter {
        hits: Vec<SearchHit>,
        pending: String,
        offset: usize,
    }

    impl EmulatedLineCiter {
        pub(super) fn arm(&mut self, hits: &[SearchHit]) {
            for h in hits {
                if h.url.trim().is_empty() {
                    continue;
                }
                let key = canonical_url_key(&h.url);
                if !self.hits.iter().any(|e| canonical_url_key(&e.url) == key) {
                    self.hits.push(h.clone());
                }
            }
        }

        pub(super) fn feed(&mut self, delta: &str) -> Vec<(String, Vec<MatchedCitation>)> {
            if delta.is_empty() {
                return Vec::new();
            }
            if self.hits.is_empty() {
                self.offset += delta.len();
                return vec![(delta.to_string(), Vec::new())];
            }
            self.pending.push_str(delta);
            let mut out = Vec::new();
            while let Some(nl) = self.pending.find('\n') {
                let line: String = self.pending.drain(..=nl).collect();
                let cits = self.match_line(&line, self.offset);
                self.offset += line.len();
                out.push((line, cits));
            }
            out
        }

        pub(super) fn flush(&mut self) -> Option<(String, Vec<MatchedCitation>)> {
            if self.pending.is_empty() {
                return None;
            }
            let line = std::mem::take(&mut self.pending);
            let cits = self.match_line(&line, self.offset);
            self.offset += line.len();
            Some((line, cits))
        }

        fn match_line(&self, line: &str, base_offset: usize) -> Vec<MatchedCitation> {
            if line.trim().is_empty() || self.hits.is_empty() {
                return Vec::new();
            }
            let lower = line.to_ascii_lowercase();
            let mut out = Vec::new();
            let mut seen = BTreeSet::new();
            for h in &self.hits {
                let url = h.url.trim();
                if url.is_empty() {
                    continue;
                }
                let key = canonical_url_key(url);
                let exact = url.trim_end_matches('/').to_ascii_lowercase();
                if let Some(pos) = lower.find(&exact).or_else(|| lower.find(&key))
                    && seen.insert(key)
                {
                    let len = if lower[pos..].starts_with(&exact) {
                        exact.len()
                    } else {
                        url.len().min(line.len().saturating_sub(pos))
                    };
                    out.push(MatchedCitation {
                        url: url.to_string(),
                        title: (!h.title.trim().is_empty()).then(|| h.title.trim().to_string()),
                        cited_text: clip_chars(line.trim(), MAX_CITED_TEXT_CHARS),
                        start_index: base_offset + pos,
                        end_index: base_offset + pos + len,
                    });
                }
            }
            out
        }
    }

    fn format_sse(event: Option<&str>, data: &str) -> Vec<u8> {
        let mut s = String::with_capacity(data.len() + 32);
        if let Some(ev) = event {
            s.push_str("event: ");
            s.push_str(ev);
            s.push('\n');
        }
        for line in data.split('\n') {
            s.push_str("data: ");
            s.push_str(line);
            s.push('\n');
        }
        s.push('\n');
        s.into_bytes()
    }

    /// Unified single-envelope SSE & JSON emitter for the client's inbound protocol across rounds.
    pub(super) struct EmulatedClientEmitter {
        protocol: InferenceProtocol,
        model: String,
        response_id: String,
        started: bool,
        seq: u64,
        next_block_idx: usize,
        active_anth_kind: Option<(&'static str, usize)>,
        responses_msg_open: Option<(usize, String, String, Vec<Value>)>,
        responses_completed_output: Vec<Value>,
        all_text: String,
        all_thinking: String,
        chat_annotations: Vec<Value>,
        gemini_queries: Vec<String>,
        gemini_hits: Vec<SearchHit>,
        emitted_searches: Vec<(String, String, Vec<SearchHit>, Option<String>)>,
        emitted_client_calls: Vec<RoundToolCall>,
        citer: EmulatedLineCiter,
        need_paragraph_sep: bool,
        has_emitted_text: bool,
    }

    impl EmulatedClientEmitter {
        pub(super) fn new(protocol: InferenceProtocol, model: String, request_id: &str) -> Self {
            let prefix = match protocol {
                InferenceProtocol::Anthropic => "msg_",
                InferenceProtocol::OpenAiResponses => "resp_",
                InferenceProtocol::OpenAiChat => "chatcmpl-",
                _ => "resp_",
            };
            let clean_id: String = request_id
                .chars()
                .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
                .take(32)
                .collect();
            let response_id = if clean_id.is_empty() {
                format!("{prefix}zenpie")
            } else {
                format!("{prefix}{clean_id}")
            };
            Self {
                protocol,
                model,
                response_id,
                started: false,
                seq: 0,
                next_block_idx: 0,
                active_anth_kind: None,
                responses_msg_open: None,
                responses_completed_output: Vec::new(),
                all_text: String::new(),
                all_thinking: String::new(),
                chat_annotations: Vec::new(),
                gemini_queries: Vec::new(),
                gemini_hits: Vec::new(),
                emitted_searches: Vec::new(),
                emitted_client_calls: Vec::new(),
                citer: EmulatedLineCiter::default(),
                need_paragraph_sep: false,
                has_emitted_text: false,
            }
        }

        fn emit_responses_ev(&mut self, out: &mut Vec<Vec<u8>>, name: &str, mut payload: Value) {
            if let Some(obj) = payload.as_object_mut() {
                obj.insert("type".into(), json!(name));
                obj.insert("sequence_number".into(), json!(self.seq));
            }
            self.seq += 1;
            out.push(format_sse(Some(name), &payload.to_string()));
        }

        fn ensure_started(&mut self, out: &mut Vec<Vec<u8>>) {
            if self.started {
                return;
            }
            self.started = true;
            match self.protocol {
                InferenceProtocol::Anthropic => {
                    let payload = json!({
                        "type": "message_start",
                        "message": {
                            "id": self.response_id,
                            "type": "message",
                            "role": "assistant",
                            "model": self.model,
                            "content": [],
                            "stop_reason": Value::Null,
                            "stop_sequence": Value::Null,
                            "usage": {"input_tokens": 0, "output_tokens": 0}
                        }
                    });
                    out.push(format_sse(Some("message_start"), &payload.to_string()));
                }
                InferenceProtocol::OpenAiResponses => {
                    let env = json!({
                        "id": self.response_id,
                        "object": "response",
                        "created_at": 0,
                        "status": "in_progress",
                        "model": self.model,
                        "output": [],
                        "output_text": "",
                        "incomplete_details": Value::Null,
                        "parallel_tool_calls": true,
                        "tool_choice": "auto",
                        "tools": [],
                        "error": Value::Null,
                    });
                    self.emit_responses_ev(out, "response.created", json!({"response": env}));
                    self.emit_responses_ev(out, "response.in_progress", json!({"response": env}));
                }
                InferenceProtocol::OpenAiChat => {
                    let chunk = json!({
                        "id": self.response_id,
                        "object": "chat.completion.chunk",
                        "created": 0,
                        "model": self.model,
                        "choices": [{"index": 0, "delta": {"role": "assistant", "content": ""}, "finish_reason": Value::Null}]
                    });
                    out.push(format_sse(None, &chunk.to_string()));
                }
                _ => {}
            }
        }

        fn close_anth_block(&mut self, out: &mut Vec<Vec<u8>>) {
            if let Some((_, idx)) = self.active_anth_kind.take() {
                let stop = json!({"type": "content_block_stop", "index": idx});
                out.push(format_sse(Some("content_block_stop"), &stop.to_string()));
            }
        }

        fn close_responses_msg(&mut self, out: &mut Vec<Vec<u8>>) {
            let Some((oi, item_id, text, anns)) = self.responses_msg_open.take() else {
                return;
            };
            self.emit_responses_ev(
                out,
                "response.output_text.done",
                json!({
                    "item_id": item_id,
                    "output_index": oi,
                    "content_index": 0,
                    "text": text,
                    "logprobs": []
                }),
            );
            let part = json!({
                "type": "output_text",
                "text": text,
                "annotations": anns,
                "logprobs": []
            });
            self.emit_responses_ev(
                out,
                "response.content_part.done",
                json!({
                    "item_id": item_id,
                    "output_index": oi,
                    "content_index": 0,
                    "part": part
                }),
            );
            let item = json!({
                "id": item_id,
                "type": "message",
                "status": "completed",
                "role": "assistant",
                "content": [part]
            });
            self.emit_responses_ev(
                out,
                "response.output_item.done",
                json!({"output_index": oi, "item": item}),
            );
            self.responses_completed_output.push(item);
        }

        pub(super) fn push_thinking(&mut self, delta: &str, out: &mut Vec<Vec<u8>>) {
            if delta.is_empty() {
                return;
            }
            self.all_thinking.push_str(delta);
            self.ensure_started(out);
            match self.protocol {
                InferenceProtocol::Anthropic => {
                    let idx = match self.active_anth_kind {
                        Some(("thinking", i)) => i,
                        _ => {
                            self.close_anth_block(out);
                            let i = self.next_block_idx;
                            self.next_block_idx += 1;
                            self.active_anth_kind = Some(("thinking", i));
                            let start = json!({
                                "type": "content_block_start",
                                "index": i,
                                "content_block": {"type": "thinking", "thinking": "", "signature": ""}
                            });
                            out.push(format_sse(Some("content_block_start"), &start.to_string()));
                            i
                        }
                    };
                    let d = json!({
                        "type": "content_block_delta",
                        "index": idx,
                        "delta": {"type": "thinking_delta", "thinking": delta}
                    });
                    out.push(format_sse(Some("content_block_delta"), &d.to_string()));
                }
                InferenceProtocol::OpenAiChat => {
                    let chunk = json!({
                        "id": self.response_id,
                        "object": "chat.completion.chunk",
                        "created": 0,
                        "model": self.model,
                        "choices": [{"index": 0, "delta": {"reasoning_content": delta}, "finish_reason": Value::Null}]
                    });
                    out.push(format_sse(None, &chunk.to_string()));
                }
                InferenceProtocol::Gemini => {
                    let chunk = json!({
                        "candidates": [{"index": 0, "content": {"role": "model", "parts": [{"text": delta, "thought": true}]}}],
                        "modelVersion": self.model,
                        "responseId": self.response_id
                    });
                    out.push(format_sse(None, &chunk.to_string()));
                }
                _ => {}
            }
        }

        pub(super) fn push_text(&mut self, delta: &str, out: &mut Vec<Vec<u8>>) {
            if delta.is_empty() {
                return;
            }
            if self.need_paragraph_sep {
                self.need_paragraph_sep = false;
                if self.has_emitted_text && !delta.starts_with("\n\n") {
                    self.emit_text_chunk("\n\n", &[], out);
                }
            }
            self.has_emitted_text = true;
            for (chunk, cits) in self.citer.feed(delta) {
                self.emit_text_chunk(&chunk, &cits, out);
            }
        }

        fn flush_citer(&mut self, out: &mut Vec<Vec<u8>>) {
            if let Some((chunk, cits)) = self.citer.flush() {
                self.emit_text_chunk(&chunk, &cits, out);
            }
        }

        fn emit_text_chunk(
            &mut self,
            chunk: &str,
            cits: &[MatchedCitation],
            out: &mut Vec<Vec<u8>>,
        ) {
            if chunk.is_empty() {
                return;
            }
            self.all_text.push_str(chunk);
            self.ensure_started(out);
            match self.protocol {
                InferenceProtocol::Anthropic => {
                    if !cits.is_empty() && !chunk.trim().is_empty() {
                        self.close_anth_block(out);
                        let i = self.next_block_idx;
                        self.next_block_idx += 1;
                        let start = json!({
                            "type": "content_block_start",
                            "index": i,
                            "content_block": {"type": "text", "text": ""}
                        });
                        out.push(format_sse(Some("content_block_start"), &start.to_string()));
                        for c in cits {
                            let cd = json!({
                                "type": "content_block_delta",
                                "index": i,
                                "delta": {
                                    "type": "citations_delta",
                                    "citation": {
                                        "type": "web_search_result_location",
                                        "url": c.url,
                                        "title": c.title.as_deref(),
                                        "encrypted_index": "",
                                        "cited_text": c.cited_text,
                                    }
                                }
                            });
                            out.push(format_sse(Some("content_block_delta"), &cd.to_string()));
                        }
                        let td = json!({
                            "type": "content_block_delta",
                            "index": i,
                            "delta": {"type": "text_delta", "text": chunk}
                        });
                        out.push(format_sse(Some("content_block_delta"), &td.to_string()));
                        let stop = json!({"type": "content_block_stop", "index": i});
                        out.push(format_sse(Some("content_block_stop"), &stop.to_string()));
                        return;
                    }
                    let idx = match self.active_anth_kind {
                        Some(("text", i)) => i,
                        _ => {
                            self.close_anth_block(out);
                            let i = self.next_block_idx;
                            self.next_block_idx += 1;
                            self.active_anth_kind = Some(("text", i));
                            let start = json!({
                                "type": "content_block_start",
                                "index": i,
                                "content_block": {"type": "text", "text": ""}
                            });
                            out.push(format_sse(Some("content_block_start"), &start.to_string()));
                            i
                        }
                    };
                    let td = json!({
                        "type": "content_block_delta",
                        "index": idx,
                        "delta": {"type": "text_delta", "text": chunk}
                    });
                    out.push(format_sse(Some("content_block_delta"), &td.to_string()));
                }
                InferenceProtocol::OpenAiResponses => {
                    if self.responses_msg_open.is_none() {
                        let oi = self.next_block_idx;
                        self.next_block_idx += 1;
                        let item_id = format!("msg_{oi}");
                        self.emit_responses_ev(
                            out,
                            "response.output_item.added",
                            json!({
                                "output_index": oi,
                                "item": {"id": item_id, "type": "message", "status": "in_progress", "role": "assistant", "content": []}
                            }),
                        );
                        self.emit_responses_ev(
                            out,
                            "response.content_part.added",
                            json!({
                                "item_id": item_id,
                                "output_index": oi,
                                "content_index": 0,
                                "part": {"type": "output_text", "text": "", "annotations": [], "logprobs": []}
                            }),
                        );
                        self.responses_msg_open = Some((oi, item_id, String::new(), Vec::new()));
                    }
                    let (oi, iid, added) =
                        if let Some((oi, iid, text, anns)) = self.responses_msg_open.as_mut() {
                            text.push_str(chunk);
                            let mut added = Vec::new();
                            for c in cits {
                                let idx = anns.len();
                                let ann = json!({
                                    "type": "url_citation",
                                    "url": c.url,
                                    "title": c.title.as_deref().unwrap_or(""),
                                    "start_index": c.start_index,
                                    "end_index": c.end_index,
                                });
                                anns.push(ann.clone());
                                added.push((idx, ann));
                            }
                            (*oi, iid.clone(), added)
                        } else {
                            return;
                        };
                    self.emit_responses_ev(
                        out,
                        "response.output_text.delta",
                        json!({
                            "item_id": iid,
                            "output_index": oi,
                            "content_index": 0,
                            "delta": chunk,
                            "logprobs": []
                        }),
                    );
                    for (idx, ann) in added {
                        self.emit_responses_ev(
                            out,
                            "response.output_text.annotation.added",
                            json!({
                                "item_id": iid,
                                "output_index": oi,
                                "content_index": 0,
                                "annotation_index": idx,
                                "annotation": ann,
                            }),
                        );
                    }
                }
                InferenceProtocol::OpenAiChat => {
                    let chunk_ev = json!({
                        "id": self.response_id,
                        "object": "chat.completion.chunk",
                        "created": 0,
                        "model": self.model,
                        "choices": [{"index": 0, "delta": {"content": chunk}, "finish_reason": Value::Null}]
                    });
                    out.push(format_sse(None, &chunk_ev.to_string()));
                    for c in cits {
                        self.chat_annotations.push(json!({
                            "type": "url_citation",
                            "url_citation": {
                                "url": c.url,
                                "title": c.title.as_deref().unwrap_or(""),
                                "start_index": c.start_index,
                                "end_index": c.end_index,
                            }
                        }));
                    }
                }
                InferenceProtocol::Gemini => {
                    let chunk_ev = json!({
                        "candidates": [{"index": 0, "content": {"role": "model", "parts": [{"text": chunk}]}}],
                        "modelVersion": self.model,
                        "responseId": self.response_id
                    });
                    out.push(format_sse(None, &chunk_ev.to_string()));
                }
                _ => {}
            }
        }

        pub(super) fn push_web_search(
            &mut self,
            id: String,
            query: String,
            hits: Vec<SearchHit>,
            error_code: Option<String>,
            out: &mut Vec<Vec<u8>>,
        ) {
            self.flush_citer(out);
            self.ensure_started(out);
            self.citer.arm(&hits);
            self.need_paragraph_sep = true;
            if !query.is_empty() && !self.gemini_queries.contains(&query) {
                self.gemini_queries.push(query.clone());
            }
            for h in &hits {
                if !h.url.is_empty() && !self.gemini_hits.iter().any(|e| e.url == h.url) {
                    self.gemini_hits.push(h.clone());
                }
            }
            self.emitted_searches.push((
                id.clone(),
                query.clone(),
                hits.clone(),
                error_code.clone(),
            ));

            match self.protocol {
                InferenceProtocol::Anthropic => {
                    self.close_anth_block(out);
                    let use_idx = self.next_block_idx;
                    self.next_block_idx += 1;
                    out.push(format_sse(
                        Some("content_block_start"),
                        &json!({
                            "type": "content_block_start",
                            "index": use_idx,
                            "content_block": {"type": "server_tool_use", "id": id, "name": "web_search", "input": {}}
                        })
                        .to_string(),
                    ));
                    out.push(format_sse(
                        Some("content_block_delta"),
                        &json!({
                            "type": "content_block_delta",
                            "index": use_idx,
                            "delta": {"type": "input_json_delta", "partial_json": json!({"query": query}).to_string()}
                        })
                        .to_string(),
                    ));
                    out.push(format_sse(
                        Some("content_block_stop"),
                        &json!({"type": "content_block_stop", "index": use_idx}).to_string(),
                    ));
                    let res_idx = self.next_block_idx;
                    self.next_block_idx += 1;
                    let content = encode_anth_ws_content(&hits, error_code.as_deref());
                    out.push(format_sse(
                        Some("content_block_start"),
                        &json!({
                            "type": "content_block_start",
                            "index": res_idx,
                            "content_block": {"type": "web_search_tool_result", "tool_use_id": id, "content": content}
                        })
                        .to_string(),
                    ));
                    out.push(format_sse(
                        Some("content_block_stop"),
                        &json!({"type": "content_block_stop", "index": res_idx}).to_string(),
                    ));
                }
                InferenceProtocol::OpenAiResponses => {
                    self.close_responses_msg(out);
                    let oi = self.next_block_idx;
                    self.next_block_idx += 1;
                    let ws_id = format!("ws_zp_{oi}");
                    self.emit_responses_ev(
                        out,
                        "response.output_item.added",
                        json!({"output_index": oi, "item": {"id": ws_id, "type": "web_search_call", "status": "in_progress"}}),
                    );
                    self.emit_responses_ev(
                        out,
                        "response.web_search_call.in_progress",
                        json!({"output_index": oi, "item_id": ws_id}),
                    );
                    self.emit_responses_ev(
                        out,
                        "response.web_search_call.searching",
                        json!({"output_index": oi, "item_id": ws_id}),
                    );
                    self.emit_responses_ev(
                        out,
                        "response.web_search_call.completed",
                        json!({"output_index": oi, "item_id": ws_id}),
                    );
                    let sources: Vec<Value> = hits
                        .iter()
                        .filter(|h| !h.url.is_empty())
                        .map(|h| json!({"type": "url", "url": h.url}))
                        .collect();
                    let mut action = json!({
                        "type": "search",
                        "query": query,
                        "queries": if query.is_empty() { json!([]) } else { json!([query]) }
                    });
                    if !sources.is_empty() {
                        action["sources"] = Value::Array(sources);
                    }
                    let done_item = json!({
                        "id": ws_id,
                        "type": "web_search_call",
                        "status": if error_code.is_some() { "failed" } else { "completed" },
                        "action": action
                    });
                    self.emit_responses_ev(
                        out,
                        "response.output_item.done",
                        json!({"output_index": oi, "item": done_item}),
                    );
                    self.responses_completed_output.push(done_item);
                }
                _ => {}
            }
        }

        fn push_client_tool_calls(&mut self, calls: &[RoundToolCall], out: &mut Vec<Vec<u8>>) {
            if calls.is_empty() {
                return;
            }
            self.flush_citer(out);
            self.ensure_started(out);
            self.emitted_client_calls.extend(calls.iter().cloned());
            match self.protocol {
                InferenceProtocol::Anthropic => {
                    self.close_anth_block(out);
                    for tc in calls {
                        let idx = self.next_block_idx;
                        self.next_block_idx += 1;
                        out.push(format_sse(
                            Some("content_block_start"),
                            &json!({
                                "type": "content_block_start",
                                "index": idx,
                                "content_block": {"type": "tool_use", "id": tc.id, "name": tc.name, "input": {}}
                            })
                            .to_string(),
                        ));
                        let args = if tc.args_raw.trim().is_empty() {
                            "{}"
                        } else {
                            tc.args_raw.as_str()
                        };
                        out.push(format_sse(
                            Some("content_block_delta"),
                            &json!({
                                "type": "content_block_delta",
                                "index": idx,
                                "delta": {"type": "input_json_delta", "partial_json": args}
                            })
                            .to_string(),
                        ));
                        out.push(format_sse(
                            Some("content_block_stop"),
                            &json!({"type": "content_block_stop", "index": idx}).to_string(),
                        ));
                    }
                }
                InferenceProtocol::OpenAiResponses => {
                    self.close_responses_msg(out);
                    for tc in calls {
                        let oi = self.next_block_idx;
                        self.next_block_idx += 1;
                        let item_id = format!("fc_{oi}");
                        let args = if tc.args_raw.trim().is_empty() {
                            "{}"
                        } else {
                            tc.args_raw.as_str()
                        };
                        let item = json!({
                            "id": item_id,
                            "type": "function_call",
                            "status": "completed",
                            "call_id": tc.id,
                            "name": tc.name,
                            "arguments": args
                        });
                        self.emit_responses_ev(
                            out,
                            "response.output_item.added",
                            json!({"output_index": oi, "item": {"id": item_id, "type": "function_call", "status": "in_progress", "call_id": tc.id, "name": tc.name, "arguments": ""}}),
                        );
                        self.emit_responses_ev(
                            out,
                            "response.function_call_arguments.delta",
                            json!({"item_id": item_id, "output_index": oi, "delta": args}),
                        );
                        self.emit_responses_ev(
                            out,
                            "response.function_call_arguments.done",
                            json!({"item_id": item_id, "output_index": oi, "arguments": args}),
                        );
                        self.emit_responses_ev(
                            out,
                            "response.output_item.done",
                            json!({"output_index": oi, "item": item}),
                        );
                        self.responses_completed_output.push(item);
                    }
                }
                InferenceProtocol::OpenAiChat => {
                    for (idx, tc) in calls.iter().enumerate() {
                        let args = if tc.args_raw.trim().is_empty() {
                            "{}"
                        } else {
                            tc.args_raw.as_str()
                        };
                        let chunk = json!({
                            "id": self.response_id,
                            "object": "chat.completion.chunk",
                            "created": 0,
                            "model": self.model,
                            "choices": [{"index": 0, "delta": {"tool_calls": [{"index": idx, "id": tc.id, "type": "function", "function": {"name": tc.name, "arguments": args}}]}, "finish_reason": Value::Null}]
                        });
                        out.push(format_sse(None, &chunk.to_string()));
                    }
                }
                InferenceProtocol::Gemini => {
                    for tc in calls {
                        let args_val: Value = serde_json::from_str(&tc.args_raw)
                            .ok()
                            .filter(Value::is_object)
                            .unwrap_or_else(|| json!({}));
                        let mut fc = json!({"name": tc.name, "args": args_val});
                        if !tc.id.is_empty() {
                            fc["id"] = json!(tc.id);
                        }
                        let mut part = json!({"functionCall": fc});
                        if let Some(sig) = tc.thought_signature.as_deref().filter(|s| !s.is_empty())
                        {
                            part["thoughtSignature"] = json!(sig);
                        }
                        let chunk = json!({
                            "candidates": [{"index": 0, "content": {"role": "model", "parts": [part]}}],
                            "modelVersion": self.model,
                            "responseId": self.response_id
                        });
                        out.push(format_sse(None, &chunk.to_string()));
                    }
                }
                _ => {}
            }
        }

        pub(super) fn finish_sse(
            &mut self,
            has_client_tools: bool,
            finish_reason: &str,
            usage: &RoundUsage,
            out: &mut Vec<Vec<u8>>,
        ) {
            self.flush_citer(out);
            self.ensure_started(out);
            match self.protocol {
                InferenceProtocol::Anthropic => {
                    self.close_anth_block(out);
                    let sr = if has_client_tools {
                        "tool_use"
                    } else if finish_reason == "max_tokens" || finish_reason == "length" {
                        "max_tokens"
                    } else {
                        "end_turn"
                    };
                    let mut u = json!({
                        "input_tokens": usage.input_tokens,
                        "output_tokens": usage.output_tokens,
                    });
                    if usage.cache_read_tokens > 0 {
                        u["cache_read_input_tokens"] = json!(usage.cache_read_tokens);
                    }
                    if usage.cache_write_tokens > 0 {
                        u["cache_creation_input_tokens"] = json!(usage.cache_write_tokens);
                    }
                    if usage.web_search_requests > 0 {
                        u["server_tool_use"] =
                            json!({"web_search_requests": usage.web_search_requests});
                    }
                    out.push(format_sse(
                        Some("message_delta"),
                        &json!({
                            "type": "message_delta",
                            "delta": {"stop_reason": sr, "stop_sequence": Value::Null},
                            "usage": u
                        })
                        .to_string(),
                    ));
                    out.push(format_sse(
                        Some("message_stop"),
                        &json!({"type": "message_stop"}).to_string(),
                    ));
                }
                InferenceProtocol::OpenAiResponses => {
                    self.close_responses_msg(out);
                    let resp = json!({
                        "id": self.response_id,
                        "object": "response",
                        "created_at": 0,
                        "status": "completed",
                        "model": self.model,
                        "output": self.responses_completed_output,
                        "output_text": self.all_text,
                        "incomplete_details": Value::Null,
                        "parallel_tool_calls": true,
                        "tool_choice": "auto",
                        "tools": [],
                        "error": Value::Null,
                        "usage": {
                            "input_tokens": usage.input_tokens + usage.cache_read_tokens + usage.cache_write_tokens,
                            "input_tokens_details": {"cached_tokens": usage.cache_read_tokens},
                            "output_tokens": usage.output_tokens,
                            "output_tokens_details": {"reasoning_tokens": usage.reasoning_tokens},
                            "total_tokens": usage.input_tokens + usage.cache_read_tokens + usage.cache_write_tokens + usage.output_tokens,
                        }
                    });
                    self.emit_responses_ev(out, "response.completed", json!({"response": resp}));
                }
                InferenceProtocol::OpenAiChat => {
                    let fr = if has_client_tools {
                        "tool_calls"
                    } else if finish_reason == "max_tokens" || finish_reason == "length" {
                        "length"
                    } else {
                        "stop"
                    };
                    let delta = if self.chat_annotations.is_empty() {
                        json!({})
                    } else {
                        json!({"annotations": std::mem::take(&mut self.chat_annotations)})
                    };
                    let end_chunk = json!({
                        "id": self.response_id,
                        "object": "chat.completion.chunk",
                        "created": 0,
                        "model": self.model,
                        "choices": [{"index": 0, "delta": delta, "finish_reason": fr}]
                    });
                    out.push(format_sse(None, &end_chunk.to_string()));
                    let u_chunk = json!({
                        "id": self.response_id,
                        "object": "chat.completion.chunk",
                        "created": 0,
                        "model": self.model,
                        "choices": [],
                        "usage": {
                            "prompt_tokens": usage.input_tokens + usage.cache_read_tokens + usage.cache_write_tokens,
                            "completion_tokens": usage.output_tokens,
                            "total_tokens": usage.input_tokens + usage.cache_read_tokens + usage.cache_write_tokens + usage.output_tokens,
                        }
                    });
                    out.push(format_sse(None, &u_chunk.to_string()));
                    out.push(format_sse(None, "[DONE]"));
                }
                InferenceProtocol::Gemini => {
                    let mut cand = json!({
                        "index": 0,
                        "content": {"role": "model", "parts": []},
                        "finishReason": if finish_reason == "max_tokens" || finish_reason == "length" { "MAX_TOKENS" } else { "STOP" }
                    });
                    if let Some(gm) =
                        build_gemini_grounding(&self.gemini_queries, &self.gemini_hits)
                    {
                        cand["groundingMetadata"] = gm;
                    }
                    let chunk = json!({
                        "candidates": [cand],
                        "modelVersion": self.model,
                        "responseId": self.response_id,
                        "usageMetadata": {
                            "promptTokenCount": usage.input_tokens + usage.cache_read_tokens,
                            "candidatesTokenCount": usage.output_tokens.saturating_sub(usage.reasoning_tokens),
                            "thoughtsTokenCount": usage.reasoning_tokens,
                            "totalTokenCount": usage.input_tokens + usage.cache_read_tokens + usage.output_tokens,
                        }
                    });
                    out.push(format_sse(None, &chunk.to_string()));
                }
                _ => {}
            }
        }

        pub(super) fn build_json_response(
            &mut self,
            has_client_tools: bool,
            finish_reason: &str,
            usage: &RoundUsage,
        ) -> Value {
            let mut scratch = Vec::new();
            self.flush_citer(&mut scratch);
            let mut all_hits: Vec<SearchHit> = Vec::new();
            for (_, _, hits, _) in &self.emitted_searches {
                all_hits.extend(hits.iter().cloned());
            }
            let cits = {
                let mut c = EmulatedLineCiter::default();
                c.arm(&all_hits);
                let mut found = Vec::new();
                for (_, cs) in c.feed(&self.all_text) {
                    found.extend(cs);
                }
                if let Some((_, cs)) = c.flush() {
                    found.extend(cs);
                }
                found
            };
            match self.protocol {
                InferenceProtocol::Anthropic => {
                    let mut content = Vec::new();
                    if !self.all_thinking.is_empty() {
                        content.push(json!({"type": "thinking", "thinking": self.all_thinking, "signature": ""}));
                    }
                    for (id, query, hits, err) in &self.emitted_searches {
                        content.push(json!({"type": "server_tool_use", "id": id, "name": "web_search", "input": {"query": query}}));
                        content.push(json!({"type": "web_search_tool_result", "tool_use_id": id, "content": encode_anth_ws_content(hits, err.as_deref())}));
                    }
                    if !self.all_text.is_empty() {
                        let mut blk = json!({"type": "text", "text": self.all_text});
                        if !cits.is_empty() {
                            blk["citations"] = Value::Array(
                                cits.iter()
                                    .map(|c| {
                                        json!({
                                            "type": "web_search_result_location",
                                            "url": c.url,
                                            "title": c.title.as_deref(),
                                            "encrypted_index": "",
                                            "cited_text": c.cited_text,
                                        })
                                    })
                                    .collect(),
                            );
                        }
                        content.push(blk);
                    }
                    for tc in &self.emitted_client_calls {
                        let inp: Value = serde_json::from_str(&tc.args_raw)
                            .ok()
                            .filter(Value::is_object)
                            .unwrap_or_else(|| json!({}));
                        content.push(
                            json!({"type": "tool_use", "id": tc.id, "name": tc.name, "input": inp}),
                        );
                    }
                    let mut u = json!({"input_tokens": usage.input_tokens, "output_tokens": usage.output_tokens});
                    if usage.web_search_requests > 0 {
                        u["server_tool_use"] =
                            json!({"web_search_requests": usage.web_search_requests});
                    }
                    json!({
                        "id": self.response_id,
                        "type": "message",
                        "role": "assistant",
                        "model": self.model,
                        "content": content,
                        "stop_reason": if has_client_tools { "tool_use" } else { "end_turn" },
                        "stop_sequence": Value::Null,
                        "usage": u
                    })
                }
                InferenceProtocol::OpenAiResponses => {
                    let mut output = Vec::new();
                    for (idx, (_, query, hits, err)) in self.emitted_searches.iter().enumerate() {
                        let sources: Vec<Value> = hits
                            .iter()
                            .filter(|h| !h.url.is_empty())
                            .map(|h| json!({"type": "url", "url": h.url}))
                            .collect();
                        let mut action =
                            json!({"type": "search", "query": query, "queries": [query]});
                        if !sources.is_empty() {
                            action["sources"] = Value::Array(sources);
                        }
                        output.push(json!({
                            "id": format!("ws_zp_{idx}"),
                            "type": "web_search_call",
                            "status": if err.is_some() { "failed" } else { "completed" },
                            "action": action
                        }));
                    }
                    if !self.all_text.is_empty() {
                        let anns: Vec<Value> = cits
                            .iter()
                            .map(|c| {
                                json!({
                                    "type": "url_citation",
                                    "url": c.url,
                                    "title": c.title.as_deref().unwrap_or(""),
                                    "start_index": c.start_index,
                                    "end_index": c.end_index,
                                })
                            })
                            .collect();
                        output.push(json!({
                            "id": "msg_0",
                            "type": "message",
                            "status": "completed",
                            "role": "assistant",
                            "content": [{"type": "output_text", "text": self.all_text, "annotations": anns}]
                        }));
                    }
                    for (idx, tc) in self.emitted_client_calls.iter().enumerate() {
                        output.push(json!({
                            "id": format!("fc_{idx}"),
                            "type": "function_call",
                            "status": "completed",
                            "call_id": tc.id,
                            "name": tc.name,
                            "arguments": if tc.args_raw.trim().is_empty() { "{}" } else { tc.args_raw.as_str() }
                        }));
                    }
                    json!({
                        "id": self.response_id,
                        "object": "response",
                        "created_at": 0,
                        "status": "completed",
                        "model": self.model,
                        "output": output,
                        "output_text": self.all_text,
                        "incomplete_details": Value::Null,
                        "parallel_tool_calls": true,
                        "tool_choice": "auto",
                        "tools": [],
                        "error": Value::Null,
                        "usage": {
                            "input_tokens": usage.input_tokens + usage.cache_read_tokens + usage.cache_write_tokens,
                            "output_tokens": usage.output_tokens,
                            "total_tokens": usage.input_tokens + usage.cache_read_tokens + usage.cache_write_tokens + usage.output_tokens,
                        }
                    })
                }
                InferenceProtocol::OpenAiChat => {
                    let mut msg = Map::new();
                    msg.insert("role".into(), json!("assistant"));
                    msg.insert("content".into(), json!(self.all_text));
                    if !self.all_thinking.is_empty() {
                        msg.insert("reasoning_content".into(), json!(self.all_thinking));
                    }
                    if !cits.is_empty() {
                        msg.insert(
                            "annotations".into(),
                            Value::Array(
                                cits.iter()
                                    .map(|c| {
                                        json!({
                                            "type": "url_citation",
                                            "url_citation": {
                                                "url": c.url,
                                                "title": c.title.as_deref().unwrap_or(""),
                                                "start_index": c.start_index,
                                                "end_index": c.end_index,
                                            }
                                        })
                                    })
                                    .collect(),
                            ),
                        );
                    }
                    if !self.emitted_client_calls.is_empty() {
                        msg.insert(
                            "tool_calls".into(),
                            Value::Array(
                                self.emitted_client_calls
                                    .iter()
                                    .map(|tc| {
                                        json!({
                                            "id": tc.id,
                                            "type": "function",
                                            "function": {
                                                "name": tc.name,
                                                "arguments": if tc.args_raw.trim().is_empty() { "{}" } else { tc.args_raw.as_str() }
                                            }
                                        })
                                    })
                                    .collect(),
                            ),
                        );
                    }
                    json!({
                        "id": self.response_id,
                        "object": "chat.completion",
                        "created": 0,
                        "model": self.model,
                        "choices": [{
                            "index": 0,
                            "message": Value::Object(msg),
                            "finish_reason": if has_client_tools { "tool_calls" } else if finish_reason == "length" { "length" } else { "stop" }
                        }],
                        "usage": {
                            "prompt_tokens": usage.input_tokens + usage.cache_read_tokens + usage.cache_write_tokens,
                            "completion_tokens": usage.output_tokens,
                            "total_tokens": usage.input_tokens + usage.cache_read_tokens + usage.cache_write_tokens + usage.output_tokens,
                        }
                    })
                }
                InferenceProtocol::Gemini => {
                    let mut parts = Vec::new();
                    if !self.all_thinking.is_empty() {
                        parts.push(json!({"text": self.all_thinking, "thought": true}));
                    }
                    if !self.all_text.is_empty() {
                        parts.push(json!({"text": self.all_text}));
                    }
                    for tc in &self.emitted_client_calls {
                        let args_val: Value = serde_json::from_str(&tc.args_raw)
                            .ok()
                            .filter(Value::is_object)
                            .unwrap_or_else(|| json!({}));
                        parts.push(json!({"functionCall": {"id": tc.id, "name": tc.name, "args": args_val}}));
                    }
                    let mut cand = json!({
                        "index": 0,
                        "content": {"role": "model", "parts": parts},
                        "finishReason": "STOP"
                    });
                    if let Some(gm) =
                        build_gemini_grounding(&self.gemini_queries, &self.gemini_hits)
                    {
                        cand["groundingMetadata"] = gm;
                    }
                    json!({
                        "candidates": [cand],
                        "modelVersion": self.model,
                        "responseId": self.response_id,
                        "usageMetadata": {
                            "promptTokenCount": usage.input_tokens + usage.cache_read_tokens,
                            "candidatesTokenCount": usage.output_tokens,
                            "totalTokenCount": usage.input_tokens + usage.cache_read_tokens + usage.output_tokens,
                        }
                    })
                }
                _ => json!({}),
            }
        }
    }

    fn encode_anth_ws_content(hits: &[SearchHit], error_code: Option<&str>) -> Value {
        if let Some(code) = error_code {
            return json!({"type": "web_search_tool_result_error", "error_code": code});
        }
        Value::Array(
            hits.iter()
                .map(|h| {
                    json!({
                        "type": "web_search_result",
                        "url": h.url,
                        "title": h.title,
                        "encrypted_content": "",
                        "page_age": h.page_age.as_deref(),
                    })
                })
                .collect(),
        )
    }

    fn build_gemini_grounding(queries: &[String], hits: &[SearchHit]) -> Option<Value> {
        if queries.is_empty() && hits.is_empty() {
            return None;
        }
        let mut gm = Map::new();
        if !queries.is_empty() {
            gm.insert("webSearchQueries".into(), json!(queries));
        }
        if !hits.is_empty() {
            let chunks: Vec<Value> = hits
                .iter()
                .filter(|h| !h.url.is_empty())
                .map(|h| json!({"web": {"uri": h.url, "title": h.title}}))
                .collect();
            if !chunks.is_empty() {
                gm.insert("groundingChunks".into(), Value::Array(chunks));
            }
        }
        (!gm.is_empty()).then_some(Value::Object(gm))
    }

    /// Invoke `Slot::Mcp::call-tool("web_search", ...)` via the host SlotBus (zero search engine code in host!).
    async fn run_mcp_web_search(
        shared: &Shared,
        agent: Option<&str>,
        query: &str,
        count: Option<u64>,
        allowed_domains: &[String],
        blocked_domains: &[String],
    ) -> Result<Vec<SearchHit>, String> {
        let mut args = Map::new();
        args.insert("query".into(), json!(query));
        if let Some(c) = count {
            args.insert("max_results".into(), json!(c.clamp(1, 20)));
        }
        if !allowed_domains.is_empty() {
            args.insert("allowed_domains".into(), json!(allowed_domains));
        } else if !blocked_domains.is_empty() {
            args.insert("blocked_domains".into(), json!(blocked_domains));
        }
        let payload = json!({
            "ctx": {"agent": agent},
            "tool-id": "web_search",
            "args": Value::Object(args),
        });
        let raw = shared
            .bus
            .invoke(
                &CallContext::host().with_budget(CONTROL_BUDGET),
                Slot::Mcp,
                "call-tool",
                &serde_json::to_vec(&payload).unwrap_or_default(),
            )
            .await
            .map_err(|e| e.into_plugin_error().message)?;
        let val: Value = serde_json::from_slice(&raw).unwrap_or(Value::Null);
        parse_mcp_search_hits(&val)
    }

    pub(super) fn parse_mcp_search_hits(val: &Value) -> Result<Vec<SearchHit>, String> {
        if val.get("isError").and_then(Value::as_bool) == Some(true) {
            let msg = val
                .pointer("/content/0/text")
                .and_then(Value::as_str)
                .unwrap_or("web_search tool returned error");
            return Err(msg.to_string());
        }
        let extract_array = |v: &Value| -> Option<Vec<SearchHit>> {
            let arr = v
                .get("results")
                .or_else(|| v.get("items"))
                .and_then(Value::as_array)
                .or_else(|| v.as_array())?;
            let mut hits = Vec::new();
            for item in arr {
                let Some(url) = item
                    .get("url")
                    .or_else(|| item.get("uri"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                else {
                    continue;
                };
                let title = item
                    .get("title")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .trim()
                    .to_string();
                let snippet = item
                    .get("snippet")
                    .or_else(|| item.get("text"))
                    .or_else(|| item.get("content"))
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .trim()
                    .to_string();
                let page_age = item
                    .get("page_age")
                    .or_else(|| item.get("age"))
                    .or_else(|| item.get("published_date"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string);
                hits.push(SearchHit {
                    title,
                    url: url.to_string(),
                    snippet,
                    page_age,
                });
            }
            Some(hits)
        };
        if let Some(hits) = extract_array(val) {
            return Ok(hits);
        }
        if let Some(text) = val.pointer("/content/0/text").and_then(Value::as_str)
            && let Ok(inner) = serde_json::from_str::<Value>(text)
            && let Some(hits) = extract_array(&inner)
        {
            return Ok(hits);
        }
        Ok(Vec::new())
    }

    fn format_hits_for_model(hits: &[SearchHit], error: Option<&str>) -> String {
        if let Some(err) = error {
            return format!("Search failed: {err}");
        }
        if hits.is_empty() {
            return "No results found.".into();
        }
        let mut out = String::new();
        for (i, h) in hits.iter().enumerate() {
            if i > 0 {
                out.push_str("\n\n");
            }
            let title = if h.title.is_empty() {
                h.url.as_str()
            } else {
                h.title.as_str()
            };
            out.push_str(&format!("[{}] {}\nURL: {}", i + 1, title, h.url));
            if !h.snippet.is_empty() {
                out.push('\n');
                out.push_str(&clip_bytes(&h.snippet, MAX_HIT_SNIPPET_BYTES));
            }
        }
        out
    }

    /// Append one emulated assistant tool-call + user tool-result exchange into `req` in `target_protocol`.
    fn append_target_round_exchange(
        target_protocol: &str,
        req: &mut Value,
        parsed: &RoundParsed,
        results: &[(String, String, bool)],
    ) {
        let Some(obj) = req.as_object_mut() else {
            return;
        };
        let norm = normalize_protocol(target_protocol);
        match norm.as_str() {
            "anthropic" => {
                let Some(msgs) = obj.get_mut("messages").and_then(Value::as_array_mut) else {
                    return;
                };
                let mut asst_blocks = Vec::new();
                if !parsed.thinking.is_empty() || parsed.thinking_signature.is_some() {
                    asst_blocks.push(json!({
                        "type": "thinking",
                        "thinking": parsed.thinking,
                        "signature": parsed.thinking_signature.as_deref().unwrap_or("")
                    }));
                }
                if !parsed.text.is_empty() {
                    asst_blocks.push(json!({"type": "text", "text": parsed.text}));
                }
                for tc in &parsed.standin_calls {
                    let inp: Value = serde_json::from_str(&tc.args_raw)
                        .ok()
                        .filter(Value::is_object)
                        .unwrap_or_else(|| json!({}));
                    asst_blocks.push(
                        json!({"type": "tool_use", "id": tc.id, "name": tc.name, "input": inp}),
                    );
                }
                msgs.push(json!({"role": "assistant", "content": asst_blocks}));
                let res_blocks: Vec<Value> = results
                    .iter()
                    .map(|(cid, content, is_err)| {
                        let mut b =
                            json!({"type": "tool_result", "tool_use_id": cid, "content": content});
                        if *is_err {
                            b["is_error"] = json!(true);
                        }
                        b
                    })
                    .collect();
                msgs.push(json!({"role": "user", "content": res_blocks}));
            }
            "openai_responses" => {
                if let Some(Value::String(s)) = obj.get("input").cloned() {
                    obj.insert(
                        "input".into(),
                        json!([{"type": "message", "role": "user", "content": [{"type": "input_text", "text": s}]}]),
                    );
                }
                let Some(items) = obj.get_mut("input").and_then(Value::as_array_mut) else {
                    return;
                };
                if !parsed.text.is_empty() {
                    items.push(json!({
                        "type": "message",
                        "role": "assistant",
                        "content": [{"type": "output_text", "text": parsed.text}]
                    }));
                }
                for tc in &parsed.standin_calls {
                    items.push(json!({
                        "type": "function_call",
                        "call_id": tc.id,
                        "name": tc.name,
                        "arguments": if tc.args_raw.trim().is_empty() { "{}" } else { tc.args_raw.as_str() }
                    }));
                }
                for (cid, content, _) in results {
                    items.push(json!({
                        "type": "function_call_output",
                        "call_id": cid,
                        "output": content
                    }));
                }
            }
            "openai_chat" => {
                let Some(msgs) = obj.get_mut("messages").and_then(Value::as_array_mut) else {
                    return;
                };
                let tcs: Vec<Value> = parsed
                    .standin_calls
                    .iter()
                    .map(|tc| {
                        json!({
                            "id": tc.id,
                            "type": "function",
                            "function": {
                                "name": tc.name,
                                "arguments": if tc.args_raw.trim().is_empty() { "{}" } else { tc.args_raw.as_str() }
                            }
                        })
                    })
                    .collect();
                let mut asst = json!({
                    "role": "assistant",
                    "content": if parsed.text.is_empty() { Value::Null } else { json!(parsed.text) },
                    "tool_calls": tcs,
                });
                if !parsed.thinking.is_empty() {
                    asst["reasoning_content"] = json!(parsed.thinking);
                }
                msgs.push(asst);
                for (cid, content, _) in results {
                    msgs.push(json!({"role": "tool", "tool_call_id": cid, "content": content}));
                }
            }
            "gemini" => {
                let Some(contents) = obj.get_mut("contents").and_then(Value::as_array_mut) else {
                    return;
                };
                let mut mparts = Vec::new();
                if !parsed.text.is_empty() {
                    mparts.push(json!({"text": parsed.text}));
                }
                for tc in &parsed.standin_calls {
                    let args_val: Value = serde_json::from_str(&tc.args_raw)
                        .ok()
                        .filter(Value::is_object)
                        .unwrap_or_else(|| json!({}));
                    let mut fc = json!({"name": tc.name, "args": args_val});
                    if !tc.id.is_empty() {
                        fc["id"] = json!(tc.id);
                    }
                    let mut p = json!({"functionCall": fc});
                    if let Some(sig) = tc.thought_signature.as_deref().filter(|s| !s.is_empty()) {
                        p["thoughtSignature"] = json!(sig);
                    }
                    mparts.push(p);
                }
                contents.push(json!({"role": "model", "parts": mparts}));
                let mut uparts = Vec::new();
                for ((cid, content, is_err), tc) in results.iter().zip(parsed.standin_calls.iter())
                {
                    let mut fr = json!({
                        "name": tc.name,
                        "response": if *is_err { json!({"error": content}) } else { json!({"output": content}) }
                    });
                    if !cid.is_empty() {
                        fr["id"] = json!(cid);
                    }
                    uparts.push(json!({"functionResponse": fr}));
                }
                contents.push(json!({"role": "user", "parts": uparts}));
            }
            _ => {}
        }
    }

    async fn call_provider_round(
        params: &EmulateParams,
        req_json: &Value,
    ) -> Result<(u16, Vec<Value>, Body, CallOutput), EmulateDispatchError> {
        let req_bytes = serde_json::to_vec(req_json).unwrap_or_default();
        let call_provider = params.provider.clone();
        let call_pool = params.pool.clone();
        let call_path = params.upstream_path.clone();
        let call_headers = params.headers_json.clone();
        let out = params
            .plugin
            .call_with_bodies(
                &params.ctx,
                "provider",
                "call",
                vec![Body::from_bytes(req_bytes)],
                move |h| {
                    serde_json::to_vec(&json!({
                        "provider-id": call_provider,
                        "cred": {"pool": call_pool},
                        "req": {
                            "method": "POST",
                            "url": call_path,
                            "headers": call_headers,
                            "body": h[0],
                            "timeout-ms": 600_000,
                        }
                    }))
                    .unwrap_or_default()
                },
            )
            .await
            .map_err(|e| {
                let detail = e.to_string();
                EmulateDispatchError::Plugin(e.into_plugin_error(), detail)
            })?;
        let resp = unwrap_result(out.value.clone().unwrap_or(Value::Null)).map_err(|e| {
            let detail = e.code.as_wit().to_string();
            EmulateDispatchError::Plugin(e, detail)
        })?;
        let status = resp.get("status").and_then(Value::as_u64).unwrap_or(502) as u16;
        let handle = resp.get("body").and_then(Value::as_u64).unwrap_or(0) as u32;
        let body = out.take_body(handle).unwrap_or_else(Body::empty);
        let headers = resp
            .get("headers")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        Ok((status, headers, body, out))
    }

    fn parse_round_payload(
        target_protocol: &str,
        raw: &[u8],
        standin_name: &str,
        emitter: &mut EmulatedClientEmitter,
        out_frames: &mut Vec<Vec<u8>>,
    ) -> RoundParsed {
        let trimmed = raw
            .iter()
            .position(|b| !b.is_ascii_whitespace())
            .map_or(&[][..], |p| &raw[p..]);
        let is_sse = trimmed.starts_with(b"data:") || trimmed.starts_with(b"event:");
        let norm = normalize_protocol(target_protocol);
        let mut parsed = RoundParsed::default();
        let mut tools: BTreeMap<usize, RoundToolCall> = BTreeMap::new();
        let mut item_to_idx: BTreeMap<String, usize> = BTreeMap::new();
        let mut next_idx = 0usize;

        let mut feed_value = |v: &Value| match norm.as_str() {
            "anthropic" => {
                if let Some(ev_ty) = v.get("type").and_then(Value::as_str) {
                    match ev_ty {
                        "message_start" => {
                            if let Some(u) = v.pointer("/message/usage") {
                                parsed.usage.input_tokens = parsed.usage.input_tokens.max(
                                    u.get("input_tokens").and_then(Value::as_u64).unwrap_or(0),
                                );
                                parsed.usage.cache_read_tokens =
                                    parsed.usage.cache_read_tokens.max(
                                        u.get("cache_read_input_tokens")
                                            .and_then(Value::as_u64)
                                            .unwrap_or(0),
                                    );
                                parsed.usage.cache_write_tokens =
                                    parsed.usage.cache_write_tokens.max(
                                        u.get("cache_creation_input_tokens")
                                            .and_then(Value::as_u64)
                                            .unwrap_or(0),
                                    );
                            }
                        }
                        "content_block_start" => {
                            let idx = v.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
                            if let Some(cb) = v.get("content_block")
                                && cb.get("type").and_then(Value::as_str) == Some("tool_use")
                            {
                                let id = cb
                                    .get("id")
                                    .and_then(Value::as_str)
                                    .unwrap_or("toolu_0")
                                    .to_string();
                                let name = cb
                                    .get("name")
                                    .and_then(Value::as_str)
                                    .unwrap_or_default()
                                    .to_string();
                                let init_args = cb
                                    .get("input")
                                    .filter(|i| i.as_object().is_some_and(|m| !m.is_empty()))
                                    .map(Value::to_string)
                                    .unwrap_or_default();
                                tools.insert(
                                    idx,
                                    RoundToolCall {
                                        id,
                                        name,
                                        args_raw: init_args,
                                        thought_signature: None,
                                    },
                                );
                            }
                        }
                        "content_block_delta" => {
                            let idx = v.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
                            let d = v.get("delta").unwrap_or(&Value::Null);
                            match d.get("type").and_then(Value::as_str).unwrap_or("") {
                                "text_delta" => {
                                    if let Some(t) = d.get("text").and_then(Value::as_str) {
                                        parsed.text.push_str(t);
                                        emitter.push_text(t, out_frames);
                                    }
                                }
                                "thinking_delta" => {
                                    if let Some(t) = d.get("thinking").and_then(Value::as_str) {
                                        parsed.thinking.push_str(t);
                                        emitter.push_thinking(t, out_frames);
                                    }
                                }
                                "signature_delta" => {
                                    if let Some(sig) = d.get("signature").and_then(Value::as_str) {
                                        parsed
                                            .thinking_signature
                                            .get_or_insert_with(String::new)
                                            .push_str(sig);
                                    }
                                }
                                "input_json_delta" => {
                                    if let Some(pj) = d.get("partial_json").and_then(Value::as_str)
                                        && let Some(tc) = tools.get_mut(&idx)
                                    {
                                        tc.args_raw.push_str(pj);
                                    }
                                }
                                _ => {}
                            }
                        }
                        "message_delta" => {
                            if let Some(sr) =
                                v.pointer("/delta/stop_reason").and_then(Value::as_str)
                            {
                                parsed.finish_reason = sr.to_string();
                            }
                            if let Some(u) = v.get("usage") {
                                parsed.usage.output_tokens = parsed.usage.output_tokens.max(
                                    u.get("output_tokens").and_then(Value::as_u64).unwrap_or(0),
                                );
                            }
                        }
                        "message" => {
                            if let Some(blocks) = v.get("content").and_then(Value::as_array) {
                                for (i, b) in blocks.iter().enumerate() {
                                    match b.get("type").and_then(Value::as_str).unwrap_or("") {
                                        "text" => {
                                            if let Some(t) = b.get("text").and_then(Value::as_str) {
                                                parsed.text.push_str(t);
                                                emitter.push_text(t, out_frames);
                                            }
                                        }
                                        "thinking" => {
                                            if let Some(t) =
                                                b.get("thinking").and_then(Value::as_str)
                                            {
                                                parsed.thinking.push_str(t);
                                                emitter.push_thinking(t, out_frames);
                                            }
                                            if let Some(sig) =
                                                b.get("signature").and_then(Value::as_str)
                                                && !sig.is_empty()
                                            {
                                                parsed.thinking_signature = Some(sig.to_string());
                                            }
                                        }
                                        "tool_use" => {
                                            tools.insert(
                                                i,
                                                RoundToolCall {
                                                    id: b
                                                        .get("id")
                                                        .and_then(Value::as_str)
                                                        .unwrap_or("toolu_0")
                                                        .to_string(),
                                                    name: b
                                                        .get("name")
                                                        .and_then(Value::as_str)
                                                        .unwrap_or_default()
                                                        .to_string(),
                                                    args_raw: b
                                                        .get("input")
                                                        .map(Value::to_string)
                                                        .unwrap_or_else(|| "{}".into()),
                                                    thought_signature: None,
                                                },
                                            );
                                        }
                                        _ => {}
                                    }
                                }
                            }
                            if let Some(sr) = v.get("stop_reason").and_then(Value::as_str) {
                                parsed.finish_reason = sr.to_string();
                            }
                            if let Some(u) = v.get("usage") {
                                parsed.usage.input_tokens =
                                    u.get("input_tokens").and_then(Value::as_u64).unwrap_or(0);
                                parsed.usage.output_tokens =
                                    u.get("output_tokens").and_then(Value::as_u64).unwrap_or(0);
                                parsed.usage.cache_read_tokens = u
                                    .get("cache_read_input_tokens")
                                    .and_then(Value::as_u64)
                                    .unwrap_or(0);
                                parsed.usage.cache_write_tokens = u
                                    .get("cache_creation_input_tokens")
                                    .and_then(Value::as_u64)
                                    .unwrap_or(0);
                            }
                        }
                        _ => {}
                    }
                }
            }
            "openai_responses" => {
                if let Some(ev_ty) = v.get("type").and_then(Value::as_str) {
                    match ev_ty {
                        "response.output_text.delta" => {
                            if let Some(t) = v.get("delta").and_then(Value::as_str) {
                                parsed.text.push_str(t);
                                emitter.push_text(t, out_frames);
                            }
                        }
                        "response.reasoning_summary_text.delta"
                        | "response.reasoning_text.delta" => {
                            if let Some(t) = v.get("delta").and_then(Value::as_str) {
                                parsed.thinking.push_str(t);
                                emitter.push_thinking(t, out_frames);
                            }
                        }
                        "response.output_item.added" => {
                            if let Some(item) = v.get("item")
                                && item.get("type").and_then(Value::as_str) == Some("function_call")
                            {
                                let idx = next_idx;
                                next_idx += 1;
                                if let Some(iid) = item.get("id").and_then(Value::as_str) {
                                    item_to_idx.insert(iid.to_string(), idx);
                                }
                                tools.insert(
                                    idx,
                                    RoundToolCall {
                                        id: item
                                            .get("call_id")
                                            .or_else(|| item.get("id"))
                                            .and_then(Value::as_str)
                                            .unwrap_or("call_0")
                                            .to_string(),
                                        name: item
                                            .get("name")
                                            .and_then(Value::as_str)
                                            .unwrap_or_default()
                                            .to_string(),
                                        args_raw: String::new(),
                                        thought_signature: None,
                                    },
                                );
                            }
                        }
                        "response.function_call_arguments.delta" => {
                            if let Some(d) = v.get("delta").and_then(Value::as_str)
                                && let Some(iid) = v.get("item_id").and_then(Value::as_str)
                                && let Some(&idx) = item_to_idx.get(iid)
                                && let Some(tc) = tools.get_mut(&idx)
                            {
                                tc.args_raw.push_str(d);
                            }
                        }
                        "response.output_item.done" => {
                            if let Some(item) = v.get("item")
                                && item.get("type").and_then(Value::as_str) == Some("function_call")
                            {
                                let idx = item
                                    .get("id")
                                    .and_then(Value::as_str)
                                    .and_then(|iid| item_to_idx.get(iid).copied())
                                    .unwrap_or_else(|| {
                                        let i = next_idx;
                                        next_idx += 1;
                                        tools.insert(
                                            i,
                                            RoundToolCall {
                                                id: item
                                                    .get("call_id")
                                                    .or_else(|| item.get("id"))
                                                    .and_then(Value::as_str)
                                                    .unwrap_or("call_0")
                                                    .to_string(),
                                                name: item
                                                    .get("name")
                                                    .and_then(Value::as_str)
                                                    .unwrap_or_default()
                                                    .to_string(),
                                                args_raw: String::new(),
                                                thought_signature: None,
                                            },
                                        );
                                        i
                                    });
                                if let Some(tc) = tools.get_mut(&idx)
                                    && tc.args_raw.is_empty()
                                    && let Some(a) = item.get("arguments").and_then(Value::as_str)
                                {
                                    tc.args_raw = a.to_string();
                                }
                            }
                        }
                        "response.completed" | "response.incomplete" => {
                            if let Some(u) = v.pointer("/response/usage") {
                                parsed.usage.input_tokens =
                                    u.get("input_tokens").and_then(Value::as_u64).unwrap_or(0);
                                parsed.usage.output_tokens =
                                    u.get("output_tokens").and_then(Value::as_u64).unwrap_or(0);
                                parsed.usage.cache_read_tokens = u
                                    .pointer("/input_tokens_details/cached_tokens")
                                    .and_then(Value::as_u64)
                                    .unwrap_or(0);
                                parsed.usage.reasoning_tokens = u
                                    .pointer("/output_tokens_details/reasoning_tokens")
                                    .and_then(Value::as_u64)
                                    .unwrap_or(0);
                            }
                        }
                        _ => {}
                    }
                } else if v.get("object").and_then(Value::as_str) == Some("response") {
                    if let Some(items) = v.get("output").and_then(Value::as_array) {
                        for item in items {
                            match item.get("type").and_then(Value::as_str).unwrap_or("") {
                                "message" => {
                                    if let Some(cs) = item.get("content").and_then(Value::as_array)
                                    {
                                        for c in cs {
                                            if let Some(t) = c.get("text").and_then(Value::as_str) {
                                                parsed.text.push_str(t);
                                                emitter.push_text(t, out_frames);
                                            }
                                        }
                                    }
                                }
                                "function_call" => {
                                    let idx = next_idx;
                                    next_idx += 1;
                                    tools.insert(
                                        idx,
                                        RoundToolCall {
                                            id: item
                                                .get("call_id")
                                                .or_else(|| item.get("id"))
                                                .and_then(Value::as_str)
                                                .unwrap_or("call_0")
                                                .to_string(),
                                            name: item
                                                .get("name")
                                                .and_then(Value::as_str)
                                                .unwrap_or_default()
                                                .to_string(),
                                            args_raw: item
                                                .get("arguments")
                                                .and_then(Value::as_str)
                                                .unwrap_or("{}")
                                                .to_string(),
                                            thought_signature: None,
                                        },
                                    );
                                }
                                _ => {}
                            }
                        }
                    }
                    if let Some(u) = v.get("usage") {
                        parsed.usage.input_tokens =
                            u.get("input_tokens").and_then(Value::as_u64).unwrap_or(0);
                        parsed.usage.output_tokens =
                            u.get("output_tokens").and_then(Value::as_u64).unwrap_or(0);
                    }
                }
            }
            "openai_chat" => {
                if let Some(u) = v.get("usage").filter(|u| u.is_object()) {
                    parsed.usage.input_tokens = parsed
                        .usage
                        .input_tokens
                        .max(u.get("prompt_tokens").and_then(Value::as_u64).unwrap_or(0));
                    parsed.usage.output_tokens = parsed.usage.output_tokens.max(
                        u.get("completion_tokens")
                            .and_then(Value::as_u64)
                            .unwrap_or(0),
                    );
                }
                if let Some(ch) = v
                    .get("choices")
                    .and_then(Value::as_array)
                    .and_then(|a| a.first())
                {
                    if let Some(fr) = ch.get("finish_reason").and_then(Value::as_str) {
                        parsed.finish_reason = fr.to_string();
                    }
                    let container = ch.get("delta").or_else(|| ch.get("message"));
                    if let Some(c) = container {
                        if let Some(r) = c
                            .get("reasoning_content")
                            .or_else(|| c.get("reasoning"))
                            .and_then(Value::as_str)
                            && !r.is_empty()
                        {
                            parsed.thinking.push_str(r);
                            emitter.push_thinking(r, out_frames);
                        }
                        if let Some(t) = c.get("content").and_then(Value::as_str)
                            && !t.is_empty()
                        {
                            parsed.text.push_str(t);
                            emitter.push_text(t, out_frames);
                        }
                        if let Some(tcs) = c.get("tool_calls").and_then(Value::as_array) {
                            for (pos, tc) in tcs.iter().enumerate() {
                                let idx = tc
                                    .get("index")
                                    .and_then(Value::as_u64)
                                    .map(|n| n as usize)
                                    .unwrap_or(pos);
                                let entry = tools.entry(idx).or_insert_with(|| RoundToolCall {
                                    id: format!("call_{idx}"),
                                    ..RoundToolCall::default()
                                });
                                if let Some(id) = tc
                                    .get("id")
                                    .and_then(Value::as_str)
                                    .filter(|s| !s.is_empty())
                                {
                                    entry.id = id.to_string();
                                }
                                if let Some(name) = tc
                                    .pointer("/function/name")
                                    .and_then(Value::as_str)
                                    .filter(|s| !s.is_empty())
                                {
                                    entry.name = name.to_string();
                                }
                                if let Some(a) =
                                    tc.pointer("/function/arguments").and_then(Value::as_str)
                                {
                                    entry.args_raw.push_str(a);
                                }
                            }
                        }
                    }
                }
            }
            "gemini" => {
                let root = v.get("response").filter(|x| x.is_object()).unwrap_or(v);
                if let Some(um) = root.get("usageMetadata") {
                    parsed.usage.input_tokens = parsed.usage.input_tokens.max(
                        um.get("promptTokenCount")
                            .and_then(Value::as_u64)
                            .unwrap_or(0),
                    );
                    let cand_tok = um
                        .get("candidatesTokenCount")
                        .and_then(Value::as_u64)
                        .unwrap_or(0);
                    let th_tok = um
                        .get("thoughtsTokenCount")
                        .and_then(Value::as_u64)
                        .unwrap_or(0);
                    parsed.usage.reasoning_tokens = parsed.usage.reasoning_tokens.max(th_tok);
                    parsed.usage.output_tokens = parsed
                        .usage
                        .output_tokens
                        .max(cand_tok.saturating_add(th_tok));
                }
                if let Some(cand) = root
                    .get("candidates")
                    .and_then(Value::as_array)
                    .and_then(|a| a.first())
                {
                    if let Some(fr) = cand.get("finishReason").and_then(Value::as_str) {
                        parsed.finish_reason = fr.to_string();
                    }
                    if let Some(parts) = cand.pointer("/content/parts").and_then(Value::as_array) {
                        for p in parts {
                            let is_th = p.get("thought").and_then(Value::as_bool).unwrap_or(false);
                            if let Some(t) = p.get("text").and_then(Value::as_str) {
                                if is_th {
                                    parsed.thinking.push_str(t);
                                    emitter.push_thinking(t, out_frames);
                                } else {
                                    parsed.text.push_str(t);
                                    emitter.push_text(t, out_frames);
                                }
                            } else if let Some(fc) = p.get("functionCall") {
                                let idx = next_idx;
                                next_idx += 1;
                                tools.insert(
                                    idx,
                                    RoundToolCall {
                                        id: fc
                                            .get("id")
                                            .and_then(Value::as_str)
                                            .filter(|s| !s.is_empty())
                                            .map(str::to_string)
                                            .unwrap_or_else(|| format!("call_gm_{idx}")),
                                        name: fc
                                            .get("name")
                                            .and_then(Value::as_str)
                                            .unwrap_or_default()
                                            .to_string(),
                                        args_raw: fc
                                            .get("args")
                                            .map(Value::to_string)
                                            .unwrap_or_else(|| "{}".into()),
                                        thought_signature: p
                                            .get("thoughtSignature")
                                            .and_then(Value::as_str)
                                            .map(str::to_string),
                                    },
                                );
                            }
                        }
                    }
                }
            }
            _ => {}
        };

        if is_sse {
            for line in String::from_utf8_lossy(raw).lines() {
                let Some(rest) = line.strip_prefix("data:") else {
                    continue;
                };
                let payload = rest.trim();
                if payload.is_empty() || payload == "[DONE]" {
                    continue;
                }
                if let Ok(v) = serde_json::from_str::<Value>(payload) {
                    feed_value(&v);
                }
            }
        } else if let Ok(v) = serde_json::from_slice::<Value>(raw) {
            match v {
                Value::Array(items) => {
                    for item in &items {
                        feed_value(item);
                    }
                }
                other => feed_value(&other),
            }
        }

        for (_, tc) in tools {
            if tc.name == standin_name {
                parsed.standin_calls.push(tc);
            } else {
                parsed.client_calls.push(tc);
            }
        }
        parsed
    }

    fn decode_wire_headers_filtered(headers: &[Value]) -> HeaderMap {
        use base64::Engine as _;
        let mut out = HeaderMap::new();
        for h in headers {
            let (Some(name), Some(val)) = (
                h.get("name").and_then(Value::as_str),
                h.get("value").and_then(Value::as_str),
            ) else {
                continue;
            };
            if DROP_RESPONSE_HEADERS
                .iter()
                .any(|d| d.eq_ignore_ascii_case(name))
            {
                continue;
            }
            let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(val) else {
                continue;
            };
            if let (Ok(n), Ok(v)) = (
                HeaderName::from_bytes(name.as_bytes()),
                HeaderValue::from_bytes(&bytes),
            ) {
                out.append(n, v);
            }
        }
        out
    }

    /// Execute bounded multi-turn WebSearch emulation backed by `Slot::Mcp::call-tool("web_search")`.
    pub(super) async fn execute_emulated_web_search(
        params: EmulateParams,
    ) -> Result<PipelineResponse, EmulateDispatchError> {
        let (status0, headers0, body0, hold0) =
            call_provider_round(&params, &params.round0_req_json).await?;
        if (status0 == 429 || status0 == 401 || status0 == 403 || status0 >= 500) && params.has_next
        {
            return Err(EmulateDispatchError::RetryStatus(status0));
        }
        if status0 >= 400 {
            return Ok(PipelineResponse {
                status: StatusCode::from_u16(status0).unwrap_or(StatusCode::BAD_GATEWAY),
                headers: decode_wire_headers_filtered(&headers0),
                body: body0,
                hold: vec![hold0],
                leases: Vec::new(),
            });
        }

        let max_rounds = params
            .inbound_ws
            .max_uses
            .unwrap_or(MAX_EMULATED_ROUNDS as u64)
            .clamp(1, MAX_EMULATED_ROUNDS as u64) as usize;

        if params.stream {
            let (tx, body_stream) = Body::channel(zenpie_host::wasm::PIPE_CAPACITY);
            let mut resp_headers = HeaderMap::new();
            resp_headers.insert(
                HeaderName::from_static("content-type"),
                HeaderValue::from_static("text/event-stream; charset=utf-8"),
            );
            resp_headers.insert(
                HeaderName::from_static("cache-control"),
                HeaderValue::from_static("no-cache"),
            );
            tokio::spawn(async move {
                let mut emitter = EmulatedClientEmitter::new(
                    params.inbound_protocol,
                    params.inbound_model.clone(),
                    &params.request_id,
                );
                let mut total_usage = RoundUsage::default();
                let mut req_json = params.round0_req_json.clone();
                let mut cur_body = body0;
                let mut _cur_hold = hold0;
                let mut searches_done = 0usize;
                let mut last_finish = String::from("stop");
                let mut has_client_tools = false;

                for round in 0..=max_rounds {
                    let raw = cur_body.collect().await.unwrap_or_default();
                    let mut frames = Vec::new();
                    let parsed = parse_round_payload(
                        &params.target_protocol,
                        &raw,
                        &params.standin_tool_name,
                        &mut emitter,
                        &mut frames,
                    );
                    total_usage.accumulate(&parsed.usage);
                    if !parsed.finish_reason.is_empty() {
                        last_finish = parsed.finish_reason.clone();
                    }
                    for f in frames {
                        if tx.send(Ok(f.into())).await.is_err() {
                            return;
                        }
                    }

                    // Mixed-call rule: if the model also emitted client tool calls alongside our
                    // hidden search tool, forward client tool calls and stop looping immediately.
                    if !parsed.client_calls.is_empty() {
                        has_client_tools = true;
                        let mut tool_frames = Vec::new();
                        emitter.push_client_tool_calls(&parsed.client_calls, &mut tool_frames);
                        for f in tool_frames {
                            if tx.send(Ok(f.into())).await.is_err() {
                                return;
                            }
                        }
                        break;
                    }
                    if parsed.standin_calls.is_empty() {
                        break;
                    }

                    // Execute batched stand-in calls in parallel via Slot::Mcp::call-tool("web_search")
                    let limit_hit = round >= max_rounds || searches_done >= max_rounds;
                    let mut tool_results: Vec<(String, String, bool)> = Vec::new();
                    let mut search_frames = Vec::new();
                    if limit_hit {
                        for tc in &parsed.standin_calls {
                            tool_results.push((
                                tc.id.clone(),
                                "No more searches: answer with what was found.".into(),
                                true,
                            ));
                        }
                        remove_standin_tool_from_target(
                            &params.target_protocol,
                            &mut req_json,
                            &params.standin_tool_name,
                        );
                    } else {
                        let futs: Vec<_> = parsed
                            .standin_calls
                            .iter()
                            .map(|tc| {
                                let args: Value = serde_json::from_str(&tc.args_raw)
                                    .unwrap_or_else(|_| json!({}));
                                let query = args
                                    .get("query")
                                    .and_then(Value::as_str)
                                    .unwrap_or_default()
                                    .trim()
                                    .to_string();
                                let count = args.get("count").and_then(Value::as_u64);
                                let allowed = if !params.inbound_ws.allowed_domains.is_empty() {
                                    params.inbound_ws.allowed_domains.clone()
                                } else {
                                    parse_str_list(args.get("allowed_domains"))
                                };
                                let blocked = if !params.inbound_ws.blocked_domains.is_empty() {
                                    params.inbound_ws.blocked_domains.clone()
                                } else {
                                    parse_str_list(args.get("blocked_domains"))
                                };
                                let shared = Arc::clone(&params.shared);
                                let agent = params.effective_agent.clone();
                                async move {
                                    let res = if query.is_empty() {
                                        Err("empty search query".to_string())
                                    } else {
                                        run_mcp_web_search(
                                            &shared,
                                            agent.as_deref(),
                                            &query,
                                            count,
                                            &allowed,
                                            &blocked,
                                        )
                                        .await
                                    };
                                    (query, res)
                                }
                            })
                            .collect();
                        let outcomes = join_all(futs).await;
                        for (tc, (query, outcome)) in parsed.standin_calls.iter().zip(outcomes) {
                            searches_done += 1;
                            total_usage.web_search_requests =
                                total_usage.web_search_requests.saturating_add(1);
                            let sid = mint_synthetic_search_id();
                            match outcome {
                                Ok(hits) => {
                                    let formatted = format_hits_for_model(&hits, None);
                                    emitter.push_web_search(
                                        sid,
                                        query,
                                        hits,
                                        None,
                                        &mut search_frames,
                                    );
                                    tool_results.push((tc.id.clone(), formatted, false));
                                }
                                Err(err) => {
                                    let formatted = format_hits_for_model(&[], Some(&err));
                                    emitter.push_web_search(
                                        sid,
                                        query,
                                        Vec::new(),
                                        Some("unavailable".into()),
                                        &mut search_frames,
                                    );
                                    tool_results.push((tc.id.clone(), formatted, true));
                                }
                            }
                        }
                        if searches_done >= max_rounds {
                            remove_standin_tool_from_target(
                                &params.target_protocol,
                                &mut req_json,
                                &params.standin_tool_name,
                            );
                        }
                    }
                    for f in search_frames {
                        if tx.send(Ok(f.into())).await.is_err() {
                            return;
                        }
                    }

                    append_target_round_exchange(
                        &params.target_protocol,
                        &mut req_json,
                        &parsed,
                        &tool_results,
                    );
                    match call_provider_round(&params, &req_json).await {
                        Ok((st, _, next_body, next_hold)) if st < 400 => {
                            cur_body = next_body;
                            _cur_hold = next_hold;
                        }
                        _ => break,
                    }
                }

                let mut end_frames = Vec::new();
                emitter.finish_sse(
                    has_client_tools,
                    &last_finish,
                    &total_usage,
                    &mut end_frames,
                );
                for f in end_frames {
                    let _ = tx.send(Ok(f.into())).await;
                }
            });

            return Ok(PipelineResponse {
                status: StatusCode::OK,
                headers: resp_headers,
                body: body_stream,
                hold: Vec::new(),
                leases: Vec::new(),
            });
        }

        // Non-streaming multi-turn emulation
        let mut emitter = EmulatedClientEmitter::new(
            params.inbound_protocol,
            params.inbound_model.clone(),
            &params.request_id,
        );
        let mut total_usage = RoundUsage::default();
        let mut req_json = params.round0_req_json.clone();
        let mut cur_body = body0;
        let mut _cur_hold = hold0;
        let mut searches_done = 0usize;
        let mut last_finish = String::from("stop");
        let mut has_client_tools = false;
        let mut scratch = Vec::new();

        for round in 0..=max_rounds {
            let raw = cur_body.collect().await.unwrap_or_default();
            let parsed = parse_round_payload(
                &params.target_protocol,
                &raw,
                &params.standin_tool_name,
                &mut emitter,
                &mut scratch,
            );
            total_usage.accumulate(&parsed.usage);
            if !parsed.finish_reason.is_empty() {
                last_finish = parsed.finish_reason.clone();
            }
            if !parsed.client_calls.is_empty() {
                has_client_tools = true;
                emitter.push_client_tool_calls(&parsed.client_calls, &mut scratch);
                break;
            }
            if parsed.standin_calls.is_empty() {
                break;
            }
            let limit_hit = round >= max_rounds || searches_done >= max_rounds;
            let mut tool_results: Vec<(String, String, bool)> = Vec::new();
            if limit_hit {
                for tc in &parsed.standin_calls {
                    tool_results.push((
                        tc.id.clone(),
                        "No more searches: answer with what was found.".into(),
                        true,
                    ));
                }
                remove_standin_tool_from_target(
                    &params.target_protocol,
                    &mut req_json,
                    &params.standin_tool_name,
                );
            } else {
                let futs: Vec<_> = parsed
                    .standin_calls
                    .iter()
                    .map(|tc| {
                        let args: Value =
                            serde_json::from_str(&tc.args_raw).unwrap_or_else(|_| json!({}));
                        let query = args
                            .get("query")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .trim()
                            .to_string();
                        let count = args.get("count").and_then(Value::as_u64);
                        let allowed = if !params.inbound_ws.allowed_domains.is_empty() {
                            params.inbound_ws.allowed_domains.clone()
                        } else {
                            parse_str_list(args.get("allowed_domains"))
                        };
                        let blocked = if !params.inbound_ws.blocked_domains.is_empty() {
                            params.inbound_ws.blocked_domains.clone()
                        } else {
                            parse_str_list(args.get("blocked_domains"))
                        };
                        let shared = Arc::clone(&params.shared);
                        let agent = params.effective_agent.clone();
                        async move {
                            let res = if query.is_empty() {
                                Err("empty search query".to_string())
                            } else {
                                run_mcp_web_search(
                                    &shared,
                                    agent.as_deref(),
                                    &query,
                                    count,
                                    &allowed,
                                    &blocked,
                                )
                                .await
                            };
                            (query, res)
                        }
                    })
                    .collect();
                let outcomes = join_all(futs).await;
                for (tc, (query, outcome)) in parsed.standin_calls.iter().zip(outcomes) {
                    searches_done += 1;
                    total_usage.web_search_requests =
                        total_usage.web_search_requests.saturating_add(1);
                    let sid = mint_synthetic_search_id();
                    match outcome {
                        Ok(hits) => {
                            let formatted = format_hits_for_model(&hits, None);
                            emitter.push_web_search(sid, query, hits, None, &mut scratch);
                            tool_results.push((tc.id.clone(), formatted, false));
                        }
                        Err(err) => {
                            let formatted = format_hits_for_model(&[], Some(&err));
                            emitter.push_web_search(
                                sid,
                                query,
                                Vec::new(),
                                Some("unavailable".into()),
                                &mut scratch,
                            );
                            tool_results.push((tc.id.clone(), formatted, true));
                        }
                    }
                }
                if searches_done >= max_rounds {
                    remove_standin_tool_from_target(
                        &params.target_protocol,
                        &mut req_json,
                        &params.standin_tool_name,
                    );
                }
            }
            append_target_round_exchange(
                &params.target_protocol,
                &mut req_json,
                &parsed,
                &tool_results,
            );
            match call_provider_round(&params, &req_json).await {
                Ok((st, _, next_body, next_hold)) if st < 400 => {
                    cur_body = next_body;
                    _cur_hold = next_hold;
                }
                _ => break,
            }
        }

        let json_body = emitter.build_json_response(has_client_tools, &last_finish, &total_usage);
        let bytes = serde_json::to_vec(&json_body).unwrap_or_default();
        let mut resp_headers = HeaderMap::new();
        resp_headers.insert(
            HeaderName::from_static("content-type"),
            HeaderValue::from_static("application/json"),
        );
        Ok(PipelineResponse {
            status: StatusCode::OK,
            headers: resp_headers,
            body: Body::from_bytes(bytes),
            hold: Vec::new(),
            leases: Vec::new(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gemini_target_parses_standard_slashed_encoded_and_publisher_paths() {
        let (q, k) = sanitize_gemini_query(Some("alt=sse&key=zpk_secret_123&foo=bar"));
        assert_eq!(q.as_deref(), Some("alt=sse&foo=bar"));
        assert_eq!(k.as_deref(), Some("zpk_secret_123"));

        let t = parse_gemini_target(None, "gemini-2.5-pro:streamGenerateContent", q, k)
            .expect("standard gemini path");
        assert_eq!(t.model, "gemini-2.5-pro");
        assert_eq!(t.action, "streamGenerateContent");
        assert!(t.is_stream());
        assert_eq!(
            t.canonical_path("google/gemini-2.5-pro"),
            "/v1beta/models/google/gemini-2.5-pro:streamGenerateContent?alt=sse&foo=bar"
        );

        let t2 = parse_gemini_target(None, "google/gemini-2.5-pro:generateContent", None, None)
            .expect("slashed model id");
        assert_eq!(t2.model, "google/gemini-2.5-pro");
        assert!(!t2.is_stream());
        assert_eq!(
            t2.canonical_path(&t2.model),
            "/v1beta/models/google/gemini-2.5-pro:generateContent"
        );

        let t3 = parse_gemini_target(
            None,
            "google%2Fgemini-2.5-flash:streamGenerateContent",
            Some("alt=sse".into()),
            None,
        )
        .expect("percent-encoded slash");
        assert_eq!(t3.model, "google/gemini-2.5-flash");

        let t4 = parse_gemini_target(Some("google"), "gemini-2.5-pro:generateContent", None, None)
            .expect("vertex publisher path");
        assert_eq!(t4.model, "google/gemini-2.5-pro");

        let t5 = parse_gemini_target(None, "models/gemini-2.5-pro:generateContent", None, None)
            .expect("duplicate models prefix normalized");
        assert_eq!(t5.model, "gemini-2.5-pro");
    }

    #[test]
    fn gemini_target_rejects_traversal_unknown_actions_and_malformed_inputs() {
        for bad in [
            "gemini-2.5-pro",
            "gemini-2.5-pro:countTokens",
            "gemini-2.5-pro:embedContent",
            ":generateContent",
            "../secret:generateContent",
            "google/../secret:generateContent",
            "google//gemini:generateContent",
            "/gemini-2.5-pro:generateContent",
            "google/gemini%2F..:generateContent",
            "google/gemini%00:generateContent",
            "bad:model:generateContent",
            "bad%ZZ:generateContent",
        ] {
            assert!(
                parse_gemini_target(None, bad, None, None).is_err(),
                "should reject `{bad}`"
            );
        }
        assert!(
            parse_gemini_target(Some("../bad"), "gemini-2.5-pro:generateContent", None, None)
                .is_err()
        );
        assert!(
            parse_gemini_target(
                Some("google"),
                "nested/gemini-2.5-pro:generateContent",
                None,
                None
            )
            .is_err()
        );
    }

    #[test]
    fn sanitize_query_strips_all_key_params_case_insensitively() {
        let (q, k) = sanitize_gemini_query(Some("key=zpk_first&alt=sse&KEY=zpk_second"));
        assert_eq!(q.as_deref(), Some("alt=sse"));
        assert_eq!(k.as_deref(), Some("zpk_first"));

        let (q2, k2) = sanitize_gemini_query(Some("key=zpk_only"));
        assert_eq!(q2, None);
        assert_eq!(k2.as_deref(), Some("zpk_only"));
    }

    #[test]
    fn api_key_extraction_supports_bearer_x_api_key_x_goog_api_key_and_query() {
        let mut h = HeaderMap::new();
        h.insert("x-goog-api-key", HeaderValue::from_static("zpk_goog"));
        assert_eq!(presented_api_key(&h), Some("zpk_goog"));
        assert_eq!(
            presented_api_key_with_query(&h, Some("zpk_query")),
            Some("zpk_goog"),
            "header takes precedence over query param"
        );

        let empty = HeaderMap::new();
        assert_eq!(
            presented_api_key_with_query(&empty, Some("zpk_query")),
            Some("zpk_query")
        );
    }

    #[test]
    fn gemini_error_payload_uses_google_status_and_numeric_code() {
        let err = error_payload(
            InferenceProtocol::Gemini,
            StatusCode::NOT_FOUND,
            "model_not_found",
            "missing".into(),
        );
        assert_eq!(err["error"]["code"], 404);
        assert_eq!(err["error"]["status"], "NOT_FOUND");
        assert_eq!(err["error"]["type"], "model_not_found");
        assert_eq!(err["error"]["message"], "missing");

        let oa = error_payload(
            InferenceProtocol::OpenAiChat,
            StatusCode::NOT_FOUND,
            "model_not_found",
            "missing".into(),
        );
        assert_eq!(oa["error"]["code"], "model_not_found");
        assert_eq!(oa["error"]["type"], "model_not_found");
    }

    #[test]
    fn forward_headers_preserve_native_user_agent_and_strip_credentials_and_hop_headers() {
        let mut h = HeaderMap::new();
        h.insert(
            "user-agent",
            HeaderValue::from_static("claude-cli/2.1.0 (external, cli)"),
        );
        h.insert("content-type", HeaderValue::from_static("application/json"));
        h.insert("accept", HeaderValue::from_static("text/event-stream"));
        h.insert(
            "anthropic-beta",
            HeaderValue::from_static("prompt-caching-2024-07-31"),
        );
        h.insert(
            "x-goog-api-client",
            HeaderValue::from_static("genai-js/0.24.0"),
        );
        h.insert("x-stainless-os", HeaderValue::from_static("Windows"));
        h.insert("originator", HeaderValue::from_static("codex_cli_rs"));
        // 凭据、逐跳、压缩与内部联邦头不得透传
        h.insert("authorization", HeaderValue::from_static("Bearer zpk_gw"));
        h.insert("x-api-key", HeaderValue::from_static("zpk_gw"));
        h.insert("x-goog-api-key", HeaderValue::from_static("zpk_gw"));
        h.insert("cookie", HeaderValue::from_static("sid=1"));
        h.insert("host", HeaderValue::from_static("127.0.0.1:3625"));
        h.insert("content-length", HeaderValue::from_static("42"));
        h.insert("accept-encoding", HeaderValue::from_static("gzip, br"));
        h.insert("x-zenpie-via", HeaderValue::from_static("inst_a"));

        let forwarded = collect_forward_headers(&h);
        let names: Vec<&str> = forwarded
            .iter()
            .filter_map(|v| v.get("name").and_then(Value::as_str))
            .collect();
        for kept in [
            "user-agent",
            "content-type",
            "accept",
            "anthropic-beta",
            "x-goog-api-client",
            "x-stainless-os",
            "originator",
        ] {
            assert!(
                names.contains(&kept),
                "should preserve `{kept}`, got {names:?}"
            );
        }
        for dropped in [
            "authorization",
            "x-api-key",
            "x-goog-api-key",
            "cookie",
            "host",
            "content-length",
            "accept-encoding",
            "x-zenpie-via",
        ] {
            assert!(
                !names.contains(&dropped),
                "should strip `{dropped}`, got {names:?}"
            );
        }
        let ua_b64 = forwarded
            .iter()
            .find(|v| v.get("name").and_then(Value::as_str) == Some("user-agent"))
            .and_then(|v| v.get("value").and_then(Value::as_str))
            .expect("ua");
        let ua_decoded = base64::engine::general_purpose::STANDARD
            .decode(ua_b64)
            .expect("b64");
        assert_eq!(
            String::from_utf8(ua_decoded).expect("utf8"),
            "claude-cli/2.1.0 (external, cli)"
        );
    }

    #[test]
    fn find_tools_query_matches_dynamic_web_search_and_web_fetch_queries() {
        let ws_desc = "Search the web (web_search) and return ranked results.";
        let fetch_desc =
            "Fetch and extract readable content from a web page URL (web_fetch / fetch).";

        for q in ["", "web_search", "web search", "search web", "SEARCH"] {
            assert!(
                matches_find_tools_query(q, "web_search", ws_desc),
                "query `{q}` should match web_search"
            );
        }
        for q in [
            "",
            "fetch",
            "web_fetch",
            "web fetch",
            "fetch url",
            "extract",
        ] {
            assert!(
                matches_find_tools_query(q, "fetch", fetch_desc),
                "query `{q}` should match fetch"
            );
        }
        assert!(!matches_find_tools_query(
            "database sql",
            "fetch",
            fetch_desc
        ));
    }

    #[test]
    fn telemetry_openai_streaming_and_non_streaming_extracts_ttft_tokens_and_cache() {
        let mut tracker =
            StreamTelemetryTracker::new(InferenceProtocol::OpenAiChat, true, Instant::now());
        // 首包仅含 role 预热，不应误判为首字 TTFT
        assert!(!tracker.feed_at(
            b"data: {\"choices\":[{\"delta\":{\"role\":\"assistant\",\"content\":\"\"}}]}\n\n",
            120
        ));
        assert_eq!(tracker.ttft_ms, None);

        // 跨分片边界到达的首个真实内容块触发 TTFT
        assert!(!tracker.feed_at(b"data: {\"choices\":[{\"delta\":{\"con", 210));
        assert!(tracker.feed_at(b"tent\":\"Hello\"}}]}\n\n", 260));
        assert_eq!(tracker.ttft_ms, Some(260));

        // 尾包携带 usage + prompt_tokens_details.cached_tokens
        assert!(!tracker.feed_at(
            b"data: {\"choices\":[],\"usage\":{\"prompt_tokens\":1200,\"completion_tokens\":180,\"prompt_tokens_details\":{\"cached_tokens\":900,\"cache_creation_tokens\":100}}}\n\ndata: [DONE]\n\n",
            1_460
        ));
        let tel = tracker.finish_at(1_500);
        assert_eq!(tel.ttft_ms, Some(260));
        assert_eq!(tel.total_ms, Some(1_500));
        assert_eq!(tel.input_tokens, Some(1_200));
        assert_eq!(tel.output_tokens, Some(180));
        assert_eq!(tel.cache_read_tokens, Some(900));
        assert_eq!(tel.cache_write_tokens, Some(100));

        // OpenAI Responses API 流式事件
        let mut resp_api =
            StreamTelemetryTracker::new(InferenceProtocol::OpenAiChat, true, Instant::now());
        assert!(!resp_api.feed_at(b"data: {\"type\":\"response.created\"}\n\n", 80));
        assert!(resp_api.feed_at(
            b"data: {\"type\":\"response.output_text.delta\",\"delta\":\"Hi\"}\n\n",
            310
        ));
        resp_api.feed_at(
            b"data: {\"type\":\"response.completed\",\"response\":{\"usage\":{\"input_tokens\":500,\"output_tokens\":90,\"input_tokens_details\":{\"cached_tokens\":400}}}}\n\n",
            980,
        );
        let rtel = resp_api.finish_at(1_000);
        assert_eq!(rtel.ttft_ms, Some(310));
        assert_eq!(rtel.input_tokens, Some(500));
        assert_eq!(rtel.output_tokens, Some(90));
        assert_eq!(rtel.cache_read_tokens, Some(400));

        // 非流式 JSON（含 DeepSeek prompt_cache_hit_tokens 变体）
        let mut non_stream =
            StreamTelemetryTracker::new(InferenceProtocol::OpenAiChat, false, Instant::now());
        non_stream.feed_at(
            br#"{"id":"cmpl_1","choices":[{"message":{"content":"ok"}}],"usage":{"prompt_tokens":800,"completion_tokens":64,"prompt_cache_hit_tokens":640}}"#,
            720,
        );
        let ntel = non_stream.finish_at(730);
        assert_eq!(ntel.ttft_ms, Some(720));
        assert_eq!(ntel.total_ms, Some(730));
        assert_eq!(ntel.input_tokens, Some(800));
        assert_eq!(ntel.output_tokens, Some(64));
        assert_eq!(ntel.cache_read_tokens, Some(640));
    }

    #[test]
    fn telemetry_anthropic_streaming_and_non_streaming_normalizes_cache_tokens() {
        let mut tracker =
            StreamTelemetryTracker::new(InferenceProtocol::Anthropic, true, Instant::now());
        // message_start 仅含元数据和初始 input/cache usage，不应触发 TTFT
        assert!(!tracker.feed_at(
            b"event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":50,\"cache_creation_input_tokens\":200,\"cache_read_input_tokens\":750,\"output_tokens\":1}}}\n\n",
            140
        ));
        assert_eq!(tracker.ttft_ms, None);

        // content_block_delta 首个文本块触发 TTFT
        assert!(tracker.feed_at(
            b"event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\"Hello\"}}\n\n",
            320
        ));
        // message_delta 回传最终累计 output_tokens
        assert!(!tracker.feed_at(
            b"event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":160}}\n\n",
            1_320
        ));
        let tel = tracker.finish_at(1_320);
        assert_eq!(tel.ttft_ms, Some(320));
        assert_eq!(tel.total_ms, Some(1_320));
        // 统一归一化总输入 Token = 50 + 200 + 750 = 1000
        assert_eq!(tel.input_tokens, Some(1_000));
        assert_eq!(tel.output_tokens, Some(160));
        assert_eq!(tel.cache_read_tokens, Some(750));
        assert_eq!(tel.cache_write_tokens, Some(200));

        // 非流式 /v1/messages JSON
        let mut non_stream =
            StreamTelemetryTracker::new(InferenceProtocol::Anthropic, false, Instant::now());
        non_stream.feed_at(
            br#"{"id":"msg_1","content":[{"type":"text","text":"done"}],"usage":{"input_tokens":100,"cache_read_input_tokens":300,"cache_creation_input_tokens":100,"output_tokens":45}}"#,
            850,
        );
        let ntel = non_stream.finish_at(860);
        assert_eq!(ntel.ttft_ms, Some(850));
        assert_eq!(ntel.input_tokens, Some(500));
        assert_eq!(ntel.output_tokens, Some(45));
        assert_eq!(ntel.cache_read_tokens, Some(300));
        assert_eq!(ntel.cache_write_tokens, Some(100));
    }

    #[test]
    fn telemetry_gemini_sse_and_json_array_extracts_usage_metadata_and_cache() {
        // 1) ?alt=sse 流式响应
        let mut sse = StreamTelemetryTracker::new(InferenceProtocol::Gemini, true, Instant::now());
        assert!(sse.feed_at(
            b"data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"Hi\"}]}}],\"usageMetadata\":{\"promptTokenCount\":900,\"candidatesTokenCount\":10,\"cachedContentTokenCount\":600}}\n\n",
            280
        ));
        sse.feed_at(
            b"data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\" there\"}]}}],\"usageMetadata\":{\"promptTokenCount\":900,\"candidatesTokenCount\":120,\"thoughtsTokenCount\":30,\"cachedContentTokenCount\":600}}\n\n",
            1_080
        );
        let stel = sse.finish_at(1_100);
        assert_eq!(stel.ttft_ms, Some(280));
        assert_eq!(stel.input_tokens, Some(900));
        assert_eq!(stel.output_tokens, Some(150));
        assert_eq!(stel.cache_read_tokens, Some(600));

        // 2) 无 ?alt=sse 的 JSON 数组流式响应
        let mut arr = StreamTelemetryTracker::new(InferenceProtocol::Gemini, false, Instant::now());
        assert!(arr.feed_at(
            br#"[{"candidates":[{"content":{"parts":[{"text":"A"}]}}]},"#,
            190
        ));
        arr.feed_at(
            br#"{"candidates":[{"content":{"parts":[{"text":"B"}]}}],"usageMetadata":{"promptTokenCount":400,"candidatesTokenCount":50,"cachedContentTokenCount":250}}]"#,
            690,
        );
        let atel = arr.finish_at(700);
        assert_eq!(atel.ttft_ms, Some(190));
        assert_eq!(atel.input_tokens, Some(400));
        assert_eq!(atel.output_tokens, Some(50));
        assert_eq!(atel.cache_read_tokens, Some(250));
    }

    #[test]
    fn telemetry_captures_served_model_reasoning_tokens_observed_and_stop_reason_across_protocols()
    {
        // 1) OpenAI Chat streaming with reasoning_content + completion_tokens_details.reasoning_tokens
        let mut oai =
            StreamTelemetryTracker::new(InferenceProtocol::OpenAiChat, true, Instant::now());
        oai.feed_at(
            b"data: {\"model\":\"o3-2025-04-16\",\"choices\":[{\"delta\":{\"reasoning_content\":\"hmm\"}}]}\n\n",
            100,
        );
        oai.feed_at(
            b"data: {\"model\":\"o3-2025-04-16\",\"choices\":[{\"delta\":{\"content\":\"42\"},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":100,\"completion_tokens\":80,\"completion_tokens_details\":{\"reasoning_tokens\":60}}}\n\n",
            500,
        );
        let otel = oai.finish_at(520);
        assert_eq!(otel.served_model.as_deref(), Some("o3-2025-04-16"));
        assert_eq!(otel.reasoning_tokens, Some(60));
        assert!(otel.reasoning_observed);
        assert_eq!(otel.stop_reason.as_deref(), Some("stop"));

        // 2) OpenAI Responses API with output_tokens_details.reasoning_tokens
        let mut resp =
            StreamTelemetryTracker::new(InferenceProtocol::OpenAiResponses, true, Instant::now());
        resp.feed_at(
            b"data: {\"type\":\"response.reasoning_text.delta\",\"delta\":\"plan\"}\n\n",
            120,
        );
        resp.feed_at(
            b"data: {\"type\":\"response.completed\",\"response\":{\"model\":\"gpt-5-2026-01-01\",\"status\":\"completed\",\"usage\":{\"input_tokens\":200,\"output_tokens\":90,\"output_tokens_details\":{\"reasoning_tokens\":50}}}}\n\n",
            800,
        );
        let rtel = resp.finish_at(820);
        assert_eq!(rtel.served_model.as_deref(), Some("gpt-5-2026-01-01"));
        assert_eq!(rtel.reasoning_tokens, Some(50));
        assert!(rtel.reasoning_observed);
        assert_eq!(rtel.stop_reason.as_deref(), Some("completed"));

        // 3) Anthropic Messages streaming with thinking delta (no separate reasoning token count)
        let mut ant =
            StreamTelemetryTracker::new(InferenceProtocol::Anthropic, true, Instant::now());
        ant.feed_at(
            b"data: {\"type\":\"message_start\",\"message\":{\"model\":\"claude-sonnet-4-6-20260201\",\"usage\":{\"input_tokens\":100,\"output_tokens\":1}}}\n\n",
            100,
        );
        ant.feed_at(
            b"data: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"thinking_delta\",\"thinking\":\"step 1\"}}\n\n",
            200,
        );
        ant.feed_at(
            b"data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":75}}\n\n",
            900,
        );
        let atel = ant.finish_at(920);
        assert_eq!(
            atel.served_model.as_deref(),
            Some("claude-sonnet-4-6-20260201")
        );
        assert_eq!(atel.reasoning_tokens, None);
        assert!(atel.reasoning_observed);
        assert_eq!(atel.stop_reason.as_deref(), Some("end_turn"));

        // 4) Gemini SSE with modelVersion + thoughtsTokenCount + finishReason
        let mut gem = StreamTelemetryTracker::new(InferenceProtocol::Gemini, true, Instant::now());
        gem.feed_at(
            b"data: {\"modelVersion\":\"gemini-2.5-pro-001\",\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"done\"}]},\"finishReason\":\"STOP\"}],\"usageMetadata\":{\"promptTokenCount\":300,\"candidatesTokenCount\":50,\"thoughtsTokenCount\":120}}\n\n",
            600,
        );
        let gtel = gem.finish_at(620);
        assert_eq!(gtel.served_model.as_deref(), Some("gemini-2.5-pro-001"));
        assert_eq!(gtel.reasoning_tokens, Some(120));
        assert!(gtel.reasoning_observed);
        assert_eq!(gtel.stop_reason.as_deref(), Some("STOP"));
    }

    #[test]
    fn four_protocol_reasoning_effort_parse_inject_and_http_400_clamp() {
        // Inbound parsing across all 4 protocols
        assert_eq!(
            extract_inbound_reasoning_effort(
                InferenceProtocol::OpenAiChat,
                &json!({"model": "gpt-5", "reasoning_effort": "XHigh"})
            )
            .as_deref(),
            Some("xhigh")
        );
        assert_eq!(
            extract_inbound_reasoning_effort(
                InferenceProtocol::OpenAiResponses,
                &json!({"model": "o3", "reasoning": {"effort": "high"}})
            )
            .as_deref(),
            Some("high")
        );
        assert_eq!(
            extract_inbound_reasoning_effort(
                InferenceProtocol::Anthropic,
                &json!({"thinking": {"type": "adaptive"}, "output_config": {"effort": "max"}})
            )
            .as_deref(),
            Some("max")
        );
        assert_eq!(
            extract_inbound_reasoning_effort(
                InferenceProtocol::Anthropic,
                &json!({"thinking": {"type": "enabled", "budget_tokens": 16000}})
            )
            .as_deref(),
            Some("budget:16k")
        );
        assert_eq!(
            extract_inbound_reasoning_effort(
                InferenceProtocol::Anthropic,
                &json!({"thinking": {"type": "disabled"}})
            )
            .as_deref(),
            Some("off")
        );
        assert_eq!(
            extract_inbound_reasoning_effort(
                InferenceProtocol::Gemini,
                &json!({"generationConfig": {"thinkingConfig": {"thinkingLevel": "HIGH"}}})
            )
            .as_deref(),
            Some("high")
        );
        assert_eq!(
            extract_inbound_reasoning_effort(
                InferenceProtocol::Gemini,
                &json!({"generationConfig": {"thinkingConfig": {"thinkingBudget": 0}}})
            )
            .as_deref(),
            Some("off")
        );

        // Wire injection per target protocol
        let mut oai_chat = json!({"model": "gpt-5", "messages": []});
        inject_reasoning_effort(&mut oai_chat, "openai_chat", "gpt-5", None, "high");
        assert_eq!(oai_chat["reasoning_effort"], "high");

        let mut oai_resp = json!({"model": "gpt-5", "input": "hi"});
        inject_reasoning_effort(&mut oai_resp, "openai_responses", "gpt-5", None, "xhigh");
        assert_eq!(oai_resp["reasoning"]["effort"], "xhigh");
        assert_eq!(oai_resp["reasoning"]["summary"], "auto");
        assert_eq!(oai_resp["include"], json!(["reasoning.encrypted_content"]));

        // Fixed-reasoning Responses models must omit reasoning on off/none rather than sending invalid "none".
        let mut o3_resp_off =
            json!({"model": "o3", "input": "hi", "reasoning": {"effort": "high"}});
        inject_reasoning_effort(&mut o3_resp_off, "openai_responses", "o3", None, "off");
        assert!(o3_resp_off.get("reasoning").is_none());

        // Legacy Anthropic budget_tokens must produce distinct tiers for low < medium < high < xhigh < max.
        let mut ant_med = json!({"model": "claude-3-7-sonnet", "max_tokens": 64_000});
        let mut ant_high = json!({"model": "claude-3-7-sonnet", "max_tokens": 64_000});
        let mut ant_xhigh = json!({"model": "claude-3-7-sonnet", "max_tokens": 64_000});
        inject_reasoning_effort(
            &mut ant_med,
            "anthropic",
            "claude-3-7-sonnet",
            Some(64_000),
            "medium",
        );
        inject_reasoning_effort(
            &mut ant_high,
            "anthropic",
            "claude-3-7-sonnet",
            Some(64_000),
            "high",
        );
        inject_reasoning_effort(
            &mut ant_xhigh,
            "anthropic",
            "claude-3-7-sonnet",
            Some(64_000),
            "xhigh",
        );
        assert_eq!(ant_med["thinking"]["budget_tokens"], 10_000);
        assert_eq!(ant_high["thinking"]["budget_tokens"], 24_000);
        assert_eq!(ant_xhigh["thinking"]["budget_tokens"], 28_000);

        // Anthropic GLM 5.3 uses enabled + output_config.effort (not adaptive) and omits disabled on off.
        let mut ant_glm = json!({"model": "z-ai/glm-5.3", "max_tokens": 8192});
        inject_reasoning_effort(&mut ant_glm, "anthropic", "z-ai/glm-5.3", None, "max");
        assert_eq!(ant_glm["thinking"], json!({"type": "enabled"}));
        assert_eq!(ant_glm["output_config"]["effort"], "max");
        inject_reasoning_effort(&mut ant_glm, "anthropic", "z-ai/glm-5.3", None, "off");
        assert!(ant_glm.get("thinking").is_none());

        // Claude Sonnet 5.5 uses between_tools on off; Claude Opus 5.5 omits thinking and drops effort to low.
        let mut ant_s55 = json!({"model": "claude-sonnet-5-5", "max_tokens": 8192});
        inject_reasoning_effort(&mut ant_s55, "anthropic", "claude-sonnet-5-5", None, "off");
        assert_eq!(ant_s55["thinking"]["type"], "between_tools");
        let mut ant_o55 = json!({"model": "claude-opus-5-5", "max_tokens": 8192, "thinking": {"type": "adaptive"}});
        inject_reasoning_effort(&mut ant_o55, "anthropic", "claude-opus-5-5", None, "off");
        assert!(ant_o55.get("thinking").is_none());
        assert_eq!(ant_o55["output_config"]["effort"], "low");

        // Gemini 4 Neon preserves xhigh; Gemini 3 Pro off uses low (not minimal); Gemini 2.5 Pro off uses 128.
        let mut gem4_neon = json!({"contents": []});
        inject_reasoning_effort(
            &mut gem4_neon,
            "gemini",
            "google/gemini-4-neon",
            None,
            "xhigh",
        );
        assert_eq!(
            gem4_neon["generationConfig"]["thinkingConfig"]["thinkingLevel"],
            "xhigh"
        );
        let mut gem3_off = json!({"contents": []});
        inject_reasoning_effort(&mut gem3_off, "gemini", "gemini-3-pro", None, "off");
        assert_eq!(
            gem3_off["generationConfig"]["thinkingConfig"]["thinkingLevel"],
            "low"
        );
        assert_eq!(
            gem3_off["generationConfig"]["thinkingConfig"]["includeThoughts"],
            false
        );
        let mut gem25_off = json!({"contents": []});
        inject_reasoning_effort(&mut gem25_off, "gemini", "gemini-2.5-pro", None, "off");
        assert_eq!(
            gem25_off["generationConfig"]["thinkingConfig"]["thinkingBudget"],
            128
        );
        assert_eq!(
            gem25_off["generationConfig"]["thinkingConfig"]["includeThoughts"],
            false
        );

        // OpenAI Chat vendor-aware injection: GLM 5.3 enabled+clear_thinking+effort, Gemini 4 Neon extra_body.
        let mut chat_glm = json!({"model": "z-ai/glm-5.3", "messages": []});
        inject_reasoning_effort(&mut chat_glm, "openai_chat", "z-ai/glm-5.3", None, "max");
        assert_eq!(
            chat_glm["thinking"],
            json!({"type": "enabled", "clear_thinking": false})
        );
        assert_eq!(chat_glm["reasoning_effort"], "max");
        let mut chat_gem = json!({"model": "google/gemini-4-neon", "messages": []});
        inject_reasoning_effort(
            &mut chat_gem,
            "openai_chat",
            "google/gemini-4-neon",
            None,
            "xhigh",
        );
        assert!(chat_gem.get("reasoning_effort").is_none());
        assert_eq!(
            chat_gem["extra_body"]["google"]["thinking_config"]["thinking_level"],
            "xhigh"
        );

        let mut ant_adapt = json!({"model": "claude-sonnet-4-6", "max_tokens": 8192});
        inject_reasoning_effort(
            &mut ant_adapt,
            "anthropic",
            "claude-sonnet-4-6",
            Some(64_000),
            "high",
        );
        assert_eq!(ant_adapt["thinking"]["type"], "adaptive");
        assert_eq!(ant_adapt["output_config"]["effort"], "high");

        let mut ant_legacy = json!({"model": "claude-3-7-sonnet", "max_tokens": 8192});
        inject_reasoning_effort(
            &mut ant_legacy,
            "anthropic",
            "claude-3-7-sonnet",
            Some(64_000),
            "max",
        );
        assert_eq!(ant_legacy["thinking"]["type"], "enabled");
        // Budget must stay strictly below body max_tokens (8192 -> 8191)
        assert_eq!(ant_legacy["thinking"]["budget_tokens"], 8191);

        let mut ant_off =
            json!({"model": "claude-sonnet-4-6", "output_config": {"effort": "high"}});
        inject_reasoning_effort(&mut ant_off, "anthropic", "claude-sonnet-4-6", None, "off");
        assert_eq!(ant_off["thinking"]["type"], "disabled");
        assert!(ant_off["output_config"].get("effort").is_none());

        let mut gem3 = json!({"contents": []});
        inject_reasoning_effort(&mut gem3, "gemini", "gemini-3-pro", None, "xhigh");
        assert_eq!(
            gem3["generationConfig"]["thinkingConfig"]["thinkingLevel"],
            "high"
        );
        assert_eq!(
            gem3["generationConfig"]["thinkingConfig"]["includeThoughts"],
            true
        );

        let mut gem2 = json!({"contents": []});
        inject_reasoning_effort(&mut gem2, "gemini", "gemini-2.5-pro", None, "high");
        assert_eq!(
            gem2["generationConfig"]["thinkingConfig"]["thinkingBudget"],
            16384
        );

        // Tier 4 HTTP 400 effort-refusal parsing
        let refusal = br#"{"error":{"message":"Invalid reasoning_effort 'xhigh'. Supported values are: low, medium, high"}}"#;
        let accepted = parse_effort_refusal_accepted(refusal, "xhigh").expect("parsed refusal");
        assert_eq!(accepted, vec!["low", "medium", "high"]);
        assert_eq!(clamp_effort("xhigh", &accepted).as_deref(), Some("high"));

        // Non-effort 400 error MUST NOT trigger effort clamping
        let unrelated = br#"{"error":{"message":"Invalid max_tokens value, must be low or high"}}"#;
        assert_eq!(parse_effort_refusal_accepted(unrelated, "xhigh"), None);
    }

    #[test]
    fn unconfigured_provider_candidate_guard_excludes_siblings_and_legacy_bare_routes() {
        let mut cfg = zenpie_core::config::GatewayConfig::default();
        let master = zenpie_core::crypto::MasterKey::generate().expect("master key");
        cfg.add_pool_key(
            &master,
            "provider-glm",
            "glm-bigmodel-coding",
            zenpie_core::config::NewPoolKey {
                label: "coding",
                secret: "sk-coding",
                weight: 1,
                priority: 0,
            },
        )
        .expect("add key");
        let active_plugins =
            BTreeSet::from(["provider-glm".to_string(), "provider-copilot".to_string()]);
        let empty_pm = zenpie_api::ProviderModelsResponse::default();

        // Configured variant is allowed.
        assert!(!is_unconfigured_provider_candidate(
            &cfg,
            &active_plugins,
            &empty_pm,
            "provider-glm",
            "glm-bigmodel-coding",
            "glm-bigmodel-coding",
            true,
            "glm-5.4",
            "glm-5.4",
        ));
        // Unconfigured sibling variant (Pay-As-You-Go) is ALWAYS excluded, even on manual routes.
        assert!(is_unconfigured_provider_candidate(
            &cfg,
            &active_plugins,
            &empty_pm,
            "provider-glm",
            "glm-bigmodel",
            "glm-bigmodel",
            false,
            "my-glm",
            "glm-5.4",
        ));
        // Legacy pre-auto_discovered bare model route (`route_name == up_model`) without keys is excluded.
        assert!(is_unconfigured_provider_candidate(
            &cfg,
            &active_plugins,
            &empty_pm,
            "provider-copilot",
            "copilot",
            "copilot",
            false,
            "gpt-4o",
            "gpt-4o",
        ));
        // Manual pre-login alias (`route_name != up_model`, `auto_discovered == false`, no sibling keys)
        // stays visible (preserves pre-OAuth manual alias compatibility).
        assert!(!is_unconfigured_provider_candidate(
            &cfg,
            &active_plugins,
            &empty_pm,
            "provider-copilot",
            "copilot",
            "copilot",
            false,
            "copilot",
            "gpt-4o",
        ));
    }

    #[test]
    fn post_translation_safety_warnings_block_enabling_effort_override() {
        for code in [
            "disabled:thinking_with_forced_tool_choice",
            "disabled:thinking_missing_history_signature",
            "disabled:thinking_max_tokens_too_small",
            "disabled:thinking_missing_history_signature: assistant turn 2",
        ] {
            let warnings = vec!["dropped:cache_control".to_string(), code.to_string()];
            for enabling in ["minimal", "low", "medium", "high", "xhigh", "max", "auto"] {
                assert!(
                    should_skip_post_translation_effort(&warnings, enabling),
                    "warning `{code}` must block enabling effort `{enabling}`"
                );
            }
            for disabling in ["off", "none", "default", ""] {
                assert!(
                    !should_skip_post_translation_effort(&warnings, disabling),
                    "warning `{code}` must not block non-enabling effort `{disabling}`"
                );
            }
        }
        let benign = vec!["dropped:cache_control".to_string()];
        assert!(!should_skip_post_translation_effort(&benign, "high"));
    }

    #[test]
    fn inject_reasoning_effort_hardens_anthropic_safety_sampling_and_adaptive_claude() {
        // 1) Forced tool_choice (`any` / `tool`) skips enabling thinking and preserves temperature
        for tc in [
            json!({"type": "any"}),
            json!({"type": "tool", "name": "bash"}),
        ] {
            let mut body = json!({
                "model": "claude-sonnet-4-6",
                "max_tokens": 8192,
                "temperature": 0.2,
                "tool_choice": tc,
                "messages": [{"role": "user", "content": "run tool"}]
            });
            inject_reasoning_effort(&mut body, "anthropic", "claude-sonnet-4-6", None, "high");
            assert!(
                body.get("thinking").is_none(),
                "must not enable thinking when tool_choice forces tool use"
            );
            assert_eq!(body["temperature"], 0.2);
        }

        // `tool_choice: auto` allows enabling thinking and strips sampling parameters
        let mut auto_tc = json!({
            "model": "claude-sonnet-4-6",
            "max_tokens": 8192,
            "temperature": 0.7,
            "top_p": 0.9,
            "top_k": 40,
            "tool_choice": {"type": "auto"},
            "messages": [{"role": "user", "content": "hi"}]
        });
        inject_reasoning_effort(
            &mut auto_tc,
            "anthropic",
            "claude-sonnet-4-6",
            None,
            "xhigh",
        );
        assert_eq!(
            auto_tc["thinking"],
            json!({"type": "adaptive", "display": "summarized"})
        );
        // Claude 4.6 clamps `xhigh` -> `high`
        assert_eq!(auto_tc["output_config"]["effort"], "high");
        assert!(auto_tc.get("temperature").is_none());
        assert!(auto_tc.get("top_p").is_none());
        assert!(auto_tc.get("top_k").is_none());

        // Dot-versioned Claude 4.6 also clamps `xhigh` -> `high`, while preserving existing `thinking.display`
        let mut dot_46 = json!({
            "model": "claude-opus-4.6",
            "thinking": {"type": "adaptive", "display": "omitted"},
            "temperature": 0.5
        });
        inject_reasoning_effort(&mut dot_46, "anthropic", "claude-opus-4.6", None, "xhigh");
        assert_eq!(
            dot_46["thinking"],
            json!({"type": "adaptive", "display": "omitted"})
        );
        assert_eq!(dot_46["output_config"]["effort"], "high");
        assert!(dot_46.get("temperature").is_none());

        // Claude 4.7+ preserves `xhigh`
        let mut c47 = json!({"model": "claude-opus-4-7", "temperature": 1.0});
        inject_reasoning_effort(&mut c47, "anthropic", "claude-opus-4-7", None, "xhigh");
        assert_eq!(
            c47["thinking"],
            json!({"type": "adaptive", "display": "summarized"})
        );
        assert_eq!(c47["output_config"]["effort"], "xhigh");
        assert!(c47.get("temperature").is_none());

        // 2) Active tail tool-call loop with `tool_use` not starting with `thinking` / `redacted_thinking`
        let mut unsigned_loop = json!({
            "model": "claude-sonnet-4-6",
            "temperature": 0.2,
            "messages": [
                {"role": "user", "content": "list files"},
                {"role": "assistant", "content": [
                    {"type": "text", "text": "Checking..."},
                    {"type": "tool_use", "id": "toolu_1", "name": "ls", "input": {}}
                ]},
                {"role": "user", "content": [
                    {"type": "tool_result", "tool_use_id": "toolu_1", "content": "a.rs"}
                ]}
            ]
        });
        inject_reasoning_effort(
            &mut unsigned_loop,
            "anthropic",
            "claude-sonnet-4-6",
            None,
            "high",
        );
        assert!(
            unsigned_loop.get("thinking").is_none(),
            "must skip enabling thinking when active tool loop assistant turn lacks leading thinking block"
        );
        assert_eq!(unsigned_loop["temperature"], 0.2);

        // Active tail tool-call loop starting with `redacted_thinking` is valid -> enables thinking
        let mut signed_loop = json!({
            "model": "claude-sonnet-4-6",
            "temperature": 0.2,
            "messages": [
                {"role": "user", "content": "list files"},
                {"role": "assistant", "content": [
                    {"type": "redacted_thinking", "data": "enc_blob"},
                    {"type": "tool_use", "id": "toolu_1", "name": "ls", "input": {}}
                ]},
                {"role": "user", "content": [
                    {"type": "tool_result", "tool_use_id": "toolu_1", "content": "a.rs"}
                ]}
            ]
        });
        inject_reasoning_effort(
            &mut signed_loop,
            "anthropic",
            "claude-sonnet-4-6",
            None,
            "high",
        );
        assert_eq!(signed_loop["thinking"]["type"], "adaptive");
        assert!(signed_loop.get("temperature").is_none());

        // Earlier closed tool loop without thinking followed by a new user turn DOES allow thinking
        let mut new_turn = json!({
            "model": "claude-sonnet-4-6",
            "temperature": 0.3,
            "messages": [
                {"role": "user", "content": "list files"},
                {"role": "assistant", "content": [
                    {"type": "tool_use", "id": "toolu_1", "name": "ls", "input": {}}
                ]},
                {"role": "user", "content": [
                    {"type": "tool_result", "tool_use_id": "toolu_1", "content": "a.rs"}
                ]},
                {"role": "assistant", "content": "Found a.rs."},
                {"role": "user", "content": "Now explain it deeply"}
            ]
        });
        inject_reasoning_effort(
            &mut new_turn,
            "anthropic",
            "claude-sonnet-4-6",
            None,
            "high",
        );
        assert_eq!(new_turn["thinking"]["type"], "adaptive");
        assert!(new_turn.get("temperature").is_none());

        // 3) Non-adaptive budget model with explicit `max_tokens <= 1024` skips enabling thinking
        for small_max in [512, 1024] {
            let mut small_budget = json!({
                "model": "claude-sonnet-4-5",
                "max_tokens": small_max,
                "temperature": 0.4,
                "messages": [{"role": "user", "content": "short"}]
            });
            inject_reasoning_effort(
                &mut small_budget,
                "anthropic",
                "claude-sonnet-4-5",
                Some(64_000),
                "high",
            );
            assert!(
                small_budget.get("thinking").is_none(),
                "non-adaptive model with max_tokens={small_max} must skip enabling thinking"
            );
            assert_eq!(small_budget["temperature"], 0.4);
        }

        // Non-adaptive budget model with `max_tokens > 1024` enables thinking and removes sampling params
        let mut valid_budget = json!({
            "model": "claude-sonnet-4-5",
            "max_tokens": 4096,
            "temperature": 0.4,
            "top_p": 0.95,
            "top_k": 20
        });
        inject_reasoning_effort(
            &mut valid_budget,
            "anthropic",
            "claude-sonnet-4-5",
            Some(64_000),
            "high",
        );
        assert_eq!(valid_budget["thinking"]["type"], "enabled");
        assert!(
            valid_budget["thinking"]["budget_tokens"]
                .as_u64()
                .expect("budget_tokens")
                < 4096
        );
        assert!(valid_budget.get("temperature").is_none());
        assert!(valid_budget.get("top_p").is_none());
        assert!(valid_budget.get("top_k").is_none());
    }

    #[test]
    fn inject_reasoning_effort_openai_chat_off_only_sends_none_for_adaptive_openai_models() {
        for adaptive in [
            "gpt-5.1",
            "gpt-5.2-mini",
            "gpt-5.3",
            "gpt-6",
            "openai/gpt-5.2",
        ] {
            let mut body = json!({"model": adaptive, "messages": []});
            inject_reasoning_effort(&mut body, "openai_chat", adaptive, None, "off");
            assert_eq!(
                body["reasoning_effort"], "none",
                "`{adaptive}` should receive reasoning_effort=none"
            );
        }

        for incompatible in [
            "gpt-5",
            "gpt-5.1-codex",
            "gpt-5.2-pro",
            "gpt-5.1-chat-latest",
            "o1",
            "o3",
            "o4-mini",
            "deepseek-reasoner",
            "deepseek-chat",
            "glm-5",
            "qwen3-max",
            "MiniMax-M2.5",
            "kimi-k2.5",
            "mistral-large",
            "grok-3",
        ] {
            let mut body = json!({"model": incompatible, "messages": []});
            inject_reasoning_effort(&mut body, "openai_chat", incompatible, None, "off");
            assert!(
                body.get("reasoning_effort").is_none(),
                "`{incompatible}` must omit reasoning_effort=none"
            );
            inject_reasoning_effort(&mut body, "openai_chat", incompatible, None, "none");
            assert!(
                body.get("reasoning_effort").is_none(),
                "`{incompatible}` must omit explicit none effort"
            );
        }
    }

    #[test]
    fn peer_forward_headers_use_translated_headers_when_present_and_fallback_when_none() {
        let mut inbound = HeaderMap::new();
        inbound.insert("user-agent", HeaderValue::from_static("codex-cli/0.1"));
        inbound.insert("openai-beta", HeaderValue::from_static("assistants=v2"));
        inbound.insert(
            "anthropic-beta",
            HeaderValue::from_static("prompt-caching-2024-07-31"),
        );
        inbound.insert("authorization", HeaderValue::from_static("Bearer zpk_in"));
        inbound.insert("x-zenpie-via", HeaderValue::from_static("forged_node"));
        inbound.insert("content-type", HeaderValue::from_static("application/json"));

        // Translated path: `translate-request` stripped `openai-beta` / `anthropic-beta` and added `anthropic-version`,
        // plus we test defense-in-depth stripping if a plugin emitted hop/auth/x-zenpie-* headers.
        let translated_wire = vec![
            json!({"name": "user-agent", "value": b64(b"codex-cli/0.1")}),
            json!({"name": "anthropic-version", "value": b64(b"2023-06-01")}),
            json!({"name": "authorization", "value": b64(b"Bearer leaked")}),
            json!({"name": "x-api-key", "value": b64(b"leaked")}),
            json!({"name": "host", "value": b64(b"evil.example")}),
            json!({"name": "x-zenpie-hops-remaining", "value": b64(b"9")}),
            json!({"name": "content-type", "value": b64(b"application/json")}),
        ];
        let resolved = resolve_peer_forward_headers(&inbound, Some(&translated_wire));
        let map: BTreeMap<String, String> = resolved
            .into_iter()
            .map(|(k, v)| {
                (
                    k.as_str().to_string(),
                    v.to_str().expect("ascii header").to_string(),
                )
            })
            .collect();
        assert_eq!(
            map.get("anthropic-version").map(String::as_str),
            Some("2023-06-01")
        );
        assert_eq!(
            map.get("user-agent").map(String::as_str),
            Some("codex-cli/0.1")
        );
        assert!(
            !map.contains_key("openai-beta"),
            "must not leak stripped source header"
        );
        assert!(
            !map.contains_key("anthropic-beta"),
            "must not leak stripped source header"
        );
        assert!(!map.contains_key("authorization"));
        assert!(!map.contains_key("x-api-key"));
        assert!(!map.contains_key("host"));
        assert!(!map.contains_key("x-zenpie-hops-remaining"));
        assert!(!map.contains_key("content-type"));

        // Untranslated passthrough fallback: forwards sanitized inbound headers
        let passthrough = resolve_peer_forward_headers(&inbound, None);
        let pt_map: BTreeMap<String, String> = passthrough
            .into_iter()
            .map(|(k, v)| {
                (
                    k.as_str().to_string(),
                    v.to_str().expect("ascii header").to_string(),
                )
            })
            .collect();
        assert_eq!(
            pt_map.get("user-agent").map(String::as_str),
            Some("codex-cli/0.1")
        );
        assert_eq!(
            pt_map.get("openai-beta").map(String::as_str),
            Some("assistants=v2")
        );
        assert!(!pt_map.contains_key("authorization"));
        assert!(!pt_map.contains_key("x-zenpie-via"));
        assert!(!pt_map.contains_key("content-type"));
    }
}

#[cfg(test)]
mod decision_host_tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;
    use zenpie_core::config::GatewayConfig;
    use zenpie_core::crypto::MasterKey;
    use zenpie_host::HostPolicy;
    use zenpie_host::bus::{BoxFuture, BusError, SlotHandler};
    use zenpie_host::probe::CrashGuard;
    use zenpie_host::wasm::HttpPolicy;
    use zenpie_x::dirs::Dirs;

    fn make_shared() -> (tempfile::TempDir, Arc<Shared>) {
        let tmp = tempfile::tempdir().expect("tempdir");
        let dirs = Dirs::under(tmp.path());
        dirs.ensure().expect("ensure dirs");
        let key = MasterKey::from_bytes([0x55; 32]);
        let guard = Arc::new(CrashGuard::open(dirs.state.clone()).expect("guard"));
        let shared = Shared::new(
            dirs,
            "inst_test".into(),
            key,
            GatewayConfig::default(),
            HostPolicy::default(),
            HttpPolicy::default(),
            guard,
            false,
        )
        .expect("shared");
        (tmp, shared)
    }

    struct LoopingRouter(Arc<AtomicUsize>);

    impl SlotHandler for LoopingRouter {
        fn invoke<'a>(
            &'a self,
            _ctx: &'a CallContext,
            _method: &'a str,
            _payload: &'a [u8],
        ) -> BoxFuture<'a, Result<Vec<u8>, BusError>> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Box::pin(async move {
                Ok(serde_json::to_vec(&json!({"need_prompt_digest": true})).unwrap_or_default())
            })
        }
    }

    struct LegacyArrayRouter;

    impl SlotHandler for LegacyArrayRouter {
        fn invoke<'a>(
            &'a self,
            _ctx: &'a CallContext,
            _method: &'a str,
            _payload: &'a [u8],
        ) -> BoxFuture<'a, Result<Vec<u8>, BusError>> {
            Box::pin(async move { Ok(serde_json::to_vec(&json!([])).unwrap_or_default()) })
        }
    }

    #[tokio::test]
    async fn two_step_router_reentry_stops_at_max_two_calls() {
        let (_tmp, shared) = make_shared();
        let calls = Arc::new(AtomicUsize::new(0));
        shared
            .bus
            .activate(
                Slot::Router,
                "loop-router",
                Arc::new(LoopingRouter(Arc::clone(&calls))),
            )
            .expect("activate");
        let req = json!({"model": "smart", "messages": [{"role": "user", "content": "hello"}]});
        let headers = HeaderMap::new();
        let features = extract_route_features(&req, &headers, "openai", "k1", "smart");
        let (cands, decision) = resolve_route_candidates(
            &shared,
            &req,
            InferenceProtocol::OpenAiChat,
            &[],
            "smart",
            None,
            false,
            false,
            1000,
            &features,
        )
        .await;
        assert_eq!(
            calls.load(Ordering::SeqCst),
            2,
            "最多重入一次，总调用数严格为 2"
        );
        assert!(cands.is_empty());
        assert!(decision.is_none());
    }

    #[tokio::test]
    async fn router_status_degrades_gracefully_for_missing_and_legacy_router() {
        let (_tmp, shared) = make_shared();

        // 1. 无路由插件时返回默认空 RouterStatus
        let Json(status) = super::super::admin::router_status(State(Arc::clone(&shared))).await;
        assert_eq!(status, zenpie_api::RouterStatus::default());

        // 2. 旧版路由插件对 op=status 返回数组时优雅降级并保留 plugin_id
        shared
            .bus
            .activate(Slot::Router, "legacy-router", Arc::new(LegacyArrayRouter))
            .expect("activate");
        let Json(status) = super::super::admin::router_status(State(Arc::clone(&shared))).await;
        assert_eq!(status.plugin_id.as_deref(), Some("legacy-router"));
        assert!(status.groups.is_empty());
        assert_eq!(status.affinity.entries, 0);
    }

    #[tokio::test]
    async fn federation_peer_cross_protocol_dispatch_forwards_translated_headers() {
        let (_tmp, shared) = make_shared();
        let captured_anthropic: Arc<std::sync::Mutex<Option<HeaderMap>>> =
            Arc::new(std::sync::Mutex::new(None));
        let captured_anthropic_route = Arc::clone(&captured_anthropic);
        let captured_openai: Arc<std::sync::Mutex<Option<HeaderMap>>> =
            Arc::new(std::sync::Mutex::new(None));
        let captured_openai_route = Arc::clone(&captured_openai);

        let peer_app = Router::new()
            .route(
                paths::FEDERATION_CATALOG,
                get(|| async {
                    Json(FederationCatalog {
                        protocol_version: FEDERATION_PROTOCOL_VERSION,
                        instance_id: "inst_remote_peer".into(),
                        name: "remote-peer".into(),
                        zone: NetworkZone::Local,
                        env: None,
                        revision: 1,
                        capabilities: vec!["inference".into(), "catalog".into()],
                        models: vec![
                            FederationModel {
                                id: "claude-sonnet-4-6".into(),
                                protocols: vec!["anthropic".into()],
                                health: "healthy".into(),
                                upstream_summary: None,
                            },
                            FederationModel {
                                id: "gpt-5.2".into(),
                                protocols: vec!["openai_chat".into()],
                                health: "healthy".into(),
                                upstream_summary: None,
                            },
                        ],
                        mcp_tools: Vec::new(),
                    })
                }),
            )
            .route(
                "/v1/messages",
                post(move |hdrs: HeaderMap| {
                    let captured_anthropic_route = Arc::clone(&captured_anthropic_route);
                    async move {
                        *captured_anthropic_route.lock().expect("lock") = Some(hdrs);
                        Json(json!({
                            "id": "msg_peer_1",
                            "type": "message",
                            "role": "assistant",
                            "model": "claude-sonnet-4-6",
                            "content": [{"type": "text", "text": "hello from peer"}],
                            "stop_reason": "end_turn",
                            "usage": {"input_tokens": 8, "output_tokens": 4}
                        }))
                    }
                }),
            )
            .route(
                "/v1/chat/completions",
                post(move |hdrs: HeaderMap| {
                    let captured_openai_route = Arc::clone(&captured_openai_route);
                    async move {
                        *captured_openai_route.lock().expect("lock") = Some(hdrs);
                        Json(json!({
                            "id": "chatcmpl_peer_1",
                            "object": "chat.completion",
                            "model": "gpt-5.2",
                            "choices": [{
                                "index": 0,
                                "message": {"role": "assistant", "content": "hello from openai peer"},
                                "finish_reason": "stop"
                            }],
                            "usage": {"prompt_tokens": 8, "completion_tokens": 4, "total_tokens": 12}
                        }))
                    }
                }),
            );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind mock peer");
        let addr = listener.local_addr().expect("local_addr");
        let server_handle = tokio::spawn(async move {
            let _ = axum::serve(listener, peer_app).await;
        });

        shared
            .add_peer(zenpie_api::AddPeerRequest {
                id: "peer1".into(),
                name: "Peer 1".into(),
                zone: Some(NetworkZone::Local),
                env: None,
                inference_url: format!("http://{addr}"),
                admin_url: None,
                api_key: "zpk_peer_secret".into(),
                proxy: None,
                extra_roots: Vec::new(),
                allow_insecure_http: true,
                enabled: true,
            })
            .await
            .expect("add_peer");

        let caller = Caller {
            key_id: "k_local".into(),
            agent: Some("codex".into()),
            models: Vec::new(),
            allowed_zones: Vec::new(),
            allowed_envs: Vec::new(),
            profile: None,
        };

        // 1) `openai_chat` -> Peer `anthropic`: forwards `anthropic-version` synthesized by `translate-request`
        let mut oai_inbound = HeaderMap::new();
        oai_inbound.insert("user-agent", HeaderValue::from_static("codex-cli/1.0"));
        oai_inbound.insert(
            "authorization",
            HeaderValue::from_static("Bearer zpk_inbound_client"),
        );
        let fed =
            check_federation_headers_for(&shared, &HeaderMap::new(), InferenceProtocol::OpenAiChat)
                .expect("fed ctx");
        let req_bytes = Bytes::from(
            serde_json::to_vec(&json!({
                "model": "peer1/claude-sonnet-4-6",
                "messages": [{"role": "user", "content": "ping"}]
            }))
            .expect("json"),
        );
        let mut tb = TraceBuilder::new_at(shared.instance_id(), "inference", 1_000);
        let (resp, dmeta) = proxy_dispatch(
            Arc::clone(&shared),
            &caller,
            &fed,
            Some("codex"),
            &oai_inbound,
            &req_bytes,
            InferenceProtocol::OpenAiChat,
            "/v1/chat/completions",
            None,
            false,
            Some("peer1/claude-sonnet-4-6"),
            &mut tb,
        )
        .await;
        assert_eq!(resp.status, StatusCode::OK);
        assert!(dmeta.translated);
        assert_eq!(dmeta.upstream_protocol.as_deref(), Some("anthropic"));

        let peer_ant_hdrs = captured_anthropic
            .lock()
            .expect("lock")
            .clone()
            .expect("peer received anthropic request");
        assert_eq!(
            peer_ant_hdrs
                .get("anthropic-version")
                .and_then(|v| v.to_str().ok()),
            Some("2023-06-01"),
            "must forward anthropic-version produced by translate-request"
        );
        assert_eq!(
            peer_ant_hdrs
                .get("user-agent")
                .and_then(|v| v.to_str().ok()),
            Some("codex-cli/1.0")
        );
        assert_eq!(
            peer_ant_hdrs
                .get("authorization")
                .and_then(|v| v.to_str().ok()),
            Some("Bearer zpk_peer_secret")
        );
        assert_eq!(
            peer_ant_hdrs
                .get(federation_headers::HOPS_REMAINING)
                .and_then(|v| v.to_str().ok()),
            Some("0")
        );

        // 2) `anthropic` -> Peer `openai_chat`: strips inbound `anthropic-version` & `anthropic-beta`
        let mut ant_inbound = HeaderMap::new();
        ant_inbound.insert("user-agent", HeaderValue::from_static("claude-cli/2.1.0"));
        ant_inbound.insert("anthropic-version", HeaderValue::from_static("2023-06-01"));
        ant_inbound.insert(
            "anthropic-beta",
            HeaderValue::from_static("interleaved-thinking-2025-05-14"),
        );
        let fed2 =
            check_federation_headers_for(&shared, &HeaderMap::new(), InferenceProtocol::Anthropic)
                .expect("fed ctx 2");
        let ant_bytes = Bytes::from(
            serde_json::to_vec(&json!({
                "model": "peer1/gpt-5.2",
                "max_tokens": 1024,
                "messages": [{"role": "user", "content": "ping"}]
            }))
            .expect("json"),
        );
        let mut tb2 = TraceBuilder::new_at(shared.instance_id(), "inference", 2_000);
        let (resp2, dmeta2) = proxy_dispatch(
            Arc::clone(&shared),
            &caller,
            &fed2,
            Some("claude-code"),
            &ant_inbound,
            &ant_bytes,
            InferenceProtocol::Anthropic,
            "/v1/messages",
            None,
            false,
            Some("peer1/gpt-5.2"),
            &mut tb2,
        )
        .await;
        server_handle.abort();

        assert_eq!(resp2.status, StatusCode::OK);
        assert!(dmeta2.translated);
        assert_eq!(dmeta2.upstream_protocol.as_deref(), Some("openai_chat"));

        let peer_oai_hdrs = captured_openai
            .lock()
            .expect("lock")
            .clone()
            .expect("peer received openai_chat request");
        assert!(
            peer_oai_hdrs.get("anthropic-version").is_none(),
            "must not leak source anthropic-version stripped by translate-request"
        );
        assert!(
            peer_oai_hdrs.get("anthropic-beta").is_none(),
            "must not leak source anthropic-beta stripped by translate-request"
        );
        assert_eq!(
            peer_oai_hdrs
                .get("user-agent")
                .and_then(|v| v.to_str().ok()),
            Some("claude-cli/2.1.0")
        );
    }

    #[test]
    fn telemetry_passthrough_extracts_served_model_usage_cohere_meta_and_overflow_cleanup() {
        // 1) Embeddings: OpenAI prompt_tokens + total_tokens fallback + >4MiB overflow cleanup
        let mut emb =
            StreamTelemetryTracker::new(InferenceProtocol::Embeddings, false, Instant::now());
        assert_eq!(emb.mode, TelemetryMode::Json);
        emb.feed_at(
            br#"{"object":"list","model":"text-embedding-3-large","data":[{"embedding":[0.1,0.2]}],"usage":{"prompt_tokens":64,"total_tokens":64}}"#,
            110,
        );
        let etel = emb.finish_at(120);
        assert_eq!(etel.served_model.as_deref(), Some("text-embedding-3-large"));
        assert_eq!(etel.input_tokens, Some(64));
        assert_eq!(etel.output_tokens, None);

        let mut emb_total_only =
            StreamTelemetryTracker::new(InferenceProtocol::Embeddings, false, Instant::now());
        emb_total_only.feed_at(
            br#"{"object":"list","model":"voyage-3","data":[],"usage":{"total_tokens":128}}"#,
            90,
        );
        let etel2 = emb_total_only.finish_at(95);
        assert_eq!(etel2.served_model.as_deref(), Some("voyage-3"));
        assert_eq!(etel2.input_tokens, Some(128));
        assert_eq!(etel2.output_tokens, None);

        let mut emb_overflow =
            StreamTelemetryTracker::new(InferenceProtocol::Embeddings, false, Instant::now());
        let big_chunk = vec![b' '; MAX_JSON_TELEMETRY_BYTES + 16];
        emb_overflow.feed_at(&big_chunk, 50);
        assert!(emb_overflow.json_overflow);
        assert!(emb_overflow.json_buf.is_empty());
        let etel_over = emb_overflow.finish_at(60);
        assert_eq!(etel_over.input_tokens, None);

        // 2) SystemOne: input_tokens/output_tokens and total_tokens fallback
        let mut sys1 =
            StreamTelemetryTracker::new(InferenceProtocol::SystemOne, false, Instant::now());
        sys1.feed_at(
            br#"{"model":"jev-v1","answers":[{"id":"q1"}],"usage":{"input_tokens":45,"output_tokens":5}}"#,
            150,
        );
        let stel = sys1.finish_at(160);
        assert_eq!(stel.served_model.as_deref(), Some("jev-v1"));
        assert_eq!(stel.input_tokens, Some(45));
        assert_eq!(stel.output_tokens, Some(5));

        let mut sys1_total =
            StreamTelemetryTracker::new(InferenceProtocol::SystemOne, false, Instant::now());
        sys1_total.feed_at(
            br#"{"model":"jev-v1","answers":[],"usage":{"total_tokens":50}}"#,
            80,
        );
        assert_eq!(sys1_total.finish_at(85).input_tokens, Some(50));

        // 3) Rerank: OpenAI usage and Cohere meta.tokens.{input_tokens, output_tokens}
        let mut rr_oai =
            StreamTelemetryTracker::new(InferenceProtocol::Rerank, false, Instant::now());
        rr_oai.feed_at(
            br#"{"model":"jina-reranker-v2","results":[{"index":0,"relevance_score":0.95}],"usage":{"prompt_tokens":310,"total_tokens":310}}"#,
            70,
        );
        let rrtel1 = rr_oai.finish_at(75);
        assert_eq!(rrtel1.served_model.as_deref(), Some("jina-reranker-v2"));
        assert_eq!(rrtel1.input_tokens, Some(310));
        assert_eq!(rrtel1.output_tokens, None);

        let mut rr_cohere =
            StreamTelemetryTracker::new(InferenceProtocol::Rerank, false, Instant::now());
        rr_cohere.feed_at(
            br#"{"id":"rerank-1","model":"rerank-v3.5","results":[{"index":0,"relevance_score":0.99}],"meta":{"tokens":{"input_tokens":420,"output_tokens":12}}}"#,
            90,
        );
        let rrtel2 = rr_cohere.finish_at(100);
        assert_eq!(rrtel2.served_model.as_deref(), Some("rerank-v3.5"));
        assert_eq!(rrtel2.input_tokens, Some(420));
        assert_eq!(rrtel2.output_tokens, Some(12));
    }

    #[tokio::test]
    async fn passthrough_router_ignores_need_prompt_digest_without_reentry() {
        let (_tmp, shared) = make_shared();
        let calls = Arc::new(AtomicUsize::new(0));
        shared
            .bus
            .activate(
                Slot::Router,
                "loop-router",
                Arc::new(LoopingRouter(Arc::clone(&calls))),
            )
            .expect("activate");

        let req = json!({
            "model": "jev-v1",
            "state": {"task": "classify"},
            "questions": [{"id": "q1", "options": ["a", "b"]}]
        });
        let headers = HeaderMap::new();
        for proto in [
            InferenceProtocol::Embeddings,
            InferenceProtocol::Rerank,
            InferenceProtocol::SystemOne,
        ] {
            calls.store(0, Ordering::SeqCst);
            let features = passthrough_route_features(&headers, "k1", "jev-v1");
            let (cands, decision) = resolve_route_candidates(
                &shared,
                &req,
                proto,
                &[],
                "jev-v1",
                None,
                false,
                false,
                1000,
                &features,
            )
            .await;
            assert_eq!(
                calls.load(Ordering::SeqCst),
                1,
                "{proto:?} must ignore need_prompt_digest without re-entering router"
            );
            assert!(cands.is_empty());
            assert!(decision.is_none());
        }
    }

    struct MismatchedProtocolRouter;

    impl SlotHandler for MismatchedProtocolRouter {
        fn invoke<'a>(
            &'a self,
            _ctx: &'a CallContext,
            _method: &'a str,
            _payload: &'a [u8],
        ) -> BoxFuture<'a, Result<Vec<u8>, BusError>> {
            Box::pin(async move {
                Ok(serde_json::to_vec(&json!([{
                    "target": "provider",
                    "plugin": "provider-std",
                    "provider": "openai",
                    "model": "gpt-4o",
                    "protocol": "openai_chat"
                }]))
                .unwrap_or_default())
            })
        }
    }

    #[tokio::test]
    async fn passthrough_external_router_mismatched_candidate_skips_without_protocol_translation() {
        let (_tmp, shared) = make_shared();
        shared
            .bus
            .activate(
                Slot::Router,
                "mismatched-router",
                Arc::new(MismatchedProtocolRouter),
            )
            .expect("activate");
        let caller = Caller {
            key_id: "k1".into(),
            agent: None,
            models: Vec::new(),
            allowed_zones: Vec::new(),
            allowed_envs: Vec::new(),
            profile: None,
        };
        let fed =
            check_federation_headers_for(&shared, &HeaderMap::new(), InferenceProtocol::Embeddings)
                .expect("fed");
        let req_bytes = Bytes::from_static(br#"{"model":"bge-m3","input":"hello"}"#);
        let mut tb = TraceBuilder::new_at(shared.instance_id(), "inference", 1_000);
        let (resp, dmeta) = proxy_dispatch(
            Arc::clone(&shared),
            &caller,
            &fed,
            None,
            &HeaderMap::new(),
            &req_bytes,
            InferenceProtocol::Embeddings,
            "/v1/embeddings",
            None,
            false,
            Some("bge-m3"),
            &mut tb,
        )
        .await;
        assert_eq!(resp.status, StatusCode::NOT_FOUND);
        assert!(!dmeta.translated);
        let proto_status = shared.protocol.status(&shared).await;
        assert_eq!(proto_status.translations_ok, 0);
        assert_eq!(proto_status.translations_failed, 0);
        assert_eq!(tb.trace.hops.len(), 1);
        assert_eq!(tb.trace.hops[0].outcome, "skipped");
    }

    fn post_json_body(req: reqwest::RequestBuilder, payload: &Value) -> reqwest::RequestBuilder {
        req.header("content-type", "application/json")
            .body(serde_json::to_vec(payload).expect("serialize json"))
    }

    async fn read_resp_json<T: serde::de::DeserializeOwned>(resp: reqwest::Response) -> T {
        let bytes = resp.bytes().await.expect("resp bytes");
        serde_json::from_slice(&bytes).expect("parse resp json")
    }

    #[tokio::test]
    async fn passthrough_http_surface_validation_catalog_isolation_and_zero_copy_peer_forwarding() {
        let (_tmp, shared) = make_shared();
        let api_secret = "zpk_passthrough_test_secret";
        shared
            .mutate_config("test.setup", |cfg| {
                cfg.api_keys.push(zenpie_core::config::ApiKeyRecord {
                    id: "k_test".into(),
                    label: "test".into(),
                    sha256: zenpie_core::crypto::hash_secret(api_secret),
                    created_at: 1_000,
                    agent: Some("codex".into()),
                    models: Vec::new(),
                    allowed_zones: Vec::new(),
                    allowed_envs: Vec::new(),
                    profile: None,
                });
                cfg.model_policy
                    .per_agent_reasoning_effort
                    .insert("codex".into(), "high".into());
                cfg.model_policy
                    .per_agent_reasoning_effort
                    .insert("*".into(), "high".into());
                cfg.router = zenpie_core::router::RouterConfig::from_legacy_value(&json!({
                    "default_route": "claude-chat",
                    "aliases": {
                        "embed-alias": "peer1/peer-embed"
                    },
                    "routes": [
                        {
                            "name": "claude-chat",
                            "candidates": [{
                                "plugin": "provider-std",
                                "provider": "anthropic",
                                "model": "claude-sonnet-4-6",
                                "protocol": "anthropic"
                            }]
                        },
                        {
                            "name": "local-embed",
                            "candidates": [{
                                "plugin": "provider-std",
                                "provider": "openai",
                                "model": "text-embedding-3-large",
                                "protocols": ["embeddings"]
                            }]
                        },
                        {
                            "name": "local-rerank",
                            "candidates": [{
                                "plugin": "provider-std",
                                "provider": "cohere",
                                "model": "rerank-v3.5",
                                "protocols": ["rerank"]
                            }]
                        },
                        {
                            "name": "local-jev",
                            "candidates": [{
                                "plugin": "provider-std",
                                "provider": "jev",
                                "model": "jev-v1",
                                "protocols": ["systemone"]
                            }]
                        },
                        {
                            "name": "same-name-embed",
                            "candidates": [{
                                "target": "peer",
                                "peer_id": "peer1",
                                "model": "same-name-embed"
                            }]
                        }
                    ]
                }));
                cfg.sync_router_legacy_mirror();
                Ok(())
            })
            .expect("mutate_config");

        let captured_embed_bodies: Arc<std::sync::Mutex<Vec<(HeaderMap, Bytes)>>> =
            Arc::new(std::sync::Mutex::new(Vec::new()));
        let captured_embed_route = Arc::clone(&captured_embed_bodies);
        let peer_chat_hits = Arc::new(AtomicUsize::new(0));
        let peer_chat_hits_route = Arc::clone(&peer_chat_hits);

        let peer_app = Router::new()
            .route(
                paths::FEDERATION_CATALOG,
                get(|| async {
                    Json(FederationCatalog {
                        protocol_version: FEDERATION_PROTOCOL_VERSION,
                        instance_id: "inst_peer_pass".into(),
                        name: "peer-pass".into(),
                        zone: NetworkZone::Local,
                        env: None,
                        revision: 1,
                        capabilities: vec!["inference".into(), "catalog".into()],
                        models: vec![
                            FederationModel {
                                id: "same-name-embed".into(),
                                protocols: vec!["embeddings".into()],
                                health: "healthy".into(),
                                upstream_summary: None,
                            },
                            FederationModel {
                                id: "peer-embed".into(),
                                protocols: vec!["embeddings".into()],
                                health: "healthy".into(),
                                upstream_summary: None,
                            },
                            FederationModel {
                                id: "peer-rerank".into(),
                                protocols: vec!["rerank".into()],
                                health: "healthy".into(),
                                upstream_summary: None,
                            },
                            FederationModel {
                                id: "peer-jev".into(),
                                protocols: vec!["systemone".into()],
                                health: "healthy".into(),
                                upstream_summary: None,
                            },
                            FederationModel {
                                id: "peer-chat".into(),
                                protocols: vec!["openai_chat".into()],
                                health: "healthy".into(),
                                upstream_summary: None,
                            },
                        ],
                        mcp_tools: Vec::new(),
                    })
                }),
            )
            .route(
                "/v1/embeddings",
                post(move |hdrs: HeaderMap, raw: Bytes| {
                    let captured_embed_route = Arc::clone(&captured_embed_route);
                    let peer_chat_hits_route = Arc::clone(&peer_chat_hits_route);
                    async move {
                        if let Ok(v) = serde_json::from_slice::<Value>(&raw)
                            && v.get("model").and_then(Value::as_str) == Some("peer-chat")
                        {
                            peer_chat_hits_route.fetch_add(1, Ordering::SeqCst);
                        }
                        captured_embed_route.lock().expect("lock").push((hdrs, raw));
                        Json(json!({
                            "object": "list",
                            "model": "peer-embed-served",
                            "data": [{"object": "embedding", "index": 0, "embedding": [0.25, -0.5]}],
                            "usage": {"total_tokens": 33}
                        }))
                    }
                }),
            )
            .route(
                "/v1/rerank",
                post(|| async {
                    Json(json!({
                        "model": "peer-rerank-served",
                        "results": [{"index": 0, "relevance_score": 0.91}],
                        "meta": {"tokens": {"input_tokens": 77}}
                    }))
                }),
            )
            .route(
                "/v1/systemone",
                post(|| async {
                    Json(json!({
                        "model": "peer-jev-served",
                        "answers": [{"id": "q1", "choice": "A"}],
                        "usage": {"prompt_tokens": 19}
                    }))
                }),
            );

        let peer_listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind peer");
        let peer_addr = peer_listener.local_addr().expect("peer addr");
        let peer_task = tokio::spawn(async move {
            let _ = axum::serve(peer_listener, peer_app).await;
        });

        shared
            .add_peer(zenpie_api::AddPeerRequest {
                id: "peer1".into(),
                name: "Peer 1".into(),
                zone: Some(NetworkZone::Local),
                env: None,
                inference_url: format!("http://{peer_addr}"),
                admin_url: None,
                api_key: "zpk_peer_key".into(),
                proxy: Some("direct".into()),
                extra_roots: Vec::new(),
                allow_insecure_http: true,
                enabled: true,
            })
            .await
            .expect("add_peer");

        let inf_listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind inf");
        let inf_addr = inf_listener.local_addr().expect("inf addr");
        let inf_app = router(Arc::clone(&shared));
        let inf_task = tokio::spawn(async move {
            let _ = axum::serve(inf_listener, inf_app).await;
        });
        let base = format!("http://{inf_addr}");
        let client = zenpie_core::net::http_client(&zenpie_core::net::NetConfig {
            no_proxy: true,
            ..zenpie_core::net::NetConfig::default()
        })
        .expect("http client");

        // 1) Unauthorized returns 401 OpenAI error envelope
        let unauth = client
            .post(format!("{base}/v1/embeddings"))
            .body(r#"{"model":"same-name-embed","input":"hi"}"#)
            .send()
            .await
            .expect("unauth");
        assert_eq!(unauth.status(), 401);
        let unauth_json: Value = read_resp_json(unauth).await;
        assert_eq!(unauth_json["error"]["code"], "unauthorized");
        assert_eq!(unauth_json["error"]["type"], "unauthorized");

        // 2) Non-object / missing / empty `model` returns 400 invalid_request across all 3 endpoints
        for ep in ["/v1/embeddings", "/v1/rerank", "/v1/systemone"] {
            for bad_body in [
                "not-json",
                "[1,2,3]",
                r#"{"input":"missing model"}"#,
                r#"{"model":"   ","input":"blank"}"#,
                r#"{"model":123,"input":"numeric"}"#,
            ] {
                let r = client
                    .post(format!("{base}{ep}"))
                    .header("x-api-key", api_secret)
                    .header("content-type", "application/json")
                    .body(bad_body)
                    .send()
                    .await
                    .expect("bad req");
                assert_eq!(r.status(), 400, "{ep} with `{bad_body}` should return 400");
                let err_v: Value = read_resp_json(r).await;
                assert_eq!(err_v["error"]["code"], "invalid_request");
            }
        }

        // 3) Cross-protocol & default_route isolation:
        //    - passthrough endpoint -> chat model or unknown model => 404 model_not_found
        //    - passthrough endpoint -> peer chat-only model => 404 model_not_found (peer never hit)
        //    - chat endpoint -> pure passthrough model => 404 model_not_found
        for target_model in ["claude-chat", "unregistered-model", "peer1/peer-chat"] {
            let r = post_json_body(
                client
                    .post(format!("{base}/v1/embeddings"))
                    .header("authorization", format!("Bearer {api_secret}")),
                &json!({"model": target_model, "input": "hello"}),
            )
            .send()
            .await
            .expect("send");
            assert_eq!(
                r.status(),
                404,
                "/v1/embeddings to `{target_model}` must 404"
            );
            let err_v: Value = read_resp_json(r).await;
            assert_eq!(err_v["error"]["code"], "model_not_found");
        }
        assert_eq!(
            peer_chat_hits.load(Ordering::SeqCst),
            0,
            "FederationCatalog protocol gate must skip peer-chat without hitting peer"
        );

        for pure_pass_model in [
            "local-embed",
            "local-rerank",
            "local-jev",
            "peer1/peer-embed",
        ] {
            let chat_to_pass = post_json_body(
                client
                    .post(format!("{base}/v1/chat/completions"))
                    .header("authorization", format!("Bearer {api_secret}")),
                &json!({
                    "model": pure_pass_model,
                    "messages": [{"role": "user", "content": "hi"}]
                }),
            )
            .send()
            .await
            .expect("chat to passthrough");
            assert_eq!(
                chat_to_pass.status(),
                404,
                "/v1/chat/completions to pure passthrough `{pure_pass_model}` must 404 even when default_route is set"
            );
            let err_v: Value = read_resp_json(chat_to_pass).await;
            assert_eq!(err_v["error"]["code"], "model_not_found");
        }

        // 4) Zero-reserialization fast path (`eff_model == model`) & model-only rewrite (`eff_model != model`)
        let raw_exact = Bytes::from_static(
            b"{  \"model\" : \"same-name-embed\" , \"input\" : [\"alpha\"] , \"dimensions\" : 1024 , \"precision_probe\" : 1.0000000000000002e-5  }",
        );
        let ok_same = client
            .post(format!("{base}/v1/embeddings"))
            .header("authorization", format!("Bearer {api_secret}"))
            .header("content-type", "application/json")
            .body(raw_exact.clone())
            .send()
            .await
            .expect("same-name-embed");
        assert_eq!(ok_same.status(), 200);

        let ok_alias = post_json_body(
            client
                .post(format!("{base}/v1/embeddings"))
                .header("x-api-key", api_secret),
            &json!({
                "model": "embed-alias",
                "input": "hello world",
                "dimensions": 512,
                "encoding_format": "float"
            }),
        )
        .send()
        .await
        .expect("embed-alias");
        assert_eq!(ok_alias.status(), 200);

        let ok_rerank = post_json_body(
            client
                .post(format!("{base}/v1/rerank"))
                .header("authorization", format!("Bearer {api_secret}")),
            &json!({
                "model": "peer1/peer-rerank",
                "query": "rust wasm",
                "documents": ["doc a", "doc b"],
                "top_n": 1
            }),
        )
        .send()
        .await
        .expect("rerank");
        assert_eq!(ok_rerank.status(), 200);

        let ok_sys1 = post_json_body(
            client
                .post(format!("{base}/v1/systemone"))
                .header("authorization", format!("Bearer {api_secret}")),
            &json!({
                "model": "peer1/peer-jev",
                "state": {"ctx": 1},
                "questions": [{"id": "q1"}]
            }),
        )
        .send()
        .await
        .expect("systemone");
        assert_eq!(ok_sys1.status(), 200);

        {
            let captured = captured_embed_bodies.lock().expect("lock");
            assert_eq!(captured.len(), 2);
            // Fast path: byte-for-byte identical (preserves custom whitespace & float representation, zero reasoning_effort)
            assert_eq!(captured[0].1, raw_exact);
            assert_eq!(
                captured[0]
                    .0
                    .get(federation_headers::HOPS_REMAINING)
                    .and_then(|v| v.to_str().ok()),
                Some("0")
            );
            // Alias rewrite path: mutates ONLY top-level `model`, no `reasoning_effort` injected
            let rewritten: Value = serde_json::from_slice(&captured[1].1).expect("json");
            assert_eq!(rewritten["model"], "peer-embed");
            assert_eq!(rewritten["dimensions"], 512);
            assert_eq!(rewritten["encoding_format"], "float");
            assert!(rewritten.get("reasoning_effort").is_none());
            assert!(rewritten.get("thinking").is_none());
        }

        // 5) GET /v1/models, GET /v1beta/models, and GET /v1/federation/catalog
        let v1_models: Value = read_resp_json(
            client
                .get(format!("{base}/v1/models"))
                .header("authorization", format!("Bearer {api_secret}"))
                .send()
                .await
                .expect("/v1/models"),
        )
        .await;
        let data = v1_models["data"].as_array().expect("data array");
        let by_id: BTreeMap<&str, &Value> = data
            .iter()
            .filter_map(|m| Some((m.get("id")?.as_str()?, m)))
            .collect();
        assert_eq!(by_id["claude-chat"]["protocols"], json!(["anthropic"]));
        assert_eq!(by_id["claude-chat"]["translated"], json!(true));
        for (id, expected_proto) in [
            ("local-embed", "embeddings"),
            ("local-rerank", "rerank"),
            ("local-jev", "systemone"),
            ("peer1/peer-embed", "embeddings"),
            ("peer1/peer-rerank", "rerank"),
            ("peer1/peer-jev", "systemone"),
        ] {
            assert_eq!(
                by_id[id]["protocols"],
                json!([expected_proto]),
                "model {id}"
            );
            assert!(
                by_id[id].get("translated").is_none(),
                "pure passthrough model `{id}` must never be marked translated: true"
            );
        }

        let gemini_list: Value = read_resp_json(
            client
                .get(format!("{base}/v1beta/models"))
                .header("x-goog-api-key", api_secret)
                .send()
                .await
                .expect("/v1beta/models"),
        )
        .await;
        let gem_ids: Vec<&str> = gemini_list["models"]
            .as_array()
            .expect("models")
            .iter()
            .filter_map(|m| m.get("baseModelId").and_then(Value::as_str))
            .collect();
        assert!(gem_ids.contains(&"claude-chat"));
        assert!(gem_ids.contains(&"peer1/peer-chat"));
        for forbidden in [
            "local-embed",
            "local-rerank",
            "local-jev",
            "peer1/peer-embed",
            "peer1/peer-rerank",
            "peer1/peer-jev",
        ] {
            assert!(
                !gem_ids.contains(&forbidden),
                "GET /v1beta/models must exclude pure passthrough model `{forbidden}`"
            );
        }

        let fed_cat: FederationCatalog = read_resp_json(
            client
                .get(format!("{base}{}", paths::FEDERATION_CATALOG))
                .header("authorization", format!("Bearer {api_secret}"))
                .send()
                .await
                .expect("federation catalog"),
        )
        .await;
        let cat_by_id: BTreeMap<&str, &[String]> = fed_cat
            .models
            .iter()
            .map(|m| (m.id.as_str(), m.protocols.as_slice()))
            .collect();
        assert_eq!(cat_by_id["local-embed"], &["embeddings".to_string()]);
        assert_eq!(cat_by_id["local-rerank"], &["rerank".to_string()]);
        assert_eq!(cat_by_id["local-jev"], &["systemone".to_string()]);

        inf_task.abort();
        peer_task.abort();
    }

    #[test]
    fn web_search_policy_and_gemini_function_gates_match_spec() {
        use zenpie_api::ModelWebSearchCapability;
        use zenpie_core::config::WebSearchMode;

        let cap_anth = ModelWebSearchCapability {
            protocols: vec!["anthropic".into(), "openai_responses".into()],
            with_function_tools: true,
            quirks: vec!["deepseek_native_web_tools".into()],
        };
        let cap_gm = ModelWebSearchCapability {
            protocols: vec!["gemini".into()],
            with_function_tools: false,
            quirks: Vec::new(),
        };
        let no_fn = web_search::InboundWebSearchInfo {
            max_uses: Some(3),
            allowed_domains: Vec::new(),
            blocked_domains: Vec::new(),
            has_function_tools: false,
        };
        let with_fn = web_search::InboundWebSearchInfo {
            has_function_tools: true,
            ..no_fn.clone()
        };

        // Native capable + Auto -> Native with quirks
        assert_eq!(
            web_search::resolve_web_search_action(
                WebSearchMode::Auto,
                "anthropic",
                "deepseek-v4.1-flash",
                Some(&cap_anth),
                &with_fn,
                true,
            ),
            web_search::ResolvedWebSearchAction::Native(vec!["deepseek_native_web_tools".into()])
        );
        // Gemini with function tools MUST emulate in Auto (never mix googleSearch + functionDeclarations!)
        assert_eq!(
            web_search::resolve_web_search_action(
                WebSearchMode::Auto,
                "gemini",
                "gemini-2.5-pro",
                Some(&cap_gm),
                &with_fn,
                true,
            ),
            web_search::ResolvedWebSearchAction::Emulate
        );
        // Gemini without function tools + non-image -> Native
        assert_eq!(
            web_search::resolve_web_search_action(
                WebSearchMode::Auto,
                "gemini",
                "gemini-2.5-pro",
                Some(&cap_gm),
                &no_fn,
                true,
            ),
            web_search::ResolvedWebSearchAction::Native(Vec::new())
        );
        // Gemini image model -> MUST NOT use native googleSearch -> Emulate
        assert_eq!(
            web_search::resolve_web_search_action(
                WebSearchMode::Auto,
                "gemini",
                "gemini-2.5-flash-image",
                Some(&cap_gm),
                &no_fn,
                true,
            ),
            web_search::ResolvedWebSearchAction::Emulate
        );
        // Unsupported model + Auto + Slot::Mcp inactive (can_emulate=false) -> graceful Strip
        assert_eq!(
            web_search::resolve_web_search_action(
                WebSearchMode::Auto,
                "anthropic",
                "minimax-m2.7",
                None,
                &with_fn,
                false,
            ),
            web_search::ResolvedWebSearchAction::Strip
        );
        // NativeOnly on unsupported model -> graceful Strip (never 400 upstream)
        assert_eq!(
            web_search::resolve_web_search_action(
                WebSearchMode::NativeOnly,
                "anthropic",
                "minimax-m2.7",
                None,
                &with_fn,
                true,
            ),
            web_search::ResolvedWebSearchAction::Strip
        );
        // Off -> always Strip
        assert_eq!(
            web_search::resolve_web_search_action(
                WebSearchMode::Off,
                "anthropic",
                "claude-sonnet-4-6",
                Some(&cap_anth),
                &no_fn,
                true,
            ),
            web_search::ResolvedWebSearchAction::Strip
        );
        // Emulate overrides native when Slot::Mcp is active
        assert_eq!(
            web_search::resolve_web_search_action(
                WebSearchMode::Emulate,
                "anthropic",
                "claude-sonnet-4-6",
                Some(&cap_anth),
                &no_fn,
                true,
            ),
            web_search::ResolvedWebSearchAction::Emulate
        );
    }

    #[test]
    fn web_search_history_sanitization_standin_collision_and_telemetry() {
        // 1. Pre-scan & same-protocol history sanitization
        let mut anth = json!({
            "model": "claude-sonnet-4-6",
            "max_tokens": 128,
            "messages": [
                {"role": "user", "content": "hi"},
                {"role": "assistant", "content": [
                    {"type": "server_tool_use", "id": "srvtoolu_zp_1234", "name": "web_search", "input": {"query": "q"}},
                    {"type": "web_search_tool_result", "tool_use_id": "srvtoolu_zp_1234", "content": []},
                    {"type": "text", "text": "ans", "citations": [
                        {"type": "web_search_result_location", "url": "https://x.test", "encrypted_index": "", "cited_text": "x"}
                    ]}
                ]}
            ],
            "tools": [
                {"type": "web_search_20250305", "name": "web_search"},
                {"name": "web_search", "input_schema": {"type": "object", "properties": {}}}
            ]
        });
        let raw = serde_json::to_vec(&anth).expect("json");
        assert!(web_search::body_mentions_web_search(&raw));
        assert!(web_search::body_mentions_synthetic_search(&raw));
        assert!(web_search::sanitize_synthetic_search_history(
            InferenceProtocol::Anthropic,
            &mut anth
        ));
        let blocks = anth["messages"][1]["content"].as_array().expect("blocks");
        assert_eq!(blocks.len(), 1);
        assert!(blocks[0].get("citations").is_none());

        // 2. Stand-in collision fallback (`zenpie_web_search`)
        let inb = web_search::extract_inbound_web_search(InferenceProtocol::Anthropic, &anth)
            .expect("inbound ws");
        let standin = web_search::inject_target_standin_tool("anthropic", &mut anth, &inb);
        assert_eq!(standin, "zenpie_web_search");
        assert!(
            anth["tools"]
                .as_array()
                .expect("tools")
                .iter()
                .any(|t| t["name"] == "zenpie_web_search")
        );

        // 3. Emulated SSE emitter emits Anthropic server_tool_use + web_search_tool_result + citations + "\n\n"
        let mut emitter = web_search::EmulatedClientEmitter::new(
            InferenceProtocol::Anthropic,
            "claude-sonnet-4-6".into(),
            "req_ws",
        );
        let mut frames = Vec::new();
        emitter.push_text("Looking it up.", &mut frames);
        emitter.push_web_search(
            "srvtoolu_zp_0001".into(),
            "zenpie".into(),
            vec![web_search::SearchHit {
                title: "ZenPie".into(),
                url: "https://zenpie.dev/docs".into(),
                snippet: "docs".into(),
                page_age: None,
            }],
            None,
            &mut frames,
        );
        emitter.push_text("See https://zenpie.dev/docs for details.\n", &mut frames);
        let sse_text: String = frames
            .iter()
            .map(|f| String::from_utf8_lossy(f).into_owned())
            .collect();
        assert!(sse_text.contains("\"server_tool_use\""), "{sse_text}");
        assert!(
            sse_text.contains("\"web_search_tool_result\""),
            "{sse_text}"
        );
        assert!(sse_text.contains("\"citations_delta\""), "{sse_text}");
        assert!(sse_text.contains("\"text\":\"\\n\\n\""), "{sse_text}");
        assert!(
            sse_text.contains("See https://zenpie.dev/docs for details."),
            "{sse_text}"
        );

        // 4. StreamTelemetryTracker counts web_search_requests + TTFT on server_tool_use
        let mut tracker =
            StreamTelemetryTracker::new(InferenceProtocol::Anthropic, true, Instant::now());
        let first = tracker.feed_at(
            b"data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"server_tool_use\",\"id\":\"srvtoolu_1\",\"name\":\"web_search\",\"input\":{}}}\n",
            12,
        );
        assert!(first, "server_tool_use should register TTFT");
        tracker.feed_at(
            b"data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":20,\"server_tool_use\":{\"web_search_requests\":2}}}\n",
            50,
        );
        let tel = tracker.finish_at(60);
        assert_eq!(tel.ttft_ms, Some(12));
        assert_eq!(tel.web_search_requests, Some(2));
    }
}
