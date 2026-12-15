//! 中间件洋葱拦截链与异步只读观察者执行管线（10-middleware-and-observer.md）。
//!
//! - **中间件链（`middleware.*`）**：按 `gateway.json` 中 `pipeline.middlewares` 显式顺序，
//!   请求阶段正序（`M1 → M2 → … → Mk`）、响应阶段逆序（`Mk → … → M2 → M1`）执行；
//!   支持零拷贝透传、`short-circuit` 洋葱对称回溯、`BodyHandle` 流式管道串联、`fail_open` / `fail_closed`
//!   故障隔离以及受保护联邦头 / `EffectiveScope` 越权强拦截。
//! - **观察者总线（`observer.*`）**：独立有界 `mpsc` 队列 + 非阻塞 `try_send`（`drop_newest`）
//!   + 强制宿主凭据脱敏守门 + 独立熔断自愈（5 次连续失败熔断 30s）+ 周期/手动/停机排空 `flush()`。

mod middleware;
mod observer;
pub(crate) mod usage_plugin;

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::{Body as AxumBody, Bytes};
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode};
use axum::response::Response;
use base64::Engine as _;
use futures_util::StreamExt;
use serde_json::{Value, json};
use zenpie_api::{
    MiddlewareErrorPolicy, MiddlewareRuntimeStatus, ObserverRuntimeStatus, PipelineConfig,
    PipelineStatus, PipelineSurface, federation_headers,
};
use zenpie_core::config::{MiddlewareConfigRecord, ObserverConfigRecord, PipelineConfigRecord};
use zenpie_host::Slot;
use zenpie_host::wasm::{
    Body, CallOutput, HostKeyPools, KeyPoolRegistry, WasmPlugin, live_body_handles,
};
use zenpie_x::now_unix_ms;

use self::observer::{ObserverMetrics, ObserverTarget, ObserverWorker};
use super::{Shared, lock};

/// 中间件严禁伪造或篡改的联邦与安全边界头（10-middleware-and-observer.md）。
pub(crate) const PROTECTED_HEADERS: &[&str] = &[
    federation_headers::VIA,
    federation_headers::HOPS_REMAINING,
    federation_headers::REQUEST_ID,
    federation_headers::DEADLINE_MS,
    federation_headers::AGENT,
];

/// 基础敏感鉴权头（协议专属鉴权头由 `CompiledProtocolTable::all_auth_headers` 动态叠加，不在此硬编码）。
const SENSITIVE_REQUEST_HEADERS: &[&str] = &["authorization", "x-api-key", "x-zenpie-admin-key"];

/// 响应回传给客户端时需剥离的逐跳头。
pub(crate) const DROP_RESPONSE_HEADERS: &[&str] = &[
    "content-length",
    "transfer-encoding",
    "connection",
    "keep-alive",
    "set-cookie",
];

/// 单次请求/响应头改写总字节数上限（64 KiB，10-middleware-and-observer.md）。
const MAX_HEADER_BYTES: usize = 64 * 1024;
/// 单个中间件 `meta` JSON 上限（64 KiB，10-middleware-and-observer.md）。
const MAX_META_BYTES: usize = 64 * 1024;
/// 中间件改写请求体字节数上限（16 MiB，与 axum 入口一致）。
const MAX_REWRITTEN_REQUEST_BYTES: usize = 16 << 20;

/// 观察者停用 / 热重载 / 优雅停机排空与最终 `flush()` 预算（5 秒，10-middleware-and-observer.md）。
pub(crate) const OBSERVER_DRAIN_BUDGET: Duration = Duration::from_secs(5);

pub(crate) fn b64(v: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(v)
}

