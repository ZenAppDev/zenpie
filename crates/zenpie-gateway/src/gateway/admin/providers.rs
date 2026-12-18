use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::Json;
use axum::extract::{Query, State};
use axum::http::StatusCode;
use serde::Deserialize;
use serde_json::{Value, json};
use zenpie_api::{
    KeyPoolSpec, PluginState, ProviderAuthMethod, ProviderCapabilityInfo, ProviderQuotaEntry,
    ProviderQuotaResponse, ProviderQuotaSnapshot, ProviderQuotaStatus, ProviderQuotaWindow,
    UpdateProviderProtocolRequest,
};
use zenpie_core::config::{GatewayConfig, normalize_preferred_protocol};
use zenpie_host::bus::{CallContext, PluginError};
use zenpie_host::wasm::{HostKeyPools, unwrap_result};

use super::quota_cache::{QuotaFetch, QuotaProviderKey, RateLimitedQuota};
use super::{AdminError, AdminResult};
use crate::gateway::{Shared, pipeline, provider_models};

const QUOTA_LIST_BUDGET: Duration = Duration::from_secs(10);
const QUOTA_CALL_BUDGET: Duration = Duration::from_secs(12);

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct ProviderDescriptor {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) pool: String,
    pub(crate) auth: Vec<String>,
    pub(crate) quota_supported: Option<bool>,
    pub(crate) quota_pool: Option<String>,
    pub(crate) protocols: Vec<String>,
    pub(crate) supports_custom_instances: Option<bool>,
    pub(crate) supports_custom_endpoints: bool,
    pub(crate) default_base_url: Option<String>,
    pub(crate) kind: Option<String>,
    pub(crate) brand_label: Option<String>,
    pub(crate) short_label: Option<String>,
    pub(crate) aliases: Vec<String>,
    pub(crate) region: Option<String>,
    pub(crate) plan: Option<String>,
    pub(crate) plan_label: Option<String>,
    pub(crate) key_prefixes: Vec<String>,
    pub(crate) console_url: Option<String>,
    pub(crate) auth_methods: Vec<ProviderAuthMethod>,
    pub(crate) extra_pools: Vec<KeyPoolSpec>,
    pub(crate) quota_exhausted_markers: Vec<String>,
}

impl ProviderDescriptor {
    pub(crate) fn model_protocols(&self) -> Vec<String> {
        if self.protocols.is_empty() {
            vec!["openai".into()]
        } else {
            self.protocols
                .iter()
                .map(|p| p.to_ascii_lowercase())
                .collect()
        }
    }
}

