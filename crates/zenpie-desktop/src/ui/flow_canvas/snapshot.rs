use super::engine::FlowFlight;
use super::{LIVE_TPS_WINDOW_MS, MAX_AGENT_NODES, MAX_PROVIDER_NODES, METER_TICK_COUNT};
use crate::agent_labels::{canonical_agent_key as registry_canonical_agent_key, snapshot_registry};
use crate::federation::TraceRow;
use crate::session::{LiveAgentRow, LiveOverview};
use crate::ui::state::LiveMatrix;
use crate::ui::state::usage_state::{clean_mcp_tool_name, is_mcp_noise_trace_row};
use crate::ui::usage::{effective_gen_ms, format_timestamp_hms};
use std::collections::{BTreeMap, HashSet};
use zenpie_api::{FlowMetricsDto, PoolStatus, ProviderDescriptorInfo};

#[inline]
pub fn trace_activity_at_ms(tr: &TraceRow) -> u64 {
    if tr.started_at_ms == 0 {
        return 0;
    }
    tr.started_at_ms.saturating_add(tr.total_ms)
}

pub fn resolve_trace_provider_key(tr: &TraceRow) -> String {
    if tr.kind == "mcp" {
        let p = tr.provider.trim();
        let lower = p.to_ascii_lowercase();
        if !p.is_empty()
            && p != "—"
            && p != "-"
            && lower != "mcp"
            && !lower.starts_with("mcp-")
            && !lower.starts_with("tools-")
            && !lower.starts_with("mcp:")
        {
            return canonical_provider_key(p);
        }
        return "mcp".to_string();
    }
    canonical_provider_key(&tr.provider)
}

