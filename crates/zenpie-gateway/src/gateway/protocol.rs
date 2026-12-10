//! 独占 `protocol` 槽位协调器（14-protocol-translation.md、ADR-0010）。
//!
//! - 按激活插件 `(plugin_id, generation)` 缓存 `capabilities()` 转换矩阵，热切换或卸载自动失效；
//! - 通过 [`SlotBus::acquire_exclusive`] 获取数据面租约 [`ExclusiveLease`]，与 [`Retired::drain`]
//!   共享在途计数守卫：单次跨协议请求的 `translate-request` 与 `translate-response` 始终命中同一代，
//!   并在整条流式 SSE 响应结束前保持租约存活；
//! - 维护成功/失败计数器与 `GET/PUT /api/v1/protocol` 运行态视图。

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Bytes;
use axum::http::{HeaderMap, HeaderName, HeaderValue};
use base64::Engine as _;
use serde_json::{Value, json};
use zenpie_api::{
    ProtocolCapabilities, ProtocolConfig, ProtocolLossyMode, ProtocolPair, ProtocolStatus,
    protocol_headers,
};
use zenpie_core::config::ProtocolConfigRecord;
use zenpie_host::Slot;
use zenpie_host::bus::{CallContext, ErrorCode, ExclusiveLease};
use zenpie_host::wasm::{Body, CallOutput, unwrap_result};

use super::{Shared, lock};

/// 单次 `capabilities()` 控制面调用预算。
const CAPS_BUDGET: Duration = Duration::from_secs(10);
/// `translate-request-outcome.meta` 上限（64 KiB，14 规范 §4.3）。
const MAX_META_BYTES: usize = 64 * 1024;
/// 单次转换最多保留的警告条数（14 规范 §4.3）。
const MAX_WARNINGS: usize = 32;
/// 单条警告最大字节数（14 规范 §4.3）。
const MAX_WARNING_BYTES: usize = 256;
/// `X-Zenpie-Translation-Warnings` 响应头长度上限（1 KiB，14 规范 §6.2）。
const MAX_WARNING_HEADER_BYTES: usize = 1024;

/// 规范化协议名称：统一复用 [`zenpie_core::router::normalize_protocol`]（大小写不敏感，去除首尾空白）。
pub(crate) fn normalize_protocol(raw: &str) -> String {
    zenpie_core::router::normalize_protocol(raw)
}

/// 两个协议标识在规范化后是否一致。
pub(crate) fn same_protocol(a: &str, b: &str) -> bool {
    normalize_protocol(a) == normalize_protocol(b)
}

#[derive(Debug, Clone)]
struct CachedCapabilities {
    plugin_id: String,
    generation: u64,
    caps: ProtocolCapabilities,
}

/// 独占 `protocol` 槽位管理器（优先使用显式激活的外部 `Slot::Protocol` 插件，
/// 零 `protocol` 插件安装时开箱启用内置纯 Rust 4 协议编解码器）。
#[derive(Debug, Default)]
pub(crate) struct ProtocolManager {
    cache: Mutex<Option<CachedCapabilities>>,
    translations_ok: AtomicU64,
    translations_failed: AtomicU64,
    builtin_active_streams: Arc<AtomicUsize>,
}

/// 数据面租约：外部 `Slot::Protocol` 插件租约或内置编解码器标记。
pub(crate) enum ProtocolLease {
    Plugin(ExclusiveLease),
    Builtin,
}

/// 协议转换失败分类（14 规范 §3.2）。
#[derive(Debug, Clone)]
pub(crate) enum TranslationError {
    /// 客户端请求触发 `strict` 或非法输入（返回 `400 unsupported_feature`，可尝试下一候选）。
    Rejected(String),
    /// 插件 Trap / Fuel / 超时 / 协议格式异常（响应头未发出前可 Failover，否则 `502 translation_failed`）。
    Failed(String),
}

impl TranslationError {
    pub(crate) fn message(&self) -> &str {
        match self {
            Self::Rejected(m) | Self::Failed(m) => m,
        }
    }
}