/// 零堆分配测量 `serde_json::Value` 序列化后的紧凑 JSON 字节数（替代 `serde_json::to_vec` 仅用于测长度）。
pub(crate) fn json_byte_len(v: &Value) -> usize {
    struct CountingWriter(usize);
    impl std::io::Write for CountingWriter {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0 = self.0.saturating_add(buf.len());
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut w = CountingWriter(0);
    if serde_json::to_writer(&mut w, v).is_ok() {
        w.0
    } else {
        usize::MAX
    }
}

/// 统一将 Wasm 线缆格式头数组（`[{"name": ..., "value": "<b64>"}]`）解码为 `HeaderMap`（按谓词筛选保留头）。
pub(crate) fn decode_wire_headers_where(
    raw: Option<&Value>,
    keep: impl Fn(&str) -> bool,
) -> HeaderMap {
    let mut out = HeaderMap::new();
    let Some(list) = raw.and_then(Value::as_array) else {
        return out;
    };
    for h in list {
        let (Some(name), Some(val_b64)) = (
            h.get("name").and_then(Value::as_str),
            h.get("value").and_then(Value::as_str),
        ) else {
            continue;
        };
        if !keep(name) {
            continue;
        }
        let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(val_b64) else {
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

/// 统一将 Wasm 线缆格式头数组（`[{"name": ..., "value": "<b64>"}]`）解码为 `HeaderMap`，按 `drop_headers` 大小写不敏感过滤。
pub(crate) fn decode_wire_headers_filtered(
    raw: Option<&Value>,
    drop_headers: &[&str],
) -> HeaderMap {
    decode_wire_headers_where(raw, |name| {
        !drop_headers.iter().any(|d| d.eq_ignore_ascii_case(name))
    })
}

fn is_protected_header(name: &str) -> bool {
    PROTECTED_HEADERS
        .iter()
        .any(|h| h.eq_ignore_ascii_case(name))
}

pub(crate) fn is_sensitive_request_header(name: &str, extra_auth_headers: &[String]) -> bool {
    SENSITIVE_REQUEST_HEADERS
        .iter()
        .any(|h| h.eq_ignore_ascii_case(name))
        || extra_auth_headers
            .iter()
            .any(|h| h.eq_ignore_ascii_case(name))
}

pub(crate) fn header_map_to_wire(
    headers: &HeaderMap,
    strip_sensitive: bool,
    extra_auth_headers: &[String],
) -> Vec<Value> {
    headers
        .iter()
        .filter(|(k, _)| {
            !strip_sensitive || !is_sensitive_request_header(k.as_str(), extra_auth_headers)
        })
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

/// 检查中间件输出的头列表是否试图新增、篡改或伪造受保护联邦/安全头（10-middleware-and-observer.md）。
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

// ------------------------------------------------------------------ 强制宿主脱敏守门（10-middleware-and-observer.md）

/// 宿主侧强制脱敏（KeyPool 明文 + 额外传入密钥 + 常见静态凭据前缀 + URL 内联认证口令）。
pub(crate) fn redact_observer_text(
    keypools: &HostKeyPools,
    extra_secrets: &[&str],
    text: &str,
) -> String {
    redact_observer_cow(keypools, extra_secrets, text).into_owned()
}

fn redact_observer_cow<'a>(
    keypools: &HostKeyPools,
    extra_secrets: &[&str],
    text: &'a str,
) -> std::borrow::Cow<'a, str> {
    use std::borrow::Cow;
    let kp_redacted = keypools.redact(text);
    let mut cur: Cow<'a, str> = if kp_redacted == text {
        Cow::Borrowed(text)
    } else {
        Cow::Owned(kp_redacted)
    };
    for secret in extra_secrets {
        if secret.len() >= 4 && cur.contains(*secret) {
            cur = Cow::Owned(cur.replace(*secret, "••••"));
        }
    }
    if let Cow::Owned(s) = redact_static_secrets_cow(&cur) {
        cur = Cow::Owned(s);
    }
    if let Cow::Owned(s) = redact_inline_url_credentials_cow(&cur) {
        cur = Cow::Owned(s);
    }
    cur
}

/// 递归就地脱敏 JSON `Value` 中的所有字符串叶子（避免整棵树 `to_string` -> `from_str` 往返解析；无命中的叶子零分配）。
pub(crate) fn redact_value_in_place(
    keypools: &HostKeyPools,
    extra_secrets: &[&str],
    val: &mut Value,
) {
    match val {
        Value::String(s) => {
            if !s.is_empty()
                && let std::borrow::Cow::Owned(redacted) =
                    redact_observer_cow(keypools, extra_secrets, s)
            {
                *s = redacted;
            }
        }
        Value::Array(arr) => {
            for item in arr {
                redact_value_in_place(keypools, extra_secrets, item);
            }
        }
        Value::Object(map) => {
            for v in map.values_mut() {
                redact_value_in_place(keypools, extra_secrets, v);
            }
        }
        _ => {}
    }
}

fn is_token_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.')
}

fn is_bearer_token_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'~' | b'+' | b'/' | b'=' | b':' | b'-')
}

fn is_enc_token_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'=' | b'.' | b'_' | b'-' | b':')
}

