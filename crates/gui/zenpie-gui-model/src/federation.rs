pub mod uri;

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use zenpie_api::{NetworkZone, RequestTrace, TraceHop};

use crate::client::NodeTrace;
use crate::i18n::{HostKey, Locale, current_locale, host_f, host_t, host_text};
pub use uri::{
    compact_host_port, derive_endpoints, infer_network_zone, looks_like_pairing_uri,
    mask_secret_preview, normalize_http_url, parse_connect_input, parse_pairing_uri,
    percent_decode, sanitize_server_id,
};

#[derive(Debug)]
pub enum FederationError {
    UnknownNode(String),
    ReadOnlyNode(String),
    Io(std::io::Error),
    Json(zenpie_x::json::JsonError),
}

impl std::fmt::Display for FederationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnknownNode(v) => f.write_str(&host_f(HostKey::FedUnknownNode, &[("id", v)])),
            Self::ReadOnlyNode(v) => f.write_str(&host_f(HostKey::FedReadOnlyNode, &[("id", v)])),
            Self::Io(v) => {
                let detail = v.to_string();
                f.write_str(&host_f(HostKey::FedIoFailed, &[("detail", &detail)]))
            }
            Self::Json(v) => {
                let detail = v.to_string();
                f.write_str(&host_f(HostKey::FedJsonFailed, &[("detail", &detail)]))
            }
        }
    }
}