/// `translate-request` 的输出。
pub(crate) struct TranslatedRequest {
    pub(crate) lease: ProtocolLease,
    pub(crate) url: String,
    pub(crate) headers: Vec<Value>,
    pub(crate) body: Body,
    pub(crate) meta: Option<Value>,
    pub(crate) warnings: Vec<String>,
    pub(crate) _hold: Option<CallOutput>,
}

/// `translate-response` 的输出。
pub(crate) struct TranslatedResponse {
    pub(crate) status: u16,
    pub(crate) headers: HeaderMap,
    pub(crate) body: Body,
    pub(crate) warnings: Vec<String>,
    pub(crate) hold_output: Option<CallOutput>,
    pub(crate) hold_lease: Option<ExclusiveLease>,
}

fn sanitize_warnings(raw: Option<&Value>) -> Vec<String> {
    let Some(arr) = raw.and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in arr.iter().take(MAX_WARNINGS) {
        let Some(s) = item.as_str().map(str::trim).filter(|s| !s.is_empty()) else {
            continue;
        };
        let clipped = if s.len() > MAX_WARNING_BYTES {
            let mut end = MAX_WARNING_BYTES;
            while end > 0 && !s.is_char_boundary(end) {
                end -= 1;
            }
            &s[..end]
        } else {
            s
        };
        if !out.iter().any(|existing| existing == clipped) {
            out.push(clipped.to_string());
        }
    }
    out
}

/// 把转换警告列表编码为 `X-Zenpie-Translation-Warnings` 响应头值（上限 1 KiB）。
pub(crate) fn format_warning_header(warnings: &[String]) -> Option<HeaderValue> {
    if warnings.is_empty() {
        return None;
    }
    let mut joined = String::new();
    for w in warnings {
        let clean: String = w
            .chars()
            .filter(|c| c.is_ascii_graphic() && *c != ',')
            .collect();
        if clean.is_empty() {
            continue;
        }
        let needed = if joined.is_empty() {
            clean.len()
        } else {
            joined.len() + 1 + clean.len()
        };
        if needed > MAX_WARNING_HEADER_BYTES {
            break;
        }
        if !joined.is_empty() {
            joined.push(',');
        }
        joined.push_str(&clean);
    }
    if joined.is_empty() {
        return None;
    }
    HeaderValue::from_str(&joined).ok()
}

pub(crate) fn attach_warning_header(headers: &mut HeaderMap, warnings: &[String], expose: bool) {
    if !expose {
        return;
    }
    if let Some(val) = format_warning_header(warnings) {
        headers.insert(
            HeaderName::from_static(protocol_headers::TRANSLATION_WARNINGS),
            val,
        );
    }
}

pub(crate) fn config_to_api(rec: &ProtocolConfigRecord) -> ProtocolConfig {
    ProtocolConfig {
        lossy_mode: ProtocolLossyMode::parse(&rec.lossy_mode).unwrap_or_default(),
        expose_warning_header: rec.expose_warning_header,
        max_instances: rec.max_instances,
    }
}

pub(crate) fn config_from_api(cfg: &ProtocolConfig) -> ProtocolConfigRecord {
    ProtocolConfigRecord {
        lossy_mode: cfg.lossy_mode.as_str().to_string(),
        expose_warning_header: cfg.expose_warning_header,
        max_instances: cfg.max_instances,
    }
}

fn normalize_capabilities(mut caps: ProtocolCapabilities) -> ProtocolCapabilities {
    caps.protocols = caps
        .protocols
        .into_iter()
        .map(|p| normalize_protocol(&p))
        .filter(|p| !p.is_empty())
        .collect();
    caps.pairs = caps
        .pairs
        .into_iter()
        .map(|p| ProtocolPair {
            from: normalize_protocol(&p.from),
            to: normalize_protocol(&p.to),
            streaming: p.streaming,
        })
        .filter(|p| !p.from.is_empty() && !p.to.is_empty() && p.from != p.to)
        .collect();
    caps
}

pub(crate) struct TranslateRequestInput<'a> {
    pub(crate) req_ctx: Value,
    pub(crate) method: &'a str,
    pub(crate) url: &'a str,
    pub(crate) headers: Vec<Value>,
    pub(crate) body: Bytes,
    pub(crate) timeout_ms: u64,
}

