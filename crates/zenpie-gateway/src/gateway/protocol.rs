pub(crate) mod table;
pub(crate) mod telemetry_spec;
#[cfg(test)]
pub(crate) mod tests;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use arc_swap::ArcSwapOption;
use axum::body::Bytes;
use axum::http::HeaderMap;
use base64::Engine as _;
use serde_json::{Value, json};
use zenpie_api::{ProtocolCapabilities, ProtocolEndpointSpec, ProtocolPair, ProtocolStatus};
use zenpie_host::Slot;
use zenpie_host::bus::{CallContext, ErrorCode, ExclusiveLease};
use zenpie_host::wasm::{Body, CallOutput, unwrap_result};

pub(crate) use self::table::{
    CompiledProtocolTable, EndpointLookup, ErrorStyle, InboundProtocol, PathModelTarget,
    attach_warning_header, config_from_api, config_to_api, normalize_endpoint_spec,
    sanitize_query_api_key, sanitize_warnings, validate_path_model,
};
#[cfg(test)]
pub(crate) use self::table::{lookup_endpoint, merge_endpoint_specs};
use self::telemetry_spec::parse_telemetry_specs;
#[cfg(test)]
pub(crate) use self::telemetry_spec::parse_telemetry_specs as parse_telemetry_specs_for_test;
pub(crate) use self::telemetry_spec::{
    InputNormalization, JsonMatchRule, MergeMode, TelemetrySpec, TokenExpr, ToolCallRule,
    WebSearchRule,
};
use super::{Shared, lock};

const CAPS_BUDGET: Duration = Duration::from_secs(10);
const MAX_META_BYTES: usize = 64 * 1024;

pub(crate) use zenpie_x::protocol::{normalize_protocol, normalize_protocol_list};

pub(crate) fn same_protocol(a: &str, b: &str) -> bool {
    normalize_protocol(a) == normalize_protocol(b)
}

#[derive(Debug)]
struct CachedCapabilities {
    plugin_id: String,
    generation: u64,
    caps: ProtocolCapabilities,
    telemetry_specs: BTreeMap<String, Arc<TelemetrySpec>>,
}

#[derive(Debug, Clone)]
struct ProviderDeclaredMeta {
    endpoints: Vec<ProtocolEndpointSpec>,
    quota_exhausted_markers: Vec<String>,
}

#[derive(Debug, Default)]
pub(crate) struct ProtocolManager {
    cache: Mutex<Option<Arc<CachedCapabilities>>>,
    provider_meta: Mutex<Option<ProviderDeclaredMeta>>,
    compiled: ArcSwapOption<CompiledProtocolTable>,
    translations_ok: AtomicU64,
    translations_failed: AtomicU64,
}

pub(crate) struct ProtocolLease(pub(crate) ExclusiveLease);

#[derive(Debug, Clone)]
pub(crate) enum TranslationError {
    PluginRequired(String),
    Rejected(String),
    Failed(String),
}

impl TranslationError {
    pub(crate) fn message(&self) -> &str {
        match self {
            Self::PluginRequired(m) | Self::Rejected(m) | Self::Failed(m) => m,
        }
    }
}

pub(crate) struct TranslatedRequest {
    pub(crate) lease: ProtocolLease,
    pub(crate) url: String,
    pub(crate) headers: Vec<Value>,
    pub(crate) body: Body,
    pub(crate) meta: Option<Value>,
    pub(crate) warnings: Vec<String>,
    pub(crate) _hold: Option<CallOutput>,
}

pub(crate) struct TranslatedResponse {
    pub(crate) status: u16,
    pub(crate) headers: HeaderMap,
    pub(crate) body: Body,
    pub(crate) warnings: Vec<String>,
    pub(crate) hold_output: Option<CallOutput>,
    pub(crate) hold_lease: Option<ExclusiveLease>,
}

pub(crate) struct ControlRequestInput<'a> {
    pub(crate) op: &'a str,
    pub(crate) req_ctx: Value,
    pub(crate) url: &'a str,
    pub(crate) headers: Vec<Value>,
    pub(crate) body: Bytes,
}

pub(crate) struct ControlRequestOutput {
    pub(crate) body: Bytes,
    pub(crate) meta: Value,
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

pub(crate) fn missing_protocol_plugin_message(s: &Shared, from: &str, to: &str) -> String {
    if let Some(pid) = s.installed_slot_plugin_id(Slot::Protocol) {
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
            Bytes::from(zenpie_x::json::to_vec(other).unwrap_or_default())
        }
        _ => Bytes::new(),
    }
}

impl ProtocolManager {
    pub(crate) fn invalidate_cache(&self) {
        *lock(&self.cache) = None;
        *lock(&self.provider_meta) = None;
        self.compiled.store(None);
    }