/// 统一零正则词法扫描脱敏：`Bearer <token>`、`enc:sync:v1:`、`enc:v1:`、
/// `zpk_` / `zpa_` / `sk-` / `vela_ctrl_` / `ghp_` / `github_pat_` / `tvly-`。
pub(crate) fn redact_static_secrets(input: &str) -> String {
    redact_static_secrets_cow(input).into_owned()
}

fn redact_static_secrets_cow(input: &str) -> std::borrow::Cow<'_, str> {
    let bytes = input.as_bytes();
    let len = bytes.len();
    let mut out: Option<String> = None;
    let mut last_copied = 0usize;
    let mut i = 0;
    while i < len {
        let prev_is_token = i > 0 && is_token_char(bytes[i - 1]);
        if !prev_is_token {
            // 1. 匹配 "Bearer "（大小写不敏感；按字节切片比较，避免多字节 UTF-8 边界 panic）
            if i + 7 < len
                && bytes[i..i + 6].eq_ignore_ascii_case(b"bearer")
                && matches!(bytes[i + 6], b' ' | b'\t')
            {
                let mut start = i + 7;
                while start < len && matches!(bytes[start], b' ' | b'\t') {
                    start += 1;
                }
                let mut end = start;
                while end < len && is_bearer_token_char(bytes[end]) {
                    end += 1;
                }
                if end - start >= 4 {
                    let buf = out.get_or_insert_with(|| String::with_capacity(len));
                    buf.push_str(&input[last_copied..start]);
                    buf.push_str("••••");
                    last_copied = end;
                    i = end;
                    continue;
                }
            }
            let rest = &input[i..];
            // 2. 匹配 enc:sync:v1: / enc:v1:
            let enc_prefix_len = if rest.starts_with("enc:sync:v1:") {
                Some("enc:sync:v1:".len())
            } else if rest.starts_with("enc:v1:") {
                Some("enc:v1:".len())
            } else {
                None
            };
            if let Some(plen) = enc_prefix_len {
                let tok_start = i + plen;
                let mut end = tok_start;
                while end < len && is_enc_token_byte(bytes[end]) {
                    end += 1;
                }
                if end - tok_start >= 4 {
                    let buf = out.get_or_insert_with(|| String::with_capacity(len));
                    buf.push_str(&input[last_copied..i]);
                    buf.push_str("••••");
                    last_copied = end;
                    i = end;
                    continue;
                }
            }
            // 3. 匹配常见 API key / token 前缀
            let matched_prefix = if rest.starts_with("github_pat_") {
                Some(11)
            } else if rest.starts_with("vela_ctrl_") {
                Some(10)
            } else if rest.starts_with("tvly-") {
                Some(5)
            } else if rest.starts_with("zpk_")
                || rest.starts_with("zpa_")
                || rest.starts_with("ghp_")
            {
                Some(4)
            } else if rest.starts_with("sk-") {
                Some(3)
            } else {
                None
            };
            if let Some(plen) = matched_prefix {
                let mut end = i + plen;
                while end < len && is_token_char(bytes[end]) {
                    end += 1;
                }
                if end - (i + plen) >= 4 {
                    let buf = out.get_or_insert_with(|| String::with_capacity(len));
                    buf.push_str(&input[last_copied..i]);
                    buf.push_str("••••");
                    last_copied = end;
                    i = end;
                    continue;
                }
            }
        }
        let ch = input[i..].chars().next().unwrap_or('\0');
        i += ch.len_utf8();
    }
    match out {
        Some(mut buf) => {
            buf.push_str(&input[last_copied..]);
            std::borrow::Cow::Owned(buf)
        }
        None => std::borrow::Cow::Borrowed(input),
    }
}