pub(crate) struct TranslateResponseInput<'a> {
    pub(crate) resp_ctx: Value,
    pub(crate) status: u16,
    pub(crate) headers: Vec<Value>,
    pub(crate) body: Body,
    pub(crate) drop_headers: &'a [&'a str],
}

impl ProtocolManager {
    /// 清空能力缓存（插件停用/重载时可主动调用，代数变化本身也会自动失效）。
    pub(crate) fn invalidate_cache(&self) {
        *lock(&self.cache) = None;
    }

    /// Whether the built-in native Rust 4-protocol codec is serving translations.
    ///
    /// Returns `true` only when no external `Slot::Protocol` plugin is installed on disk; if a
    /// `Slot::Protocol` plugin is installed (whether active or explicitly disabled), external
    /// plugin lifecycle takes precedence.
    pub(crate) fn using_builtin(&self, s: &Shared) -> bool {
        s.bus.active(Slot::Protocol).is_none() && !s.has_installed_slot(Slot::Protocol)
    }

    /// 读取（必要时按当前代刷新）已激活独占 `protocol` 插件或内置编解码器的转换能力矩阵。
    pub(crate) async fn capabilities(
        &self,
        s: &Shared,
    ) -> Option<(String, u64, ProtocolCapabilities)> {
        if self.using_builtin(s) {
            return Some((
                super::protocol_codec::BUILTIN_PROTOCOL_ID.to_string(),
                1,
                super::protocol_codec::builtin_capabilities(),
            ));
        }
        let active = s.bus.active(Slot::Protocol)?;
        if let Some(cached) = lock(&self.cache).as_ref()
            && cached.plugin_id == active.plugin_id
            && cached.generation == active.generation
        {
            return Some((
                cached.plugin_id.clone(),
                cached.generation,
                cached.caps.clone(),
            ));
        }

        let lease = match s.bus.acquire_exclusive(Slot::Protocol).await {
            Ok(l) => l,
            Err(e) => {
                tracing::warn!(error = %e, "获取 protocol 独占槽位租约失败");
                return None;
            }
        };
        let plugin = lease.wasm_plugin()?;
        let out = match plugin
            .call(
                &CallContext::host().with_budget(CAPS_BUDGET),
                "protocol",
                "capabilities",
                b"{}".to_vec(),
            )
            .await
        {
            Ok(out) => out,
            Err(e) => {
                tracing::warn!(plugin = %lease.plugin_id(), error = %e, "查询 protocol.capabilities 失败");
                return None;
            }
        };
        let value = match unwrap_result(out.value.unwrap_or(Value::Null)) {
            Ok(v) => v,
            Err(e) => {
                tracing::warn!(plugin = %lease.plugin_id(), error = %e.message, "protocol.capabilities 返回错误");
                return None;
            }
        };
        let caps = match serde_json::from_value::<ProtocolCapabilities>(value) {
            Ok(c) => normalize_capabilities(c),
            Err(e) => {
                tracing::warn!(plugin = %lease.plugin_id(), error = %e, "解析 protocol.capabilities JSON 失败");
                return None;
            }
        };
        let entry = CachedCapabilities {
            plugin_id: lease.plugin_id().to_string(),
            generation: lease.generation(),
            caps: caps.clone(),
        };
        *lock(&self.cache) = Some(entry);
        Some((lease.plugin_id().to_string(), lease.generation(), caps))
    }

    /// 返回当前激活插件可从入站 `from` 协议转换到达的全部目标协议（保持插件声明顺序）。
    ///
    /// 非对话透传协议（`PASSTHROUGH_PROTOCOLS`）严格限制同协议直通：入站为透传协议时直接返回空集且不查询
    /// `Slot::Protocol`，同时也绝不把透传协议作为跨协议转换目标。
    pub(crate) async fn translatable_targets(&self, s: &Shared, from: &str) -> Vec<String> {
        let norm_from = normalize_protocol(from);
        if zenpie_core::router::is_passthrough_only_protocol(&norm_from) {
            return Vec::new();
        }
        let Some((_, _, caps)) = self.capabilities(s).await else {
            return Vec::new();
        };
        let mut seen = BTreeSet::new();
        let mut targets = Vec::new();
        for pair in &caps.pairs {
            if pair.from == norm_from
                && pair.to != norm_from
                && !zenpie_core::router::is_passthrough_only_protocol(&pair.to)
                && seen.insert(pair.to.clone())
            {
                targets.push(pair.to.clone());
            }
        }
        targets
    }