fn non_empty_trimmed(raw: Option<String>) -> Option<String> {
    raw.map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

fn clean_str_vec(raw: Vec<String>) -> Vec<String> {
    raw.into_iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

fn opt_str_field(v: &Value, key: &str) -> Option<String> {
    v.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

#[derive(Deserialize)]
struct RawKeyPoolSpec {
    #[serde(default)]
    pool: String,
    #[serde(default)]
    label: String,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    purpose: Option<String>,
    #[serde(default)]
    optional: bool,
    #[serde(default)]
    prefixes: Vec<String>,
    #[serde(default)]
    console_url: Option<String>,
}

#[derive(Deserialize)]
struct RawProviderAuthMethod {
    #[serde(default)]
    id: String,
    #[serde(default)]
    label: String,
    #[serde(default)]
    flow: Option<String>,
}

#[derive(Deserialize)]
struct RawProviderDescriptor {
    #[serde(default)]
    id: String,
    #[serde(default, alias = "label")]
    name: String,
    #[serde(default)]
    pool: String,
    #[serde(default)]
    auth: Vec<String>,
    #[serde(default)]
    quota_supported: Option<bool>,
    #[serde(default)]
    quota_pool: Option<String>,
    #[serde(default)]
    protocols: Vec<String>,
    #[serde(default)]
    supports_custom_instances: Option<bool>,
    #[serde(default)]
    supports_custom_endpoints: bool,
    #[serde(default)]
    default_base_url: Option<String>,
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    brand_label: Option<String>,
    #[serde(default)]
    short_label: Option<String>,
    #[serde(default)]
    aliases: Vec<String>,
    #[serde(default)]
    region: Option<String>,
    #[serde(default)]
    plan: Option<String>,
    #[serde(default)]
    plan_label: Option<String>,
    #[serde(default)]
    key_prefixes: Vec<String>,
    #[serde(default)]
    console_url: Option<String>,
    #[serde(default)]
    auth_methods: Vec<RawProviderAuthMethod>,
    #[serde(default)]
    extra_pools: Vec<RawKeyPoolSpec>,
    #[serde(default)]
    quota_exhausted_markers: Vec<String>,
}

pub(crate) fn parse_provider_descriptors(raw: &Value) -> Vec<ProviderDescriptor> {
    let Some(arr) = raw.as_array() else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(|item| {
            let d: RawProviderDescriptor = serde_json::from_value(item.clone()).ok()?;
            let id = non_empty_trimmed(Some(d.id))?;
            let name = non_empty_trimmed(Some(d.name)).unwrap_or_else(|| id.clone());
            let pool = non_empty_trimmed(Some(d.pool)).unwrap_or_else(|| id.clone());
            let mut auth_methods = Vec::new();
            for am in d.auth_methods {
                let Some(am_id) = non_empty_trimmed(Some(am.id)) else {
                    continue;
                };
                if auth_methods
                    .iter()
                    .any(|existing: &ProviderAuthMethod| existing.id == am_id)
                {
                    continue;
                }
                let am_label = non_empty_trimmed(Some(am.label)).unwrap_or_else(|| am_id.clone());
                auth_methods.push(ProviderAuthMethod {
                    id: am_id,
                    label: am_label,
                    flow: non_empty_trimmed(am.flow),
                });
            }
            let mut extra_pools = Vec::new();
            for ep in d.extra_pools {
                let Some(ep_pool) = non_empty_trimmed(Some(ep.pool)) else {
                    continue;
                };
                if extra_pools
                    .iter()
                    .any(|existing: &KeyPoolSpec| existing.pool == ep_pool)
                {
                    continue;
                }
                let ep_label = non_empty_trimmed(Some(ep.label)).unwrap_or_else(|| ep_pool.clone());
                extra_pools.push(KeyPoolSpec {
                    pool: ep_pool,
                    label: ep_label,
                    description: non_empty_trimmed(ep.description),
                    purpose: non_empty_trimmed(ep.purpose),
                    optional: ep.optional,
                    prefixes: clean_str_vec(ep.prefixes),
                    console_url: non_empty_trimmed(ep.console_url),
                });
            }
            Some(ProviderDescriptor {
                id,
                name,
                pool,
                auth: clean_str_vec(d.auth),
                quota_supported: d.quota_supported,
                quota_pool: non_empty_trimmed(d.quota_pool),
                protocols: clean_str_vec(d.protocols),
                supports_custom_instances: d.supports_custom_instances,
                supports_custom_endpoints: d.supports_custom_endpoints,
                default_base_url: non_empty_trimmed(d.default_base_url),
                kind: non_empty_trimmed(d.kind),
                brand_label: non_empty_trimmed(d.brand_label),
                short_label: non_empty_trimmed(d.short_label),
                aliases: clean_str_vec(d.aliases),
                region: non_empty_trimmed(d.region),
                plan: non_empty_trimmed(d.plan),
                plan_label: non_empty_trimmed(d.plan_label),
                key_prefixes: clean_str_vec(d.key_prefixes),
                console_url: non_empty_trimmed(d.console_url),
                auth_methods,
                extra_pools,
                quota_exhausted_markers: clean_str_vec(d.quota_exhausted_markers),
            })
        })
        .collect()
}

pub(super) fn classify_quota_error(raw_code: Option<&str>) -> ProviderQuotaStatus {
    match raw_code.map(str::trim) {
        Some("unsupported") => ProviderQuotaStatus::Unsupported,
        Some("invalid-input" | "needs-reauth" | "auth-expired" | "not-found" | "unconfigured") => {
            ProviderQuotaStatus::Unconfigured
        }
        _ => ProviderQuotaStatus::Error,
    }
}

pub(crate) fn redact_quota_message(s: &Shared, raw: &str) -> String {
    pipeline::redact_observer_text(&s.keypools, &[], raw)
}

fn synthesize_summary_window(
    ok_val: &Value,
    snap: &ProviderQuotaSnapshot,
) -> Option<ProviderQuotaWindow> {
    let used = ok_val.get("used").and_then(Value::as_f64);
    let limit = ok_val.get("limit").and_then(Value::as_f64);
    let remaining = ok_val.get("remaining").and_then(Value::as_f64);
    let resets_at =
        opt_str_field(ok_val, "reset_at").or_else(|| opt_str_field(ok_val, "resets_at"));
    if used.is_none() && limit.is_none() && remaining.is_none() && resets_at.is_none() {
        return None;
    }
    let eff_used = used.or_else(|| match (limit, remaining) {
        (Some(l), Some(r)) => Some((l - r).max(0.0)),
        _ => None,
    });
    let usage_percent = match (eff_used, limit) {
        (Some(u), Some(l)) if l > 0.0 => Some(((u / l) * 1000.0).round() / 10.0),
        _ => None,
    };
    Some(ProviderQuotaWindow {
        name: "配额".into(),
        used: eff_used,
        limit,
        usage_percent,
        resets_at,
        remaining_resets: None,
        unit: snap.unit.clone(),
        aside: false,
    })
}

pub(super) fn interpret_quota_value(
    keypools: &HostKeyPools,
    plugin_id: &str,
    desc: &ProviderDescriptor,
    value: Value,
    latency_ms: u64,
) -> ProviderQuotaEntry {
    if let Some(mut ok_val) = value.get("ok").cloned() {
        pipeline::redact_value_in_place(keypools, &[], &mut ok_val);
        let canonical_pool =
            opt_str_field(&ok_val, "quota_pool").or_else(|| desc.quota_pool.clone());
        let canonical_msg = opt_str_field(&ok_val, "message");
        match ok_val.get("status").and_then(Value::as_str).map(str::trim) {
            Some("unconfigured") => {
                return ProviderQuotaEntry {
                    plugin_id: plugin_id.to_string(),
                    provider_id: desc.id.clone(),
                    label: opt_str_field(&ok_val, "label").unwrap_or_else(|| desc.name.clone()),
                    quota_pool: canonical_pool,
                    status: ProviderQuotaStatus::Unconfigured,
                    quota: None,
                    message: canonical_msg.or_else(|| Some("尚未配置密钥".into())),
                    latency_ms,
                };
            }
            Some("unsupported") => {
                return ProviderQuotaEntry {
                    plugin_id: plugin_id.to_string(),
                    provider_id: desc.id.clone(),
                    label: opt_str_field(&ok_val, "label").unwrap_or_else(|| desc.name.clone()),
                    quota_pool: canonical_pool,
                    status: ProviderQuotaStatus::Unsupported,
                    quota: None,
                    message: canonical_msg.or_else(|| Some("该供应商不支持配额查询".into())),
                    latency_ms,
                };
            }
            Some("error") => {
                return ProviderQuotaEntry {
                    plugin_id: plugin_id.to_string(),
                    provider_id: desc.id.clone(),
                    label: opt_str_field(&ok_val, "label").unwrap_or_else(|| desc.name.clone()),
                    quota_pool: canonical_pool,
                    status: ProviderQuotaStatus::Error,
                    quota: None,
                    message: canonical_msg.or_else(|| Some("配额查询失败".into())),
                    latency_ms,
                };
            }
            Some("ok") | None => {
                return match serde_json::from_value::<ProviderQuotaSnapshot>(ok_val.clone()) {
                    Ok(mut snap) => {
                        if snap.windows.is_empty()
                            && let Some(win) = synthesize_summary_window(&ok_val, &snap)
                        {
                            snap.windows.push(win);
                        }
                        if snap.balance.is_none()
                            && snap.currency.is_some()
                            && let Some(rem) = ok_val.get("remaining").and_then(Value::as_f64)
                        {
                            snap.balance = Some(rem);
                        }
                        snap.raw = Some(ok_val);
                        let label = snap
                            .label
                            .as_deref()
                            .map(str::trim)
                            .filter(|l| !l.is_empty())
                            .unwrap_or(&desc.name)
                            .to_string();
                        ProviderQuotaEntry {
                            plugin_id: plugin_id.to_string(),
                            provider_id: desc.id.clone(),
                            label,
                            quota_pool: canonical_pool,
                            status: ProviderQuotaStatus::Ok,
                            quota: Some(snap),
                            message: canonical_msg,
                            latency_ms,
                        }
                    }
                    Err(e) => ProviderQuotaEntry {
                        plugin_id: plugin_id.to_string(),
                        provider_id: desc.id.clone(),
                        label: desc.name.clone(),
                        quota_pool: canonical_pool,
                        status: ProviderQuotaStatus::Error,
                        quota: None,
                        message: Some(pipeline::redact_observer_text(
                            keypools,
                            &[],
                            &format!("配额响应格式不合法：{e}"),
                        )),
                        latency_ms,
                    },
                };
            }
            Some(other) => {
                return ProviderQuotaEntry {
                    plugin_id: plugin_id.to_string(),
                    provider_id: desc.id.clone(),
                    label: desc.name.clone(),
                    quota_pool: canonical_pool,
                    status: ProviderQuotaStatus::Error,
                    quota: None,
                    message: Some(pipeline::redact_observer_text(
                        keypools,
                        &[],
                        &format!("未知的配额状态 `{other}`"),
                    )),
                    latency_ms,
                };
            }
        }
    }
    if let Some(err_val) = value.get("err") {
        let raw_code = err_val.get("code").and_then(Value::as_str);
        let raw_msg = err_val
            .get("message")
            .and_then(Value::as_str)
            .filter(|m| !m.trim().is_empty())
            .unwrap_or("配额查询失败");
        let redacted = pipeline::redact_observer_text(keypools, &[], raw_msg);
        let status = classify_quota_error(raw_code);
        return ProviderQuotaEntry {
            plugin_id: plugin_id.to_string(),
            provider_id: desc.id.clone(),
            label: desc.name.clone(),
            quota_pool: desc.quota_pool.clone(),
            status,
            quota: None,
            message: Some(redacted),
            latency_ms,
        };
    }
    let msg = match unwrap_result(value) {
        Ok(_) => "配额响应缺少 ok 信封".to_string(),
        Err(e) => e.message,
    };
    ProviderQuotaEntry {
        plugin_id: plugin_id.to_string(),
        provider_id: desc.id.clone(),
        label: desc.name.clone(),
        quota_pool: desc.quota_pool.clone(),
        status: ProviderQuotaStatus::Error,
        quota: None,
        message: Some(pipeline::redact_observer_text(keypools, &[], &msg)),
        latency_ms,
    }
}

fn active_provider_plugins(s: &Shared) -> Vec<(String, String)> {
    let mut list: Vec<(String, String)> = s
        .plugin_infos()
        .into_iter()
        .filter(|info| {
            matches!(info.state, PluginState::Active { .. })
                && info.slots.iter().any(|sl| sl.slot == "provider")
        })
        .map(|info| (info.id, info.name))
        .collect();
    list.sort_by(|a, b| a.0.cmp(&b.0));
    list
}

pub(super) async fn list_providers(
    State(s): State<Arc<Shared>>,
) -> Json<Vec<ProviderCapabilityInfo>> {
    let cfg = Arc::new(s.config());
    let futs = active_provider_plugins(&s)
        .into_iter()
        .map(|(plugin_id, plugin_name)| {
            let s = Arc::clone(&s);
            let cfg = Arc::clone(&cfg);
            async move {
                let Ok(raw) = s
                    .loader
                    .call_cached_metadata(
                        &plugin_id,
                        &CallContext::host().with_budget(QUOTA_LIST_BUDGET),
                        "provider",
                        "list-providers",
                        b"{}",
                    )
                    .await
                else {
                    return Vec::new();
                };
                parse_provider_descriptors(&raw)
                    .into_iter()
                    .map(|desc| {
                        let preferred_protocol =
                            cfg.provider_preferred_protocol(&plugin_id, &desc.id);
                        ProviderCapabilityInfo {
                            supports_custom_instances: desc
                                .supports_custom_instances
                                .unwrap_or(false),
                            supports_custom_endpoints: desc.supports_custom_endpoints,
                            plugin_id: plugin_id.clone(),
                            plugin_name: plugin_name.clone(),
                            provider_id: desc.id,
                            name: desc.name,
                            auth: desc.auth,
                            quota_supported: desc.quota_supported,
                            quota_pool: desc.quota_pool,
                            protocols: desc.protocols,
                            default_base_url: desc.default_base_url,
                            kind: desc.kind,
                            brand_label: desc.brand_label,
                            short_label: desc.short_label,
                            aliases: desc.aliases,
                            region: desc.region,
                            plan: desc.plan,
                            plan_label: desc.plan_label,
                            key_prefixes: desc.key_prefixes,
                            console_url: desc.console_url,
                            auth_methods: desc.auth_methods,
                            extra_pools: desc.extra_pools,
                            quota_exhausted_markers: desc.quota_exhausted_markers,
                            preferred_protocol,
                        }
                    })
                    .collect::<Vec<_>>()
            }
        });

    let mut out: Vec<ProviderCapabilityInfo> = futures_util::future::join_all(futs)
        .await
        .into_iter()
        .flatten()
        .collect();
    out.sort_by(|a, b| {
        a.plugin_id
            .cmp(&b.plugin_id)
            .then_with(|| a.provider_id.cmp(&b.provider_id))
    });
    Json(out)
}

pub(super) async fn put_provider_protocol(
    State(s): State<Arc<Shared>>,
    Json(req): Json<UpdateProviderProtocolRequest>,
) -> AdminResult<Value> {
    let plugin_id = req.plugin_id.trim();
    let provider_id = req.provider_id.trim();
    if plugin_id.is_empty() || provider_id.is_empty() {
        return Err(AdminError::new(
            StatusCode::BAD_REQUEST,
            "invalid_input",
            "plugin_id 与 provider_id 不能为空",
        ));
    }
    let normalized = normalize_preferred_protocol(req.protocol.as_deref());
    if let Some(proto) = normalized.as_deref() {
        let canon = zenpie_x::protocol::normalize_protocol(proto);
        if !matches!(
            canon.as_str(),
            "openai_chat" | "openai_responses" | "anthropic" | "gemini"
        ) {
            return Err(AdminError::new(
                StatusCode::BAD_REQUEST,
                "invalid_input",
                format!(
                    "不支持的上游协议 `{proto}`，可选 auto / openai / openai_responses / anthropic / gemini"
                ),
            ));
        }
    }
    s.mutate_config("providers.protocol_updated", |cfg| {
        cfg.set_provider_preferred_protocol(plugin_id, provider_id, normalized.as_deref());
        Ok(())
    })?;
    let _ = provider_models::sync_cached_routes(&s);
    s.emit(
        "providers.changed",
        json!({
            "plugin_id": plugin_id,
            "provider_id": provider_id,
            "preferred_protocol": normalized,
        }),
    );
    Ok(Json(json!({
        "ok": true,
        "plugin_id": plugin_id,
        "provider_id": provider_id,
        "preferred_protocol": normalized,
    })))
}

#[derive(Debug, Deserialize, Default)]
pub(super) struct ProvidersQuotaQuery {
    #[serde(default)]
    configured_only: bool,
    #[serde(default)]
    force: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum ConfiguredQuotaAction {
    Query,
    PromptDedicatedPool(String),
    Skip,
}

pub(super) fn plan_configured_quota_check(
    cfg: &GatewayConfig,
    plugin_id: &str,
    desc: &ProviderDescriptor,
) -> ConfiguredQuotaAction {
    let dedicated_pool = desc
        .quota_pool
        .as_deref()
        .map(str::trim)
        .filter(|qp| !qp.is_empty() && *qp != desc.id);
    if let Some(qp) = dedicated_pool {
        if cfg.has_pool_keys(plugin_id, qp) {
            ConfiguredQuotaAction::Query
        } else if cfg.has_pool_keys(plugin_id, &desc.id) {
            ConfiguredQuotaAction::PromptDedicatedPool(qp.to_string())
        } else {
            ConfiguredQuotaAction::Skip
        }
    } else if cfg.has_pool_keys(plugin_id, &desc.id) {
        ConfiguredQuotaAction::Query
    } else {
        ConfiguredQuotaAction::Skip
    }
}

#[cfg(test)]
pub(super) fn provider_quota_pool_configured(
    cfg: &GatewayConfig,
    plugin_id: &str,
    desc: &ProviderDescriptor,
) -> bool {
    matches!(
        plan_configured_quota_check(cfg, plugin_id, desc),
        ConfiguredQuotaAction::Query
    )
}

pub(super) fn retain_configured_quota_entry(
    cfg: &GatewayConfig,
    entry: &ProviderQuotaEntry,
) -> bool {
    match entry.status {
        ProviderQuotaStatus::Unsupported => false,
        ProviderQuotaStatus::Unconfigured => {
            if cfg.has_pool_keys(&entry.plugin_id, &entry.provider_id) {
                return true;
            }
            let has_distinct_quota_pool = entry
                .quota_pool
                .as_deref()
                .map(str::trim)
                .is_some_and(|qp| !qp.is_empty() && qp != entry.provider_id);
            if has_distinct_quota_pool {
                return cfg
                    .keypools
                    .get(&entry.plugin_id)
                    .is_some_and(|pools| pools.values().any(|p| !p.keys.is_empty()));
            }
            false
        }
        _ => true,
    }
}

pub(super) async fn providers_quota(
    State(s): State<Arc<Shared>>,
    Query(query): Query<ProvidersQuotaQuery>,
) -> Json<ProviderQuotaResponse> {
    let now = zenpie_x::now_unix_secs();
    let resp = s
        .quota_cache
        .get_or_fetch(query.configured_only, query.force, now, |held| {
            fetch_providers_quota(&s, query.configured_only, held)
        })
        .await;
    Json(resp)
}

fn quota_rate_limit(err_val: &Value) -> Option<Option<u64>> {
    let rate_limited = matches!(
        err_val.get("code").and_then(Value::as_str).map(str::trim),
        Some("quota-exhausted" | "rate-limited")
    );
    rate_limited.then(|| PluginError::from_wire(err_val).retry_after_ms)
}

pub(super) async fn fetch_providers_quota(
    s: &Arc<Shared>,
    configured_only: bool,
    held: BTreeMap<QuotaProviderKey, ProviderQuotaEntry>,
) -> QuotaFetch {
    let cfg = s.config();

    let list_futs = active_provider_plugins(s)
        .into_iter()
        .map(|(plugin_id, plugin_name)| {
            let s = Arc::clone(s);
            async move {
                let t0 = Instant::now();
                let raw = match s
                    .loader
                    .call_cached_metadata(
                        &plugin_id,
                        &CallContext::host().with_budget(QUOTA_LIST_BUDGET),
                        "provider",
                        "list-providers",
                        b"{}",
                    )
                    .await
                {
                    Ok(v) => v,
                    Err(e) => {
                        return Err(ProviderQuotaEntry {
                            plugin_id: plugin_id.clone(),
                            provider_id: plugin_id,
                            label: plugin_name,
                            quota_pool: None,
                            status: ProviderQuotaStatus::Error,
                            quota: None,
                            message: Some(redact_quota_message(
                                &s,
                                &format!("读取 provider 列表失败：{e}"),
                            )),
                            latency_ms: t0.elapsed().as_millis() as u64,
                        });
                    }
                };
                Ok((plugin_id, parse_provider_descriptors(&raw)))
            }
        });

    let mut entries = Vec::new();
    let mut quota_tasks = Vec::new();
    for item in futures_util::future::join_all(list_futs).await {
        match item {
            Err(err_entry) => {
                let plugin_has_any_key = cfg
                    .keypools
                    .get(&err_entry.plugin_id)
                    .is_some_and(|pools| pools.values().any(|p| !p.keys.is_empty()));
                if !configured_only || plugin_has_any_key {
                    entries.push(err_entry);
                }
            }
            Ok((plugin_id, descriptors)) => {
                for desc in descriptors {
                    if desc.quota_supported == Some(false) {
                        if !configured_only {
                            entries.push(ProviderQuotaEntry {
                                plugin_id: plugin_id.clone(),
                                provider_id: desc.id,
                                label: desc.name,
                                quota_pool: desc.quota_pool,
                                status: ProviderQuotaStatus::Unsupported,
                                quota: None,
                                message: Some("该供应商不支持配额查询".into()),
                                latency_ms: 0,
                            });
                        }
                        continue;
                    }
                    if configured_only {
                        match plan_configured_quota_check(&cfg, &plugin_id, &desc) {
                            ConfiguredQuotaAction::Query => {}
                            ConfiguredQuotaAction::PromptDedicatedPool(qp) => {
                                let prompt_msg = format!(
                                    "尚未添加密钥：请在密钥设置中添加 {qp} 密钥后查看套餐与账户余额。"
                                );
                                entries.push(ProviderQuotaEntry {
                                    plugin_id: plugin_id.clone(),
                                    provider_id: desc.id,
                                    label: desc.name,
                                    quota_pool: Some(qp),
                                    status: ProviderQuotaStatus::Unconfigured,
                                    quota: None,
                                    message: Some(prompt_msg),
                                    latency_ms: 0,
                                });
                                continue;
                            }
                            ConfiguredQuotaAction::Skip => continue,
                        }
                    }
                    let key: QuotaProviderKey = (plugin_id.clone(), desc.id.clone());
                    if let Some(entry) = held.get(&key) {
                        entries.push(entry.clone());
                        continue;
                    }
                    let s = Arc::clone(s);
                    let plugin_id = plugin_id.clone();
                    quota_tasks.push(async move {
                        let t0 = Instant::now();
                        let plugin = match s.loader.plugin(&plugin_id).await {
                            Ok(p) => p,
                            Err(e) => {
                                return (
                                    key,
                                    ProviderQuotaEntry {
                                        plugin_id,
                                        provider_id: desc.id,
                                        label: desc.name,
                                        quota_pool: desc.quota_pool,
                                        status: ProviderQuotaStatus::Error,
                                        quota: None,
                                        message: Some(redact_quota_message(
                                            &s,
                                            &format!("加载插件失败：{e}"),
                                        )),
                                        latency_ms: t0.elapsed().as_millis() as u64,
                                    },
                                    None,
                                );
                            }
                        };
                        let pool = desc.quota_pool.clone().unwrap_or_else(|| desc.id.clone());
                        s.provider_oauth
                            .ensure_pool_fresh_before_call(&s, &plugin_id, &desc.id, &pool)
                            .await;
                        let args = serde_json::to_vec(&json!({
                            "provider-id": desc.id,
                            "cred": {"pool": pool},
                        }))
                        .unwrap_or_default();
                        match plugin
                            .call(
                                &s.call_ctx_for_scope(
                                    QUOTA_CALL_BUDGET,
                                    zenpie_x::proxy::ProxyScope::Inference {
                                        agent_id: None,
                                        plugin_id: &plugin_id,
                                        provider_id: Some(&desc.id),
                                    },
                                ),
                                "provider",
                                "quota",
                                args,
                            )
                            .await
                        {
                            Ok(out) => {
                                let value = out.value.unwrap_or(Value::Null);
                                let rate_limited = value.get("err").and_then(quota_rate_limit);
                                (
                                    key,
                                    interpret_quota_value(
                                        &s.keypools,
                                        &plugin_id,
                                        &desc,
                                        value,
                                        t0.elapsed().as_millis() as u64,
                                    ),
                                    rate_limited,
                                )
                            }
                            Err(e) => (
                                key,
                                ProviderQuotaEntry {
                                    plugin_id,
                                    provider_id: desc.id,
                                    label: desc.name,
                                    quota_pool: desc.quota_pool,
                                    status: ProviderQuotaStatus::Error,
                                    quota: None,
                                    message: Some(redact_quota_message(&s, &e.to_string())),
                                    latency_ms: t0.elapsed().as_millis() as u64,
                                },
                                None,
                            ),
                        }
                    });
                }
            }
        }
    }

    let mut rate_limited = Vec::new();
    for (key, entry, limited) in futures_util::future::join_all(quota_tasks).await {
        if let Some(retry_after_ms) = limited {
            rate_limited.push(RateLimitedQuota {
                key,
                retry_after_ms,
                entry: entry.clone(),
            });
        }
        entries.push(entry);
    }
    if configured_only {
        entries.retain(|e| retain_configured_quota_entry(&cfg, e));
    }
    entries.sort_by(|a, b| {
        a.plugin_id
            .cmp(&b.plugin_id)
            .then_with(|| a.provider_id.cmp(&b.provider_id))
    });

    QuotaFetch {
        response: ProviderQuotaResponse {
            fetched_at: zenpie_x::now_unix_secs(),
            entries,
        },
        rate_limited,
    }
}
