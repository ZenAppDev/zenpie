//! 独占 `protocol` 槽位协调器与动态协议路由表（12-protocol-translation.md、ADR-0010）。
//!
//! - 彻底退役宿主内置 `protocol_codec`，跨协议转换、推理强度改写与 WebSearch 模拟编解码统一委托
//!   激活的独占 `Slot::Protocol` 插件（`core/protocol-bridge`）；同协议直通走零拷贝 `BodyHandle` 管道；
//! - 按激活插件 `(plugin_id, generation)` 缓存 `capabilities()` 转换矩阵与动态端点路由表，热切换或卸载自动失效；
//! - 通过 [`SlotBus::acquire_exclusive`] 获取数据面租约 [`ExclusiveLease`]，与 [`Retired::drain`]
//!   共享在途计数守卫：单次跨协议请求的 `translate-request` 与 `translate-response` 始终命中同一代，
//!   并在整条流式 SSE 响应结束前保持租约存活；
//! - 维护成功/失败计数器与 `GET/PUT /api/v1/protocol` 运行态视图。

pub(crate) mod table;
pub(crate) mod telemetry_spec;
#[cfg(test)]
pub(crate) mod tests;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Bytes;
use axum::http::{HeaderMap, HeaderName, HeaderValue};
use base64::Engine as _;
use serde_json::{Value, json};
use zenpie_api::{
    PluginState, ProtocolCapabilities, ProtocolConfig, ProtocolEndpointSpec, ProtocolLossyMode,
    ProtocolPair, ProtocolStatus, protocol_headers,
};
use zenpie_core::config::ProtocolConfigRecord;
use zenpie_host::Slot;
use zenpie_host::bus::{CallContext, ErrorCode, ExclusiveLease};
use zenpie_host::wasm::{Body, CallOutput, unwrap_result};

pub(crate) use self::table::{
    EndpointLookup, ErrorStyle, InboundProtocol, PathModelTarget, advertised_endpoints,
    lookup_endpoint, merge_endpoint_specs, normalize_endpoint_spec, sanitize_query_api_key,
    validate_path_model,
};
use self::telemetry_spec::parse_telemetry_specs;
pub(crate) use self::telemetry_spec::{
    InputNormalization, JsonMatchRule, MergeMode, TelemetrySpec, TokenExpr, ToolCallRule,
    WebSearchRule,
};
use super::{Shared, lock};

/// 单次 `capabilities()` 控制面调用预算。
const CAPS_BUDGET: Duration = Duration::from_secs(10);
/// `translate-request-outcome.meta` 上限（64 KiB，12-protocol-translation.md）。
const MAX_META_BYTES: usize = 64 * 1024;
/// 单次转换最多保留的警告条数（12-protocol-translation.md）。
const MAX_WARNINGS: usize = 32;
/// 单条警告最大字节数（12-protocol-translation.md）。
const MAX_WARNING_BYTES: usize = 256;
/// `X-Zenpie-Translation-Warnings` 响应头长度上限（1 KiB，12-protocol-translation.md）。
const MAX_WARNING_HEADER_BYTES: usize = 1024;

/// 规范化协议名称：统一复用 [`zenpie_x::protocol::normalize_protocol`]（大小写不敏感，去除首尾空白）。
pub(crate) use zenpie_x::protocol::normalize_protocol;

/// 两个协议标识在规范化后是否一致。
pub(crate) fn same_protocol(a: &str, b: &str) -> bool {
    normalize_protocol(a) == normalize_protocol(b)
}

#[derive(Debug, Clone)]
struct CachedCapabilities {
    plugin_id: String,
    generation: u64,
    caps: ProtocolCapabilities,
    telemetry_specs: BTreeMap<String, Arc<TelemetrySpec>>,
}

/// 独占 `protocol` 槽位管理器（纯插件化：无内置 `protocol_codec` 兜底）。
#[derive(Debug, Default)]
pub(crate) struct ProtocolManager {
    cache: Mutex<Option<CachedCapabilities>>,
    provider_endpoints: Mutex<Option<Vec<ProtocolEndpointSpec>>>,
    translations_ok: AtomicU64,
    translations_failed: AtomicU64,
}

/// 数据面租约：独占 `Slot::Protocol` 插件租约。
pub(crate) struct ProtocolLease(pub(crate) ExclusiveLease);

