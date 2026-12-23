pub mod uri;

pub use uri::{
    ParsedRemoteConnect, RemoteUriError, compact_host_port, derive_endpoints,
    extract_pairing_uri_token, infer_network_zone, looks_like_pairing_uri, mask_secret_preview,
    normalize_http_url, parse_connect_input, parse_pairing_uri, percent_decode, sanitize_server_id,
};

use std::path::{Path, PathBuf};

use crate::client::NodeTrace;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use zenpie_api::{NetworkZone, RequestTrace, TraceHop};

#[derive(Debug, Error)]
pub enum FederationError {
    #[error("未找到远程服务器 {0}")]
    UnknownNode(String),

    #[error("远程服务器 {0} 未填写管理密钥（当前为只读调用模式），无法修改该服务器设置")]
    ReadOnlyNode(String),

    #[error("远程服务器列表读写失败：{0}")]
    Io(#[from] std::io::Error),

    #[error("远程服务器列表解析失败：{0}")]
    Json(#[from] zenpie_x::json::JsonError),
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

const DESKTOP_NODES_FILE: &str = "desktop-nodes.json";

#[derive(Debug, Clone)]
pub struct DesktopNodeStore {
    path: PathBuf,
}

impl DesktopNodeStore {
    pub fn in_data_dir(data_dir: impl AsRef<Path>) -> Self {
        Self {
            path: data_dir.as_ref().join(DESKTOP_NODES_FILE),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn load(&self) -> Result<Vec<DesktopNodeRecord>, FederationError> {
        if !self.path.exists() {
            return Ok(Vec::new());
        }
        let raw = std::fs::read(&self.path)?;
        Ok(zenpie_x::json::from_slice(&raw)?)
    }

    pub fn save(&self, records: &[DesktopNodeRecord]) -> Result<(), FederationError> {
        let bytes = zenpie_x::json::to_vec_pretty(records)?;
        zenpie_x::atomic_write_restricted(&self.path, &bytes)?;
        Ok(())
    }

    pub fn upsert(
        &self,
        record: DesktopNodeRecord,
    ) -> Result<Vec<DesktopNodeRecord>, FederationError> {
        let mut list = self.load()?;
        if let Some(existing) = list.iter_mut().find(|r| r.id == record.id) {
            *existing = record;
        } else {
            list.push(record);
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

pub fn zone_label(zone: NetworkZone) -> &'static str {
    match zone {
        NetworkZone::Local => "本机",
        NetworkZone::Intranet => "局域网",
        NetworkZone::External => "公网",
        _ => "未知",
    }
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
    match h.outcome.as_str() {
        "skipped" => format!(
            "{what}（跳过{}）",
            h.detail
                .as_deref()
                .map(|d| format!("：{d}"))
                .unwrap_or_default()
        ),
        "blocked" => format!(
            "{what}（拦截{}）",
            h.detail
                .as_deref()
                .map(|d| format!("：{d}"))
                .unwrap_or_default()
        ),
        _ => {
            let status = h
                .status
                .map_or_else(|| h.outcome.clone(), |s| s.to_string());
            let mut label = format!("{what} {status}·{}ms", h.latency_ms);
            if h.translated {
                let target_proto = h.upstream_protocol.as_deref().unwrap_or("?");
                if h.translation_warnings.is_empty() {
                    label.push_str(&format!(" [⇄{target_proto}]"));
                } else {
                    label.push_str(&format!(
                        " [⇄{target_proto} · 告警:{}]",
                        h.translation_warnings.join(",")
                    ));
                }
            }
            label
        }
    }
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
            .unwrap_or_else(|| "（未识别工具）".into()),
    ];
    let mut used = vec![false; downstream.len()];
    let mut any_linked = false;
    for h in &entry.hops {
        let mut seg = hop_label(h);
        if h.target == "peer"
            && h.status.is_some()
            && let Some((i, remote)) = downstream.iter().enumerate().find(|(i, _)| !used[*i])
        {
            used[i] = true;
            any_linked = true;
            let inner: Vec<String> = remote.trace.hops.iter().map(hop_label).collect();
            seg.push_str(&format!(" ⟶ [{}] {}", remote.node_name, inner.join(" → ")));
        }
        parts.push(seg);
    }
    let winning_hop = entry
        .hops
        .iter()
        .rev()
        .find(|h| h.outcome == "ok")
        .or_else(|| entry.hops.last());
    let resolved_provider = winning_hop
        .map(|h| match h.target.as_str() {
            "peer" => format!("peer:{}", h.peer_id.as_deref().unwrap_or("?")),
            "mcp" => "MCP".into(),
            _ => match (h.provider.as_deref(), h.plugin.as_deref()) {
                (Some(prov), _) if !prov.is_empty() => prov.to_string(),
                (_, Some(plug)) if !plug.is_empty() => plug.to_string(),
                _ => "provider".into(),
            },
        })
        .unwrap_or_else(|| "—".into());

    let provider_raw = entry
        .provider
        .clone()
        .filter(|p| !p.trim().is_empty())
        .or_else(|| {
            winning_hop.and_then(|h| match h.target.as_str() {
                "peer" => h.peer_id.clone(),
                "mcp" => Some("mcp".into()),
                _ => h.provider.clone().or_else(|| h.plugin.clone()),
            })
        })
        .unwrap_or_default();
    let downstream_tel = downstream.first().map(|r| &r.trace);
    let actual_model = entry
        .actual_model
        .clone()
        .or_else(|| winning_hop.and_then(|h| h.model.clone()))
        .or_else(|| downstream_tel.and_then(|d| d.actual_model.clone()));
    TraceRow {
        request_id: entry.request_id.clone(),
        started_at_ms: entry.started_at_ms,
        kind: entry.kind.clone(),
        agent: entry.agent.clone().unwrap_or_else(|| "—".into()),
        key_id: entry.key_id.clone(),
        target: entry.model.clone().unwrap_or_else(|| "—".into()),
        protocol: entry.protocol.clone(),
        upstream_protocol: winning_hop.and_then(|h| h.upstream_protocol.clone()),
        translated: winning_hop.is_some_and(|h| h.translated),
        translation_warnings: winning_hop
            .map(|h| h.translation_warnings.clone())
            .unwrap_or_default(),
        actual_model,
        served_model: entry
            .served_model
            .clone()
            .or_else(|| downstream_tel.and_then(|d| d.served_model.clone())),
        reasoning_effort: entry
            .reasoning_effort
            .clone()
            .or_else(|| downstream_tel.and_then(|d| d.reasoning_effort.clone())),
        provider: resolved_provider,
        provider_raw,
        purpose: entry.purpose,
        purpose_tag: entry.purpose_tag.clone(),
        billing_mode: entry.billing_mode,
        route_name: entry.route_name.clone(),
        status: entry.status,
        total_ms: entry.total_ms,
        ttft_ms: entry
            .ttft_ms
            .or_else(|| downstream_tel.and_then(|d| d.ttft_ms)),
        first_text_ms: entry
            .first_text_ms
            .or_else(|| downstream_tel.and_then(|d| d.first_text_ms)),
        generation_ms: entry
            .generation_ms
            .or_else(|| downstream_tel.and_then(|d| d.generation_ms)),
        input_tokens: entry
            .input_tokens
            .or_else(|| downstream_tel.and_then(|d| d.input_tokens)),
        output_tokens: entry
            .output_tokens
            .or_else(|| downstream_tel.and_then(|d| d.output_tokens)),
        reasoning_tokens: entry
            .reasoning_tokens
            .or_else(|| downstream_tel.and_then(|d| d.reasoning_tokens)),
        reasoning_observed: entry.reasoning_observed
            || downstream_tel.is_some_and(|d| d.reasoning_observed),
        cache_read_tokens: entry
            .cache_read_tokens
            .or_else(|| downstream_tel.and_then(|d| d.cache_read_tokens)),
        cache_write_tokens: entry
            .cache_write_tokens
            .or_else(|| downstream_tel.and_then(|d| d.cache_write_tokens)),
        cache_write_1h_tokens: entry
            .cache_write_1h_tokens
            .or_else(|| downstream_tel.and_then(|d| d.cache_write_1h_tokens)),
        stop_reason: entry
            .stop_reason
            .clone()
            .or_else(|| downstream_tel.and_then(|d| d.stop_reason.clone())),
        tools_offered: entry
            .tools_offered
            .or_else(|| downstream_tel.and_then(|d| d.tools_offered)),
        tool_calls: if !entry.tool_calls.is_empty() {
            entry.tool_calls.clone()
        } else {
            downstream_tel
                .map(|d| d.tool_calls.clone())
                .unwrap_or_default()
        },
        web_search_requests: entry
            .web_search_requests
            .or_else(|| downstream_tel.and_then(|d| d.web_search_requests)),
        web_search_mode: entry
            .web_search_mode
            .clone()
            .or_else(|| downstream_tel.and_then(|d| d.web_search_mode.clone())),
        error_summary: entry
            .error_summary
            .clone()
            .or_else(|| downstream_tel.and_then(|d| d.error_summary.clone())),
        chain: parts.join(" → "),
        hops: entry.hops.clone(),
        cross_zone_fallback: entry.cross_zone_fallback,
        billed_cost_micros: (entry.billed_cost_usd.max(0.0) * 1_000_000.0).round() as u64,
        list_cost_micros: (entry.list_cost_usd.max(0.0) * 1_000_000.0).round() as u64,
        cache_saved_micros: (entry.cache_saved_usd.max(0.0) * 1_000_000.0).round() as u64,
        cost_unpriced: entry.has_pricing == Some(false) && entry.kind != "mcp",
        linked: any_linked,
    }
}

#[cfg(test)]
mod tests;
