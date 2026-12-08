//! 推理面（`127.0.0.1:3625`）：`/v1/*` 模型代理与 `/mcp` 聚合（§6、§1.2）。
//!
//! **模型代理**：API Key 鉴权（可绑定 Agent 与模型白名单）→ `router.select-candidates` 给出候选
//! → 依次调用 `provider.call`，`429` / `5xx` / 超时 / 额度耗尽时跨源回退到下一个候选（单源多 Key
//! 冷却由 provider 插件经宿主 KeyPool 回报完成）→ 上游响应体以 `BodyHandle` 直通流式转发。
//! 同协议直通：`/v1/chat/completions`（OpenAI 兼容）与 `/v1/messages`（Anthropic）各自路由到声明了该协议的候选。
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
use axum::extract::{DefaultBodyLimit, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::Engine as _;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::time::Instant;
use zenpie_api::{
    FEDERATION_PROTOCOL_VERSION, FederationCatalog, FederationMcpTool, FederationModel,
    NetworkZone, PeerHealth, PipelineSurface, TraceHop, federation_headers, paths,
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
    scope_violation_response,
};
use super::trace::{TraceBuilder, hop};

/// 单次模型请求的宿主侧总预算。
const REQUEST_BUDGET: Duration = Duration::from_secs(600);
/// 控制面（路由、目录、工具调用）预算。
const CONTROL_BUDGET: Duration = Duration::from_secs(60);

pub(crate) fn router(shared: Arc<Shared>) -> Router {
    Router::new()
        .route("/healthz", get(|| async { Json(json!({"ok": true})) }))
        .route("/v1/models", get(models))
        .route(paths::FEDERATION_CATALOG, get(federation_catalog))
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

fn check_federation_headers(
    s: &Shared,
    headers: &HeaderMap,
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
        return Err(error(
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

fn attach_request_id(mut resp: Response, request_id: &str) -> Response {
    if let Ok(v) = HeaderValue::from_str(request_id) {
        resp.headers_mut()
            .insert(HeaderName::from_static(federation_headers::REQUEST_ID), v);
    }
    resp
}

fn error(status: StatusCode, code: &str, message: impl Into<String>) -> Response {
    (
        status,
        Json(json!({"error": {"type": code, "code": code, "message": message.into()}})),
    )
        .into_response()
}

fn pipeline_error(status: StatusCode, code: &str, message: impl Into<String>) -> PipelineResponse {
    let body = serde_json::to_vec(
        &json!({"error": {"type": code, "code": code, "message": message.into()}}),
    )
    .unwrap_or_default();
    let mut headers = HeaderMap::new();
    headers.insert("content-type", HeaderValue::from_static("application/json"));
    PipelineResponse::from_bytes(status, headers, Bytes::from(body))
}

fn presented_api_key(headers: &HeaderMap) -> Option<&str> {
    headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .or_else(|| headers.get("x-api-key").and_then(|v| v.to_str().ok()))
        .map(str::trim)
        .filter(|s| !s.is_empty())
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
        .ok_or_else(|| error(StatusCode::UNAUTHORIZED, "unauthorized", "API Key 无效"))
}

fn default_target() -> String {
    "provider".into()
}

fn deserialize_null_string<'de, D>(deserializer: D) -> Result<String, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(<Option<String> as serde::Deserialize>::deserialize(deserializer)?.unwrap_or_default())
}

/// router 返回的一个候选（支持本机 `provider` 与单跳 `peer`，08 规范 §4.2）。
///
/// 同时兼容新版 `target = "peer"` 字段以及 `router-core v0.1.x` 的
/// `plugin = "peer", provider = "<peer_id>"` 紧凑透传写法。
#[derive(Debug, Clone, serde::Deserialize)]
struct RouteCandidate {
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

/// 收集本节点自有模型 ID（不含任何 Peer 模型，用于 `/v1/models` 与 `/v1/federation/catalog`）。
async fn local_model_ids(s: &Shared, caller: &Caller, agent: Option<&str>) -> Vec<String> {
    match ask_router(s, json!({"op": "list-models", "agent": agent})).await {
        Ok(Value::Array(items)) => items
            .iter()
            .filter_map(|m| m.get("id").and_then(Value::as_str).or_else(|| m.as_str()))
            .filter(|id| caller.models.is_empty() || caller.models.iter().any(|m| m == id))
            .map(str::to_string)
            .collect(),
        _ => Vec::new(),
    }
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

    let local_models = local_model_ids(&s, &caller, effective_agent)
        .await
        .into_iter()
        .map(|id| FederationModel {
            id,
            protocols: vec!["openai".into(), "anthropic".into()],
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
    let mut data: Vec<Value> = Vec::new();
    if caller.allows_zone_env(local_zone, cfg.env.as_deref()) {
        for id in local_model_ids(&s, &caller, effective_agent).await {
            data.push(json!({"id": id, "object": "model", "owned_by": "zenpie", "zone": local_zone.as_str()}));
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
                let qualified = format!("{}/{}", peer.id, m.id);
                if !caller.models.is_empty()
                    && !caller
                        .models
                        .iter()
                        .any(|allowed| allowed == &qualified || allowed == &m.id)
                {
                    continue;
                }
                data.push(json!({
                    "id": qualified,
                    "object": "model",
                    "owned_by": format!("peer:{}", peer.id),
                    "zone": pzone.as_str(),
                    "env": peer.env,
                }));
            }
        }
    }
    attach_request_id(
        Json(json!({"object": "list", "data": data})).into_response(),
        &fed.request_id,
    )
}

fn plugin_error_pipeline(e: &PluginError) -> PipelineResponse {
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
    let mut resp = pipeline_error(status, e.code.as_wit(), e.message.clone());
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
    let payload = if candidate.is_peer() {
        json!({"outcome": {
            "target": "peer", "peer_id": candidate.resolved_peer_id(), "model": candidate.model,
            "ok": ok, "detail": detail,
        }})
    } else {
        json!({"outcome": {
            "target": "provider", "plugin": candidate.plugin, "provider": candidate.provider,
            "model": candidate.model, "ok": ok, "detail": detail,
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

/// 模型代理入口：处理请求并为通过鉴权的调用留下一条追踪记录（08 规范 §6.2）。
async fn proxy(
    s: Arc<Shared>,
    headers: HeaderMap,
    body: Bytes,
    protocol: &str,
    path: &str,
) -> Response {
    let mut tb = TraceBuilder::new(s.instance_id(), "inference");
    tb.trace.protocol = Some(protocol.to_string());
    let resp = proxy_inner(Arc::clone(&s), headers, body, protocol, path, &mut tb).await;
    // 未通过鉴权的请求不记录，避免匿名请求冲刷环形缓冲
    if tb.trace.key_id.is_some() {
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
}

async fn proxy_inner(
    s: Arc<Shared>,
    mut headers: HeaderMap,
    mut body: Bytes,
    protocol: &str,
    path: &str,
    tb: &mut TraceBuilder,
) -> Response {
    let caller = match authenticate(&s, &headers) {
        Ok(c) => c,
        Err(r) => return r,
    };
    let req_t0 = Instant::now();
    let presented_key = presented_api_key(&headers).map(str::to_string);
    let extra_secrets: Vec<&str> = presented_key.iter().map(String::as_str).collect();
    tb.trace.key_id = Some(caller.key_id.clone());
    let fed = match check_federation_headers(&s, &headers) {
        Ok(f) => f,
        Err(r) => return r,
    };
    let effective_agent = caller.agent.clone().or_else(|| fed.agent_hint.clone());
    tb.trace.request_id = fed.request_id.clone();
    tb.trace.via = fed.via.clone();
    tb.trace.agent = effective_agent.clone();

    let orig_model = serde_json::from_slice::<Value>(&body)
        .ok()
        .and_then(|v| v.get("model").and_then(Value::as_str).map(str::to_string));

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
                "error_code": format!("http_{status}"),
                "stage": dmeta.target_type,
                "latency_ms": elapsed,
            }),
            &extra_secrets,
        );
    }
    final_resp.into_axum()
}

#[allow(clippy::too_many_arguments)]
async fn proxy_dispatch(
    s: Arc<Shared>,
    caller: &Caller,
    fed: &FederationContext,
    effective_agent: Option<&str>,
    headers: &HeaderMap,
    body: &Bytes,
    protocol: &str,
    path: &str,
    mw_rewrote_request: bool,
    orig_model: Option<&str>,
    tb: &mut TraceBuilder,
) -> (PipelineResponse, DispatchMeta) {
    let cfg_snapshot = s.config();
    let local_zone = NetworkZone::parse_lossy(&cfg_snapshot.zone);
    let default_meta = DispatchMeta {
        target_type: "provider",
        target_id: None,
        zone: local_zone.as_str().to_string(),
        cross_zone_fallback: false,
    };

    let mut request: Value = match serde_json::from_slice(body) {
        Ok(v @ Value::Object(_)) => v,
        _ => {
            return (
                pipeline_error(
                    StatusCode::BAD_REQUEST,
                    "invalid_request",
                    "请求体必须是 JSON 对象",
                ),
                default_meta,
            );
        }
    };
    let model = request
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    tb.trace.model = Some(model.clone()).filter(|m| !m.is_empty());
    if !caller.models.is_empty() && !caller.models.iter().any(|m| m == &model) {
        let code = if mw_rewrote_request && orig_model != Some(model.as_str()) {
            "scope_violation"
        } else {
            "model_not_allowed"
        };
        return (
            pipeline_error(
                StatusCode::FORBIDDEN,
                code,
                format!("该 API Key 不允许使用模型 {model}"),
            ),
            default_meta,
        );
    }
    // 中间件改写为越界安全域的 Peer 模型时，立即以 scope_violation 拦截（12 规范 §3.5）
    if mw_rewrote_request
        && orig_model != Some(model.as_str())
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
    let stream = request
        .get("stream")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    tracing::debug!(key = %caller.key_id, agent = ?effective_agent, %model, %protocol, req_id = %fed.request_id, "模型请求");

    // 优先查本机 router；若未命中（或未装 router）且 model 形如 `<peer_id>/<remote_model>`，直通该对等节点
    let route_ctx = json!({"op": "route", "model": model, "protocol": protocol, "agent": effective_agent, "stream": stream});
    let mut candidates: Vec<RouteCandidate> = match ask_router(&s, route_ctx).await {
        Ok(v) => serde_json::from_value(v).unwrap_or_default(),
        Err(_) => Vec::new(),
    };
    if candidates.is_empty()
        && let Some((peer_id, remote_model)) = model.split_once('/')
        && cfg_snapshot.peers.iter().any(|p| p.id == peer_id)
    {
        candidates.push(RouteCandidate {
            target: "peer".into(),
            plugin: String::new(),
            provider: String::new(),
            peer_id: Some(peer_id.to_string()),
            model: Some(remote_model.to_string()),
            pool: None,
            allow_cross_zone_fallback: false,
        });
    }
    if candidates.is_empty() {
        return (
            pipeline_error(
                StatusCode::NOT_FOUND,
                "model_not_found",
                format!("没有可用路由：{model}"),
            ),
            default_meta,
        );
    }
    // 透传白名单头 + 中间件注入的非敏感非联邦自定义业务头（如 x-mw-*）
    let mut forward: Vec<Value> = FORWARD_HEADERS
        .iter()
        .filter_map(|name| {
            headers
                .get(*name)
                .map(|v| json!({"name": name, "value": b64(v.as_bytes())}))
        })
        .collect();
    for (k, v) in headers {
        let ks = k.as_str();
        if ks.starts_with("x-")
            && !ks.starts_with("x-zenpie-")
            && !ks.eq_ignore_ascii_case("x-api-key")
            && !FORWARD_HEADERS.iter().any(|f| f.eq_ignore_ascii_case(ks))
        {
            forward.push(json!({"name": ks, "value": b64(v.as_bytes())}));
        }
    }

    let ctx = CallContext::host().with_budget(fed.budget);
    let mut last: Option<PipelineResponse> = None;
    let total = candidates.len();
    let mut attempted_private_zone = false;
    let mut exhausted_peers: BTreeSet<String> = BTreeSet::new();

    for (i, candidate) in candidates.iter().enumerate() {
        let has_next = i + 1 < total;
        if candidate.is_peer() {
            // 单跳非传递硬门禁（08 规范 §3.1）：收到 X-Zenpie-Hops-Remaining: 0 严禁再次转发给其他 Peer
            if fed.no_peer_forward {
                return (
                    pipeline_error(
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
                last = Some(pipeline_error(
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
                tb.hop(peer_hop(
                    peer_id,
                    cand_model,
                    "failed",
                    Some("对等节点不存在".into()),
                ));
                last = Some(pipeline_error(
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
                last = Some(pipeline_error(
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
                    pipeline_error(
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
                    },
                );
            }
            let crossing_zone = attempted_private_zone && peer_zone == NetworkZone::External;
            let is_private_peer = matches!(peer_zone, NetworkZone::Local | NetworkZone::Intranet);
            let rt = s.peers.runtime(peer_id);
            // 0 ms 快速失败（08 规范 §4.5）：已判定 Unreachable 或已停用的 Peer 绝不白等 TCP 超时
            if !rec.enabled || rt.health == PeerHealth::Unreachable {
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
                last = Some(pipeline_error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "peer_unreachable",
                    format!(
                        "节点 `{peer_id}`（{}）当前不可达",
                        rec.env.as_deref().unwrap_or(peer_zone.label())
                    ),
                ));
                continue;
            }
            let mut peer_req = request.clone();
            if let Some(m) = &candidate.model {
                peer_req["model"] = Value::String(m.clone());
            }
            let client = match build_peer_http(&cfg_snapshot.net, &rec) {
                Ok(c) => c,
                Err(e) => {
                    if is_private_peer {
                        attempted_private_zone = true;
                    }
                    tb.hop(peer_hop(peer_id, cand_model, "failed", Some(e.to_string())));
                    last = Some(pipeline_error(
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
            let target_url = format!("{}{path}", rec.inference_url.trim_end_matches('/'));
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
            for name in FORWARD_HEADERS {
                if *name != "content-type"
                    && let Some(val) = headers.get(*name)
                    && let Ok(vs) = val.to_str()
                {
                    builder = builder.header(*name, vs);
                }
            }
            if crossing_zone {
                // 用户显式放行的跨安全域回退：日志与追踪里都要明确标注（08 规范 §4.3）
                tb.trace.cross_zone_fallback = true;
                tracing::warn!(peer = %peer_id, req_id = %fed.request_id, "触发跨安全域回退：本机/内网候选失败后转发到远端节点");
            }
            let t0 = Instant::now();
            match builder
                .body(serde_json::to_vec(&peer_req).unwrap_or_default())
                .send()
                .await
            {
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
                            ..peer_hop(peer_id, cand_model, "failed", None)
                        });
                        report_outcome(
                            &s,
                            candidate,
                            false,
                            &format!("peer status {}", status.as_u16()),
                        )
                        .await;
                        continue;
                    }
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
                    report_outcome(
                        &s,
                        candidate,
                        status.is_success(),
                        &format!("peer {}", status.as_u16()),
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
                    tokio::spawn(async move {
                        while let Some(item) = futures_util::StreamExt::next(&mut byte_stream).await
                        {
                            match item {
                                Ok(chunk) => {
                                    if tx.send(Ok(chunk)).await.is_err() {
                                        return;
                                    }
                                }
                                Err(e) => {
                                    let _ =
                                        tx.send(Err(PluginError::internal(e.to_string()))).await;
                                    return;
                                }
                            }
                        }
                    });
                    return (
                        PipelineResponse {
                            status,
                            headers: out_headers,
                            body: body_stream,
                            hold: Vec::new(),
                        },
                        DispatchMeta {
                            target_type: "peer",
                            target_id: Some(peer_id.to_string()),
                            zone: peer_zone.as_str().to_string(),
                            cross_zone_fallback: crossing_zone,
                        },
                    );
                }
                Err(e) => {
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
                    report_outcome(&s, candidate, false, "peer_unreachable").await;
                    last = Some(pipeline_error(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "peer_unreachable",
                        format!("对等节点 `{peer_id}` 不可达：{e}"),
                    ));
                    continue;
                }
            }
        }

        // 本节点自有 provider 候选
        if !caller.allows_zone_env(local_zone, cfg_snapshot.env.as_deref()) {
            tb.hop(provider_hop(
                candidate,
                "blocked",
                Some(format!("API Key 不允许安全域 {}", local_zone.as_str())),
            ));
            last = Some(pipeline_error(
                StatusCode::FORBIDDEN,
                "zone_not_allowed",
                format!("当前 API Key 不允许访问安全域 {}", local_zone.as_str()),
            ));
            continue;
        }
        let is_private_local = matches!(local_zone, NetworkZone::Local | NetworkZone::Intranet);
        if let Some(upstream_model) = &candidate.model {
            request["model"] = Value::String(upstream_model.clone());
        }
        let plugin = match s.loader.plugin(&candidate.plugin).await {
            Ok(p) => p,
            Err(e) => {
                if is_private_local {
                    attempted_private_zone = true;
                }
                tb.hop(provider_hop(candidate, "failed", Some(e.to_string())));
                last = Some(pipeline_error(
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
        let t0 = Instant::now();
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
                if is_private_local {
                    attempted_private_zone = true;
                }
                tb.hop(TraceHop {
                    latency_ms: ms_since(t0),
                    ..provider_hop(candidate, "failed", Some(e.to_string()))
                });
                report_outcome(&s, candidate, false, &e.to_string()).await;
                last = Some(plugin_error_pipeline(&e.into_plugin_error()));
                continue;
            }
        };
        let resp = match unwrap_result(out.value.clone().unwrap_or(Value::Null)) {
            Ok(r) => r,
            Err(e) => {
                if is_private_local {
                    attempted_private_zone = true;
                }
                tb.hop(TraceHop {
                    latency_ms: ms_since(t0),
                    ..provider_hop(candidate, "failed", Some(e.code.as_wit().to_string()))
                });
                report_outcome(&s, candidate, false, e.code.as_wit()).await;
                let retry = retryable(e.code);
                last = Some(plugin_error_pipeline(&e));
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
            if is_private_local {
                attempted_private_zone = true;
            }
            tb.hop(TraceHop {
                status: Some(status),
                latency_ms: ms_since(t0),
                ..provider_hop(candidate, "failed", None)
            });
            report_outcome(&s, candidate, false, &format!("status {status}")).await;
            continue;
        }
        tb.hop(TraceHop {
            status: Some(status),
            latency_ms: ms_since(t0),
            ..provider_hop(candidate, if status < 400 { "ok" } else { "failed" }, None)
        });
        report_outcome(&s, candidate, status < 400, &format!("status {status}")).await;
        let handle = resp.get("body").and_then(Value::as_u64).unwrap_or(0) as u32;
        let upstream = out.take_body(handle).unwrap_or_else(Body::empty);
        let mut resp_headers = HeaderMap::new();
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
                    resp_headers.append(n, v);
                }
            }
        }
        if status == 429 || status >= 500 {
            resp_headers.insert(
                HeaderName::from_static(federation_headers::EXHAUSTED),
                HeaderValue::from_static("true"),
            );
        }
        return (
            PipelineResponse {
                status: StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_GATEWAY),
                headers: resp_headers,
                body: upstream,
                hold: vec![out],
            },
            DispatchMeta {
                target_type: "provider",
                target_id: Some(format!("{}:{}", candidate.plugin, candidate.provider)),
                zone: local_zone.as_str().to_string(),
                cross_zone_fallback: false,
            },
        );
    }
    let failed = last.unwrap_or_else(|| {
        pipeline_error(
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
    let mut out = Vec::new();
    if s.bus.active(Slot::Mcp).is_some() {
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
        let client = match build_peer_http(&s.config().net, &rec) {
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

    let ctx = CallContext::host().with_budget(CONTROL_BUDGET);
    let payload = json!({"ctx": {"agent": agent}, "tool-id": entry.id, "args": args});
    match s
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
    }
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
