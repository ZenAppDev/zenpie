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

use std::sync::Arc;
use std::time::Duration;

use axum::body::{Body as AxumBody, Bytes};
use axum::extract::{DefaultBodyLimit, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::Engine as _;
use futures_util::TryStreamExt;
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::time::Instant;
use zenpie_api::{
    FEDERATION_PROTOCOL_VERSION, FederationCatalog, FederationMcpTool, FederationModel,
    NetworkZone, PeerHealth, federation_headers, paths,
};
use zenpie_core::crypto::{generate_secret, verify_secret};
use zenpie_decl::LoadMode;
use zenpie_host::Slot;
use zenpie_host::bus::{CallContext, ErrorCode, PluginError};
use zenpie_host::wasm::{Body, unwrap_result};

use super::Shared;
use super::federation::build_peer_http;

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
}

impl Caller {
    fn allows_zone_env(&self, zone: NetworkZone, env: Option<&str>) -> bool {
        if !self.allowed_zones.is_empty()
            && !self
                .allowed_zones
                .iter()
                .any(|z| z.eq_ignore_ascii_case(zone.as_str()))
        {
            return false;
        }
        if !self.allowed_envs.is_empty() {
            let Some(e) = env else {
                return false;
            };
            if !self.allowed_envs.iter().any(|allowed| allowed == e) {
                return false;
            }
        }
        true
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

fn attach_exhausted(mut resp: Response) -> Response {
    resp.headers_mut().insert(
        HeaderName::from_static(federation_headers::EXHAUSTED),
        HeaderValue::from_static("true"),
    );
    resp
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
            allowed_zones: k.allowed_zones.clone(),
            allowed_envs: k.allowed_envs.clone(),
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
            || self
                .pool
                .as_deref()
                .is_some_and(|p| p == "allow_cross_zone_fallback")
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

    let local_tools = match local_mcp_catalog(&s, effective_agent, false).await {
        Ok(entries) => entries
            .into_iter()
            .filter(|e| !e.placeholder)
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
    let fed = match check_federation_headers(&s, &headers) {
        Ok(f) => f,
        Err(r) => return r,
    };
    let effective_agent = caller.agent.clone().or_else(|| fed.agent_hint.clone());
    let mut request: Value = match serde_json::from_slice(&body) {
        Ok(v @ Value::Object(_)) => v,
        _ => {
            return attach_request_id(
                error(
                    StatusCode::BAD_REQUEST,
                    "invalid_request",
                    "请求体必须是 JSON 对象",
                ),
                &fed.request_id,
            );
        }
    };
    let model = request
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    if !caller.models.is_empty() && !caller.models.iter().any(|m| m == &model) {
        return attach_request_id(
            error(
                StatusCode::FORBIDDEN,
                "model_not_allowed",
                format!("该 API Key 不允许使用模型 {model}"),
            ),
            &fed.request_id,
        );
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
        && s.config().peers.iter().any(|p| p.id == peer_id)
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
        return attach_request_id(
            error(
                StatusCode::NOT_FOUND,
                "model_not_found",
                format!("没有可用路由：{model}"),
            ),
            &fed.request_id,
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

    let ctx = CallContext::host().with_budget(fed.budget);
    let mut last: Option<Response> = None;
    let total = candidates.len();
    let cfg_snapshot = s.config();
    let local_zone = NetworkZone::parse_lossy(&cfg_snapshot.zone);
    let mut attempted_private_zone = false;
    let mut exhausted_peers: BTreeSet<String> = BTreeSet::new();

    for (i, candidate) in candidates.iter().enumerate() {
        let has_next = i + 1 < total;
        if candidate.is_peer() {
            // 单跳非传递硬门禁（08 规范 §3.1）：收到 X-Zenpie-Hops-Remaining: 0 严禁再次转发给其他 Peer
            if fed.no_peer_forward {
                return attach_request_id(
                    error(
                        StatusCode::LOOP_DETECTED,
                        "federation_hop_limit",
                        "联邦单跳非传递限制：禁止二次转发至其他对等节点",
                    ),
                    &fed.request_id,
                );
            }
            let Some(peer_id) = candidate.resolved_peer_id() else {
                last = Some(error(
                    StatusCode::BAD_GATEWAY,
                    "invalid_peer_candidate",
                    "路由候选缺少 peer_id",
                ));
                continue;
            };
            if exhausted_peers.contains(peer_id) {
                continue;
            }
            let Ok((rec, secret)) = s.peer_record_and_key(peer_id) else {
                last = Some(error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "peer_unreachable",
                    format!("对等节点 {peer_id} 不存在"),
                ));
                continue;
            };
            let peer_zone = NetworkZone::parse_lossy(&rec.zone);
            if !caller.allows_zone_env(peer_zone, rec.env.as_deref()) {
                last = Some(error(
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
                return attach_request_id(
                    error(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "peer_unreachable",
                        format!(
                            "本地/内网节点不可达，且未开启跨安全域回退，已拦截发往远端节点 `{peer_id}` 的回退请求"
                        ),
                    ),
                    &fed.request_id,
                );
            }
            let is_private_peer = matches!(peer_zone, NetworkZone::Local | NetworkZone::Intranet);
            let rt = s.peers.runtime(peer_id);
            // 0 ms 快速失败（08 规范 §4.5）：已判定 Unreachable 或已停用的 Peer 绝不白等 TCP 超时
            if !rec.enabled || rt.health == PeerHealth::Unreachable {
                if is_private_peer {
                    attempted_private_zone = true;
                }
                last = Some(error(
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
                    last = Some(error(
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
            if let Some(ag) = &effective_agent {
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
                        report_outcome(
                            &s,
                            candidate,
                            false,
                            &format!("peer status {}", status.as_u16()),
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
                    report_outcome(
                        &s,
                        candidate,
                        status.is_success(),
                        &format!("peer {}", status.as_u16()),
                    )
                    .await;
                    let mut out_resp = Response::builder().status(status);
                    for (k, v) in resp.headers() {
                        if DROP_RESPONSE_HEADERS
                            .iter()
                            .any(|d| d.eq_ignore_ascii_case(k.as_str()))
                        {
                            continue;
                        }
                        out_resp = out_resp.header(k.clone(), v.clone());
                    }
                    let stream = resp.bytes_stream().map_err(std::io::Error::other);
                    let built = out_resp
                        .body(AxumBody::from_stream(stream))
                        .unwrap_or_else(|_| {
                            error(StatusCode::BAD_GATEWAY, "bad_upstream", "上游响应头不合法")
                        });
                    return attach_request_id(built, &fed.request_id);
                }
                Err(e) => {
                    if is_private_peer {
                        attempted_private_zone = true;
                    }
                    s.peers.record_outcome(
                        peer_id,
                        PeerHealth::Unreachable,
                        None,
                        Some(format!("转发失败：{e}")),
                    );
                    report_outcome(&s, candidate, false, "peer_unreachable").await;
                    last = Some(error(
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
            last = Some(error(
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
                if is_private_local {
                    attempted_private_zone = true;
                }
                report_outcome(&s, candidate, false, &e.to_string()).await;
                last = Some(plugin_error_response(&e.into_plugin_error()));
                continue;
            }
        };
        let resp = match unwrap_result(out.value.clone().unwrap_or(Value::Null)) {
            Ok(r) => r,
            Err(e) => {
                if is_private_local {
                    attempted_private_zone = true;
                }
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
            if is_private_local {
                attempted_private_zone = true;
            }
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
        if status == 429 || status >= 500 {
            response = response.header(
                HeaderName::from_static(federation_headers::EXHAUSTED),
                HeaderValue::from_static("true"),
            );
        }
        let stream = futures_util::stream::unfold((upstream, out), |(mut body, out)| async move {
            match body.next_chunk().await {
                Some(Ok(chunk)) => Some((Ok::<_, std::io::Error>(chunk), (body, out))),
                Some(Err(e)) => Some((Err(std::io::Error::other(e.message)), (body, out))),
                None => None,
            }
        });
        let built = response
            .body(AxumBody::from_stream(stream))
            .unwrap_or_else(|_| error(StatusCode::BAD_GATEWAY, "bad_upstream", "上游响应头不合法"));
        return attach_request_id(built, &fed.request_id);
    }
    let failed = last.unwrap_or_else(|| {
        error(
            StatusCode::BAD_GATEWAY,
            "all_candidates_failed",
            "全部候选均失败",
        )
    });
    attach_request_id(attach_exhausted(failed), &fed.request_id)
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

/// 仅拉取本节点自有 MCP 工具目录（用于 `/v1/federation/catalog` 与联邦入口聚合）。
async fn local_mcp_catalog(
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
                placeholder: t
                    .get("placeholder")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                peer: None,
            });
        }
    }
    Ok(out)
}

/// 聚合目录：本机自有工具 +（当允许单跳联邦时）各在线 Peer 的自有 MCP 工具，同名自动以 `<peer>__<tool>` 防碰撞。
async fn catalog(
    s: &Shared,
    caller: &Caller,
    agent: Option<&str>,
    include_dynamic: bool,
    include_peers: bool,
) -> Result<Vec<CatalogEntry>, PluginError> {
    let cfg = s.config();
    let local_zone = NetworkZone::parse_lossy(&cfg.zone);
    let mut out = if caller.allows_zone_env(local_zone, cfg.env.as_deref()) {
        local_mcp_catalog(s, agent, include_dynamic).await?
    } else {
        Vec::new()
    };
    if !include_peers {
        return Ok(out);
    }
    let mut used_names: BTreeSet<String> = out.iter().map(|e| e.name.clone()).collect();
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
        for t in &cat.mcp_tools {
            let exposed = if used_names.contains(&t.name) {
                format!("{}__{}", peer.id, t.name)
            } else {
                t.name.clone()
            };
            used_names.insert(exposed.clone());
            out.push(CatalogEntry {
                id: format!("peer:{}:{}", peer.id, t.id),
                name: exposed,
                description: t.description.clone(),
                load_mode: t.suggested_load_mode,
                schema: t
                    .input_schema
                    .clone()
                    .or_else(|| Some(json!({"type": "object"}))),
                placeholder: false,
                peer: Some((peer.id.clone(), t.name.clone())),
            });
        }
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

async fn mcp(State(s): State<Arc<Shared>>, headers: HeaderMap, Json(req): Json<Value>) -> Response {
    let caller = match authenticate(&s, &headers) {
        Ok(c) => c,
        Err(r) => return r,
    };
    let fed = match check_federation_headers(&s, &headers) {
        Ok(f) => f,
        Err(r) => return r,
    };
    let agent = caller.agent.as_deref().or(fed.agent_hint.as_deref());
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
            let entries: Vec<CatalogEntry> =
                match catalog(&s, &caller, agent, true, !fed.no_peer_forward).await {
                    Ok(e) => e.into_iter().filter(|e| !e.placeholder).collect(),
                    Err(e) => {
                        return attach_request_id(
                            rpc_err(&id, -32603, e.to_string()),
                            &fed.request_id,
                        );
                    }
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
                return attach_request_id(
                    rpc_ok(&id, text_result(&json!({"tools": hits}), false)),
                    &fed.request_id,
                );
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
                Some(entry) => rpc_ok(&id, call_tool(&s, &fed, agent, entry, args).await),
                // 不可见与不存在不区分，避免向未授权 Agent 泄露工具是否存在
                None => rpc_err(&id, -32602, format!("未知工具 {target}")),
            }
        }
        other => rpc_err(&id, -32601, format!("不支持的方法 {other}")),
    };
    attach_request_id(resp, &fed.request_id)
}
