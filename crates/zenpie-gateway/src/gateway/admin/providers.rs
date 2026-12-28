use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::gateway::Json;
use crate::gateway::Query;
use axum::extract::State;
use axum::http::StatusCode;
use deser::{Deserialize, Serialize};
use zenpie_api::{
    ADMIN_HEADER, KeyPoolSpec, NetworkZone, PeerHealth, ProviderAuthMethod, ProviderCapabilityInfo,
    ProviderQuotaEntry, ProviderQuotaResponse, ProviderQuotaSnapshot, ProviderQuotaStatus,
    ProviderQuotaWindow, RefreshProviderQuotaRequest, RemoteQuotaNodeStatus,
    UpdateProviderProtocolRequest, federation_headers, paths,
};
use zenpie_core::config::{GatewayConfig, PeerRecord, normalize_preferred_protocol};
use zenpie_host::bus::{CallContext, PluginError};
use zenpie_host::wasm::{HostKeyPools, unwrap_result};
use zenpie_x::json::{Value, json};

use super::quota_cache::{QuotaFetch, QuotaProviderKey, RateLimitedQuota};
use super::{AdminError, AdminResult};
use crate::gateway::{Shared, pipeline, provider_models};

const QUOTA_LIST_BUDGET: Duration = Duration::from_secs(10);
const QUOTA_CALL_BUDGET: Duration = Duration::from_secs(12);
const REMOTE_QUOTA_TIMEOUT: Duration = Duration::from_secs(4);
const REMOTE_QUOTA_FORCE_TIMEOUT: Duration = Duration::from_secs(6);
const REMOTE_QUOTA_REFRESH_TIMEOUT: Duration = Duration::from_secs(15);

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
    #[deser(default)]
    pool: String,
    #[deser(default)]
    label: String,
    #[deser(default)]
    description: Option<String>,
    #[deser(default)]
    purpose: Option<String>,
    #[deser(default)]
    optional: bool,
    #[deser(default)]
    prefixes: Vec<String>,
    #[deser(default)]
    console_url: Option<String>,
}

#[derive(Deserialize)]
struct RawProviderAuthMethod {
    #[deser(default)]
    id: String,
    #[deser(default)]
    label: String,
    #[deser(default)]
    flow: Option<String>,
}

#[derive(Deserialize)]
struct RawProviderDescriptor {
    #[deser(default)]
    id: String,
    #[deser(default, alias = "label")]
    name: String,
    #[deser(default)]
    pool: String,
    #[deser(default)]
    auth: Vec<String>,
    #[deser(default)]
    quota_supported: Option<bool>,
    #[deser(default)]
    quota_pool: Option<String>,
    #[deser(default)]
    protocols: Vec<String>,
    #[deser(default)]
    supports_custom_instances: Option<bool>,
    #[deser(default)]
    supports_custom_endpoints: bool,
    #[deser(default)]
    default_base_url: Option<String>,
    #[deser(default)]
    kind: Option<String>,
    #[deser(default)]
    brand_label: Option<String>,
    #[deser(default)]
    short_label: Option<String>,
    #[deser(default)]
    aliases: Vec<String>,
    #[deser(default)]
    region: Option<String>,
    #[deser(default)]
    plan: Option<String>,
    #[deser(default)]
    plan_label: Option<String>,
    #[deser(default)]
    key_prefixes: Vec<String>,
    #[deser(default)]
    console_url: Option<String>,
    #[deser(default)]
    auth_methods: Vec<RawProviderAuthMethod>,
    #[deser(default)]
    extra_pools: Vec<RawKeyPoolSpec>,
    #[deser(default)]
    quota_exhausted_markers: Vec<String>,
}