pub fn resolve_trace_model_label(tr: &TraceRow) -> Option<String> {
    let actual_clean = tr
        .actual_model
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.starts_with("tool:"));
    if let Some(actual) = actual_clean {
        return long_model_label(actual);
    }
    if tr.kind == "mcp" || tr.target.trim_start().starts_with("tool:") {
        return clean_mcp_tool_name(&tr.target).and_then(|clean| long_model_label(&clean));
    }
    long_model_label(&tr.target)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentNode {
    pub key: String,
    pub label: String,
    pub plugin_id: Option<String>,
    pub detected: bool,
    pub recent_requests: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderNode {
    pub key: String,
    pub label: String,
    pub plugin_id: Option<String>,
    pub latest_model: Option<String>,
    pub healthy_keys: usize,
    pub total_keys: usize,
    pub recent_requests: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TickerItem {
    pub request_id: String,
    pub time_hms: String,
    pub agent_key: String,
    pub agent_plugin_id: Option<String>,
    pub agent_label: String,
    pub provider_label: String,
    pub target_label: String,
    pub latency_label: String,
    pub is_error: bool,
    pub is_cancelled: bool,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct FlowTelemetry {
    pub tok_per_sec: f64,
    pub meter_ratio: f32,
    pub lit_ticks: usize,
    pub ttft_ms: Option<u64>,
    pub is_ttft: bool,
    pub healthy_keys: usize,
    pub total_keys: usize,
    pub requests_last_min: usize,
    pub detected_agents: usize,
    pub configured_providers: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FlowSnapshot {
    pub gateway_online: bool,
    pub agents: Vec<AgentNode>,
    pub providers: Vec<ProviderNode>,
    pub telemetry: FlowTelemetry,
    pub ticker: Vec<TickerItem>,

    pub recent_edges: Vec<(String, String)>,
}

impl FlowSnapshot {
    pub fn is_standby(&self) -> bool {
        self.agents.is_empty() && self.providers.is_empty()
    }
}

pub fn canonical_agent_key(raw: &str) -> String {
    let key = registry_canonical_agent_key(raw);
    if key.is_empty() { "direct".into() } else { key }
}

pub fn canonical_provider_key(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "—" || trimmed == "-" {
        return "upstream".into();
    }
    let lower = trimmed
        .strip_prefix("provider-")
        .unwrap_or(trimmed)
        .to_ascii_lowercase();
    if lower == "mcp" || lower.starts_with("mcp:") || lower.starts_with("mcp-") {
        return "mcp".into();
    }
    lower
}

pub fn friendly_provider_label(key: &str, raw_name: Option<&str>) -> String {
    if key == "mcp" {
        return "MCPs".into();
    }
    if key == "upstream" {
        return "模型供应商".into();
    }
    if let Some(name) = raw_name.map(str::trim).filter(|s| !s.is_empty()) {
        return name.split('(').next().unwrap_or(name).trim().to_string();
    }
    let mut chars = key.chars();
    match chars.next() {
        Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
        None => "模型供应商".into(),
    }
}

pub const SHORT_MODEL_LABEL_MAX_CHARS: usize = 22;
pub const LONG_MODEL_LABEL_MAX_CHARS: usize = 64;

pub fn model_label_within(raw: &str, max_chars: usize) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "—" || trimmed == "-" {
        return None;
    }
    let base = trimmed
        .rsplit_once('/')
        .map(|(_, m)| m.trim())
        .filter(|m| !m.is_empty())
        .unwrap_or(trimmed);
    let count = base.chars().count();
    if count <= max_chars {
        Some(base.to_string())
    } else {
        let truncated: String = base.chars().take(max_chars.saturating_sub(1)).collect();
        Some(format!("{truncated}…"))
    }
}

pub fn short_model_label(raw: &str) -> Option<String> {
    model_label_within(raw, SHORT_MODEL_LABEL_MAX_CHARS)
}

pub fn long_model_label(raw: &str) -> Option<String> {
    model_label_within(raw, LONG_MODEL_LABEL_MAX_CHARS)
}

pub use desktop_model::format::{format_duration_ms_compact, format_duration_ms_hud};

pub fn meter_fill_ratio(tok_per_sec: f64) -> f32 {
    if !tok_per_sec.is_finite() || tok_per_sec <= 0.0 {
        return 0.0;
    }
    let scale = 28.0_f64;
    let max_tps = 260.0_f64;
    let ratio = (1.0 + tok_per_sec / scale).ln() / (1.0 + max_tps / scale).ln();
    ratio.clamp(0.0, 1.0) as f32
}

pub fn lit_tick_count(tok_per_sec: f64, total_ticks: usize) -> usize {
    if total_ticks == 0 || !tok_per_sec.is_finite() || tok_per_sec <= 0.0 {
        return 0;
    }
    let ratio = meter_fill_ratio(tok_per_sec);
    ((ratio * total_ticks as f32).round() as usize).clamp(1, total_ticks)
}

pub fn compute_telemetry(
    traces: &[TraceRow],
    overview: Option<&LiveOverview>,
    keypools: &[PoolStatus],
    agent_rows: &[LiveAgentRow],
    now_ms: u64,
) -> FlowTelemetry {
    let tps_cutoff = now_ms.saturating_sub(LIVE_TPS_WINDOW_MS);
    let rpm_cutoff = now_ms.saturating_sub(60_000);

    let mut tps_tokens: u64 = 0;
    let mut tps_gen_ms: u64 = 0;
    let mut requests_last_min: usize = 0;

    let mut ttft_samples: Vec<u64> = Vec::new();
    let mut latency_samples: Vec<u64> = Vec::new();
    let mut sampled_traces = 0usize;

    for tr in traces {
        if is_mcp_noise_trace_row(tr) {
            continue;
        }
        let act_ms = trace_activity_at_ms(tr);
        if act_ms >= rpm_cutoff && tr.started_at_ms > 0 {
            requests_last_min += 1;
        }
        if sampled_traces < 24 {
            sampled_traces += 1;
            if let Some(ttft) = tr.ttft_ms {
                ttft_samples.push(ttft);
            }
            if tr.total_ms > 0 {
                latency_samples.push(tr.total_ms);
            }
        }
        if tr.kind != "mcp"
            && act_ms >= tps_cutoff
            && tr.started_at_ms > 0
            && let Some(out) = tr.output_tokens.filter(|&v| v > 0)
        {
            let gen_ms = effective_gen_ms(tr.ttft_ms, tr.total_ms, out);
            if gen_ms > 0 {
                tps_tokens = tps_tokens.saturating_add(out);
                tps_gen_ms = tps_gen_ms.saturating_add(gen_ms);
            }
        }
    }

    let tok_per_sec = if tps_tokens > 0 && tps_gen_ms > 0 {
        tps_tokens as f64 / (tps_gen_ms as f64 / 1000.0)
    } else {
        0.0
    };

    let (ttft_ms, is_ttft) = if !ttft_samples.is_empty() {
        ttft_samples.sort_unstable();
        (Some(ttft_samples[ttft_samples.len() / 2]), true)
    } else if !latency_samples.is_empty() {
        latency_samples.sort_unstable();
        (Some(latency_samples[latency_samples.len() / 2]), false)
    } else {
        (None, true)
    };

    let (pool_healthy, pool_total) = keypools.iter().fold((0usize, 0usize), |(h, t), pool| {
        let healthy = pool.keys.iter().filter(|k| k.health == "healthy").count();
        (h + healthy, t + pool.keys.len())
    });

    let (healthy_keys, total_keys) = match overview {
        Some(ov) if ov.key_count > 0 => (ov.healthy_keys, ov.key_count),
        _ => (pool_healthy, pool_total),
    };

    let detected_agents = agent_rows.iter().filter(|r| r.active && r.detected).count();
    let configured_providers = keypools
        .iter()
        .filter(|kp| kp.keys.iter().any(|k| k.health == "healthy"))
        .count();

    FlowTelemetry {
        tok_per_sec,
        meter_ratio: meter_fill_ratio(tok_per_sec),
        lit_ticks: lit_tick_count(tok_per_sec, METER_TICK_COUNT),
        ttft_ms,
        is_ttft,
        healthy_keys,
        total_keys,
        requests_last_min,
        detected_agents,
        configured_providers,
    }
}

pub struct FlowSnapshotInput<'a> {
    pub traces: &'a [TraceRow],
    pub active_flights: &'a [FlowFlight],
    pub flow_metrics: Option<&'a FlowMetricsDto>,
    pub agent_rows: &'a [LiveAgentRow],
    pub providers: &'a [ProviderDescriptorInfo],
    pub keypools: &'a [PoolStatus],
    pub overview: Option<&'a LiveOverview>,
    pub gateway_online: bool,
    pub now_ms: u64,
}

pub fn build_snapshot_from_parts(input: FlowSnapshotInput<'_>) -> FlowSnapshot {
    let FlowSnapshotInput {
        traces,
        active_flights,
        flow_metrics,
        agent_rows,
        providers,
        keypools,
        overview,
        gateway_online,
        now_ms,
    } = input;

    let mut agent_registry = snapshot_registry();
    agent_registry.register_live_agent_rows(agent_rows);
    let canon_agent = |raw: &str| -> String {
        let k = agent_registry.canonical_key(raw);
        if k.is_empty() { "direct".into() } else { k }
    };
    let label_agent = |raw: &str| -> String {
        if canon_agent(raw) == "direct" {
            return "直接调用".into();
        }
        let resolved = agent_registry.resolve_label(raw);
        if resolved.is_empty() {
            "直接调用".into()
        } else {
            resolved
        }
    };

    let mut agent_plugins: BTreeMap<String, String> = BTreeMap::new();
    for row in agent_rows {
        let key = canon_agent(&row.plugin_id);
        if key != "direct" {
            agent_plugins
                .entry(key)
                .or_insert_with(|| row.plugin_id.clone());
        }
    }
    let resolve_agent_plugin_id = |key: &str| -> Option<String> {
        if key == "direct" {
            None
        } else {
            agent_plugins
                .get(key)
                .cloned()
                .or_else(|| Some(format!("agent-{key}")))
        }
    };

    let active_metrics = flow_metrics.filter(|m| m.available);

    let mut agent_map: BTreeMap<String, AgentNode> = BTreeMap::new();
    for fl in active_flights {
        let key = canon_agent(&fl.agent_key);
        let today_count = active_metrics
            .and_then(|m| m.by_agent.get(&key))
            .map_or(0, |n| n.today_requests as usize);
        let entry = agent_map.entry(key.clone()).or_insert_with(|| AgentNode {
            plugin_id: resolve_agent_plugin_id(&key),
            label: label_agent(&key),
            key: key.clone(),
            detected: true,
            recent_requests: today_count,
        });
        entry.recent_requests = entry.recent_requests.max(1);
    }

    let mut agents: Vec<AgentNode> = agent_map.into_values().collect();
    agents.sort_by(|a, b| a.label.cmp(&b.label));
    agents.truncate(MAX_AGENT_NODES);

    let mut descriptor_labels: BTreeMap<String, String> = BTreeMap::new();
    let mut descriptor_plugins: BTreeMap<String, String> = BTreeMap::new();
    let mut aux_pool_keys: HashSet<(String, String)> = HashSet::new();
    for desc in providers {
        let key = canonical_provider_key(if desc.provider_id.trim().is_empty() {
            &desc.plugin_id
        } else {
            &desc.provider_id
        });
        let preferred_label = desc
            .short_label
            .as_deref()
            .or(desc.brand_label.as_deref())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(&desc.name);
        let display = friendly_provider_label(&key, Some(preferred_label));
        descriptor_labels
            .entry(key.clone())
            .or_insert_with(|| display.clone());
        let plugin_key = canonical_provider_key(&desc.plugin_id);
        descriptor_labels
            .entry(plugin_key.clone())
            .or_insert_with(|| display.clone());
        if !desc.plugin_id.trim().is_empty() {
            descriptor_plugins
                .entry(key.clone())
                .or_insert_with(|| desc.plugin_id.clone());
            descriptor_plugins
                .entry(plugin_key)
                .or_insert_with(|| desc.plugin_id.clone());
        }
        for alias in &desc.aliases {
            let ak = canonical_provider_key(alias);
            descriptor_labels
                .entry(ak.clone())
                .or_insert_with(|| display.clone());
            if !desc.plugin_id.trim().is_empty() {
                descriptor_plugins
                    .entry(ak)
                    .or_insert_with(|| desc.plugin_id.clone());
            }
        }
        if let Some(qp) = desc
            .quota_pool
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            aux_pool_keys.insert((desc.plugin_id.clone(), qp.to_ascii_lowercase()));
        }
        for ep in &desc.extra_pools {
            let p = ep.pool.trim();
            if !p.is_empty() {
                aux_pool_keys.insert((desc.plugin_id.clone(), p.to_ascii_lowercase()));
            }
        }
    }

    let mut pool_counts: BTreeMap<String, (usize, usize)> = BTreeMap::new();
    let mut aux_pool_counts: BTreeMap<String, (usize, usize)> = BTreeMap::new();
    for pool in keypools {
        let is_aux_pool =
            aux_pool_keys.contains(&(pool.plugin.clone(), pool.pool.trim().to_ascii_lowercase()));
        let raw_id = if pool.pool.trim().is_empty() || is_aux_pool {
            &pool.plugin
        } else {
            &pool.pool
        };
        let key = canonical_provider_key(raw_id);
        let healthy = pool.keys.iter().filter(|k| k.health == "healthy").count();
        let total = pool.keys.len();
        let target = if is_aux_pool {
            &mut aux_pool_counts
        } else {
            &mut pool_counts
        };
        let slot = target.entry(key).or_insert((0, 0));
        slot.0 += healthy;
        slot.1 += total;
    }

    let mut provider_map: BTreeMap<String, ProviderNode> = BTreeMap::new();
    let mut recent_edges: Vec<(String, String)> = Vec::new();
    let mut seen_edges: HashSet<(String, String)> = HashSet::new();

    for fl in active_flights {
        let pkey = fl.provider_key.clone();

        if pkey == "upstream" {
            continue;
        }
        let model_label = short_model_label(&fl.model_label).or_else(|| {
            active_metrics
                .and_then(|m| m.by_provider.get(&pkey))
                .and_then(|n| n.latest_model.as_deref())
                .and_then(short_model_label)
        });
        let today_count = active_metrics
            .and_then(|m| m.by_provider.get(&pkey))
            .map_or(0, |n| n.today_requests as usize);
        let entry = provider_map.entry(pkey.clone()).or_insert_with(|| {
            let label = descriptor_labels
                .get(&pkey)
                .cloned()
                .unwrap_or_else(|| friendly_provider_label(&pkey, None));
            let (healthy_keys, total_keys) = pool_counts
                .get(&pkey)
                .or_else(|| aux_pool_counts.get(&pkey))
                .copied()
                .unwrap_or((0, 0));
            let plugin_id = if pkey == "mcp" {
                Some("mcp-hub".to_string())
            } else {
                descriptor_plugins
                    .get(&pkey)
                    .cloned()
                    .or_else(|| Some(format!("provider-{pkey}")))
            };
            ProviderNode {
                key: pkey.clone(),
                label,
                plugin_id,
                latest_model: model_label.clone(),
                healthy_keys,
                total_keys,
                recent_requests: today_count,
            }
        });
        entry.recent_requests = entry.recent_requests.max(1);
        if entry.latest_model.is_none() && model_label.is_some() {
            entry.latest_model = model_label;
        }

        let akey = canon_agent(&fl.agent_key);
        if seen_edges.insert((akey.clone(), pkey.clone())) {
            recent_edges.push((akey, pkey));
        }
    }

    let mut provider_nodes: Vec<ProviderNode> = provider_map.into_values().collect();
    provider_nodes.sort_by(|a, b| a.label.cmp(&b.label));
    provider_nodes.truncate(MAX_PROVIDER_NODES);

    let mut telemetry = compute_telemetry(traces, overview, keypools, agent_rows, now_ms);
    if let Some(fm) = active_metrics {
        if fm.tok_per_sec > 0.0 {
            telemetry.tok_per_sec = fm.tok_per_sec;
            telemetry.meter_ratio = meter_fill_ratio(fm.tok_per_sec);
            telemetry.lit_ticks = lit_tick_count(fm.tok_per_sec, METER_TICK_COUNT);
        }
        if let Some(p50) = fm.p50_ttft_ms {
            telemetry.ttft_ms = Some(p50);
            telemetry.is_ttft = true;
        }
        telemetry.requests_last_min = telemetry
            .requests_last_min
            .max(fm.requests_last_min as usize);
    }

    let mut ticker: Vec<TickerItem> = Vec::with_capacity(3);
    for fl in active_flights.iter().rev() {
        if ticker.len() >= 3 {
            break;
        }
        let provider_label = if fl.provider_key == "upstream" {
            "路由中".into()
        } else {
            descriptor_labels
                .get(&fl.provider_key)
                .cloned()
                .unwrap_or_else(|| friendly_provider_label(&fl.provider_key, None))
        };
        let agent_key = canon_agent(&fl.agent_key);
        ticker.push(TickerItem {
            request_id: fl.request_id.clone(),
            time_hms: "实时".into(),
            agent_plugin_id: resolve_agent_plugin_id(&agent_key),
            agent_key,
            agent_label: label_agent(&fl.agent_key),
            provider_label,
            target_label: if fl.model_label.is_empty() {
                "—".into()
            } else {
                fl.model_label.clone()
            },
            latency_label: if fl.is_cancelled() {
                "已取消".into()
            } else if !fl.is_active() {
                if fl.is_error {
                    "失败".into()
                } else {
                    "已完成".into()
                }
            } else {
                "进行中".into()
            },
            is_error: fl.is_error,
            is_cancelled: fl.is_cancelled(),
        });
    }
    for tr in traces.iter().filter(|tr| !is_mcp_noise_trace_row(tr)) {
        if ticker.len() >= 3 {
            break;
        }
        if ticker.iter().any(|t| t.request_id == tr.request_id) {
            continue;
        }
        let time_hms = format_timestamp_hms(tr.started_at_ms).unwrap_or_else(|| "--:--:--".into());
        let pkey = resolve_trace_provider_key(tr);
        let provider_label = descriptor_labels
            .get(&pkey)
            .cloned()
            .unwrap_or_else(|| friendly_provider_label(&pkey, Some(&tr.provider)));
        let target_label = resolve_trace_model_label(tr).unwrap_or_else(|| tr.target.clone());
        let is_cancelled = tr.status == 499;
        let is_error = !is_cancelled && (tr.status >= 400 || tr.error_summary.is_some());
        let agent_key = canon_agent(&tr.agent);
        ticker.push(TickerItem {
            request_id: tr.request_id.clone(),
            time_hms,
            agent_plugin_id: resolve_agent_plugin_id(&agent_key),
            agent_key,
            agent_label: label_agent(&tr.agent),
            provider_label,
            target_label,
            latency_label: format_duration_ms_compact(tr.total_ms),
            is_error,
            is_cancelled,
        });
    }

    FlowSnapshot {
        gateway_online,
        agents,
        providers: provider_nodes,
        telemetry,
        ticker,
        recent_edges,
    }
}

pub fn build_snapshot(
    live: &LiveMatrix,
    active_flights: &[FlowFlight],
    gateway_online: bool,
    now_ms: u64,
) -> FlowSnapshot {
    build_snapshot_from_parts(FlowSnapshotInput {
        traces: &live.traces,
        active_flights,
        flow_metrics: live.usage.flow_metrics.as_ref(),
        agent_rows: &live.agent_rows,
        providers: &live.providers,
        keypools: &live.keypools,
        overview: live.overview.as_ref(),
        gateway_online,
        now_ms,
    })
}