/// 协议转换失败分类（12-protocol-translation.md）。
#[derive(Debug, Clone)]
pub(crate) enum TranslationError {
    /// 未安装或未激活 `Slot::Protocol` 插件（返回 `503 protocol_plugin_required` 及中文引导）。
    PluginRequired(String),
    /// 客户端请求触发 `strict` 或非法输入（返回 `400 unsupported_feature`，可尝试下一候选）。
    Rejected(String),
    /// 插件 Trap / Fuel / 超时 / 协议格式异常（响应头未发出前可 Failover，否则 `502 translation_failed`）。
    Failed(String),
}

impl TranslationError {
    pub(crate) fn message(&self) -> &str {
        match self {
            Self::PluginRequired(m) | Self::Rejected(m) | Self::Failed(m) => m,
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

/// 控制面 `translate-request` 扩展操作输入（`inspect-inbound` / `prepare-same-protocol` / `ws-append-round`）。
pub(crate) struct ControlRequestInput<'a> {
    pub(crate) op: &'a str,
    pub(crate) req_ctx: Value,
    pub(crate) url: &'a str,
    pub(crate) headers: Vec<Value>,
    pub(crate) body: Bytes,
}

/// 控制面 `translate-request` 扩展操作输出（`inspect-inbound` / `prepare-same-protocol` / `ws-append-round`）。
pub(crate) struct ControlRequestOutput {
    pub(crate) body: Bytes,
    pub(crate) meta: Value,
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
    caps.endpoints = caps
        .endpoints
        .into_iter()
        .map(normalize_endpoint_spec)
        .filter(|e| !e.id.is_empty())
        .collect();
    caps
}

/// 生成未激活 `Slot::Protocol` 插件时的可操作中文错误文案。
pub(crate) fn missing_protocol_plugin_message(s: &Shared, from: &str, to: &str) -> String {
    if s.has_installed_slot(Slot::Protocol) {
        let pid = s
            .plugin_infos()
            .into_iter()
            .find(|info| info.slots.iter().any(|sl| sl.slot == "protocol"))
            .map(|info| info.id)
            .unwrap_or_else(|| "protocol".into());
        format!(
            "跨协议转换（{from} → {to}）需要启用协议转换插件：检测到已安装但未启用，请在「插件管理」中启用 {pid}，或改用同协议模型"
        )
    } else {
        format!(
            "跨协议转换（{from} → {to}）需要协议转换插件（protocol 槽位）：请在「插件管理」中安装并启用协议转换插件，或改用同协议模型"
        )
    }
}

fn is_unsupported_control_op(code: ErrorCode, msg: &str) -> bool {
    if code == ErrorCode::Unsupported {
        return true;
    }
    let lower = msg.to_ascii_lowercase();
    code == ErrorCode::InvalidInput
        && (lower.contains("unsupported protocol")
            || lower.contains("unknown op")
            || lower.contains("invalid protocol"))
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

fn decode_mock_body(val: Option<&Value>) -> Bytes {
    match val {
        Some(Value::String(s)) => {
            if let Ok(raw) = base64::engine::general_purpose::STANDARD.decode(s) {
                Bytes::from(raw)
            } else {
                Bytes::from(s.clone().into_bytes())
            }
        }
        Some(other) if !other.is_null() => {
            Bytes::from(serde_json::to_vec(other).unwrap_or_default())
        }
        _ => Bytes::new(),
    }
}

impl ProtocolManager {
    /// 清空能力与端点缓存（插件停用/重载时主动调用，代数变化本身也会自动失效）。
    pub(crate) fn invalidate_cache(&self) {
        *lock(&self.cache) = None;
        *lock(&self.provider_endpoints) = None;
    }

    /// 清空已缓存的供应商动态端点描述。
    pub(crate) fn invalidate_provider_endpoints(&self) {
        *lock(&self.provider_endpoints) = None;
    }

    /// 收集活跃 `Slot::Provider` 插件显式声明的自定义入站端点（经磁盘元数据缓存，零强制唤醒休眠插件）。
    async fn provider_declared_endpoints(&self, s: &Shared) -> Vec<ProtocolEndpointSpec> {
        if let Some(cached) = lock(&self.provider_endpoints).as_ref() {
            return cached.clone();
        }
        let provider_ids: Vec<String> = s
            .plugin_infos()
            .into_iter()
            .filter(|info| {
                matches!(info.state, PluginState::Active { .. })
                    && info.slots.iter().any(|sl| sl.slot == "provider")
            })
            .map(|info| info.id)
            .collect();
        let mut specs = Vec::new();
        for plugin_id in provider_ids {
            let Ok(Value::Array(items)) = s
                .loader
                .call_cached_metadata(
                    &plugin_id,
                    &CallContext::host().with_budget(CAPS_BUDGET),
                    "provider",
                    "list-providers",
                    b"{}",
                )
                .await
            else {
                continue;
            };
            for item in items {
                if let Some(arr) = item.get("endpoints").and_then(Value::as_array) {
                    for ep in arr {
                        if let Ok(parsed) =
                            serde_json::from_value::<ProtocolEndpointSpec>(ep.clone())
                        {
                            specs.push(normalize_endpoint_spec(parsed));
                        }
                    }
                }
            }
        }
        *lock(&self.provider_endpoints) = Some(specs.clone());
        specs
    }

    /// 解析当前生效的动态端点表与可跨协议转换的协议 ID 集合。
    pub(crate) async fn active_endpoint_specs(
        &self,
        s: &Shared,
    ) -> (Vec<ProtocolEndpointSpec>, Vec<String>) {
        let caps = self.capabilities(s).await.map(|(_, _, c)| c);
        let proto_specs = caps.as_ref().map(|c| c.endpoints.as_slice()).unwrap_or(&[]);
        let translatable_ids = caps
            .as_ref()
            .map(|c| c.protocols.clone())
            .unwrap_or_default();
        let prov_specs = self.provider_declared_endpoints(s).await;
        (
            merge_endpoint_specs(proto_specs, &prov_specs),
            translatable_ids,
        )
    }

    /// 按动态协议路由表解析入站请求 `(method, path, raw_query)`。
    pub(crate) async fn resolve_inbound_endpoint(
        &self,
        s: &Shared,
        method: &str,
        path: &str,
        raw_query: Option<&str>,
    ) -> EndpointLookup {
        let (specs, translatable_ids) = self.active_endpoint_specs(s).await;
        lookup_endpoint(&specs, &translatable_ids, method, path, raw_query)
    }

    /// 返回 `GET /` 对外宣称的动态推理端点清单。
    pub(crate) async fn advertised_endpoints(&self, s: &Shared) -> Vec<String> {
        let (specs, _) = self.active_endpoint_specs(s).await;
        advertised_endpoints(&specs)
    }

    /// 读取（必要时按当前代刷新）已激活独占 `protocol` 插件的缓存能力项。
    async fn capabilities_entry(&self, s: &Shared) -> Option<CachedCapabilities> {
        let active = s.bus.active(Slot::Protocol)?;
        if let Some(cached) = lock(&self.cache).as_ref()
            && cached.plugin_id == active.plugin_id
            && cached.generation == active.generation
        {
            return Some(cached.clone());
        }

        let lease = match s.bus.acquire_exclusive(Slot::Protocol).await {
            Ok(l) => l,
            Err(e) => {
                tracing::warn!(error = %e, "获取 protocol 独占槽位租约失败");
                return None;
            }
        };
        let value = if let Some(plugin) = lease.wasm_plugin() {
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
            match unwrap_result(out.value.unwrap_or(Value::Null)) {
                Ok(v) => v,
                Err(e) => {
                    tracing::warn!(plugin = %lease.plugin_id(), error = %e.message, "protocol.capabilities 返回错误");
                    return None;
                }
            }
        } else {
            let raw = match lease
                .invoke(
                    &CallContext::host().with_budget(CAPS_BUDGET),
                    "capabilities",
                    b"{}",
                )
                .await
            {
                Ok(bytes) => bytes,
                Err(e) => {
                    tracing::warn!(plugin = %lease.plugin_id(), error = %e, "mock protocol.capabilities 失败");
                    return None;
                }
            };
            serde_json::from_slice::<Value>(&raw).unwrap_or(Value::Null)
        };
        let telemetry_specs = parse_telemetry_specs(&value);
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
            caps,
            telemetry_specs,
        };
        *lock(&self.cache) = Some(entry.clone());
        Some(entry)
    }

    /// 读取（必要时按当前代刷新）已激活独占 `protocol` 插件的转换能力矩阵。
    pub(crate) async fn capabilities(
        &self,
        s: &Shared,
    ) -> Option<(String, u64, ProtocolCapabilities)> {
        self.capabilities_entry(s)
            .await
            .map(|e| (e.plugin_id, e.generation, e.caps))
    }

    /// 按激活插件缓存读取指定协议的声明式遥测规格（流式热路径零 Wasm 调用）。
    pub(crate) async fn telemetry_spec(
        &self,
        s: &Shared,
        protocol_id: &str,
    ) -> Option<Arc<TelemetrySpec>> {
        let norm = normalize_protocol(protocol_id);
        let entry = self.capabilities_entry(s).await?;
        entry.telemetry_specs.get(&norm).cloned()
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

    /// 执行入站请求转换 `M -> N`，并返回绑定同一插件代的 [`TranslatedRequest`]。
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
        if s.bus.active(Slot::Protocol).is_none() {
            let from = req_ctx
                .get("from_protocol")
                .and_then(Value::as_str)
                .unwrap_or("unknown");
            let to = req_ctx
                .get("to_protocol")
                .and_then(Value::as_str)
                .unwrap_or("unknown");
            return Err(TranslationError::PluginRequired(
                missing_protocol_plugin_message(s, from, to),
            ));
        }
        let lease = s.bus.acquire_exclusive(Slot::Protocol).await.map_err(|e| {
            self.translations_failed.fetch_add(1, Ordering::Relaxed);
            TranslationError::Failed(format!("无法获取 protocol 槽位：{e}"))
        })?;
        let method_owned = method.to_string();
        let url_owned = if url.is_empty() {
            "/".to_string()
        } else {
            url.to_string()
        };
        if let Some(plugin) = lease.wasm_plugin() {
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
            return Ok(TranslatedRequest {
                lease: ProtocolLease(lease),
                url: out_url,
                headers: out_headers,
                body: out_body,
                meta,
                warnings,
                _hold: Some(out),
            });
        }

        // Mock SlotHandler 路径（仅用于进程内单测，无 Wasm BodyHandle）
        let payload = serde_json::to_vec(&json!({
            "ctx": req_ctx,
            "req": {
                "method": method_owned,
                "url": url_owned,
                "headers": headers,
                "body": base64::engine::general_purpose::STANDARD.encode(&body),
                "timeout-ms": timeout_ms,
            }
        }))
        .unwrap_or_default();
        let raw = lease
            .invoke(ctx, "translate-request", &payload)
            .await
            .map_err(|e| {
                let pe = e.into_plugin_error();
                if pe.code == ErrorCode::InvalidInput {
                    TranslationError::Rejected(pe.message)
                } else {
                    self.translations_failed.fetch_add(1, Ordering::Relaxed);
                    TranslationError::Failed(pe.message)
                }
            })?;
        let val: Value = serde_json::from_slice(&raw).map_err(|e| {
            TranslationError::Failed(format!("mock translate-request JSON 无效：{e}"))
        })?;
        let outcome = unwrap_result(val).map_err(|e| {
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
            .unwrap_or("/")
            .to_string();
        let out_headers = req_obj
            .get("headers")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let out_body = Body::from_bytes(decode_mock_body(req_obj.get("body")));
        let meta = outcome.get("meta").filter(|v| !v.is_null()).cloned();
        let warnings = sanitize_warnings(outcome.get("warnings"));
        Ok(TranslatedRequest {
            lease: ProtocolLease(lease),
            url: out_url,
            headers: out_headers,
            body: out_body,
            meta,
            warnings,
            _hold: None,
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
        let lease = lease.0;
        if let Some(plugin) = lease.wasm_plugin() {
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
            let out_headers = decode_wire_response_headers(resp_obj.get("headers"), drop_headers);
            let warnings = sanitize_warnings(outcome.get("warnings"));
            self.translations_ok.fetch_add(1, Ordering::Relaxed);
            return Ok(TranslatedResponse {
                status: out_status,
                headers: out_headers,
                body: out_body,
                warnings,
                hold_output: Some(out),
                hold_lease: Some(lease),
            });
        }

        // Mock SlotHandler 路径（仅用于进程内单测）
        let raw_body = body.collect().await.unwrap_or_default();
        let payload = serde_json::to_vec(&json!({
            "ctx": resp_ctx,
            "resp": {
                "status": status,
                "headers": headers,
                "body": base64::engine::general_purpose::STANDARD.encode(&raw_body),
            }
        }))
        .unwrap_or_default();
        let raw = lease
            .invoke(ctx, "translate-response", &payload)
            .await
            .map_err(|e| {
                self.translations_failed.fetch_add(1, Ordering::Relaxed);
                TranslationError::Failed(e.to_string())
            })?;
        let val: Value = serde_json::from_slice(&raw).map_err(|e| {
            self.translations_failed.fetch_add(1, Ordering::Relaxed);
            TranslationError::Failed(format!("mock translate-response JSON 无效：{e}"))
        })?;
        let outcome = unwrap_result(val).map_err(|e| {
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
        let out_body = Body::from_bytes(decode_mock_body(resp_obj.get("body")));
        let out_headers = decode_wire_response_headers(resp_obj.get("headers"), drop_headers);
        let warnings = sanitize_warnings(outcome.get("warnings"));
        self.translations_ok.fetch_add(1, Ordering::Relaxed);
        Ok(TranslatedResponse {
            status: out_status,
            headers: out_headers,
            body: out_body,
            warnings,
            hold_output: None,
            hold_lease: Some(lease),
        })
    }

    /// 调用 `Slot::Protocol` 的请求侧控制操作（`inspect-inbound` / `prepare-same-protocol` / `ws-append-round`）。
    ///
    /// 未激活协议插件、或当前协议插件未实现该控制操作时优雅返回 `Ok(None)`，绝不阻断同协议直通。
    pub(crate) async fn call_request_control_op(
        &self,
        s: &Shared,
        ctx: &CallContext,
        input: ControlRequestInput<'_>,
    ) -> Result<Option<ControlRequestOutput>, TranslationError> {
        let ControlRequestInput {
            op,
            mut req_ctx,
            url,
            headers,
            body,
        } = input;
        if s.bus.active(Slot::Protocol).is_none() {
            return Ok(None);
        }
        if let Some(obj) = req_ctx.as_object_mut() {
            obj.insert("op".into(), json!(op));
        }
        let lease = match s.bus.acquire_exclusive(Slot::Protocol).await {
            Ok(l) => l,
            Err(_) => return Ok(None),
        };
        let url_owned = if url.is_empty() {
            "/".to_string()
        } else {
            url.to_string()
        };
        if let Some(plugin) = lease.wasm_plugin() {
            let out = match plugin
                .call_with_bodies(
                    ctx,
                    "protocol",
                    "translate-request",
                    vec![Body::from_bytes(body)],
                    move |h| {
                        serde_json::to_vec(&json!({
                            "ctx": req_ctx,
                            "req": {
                                "method": "POST",
                                "url": url_owned,
                                "headers": headers,
                                "body": h[0],
                                "timeout-ms": 60_000,
                            }
                        }))
                        .unwrap_or_default()
                    },
                )
                .await
            {
                Ok(o) => o,
                Err(e) => return Err(TranslationError::Failed(e.to_string())),
            };
            let outcome = match unwrap_result(out.value.clone().unwrap_or(Value::Null)) {
                Ok(v) => v,
                Err(e) if is_unsupported_control_op(e.code, &e.message) => return Ok(None),
                Err(e) => return Err(TranslationError::Failed(e.message)),
            };
            let req_obj = outcome.get("req").cloned().unwrap_or(Value::Null);
            let out_body = match req_obj.get("body").and_then(Value::as_u64) {
                Some(h) => out
                    .take_body(h as u32)
                    .unwrap_or_else(Body::empty)
                    .collect()
                    .await
                    .map(Bytes::from)
                    .unwrap_or_default(),
                None => Bytes::new(),
            };
            let meta = outcome.get("meta").cloned().unwrap_or(Value::Null);
            return Ok(Some(ControlRequestOutput {
                body: out_body,
                meta,
            }));
        }

        let payload = serde_json::to_vec(&json!({
            "ctx": req_ctx,
            "req": {
                "method": "POST",
                "url": url_owned,
                "headers": headers,
                "body": base64::engine::general_purpose::STANDARD.encode(&body),
                "timeout-ms": 60_000,
            }
        }))
        .unwrap_or_default();
        let raw = match lease.invoke(ctx, "translate-request", &payload).await {
            Ok(b) => b,
            Err(e) => {
                let pe = e.into_plugin_error();
                if is_unsupported_control_op(pe.code, &pe.message) {
                    return Ok(None);
                }
                return Err(TranslationError::Failed(pe.message));
            }
        };
        let val: Value = serde_json::from_slice(&raw).unwrap_or(Value::Null);
        let outcome = match unwrap_result(val) {
            Ok(v) => v,
            Err(e) if is_unsupported_control_op(e.code, &e.message) => return Ok(None),
            Err(e) => return Err(TranslationError::Failed(e.message)),
        };
        let req_obj = outcome.get("req").cloned().unwrap_or(Value::Null);
        Ok(Some(ControlRequestOutput {
            body: decode_mock_body(req_obj.get("body")),
            meta: outcome.get("meta").cloned().unwrap_or(Value::Null),
        }))
    }

    /// 调用 `Slot::Protocol` 的响应侧控制操作（`parse-effort-refusal` / `ws-parse-emit-round` / `ws-emit-searches` / `ws-finish`）。
    pub(crate) async fn call_response_control_op(
        &self,
        s: &Shared,
        ctx: &CallContext,
        op: &str,
        mut resp_ctx: Value,
        body: Bytes,
    ) -> Result<Option<Bytes>, TranslationError> {
        if s.bus.active(Slot::Protocol).is_none() {
            return Ok(None);
        }
        if let Some(obj) = resp_ctx.as_object_mut() {
            obj.insert("op".into(), json!(op));
        }
        let lease = match s.bus.acquire_exclusive(Slot::Protocol).await {
            Ok(l) => l,
            Err(_) => return Ok(None),
        };
        if let Some(plugin) = lease.wasm_plugin() {
            let out = match plugin
                .call_with_bodies(
                    ctx,
                    "protocol",
                    "translate-response",
                    vec![Body::from_bytes(body)],
                    move |h| {
                        serde_json::to_vec(&json!({
                            "ctx": resp_ctx,
                            "resp": {
                                "status": 200,
                                "headers": [],
                                "body": h[0],
                            }
                        }))
                        .unwrap_or_default()
                    },
                )
                .await
            {
                Ok(o) => o,
                Err(e) => return Err(TranslationError::Failed(e.to_string())),
            };
            let outcome = match unwrap_result(out.value.clone().unwrap_or(Value::Null)) {
                Ok(v) => v,
                Err(e) if is_unsupported_control_op(e.code, &e.message) => return Ok(None),
                Err(e) => return Err(TranslationError::Failed(e.message)),
            };
            let resp_obj = outcome.get("resp").cloned().unwrap_or(Value::Null);
            let bytes = match resp_obj.get("body").and_then(Value::as_u64) {
                Some(h) => out
                    .take_body(h as u32)
                    .unwrap_or_else(Body::empty)
                    .collect()
                    .await
                    .map(Bytes::from)
                    .unwrap_or_default(),
                None => Bytes::new(),
            };
            return Ok(Some(bytes));
        }

        let payload = serde_json::to_vec(&json!({
            "ctx": resp_ctx,
            "resp": {
                "status": 200,
                "headers": [],
                "body": base64::engine::general_purpose::STANDARD.encode(&body),
            }
        }))
        .unwrap_or_default();
        let raw = match lease.invoke(ctx, "translate-response", &payload).await {
            Ok(b) => b,
            Err(e) => {
                let pe = e.into_plugin_error();
                if is_unsupported_control_op(pe.code, &pe.message) {
                    return Ok(None);
                }
                return Err(TranslationError::Failed(pe.message));
            }
        };
        let val: Value = serde_json::from_slice(&raw).unwrap_or(Value::Null);
        let outcome = match unwrap_result(val) {
            Ok(v) => v,
            Err(e) if is_unsupported_control_op(e.code, &e.message) => return Ok(None),
            Err(e) => return Err(TranslationError::Failed(e.message)),
        };
        let resp_obj = outcome.get("resp").cloned().unwrap_or(Value::Null);
        Ok(Some(decode_mock_body(resp_obj.get("body"))))
    }

    /// 供 `GET /api/v1/protocol` 返回的完整运行态快照（纯插件化，无内置兜底伪装）。
    pub(crate) async fn status(&self, s: &Shared) -> ProtocolStatus {
        let cfg = config_to_api(&s.config().protocol);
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

fn decode_wire_response_headers(raw: Option<&Value>, drop_headers: &[&str]) -> HeaderMap {
    let mut out_headers = HeaderMap::new();
    if let Some(list) = raw.and_then(Value::as_array) {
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
    out_headers
}