    pub(crate) fn invalidate_provider_endpoints(&self) {
        *lock(&self.provider_meta) = None;
        self.compiled.store(None);
    }

    pub(crate) fn cached_table(&self) -> Option<Arc<CompiledProtocolTable>> {
        self.compiled.load_full()
    }

    async fn provider_declared_meta(&self, s: &Shared) -> ProviderDeclaredMeta {
        if let Some(cached) = lock(&self.provider_meta).as_ref() {
            return cached.clone();
        }
        let provider_ids = s.active_slot_plugin_ids(Slot::Provider);
        let mut endpoints = Vec::new();
        let mut quota_exhausted_markers = Vec::new();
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
                            zenpie_x::json::from_value::<ProtocolEndpointSpec>(ep.clone())
                        {
                            endpoints.push(normalize_endpoint_spec(parsed));
                        }
                    }
                }
                if let Some(arr) = item
                    .get("quota_exhausted_markers")
                    .and_then(Value::as_array)
                {
                    for m in arr.iter().filter_map(Value::as_str) {
                        let trimmed = m.trim().to_ascii_lowercase();
                        if !trimmed.is_empty() && !quota_exhausted_markers.contains(&trimmed) {
                            quota_exhausted_markers.push(trimmed);
                        }
                    }
                }
            }
        }
        let meta = ProviderDeclaredMeta {
            endpoints,
            quota_exhausted_markers,
        };
        *lock(&self.provider_meta) = Some(meta.clone());
        meta
    }

    pub(crate) async fn compiled_table(&self, s: &Shared) -> Arc<CompiledProtocolTable> {
        let active = s.bus.active(Slot::Protocol);
        let active_id = active.as_ref().map(|a| a.plugin_id.as_str());
        let active_gen = active.as_ref().map(|a| a.generation);
        if let Some(table) = self.compiled.load_full()
            && table.protocol_plugin_id.as_deref() == active_id
            && table.protocol_generation == active_gen
        {
            return table;
        }
        let cap_entry = self.capabilities_entry(s).await;
        let prov_meta = self.provider_declared_meta(s).await;
        let table = Arc::new(CompiledProtocolTable::build(
            cap_entry.as_ref().map(|e| e.plugin_id.clone()),
            cap_entry.as_ref().map(|e| e.generation),
            cap_entry.as_ref().map(|e| &e.caps),
            &prov_meta.endpoints,
            &prov_meta.quota_exhausted_markers,
        ));
        self.compiled.store(Some(Arc::clone(&table)));
        table
    }

    pub(crate) async fn resolve_inbound_endpoint(
        &self,
        s: &Shared,
        method: &str,
        path: &str,
        raw_query: Option<&str>,
    ) -> EndpointLookup {
        let table = self.compiled_table(s).await;
        table.lookup(method, path, raw_query)
    }

    pub(crate) async fn advertised_endpoints(&self, s: &Shared) -> Vec<String> {
        self.compiled_table(s).await.advertised.clone()
    }

    pub(crate) async fn format_models_catalog(
        &self,
        s: &Shared,
        protocol: &str,
        model_ids: &[String],
    ) -> Option<Value> {
        let items: Vec<Value> = model_ids.iter().map(|id| json!({ "id": id })).collect();
        let body = Bytes::from(zenpie_x::json::to_vec(&json!({ "models": items })).ok()?);
        let bytes = self
            .call_response_control_op(
                s,
                &CallContext::host().with_budget(CAPS_BUDGET),
                "format-models-catalog",
                json!({ "protocol": protocol }),
                body,
            )
            .await
            .ok()??;
        zenpie_x::json::from_slice::<Value>(&bytes).ok()
    }

    async fn capabilities_entry(&self, s: &Shared) -> Option<Arc<CachedCapabilities>> {
        let active = s.bus.active(Slot::Protocol)?;
        if let Some(cached) = lock(&self.cache).as_ref()
            && cached.plugin_id == active.plugin_id
            && cached.generation == active.generation
        {
            return Some(Arc::clone(cached));
        }

        let cached_value = if s.loader.has_slot(&active.plugin_id, Slot::Protocol) {
            s.loader
                .call_cached_metadata(
                    &active.plugin_id,
                    &CallContext::host().with_budget(CAPS_BUDGET),
                    "protocol",
                    "capabilities",
                    b"{}",
                )
                .await
                .ok()
        } else {
            None
        };
        let (plugin_id, generation, value) = if let Some(v) = cached_value {
            (active.plugin_id, active.generation, v)
        } else {
            let lease = match s.bus.acquire_exclusive(Slot::Protocol).await {
                Ok(l) => l,
                Err(e) => {
                    tracing::warn!(error = %e, "获取 protocol 独占槽位租约失败");
                    return None;
                }
            };
            let v = if let Some(plugin) = lease.wasm_plugin() {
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
                zenpie_x::json::from_slice::<Value>(&raw).unwrap_or(Value::Null)
            };
            (lease.plugin_id().to_string(), lease.generation(), v)
        };
        let telemetry_specs = parse_telemetry_specs(&value);
        let caps = match zenpie_x::json::from_value::<ProtocolCapabilities>(value) {
            Ok(c) => normalize_capabilities(c),
            Err(e) => {
                tracing::warn!(plugin = %plugin_id, error = %e, "解析 protocol.capabilities JSON 失败");
                return None;
            }
        };
        let entry = Arc::new(CachedCapabilities {
            plugin_id,
            generation,
            caps,
            telemetry_specs,
        });
        *lock(&self.cache) = Some(Arc::clone(&entry));
        Some(entry)
    }

    pub(crate) async fn capabilities(
        &self,
        s: &Shared,
    ) -> Option<(String, u64, ProtocolCapabilities)> {
        self.capabilities_entry(s)
            .await
            .map(|e| (e.plugin_id.clone(), e.generation, e.caps.clone()))
    }

    pub(crate) async fn telemetry_spec(
        &self,
        s: &Shared,
        protocol_id: &str,
    ) -> Option<Arc<TelemetrySpec>> {
        let norm = normalize_protocol(protocol_id);
        let entry = self.capabilities_entry(s).await?;
        entry.telemetry_specs.get(&norm).cloned()
    }

    pub(crate) async fn translatable_targets(&self, s: &Shared, from: &str) -> Vec<String> {
        let norm_from = normalize_protocol(from);
        if zenpie_core::router::is_passthrough_only_protocol(&norm_from) {
            return Vec::new();
        }
        let Some(entry) = self.capabilities_entry(s).await else {
            return Vec::new();
        };
        let mut seen = BTreeSet::new();
        let mut targets = Vec::new();
        for pair in &entry.caps.pairs {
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
            let mut out = plugin
                .call_with_bodies(
                    ctx,
                    "protocol",
                    "translate-request",
                    vec![Body::from_bytes(body)],
                    move |h| {
                        zenpie_x::json::to_vec(&json!({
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
            let mut outcome =
                unwrap_result(out.value.take().unwrap_or(Value::Null)).map_err(|e| {
                    if e.code == ErrorCode::InvalidInput {
                        TranslationError::Rejected(e.message)
                    } else {
                        self.translations_failed.fetch_add(1, Ordering::Relaxed);
                        TranslationError::Failed(e.message)
                    }
                })?;
            let warnings = sanitize_warnings(outcome.get("warnings"));
            let meta = outcome
                .as_object_mut()
                .and_then(|m| m.remove("meta"))
                .filter(|v| !v.is_null());
            if let Some(m) = &meta
                && super::pipeline::json_byte_len(m) > MAX_META_BYTES
            {
                self.translations_failed.fetch_add(1, Ordering::Relaxed);
                return Err(TranslationError::Failed(format!(
                    "translate-request meta 超过上限 {MAX_META_BYTES} 字节"
                )));
            }
            let mut req_obj = outcome
                .as_object_mut()
                .and_then(|m| m.remove("req"))
                .ok_or_else(|| {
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
            let out_body = match req_obj
                .get("body")
                .and_then(Value::as_u64)
                .and_then(|h| u32::try_from(h).ok())
            {
                Some(h) => out.take_body(h).unwrap_or_else(Body::empty),
                None => Body::empty(),
            };
            let out_headers = req_obj
                .get_mut("headers")
                .and_then(Value::as_array_mut)
                .map(std::mem::take)
                .unwrap_or_default();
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

        let payload = zenpie_x::json::to_vec(&json!({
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
        let val: Value = zenpie_x::json::from_slice(&raw).map_err(|e| {
            TranslationError::Failed(format!("mock translate-request JSON 无效：{e}"))
        })?;
        let mut outcome = unwrap_result(val).map_err(|e| {
            if e.code == ErrorCode::InvalidInput {
                TranslationError::Rejected(e.message)
            } else {
                self.translations_failed.fetch_add(1, Ordering::Relaxed);
                TranslationError::Failed(e.message)
            }
        })?;
        let warnings = sanitize_warnings(outcome.get("warnings"));
        let meta = outcome
            .as_object_mut()
            .and_then(|m| m.remove("meta"))
            .filter(|v| !v.is_null());
        let mut req_obj = outcome
            .as_object_mut()
            .and_then(|m| m.remove("req"))
            .ok_or_else(|| {
                TranslationError::Failed("translate-request 返回缺少 req 字段".into())
            })?;
        let out_url = req_obj
            .get("url")
            .and_then(Value::as_str)
            .filter(|u| !u.is_empty())
            .unwrap_or("/")
            .to_string();
        let out_body = Body::from_bytes(decode_mock_body(req_obj.get("body")));
        let out_headers = req_obj
            .get_mut("headers")
            .and_then(Value::as_array_mut)
            .map(std::mem::take)
            .unwrap_or_default();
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
            let mut out = plugin
                .call_with_bodies(
                    ctx,
                    "protocol",
                    "translate-response",
                    vec![body],
                    move |h| {
                        zenpie_x::json::to_vec(&json!({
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
            let outcome = unwrap_result(out.value.take().unwrap_or(Value::Null)).map_err(|e| {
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
                .and_then(|s| u16::try_from(s).ok())
                .unwrap_or(status);
            let out_body_handle = resp_obj
                .get("body")
                .and_then(Value::as_u64)
                .and_then(|h| u32::try_from(h).ok())
                .unwrap_or(0);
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

        let raw_body = body.collect().await.unwrap_or_default();
        let payload = zenpie_x::json::to_vec(&json!({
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
        let val: Value = zenpie_x::json::from_slice(&raw).map_err(|e| {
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
            .and_then(|s| u16::try_from(s).ok())
            .unwrap_or(status);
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
            let mut out = match plugin
                .call_with_bodies(
                    ctx,
                    "protocol",
                    "translate-request",
                    vec![Body::from_bytes(body)],
                    move |h| {
                        zenpie_x::json::to_vec(&json!({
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
            let mut outcome = match unwrap_result(out.value.take().unwrap_or(Value::Null)) {
                Ok(v) => v,
                Err(e) if is_unsupported_control_op(e.code, &e.message) => return Ok(None),
                Err(e) => return Err(TranslationError::Failed(e.message)),
            };
            let out_body = match outcome
                .get("req")
                .and_then(|r| r.get("body"))
                .and_then(Value::as_u64)
                .and_then(|h| u32::try_from(h).ok())
            {
                Some(h) => out
                    .take_body(h)
                    .unwrap_or_else(Body::empty)
                    .collect()
                    .await
                    .map(Bytes::from)
                    .unwrap_or_default(),
                None => Bytes::new(),
            };
            let meta = outcome
                .as_object_mut()
                .and_then(|m| m.remove("meta"))
                .unwrap_or(Value::Null);
            return Ok(Some(ControlRequestOutput {
                body: out_body,
                meta,
            }));
        }

        let payload = zenpie_x::json::to_vec(&json!({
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
        let val: Value = zenpie_x::json::from_slice(&raw).unwrap_or(Value::Null);
        let mut outcome = match unwrap_result(val) {
            Ok(v) => v,
            Err(e) if is_unsupported_control_op(e.code, &e.message) => return Ok(None),
            Err(e) => return Err(TranslationError::Failed(e.message)),
        };
        let body = decode_mock_body(outcome.get("req").and_then(|r| r.get("body")));
        let meta = outcome
            .as_object_mut()
            .and_then(|m| m.remove("meta"))
            .unwrap_or(Value::Null);
        Ok(Some(ControlRequestOutput { body, meta }))
    }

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
            let mut out = match plugin
                .call_with_bodies(
                    ctx,
                    "protocol",
                    "translate-response",
                    vec![Body::from_bytes(body)],
                    move |h| {
                        zenpie_x::json::to_vec(&json!({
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
            let outcome = match unwrap_result(out.value.take().unwrap_or(Value::Null)) {
                Ok(v) => v,
                Err(e) if is_unsupported_control_op(e.code, &e.message) => return Ok(None),
                Err(e) => return Err(TranslationError::Failed(e.message)),
            };
            let bytes = match outcome
                .get("resp")
                .and_then(|r| r.get("body"))
                .and_then(Value::as_u64)
                .and_then(|h| u32::try_from(h).ok())
            {
                Some(h) => out
                    .take_body(h)
                    .unwrap_or_else(Body::empty)
                    .collect()
                    .await
                    .map(Bytes::from)
                    .unwrap_or_default(),
                None => Bytes::new(),
            };
            return Ok(Some(bytes));
        }

        let payload = zenpie_x::json::to_vec(&json!({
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
        let val: Value = zenpie_x::json::from_slice(&raw).unwrap_or(Value::Null);
        let outcome = match unwrap_result(val) {
            Ok(v) => v,
            Err(e) if is_unsupported_control_op(e.code, &e.message) => return Ok(None),
            Err(e) => return Err(TranslationError::Failed(e.message)),
        };
        Ok(Some(decode_mock_body(
            outcome.get("resp").and_then(|r| r.get("body")),
        )))
    }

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
    super::pipeline::decode_wire_headers_filtered(raw, drop_headers)
}
