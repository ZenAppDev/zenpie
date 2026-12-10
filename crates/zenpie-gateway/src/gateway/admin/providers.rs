//! 供应商能力描述符解析与并发额度/余额查询（/api/v1/providers、/api/v1/providers/quota）。

use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::Json;
use axum::extract::{Query, State};
use serde::Deserialize;
use serde_json::{Value, json};
use zenpie_api::{
    KeyPoolSpec, PluginState, ProviderCapabilityInfo, ProviderQuotaEntry, ProviderQuotaResponse,
    ProviderQuotaSnapshot, ProviderQuotaStatus,
};
use zenpie_core::config::GatewayConfig;
use zenpie_host::bus::CallContext;
use zenpie_host::wasm::{HostKeyPools, unwrap_result};

use crate::gateway::{Shared, pipeline};

/// 单个供应商 `list-providers` 的超时预算。
const QUOTA_LIST_BUDGET: Duration = Duration::from_secs(10);
/// 单个供应商 `provider.quota` 的超时预算（单供应商隔离，避免慢上游拖垮整页）。
const QUOTA_CALL_BUDGET: Duration = Duration::from_secs(12);

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ProviderDescriptor {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) pool: String,
    pub(crate) auth: Vec<String>,
    pub(crate) quota_supported: Option<bool>,
    pub(crate) quota_pool: Option<String>,
    pub(crate) protocols: Vec<String>,
    pub(crate) supports_custom_instances: Option<bool>,
    pub(crate) default_base_url: Option<String>,
    pub(crate) extra_pools: Vec<KeyPoolSpec>,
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
fn parse_extra_pools(raw: Option<&Value>) -> Vec<KeyPoolSpec> {
    let Some(arr) = raw.and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in arr {
        let Some(pool) = entry
            .get("pool")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        if out
            .iter()
            .any(|existing: &KeyPoolSpec| existing.pool == pool)
        {
            continue;
        }
        let label = entry
            .get("label")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(pool)
            .to_string();
        let description = entry
            .get("description")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let purpose = entry
            .get("purpose")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let optional = entry
            .get("optional")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let prefixes = entry
            .get("prefixes")
            .and_then(Value::as_array)
            .map(|vals| {
                vals.iter()
                    .filter_map(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let console_url = entry
            .get("console_url")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        out.push(KeyPoolSpec {
            pool: pool.to_string(),
            label,
            description,
            purpose,
            optional,
            prefixes,
            console_url,
        });
    }
    out
}

pub(crate) fn parse_provider_descriptors(raw: &Value) -> Vec<ProviderDescriptor> {
    let Some(arr) = raw.as_array() else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(|item| {
            let id = item
                .get("id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())?
                .to_string();
            let name = item
                .get("name")
                .or_else(|| item.get("label"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(&id)
                .to_string();
            let pool = item
                .get("pool")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(&id)
                .to_string();
            let auth = item
                .get("auth")
                .and_then(Value::as_array)
                .map(|vals| {
                    vals.iter()
                        .filter_map(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            let quota_supported = item.get("quota_supported").and_then(Value::as_bool);
            let quota_pool = item
                .get("quota_pool")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let protocols = item
                .get("protocols")
                .and_then(Value::as_array)
                .map(|vals| {
                    vals.iter()
                        .filter_map(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            let supports_custom_instances = item
                .get("supports_custom_instances")
                .and_then(Value::as_bool);
            let default_base_url = item
                .get("default_base_url")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let extra_pools = parse_extra_pools(item.get("extra_pools"));
            Some(ProviderDescriptor {
                id,
                name,
                auth,
                pool,
                quota_supported,
                quota_pool,
                protocols,
                supports_custom_instances,
                default_base_url,
                extra_pools,
            })
        })
        .collect()
}

fn looks_unconfigured_hint(msg: &str) -> bool {
    let lower = msg.to_ascii_lowercase();
    msg.contains("未配置")
        || msg.contains("尚未配置")
        || msg.contains("尚未添加")
        || msg.contains("没有可用密钥")
        || msg.contains("未登录")
        || msg.contains("尚未登录")
        || msg.contains("缺少")
        || lower.contains("not configured")
        || lower.contains("missing")
        || lower.contains("no key")
        || lower.contains("empty pool")
}

pub(super) fn classify_quota_error(raw_code: Option<&str>, message: &str) -> ProviderQuotaStatus {
    match raw_code.map(str::trim) {
        Some("unsupported") => ProviderQuotaStatus::Unsupported,
        Some("invalid-input" | "needs-reauth" | "auth-expired" | "not-found" | "unconfigured") => {
            ProviderQuotaStatus::Unconfigured
        }
        Some("unauthorized") if looks_unconfigured_hint(message) => {
            ProviderQuotaStatus::Unconfigured
        }
        _ => ProviderQuotaStatus::Error,
    }
}

pub(crate) fn redact_quota_message(s: &Shared, raw: &str) -> String {
    pipeline::redact_observer_text(&s.keypools, &[], raw)
}

pub(super) fn redact_quota_json(keypools: &HostKeyPools, value: &mut Value) {
    match value {
        Value::String(text) => {
            *text = pipeline::redact_observer_text(keypools, &[], text);
        }
        Value::Array(items) => {
            for item in items {
                redact_quota_json(keypools, item);
            }
        }
        Value::Object(map) => {
            for v in map.values_mut() {
                redact_quota_json(keypools, v);
            }
        }
        Value::Null | Value::Bool(_) | Value::Number(_) => {}
    }
}

fn is_valid_hinted_pool_name(candidate: &str, plugin_id: &str, provider_id: &str) -> bool {
    let trimmed = candidate.trim();
    if trimmed.is_empty() || trimmed.len() > 64 {
        return false;
    }
    if trimmed == plugin_id || trimmed == provider_id {
        return false;
    }
    let bytes = trimmed.as_bytes();
    if !bytes[0].is_ascii_alphanumeric() {
        return false;
    }
    if !bytes
        .iter()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    {
        return false;
    }
    // Reject API key prefixes (e.g. `sk-mgmt-`) or trailing separators.
    if trimmed.ends_with('-')
        || trimmed.ends_with('_')
        || trimmed.ends_with('.')
        || trimmed.to_ascii_lowercase().starts_with("sk-")
    {
        return false;
    }
    true
}

fn take_pool_ident(s: &str) -> &str {
    let end = s
        .bytes()
        .position(|b| !(b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.')))
        .unwrap_or(s.len());
    &s[..end]
}

/// Extract a dedicated management/quota KeyPool name mentioned in an `Unconfigured` quota error
/// message (e.g. `provider-zenmux/zenmux-management` or `` KeyPool `zenmux-management` ``).
/// Generic across all plugins without hardcoding any plugin IDs.
pub(super) fn extract_hinted_quota_pool(
    plugin_id: &str,
    provider_id: &str,
    message: &str,
) -> Option<String> {
    if !plugin_id.is_empty() {
        let prefix = format!("{plugin_id}/");
        let mut search = message;
        while let Some(pos) = search.find(&prefix) {
            let after = &search[pos + prefix.len()..];
            let cand = take_pool_ident(after);
            if is_valid_hinted_pool_name(cand, plugin_id, provider_id) {
                return Some(cand.to_string());
            }
            search = after;
        }
    }

    const KEYWORDS: &[&str] = &[
        "keypool",
        "key_pool",
        "pool",
        "凭据池",
        "密钥池",
        "密钥标识",
    ];
    const STOPWORDS: &[&str] = &[
        "is",
        "are",
        "was",
        "be",
        "empty",
        "missing",
        "not",
        "no",
        "for",
        "of",
        "in",
        "to",
        "with",
        "has",
        "have",
        "need",
        "needs",
        "required",
        "configured",
        "unconfigured",
        "key",
        "keys",
    ];
    let lower = message.to_ascii_lowercase();
    let plugin_prefix = format!("{plugin_id}/");
    for kw in KEYWORDS {
        let mut offset = 0;
        while let Some(rel) = lower[offset..].find(kw) {
            let start = offset + rel;
            let end = start + kw.len();
            offset = end;
            if kw.is_ascii() {
                let prev_ident = start > 0 && message.as_bytes()[start - 1].is_ascii_alphanumeric();
                let next_ident =
                    end < message.len() && message.as_bytes()[end].is_ascii_alphanumeric();
                if prev_ident || next_ident {
                    continue;
                }
            }
            let rest = message[end..].trim_start_matches(|c: char| {
                c.is_whitespace() || matches!(c, ':' | '：' | '=' | '(' | '（')
            });
            let delimited = rest
                .strip_prefix('`')
                .and_then(|s| s.split_once('`').map(|(inner, _)| inner))
                .or_else(|| {
                    rest.strip_prefix('"')
                        .and_then(|s| s.split_once('"').map(|(inner, _)| inner))
                })
                .or_else(|| {
                    rest.strip_prefix('\'')
                        .and_then(|s| s.split_once('\'').map(|(inner, _)| inner))
                })
                .or_else(|| {
                    rest.strip_prefix('「')
                        .and_then(|s| s.split_once('」').map(|(inner, _)| inner))
                });
            if let Some(inner) = delimited {
                let cand = inner.strip_prefix(&plugin_prefix).unwrap_or(inner).trim();
                if is_valid_hinted_pool_name(cand, plugin_id, provider_id)
                    && !STOPWORDS.contains(&cand.to_ascii_lowercase().as_str())
                {
                    return Some(cand.to_string());
                }
                continue;
            }
            let tok = if let Some(after_slash) = rest.strip_prefix(&plugin_prefix) {
                take_pool_ident(after_slash)
            } else {
                take_pool_ident(rest)
            };
            if is_valid_hinted_pool_name(tok, plugin_id, provider_id)
                && !STOPWORDS.contains(&tok.to_ascii_lowercase().as_str())
            {
                return Some(tok.to_string());
            }
        }
    }

    None
}

pub(super) fn interpret_quota_value(
    keypools: &HostKeyPools,
    plugin_id: &str,
    desc: &ProviderDescriptor,
    value: Value,
    latency_ms: u64,
) -> ProviderQuotaEntry {
    if let Some(mut ok_val) = value.get("ok").cloned() {
        redact_quota_json(keypools, &mut ok_val);
        return match serde_json::from_value::<ProviderQuotaSnapshot>(ok_val.clone()) {
            Ok(mut snap) => {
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
                    quota_pool: desc.quota_pool.clone(),
                    status: ProviderQuotaStatus::Ok,
                    quota: Some(snap),
                    message: None,
                    latency_ms,
                }
            }
            Err(e) => ProviderQuotaEntry {
                plugin_id: plugin_id.to_string(),
                provider_id: desc.id.clone(),
                label: desc.name.clone(),
                quota_pool: desc.quota_pool.clone(),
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
    if let Some(err_val) = value.get("err") {
        let raw_code = err_val.get("code").and_then(Value::as_str);
        let raw_msg = err_val
            .get("message")
            .and_then(Value::as_str)
            .filter(|m| !m.trim().is_empty())
            .unwrap_or("配额查询失败");
        let redacted = pipeline::redact_observer_text(keypools, &[], raw_msg);
        let status = classify_quota_error(raw_code, &redacted);
        let quota_pool = desc.quota_pool.clone().or_else(|| {
            matches!(status, ProviderQuotaStatus::Unconfigured)
                .then(|| extract_hinted_quota_pool(plugin_id, &desc.id, &redacted))
                .flatten()
        });
        return ProviderQuotaEntry {
            plugin_id: plugin_id.to_string(),
            provider_id: desc.id.clone(),
            label: desc.name.clone(),
            quota_pool,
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

/// `GET /api/v1/providers`：轻量枚举全部已激活 `provider` 插件声明的供应商与能力提示（零上游网络请求）。
pub(super) async fn list_providers(
    State(s): State<Arc<Shared>>,
) -> Json<Vec<ProviderCapabilityInfo>> {
    let mut provider_plugins: Vec<(String, String)> = s
        .plugin_infos()
        .into_iter()
        .filter(|info| {
            matches!(info.state, PluginState::Active { .. })
                && info.slots.iter().any(|sl| sl.slot == "provider")
        })
        .map(|info| (info.id, info.name))
        .collect();
    provider_plugins.sort_by(|a, b| a.0.cmp(&b.0));

    let futs = provider_plugins
        .into_iter()
        .map(|(plugin_id, plugin_name)| {
            let s = Arc::clone(&s);
            async move {
                let Ok(plugin) = s.loader.plugin(&plugin_id).await else {
                    return Vec::new();
                };
                let Ok(out) = plugin
                    .call(
                        &CallContext::host().with_budget(QUOTA_LIST_BUDGET),
                        "provider",
                        "list-providers",
                        b"{}".to_vec(),
                    )
                    .await
                else {
                    return Vec::new();
                };
                let Ok(raw) = unwrap_result(out.value.unwrap_or(Value::Null)) else {
                    return Vec::new();
                };
                parse_provider_descriptors(&raw)
                    .into_iter()
                    .map(|desc| ProviderCapabilityInfo {
                        supports_custom_instances: desc
                            .supports_custom_instances
                            .unwrap_or(plugin_id == "provider-std"),
                        plugin_id: plugin_id.clone(),
                        plugin_name: plugin_name.clone(),
                        provider_id: desc.id,
                        name: desc.name,
                        auth: desc.auth,
                        quota_supported: desc.quota_supported,
                        quota_pool: desc.quota_pool,
                        protocols: desc.protocols,
                        default_base_url: desc.default_base_url,
                        extra_pools: desc.extra_pools,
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

#[derive(Debug, Deserialize, Default)]
pub(super) struct ProvidersQuotaQuery {
    /// 仅返回已配置对应 KeyPool 且支持配额查询的供应商条目（桌面端自适应隐藏未绑定区域/供应商）。
    #[serde(default)]
    configured_only: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum ConfiguredQuotaAction {
    /// Dedicated or primary quota pool has keys; invoke `provider.quota`.
    Query,
    /// Primary inference pool has keys, while dedicated management/quota pool is missing;
    /// emit an actionable `Unconfigured` entry pointing directly to the missing pool.
    PromptDedicatedPool(String),
    /// Provider has no keys configured at all; skip in `configured_only` mode.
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

/// `GET /api/v1/providers/quota`：按需并发查询全部已激活 `provider` 插件的配额与余额（03-plugin-abi.md §3.3）。
///
/// 单个插件或 provider 的超时、未配置、不支持或报错均局部隔离，绝不拖垮其它条目，且全部提示文本经宿主强制脱敏。
/// 传入 `?configured_only=true` 时，自动跳过未配置 KeyPool 的供应商与不支持配额的供应商（例如仅绑定 `minimax-cn` 时隐藏 `minimax-global`）。
pub(super) async fn providers_quota(
    State(s): State<Arc<Shared>>,
    Query(query): Query<ProvidersQuotaQuery>,
) -> Json<ProviderQuotaResponse> {
    let cfg = s.config();
    let configured_only = query.configured_only;
    let mut provider_plugins: Vec<(String, String)> = s
        .plugin_infos()
        .into_iter()
        .filter(|info| {
            matches!(info.state, PluginState::Active { .. })
                && info.slots.iter().any(|sl| sl.slot == "provider")
        })
        .map(|info| (info.id, info.name))
        .collect();
    provider_plugins.sort_by(|a, b| a.0.cmp(&b.0));

    // 1. 并发枚举各活跃 provider 插件导出的 provider 列表
    let list_futs = provider_plugins
        .into_iter()
        .map(|(plugin_id, plugin_name)| {
            let s = Arc::clone(&s);
            async move {
                let t0 = Instant::now();
                let plugin = match s.loader.plugin(&plugin_id).await {
                    Ok(p) => p,
                    Err(e) => {
                        return Err(ProviderQuotaEntry {
                            plugin_id: plugin_id.clone(),
                            provider_id: plugin_id,
                            label: plugin_name,
                            quota_pool: None,
                            status: ProviderQuotaStatus::Error,
                            quota: None,
                            message: Some(redact_quota_message(&s, &format!("加载插件失败：{e}"))),
                            latency_ms: t0.elapsed().as_millis() as u64,
                        });
                    }
                };
                let out = match plugin
                    .call(
                        &CallContext::host().with_budget(QUOTA_LIST_BUDGET),
                        "provider",
                        "list-providers",
                        b"{}".to_vec(),
                    )
                    .await
                {
                    Ok(o) => o,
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
                let raw = match unwrap_result(out.value.unwrap_or(Value::Null)) {
                    Ok(v) => v,
                    Err(e) => {
                        return Err(ProviderQuotaEntry {
                            plugin_id: plugin_id.clone(),
                            provider_id: plugin_id,
                            label: plugin_name,
                            quota_pool: None,
                            status: ProviderQuotaStatus::Error,
                            quota: None,
                            message: Some(redact_quota_message(&s, &e.message)),
                            latency_ms: t0.elapsed().as_millis() as u64,
                        });
                    }
                };
                Ok((plugin_id, plugin, parse_provider_descriptors(&raw)))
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
            Ok((plugin_id, plugin, descriptors)) => {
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
                    let s = Arc::clone(&s);
                    let plugin_id = plugin_id.clone();
                    let plugin = Arc::clone(&plugin);
                    quota_tasks.push(async move {
                        let pool = desc.quota_pool.clone().unwrap_or_else(|| desc.id.clone());
                        let args = serde_json::to_vec(&json!({
                            "provider-id": desc.id,
                            "cred": {"pool": pool},
                        }))
                        .unwrap_or_default();
                        let t0 = Instant::now();
                        match plugin
                            .call(
                                &CallContext::host().with_budget(QUOTA_CALL_BUDGET),
                                "provider",
                                "quota",
                                args,
                            )
                            .await
                        {
                            Ok(out) => interpret_quota_value(
                                &s.keypools,
                                &plugin_id,
                                &desc,
                                out.value.unwrap_or(Value::Null),
                                t0.elapsed().as_millis() as u64,
                            ),
                            Err(e) => ProviderQuotaEntry {
                                plugin_id,
                                provider_id: desc.id,
                                label: desc.name,
                                quota_pool: desc.quota_pool,
                                status: ProviderQuotaStatus::Error,
                                quota: None,
                                message: Some(redact_quota_message(&s, &e.to_string())),
                                latency_ms: t0.elapsed().as_millis() as u64,
                            },
                        }
                    });
                }
            }
        }
    }

    // 2. 并发拉取每个 provider 的配额快照（单条目超时与错误隔离）
    entries.extend(futures_util::future::join_all(quota_tasks).await);
    if configured_only {
        entries.retain(|e| retain_configured_quota_entry(&cfg, e));
    }
    entries.sort_by(|a, b| {
        a.plugin_id
            .cmp(&b.plugin_id)
            .then_with(|| a.provider_id.cmp(&b.provider_id))
    });

    Json(ProviderQuotaResponse {
        fetched_at: zenpie_x::now_unix_secs(),
        entries,
    })
}