pub(crate) fn parse_provider_descriptors(raw: &Value) -> Vec<ProviderDescriptor> {
    let Some(arr) = raw.as_array() else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(|item| {
            let d: RawProviderDescriptor = zenpie_x::json::from_value(item.clone()).ok()?;
            let id = non_empty_trimmed(Some(d.id))?;
            let name = non_empty_trimmed(Some(d.name)).unwrap_or_else(|| id.clone());
            let pool = non_empty_trimmed(Some(d.pool)).unwrap_or_else(|| id.clone());
            let mut auth_methods: Vec<ProviderAuthMethod> = Vec::new();
            for am in d.auth_methods {
                if let Some(am_id) = non_empty_trimmed(Some(am.id))
                    && !auth_methods.iter().any(|e| e.id == am_id)
                {
                    let am_label =
                        non_empty_trimmed(Some(am.label)).unwrap_or_else(|| am_id.clone());
                    auth_methods.push(ProviderAuthMethod {
                        id: am_id,
                        label: am_label,
                        flow: non_empty_trimmed(am.flow),
                    });
                }
            }
            let mut extra_pools: Vec<KeyPoolSpec> = Vec::new();
            for ep in d.extra_pools {
                if let Some(ep_pool) = non_empty_trimmed(Some(ep.pool))
                    && !extra_pools.iter().any(|e| e.pool == ep_pool)
                {
                    let ep_label =
                        non_empty_trimmed(Some(ep.label)).unwrap_or_else(|| ep_pool.clone());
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
            }
            let mut auth = clean_str_vec(d.auth);
            if auth.is_empty() && !auth_methods.is_empty() {
                auth = auth_methods.iter().map(|am| am.id.clone()).collect();
            }
            Some(ProviderDescriptor {
                id,
                name,
                pool,
                auth,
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

fn quota_entry(
    plugin_id: String,
    provider_id: String,
    label: String,
    quota_pool: Option<String>,
    status: ProviderQuotaStatus,
    message: Option<String>,
    latency_ms: u64,
) -> ProviderQuotaEntry {
    ProviderQuotaEntry {
        plugin_id,
        provider_id,
        label,
        quota_pool,
        status,
        quota: None,
        message,
        latency_ms,
        fetched_at: zenpie_x::now_unix_secs(),
        node_id: None,
        node_name: None,
        node_zone: None,
    }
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
    let redact = |msg: &str| pipeline::redact_observer_text(keypools, &[], msg);
    if let Some(mut ok_val) = value.get("ok").cloned() {
        pipeline::redact_value_in_place(keypools, &[], &mut ok_val);
        let pool = opt_str_field(&ok_val, "quota_pool").or_else(|| desc.quota_pool.clone());
        let msg = opt_str_field(&ok_val, "message");
        let label = opt_str_field(&ok_val, "label").unwrap_or_else(|| desc.name.clone());
        let status_opt = match ok_val.get("status").and_then(Value::as_str).map(str::trim) {
            Some("unconfigured") => Some((ProviderQuotaStatus::Unconfigured, "尚未配置密钥")),
            Some("unsupported") => {
                Some((ProviderQuotaStatus::Unsupported, "该供应商不支持配额查询"))
            }
            Some("error") => Some((ProviderQuotaStatus::Error, "配额查询失败")),
            Some("ok") | None => None,
            Some(other) => {
                return quota_entry(
                    plugin_id.to_string(),
                    desc.id.clone(),
                    desc.name.clone(),
                    pool,
                    ProviderQuotaStatus::Error,
                    Some(redact(&format!("未知的配额状态 `{other}`"))),
                    latency_ms,
                );
            }
        };
        if let Some((status, default_msg)) = status_opt {
            return quota_entry(
                plugin_id.to_string(),
                desc.id.clone(),
                label,
                pool,
                status,
                msg.or_else(|| Some(default_msg.into())),
                latency_ms,
            );
        }
        return match zenpie_x::json::from_value::<ProviderQuotaSnapshot>(ok_val.clone()) {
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
                    quota_pool: pool,
                    status: ProviderQuotaStatus::Ok,
                    quota: Some(snap),
                    message: msg,
                    latency_ms,
                    fetched_at: zenpie_x::now_unix_secs(),
                    node_id: None,
                    node_name: None,
                    node_zone: None,
                }
            }
            Err(e) => quota_entry(
                plugin_id.to_string(),
                desc.id.clone(),
                desc.name.clone(),
                pool,
                ProviderQuotaStatus::Error,
                Some(redact(&format!("配额响应格式不合法：{e}"))),
                latency_ms,
            ),
        };
    }
    if let Some(err_val) = value.get("err") {
        let raw_code = err_val.get("code").and_then(Value::as_str);
        let raw_msg = err_val
            .get("message")
            .and_then(Value::as_str)
            .filter(|m| !m.trim().is_empty())
            .unwrap_or("配额查询失败");
        return quota_entry(
            plugin_id.to_string(),
            desc.id.clone(),
            desc.name.clone(),
            desc.quota_pool.clone(),
            classify_quota_error(raw_code),
            Some(redact(raw_msg)),
            latency_ms,
        );
    }
    let msg = unwrap_result(value).map_or_else(|e| e.message, |_| "配额响应缺少 ok 信封".into());
    quota_entry(
        plugin_id.to_string(),
        desc.id.clone(),
        desc.name.clone(),
        desc.quota_pool.clone(),
        ProviderQuotaStatus::Error,
        Some(redact(&msg)),
        latency_ms,
    )
}

fn active_provider_plugins(s: &Shared) -> Vec<(String, String)> {
    let mut list = s.active_slot_plugin_id_names(zenpie_host::Slot::Provider);
    list.sort_by(|a, b| a.0.cmp(&b.0));
    list
}

pub(super) async fn list_providers(
    State(s): State<Arc<Shared>>,
) -> Json<Vec<ProviderCapabilityInfo>> {
    let cfg = s.config();
    let futs = active_provider_plugins(&s)
        .into_iter()
        .map(|(plugin_id, plugin_name)| {
            let (s, cfg) = (Arc::clone(&s), Arc::clone(&cfg));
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
    #[deser(default)]
    configured_only: bool,
    #[deser(default)]
    force: bool,
    #[deser(default)]
    include_remotes: bool,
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
    let base_pool = if desc.pool.is_empty() {
        desc.id.as_str()
    } else {
        desc.pool.as_str()
    };
    let dedicated_pool = desc
        .quota_pool
        .as_deref()
        .map(str::trim)
        .filter(|qp| !qp.is_empty() && *qp != base_pool);
    if let Some(qp) = dedicated_pool {
        if cfg.has_pool_keys(plugin_id, qp) {
            ConfiguredQuotaAction::Query
        } else if cfg.has_pool_keys(plugin_id, base_pool) {
            ConfiguredQuotaAction::PromptDedicatedPool(qp.to_string())
        } else {
            ConfiguredQuotaAction::Skip
        }
    } else if cfg.has_pool_keys(plugin_id, base_pool) {
        ConfiguredQuotaAction::Query
    } else {
        ConfiguredQuotaAction::Skip
    }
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
            let distinct = entry
                .quota_pool
                .as_deref()
                .map(str::trim)
                .is_some_and(|qp| !qp.is_empty() && qp != entry.provider_id);
            distinct
                && cfg
                    .keypools
                    .get(&entry.plugin_id)
                    .is_some_and(|pools| pools.values().any(|p| !p.keys.is_empty()))
        }
        _ => true,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct DesktopNodeRecord {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) zone: NetworkZone,
    #[deser(default, skip_serializing_if = Option::is_none)]
    pub(crate) env: Option<String>,
    pub(crate) inference_url: String,
    #[deser(default, skip_serializing_if = Option::is_none)]
    pub(crate) admin_url: Option<String>,
    #[deser(default, skip_serializing_if = Option::is_none)]
    pub(crate) admin_key: Option<String>,
}

fn load_desktop_nodes(s: &Shared) -> Vec<DesktopNodeRecord> {
    let path = s.dirs.data.join("desktop-nodes.json");
    let Ok(bytes) = std::fs::read(&path) else {
        return Vec::new();
    };
    zenpie_x::json::from_slice(&bytes).unwrap_or_default()
}

#[derive(Debug, Clone)]
struct RemoteQuotaTarget {
    id: String,
    name: String,
    zone: NetworkZone,
    peer: Option<PeerRecord>,
    admin_url: Option<String>,
    admin_key: Option<String>,
}

fn eligible_remote_quota_targets(s: &Shared) -> Vec<RemoteQuotaTarget> {
    let cfg = s.config();
    let desktop_nodes = load_desktop_nodes(s);
    let mut by_id: BTreeMap<String, RemoteQuotaTarget> = BTreeMap::new();
    let mut disabled_peer_ids = BTreeSet::new();

    for peer in &cfg.peers {
        let id = peer.id.trim();
        if id.is_empty() {
            continue;
        }
        if !peer.enabled {
            disabled_peer_ids.insert(id.to_string());
            continue;
        }
        let name = if peer.name.trim().is_empty() {
            id.to_string()
        } else {
            peer.name.trim().to_string()
        };
        by_id.insert(
            id.to_string(),
            RemoteQuotaTarget {
                id: id.to_string(),
                name,
                zone: NetworkZone::parse_lossy(&peer.zone),
                peer: Some(peer.clone()),
                admin_url: peer
                    .admin_url
                    .as_deref()
                    .map(|u| u.trim().trim_end_matches('/').to_string())
                    .filter(|u| !u.is_empty()),
                admin_key: None,
            },
        );
    }

    for rec in desktop_nodes {
        let id = rec.id.trim();
        if id.is_empty() || disabled_peer_ids.contains(id) {
            continue;
        }
        let admin_url = rec
            .admin_url
            .as_deref()
            .map(|u| u.trim().trim_end_matches('/').to_string())
            .filter(|u| !u.is_empty());
        let admin_key = rec
            .admin_key
            .as_deref()
            .map(str::trim)
            .filter(|k| !k.is_empty())
            .map(str::to_string);
        if let Some(existing) = by_id.get_mut(id) {
            if existing.name == existing.id && !rec.name.trim().is_empty() {
                existing.name = rec.name.trim().to_string();
            }
            if let Some(url) = admin_url {
                existing.admin_url = Some(url);
            }
            if let Some(key) = admin_key {
                existing.admin_key = Some(key);
            }
        } else {
            let name = if rec.name.trim().is_empty() {
                id.to_string()
            } else {
                rec.name.trim().to_string()
            };
            by_id.insert(
                id.to_string(),
                RemoteQuotaTarget {
                    id: id.to_string(),
                    name,
                    zone: rec.zone,
                    peer: None,
                    admin_url,
                    admin_key,
                },
            );
        }
    }

    by_id.into_values().collect()
}

fn is_loopback_url(raw_url: &str) -> bool {
    let Ok(parsed) = zenpie_x::url::Url::parse(raw_url.trim()) else {
        return false;
    };
    let Some(host) = parsed.host_str() else {
        return false;
    };
    let bare = host
        .trim_start_matches('[')
        .trim_end_matches(']')
        .trim_end_matches('.');
    bare.eq_ignore_ascii_case("localhost")
        || bare.eq_ignore_ascii_case("localhost.localdomain")
        || bare
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

fn remote_admin_http_client(s: &Shared, url: &str) -> Arc<zenpie_x::http::Client> {
    if is_loopback_url(url) {
        let net = zenpie_core::net::NetConfig {
            no_proxy: true,
            max_redirects: 0,
            ..zenpie_core::net::NetConfig::default()
        };
        if let Ok(client) = zenpie_core::net::plugin_http_client(&net, true) {
            return Arc::new(client);
        }
    }
    s.http_client()
}

fn sanitize_and_stamp_remote_entry(
    mut entry: ProviderQuotaEntry,
    target: &RemoteQuotaTarget,
) -> ProviderQuotaEntry {
    if let Some(q) = entry.quota.as_mut() {
        q.raw = None;
    }
    entry.node_id = Some(target.id.clone());
    entry.node_name = Some(target.name.clone());
    entry.node_zone = Some(target.zone);
    entry
}

fn sanitize_and_stamp_remote_entries(
    entries: Vec<ProviderQuotaEntry>,
    target: &RemoteQuotaTarget,
) -> Vec<ProviderQuotaEntry> {
    entries
        .into_iter()
        .filter(|e| {
            matches!(
                e.status,
                ProviderQuotaStatus::Ok | ProviderQuotaStatus::Error
            )
        })
        .map(|e| sanitize_and_stamp_remote_entry(e, target))
        .collect()
}

fn format_http_error(status: StatusCode, bytes: &[u8]) -> String {
    let body = String::from_utf8_lossy(bytes);
    let trimmed = body.trim();
    if trimmed.is_empty() {
        format!("HTTP {}", status.as_u16())
    } else {
        let brief: String = trimmed.chars().take(200).collect();
        format!("HTTP {}: {brief}", status.as_u16())
    }
}

async fn fetch_remote_quota_via_admin(
    client: &zenpie_x::http::Client,
    admin_url: &str,
    admin_key: &str,
    force: bool,
    timeout: Duration,
) -> Result<ProviderQuotaResponse, String> {
    let url = format!(
        "{}{}?configured_only=true&force={force}",
        admin_url.trim_end_matches('/'),
        paths::PROVIDERS_QUOTA
    );
    let resp = client
        .get(&url)
        .header(ADMIN_HEADER, admin_key)
        .timeout(timeout)
        .send()
        .await
        .map_err(|e| format!("连接远程管理接口失败：{e}"))?;
    let status = resp.status();
    let bytes = resp
        .bytes()
        .await
        .map_err(|e| format!("读取远程配额响应失败：{e}"))?;
    if !status.is_success() {
        return Err(format_http_error(status, &bytes));
    }
    zenpie_x::json::from_slice(&bytes).map_err(|e| format!("解析远程配额响应失败：{e}"))
}

async fn fetch_remote_quota_network(
    s: &Shared,
    target: &RemoteQuotaTarget,
    force: bool,
    timeout: Duration,
) -> Result<ProviderQuotaResponse, String> {
    if let Some(peer) = &target.peer {
        let (rec, api_key) = s
            .peer_record_and_key(&peer.id)
            .map_err(|e| format!("读取远程服务器密钥失败：{e}"))?;
        let net_snap = s.network.load();
        let client = s
            .peers
            .get_or_build_client(&net_snap, &s.config().net, &rec)
            .map_err(|e| format!("初始化远程服务器客户端失败：{e}"))?;
        let url = format!(
            "{}{}?force={force}",
            rec.inference_url.trim_end_matches('/'),
            paths::FEDERATION_QUOTA
        );
        let resp = client
            .get(&url)
            .header("authorization", format!("Bearer {api_key}"))
            .header(federation_headers::VIA, s.instance_id())
            .header(federation_headers::HOPS_REMAINING, "0")
            .timeout(timeout)
            .send()
            .await
            .map_err(|e| format!("远程服务器不可达：{e}"))?;
        let status = resp.status();
        if status == StatusCode::NOT_FOUND || status == StatusCode::METHOD_NOT_ALLOWED {
            if let (Some(admin_url), Some(admin_key)) =
                (target.admin_url.as_deref(), target.admin_key.as_deref())
            {
                return fetch_remote_quota_via_admin(&client, admin_url, admin_key, force, timeout)
                    .await;
            }
            return Err(format!(
                "远程服务器不支持联邦配额接口（HTTP {}）",
                status.as_u16()
            ));
        }
        let bytes = resp
            .bytes()
            .await
            .map_err(|e| format!("读取远程配额响应失败：{e}"))?;
        if !status.is_success() {
            return Err(format_http_error(status, &bytes));
        }
        return zenpie_x::json::from_slice(&bytes)
            .map_err(|e| format!("解析远程配额响应失败：{e}"));
    }

    if let (Some(admin_url), Some(admin_key)) =
        (target.admin_url.as_deref(), target.admin_key.as_deref())
    {
        let client = remote_admin_http_client(s, admin_url);
        return fetch_remote_quota_via_admin(&client, admin_url, admin_key, force, timeout).await;
    }

    Err("未配置远程访问凭证".into())
}

async fn fetch_remote_node_quota(
    s: Arc<Shared>,
    target: RemoteQuotaTarget,
    force: bool,
    now: u64,
) -> (Vec<ProviderQuotaEntry>, RemoteQuotaNodeStatus) {
    if !force && let Some(peer) = &target.peer {
        let rt = s.peers.runtime(&peer.id);
        if rt.health == PeerHealth::Unreachable {
            let stale = s.quota_cache.get_remote_stale(&target.id);
            let (entries, fetched_at) = stale
                .map(|c| {
                    (
                        sanitize_and_stamp_remote_entries(c.entries, &target),
                        c.fetched_at,
                    )
                })
                .unwrap_or_else(|| (Vec::new(), 0));
            return (
                entries,
                RemoteQuotaNodeStatus {
                    node_id: target.id.clone(),
                    node_name: target.name.clone(),
                    zone: target.zone,
                    reachable: false,
                    fetched_at,
                    error: rt.last_error.or_else(|| Some("远程服务器不可达".into())),
                },
            );
        }
    }

    if !force && let Some(cached) = s.quota_cache.get_remote_fresh(&target.id, now) {
        return (
            sanitize_and_stamp_remote_entries(cached.entries, &target),
            RemoteQuotaNodeStatus {
                node_id: target.id.clone(),
                node_name: target.name.clone(),
                zone: target.zone,
                reachable: true,
                fetched_at: cached.fetched_at,
                error: None,
            },
        );
    }

    let timeout = if force {
        REMOTE_QUOTA_FORCE_TIMEOUT
    } else {
        REMOTE_QUOTA_TIMEOUT
    };

    let do_fetch = {
        let s = Arc::clone(&s);
        let target = target.clone();
        async move {
            let start_gen = s.quota_cache.remote_generation();
            match fetch_remote_quota_network(&s, &target, force, timeout).await {
                Ok(resp) => {
                    let fetched_at = if resp.fetched_at == 0 {
                        now
                    } else {
                        resp.fetched_at
                    };
                    let entries = sanitize_and_stamp_remote_entries(resp.entries, &target);
                    s.quota_cache.store_remote_if_gen(
                        &target.id,
                        now,
                        fetched_at,
                        entries.clone(),
                        start_gen,
                    );
                    (
                        entries,
                        RemoteQuotaNodeStatus {
                            node_id: target.id.clone(),
                            node_name: target.name.clone(),
                            zone: target.zone,
                            reachable: true,
                            fetched_at,
                            error: None,
                        },
                    )
                }
                Err(err) => {
                    let redacted = redact_quota_message(&s, &err);
                    let stale = s.quota_cache.get_remote_stale(&target.id);
                    let (entries, fetched_at) = stale
                        .map(|c| {
                            (
                                sanitize_and_stamp_remote_entries(c.entries, &target),
                                c.fetched_at,
                            )
                        })
                        .unwrap_or_else(|| (Vec::new(), 0));
                    (
                        entries,
                        RemoteQuotaNodeStatus {
                            node_id: target.id.clone(),
                            node_name: target.name.clone(),
                            zone: target.zone,
                            reachable: false,
                            fetched_at,
                            error: Some(redacted),
                        },
                    )
                }
            }
        }
    };

    if force {
        do_fetch.await
    } else {
        match s
            .quota_cache
            .run_remote_flight(&target.id, || do_fetch)
            .await
        {
            Ok(result) => result,
            Err(err) => (
                Vec::new(),
                RemoteQuotaNodeStatus {
                    node_id: target.id,
                    node_name: target.name,
                    zone: target.zone,
                    reachable: false,
                    fetched_at: 0,
                    error: Some(err),
                },
            ),
        }
    }
}

pub(super) async fn providers_quota(
    State(s): State<Arc<Shared>>,
    Query(query): Query<ProvidersQuotaQuery>,
) -> Json<ProviderQuotaResponse> {
    let now = zenpie_x::now_unix_secs();
    if !query.include_remotes {
        return Json(
            s.quota_cache
                .get_or_fetch(query.configured_only, query.force, now, |held| {
                    fetch_providers_quota(&s, query.configured_only, held)
                })
                .await,
        );
    }

    let targets = eligible_remote_quota_targets(&s);
    let local_fut = s
        .quota_cache
        .get_or_fetch(query.configured_only, query.force, now, |held| {
            fetch_providers_quota(&s, query.configured_only, held)
        });
    let remotes_fut = futures_util::future::join_all(
        targets
            .into_iter()
            .map(|target| fetch_remote_node_quota(Arc::clone(&s), target, query.force, now)),
    );

    let (mut resp, remote_results) = tokio::join!(local_fut, remotes_fut);
    let mut remote_entries = Vec::new();
    let mut remote_nodes = Vec::new();
    let mut max_fetched_at = resp.fetched_at;
    for (entries, status) in remote_results {
        max_fetched_at = max_fetched_at.max(status.fetched_at);
        remote_entries.extend(entries);
        remote_nodes.push(status);
    }
    remote_entries.sort_by(|a, b| {
        a.node_id
            .cmp(&b.node_id)
            .then_with(|| a.plugin_id.cmp(&b.plugin_id))
            .then_with(|| a.provider_id.cmp(&b.provider_id))
    });
    remote_nodes.sort_by(|a, b| a.node_id.cmp(&b.node_id));
    resp.entries.extend(remote_entries);
    resp.remote_nodes = remote_nodes;
    resp.fetched_at = max_fetched_at;
    Json(resp)
}

async fn refresh_remote_quota_via_admin(
    client: &zenpie_x::http::Client,
    admin_url: &str,
    admin_key: &str,
    forward_body: Vec<u8>,
) -> Result<ProviderQuotaEntry, String> {
    let url = format!(
        "{}{}",
        admin_url.trim_end_matches('/'),
        paths::PROVIDERS_QUOTA_REFRESH
    );
    let resp = client
        .post(&url)
        .header(ADMIN_HEADER, admin_key)
        .header("content-type", "application/json")
        .body(forward_body)
        .timeout(REMOTE_QUOTA_REFRESH_TIMEOUT)
        .send()
        .await
        .map_err(|e| format!("连接远程管理接口失败：{e}"))?;
    let status = resp.status();
    let bytes = resp
        .bytes()
        .await
        .map_err(|e| format!("读取远程刷新响应失败：{e}"))?;
    if !status.is_success() {
        return Err(format_http_error(status, &bytes));
    }
    zenpie_x::json::from_slice(&bytes).map_err(|e| format!("解析远程刷新响应失败：{e}"))
}

async fn refresh_remote_provider_quota(
    s: &Shared,
    node_id: &str,
    plugin_id: &str,
    provider_id: &str,
    now: u64,
) -> AdminResult<ProviderQuotaEntry> {
    let start_gen = s.quota_cache.remote_generation();
    let target = eligible_remote_quota_targets(s)
        .into_iter()
        .find(|t| t.id == node_id)
        .ok_or_else(|| {
            AdminError::new(
                StatusCode::NOT_FOUND,
                "not_found",
                format!("未找到远程服务器 {node_id}"),
            )
        })?;
    let forward_body = zenpie_x::json::to_vec(&RefreshProviderQuotaRequest {
        plugin_id: plugin_id.to_string(),
        provider_id: provider_id.to_string(),
        node_id: None,
    })
    .map_err(|e| AdminError::new(StatusCode::INTERNAL_SERVER_ERROR, "internal", e.to_string()))?;

    let fetched = if let Some(peer) = &target.peer {
        let (rec, api_key) = s.peer_record_and_key(&peer.id).map_err(|e| {
            AdminError::new(
                StatusCode::BAD_GATEWAY,
                "remote_quota_refresh_failed",
                e.to_string(),
            )
        })?;
        let net_snap = s.network.load();
        let client = s
            .peers
            .get_or_build_client(&net_snap, &s.config().net, &rec)
            .map_err(|e| {
                AdminError::new(
                    StatusCode::BAD_GATEWAY,
                    "remote_quota_refresh_failed",
                    e.to_string(),
                )
            })?;
        let url = format!(
            "{}{}",
            rec.inference_url.trim_end_matches('/'),
            paths::FEDERATION_QUOTA_REFRESH
        );
        let resp = client
            .post(&url)
            .header("authorization", format!("Bearer {api_key}"))
            .header("content-type", "application/json")
            .header(federation_headers::VIA, s.instance_id())
            .header(federation_headers::HOPS_REMAINING, "0")
            .body(forward_body.clone())
            .timeout(REMOTE_QUOTA_REFRESH_TIMEOUT)
            .send()
            .await
            .map_err(|e| {
                AdminError::new(
                    StatusCode::BAD_GATEWAY,
                    "remote_quota_refresh_failed",
                    redact_quota_message(s, &format!("远程服务器不可达：{e}")),
                )
            })?;
        let status = resp.status();
        if status == StatusCode::NOT_FOUND || status == StatusCode::METHOD_NOT_ALLOWED {
            if let (Some(admin_url), Some(admin_key)) =
                (target.admin_url.as_deref(), target.admin_key.as_deref())
            {
                refresh_remote_quota_via_admin(&client, admin_url, admin_key, forward_body)
                    .await
                    .map_err(|e| {
                        AdminError::new(
                            StatusCode::BAD_GATEWAY,
                            "remote_quota_refresh_failed",
                            redact_quota_message(s, &e),
                        )
                    })?
            } else {
                return Err(AdminError::new(
                    StatusCode::BAD_GATEWAY,
                    "remote_quota_refresh_failed",
                    format!(
                        "远程服务器不支持联邦配额刷新接口（HTTP {}）",
                        status.as_u16()
                    ),
                ));
            }
        } else {
            let bytes = resp.bytes().await.map_err(|e| {
                AdminError::new(
                    StatusCode::BAD_GATEWAY,
                    "remote_quota_refresh_failed",
                    redact_quota_message(s, &format!("读取远程刷新响应失败：{e}")),
                )
            })?;
            if !status.is_success() {
                return Err(AdminError::new(
                    StatusCode::BAD_GATEWAY,
                    "remote_quota_refresh_failed",
                    redact_quota_message(s, &format_http_error(status, &bytes)),
                ));
            }
            zenpie_x::json::from_slice(&bytes).map_err(|e| {
                AdminError::new(
                    StatusCode::BAD_GATEWAY,
                    "remote_quota_refresh_failed",
                    redact_quota_message(s, &format!("解析远程刷新响应失败：{e}")),
                )
            })?
        }
    } else if let (Some(admin_url), Some(admin_key)) =
        (target.admin_url.as_deref(), target.admin_key.as_deref())
    {
        let client = remote_admin_http_client(s, admin_url);
        refresh_remote_quota_via_admin(&client, admin_url, admin_key, forward_body)
            .await
            .map_err(|e| {
                AdminError::new(
                    StatusCode::BAD_GATEWAY,
                    "remote_quota_refresh_failed",
                    redact_quota_message(s, &e),
                )
            })?
    } else {
        return Err(AdminError::new(
            StatusCode::BAD_GATEWAY,
            "remote_quota_refresh_failed",
            "未配置远程访问凭证",
        ));
    };

    let mut entry = sanitize_and_stamp_remote_entry(fetched, &target);
    if entry.fetched_at == 0 {
        entry.fetched_at = now;
    }
    s.quota_cache
        .merge_remote_single(&target.id, &entry, entry.fetched_at, start_gen);
    Ok(Json(entry))
}

pub(super) async fn refresh_provider_quota(
    State(s): State<Arc<Shared>>,
    Json(req): Json<RefreshProviderQuotaRequest>,
) -> AdminResult<ProviderQuotaEntry> {
    let plugin_id = req.plugin_id.trim().to_string();
    let provider_id = req.provider_id.trim().to_string();
    if plugin_id.is_empty() || provider_id.is_empty() {
        return Err(AdminError::new(
            StatusCode::BAD_REQUEST,
            "invalid_input",
            "plugin_id 与 provider_id 不能为空",
        ));
    }
    let now = zenpie_x::now_unix_secs();
    if let Some(node_id) = req
        .node_id
        .as_deref()
        .map(str::trim)
        .filter(|id| !id.is_empty())
    {
        return refresh_remote_provider_quota(&s, node_id, &plugin_id, &provider_id, now).await;
    }
    let entry = s
        .quota_cache
        .refresh_single(&plugin_id, &provider_id, now, || {
            fetch_single_provider_quota(&s, &plugin_id, &provider_id)
        })
        .await;
    Ok(Json(entry))
}

fn quota_rate_limit(err_val: &Value) -> Option<Option<u64>> {
    matches!(
        err_val.get("code").and_then(Value::as_str).map(str::trim),
        Some("quota-exhausted" | "rate-limited")
    )
    .then(|| PluginError::from_wire(err_val).retry_after_ms)
}

async fn fetch_one_provider_quota(
    s: &Arc<Shared>,
    plugin_id: &str,
    desc: &ProviderDescriptor,
) -> (ProviderQuotaEntry, Option<Option<u64>>) {
    let t0 = Instant::now();
    let plugin = match s.loader.plugin(plugin_id).await {
        Ok(p) => p,
        Err(e) => {
            return (
                quota_entry(
                    plugin_id.to_string(),
                    desc.id.clone(),
                    desc.name.clone(),
                    desc.quota_pool.clone(),
                    ProviderQuotaStatus::Error,
                    Some(redact_quota_message(s, &format!("加载插件失败：{e}"))),
                    t0.elapsed().as_millis() as u64,
                ),
                None,
            );
        }
    };
    let pool = desc
        .quota_pool
        .clone()
        .filter(|p| !p.trim().is_empty())
        .unwrap_or_else(|| {
            if desc.pool.is_empty() {
                desc.id.clone()
            } else {
                desc.pool.clone()
            }
        });
    s.provider_oauth
        .ensure_pool_fresh_before_call(s, plugin_id, &desc.id, &pool)
        .await;
    let args = zenpie_x::json::to_vec(&json!({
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
                    plugin_id,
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
                interpret_quota_value(
                    &s.keypools,
                    plugin_id,
                    desc,
                    value,
                    t0.elapsed().as_millis() as u64,
                ),
                rate_limited,
            )
        }
        Err(e) => (
            quota_entry(
                plugin_id.to_string(),
                desc.id.clone(),
                desc.name.clone(),
                desc.quota_pool.clone(),
                ProviderQuotaStatus::Error,
                Some(redact_quota_message(s, &e.to_string())),
                t0.elapsed().as_millis() as u64,
            ),
            None,
        ),
    }
}

pub(crate) async fn fetch_single_provider_quota(
    s: &Arc<Shared>,
    plugin_id: &str,
    provider_id: &str,
) -> (ProviderQuotaEntry, Option<Option<u64>>) {
    let t0 = Instant::now();
    let raw = match s
        .loader
        .call_cached_metadata(
            plugin_id,
            &CallContext::host().with_budget(QUOTA_LIST_BUDGET),
            "provider",
            "list-providers",
            b"{}",
        )
        .await
    {
        Ok(raw) => raw,
        Err(e) => {
            return (
                quota_entry(
                    plugin_id.to_string(),
                    provider_id.to_string(),
                    provider_id.to_string(),
                    None,
                    ProviderQuotaStatus::Error,
                    Some(redact_quota_message(
                        s,
                        &format!("读取 provider 列表失败：{e}"),
                    )),
                    t0.elapsed().as_millis() as u64,
                ),
                None,
            );
        }
    };
    let Some(desc) = parse_provider_descriptors(&raw)
        .into_iter()
        .find(|d| d.id == provider_id)
    else {
        return (
            quota_entry(
                plugin_id.to_string(),
                provider_id.to_string(),
                provider_id.to_string(),
                None,
                ProviderQuotaStatus::Unconfigured,
                Some("未找到对应的供应商配置".into()),
                t0.elapsed().as_millis() as u64,
            ),
            None,
        );
    };
    if desc.quota_supported == Some(false) {
        return (
            quota_entry(
                plugin_id.to_string(),
                desc.id,
                desc.name,
                desc.quota_pool,
                ProviderQuotaStatus::Unsupported,
                Some("该供应商不支持配额查询".into()),
                0,
            ),
            None,
        );
    }
    let cfg = s.config();
    match plan_configured_quota_check(&cfg, plugin_id, &desc) {
        ConfiguredQuotaAction::Query => fetch_one_provider_quota(s, plugin_id, &desc).await,
        ConfiguredQuotaAction::PromptDedicatedPool(qp) => (
            quota_entry(
                plugin_id.to_string(),
                desc.id,
                desc.name,
                Some(qp.clone()),
                ProviderQuotaStatus::Unconfigured,
                Some(format!(
                    "尚未添加密钥：请在密钥设置中添加 {qp} 密钥后查看套餐与账户余额。"
                )),
                0,
            ),
            None,
        ),
        ConfiguredQuotaAction::Skip => (
            quota_entry(
                plugin_id.to_string(),
                desc.id,
                desc.name,
                desc.quota_pool,
                ProviderQuotaStatus::Unconfigured,
                Some("尚未配置密钥".into()),
                0,
            ),
            None,
        ),
    }
}

pub(crate) async fn fetch_providers_quota(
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
                let raw = s
                    .loader
                    .call_cached_metadata(
                        &plugin_id,
                        &CallContext::host().with_budget(QUOTA_LIST_BUDGET),
                        "provider",
                        "list-providers",
                        b"{}",
                    )
                    .await
                    .map_err(|e| {
                        quota_entry(
                            plugin_id.clone(),
                            plugin_id.clone(),
                            plugin_name,
                            None,
                            ProviderQuotaStatus::Error,
                            Some(redact_quota_message(
                                &s,
                                &format!("读取 provider 列表失败：{e}"),
                            )),
                            t0.elapsed().as_millis() as u64,
                        )
                    })?;
                Ok::<_, ProviderQuotaEntry>((plugin_id, parse_provider_descriptors(&raw)))
            }
        });

    let mut entries = Vec::new();
    let mut quota_tasks = Vec::new();
    for item in futures_util::future::join_all(list_futs).await {
        match item {
            Err(err_entry) => {
                let has_any = cfg
                    .keypools
                    .get(&err_entry.plugin_id)
                    .is_some_and(|pools| pools.values().any(|p| !p.keys.is_empty()));
                if !configured_only || has_any {
                    entries.push(err_entry);
                }
            }
            Ok((plugin_id, descriptors)) => {
                for desc in descriptors {
                    if desc.quota_supported == Some(false) {
                        if !configured_only {
                            entries.push(quota_entry(
                                plugin_id.clone(),
                                desc.id,
                                desc.name,
                                desc.quota_pool,
                                ProviderQuotaStatus::Unsupported,
                                Some("该供应商不支持配额查询".into()),
                                0,
                            ));
                        }
                        continue;
                    }
                    if configured_only {
                        match plan_configured_quota_check(&cfg, &plugin_id, &desc) {
                            ConfiguredQuotaAction::Query => {}
                            ConfiguredQuotaAction::PromptDedicatedPool(qp) => {
                                let msg = format!(
                                    "尚未添加密钥：请在密钥设置中添加 {qp} 密钥后查看套餐与账户余额。"
                                );
                                entries.push(quota_entry(
                                    plugin_id.clone(),
                                    desc.id,
                                    desc.name,
                                    Some(qp),
                                    ProviderQuotaStatus::Unconfigured,
                                    Some(msg),
                                    0,
                                ));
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
                    let (s, plugin_id) = (Arc::clone(s), plugin_id.clone());
                    quota_tasks.push(async move {
                        let (entry, rate_limited) =
                            fetch_one_provider_quota(&s, &plugin_id, &desc).await;
                        (key, entry, rate_limited)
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
            remote_nodes: Vec::new(),
        },
        rate_limited,
    }
}