impl std::error::Error for FederationError {}
impl From<std::io::Error> for FederationError {
    fn from(v: std::io::Error) -> Self {
        Self::Io(v)
    }
}
impl From<zenpie_x::json::JsonError> for FederationError {
    fn from(v: zenpie_x::json::JsonError) -> Self {
        Self::Json(v)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesktopNodeRecord {
    pub id: String,
    pub name: String,
    pub zone: NetworkZone,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env: Option<String>,
    pub inference_url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub admin_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub admin_key: Option<String>,
}

#[derive(Debug, Clone)]
pub struct DesktopNodeStore {
    path: PathBuf,
}

impl DesktopNodeStore {
    pub fn in_data_dir(data_dir: impl AsRef<Path>) -> Self {
        Self {
            path: data_dir.as_ref().join("desktop-nodes.json"),
        }
    }
    pub fn load(&self) -> Result<Vec<DesktopNodeRecord>, FederationError> {
        if !self.path.exists() {
            return Ok(Vec::new());
        }
        Ok(zenpie_x::json::from_slice(&std::fs::read(&self.path)?)?)
    }
    pub fn save(&self, records: &[DesktopNodeRecord]) -> Result<(), FederationError> {
        zenpie_x::atomic_write_restricted(&self.path, &zenpie_x::json::to_vec_pretty(&records)?)?;
        Ok(())
    }
    pub fn upsert(
        &self,
        record: DesktopNodeRecord,
    ) -> Result<Vec<DesktopNodeRecord>, FederationError> {
        let mut list = self.load()?;
        match list.iter_mut().find(|r| r.id == record.id) {
            Some(e) => *e = record,
            None => list.push(record),
        }
        self.save(&list)?;
        Ok(list)
    }
    pub fn remove(&self, id: &str) -> Result<Vec<DesktopNodeRecord>, FederationError> {
        let mut list = self.load()?;
        list.retain(|r| r.id != id);
        self.save(&list)?;
        Ok(list)
    }
}

pub const fn zone_label_for(zone: NetworkZone, locale: Locale) -> &'static str {
    let key = match zone {
        NetworkZone::Local => HostKey::FedZoneLocal,
        NetworkZone::Intranet => HostKey::FedZoneIntranet,
        NetworkZone::External => HostKey::FedZoneExternal,
        _ => HostKey::FedZoneUnknown,
    };
    host_text(locale, key)
}

pub fn zone_label(zone: NetworkZone) -> &'static str {
    zone_label_for(zone, current_locale())
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TraceRow {
    pub request_id: String,
    pub started_at_ms: u64,
    pub kind: String,
    pub agent: String,
    pub key_id: Option<String>,
    pub target: String,
    pub protocol: Option<String>,
    pub upstream_protocol: Option<String>,
    pub translated: bool,
    pub translation_warnings: Vec<String>,
    pub actual_model: Option<String>,
    pub served_model: Option<String>,
    pub reasoning_effort: Option<String>,
    pub provider: String,
    pub provider_raw: String,
    pub purpose: Option<zenpie_api::UsagePurpose>,
    pub purpose_tag: Option<String>,
    pub billing_mode: Option<zenpie_api::BillingMode>,
    pub route_name: Option<String>,
    pub status: u16,
    pub total_ms: u64,
    pub ttft_ms: Option<u64>,
    pub first_text_ms: Option<u64>,
    pub generation_ms: Option<u64>,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub reasoning_tokens: Option<u64>,
    pub reasoning_observed: bool,
    pub cache_read_tokens: Option<u64>,
    pub cache_write_tokens: Option<u64>,
    pub cache_write_1h_tokens: Option<u64>,
    pub stop_reason: Option<String>,
    pub tools_offered: Option<u32>,
    pub tool_calls: Vec<zenpie_api::TraceToolCall>,
    pub web_search_requests: Option<u32>,
    pub web_search_mode: Option<String>,
    pub error_summary: Option<String>,
    pub chain: String,
    pub hops: Vec<TraceHop>,
    pub cross_zone_fallback: bool,
    pub linked: bool,
    pub billed_cost_micros: u64,
    pub list_cost_micros: u64,
    pub cache_saved_micros: u64,
    pub cost_unpriced: bool,
}

fn usd_micros(v: f64) -> u64 {
    (v.max(0.0) * 1_000_000.0).round() as u64
}

fn hop_label(h: &TraceHop) -> String {
    let what = match h.target.as_str() {
        "peer" => format!(
            "{}{}",
            h.peer_id.as_deref().unwrap_or("?"),
            h.model
                .as_deref()
                .map(|m| format!("/{m}"))
                .unwrap_or_default()
        ),
        "mcp" => format!("MCP {}", h.model.as_deref().unwrap_or("?")),
        _ => format!(
            "{}/{}:{}",
            h.plugin.as_deref().unwrap_or("?"),
            h.provider.as_deref().unwrap_or("?"),
            h.model.as_deref().unwrap_or("—")
        ),
    };
    let note = |lbl: &str| match h.detail.as_deref() {
        Some(d) => {
            if current_locale() == Locale::ZhCn {
                format!("{what}（{lbl}：{d}）")
            } else {
                format!("{what} ({lbl}: {d})")
            }
        }
        None => {
            if current_locale() == Locale::ZhCn {
                format!("{what}（{lbl}）")
            } else {
                format!("{what} ({lbl})")
            }
        }
    };
    match h.outcome.as_str() {
        "skipped" => note(host_t(HostKey::FedHopSkipped)),
        "blocked" => note(host_t(HostKey::FedHopBlocked)),
        _ => {
            let mut label = format!(
                "{what} {}·{}ms",
                h.status
                    .map_or_else(|| h.outcome.clone(), |s| s.to_string()),
                h.latency_ms
            );
            if h.translated {
                let tp = h.upstream_protocol.as_deref().unwrap_or("?");
                if h.translation_warnings.is_empty() {
                    label.push_str(&format!(" [⇄{tp}]"));
                } else {
                    let warnings = h.translation_warnings.join(",");
                    label.push_str(&host_f(
                        HostKey::FedHopWarning,
                        &[("proto", tp), ("warnings", &warnings)],
                    ));
                }
            }
            label
        }
    }
}

macro_rules! ds_or {
    ($e:expr, $ds:expr, $f:ident) => {
        $e.$f.or_else(|| $ds.and_then(|d| d.$f))
    };
    (clone $e:expr, $ds:expr, $f:ident) => {
        $e.$f.clone().or_else(|| $ds.and_then(|d| d.$f.clone()))
    };
}

pub fn trace_row(entry: &RequestTrace, linked: &[NodeTrace]) -> TraceRow {
    let downstream: Vec<&NodeTrace> = linked
        .iter()
        .filter(|t| {
            t.trace.request_id == entry.request_id
                && t.trace.instance_id != entry.instance_id
                && t.trace.via.iter().any(|v| v == &entry.instance_id)
        })
        .collect();
    let mut parts = vec![
        entry
            .agent
            .clone()
            .unwrap_or_else(|| host_t(HostKey::FedHopUnknownTool).into()),
    ];
    let (mut used, mut any_linked) = (vec![false; downstream.len()], false);
    for h in &entry.hops {
        let mut seg = hop_label(h);
        if h.target == "peer"
            && h.status.is_some()
            && let Some((i, r)) = downstream.iter().enumerate().find(|(i, _)| !used[*i])
        {
            used[i] = true;
            any_linked = true;
            let inner: Vec<String> = r.trace.hops.iter().map(hop_label).collect();
            seg.push_str(&format!(" ⟶ [{}] {}", r.node_name, inner.join(" → ")));
        }
        parts.push(seg);
    }
    let winning = entry
        .hops
        .iter()
        .rev()
        .find(|h| h.outcome == "ok")
        .or_else(|| entry.hops.last());
    let provider = winning
        .map(|h| match h.target.as_str() {
            "peer" => format!("peer:{}", h.peer_id.as_deref().unwrap_or("?")),
            "mcp" => "MCP".into(),
            _ => h
                .provider
                .as_deref()
                .filter(|s| !s.is_empty())
                .or_else(|| h.plugin.as_deref().filter(|s| !s.is_empty()))
                .unwrap_or("provider")
                .into(),
        })
        .unwrap_or_else(|| "—".into());
    let provider_raw = entry
        .provider
        .clone()
        .filter(|p| !p.trim().is_empty())
        .or_else(|| {
            winning.and_then(|h| match h.target.as_str() {
                "peer" => h.peer_id.clone(),
                "mcp" => Some("mcp".into()),
                _ => h.provider.clone().or_else(|| h.plugin.clone()),
            })
        })
        .unwrap_or_default();
    let ds = downstream.first().map(|r| &r.trace);
    TraceRow {
        request_id: entry.request_id.clone(),
        started_at_ms: entry.started_at_ms,
        kind: entry.kind.clone(),
        agent: entry.agent.clone().unwrap_or_else(|| "—".into()),
        key_id: entry.key_id.clone(),
        target: entry.model.clone().unwrap_or_else(|| "—".into()),
        protocol: entry.protocol.clone(),
        upstream_protocol: winning.and_then(|h| h.upstream_protocol.clone()),
        translated: winning.is_some_and(|h| h.translated),
        translation_warnings: winning
            .map(|h| h.translation_warnings.clone())
            .unwrap_or_default(),
        actual_model: entry
            .actual_model
            .clone()
            .or_else(|| winning.and_then(|h| h.model.clone()))
            .or_else(|| ds.and_then(|d| d.actual_model.clone())),
        served_model: ds_or!(clone entry, ds, served_model),
        reasoning_effort: ds_or!(clone entry, ds, reasoning_effort),
        provider,
        provider_raw,
        purpose: entry.purpose,
        purpose_tag: entry.purpose_tag.clone(),
        billing_mode: entry.billing_mode,
        route_name: entry.route_name.clone(),
        status: entry.status,
        total_ms: entry.total_ms,
        ttft_ms: ds_or!(entry, ds, ttft_ms),
        first_text_ms: ds_or!(entry, ds, first_text_ms),
        generation_ms: ds_or!(entry, ds, generation_ms),
        input_tokens: ds_or!(entry, ds, input_tokens),
        output_tokens: ds_or!(entry, ds, output_tokens),
        reasoning_tokens: ds_or!(entry, ds, reasoning_tokens),
        reasoning_observed: entry.reasoning_observed || ds.is_some_and(|d| d.reasoning_observed),
        cache_read_tokens: ds_or!(entry, ds, cache_read_tokens),
        cache_write_tokens: ds_or!(entry, ds, cache_write_tokens),
        cache_write_1h_tokens: ds_or!(entry, ds, cache_write_1h_tokens),
        stop_reason: ds_or!(clone entry, ds, stop_reason),
        tools_offered: ds_or!(entry, ds, tools_offered),
        tool_calls: if entry.tool_calls.is_empty() {
            ds.map(|d| d.tool_calls.clone()).unwrap_or_default()
        } else {
            entry.tool_calls.clone()
        },
        web_search_requests: ds_or!(entry, ds, web_search_requests),
        web_search_mode: ds_or!(clone entry, ds, web_search_mode),
        error_summary: ds_or!(clone entry, ds, error_summary),
        chain: parts.join(" → "),
        hops: entry.hops.clone(),
        cross_zone_fallback: entry.cross_zone_fallback,
        billed_cost_micros: usd_micros(entry.billed_cost_usd),
        list_cost_micros: usd_micros(entry.list_cost_usd),
        cache_saved_micros: usd_micros(entry.cache_saved_usd),
        cost_unpriced: entry.has_pricing == Some(false) && entry.kind != "mcp",
        linked: any_linked,
    }
}
