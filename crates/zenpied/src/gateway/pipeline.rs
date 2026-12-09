//! 中间件洋葱拦截链与异步只读观察者执行管线（12-middleware-and-observer.md）。
//!
//! - **中间件链（`middleware.*`）**：按 `gateway.json` 中 `pipeline.middlewares` 显式顺序，
//!   请求阶段正序（`M1 → M2 → … → Mk`）、响应阶段逆序（`Mk → … → M2 → M1`）执行；
//!   支持零拷贝透传、`short-circuit` 洋葱对称回溯、`BodyHandle` 流式管道串联、`fail_open` / `fail_closed`
//!   故障隔离以及受保护联邦头 / `EffectiveScope` 越权强拦截。
//! - **观察者总线（`observer.*`）**：独立有界 `mpsc` 队列 + 非阻塞 `try_send`（`drop_newest`）
//!   + 强制宿主凭据脱敏守门 + 独立熔断自愈（5 次连续失败熔断 30s）+ 周期/手动/停机排空 `flush()`。

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, SystemTime};

use axum::body::{Body as AxumBody, Bytes};
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use base64::Engine as _;
use futures_util::StreamExt;
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;
use zenpie_api::{
    MiddlewareErrorPolicy, MiddlewareRuntimeStatus, ObserverCircuitState, ObserverFlushResult,
    ObserverRuntimeStatus, PipelineConfig, PipelineStatus, PipelineSurface, federation_headers,
};
use zenpie_core::config::{
    MAX_OBSERVER_QUEUE_CAPACITY, MiddlewareConfigRecord, ObserverConfigRecord, PipelineConfigRecord,
};
use zenpie_host::Slot;
use zenpie_host::bus::CallContext;
use zenpie_host::wasm::{
    Body, CallOutput, HostKeyPools, KeyPoolRegistry, WasmPlugin, live_body_handles, unwrap_result,
};

use super::{Shared, lock};

/// 中间件严禁伪造或篡改的联邦与安全边界头（12 规范 §3.5）。
pub(crate) const PROTECTED_HEADERS: &[&str] = &[
    federation_headers::VIA,
    federation_headers::HOPS_REMAINING,
    federation_headers::REQUEST_ID,
    federation_headers::DEADLINE_MS,
    federation_headers::AGENT,
];

/// 不向中间件暴露的调用方敏感鉴权头。
const SENSITIVE_REQUEST_HEADERS: &[&str] = &[
    "authorization",
    "x-api-key",
    "x-goog-api-key",
    "x-zenpie-admin-key",
];

/// 响应回传给客户端时需剥离的逐跳头。
const DROP_RESPONSE_HEADERS: &[&str] = &[
    "content-length",
    "transfer-encoding",
    "connection",
    "keep-alive",
    "set-cookie",
];

/// 单次请求/响应头改写总字节数上限（64 KiB，12 规范 §3.5）。
const MAX_HEADER_BYTES: usize = 64 * 1024;
/// 单个中间件 `meta` JSON 上限（64 KiB，12 规范 §3.1）。
const MAX_META_BYTES: usize = 64 * 1024;
/// 中间件改写请求体字节数上限（16 MiB，与 axum 入口一致）。
const MAX_REWRITTEN_REQUEST_BYTES: usize = 16 << 20;

/// 观察者熔断器连续失败阈值（12 规范 §4.1）。
const CIRCUIT_FAILURE_THRESHOLD: u32 = 5;
/// 观察者熔断器冷却时长（30 秒，12 规范 §4.1）。
const CIRCUIT_COOLDOWN_MS: u64 = 30_000;
/// 观察者停用 / 热重载 / 优雅停机排空与最终 `flush()` 预算（5 秒，12 规范 §4.1）。
pub(crate) const OBSERVER_DRAIN_BUDGET: Duration = Duration::from_secs(5);
/// 队列满丢弃告警 SSE 限流间隔（毫秒）。
const DROP_ALERT_INTERVAL_MS: u64 = 2_000;

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

fn b64(v: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(v)
}

fn is_protected_header(name: &str) -> bool {
    PROTECTED_HEADERS
        .iter()
        .any(|h| h.eq_ignore_ascii_case(name))
}

fn is_sensitive_request_header(name: &str) -> bool {
    SENSITIVE_REQUEST_HEADERS
        .iter()
        .any(|h| h.eq_ignore_ascii_case(name))
}

fn header_map_to_wire(headers: &HeaderMap, strip_sensitive: bool) -> Vec<Value> {
    headers
        .iter()
        .filter(|(k, _)| !strip_sensitive || !is_sensitive_request_header(k.as_str()))
        .map(|(k, v)| json!({"name": k.as_str(), "value": b64(v.as_bytes())}))
        .collect()
}

/// 解析中间件返回的头列表，校验总字节上限（64 KiB）。
fn parse_wire_headers(list: &[Value]) -> Result<Vec<(String, Vec<u8>)>, String> {
    let mut out = Vec::with_capacity(list.len());
    let mut total_bytes: usize = 0;
    for h in list {
        let Some(name) = h.get("name").and_then(Value::as_str) else {
            return Err("响应/请求头项缺少字符串字段 name".into());
        };
        let Some(val_b64) = h.get("value").and_then(Value::as_str) else {
            return Err(format!("头 `{name}` 缺少 base64 字段 value"));
        };
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(val_b64)
            .map_err(|e| format!("头 `{name}` 的 value 不是合法 base64：{e}"))?;
        total_bytes = total_bytes
            .saturating_add(name.len())
            .saturating_add(bytes.len());
        if total_bytes > MAX_HEADER_BYTES {
            return Err(format!(
                "中间件改写的头总大小 {total_bytes} 字节超过上限 {MAX_HEADER_BYTES}"
            ));
        }
        out.push((name.to_string(), bytes));
    }
    Ok(out)
}

/// 检查中间件输出的头列表是否试图新增、篡改或伪造受保护联邦/安全头（12 规范 §3.5）。
fn check_protected_headers_unchanged(
    original: &HeaderMap,
    rewritten: &[(String, Vec<u8>)],
) -> Result<(), String> {
    for (name, bytes) in rewritten {
        if !is_protected_header(name) {
            continue;
        }
        let orig_vals: Vec<&[u8]> = original
            .get_all(name.as_str())
            .iter()
            .map(HeaderValue::as_bytes)
            .collect();
        if orig_vals.is_empty() || !orig_vals.contains(&bytes.as_slice()) {
            return Err(format!("中间件尝试伪造或篡改受保护头 `{name}`"));
        }
    }
    Ok(())
}

// ------------------------------------------------------------------ 强制宿主脱敏守门（12 规范 §4.2）

/// 对观察者事件文本执行强制凭据脱敏：
/// 1) 抹除全部活跃 KeyPool 明文；
/// 2) 抹除额外传入的敏感凭据明文；
/// 3) 抹除常见密钥/令牌模式（`zpk_*`、`zpa_*`、`sk-*`、`Bearer *`）。
pub(crate) fn redact_observer_text(
    keypools: &HostKeyPools,
    extra_secrets: &[&str],
    text: &str,
) -> String {
    let mut out = keypools.redact(text);
    for secret in extra_secrets {
        if secret.len() >= 4 && out.contains(*secret) {
            out = out.replace(*secret, "••••");
        }
    }
    redact_token_patterns(&out)
}

fn is_token_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.')
}