    /// 执行入站请求转换 `M -> N`，并返回绑定同一插件代或内置编解码器的 [`TranslatedRequest`]。
    pub(crate) async fn translate_request(
        &self,
        s: &Shared,
        ctx: &CallContext,
        input: TranslateRequestInput<'_>,
    ) -> Result<TranslatedRequest, TranslationError> {
        let TranslateRequestInput {
            req_ctx,
            method,
            url,
            headers,
            body,
            timeout_ms,
        } = input;
        if self.using_builtin(s) {
            return match super::protocol_codec::translate_request(&req_ctx, &headers, &body) {
                Ok(out) => Ok(TranslatedRequest {
                    lease: ProtocolLease::Builtin,
                    url: out.url,
                    headers: out.headers,
                    body: out.body,
                    meta: out.meta,
                    warnings: out.warnings,
                    _hold: None,
                }),
                Err(e) => {
                    if matches!(e, TranslationError::Failed(_)) {
                        self.translations_failed.fetch_add(1, Ordering::Relaxed);
                    }
                    Err(e)
                }
            };
        }
        let lease = s.bus.acquire_exclusive(Slot::Protocol).await.map_err(|e| {
            self.translations_failed.fetch_add(1, Ordering::Relaxed);
            TranslationError::Failed(format!("无法获取 protocol 槽位：{e}"))
        })?;
        let Some(plugin) = lease.wasm_plugin() else {
            self.translations_failed.fetch_add(1, Ordering::Relaxed);
            return Err(TranslationError::Failed(
                "当前 protocol 槽位后端不支持数据面 BodyHandle".into(),
            ));
        };
        let method_owned = method.to_string();
        let url_owned = url.to_string();
        let out = plugin
            .call_with_bodies(
                ctx,
                "protocol",
                "translate-request",
                vec![Body::from_bytes(body)],
                move |h| {
                    serde_json::to_vec(&json!({
                        "ctx": req_ctx,
                        "req": {
                            "method": method_owned,
                            "url": url_owned,
                            "headers": headers,
                            "body": h[0],
                            "timeout-ms": timeout_ms,
                        }
                    }))
                    .unwrap_or_default()
                },
            )
            .await
            .map_err(|e| {
                self.translations_failed.fetch_add(1, Ordering::Relaxed);
                TranslationError::Failed(e.to_string())
            })?;
        let outcome = unwrap_result(out.value.clone().unwrap_or(Value::Null)).map_err(|e| {
            if e.code == ErrorCode::InvalidInput {
                TranslationError::Rejected(e.message)
            } else {
                self.translations_failed.fetch_add(1, Ordering::Relaxed);
                TranslationError::Failed(e.message)
            }
        })?;
        let req_obj = outcome.get("req").ok_or_else(|| {
            TranslationError::Failed("translate-request 返回缺少 req 字段".into())
        })?;
        let out_url = req_obj
            .get("url")
            .and_then(Value::as_str)
            .filter(|u| !u.is_empty())
            .ok_or_else(|| {
                self.translations_failed.fetch_add(1, Ordering::Relaxed);
                TranslationError::Failed("translate-request 返回缺少有效 req.url".into())
            })?
            .to_string();
        let out_headers = req_obj
            .get("headers")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let out_body = match req_obj.get("body").and_then(Value::as_u64) {
            Some(h) => out.take_body(h as u32).unwrap_or_else(Body::empty),
            None => Body::empty(),
        };
        let meta = outcome.get("meta").filter(|v| !v.is_null()).cloned();
        if let Some(m) = &meta
            && serde_json::to_vec(m).map_or(0, |b| b.len()) > MAX_META_BYTES
        {
            self.translations_failed.fetch_add(1, Ordering::Relaxed);
            return Err(TranslationError::Failed(format!(
                "translate-request meta 超过上限 {MAX_META_BYTES} 字节"
            )));
        }
        let warnings = sanitize_warnings(outcome.get("warnings"));
        Ok(TranslatedRequest {
            lease: ProtocolLease::Plugin(lease),
            url: out_url,
            headers: out_headers,
            body: out_body,
            meta,
            warnings,
            _hold: Some(out),
        })
    }