/// 遮盖文本中 URL 内联认证口令（`scheme://user:pass@host`）。
fn redact_inline_url_credentials_cow(text: &str) -> std::borrow::Cow<'_, str> {
    if !(text.contains("://") && text.contains('@')) {
        return std::borrow::Cow::Borrowed(text);
    }
    let mut out: Option<String> = None;
    let mut last_copied = 0usize;
    let mut i = 0usize;
    let bytes = text.as_bytes();
    while i < bytes.len() {
        if bytes[i].is_ascii_whitespace() {
            i += 1;
            continue;
        }
        let start = i;
        while i < bytes.len() && !bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let token = &text[start..i];
        if token.contains("://") && token.contains('@') {
            let trimmed = token.trim_matches(|c: char| {
                matches!(c, '(' | ')' | '[' | ']' | '"' | '\'' | ',' | ';')
            });
            let redacted = zenpie_x::proxy::redact_proxy_url(trimmed);
            if redacted != trimmed {
                let buf = out.get_or_insert_with(|| String::with_capacity(text.len()));
                buf.push_str(&text[last_copied..start]);
                buf.push_str(&token.replacen(trimmed, &redacted, 1));
                last_copied = i;
            }
        }
    }
    match out {
        Some(mut buf) => {
            buf.push_str(&text[last_copied..]);
            std::borrow::Cow::Owned(buf)
        }
        None => std::borrow::Cow::Borrowed(text),
    }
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
    /// 从 axum `Response` 构造管线响应：已知小体积（`<= 4 MiB`）直接零任务缓冲为 `Body::Bytes`，大/未知体积再走通道流。
    pub(crate) async fn from_axum(resp: Response) -> Self {
        use axum::body::HttpBody as _;
        const FAST_BUFFER_LIMIT: usize = 4 * 1024 * 1024;
        let (parts, axum_body) = resp.into_parts();
        if let Some(exact) = axum_body.size_hint().exact()
            && exact <= FAST_BUFFER_LIMIT as u64
        {
            let body = if exact == 0 {
                Body::empty()
            } else {
                match axum::body::to_bytes(axum_body, FAST_BUFFER_LIMIT).await {
                    Ok(bytes) => Body::from_bytes(bytes),
                    Err(_) => Body::empty(),
                }
            };
            return Self {
                status: parts.status,
                headers: parts.headers,
                body,
                hold: Vec::new(),
                leases: Vec::new(),
            };
        }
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

    /// 转为发回客户端的 axum `Response`（就地清理逐跳头；单块内存响应零流封装直出）。
    pub(crate) fn into_axum(mut self) -> Response {
        for name in DROP_RESPONSE_HEADERS {
            self.headers.remove(*name);
        }
        let axum_body = if self.hold.is_empty() && self.leases.is_empty() {
            match self.body {
                Body::Bytes(chunks) if chunks.is_empty() => AxumBody::empty(),
                Body::Bytes(mut chunks) if chunks.len() == 1 => {
                    AxumBody::from(chunks.pop_front().unwrap_or_default())
                }
                other => AxumBody::from_stream(futures_util::stream::unfold(
                    other,
                    |mut body| async move {
                        match body.next_chunk().await {
                            Some(Ok(chunk)) => Some((Ok::<_, std::io::Error>(chunk), body)),
                            Some(Err(e)) => Some((Err(std::io::Error::other(e.message)), body)),
                            None => None,
                        }
                    },
                )),
            }
        } else {
            let stream = futures_util::stream::unfold(
                (self.body, self.hold, self.leases),
                |(mut body, hold, leases)| async move {
                    match body.next_chunk().await {
                        Some(Ok(chunk)) => {
                            Some((Ok::<_, std::io::Error>(chunk), (body, hold, leases)))
                        }
                        Some(Err(e)) => {
                            Some((Err(std::io::Error::other(e.message)), (body, hold, leases)))
                        }
                        None => None,
                    }
                },
            );
            AxumBody::from_stream(stream)
        };
        let mut resp = Response::new(axum_body);
        *resp.status_mut() = self.status;
        *resp.headers_mut() = self.headers;
        resp
    }
}

/// 中间件执行上下文（10-middleware-and-observer.md，每次调用以 JSON 传入 `ctx`）。
#[derive(Debug, Clone)]
pub(crate) struct MiddlewareContext {
    pub(crate) request_id: String,
    pub(crate) surface: PipelineSurface,
    pub(crate) protocol: Option<String>,
    pub(crate) model_in_path: bool,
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
            "protocol": self.protocol,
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

// ------------------------------------------------------------------ 指标与管线管理器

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

/// 中间件与观察者执行管线管理器（挂载于 `Shared`）。
pub(crate) struct PipelineManager {
    mw_metrics: Mutex<BTreeMap<String, Arc<MiddlewareMetrics>>>,
    obs_metrics: Mutex<BTreeMap<String, Arc<ObserverMetrics>>>,
    obs_workers: tokio::sync::Mutex<BTreeMap<String, ObserverWorker>>,
    obs_targets: arc_swap::ArcSwap<Vec<ObserverTarget>>,
}

impl Default for PipelineManager {
    fn default() -> Self {
        Self {
            mw_metrics: Mutex::new(BTreeMap::new()),
            obs_metrics: Mutex::new(BTreeMap::new()),
            obs_workers: tokio::sync::Mutex::new(BTreeMap::new()),
            obs_targets: arc_swap::ArcSwap::from_pointee(Vec::new()),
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
        let now = now_unix_ms();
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