/// 纯 Rust 词法扫描脱敏 `zpk_*`、`zpa_*`、`sk-*`、`Bearer <token>`，零额外依赖。
fn redact_token_patterns(input: &str) -> String {
    let bytes = input.as_bytes();
    let len = bytes.len();
    let mut out = String::with_capacity(len);
    let mut i = 0;
    while i < len {
        // 匹配 "Bearer "（大小写不敏感；按字节切片比较，避免多字节 UTF-8 字符边界 panic）
        if i + 7 < len && bytes[i..i + 7].eq_ignore_ascii_case(b"bearer ") {
            let start = i + 7;
            let mut end = start;
            while end < len && is_token_char(bytes[end]) {
                end += 1;
            }
            if end - start >= 4 {
                out.push_str(&input[i..start]);
                out.push_str("••••");
                i = end;
                continue;
            }
        }
        // 匹配 zpk_ / zpa_ / sk- / vela_ctrl_
        let matched_prefix = if input[i..].starts_with("zpk_") || input[i..].starts_with("zpa_") {
            Some(4)
        } else if input[i..].starts_with("sk-") {
            Some(3)
        } else if input[i..].starts_with("vela_ctrl_") {
            Some(10)
        } else {
            None
        };
        if let Some(plen) = matched_prefix {
            let prev_is_token = i > 0 && is_token_char(bytes[i - 1]);
            if !prev_is_token {
                let mut end = i + plen;
                while end < len && is_token_char(bytes[end]) {
                    end += 1;
                }
                if end - (i + plen) >= 4 {
                    out.push_str("••••");
                    i = end;
                    continue;
                }
            }
        }
        let ch = input[i..].chars().next().unwrap_or('\0');
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

// ------------------------------------------------------------------ 管线请求与响应载体

/// 进入中间件链的请求快照。
#[derive(Debug, Clone)]
pub(crate) struct PipelineRequest {
    pub(crate) method: String,
    pub(crate) url: String,
    pub(crate) headers: HeaderMap,
    pub(crate) body: Bytes,
}

/// 流经中间件 `on-response` 链的响应载体（保留 `Body` 流、`CallOutput` 与独占租约生命周期）。
pub(crate) struct PipelineResponse {
    pub(crate) status: StatusCode,
    pub(crate) headers: HeaderMap,
    pub(crate) body: Body,
    /// 维持上游 provider 或流式改写中间件的 `BodyTable` 生命周期，直到响应流结束或被取消。
    pub(crate) hold: Vec<CallOutput>,
    /// 维持独占槽位（如 `Slot::Protocol`）的数据面租约，直到流式响应完全结束再释放给 `Retired::drain`。
    pub(crate) leases: Vec<zenpie_host::bus::ExclusiveLease>,
}

impl PipelineResponse {
    /// 从普通 JSON / 字节响应构造（`Body::Bytes` 形态）。
    pub(crate) fn from_axum(resp: Response) -> Self {
        let (parts, axum_body) = resp.into_parts();
        let (tx, body) = Body::channel(zenpie_host::wasm::PIPE_CAPACITY);
        let mut stream = axum_body.into_data_stream();
        tokio::spawn(async move {
            while let Some(item) = stream.next().await {
                match item {
                    Ok(chunk) => {
                        if tx.send(Ok(chunk)).await.is_err() {
                            return;
                        }
                    }
                    Err(e) => {
                        let _ = tx
                            .send(Err(zenpie_host::bus::PluginError::internal(e.to_string())))
                            .await;
                        return;
                    }
                }
            }
        });
        Self {
            status: parts.status,
            headers: parts.headers,
            body,
            hold: Vec::new(),
            leases: Vec::new(),
        }
    }

    /// 构造非流式字节响应（支持 `fail_open` 零成本回退）。
    pub(crate) fn from_bytes(status: StatusCode, headers: HeaderMap, bytes: Bytes) -> Self {
        Self {
            status,
            headers,
            body: Body::from_bytes(bytes),
            hold: Vec::new(),
            leases: Vec::new(),
        }
    }

    /// 转为发回客户端的 axum `Response`。
    pub(crate) fn into_axum(self) -> Response {
        let mut builder = Response::builder().status(self.status);
        for (k, v) in &self.headers {
            if DROP_RESPONSE_HEADERS
                .iter()
                .any(|d| d.eq_ignore_ascii_case(k.as_str()))
            {
                continue;
            }
            builder = builder.header(k.clone(), v.clone());
        }
        let stream = futures_util::stream::unfold(
            (self.body, self.hold, self.leases),
            |(mut body, hold, leases)| async move {
                match body.next_chunk().await {
                    Some(Ok(chunk)) => Some((Ok::<_, std::io::Error>(chunk), (body, hold, leases))),
                    Some(Err(e)) => {
                        Some((Err(std::io::Error::other(e.message)), (body, hold, leases)))
                    }
                    None => None,
                }
            },
        );
        builder.body(AxumBody::from_stream(stream)).unwrap_or_else(|_| {
            (
                StatusCode::BAD_GATEWAY,
                axum::Json(json!({"error": {"type": "bad_response", "code": "bad_response", "message": "响应头不合法"}})),
            )
                .into_response()
        })
    }
}

/// 中间件执行上下文（12 规范 §3.1，每次调用以 JSON 传入 `ctx`）。
#[derive(Debug, Clone)]
pub(crate) struct MiddlewareContext {
    pub(crate) request_id: String,
    pub(crate) surface: PipelineSurface,
    pub(crate) agent_id: Option<String>,
    pub(crate) model: Option<String>,
    pub(crate) target_zone: Option<String>,
    pub(crate) short_circuited_by: Option<String>,
    pub(crate) middleware_meta: BTreeMap<String, Value>,
    pub(crate) trace_ids: Vec<String>,
}

impl MiddlewareContext {
    pub(crate) fn to_wire(&self) -> Value {
        json!({
            "schema_version": 1,
            "request_id": self.request_id,
            "surface": self.surface.as_str(),
            "agent_id": self.agent_id,
            "model": self.model,
            "target_zone": self.target_zone,
            "short_circuited_by": self.short_circuited_by,
            "middleware_meta": self.middleware_meta,
        })
    }
}

/// 已通过 `on-request` 的单个中间件句柄（用于逆序执行 `on-response`）。
pub(crate) struct PassedMiddleware {
    pub(crate) plugin_id: String,
    pub(crate) on_error: MiddlewareErrorPolicy,
    pub(crate) timeout_ms: u64,
    pub(crate) plugin: Arc<WasmPlugin>,
    pub(crate) metrics: Arc<MiddlewareMetrics>,
}

/// `on-request` 链执行结果。
pub(crate) enum OnRequestOutcome {
    /// 全部中间件通过，继续路由与上游调用。
    Continue {
        req: PipelineRequest,
        ctx: MiddlewareContext,
        passed: Vec<PassedMiddleware>,
    },
    /// 某中间件短路响应，仅需对已通过的外层前缀逆序执行 `on-response`。
    ShortCircuit {
        resp: PipelineResponse,
        ctx: MiddlewareContext,
        passed: Vec<PassedMiddleware>,
        by: String,
    },
    /// 某个 `fail_closed` 中间件出错，立即中止并返回 `503 Service Unavailable`。
    FailClosed { plugin_id: String, message: String },
    /// 中间件试图伪造受保护头或越权改写 URL / 模型范围，宿主强制 `403 Forbidden`。
    ScopeViolation { plugin_id: String, message: String },
}

// ------------------------------------------------------------------ 指标与观察者工作协程

#[derive(Debug, Default)]
pub(crate) struct MiddlewareMetrics {
    pub(crate) requests_processed: AtomicU64,
    pub(crate) short_circuited: AtomicU64,
    pub(crate) error_count: AtomicU64,
    pub(crate) last_error: Mutex<Option<String>>,
}

impl MiddlewareMetrics {
    fn record_error(&self, msg: String) {
        self.error_count.fetch_add(1, Ordering::Relaxed);
        *lock(&self.last_error) = Some(msg);
    }
}

#[derive(Debug, Default)]
struct ObserverMetrics {
    queued: AtomicUsize,
    delivered_events: AtomicU64,
    dropped_events: AtomicU64,
    error_count: AtomicU64,
    consecutive_failures: AtomicU32,
    circuit_open_until_ms: AtomicU64,
    half_open_probe_in_flight: AtomicBool,
    circuit_open_drops: AtomicU64,
    last_error: Mutex<Option<String>>,
    last_flushed_ms: AtomicU64,
    last_drop_alert_ms: AtomicU64,
}

impl ObserverMetrics {
    fn circuit_state(&self, now: u64) -> ObserverCircuitState {
        let until = self.circuit_open_until_ms.load(Ordering::Acquire);
        if until == 0 {
            ObserverCircuitState::Closed
        } else if now < until {
            ObserverCircuitState::Open
        } else {
            ObserverCircuitState::HalfOpen
        }
    }
}

/// 经宿主强制脱敏、所有活跃观察者共享的只读事件载荷。
#[derive(Debug)]
struct ObserverEvent {
    event_type: String,
    payload: Value,
}

/// 热路径扇出目标（每次 `reconcile` 原子刷新）。
#[derive(Clone)]
struct ObserverTarget {
    plugin_id: String,
    events: BTreeSet<String>,
    tx: mpsc::Sender<Arc<ObserverEvent>>,
    metrics: Arc<ObserverMetrics>,
}

/// 单个观察者后台工作任务的控制句柄。
struct ObserverWorker {
    config: ObserverConfigRecord,
    tx: Option<mpsc::Sender<Arc<ObserverEvent>>>,
    flush_tx: mpsc::UnboundedSender<oneshot::Sender<ObserverFlushResult>>,
    handle: JoinHandle<()>,
    metrics: Arc<ObserverMetrics>,
}

/// 中间件与观察者执行管线管理器（挂载于 `Shared`）。
pub(crate) struct PipelineManager {
    mw_metrics: Mutex<BTreeMap<String, Arc<MiddlewareMetrics>>>,
    obs_metrics: Mutex<BTreeMap<String, Arc<ObserverMetrics>>>,
    obs_workers: tokio::sync::Mutex<BTreeMap<String, ObserverWorker>>,
    obs_targets: RwLock<Vec<ObserverTarget>>,
}

impl Default for PipelineManager {
    fn default() -> Self {
        Self {
            mw_metrics: Mutex::new(BTreeMap::new()),
            obs_metrics: Mutex::new(BTreeMap::new()),
            obs_workers: tokio::sync::Mutex::new(BTreeMap::new()),
            obs_targets: RwLock::new(Vec::new()),
        }
    }
}

impl std::fmt::Debug for PipelineManager {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PipelineManager").finish_non_exhaustive()
    }
}

fn parse_policy(raw: &str) -> MiddlewareErrorPolicy {
    match raw {
        "fail_closed" => MiddlewareErrorPolicy::FailClosed,
        _ => MiddlewareErrorPolicy::FailOpen,
    }
}

fn parse_surface(raw: &str) -> Option<PipelineSurface> {
    match raw {
        "inference" => Some(PipelineSurface::Inference),
        "mcp" => Some(PipelineSurface::Mcp),
        _ => None,
    }
}

impl PipelineManager {
    fn mw_metrics_for(&self, plugin_id: &str) -> Arc<MiddlewareMetrics> {
        let mut map = lock(&self.mw_metrics);
        Arc::clone(map.entry(plugin_id.to_string()).or_default())
    }

    fn obs_metrics_for(&self, plugin_id: &str) -> Arc<ObserverMetrics> {
        let mut map = lock(&self.obs_metrics);
        Arc::clone(map.entry(plugin_id.to_string()).or_default())
    }

    /// 零开销检查：当前 `surface` 是否有至少一个已激活且启用的中间件。
    pub(crate) fn has_active_middlewares(&self, s: &Shared, surface: PipelineSurface) -> bool {
        let cfg = s.config();
        let surface_str = surface.as_str();
        cfg.pipeline.middlewares.iter().any(|m| {
            m.enabled
                && m.surfaces.iter().any(|sf| sf == surface_str)
                && s.loader.has_slot(&m.plugin_id, Slot::Middleware)
        })
    }

    /// 构造 `GET /api/v1/pipeline` 运行态快照。
    pub(crate) fn status(&self, s: &Shared) -> PipelineStatus {
        let cfg = s.config();
        let now = now_ms();
        let middlewares = cfg
            .pipeline
            .middlewares
            .iter()
            .map(|m| {
                let metrics = self.mw_metrics_for(&m.plugin_id);
                let active = s.loader.has_slot(&m.plugin_id, Slot::Middleware);
                MiddlewareRuntimeStatus {
                    plugin_id: m.plugin_id.clone(),
                    active,
                    enabled: m.enabled,
                    surfaces: m.surfaces.iter().filter_map(|x| parse_surface(x)).collect(),
                    on_error: parse_policy(&m.on_error),
                    timeout_ms: m.timeout_ms,
                    requests_processed: metrics.requests_processed.load(Ordering::Relaxed),
                    short_circuited: metrics.short_circuited.load(Ordering::Relaxed),
                    error_count: metrics.error_count.load(Ordering::Relaxed),
                    last_error: lock(&metrics.last_error).clone(),
                }
            })
            .collect();

        let observers = cfg
            .pipeline
            .observers
            .iter()
            .map(|o| {
                let metrics = self.obs_metrics_for(&o.plugin_id);
                let active = s.loader.has_slot(&o.plugin_id, Slot::Observer);
                let last_flushed = metrics.last_flushed_ms.load(Ordering::Relaxed);
                ObserverRuntimeStatus {
                    plugin_id: o.plugin_id.clone(),
                    active,
                    enabled: o.enabled,
                    events: o.events.clone(),
                    queue_capacity: o.queue_capacity,
                    flush_interval_secs: o.flush_interval_secs,
                    timeout_ms: o.timeout_ms,
                    queued: metrics.queued.load(Ordering::Relaxed),
                    delivered_events: metrics.delivered_events.load(Ordering::Relaxed),
                    dropped_events: metrics.dropped_events.load(Ordering::Relaxed),
                    error_count: metrics.error_count.load(Ordering::Relaxed),
                    circuit_state: metrics.circuit_state(now),
                    circuit_open_drops: metrics.circuit_open_drops.load(Ordering::Relaxed),
                    last_error: lock(&metrics.last_error).clone(),
                    last_flushed_ms: (last_flushed > 0).then_some(last_flushed),
                }
            })
            .collect();

        PipelineStatus {
            middlewares,
            observers,
            live_body_handles: live_body_handles(),
        }
    }

    // ------------------------------------------------------------------ 中间件洋葱执行

    /// 正序执行 `on-request` 链（`M1 → M2 → … → Mk`）。
    pub(crate) async fn run_on_request(
        &self,
        s: &Shared,
        mut req: PipelineRequest,
        mut ctx: MiddlewareContext,
    ) -> OnRequestOutcome {
        let cfg = s.config();
        let surface_str = ctx.surface.as_str();
        let original_url = req.url.clone();
        let bindings: Vec<MiddlewareConfigRecord> = cfg
            .pipeline
            .middlewares
            .into_iter()
            .filter(|m| {
                m.enabled
                    && m.surfaces.iter().any(|sf| sf == surface_str)
                    && s.loader.has_slot(&m.plugin_id, Slot::Middleware)
            })
            .collect();
        if bindings.is_empty() {
            return OnRequestOutcome::Continue {
                req,
                ctx,
                passed: Vec::new(),
            };
        }

        let mut passed: Vec<PassedMiddleware> = Vec::with_capacity(bindings.len());
        for binding in bindings {
            let policy = parse_policy(&binding.on_error);
            let metrics = self.mw_metrics_for(&binding.plugin_id);
            let plugin = match s.loader.plugin(&binding.plugin_id).await {
                Ok(p) => p,
                Err(e) => {
                    let msg = format!("加载中间件 {} 失败：{e}", binding.plugin_id);
                    metrics.record_error(msg.clone());
                    if policy == MiddlewareErrorPolicy::FailClosed {
                        return OnRequestOutcome::FailClosed {
                            plugin_id: binding.plugin_id,
                            message: msg,
                        };
                    }
                    tracing::warn!(plugin = %binding.plugin_id, error = %e, "fail_open 跳过无法加载的中间件");
                    continue;
                }
            };
            metrics.requests_processed.fetch_add(1, Ordering::Relaxed);

            let call_ctx =
                CallContext::host().with_budget(Duration::from_millis(binding.timeout_ms.max(1)));
            let wire_ctx = ctx.to_wire();
            let wire_headers = header_map_to_wire(&req.headers, true);
            let method = req.method.clone();
            let url = req.url.clone();
            let timeout_ms = binding.timeout_ms;
            let body_input = Body::from_bytes(req.body.clone());
            let mut input_handle = 0u32;

            let call_res = plugin
                .call_with_bodies(
                    &call_ctx,
                    "middleware",
                    "on-request",
                    vec![body_input],
                    |h| {
                        input_handle = h[0];
                        serde_json::to_vec(&json!({
                            "ctx": wire_ctx,
                            "req": {
                                "method": method,
                                "url": url,
                                "headers": wire_headers,
                                "body": h[0],
                                "timeout-ms": timeout_ms,
                            }
                        }))
                        .unwrap_or_default()
                    },
                )
                .await;

            let out = match call_res {
                Ok(out) => out,
                Err(e) => {
                    let msg = format!("中间件 {} on-request 失败：{e}", binding.plugin_id);
                    metrics.record_error(msg.clone());
                    if policy == MiddlewareErrorPolicy::FailClosed {
                        return OnRequestOutcome::FailClosed {
                            plugin_id: binding.plugin_id,
                            message: msg,
                        };
                    }
                    tracing::warn!(plugin = %binding.plugin_id, error = %e, "fail_open 旁路跳过中间件 on-request");
                    continue;
                }
            };

            let outcome = match unwrap_result(out.value.clone().unwrap_or(Value::Null)) {
                Ok(v) => v,
                Err(e) => {
                    let msg = format!("中间件 {} on-request 返回错误：{e}", binding.plugin_id);
                    metrics.record_error(msg.clone());
                    if policy == MiddlewareErrorPolicy::FailClosed {
                        return OnRequestOutcome::FailClosed {
                            plugin_id: binding.plugin_id,
                            message: msg,
                        };
                    }
                    tracing::warn!(plugin = %binding.plugin_id, error = %e, "fail_open 旁路跳过中间件 on-request");
                    continue;
                }
            };

            let new_req_val = outcome.get("req").filter(|v| !v.is_null());
            let sc_val = outcome
                .get("short-circuit")
                .or_else(|| outcome.get("short_circuit"))
                .filter(|v| !v.is_null());

            // 12 规范 §3.2：req 与 short-circuit 同时为 Some 视为 invalid-input
            if new_req_val.is_some() && sc_val.is_some() {
                let msg = format!(
                    "中间件 {} on-request 冲突载荷：同时返回了 req 与 short-circuit",
                    binding.plugin_id
                );
                metrics.record_error(msg.clone());
                if policy == MiddlewareErrorPolicy::FailClosed {
                    return OnRequestOutcome::FailClosed {
                        plugin_id: binding.plugin_id,
                        message: msg,
                    };
                }
                tracing::warn!(plugin = %binding.plugin_id, "{msg}，fail_open 旁路跳过");
                continue;
            }

            // 校验并写入 middleware_meta（单中间件上限 64 KiB）
            if let Some(meta) = outcome.get("meta").filter(|v| !v.is_null()) {
                let meta_len = serde_json::to_vec(meta).map_or(usize::MAX, |b| b.len());
                if meta_len > MAX_META_BYTES {
                    let msg = format!(
                        "中间件 {} 写入的 meta 大小 {meta_len} 字节超过上限 {MAX_META_BYTES}",
                        binding.plugin_id
                    );
                    metrics.record_error(msg.clone());
                    if policy == MiddlewareErrorPolicy::FailClosed {
                        return OnRequestOutcome::FailClosed {
                            plugin_id: binding.plugin_id,
                            message: msg,
                        };
                    }
                    tracing::warn!(plugin = %binding.plugin_id, "{msg}，fail_open 旁路跳过");
                    continue;
                }
                ctx.middleware_meta
                    .insert(binding.plugin_id.clone(), meta.clone());
            }

            // 短路响应路径：跳过后续中间件与上游，仅对已通过的外层前缀执行 on-response（12 规范 §3.2）
            if let Some(sc) = sc_val {
                let sc_status = sc
                    .get("status")
                    .and_then(Value::as_u64)
                    .and_then(|s| StatusCode::from_u16(s as u16).ok())
                    .unwrap_or(StatusCode::OK);
                let sc_headers_raw = sc
                    .get("headers")
                    .and_then(Value::as_array)
                    .map(Vec::as_slice)
                    .unwrap_or(&[]);
                let parsed_headers = match parse_wire_headers(sc_headers_raw) {
                    Ok(h) => h,
                    Err(e) => {
                        let msg =
                            format!("中间件 {} short-circuit 头不合法：{e}", binding.plugin_id);
                        metrics.record_error(msg.clone());
                        if policy == MiddlewareErrorPolicy::FailClosed {
                            return OnRequestOutcome::FailClosed {
                                plugin_id: binding.plugin_id,
                                message: msg,
                            };
                        }
                        continue;
                    }
                };
                if let Err(e) = check_protected_headers_unchanged(&req.headers, &parsed_headers) {
                    return OnRequestOutcome::ScopeViolation {
                        plugin_id: binding.plugin_id,
                        message: e,
                    };
                }
                let mut sc_headers = HeaderMap::new();
                for (name, bytes) in parsed_headers {
                    if let (Ok(n), Ok(v)) = (
                        HeaderName::from_bytes(name.as_bytes()),
                        HeaderValue::from_bytes(&bytes),
                    ) {
                        sc_headers.append(n, v);
                    }
                }
                let body_handle = sc.get("body").and_then(Value::as_u64).unwrap_or(0) as u32;
                let sc_body = out.take_body(body_handle).unwrap_or_else(Body::empty);
                let mut hold = Vec::new();
                if body_handle != 0 && body_handle != input_handle {
                    hold.push(out);
                }
                metrics.short_circuited.fetch_add(1, Ordering::Relaxed);
                ctx.short_circuited_by = Some(binding.plugin_id.clone());
                ctx.trace_ids.push(binding.plugin_id.clone());
                return OnRequestOutcome::ShortCircuit {
                    resp: PipelineResponse {
                        status: sc_status,
                        headers: sc_headers,
                        body: sc_body,
                        hold,
                        leases: Vec::new(),
                    },
                    ctx,
                    passed,
                    by: binding.plugin_id,
                };
            }

            // 改写请求路径（req = Some）
            if let Some(nr) = new_req_val {
                if let Some(new_url) = nr.get("url").and_then(Value::as_str)
                    && new_url != original_url
                {
                    return OnRequestOutcome::ScopeViolation {
                        plugin_id: binding.plugin_id,
                        message: format!(
                            "中间件尝试将请求 URL 从 `{original_url}` 改写为 `{new_url}`"
                        ),
                    };
                }
                if let Some(hlist) = nr.get("headers").and_then(Value::as_array) {
                    let parsed = match parse_wire_headers(hlist) {
                        Ok(h) => h,
                        Err(e) => {
                            let msg = format!("中间件 {} 改写请求头失败：{e}", binding.plugin_id);
                            metrics.record_error(msg.clone());
                            if policy == MiddlewareErrorPolicy::FailClosed {
                                return OnRequestOutcome::FailClosed {
                                    plugin_id: binding.plugin_id,
                                    message: msg,
                                };
                            }
                            continue;
                        }
                    };
                    if let Err(e) = check_protected_headers_unchanged(&req.headers, &parsed) {
                        return OnRequestOutcome::ScopeViolation {
                            plugin_id: binding.plugin_id,
                            message: e,
                        };
                    }
                    // 保留原始鉴权头与受保护联邦头，合并中间件输出的其他业务头
                    let mut merged = HeaderMap::new();
                    for (k, v) in &req.headers {
                        if is_sensitive_request_header(k.as_str())
                            || is_protected_header(k.as_str())
                        {
                            merged.append(k.clone(), v.clone());
                        }
                    }
                    for (name, bytes) in parsed {
                        if is_sensitive_request_header(&name) || is_protected_header(&name) {
                            continue;
                        }
                        if let (Ok(n), Ok(v)) = (
                            HeaderName::from_bytes(name.as_bytes()),
                            HeaderValue::from_bytes(&bytes),
                        ) {
                            merged.append(n, v);
                        }
                    }
                    req.headers = merged;
                }
                if let Some(new_h) = nr.get("body").and_then(Value::as_u64) {
                    let new_h = new_h as u32;
                    if new_h != input_handle {
                        let new_body = out.take_body(new_h).unwrap_or_else(Body::empty);
                        match new_body.collect().await {
                            Ok(bytes) if bytes.len() <= MAX_REWRITTEN_REQUEST_BYTES => {
                                req.body = Bytes::from(bytes);
                                if ctx.surface == PipelineSurface::Inference
                                    && !original_url.starts_with("/v1beta/models/")
                                    && let Ok(v) = serde_json::from_slice::<Value>(&req.body)
                                    && let Some(m) = v.get("model").and_then(Value::as_str)
                                {
                                    ctx.model = Some(m.to_string());
                                }
                            }
                            Ok(bytes) => {
                                let msg = format!(
                                    "中间件 {} 改写后的请求体 {} 字节超过上限",
                                    binding.plugin_id,
                                    bytes.len()
                                );
                                metrics.record_error(msg.clone());
                                if policy == MiddlewareErrorPolicy::FailClosed {
                                    return OnRequestOutcome::FailClosed {
                                        plugin_id: binding.plugin_id,
                                        message: msg,
                                    };
                                }
                                continue;
                            }
                            Err(e) => {
                                let msg =
                                    format!("读取中间件 {} 新请求体失败：{e}", binding.plugin_id);
                                metrics.record_error(msg.clone());
                                if policy == MiddlewareErrorPolicy::FailClosed {
                                    return OnRequestOutcome::FailClosed {
                                        plugin_id: binding.plugin_id,
                                        message: msg,
                                    };
                                }
                                continue;
                            }
                        }
                    }
                }
            }

            ctx.trace_ids.push(binding.plugin_id.clone());
            passed.push(PassedMiddleware {
                plugin_id: binding.plugin_id,
                on_error: policy,
                timeout_ms: binding.timeout_ms,
                plugin,
                metrics,
            });
        }

        OnRequestOutcome::Continue { req, ctx, passed }
    }

    /// 逆序执行 `on-response` 链（`Mk → … → M2 → M1`），支持 `BodyHandle` 零拷贝透传与管道串联。
    pub(crate) async fn run_on_response(
        &self,
        mut resp: PipelineResponse,
        ctx: &MiddlewareContext,
        passed: Vec<PassedMiddleware>,
    ) -> PipelineResponse {
        if passed.is_empty() {
            return resp;
        }
        let wire_ctx = ctx.to_wire();
        for mw in passed.into_iter().rev() {
            let body_backup = resp.body.try_clone_bytes();
            let orig_headers = resp.headers.clone();
            let orig_status = resp.status;
            let wire_headers = header_map_to_wire(&resp.headers, false);
            let call_ctx =
                CallContext::host().with_budget(Duration::from_millis(mw.timeout_ms.max(1)));
            let mut input_handle = 0u32;
            let status_u16 = resp.status.as_u16();
            let ctx_clone = wire_ctx.clone();
            let body_in = std::mem::replace(&mut resp.body, Body::empty());

            let call_res = mw
                .plugin
                .call_with_bodies(&call_ctx, "middleware", "on-response", vec![body_in], |h| {
                    input_handle = h[0];
                    serde_json::to_vec(&json!({
                        "ctx": ctx_clone,
                        "resp": {
                            "status": status_u16,
                            "headers": wire_headers,
                            "body": h[0],
                        }
                    }))
                    .unwrap_or_default()
                })
                .await;

            let out = match call_res {
                Ok(out) => out,
                Err(e) => {
                    let msg = format!("中间件 {} on-response 失败：{e}", mw.plugin_id);
                    mw.metrics.record_error(msg.clone());
                    if mw.on_error == MiddlewareErrorPolicy::FailClosed {
                        return fail_closed_response(&mw.plugin_id, &msg);
                    }
                    tracing::warn!(plugin = %mw.plugin_id, error = %e, "fail_open 旁路跳过中间件 on-response");
                    resp.status = orig_status;
                    resp.headers = orig_headers;
                    if let Some(b) = body_backup {
                        resp.body = b;
                    }
                    continue;
                }
            };

            let val = match unwrap_result(out.value.clone().unwrap_or(Value::Null)) {
                Ok(v) => v,
                Err(e) => {
                    let msg = format!("中间件 {} on-response 返回错误：{e}", mw.plugin_id);
                    mw.metrics.record_error(msg.clone());
                    if mw.on_error == MiddlewareErrorPolicy::FailClosed {
                        return fail_closed_response(&mw.plugin_id, &msg);
                    }
                    tracing::warn!(plugin = %mw.plugin_id, error = %e, "fail_open 旁路跳过中间件 on-response");
                    // 插件同步返回 Err 时，若未消费原句柄则尝试取回原流
                    resp.status = orig_status;
                    resp.headers = orig_headers;
                    resp.body = out
                        .take_body(input_handle)
                        .or(body_backup)
                        .unwrap_or_else(Body::empty);
                    continue;
                }
            };

            let next_status = val
                .get("status")
                .and_then(Value::as_u64)
                .and_then(|s| StatusCode::from_u16(s as u16).ok())
                .unwrap_or(orig_status);

            let parsed_headers = match val.get("headers").and_then(Value::as_array) {
                Some(hlist) => match parse_wire_headers(hlist) {
                    Ok(h) => Some(h),
                    Err(e) => {
                        let msg = format!("中间件 {} on-response 头不合法：{e}", mw.plugin_id);
                        mw.metrics.record_error(msg.clone());
                        if mw.on_error == MiddlewareErrorPolicy::FailClosed {
                            return fail_closed_response(&mw.plugin_id, &msg);
                        }
                        resp.status = orig_status;
                        resp.headers = orig_headers;
                        resp.body = out
                            .take_body(input_handle)
                            .or(body_backup)
                            .unwrap_or_else(Body::empty);
                        continue;
                    }
                },
                None => None,
            };

            if let Some(ref parsed) = parsed_headers
                && let Err(e) = check_protected_headers_unchanged(&orig_headers, parsed)
            {
                mw.metrics.record_error(e.clone());
                if mw.on_error == MiddlewareErrorPolicy::FailClosed {
                    return fail_closed_response(&mw.plugin_id, &e);
                }
                // fail_open 时忽略受保护头的伪造并恢复原响应
                resp.status = orig_status;
                resp.headers = orig_headers;
                resp.body = out
                    .take_body(input_handle)
                    .or(body_backup)
                    .unwrap_or_else(Body::empty);
                continue;
            }

            if let Some(parsed) = parsed_headers {
                let mut next_headers = HeaderMap::new();
                for (name, bytes) in parsed {
                    if is_protected_header(&name) {
                        continue;
                    }
                    if let (Ok(n), Ok(v)) = (
                        HeaderName::from_bytes(name.as_bytes()),
                        HeaderValue::from_bytes(&bytes),
                    ) {
                        next_headers.append(n, v);
                    }
                }
                // 保留宿主受保护响应头（如 x-zenpie-request-id）
                for (k, v) in &orig_headers {
                    if is_protected_header(k.as_str()) {
                        next_headers.append(k.clone(), v.clone());
                    }
                }
                resp.headers = next_headers;
            }

            resp.status = next_status;
            let out_handle = val
                .get("body")
                .and_then(Value::as_u64)
                .map_or(input_handle, |h| h as u32);
            if out_handle == input_handle {
                // 零拷贝直通：直接取回原流，立即释放本次 CallOutput 句柄表
                resp.body = out.take_body(input_handle).unwrap_or_else(Body::empty);
            } else {
                // 管道改写或新体替换：取出新流，并将 CallOutput 压入 hold 维持流式后台泵送直至流结束
                resp.body = out.take_body(out_handle).unwrap_or_else(Body::empty);
                resp.hold.push(out);
            }
        }
        resp
    }

    // ------------------------------------------------------------------ 观察者异步扇出总线

    /// 对账观察者工作协程：插件启停 / 配置变更 / 重载时增量启停并优雅排空旧 worker。
    pub(crate) async fn reconcile_observers(&self, shared: &Arc<Shared>) {
        let cfg = shared.config();
        let active_set: BTreeSet<String> = shared
            .loader
            .loaded_for_slot(Slot::Observer)
            .into_iter()
            .collect();

        let desired: BTreeMap<String, ObserverConfigRecord> = cfg
            .pipeline
            .observers
            .into_iter()
            .filter(|o| o.enabled && active_set.contains(&o.plugin_id))
            .map(|o| (o.plugin_id.clone(), o))
            .collect();

        let mut to_drain: Vec<(String, ObserverWorker)> = Vec::new();
        {
            let mut workers = self.obs_workers.lock().await;
            let existing_ids: Vec<String> = workers.keys().cloned().collect();
            for id in existing_ids {
                let needs_restart = match desired.get(&id) {
                    None => true,
                    Some(d) => workers.get(&id).is_some_and(|w| &w.config != d),
                };
                if needs_restart && let Some(w) = workers.remove(&id) {
                    to_drain.push((id, w));
                }
            }
            // 先从热路径移除待下线观察者，避免排空期间继续涌入新事件
            self.rebuild_targets(&workers);
        }

        // 在锁外优雅排空并 flush 待停用 / 重建的观察者
        for (id, worker) in to_drain {
            drain_worker(&id, worker, OBSERVER_DRAIN_BUDGET).await;
        }

        // 启动新增或配置变更后的观察者工作协程
        {
            let mut workers = self.obs_workers.lock().await;
            for (id, rec) in desired {
                if workers.contains_key(&id) {
                    continue;
                }
                let cap = rec.queue_capacity.clamp(1, MAX_OBSERVER_QUEUE_CAPACITY);
                let (tx, rx) = mpsc::channel(cap);
                let (flush_tx, flush_rx) = mpsc::unbounded_channel();
                let metrics = self.obs_metrics_for(&id);
                let worker_shared = Arc::clone(shared);
                let worker_rec = rec.clone();
                let worker_metrics = Arc::clone(&metrics);
                let handle = tokio::spawn(observer_worker_loop(
                    worker_shared,
                    worker_rec,
                    rx,
                    flush_rx,
                    worker_metrics,
                ));
                workers.insert(
                    id,
                    ObserverWorker {
                        config: rec,
                        tx: Some(tx),
                        flush_tx,
                        handle,
                        metrics,
                    },
                );
            }
            self.rebuild_targets(&workers);
        }
    }

    fn rebuild_targets(&self, workers: &BTreeMap<String, ObserverWorker>) {
        let mut targets = Vec::with_capacity(workers.len());
        for (id, w) in workers {
            if let Some(tx) = &w.tx {
                targets.push(ObserverTarget {
                    plugin_id: id.clone(),
                    events: w.config.events.iter().cloned().collect(),
                    tx: tx.clone(),
                    metrics: Arc::clone(&w.metrics),
                });
            }
        }
        *self
            .obs_targets
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = targets;
    }

    /// 非阻塞发射一条标准观察者事件（绝不阻塞请求热路径；自动执行宿主强制脱敏守门）。
    pub(crate) fn emit_event(
        &self,
        shared: &Shared,
        event_type: &str,
        payload: Value,
        extra_secrets: &[&str],
    ) {
        let targets: Vec<ObserverTarget> = {
            let guard = self
                .obs_targets
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if guard.is_empty() {
                return;
            }
            guard
                .iter()
                .filter(|t| t.events.contains(event_type))
                .cloned()
                .collect()
        };
        if targets.is_empty() {
            return;
        }

        // 强制脱敏并构造共享 Arc 载荷，避免每个观察者重复序列化
        let mut envelope = payload;
        if let Value::Object(ref mut map) = envelope {
            map.entry("schema_version".to_string())
                .or_insert_with(|| Value::from(1));
            map.entry("timestamp_ms".to_string())
                .or_insert_with(|| Value::from(now_ms()));
        }
        let raw = serde_json::to_string(&envelope).unwrap_or_else(|_| "{}".into());
        let redacted_str = redact_observer_text(&shared.keypools, extra_secrets, &raw);
        let redacted_val: Value =
            serde_json::from_str(&redacted_str).unwrap_or_else(|_| json!({"raw": redacted_str}));
        let event = Arc::new(ObserverEvent {
            event_type: event_type.to_string(),
            payload: redacted_val,
        });

        let now = now_ms();
        for target in targets {
            match target.metrics.circuit_state(now) {
                ObserverCircuitState::Open => {
                    target
                        .metrics
                        .circuit_open_drops
                        .fetch_add(1, Ordering::Relaxed);
                    continue;
                }
                ObserverCircuitState::HalfOpen => {
                    // 半开态仅放行 1 条探测事件
                    if target
                        .metrics
                        .half_open_probe_in_flight
                        .swap(true, Ordering::AcqRel)
                    {
                        target
                            .metrics
                            .circuit_open_drops
                            .fetch_add(1, Ordering::Relaxed);
                        continue;
                    }
                }
                ObserverCircuitState::Closed | _ => {}
            }

            match target.tx.try_send(Arc::clone(&event)) {
                Ok(()) => {
                    target.metrics.queued.fetch_add(1, Ordering::Relaxed);
                }
                Err(mpsc::error::TrySendError::Full(_)) => {
                    // 若占用了半开探测槽则归还
                    target
                        .metrics
                        .half_open_probe_in_flight
                        .store(false, Ordering::Release);
                    let dropped = target
                        .metrics
                        .dropped_events
                        .fetch_add(1, Ordering::Relaxed)
                        + 1;
                    let prev_alert = target.metrics.last_drop_alert_ms.load(Ordering::Relaxed);
                    if now.saturating_sub(prev_alert) >= DROP_ALERT_INTERVAL_MS
                        && target
                            .metrics
                            .last_drop_alert_ms
                            .compare_exchange(prev_alert, now, Ordering::AcqRel, Ordering::Relaxed)
                            .is_ok()
                    {
                        shared.emit(
                            "observer.health_changed",
                            json!({
                                "plugin_id": target.plugin_id,
                                "reason": "queue_full_drop",
                                "dropped_events": dropped,
                            }),
                        );
                    }
                }
                Err(mpsc::error::TrySendError::Closed(_)) => {
                    target
                        .metrics
                        .half_open_probe_in_flight
                        .store(false, Ordering::Release);
                }
            }
        }
    }

    /// 手动触发单个观察者 `flush()`（`POST /api/v1/observers/{id}/flush`）。
    pub(crate) async fn flush_observer(
        &self,
        plugin_id: &str,
    ) -> Result<ObserverFlushResult, String> {
        let flush_tx = {
            let workers = self.obs_workers.lock().await;
            workers
                .get(plugin_id)
                .map(|w| w.flush_tx.clone())
                .ok_or_else(|| format!("观察者 {plugin_id} 未处于激活启用状态"))?
        };
        let (tx, rx) = oneshot::channel();
        flush_tx
            .send(tx)
            .map_err(|_| format!("观察者 {plugin_id} 工作协程已退出"))?;
        tokio::time::timeout(OBSERVER_DRAIN_BUDGET, rx)
            .await
            .map_err(|_| format!("观察者 {plugin_id} flush 超时"))?
            .map_err(|_| format!("观察者 {plugin_id} 未返回 flush 结果"))
    }

    /// 在重载或停用指定观察者前，先优雅排空其队列并执行最终 `flush()`（12 规范 §4.1）。
    pub(crate) async fn drain_observer(&self, plugin_id: &str, budget: Duration) {
        let worker = {
            let mut workers = self.obs_workers.lock().await;
            let removed = workers.remove(plugin_id);
            if removed.is_some() {
                self.rebuild_targets(&workers);
            }
            removed
        };
        if let Some(w) = worker {
            drain_worker(plugin_id, w, budget).await;
        }
    }

    /// 网关优雅停机时排空全部观察者队列并执行最终 `flush()`（`RunningGateway::wait()` 调用）。
    pub(crate) async fn drain_all_observers(&self, budget: Duration) {
        let drained: Vec<(String, ObserverWorker)> = {
            let mut workers = self.obs_workers.lock().await;
            let list: Vec<(String, ObserverWorker)> =
                std::mem::take(&mut *workers).into_iter().collect();
            self.rebuild_targets(&workers);
            list
        };
        if drained.is_empty() {
            return;
        }
        let futs = drained
            .into_iter()
            .map(|(id, w)| async move { drain_worker(&id, w, budget).await });
        futures_util::future::join_all(futs).await;
    }
}

async fn drain_worker(plugin_id: &str, mut worker: ObserverWorker, budget: Duration) {
    // 关闭事件发送端，通知 worker 消费完剩余队列后自动执行最后一次 flush() 并退出
    worker.tx.take();
    if tokio::time::timeout(budget, &mut worker.handle)
        .await
        .is_err()
    {
        tracing::warn!(plugin = %plugin_id, "观察者排空超过预算，强制终止后台任务");
        worker.handle.abort();
    }
}

async fn deliver_one_event(
    shared: &Shared,
    cfg: &ObserverConfigRecord,
    metrics: &ObserverMetrics,
    ev: &ObserverEvent,
) -> bool {
    let plugin = match shared.loader.plugin(&cfg.plugin_id).await {
        Ok(p) => p,
        Err(e) => {
            handle_observer_failure(shared, &cfg.plugin_id, metrics, format!("加载失败：{e}"));
            return false;
        }
    };
    let call_ctx = CallContext::host().with_budget(Duration::from_millis(cfg.timeout_ms.max(1)));
    let args = serde_json::to_vec(&json!({
        "event-type": ev.event_type,
        "payload": ev.payload,
    }))
    .unwrap_or_default();
    let res = plugin.call(&call_ctx, "observer", "on-event", args).await;
    match res.and_then(|out| {
        unwrap_result(out.value.unwrap_or(Value::Null))
            .map_err(|e| zenpie_host::wasm::CallError::Trap(e.to_string()))
    }) {
        Ok(_) => {
            metrics.delivered_events.fetch_add(1, Ordering::Relaxed);
            let was_open = metrics.circuit_open_until_ms.swap(0, Ordering::AcqRel) > 0;
            metrics.consecutive_failures.store(0, Ordering::Release);
            metrics
                .half_open_probe_in_flight
                .store(false, Ordering::Release);
            if was_open {
                shared.emit(
                    "observer.health_changed",
                    json!({
                        "plugin_id": cfg.plugin_id,
                        "circuit_state": "closed",
                        "reason": "recovered",
                    }),
                );
            }
            true
        }
        Err(e) => {
            handle_observer_failure(shared, &cfg.plugin_id, metrics, e.to_string());
            false
        }
    }
}

fn handle_observer_failure(
    shared: &Shared,
    plugin_id: &str,
    metrics: &ObserverMetrics,
    msg: String,
) {
    metrics.error_count.fetch_add(1, Ordering::Relaxed);
    *lock(&metrics.last_error) = Some(msg.clone());
    let was_half_open = metrics
        .half_open_probe_in_flight
        .swap(false, Ordering::AcqRel);
    let streak = metrics.consecutive_failures.fetch_add(1, Ordering::AcqRel) + 1;
    if was_half_open || streak >= CIRCUIT_FAILURE_THRESHOLD {
        let open_until = now_ms().saturating_add(CIRCUIT_COOLDOWN_MS);
        let prev = metrics
            .circuit_open_until_ms
            .swap(open_until, Ordering::AcqRel);
        if prev == 0 || was_half_open {
            tracing::warn!(
                plugin = %plugin_id,
                streak,
                error = %msg,
                "观察者触发熔断保护，冷却 30s"
            );
            shared.emit(
                "observer.health_changed",
                json!({
                    "plugin_id": plugin_id,
                    "circuit_state": "open",
                    "consecutive_failures": streak,
                    "last_error": msg,
                }),
            );
        }
    }
}

async fn invoke_observer_flush(
    shared: &Shared,
    cfg: &ObserverConfigRecord,
    metrics: &ObserverMetrics,
) -> ObserverFlushResult {
    let plugin = match shared.loader.plugin(&cfg.plugin_id).await {
        Ok(p) => p,
        Err(e) => {
            let err = format!("加载观察者失败：{e}");
            metrics.error_count.fetch_add(1, Ordering::Relaxed);
            *lock(&metrics.last_error) = Some(err.clone());
            return ObserverFlushResult {
                plugin_id: cfg.plugin_id.clone(),
                flushed: false,
                delivered_events: metrics.delivered_events.load(Ordering::Relaxed),
                dropped_events: metrics.dropped_events.load(Ordering::Relaxed),
                error: Some(err),
            };
        }
    };
    let call_ctx = CallContext::host().with_budget(Duration::from_millis(cfg.timeout_ms.max(1)));
    let res = plugin
        .call(&call_ctx, "observer", "flush", b"{}".to_vec())
        .await;
    match res.and_then(|out| {
        unwrap_result(out.value.unwrap_or(Value::Null))
            .map_err(|e| zenpie_host::wasm::CallError::Trap(e.to_string()))
    }) {
        Ok(_) => {
            metrics.last_flushed_ms.store(now_ms(), Ordering::Relaxed);
            ObserverFlushResult {
                plugin_id: cfg.plugin_id.clone(),
                flushed: true,
                delivered_events: metrics.delivered_events.load(Ordering::Relaxed),
                dropped_events: metrics.dropped_events.load(Ordering::Relaxed),
                error: None,
            }
        }
        Err(e) => {
            let err = format!("flush 失败：{e}");
            metrics.error_count.fetch_add(1, Ordering::Relaxed);
            *lock(&metrics.last_error) = Some(err.clone());
            ObserverFlushResult {
                plugin_id: cfg.plugin_id.clone(),
                flushed: false,
                delivered_events: metrics.delivered_events.load(Ordering::Relaxed),
                dropped_events: metrics.dropped_events.load(Ordering::Relaxed),
                error: Some(err),
            }
        }
    }
}

async fn observer_worker_loop(
    shared: Arc<Shared>,
    cfg: ObserverConfigRecord,
    mut rx: mpsc::Receiver<Arc<ObserverEvent>>,
    mut flush_rx: mpsc::UnboundedReceiver<oneshot::Sender<ObserverFlushResult>>,
    metrics: Arc<ObserverMetrics>,
) {
    let flush_secs = cfg.flush_interval_secs.max(1);
    let mut tick = tokio::time::interval(Duration::from_secs(flush_secs));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    // 跳过立即触发的首次 tick
    tick.tick().await;
    let mut dirty = false;

    loop {
        tokio::select! {
            biased;
            maybe_reply = flush_rx.recv() => {
                if let Some(reply) = maybe_reply {
                    // 先把已入队的事件排空后再 flush，保证账本一致性
                    while let Ok(ev) = rx.try_recv() {
                        metrics.queued.fetch_sub(1, Ordering::Relaxed);
                        if deliver_one_event(&shared, &cfg, &metrics, &ev).await {
                            dirty = true;
                        }
                    }
                    let res = invoke_observer_flush(&shared, &cfg, &metrics).await;
                    if res.flushed {
                        dirty = false;
                    }
                    let _ = reply.send(res);
                }
            }
            maybe_ev = rx.recv() => {
                match maybe_ev {
                    Some(ev) => {
                        metrics.queued.fetch_sub(1, Ordering::Relaxed);
                        if deliver_one_event(&shared, &cfg, &metrics, &ev).await {
                            dirty = true;
                        }
                    }
                    None => {
                        // 通道已关闭（停用 / 热重载 / 优雅停机）：若未熔断且处于激活态，执行最后一次 flush()
                        let _ = invoke_observer_flush(&shared, &cfg, &metrics).await;
                        break;
                    }
                }
            }
            _ = tick.tick() => {
                if dirty {
                    let res = invoke_observer_flush(&shared, &cfg, &metrics).await;
                    if res.flushed {
                        dirty = false;
                    }
                }
            }
        }
    }
}

pub(crate) fn fail_closed_response(plugin_id: &str, message: &str) -> PipelineResponse {
    let body = serde_json::to_vec(&json!({
        "error": {
            "type": "middleware_failed",
            "code": "middleware_failed",
            "plugin_id": plugin_id,
            "message": message,
        }
    }))
    .unwrap_or_default();
    let mut headers = HeaderMap::new();
    headers.insert("content-type", HeaderValue::from_static("application/json"));
    PipelineResponse::from_bytes(StatusCode::SERVICE_UNAVAILABLE, headers, Bytes::from(body))
}

pub(crate) fn scope_violation_response(plugin_id: &str, message: &str) -> PipelineResponse {
    let body = serde_json::to_vec(&json!({
        "error": {
            "type": "scope_violation",
            "code": "scope_violation",
            "plugin_id": plugin_id,
            "message": message,
        }
    }))
    .unwrap_or_default();
    let mut headers = HeaderMap::new();
    headers.insert("content-type", HeaderValue::from_static("application/json"));
    PipelineResponse::from_bytes(StatusCode::FORBIDDEN, headers, Bytes::from(body))
}

/// 将 `zenpie_api::PipelineConfig` 转为落盘记录 `PipelineConfigRecord`。
pub(crate) fn api_to_record(cfg: &PipelineConfig) -> PipelineConfigRecord {
    PipelineConfigRecord {
        middlewares: cfg
            .middlewares
            .iter()
            .map(|m| MiddlewareConfigRecord {
                plugin_id: m.plugin_id.trim().to_string(),
                enabled: m.enabled,
                surfaces: m.surfaces.iter().map(|s| s.as_str().to_string()).collect(),
                on_error: m.on_error.as_str().to_string(),
                timeout_ms: m.timeout_ms,
            })
            .collect(),
        observers: cfg
            .observers
            .iter()
            .map(|o| ObserverConfigRecord {
                plugin_id: o.plugin_id.trim().to_string(),
                enabled: o.enabled,
                events: o.events.clone(),
                queue_capacity: o.queue_capacity,
                flush_interval_secs: o.flush_interval_secs,
                timeout_ms: o.timeout_ms,
            })
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacts_api_keys_admin_keys_and_bearer_tokens() {
        let pools = HostKeyPools::default();
        let raw = r#"{"msg":"Bearer secret_tok_999 zpk_live_123456 zpa_admin_abcdef sk-openai987654","ok":true}"#;
        let out = redact_observer_text(&pools, &["custom-secret-value"], raw);
        assert!(!out.contains("secret_tok_999"), "Bearer token 必须打码");
        assert!(!out.contains("zpk_live_123456"), "API Key 必须打码");
        assert!(!out.contains("zpa_admin_abcdef"), "Admin Key 必须打码");
        assert!(!out.contains("sk-openai987654"), "上游 sk- 凭据必须打码");
        assert!(out.contains(r#""ok":true"#));

        // 含中文多字节 UTF-8 与混合凭据文本不得 panic 且必须准确脱敏
        let zh = "需要管理 Key：上游拒绝了 Bearer tok_zh_12345 与 vela_ctrl_abcdef1234（请检查 KeyPool）";
        let zh_out = redact_observer_text(&pools, &[], zh);
        assert!(zh_out.contains("需要管理 Key："));
        assert!(zh_out.contains("（请检查 KeyPool）"));
        assert!(!zh_out.contains("tok_zh_12345"));
        assert!(!zh_out.contains("vela_ctrl_abcdef1234"));
    }

    #[test]
    fn detects_protected_header_forgery() {
        let mut orig = HeaderMap::new();
        orig.insert(
            federation_headers::REQUEST_ID,
            HeaderValue::from_static("req_1"),
        );
        orig.insert(
            federation_headers::AGENT,
            HeaderValue::from_static("claude"),
        );
        assert!(
            check_protected_headers_unchanged(
                &orig,
                &[
                    (federation_headers::REQUEST_ID.into(), b"req_1".to_vec()),
                    ("x-custom".into(), b"ok".to_vec()),
                ]
            )
            .is_ok()
        );
        assert!(
            check_protected_headers_unchanged(
                &orig,
                &[(federation_headers::VIA.into(), b"inst_fake".to_vec())]
            )
            .is_err()
        );
        assert!(
            check_protected_headers_unchanged(
                &orig,
                &[(federation_headers::AGENT.into(), b"root".to_vec())]
            )
            .is_err()
        );
    }
}