    /// 使用与请求转换同一代的 [`ProtocolLease`] 执行响应转换 `N -> M`（支持流式 SSE 管道）。
    pub(crate) async fn translate_response(
        &self,
        lease: ProtocolLease,
        ctx: &CallContext,
        input: TranslateResponseInput<'_>,
    ) -> Result<TranslatedResponse, TranslationError> {
        let TranslateResponseInput {
            resp_ctx,
            status,
            headers,
            body,
            drop_headers,
        } = input;
        let lease = match lease {
            ProtocolLease::Builtin => {
                return match super::protocol_codec::translate_response(
                    &resp_ctx,
                    status,
                    &headers,
                    body,
                    drop_headers,
                    &self.builtin_active_streams,
                )
                .await
                {
                    Ok(out) => {
                        self.translations_ok.fetch_add(1, Ordering::Relaxed);
                        Ok(TranslatedResponse {
                            status: out.status,
                            headers: out.headers,
                            body: out.body,
                            warnings: out.warnings,
                            hold_output: None,
                            hold_lease: None,
                        })
                    }
                    Err(e) => {
                        self.translations_failed.fetch_add(1, Ordering::Relaxed);
                        Err(e)
                    }
                };
            }
            ProtocolLease::Plugin(l) => l,
        };
        let Some(plugin) = lease.wasm_plugin() else {
            self.translations_failed.fetch_add(1, Ordering::Relaxed);
            return Err(TranslationError::Failed(
                "当前 protocol 槽位后端不支持数据面 BodyHandle".into(),
            ));
        };
        let out = plugin
            .call_with_bodies(
                ctx,
                "protocol",
                "translate-response",
                vec![body],
                move |h| {
                    serde_json::to_vec(&json!({
                        "ctx": resp_ctx,
                        "resp": {
                            "status": status,
                            "headers": headers,
                            "body": h[0],
                        }
                    }))
                    .unwrap_or_default()
                },
            )
            .await
            .map_err(|e| {
                self.translations_failed.fetch_add(1, Ordering::Relaxed);
                TranslationError::Failed(e.to_string())
            })?;
        let outcome = unwrap_result(out.value.clone().unwrap_or(Value::Null)).map_err(|e| {
            self.translations_failed.fetch_add(1, Ordering::Relaxed);
            TranslationError::Failed(e.message)
        })?;
        let resp_obj = outcome.get("resp").ok_or_else(|| {
            self.translations_failed.fetch_add(1, Ordering::Relaxed);
            TranslationError::Failed("translate-response 返回缺少 resp 字段".into())
        })?;
        let out_status = resp_obj
            .get("status")
            .and_then(Value::as_u64)
            .unwrap_or(u64::from(status)) as u16;
        let out_body_handle = resp_obj.get("body").and_then(Value::as_u64).unwrap_or(0) as u32;
        let out_body = out.take_body(out_body_handle).unwrap_or_else(Body::empty);
        let mut out_headers = HeaderMap::new();
        if let Some(list) = resp_obj.get("headers").and_then(Value::as_array) {
            for h in list {
                let (Some(name), Some(val_b64)) = (
                    h.get("name").and_then(Value::as_str),
                    h.get("value").and_then(Value::as_str),
                ) else {
                    continue;
                };
                if drop_headers.iter().any(|d| d.eq_ignore_ascii_case(name)) {
                    continue;
                }
                let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(val_b64) else {
                    continue;
                };
                if let (Ok(n), Ok(v)) = (
                    HeaderName::from_bytes(name.as_bytes()),
                    HeaderValue::from_bytes(&bytes),
                ) {
                    out_headers.append(n, v);
                }
            }
        }
        let warnings = sanitize_warnings(outcome.get("warnings"));
        self.translations_ok.fetch_add(1, Ordering::Relaxed);
        Ok(TranslatedResponse {
            status: out_status,
            headers: out_headers,
            body: out_body,
            warnings,
            hold_output: Some(out),
            hold_lease: Some(lease),
        })
    }

    /// 供 `GET /api/v1/protocol` 返回的完整运行态快照。
    pub(crate) async fn status(&self, s: &Shared) -> ProtocolStatus {
        let cfg = config_to_api(&s.config().protocol);
        if self.using_builtin(s) {
            return ProtocolStatus {
                active_plugin: Some(super::protocol_codec::BUILTIN_PROTOCOL_ID.to_string()),
                generation: Some(1),
                capabilities: Some(super::protocol_codec::builtin_capabilities()),
                max_instances: cfg.max_instances,
                config: cfg,
                active_streams: self.builtin_active_streams.load(Ordering::Relaxed),
                translations_ok: self.translations_ok.load(Ordering::Relaxed),
                translations_failed: self.translations_failed.load(Ordering::Relaxed),
            };
        }
        let active = s.bus.active(Slot::Protocol);
        let caps = self.capabilities(s).await;
        let (active_streams, max_instances) = if let Some(ref a) = active
            && let Ok(plugin) = s.loader.plugin(&a.plugin_id).await
        {
            (plugin.active_calls(), plugin.max_instances())
        } else {
            (0, cfg.max_instances)
        };
        ProtocolStatus {
            active_plugin: active.as_ref().map(|a| a.plugin_id.clone()),
            generation: active.as_ref().map(|a| a.generation),
            capabilities: caps.map(|(_, _, c)| c),
            config: cfg,
            active_streams,
            max_instances,
            translations_ok: self.translations_ok.load(Ordering::Relaxed),
            translations_failed: self.translations_failed.load(Ordering::Relaxed),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_protocol_reuses_core_canonical_aliases() {
        for (raw, expected) in [
            ("openai", "openai_chat"),
            ("OpenAI_Chat", "openai_chat"),
            ("openai-chat", "openai_chat"),
            ("chat", "openai_chat"),
            ("responses", "openai_responses"),
            ("OPENAI_RESPONSES", "openai_responses"),
            ("anthropic", "anthropic"),
            ("Claude", "anthropic"),
            ("gemini", "gemini"),
            ("google", "gemini"),
            ("embeddings", "embeddings"),
            (" Embedding ", "embeddings"),
            ("openai_embeddings", "embeddings"),
            ("OPENAI-EMBEDDINGS", "embeddings"),
            ("rerank", "rerank"),
            ("reranking", "rerank"),
            ("openai_rerank", "rerank"),
            ("cohere_rerank", "rerank"),
            ("systemone", "systemone"),
            ("system_one", "systemone"),
            ("system-one", "systemone"),
            ("decisions", "systemone"),
            ("decision", "systemone"),
            ("JEV", "systemone"),
        ] {
            assert_eq!(normalize_protocol(raw), expected, "alias `{raw}`");
        }
        assert!(same_protocol("OPENAI-EMBEDDINGS", "embedding"));
        assert!(same_protocol("cohere_rerank", "reranking"));
        assert!(same_protocol("JEV", "decisions"));
        assert!(!same_protocol("embeddings", "openai_chat"));
    }

    #[test]
    fn builtin_codec_capabilities_stay_strictly_4x4_chat_protocols() {
        let caps = super::super::protocol_codec::builtin_capabilities();
        assert_eq!(
            caps.protocols,
            zenpie_core::router::CHAT_PROTOCOLS
                .iter()
                .map(|s| (*s).to_string())
                .collect::<Vec<_>>()
        );
        assert_eq!(caps.pairs.len(), 12);
        for pair in &caps.pairs {
            assert!(zenpie_core::router::is_chat_protocol(&pair.from));
            assert!(zenpie_core::router::is_chat_protocol(&pair.to));
            assert!(!zenpie_core::router::is_passthrough_only_protocol(
                &pair.from
            ));
            assert!(!zenpie_core::router::is_passthrough_only_protocol(&pair.to));
        }
    }
}
