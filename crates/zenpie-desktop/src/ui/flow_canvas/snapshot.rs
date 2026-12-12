//! Real trace topology normalization, completion-anchored 10-second retention windowing,
//! and live telemetry HUD metrics for the signal flow topology card.

use std::collections::{BTreeMap, HashSet};

use zenpie_api::{PoolStatus, ProviderDescriptorInfo};

use super::engine::FlowFlight;
use super::{
    LIVE_RETENTION_WINDOW_MS, LIVE_TPS_WINDOW_MS, MAX_AGENT_NODES, MAX_PROVIDER_NODES,
    METER_TICK_COUNT,
};
use crate::federation::TraceRow;
use crate::session::{LiveAgentRow, LiveOverview};
use crate::ui::state::LiveMatrix;
use crate::ui::usage::format_timestamp_hms;

/// Effective completion/activity Unix timestamp (ms) of a trace (`started_at_ms + total_ms`).
///
/// Anchoring the 10-second retention window on completion rather than request start ensures long
/// LLM or image-generation requests (`total_ms > 10s`) remain visible for a full 10 seconds after
/// finishing instead of expiring before their trace arrives.
#[inline]
pub(crate) fn trace_activity_at_ms(tr: &TraceRow) -> u64 {
    if tr.started_at_ms == 0 {
        return 0;
    }
    tr.started_at_ms.saturating_add(tr.total_ms)
}

/// Resolve the display provider key for a trace (routing model-backed MCP tools like
/// `tools-media-gen` to their real upstream model provider when reported).
pub(crate) fn resolve_trace_provider_key(tr: &TraceRow) -> String {
    if tr.kind == "mcp" {
        let p = tr.provider.trim();
        let lower = p.to_ascii_lowercase();
        if !p.is_empty()
            && p != "—"
            && p != "-"
            && lower != "mcp"
            && lower != "mcp-hub"
            && !lower.starts_with("tools-")
            && !lower.starts_with("mcp:")
        {
            return canonical_provider_key(p);
        }
        return "mcp".to_string();
    }
    canonical_provider_key(&tr.provider)
}

/// Resolve the concise model or tool target label for a trace.
pub(crate) fn resolve_trace_model_label(tr: &TraceRow) -> Option<String> {
    let actual_clean = tr
        .actual_model
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.starts_with("tool:"));
    let raw = actual_clean.unwrap_or(tr.target.as_str());
    short_model_label(raw)
}

/// Agent pill node displayed in the left lane.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AgentNode {
    pub(crate) key: String,
    pub(crate) label: String,
    pub(crate) detected: bool,
    pub(crate) recent_requests: usize,
}

/// Provider pill node displayed in the right lane.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ProviderNode {
    pub(crate) key: String,
    pub(crate) label: String,
    pub(crate) latest_model: Option<String>,
    pub(crate) healthy_keys: usize,
    pub(crate) total_keys: usize,
    pub(crate) recent_requests: usize,
}

/// Compact row in the docked bottom live flow strip.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TickerItem {
    pub(crate) request_id: String,
    pub(crate) time_hms: String,
    pub(crate) agent_label: String,
    pub(crate) provider_label: String,
    pub(crate) target_label: String,
    pub(crate) latency_label: String,
    pub(crate) is_error: bool,
}

/// Real-time telemetry metrics displayed in the integrated card header.
#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) struct FlowTelemetry {
    pub(crate) tok_per_sec: f64,
    pub(crate) meter_ratio: f32,
    pub(crate) lit_ticks: usize,
    pub(crate) ttft_ms: Option<u64>,
    pub(crate) is_ttft: bool,
    pub(crate) healthy_keys: usize,
    pub(crate) total_keys: usize,
    pub(crate) requests_last_min: usize,
    pub(crate) detected_agents: usize,
    pub(crate) configured_providers: usize,
}

/// Pure immutable snapshot fed to the flow topology card on every frame.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct FlowSnapshot {
    pub(crate) gateway_online: bool,
    pub(crate) agents: Vec<AgentNode>,
    pub(crate) providers: Vec<ProviderNode>,
    pub(crate) telemetry: FlowTelemetry,
    pub(crate) ticker: Vec<TickerItem>,
    /// Most recent observed `(agent_key, provider_key)` pairs for hover route previews & standby.
    pub(crate) recent_edges: Vec<(String, String)>,
    /// Earliest Unix timestamp (ms) when a currently visible retained trace exits `LIVE_RETENTION_WINDOW_MS`.
    pub(crate) next_expiry_at_ms: Option<u64>,
}

impl FlowSnapshot {
    /// True when no active or 10-second-retained flow is present.
    pub(crate) fn is_standby(&self) -> bool {
        self.agents.is_empty() && self.providers.is_empty()
    }
}

fn strip_agent_adapter_suffix(raw: &str) -> &str {
    let mut s = raw.trim();
    loop {
        if s.eq_ignore_ascii_case("adapter") {
            return "";
        }
        let mut next_val = None;
        for suffix in [" adapter", "-adapter", "_adapter"] {
            let n = suffix.len();
            if s.len() >= n
                && s.is_char_boundary(s.len() - n)
                && s[s.len() - n..].eq_ignore_ascii_case(suffix)
            {
                next_val = Some(s[..s.len() - n].trim_end());
                break;
            }
        }
        if let Some(next) = next_val {
            s = next;
        } else {
            break;
        }
    }
    s
}

/// Canonicalize a raw agent string (`"agent-claude"`, `"OpenCode Adapter"`, `""`) into a stable key.
pub(crate) fn canonical_agent_key(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return "direct".into();
    }
    let stripped = trimmed
        .strip_prefix("agent-")
        .or_else(|| trimmed.strip_prefix("agent_"))
        .unwrap_or(trimmed);
    let cleaned = strip_agent_adapter_suffix(stripped);
    if cleaned.is_empty() {
        return "direct".into();
    }
    let lower = cleaned.to_ascii_lowercase();
    match lower.as_str() {
        "claude" | "claude-code" | "claude code" | "claudecode" => "claude".into(),
        "opencode" | "open-code" | "open code" => "opencode".into(),
        "codex" | "codex-cli" => "codex".into(),
        "zed" | "zed-editor" => "zed".into(),
        "pi" => "pi".into(),
        "omp" | "oh-my-pi" | "oh my pi" => "omp".into(),
        "dsh" => "dsh".into(),
        "cursor" => "cursor".into(),
        "windsurf" => "windsurf".into(),
        _ => lower,
    }
}

/// Friendly display label for an Agent node matching ZenPie conventions.
pub(crate) fn friendly_agent_label(raw: &str) -> String {
    match canonical_agent_key(raw).as_str() {
        "claude" => "Claude Code".into(),
        "opencode" => "OpenCode".into(),
        "codex" => "Codex".into(),
        "zed" => "Zed".into(),
        "pi" => "Pi".into(),
        "omp" => "Oh My Pi".into(),
        "dsh" => "DSH".into(),
        "cursor" => "Cursor".into(),
        "windsurf" => "Windsurf".into(),
        "direct" => "直接调用".into(),
        _ => {
            let trimmed = raw.trim();
            let stripped = trimmed
                .strip_prefix("agent-")
                .or_else(|| trimmed.strip_prefix("agent_"))
                .unwrap_or(trimmed);
            let cleaned = strip_agent_adapter_suffix(stripped);
            if cleaned.is_empty() {
                "直接调用".into()
            } else {
                cleaned.to_string()
            }
        }
    }
}

/// Canonicalize a provider or trace upstream label into a stable grouping key.
pub(crate) fn canonical_provider_key(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "—" || trimmed == "-" {
        return "upstream".into();
    }
    let lower = trimmed
        .strip_prefix("provider-")
        .unwrap_or(trimmed)
        .to_ascii_lowercase();
    if lower == "mcp" || lower.starts_with("mcp:") || lower.contains("mcp-hub") {
        return "mcp".into();
    }
    if lower.starts_with("zenmux") {
        return "zenmux".into();
    }
    if lower.starts_with("glm") || lower.contains("zhipu") || lower.contains("bigmodel") {
        return "glm".into();
    }
    if lower.starts_with("minimax") {
        return "minimax".into();
    }
    if lower.starts_with("xiaomi") || lower.contains("mimo") {
        return "xiaomi".into();
    }
    if lower.starts_with("anthropic") || lower.starts_with("claude") {
        return "anthropic".into();
    }
    if lower.starts_with("openai") {
        return "openai".into();
    }
    if lower.starts_with("deepseek") {
        return "deepseek".into();
    }
    if lower.starts_with("gemini") || lower.starts_with("google") {
        return "gemini".into();
    }
    if lower.contains("opendesign")
        || lower.contains("open-design")
        || lower.contains("open design")
    {
        return "opendesign".into();
    }
    lower
}

/// Concise, readable display label for a right-lane Provider node.
pub(crate) fn friendly_provider_label(key: &str, raw_name: Option<&str>) -> String {
    match key {
        "anthropic" => "Anthropic".into(),
        "openai" => "OpenAI".into(),
        "zenmux" => "ZenMux".into(),
        "deepseek" => "DeepSeek".into(),
        "glm" => "Zhipu GLM".into(),
        "minimax" => "MiniMax".into(),
        "xiaomi" => "小米 MiMo".into(),
        "gemini" => "Gemini".into(),
        "opendesign" => "Open Design".into(),
        "mcp" => "MCPs".into(),
        "upstream" => "模型供应商".into(),
        _ => {
            if let Some(name) = raw_name.map(str::trim).filter(|s| !s.is_empty()) {
                name.split('(').next().unwrap_or(name).trim().to_string()
            } else {
                let mut chars = key.chars();
                match chars.next() {
                    Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
                    None => "模型供应商".into(),
                }
            }
        }
    }
}

/// Shorten a raw model or MCP target name cleanly for right-lane sub-labels and status badges.
pub(crate) fn short_model_label(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "—" || trimmed == "-" {
        return None;
    }
    let base = trimmed
        .rsplit_once('/')
        .map(|(_, m)| m.trim())
        .filter(|m| !m.is_empty())
        .unwrap_or(trimmed);
    const MAX_CHARS: usize = 22;
    let count = base.chars().count();
    if count <= MAX_CHARS {
        Some(base.to_string())
    } else {
        let truncated: String = base.chars().take(MAX_CHARS - 1).collect();
        Some(format!("{truncated}…"))
    }
}

/// Compact tabular latency formatting (`9ms`, `1.2s`, `2m10s`) for the bottom live strip.
pub(crate) fn format_duration_ms_compact(ms: u64) -> String {
    if ms >= 60_000 {
        format!("{}m{}s", ms / 60_000, (ms % 60_000) / 1_000)
    } else if ms >= 1_000 {
        let s = format!("{:.1}", ms as f64 / 1_000.0);
        format!("{}s", s.trim_end_matches('0').trim_end_matches('.'))
    } else {
        format!("{ms}ms")
    }
}

/// Spaced tabular latency formatting (`29 ms`, `1.2 s`) for the header telemetry strip.
pub(crate) fn format_duration_ms_hud(ms: u64) -> String {
    if ms >= 60_000 {
        format!("{}m {}s", ms / 60_000, (ms % 60_000) / 1_000)
    } else if ms >= 1_000 {
        let s = format!("{:.2}", ms as f64 / 1_000.0);
        format!("{} s", s.trim_end_matches('0').trim_end_matches('.'))
    } else {
        format!("{ms} ms")
    }
}

/// Map live `tok/s` onto a smooth logarithmic gauge ratio in `0.0..=1.0`.
pub(crate) fn meter_fill_ratio(tok_per_sec: f64) -> f32 {
    if !tok_per_sec.is_finite() || tok_per_sec <= 0.0 {
        return 0.0;
    }
    let scale = 28.0_f64;
    let max_tps = 260.0_f64;
    let ratio = (1.0 + tok_per_sec / scale).ln() / (1.0 + max_tps / scale).ln();
    ratio.clamp(0.0, 1.0) as f32
}

/// Convert `tok/s` into discrete lit segments (`0..=total_ticks`).
pub(crate) fn lit_tick_count(tok_per_sec: f64, total_ticks: usize) -> usize {
    if total_ticks == 0 || !tok_per_sec.is_finite() || tok_per_sec <= 0.0 {
        return 0;
    }
    let ratio = meter_fill_ratio(tok_per_sec);
    ((ratio * total_ticks as f32).round() as usize).clamp(1, total_ticks)
}

/// Compute real telemetry metrics from traces, overview counters, and keypools.
pub(crate) fn compute_telemetry(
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

    for (idx, tr) in traces.iter().enumerate() {
        let act_ms = trace_activity_at_ms(tr);
        if act_ms >= rpm_cutoff && tr.started_at_ms > 0 {
            requests_last_min += 1;
        }
        if idx < 24 {
            if let Some(ttft) = tr.ttft_ms {
                ttft_samples.push(ttft);
            }
            if tr.total_ms > 0 {
                latency_samples.push(tr.total_ms);
            }
        }
        if act_ms >= tps_cutoff
            && tr.started_at_ms > 0
            && let Some(out) = tr.output_tokens.filter(|&v| v > 0)
        {
            let gen_ms = match tr.ttft_ms {
                Some(ttft) if tr.total_ms > ttft => tr.total_ms - ttft,
                _ => tr.total_ms,
            };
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

/// Pure input bundle for deriving a [`FlowSnapshot`] from real service state.
pub(crate) struct FlowSnapshotInput<'a> {
    pub(crate) traces: &'a [TraceRow],
    pub(crate) active_flights: &'a [FlowFlight],
    pub(crate) agent_rows: &'a [LiveAgentRow],
    pub(crate) providers: &'a [ProviderDescriptorInfo],
    pub(crate) keypools: &'a [PoolStatus],
    pub(crate) overview: Option<&'a LiveOverview>,
    pub(crate) gateway_online: bool,
    pub(crate) now_ms: u64,
}

/// Build the pure topology & telemetry snapshot from real desktop state (never fabricating traffic).
pub(crate) fn build_snapshot_from_parts(input: FlowSnapshotInput<'_>) -> FlowSnapshot {
    let FlowSnapshotInput {
        traces,
        active_flights,
        agent_rows,
        providers,
        keypools,
        overview,
        gateway_online,
        now_ms,
    } = input;

    let mut installed_agent_labels: BTreeMap<String, String> = BTreeMap::new();
    for row in agent_rows {
        let key = canonical_agent_key(&row.plugin_id);
        let label = if row.name.trim().is_empty() {
            friendly_agent_label(&row.plugin_id)
        } else {
            friendly_agent_label(&row.name)
        };
        installed_agent_labels.entry(key).or_insert(label);
    }

    // Completion-anchored 10-second retention window: traces finished within the last 10s
    // (or still held in active_flights) remain visible on the topology stage.
    let active_cutoff = now_ms.saturating_sub(LIVE_RETENTION_WINDOW_MS);
    let mut live_traces: Vec<&TraceRow> = Vec::new();
    let mut next_expiry_at_ms: Option<u64> = None;
    for tr in traces.iter().take(60) {
        let activity_ms = trace_activity_at_ms(tr);
        if tr.started_at_ms > 0 && activity_ms >= active_cutoff {
            live_traces.push(tr);
            let expires_at = activity_ms.saturating_add(LIVE_RETENTION_WINDOW_MS);
            next_expiry_at_ms = Some(match next_expiry_at_ms {
                Some(cur) => cur.min(expires_at),
                None => expires_at,
            });
        }
    }

    let mut agent_map: BTreeMap<String, AgentNode> = BTreeMap::new();
    let mut agent_recency: BTreeMap<String, u64> = BTreeMap::new();
    for tr in &live_traces {
        let key = canonical_agent_key(&tr.agent);
        let entry = agent_map.entry(key.clone()).or_insert_with(|| {
            let label = installed_agent_labels
                .get(&key)
                .cloned()
                .unwrap_or_else(|| friendly_agent_label(&tr.agent));
            AgentNode {
                key: key.clone(),
                label,
                detected: true,
                recent_requests: 0,
            }
        });
        entry.recent_requests += 1;
        let ts = agent_recency.entry(key).or_insert(0);
        *ts = (*ts).max(trace_activity_at_ms(tr));
    }
    for fl in active_flights {
        let key = fl.agent_key.clone();
        let entry = agent_map.entry(key.clone()).or_insert_with(|| {
            let label = installed_agent_labels
                .get(&key)
                .cloned()
                .unwrap_or_else(|| friendly_agent_label(&key));
            AgentNode {
                key: key.clone(),
                label,
                detected: true,
                recent_requests: 0,
            }
        });
        if entry.recent_requests == 0 {
            entry.recent_requests = 1;
        }
        let ts = agent_recency.entry(key).or_insert(0);
        *ts = (*ts).max(now_ms);
    }

    let mut agents: Vec<AgentNode> = agent_map.into_values().collect();
    agents.sort_by(|a, b| {
        let ra = agent_recency.get(&a.key).copied().unwrap_or(0);
        let rb = agent_recency.get(&b.key).copied().unwrap_or(0);
        rb.cmp(&ra).then_with(|| a.label.cmp(&b.label))
    });
    agents.truncate(MAX_AGENT_NODES);
    agents.sort_by(|a, b| a.label.cmp(&b.label));

    let mut descriptor_labels: BTreeMap<String, String> = BTreeMap::new();
    for desc in providers {
        let key = canonical_provider_key(if desc.provider_id.trim().is_empty() {
            &desc.plugin_id
        } else {
            &desc.provider_id
        });
        descriptor_labels
            .entry(key.clone())
            .or_insert_with(|| friendly_provider_label(&key, Some(&desc.name)));
    }

    let mut pool_counts: BTreeMap<String, (usize, usize)> = BTreeMap::new();
    let mut aux_pool_counts: BTreeMap<String, (usize, usize)> = BTreeMap::new();
    for pool in keypools {
        let is_aux_pool = pool.pool.eq_ignore_ascii_case("mgr")
            || pool.pool.eq_ignore_ascii_case("quota")
            || pool.pool.eq_ignore_ascii_case("management");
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
    let mut provider_recency: BTreeMap<String, u64> = BTreeMap::new();
    let mut recent_edges: Vec<(String, String)> = Vec::new();
    let mut seen_edges: HashSet<(String, String)> = HashSet::new();

    for tr in &live_traces {
        let pkey = resolve_trace_provider_key(tr);
        let model_label = resolve_trace_model_label(tr);
        let entry = provider_map.entry(pkey.clone()).or_insert_with(|| {
            let label = descriptor_labels
                .get(&pkey)
                .cloned()
                .unwrap_or_else(|| friendly_provider_label(&pkey, Some(&tr.provider)));
            let (healthy_keys, total_keys) = pool_counts
                .get(&pkey)
                .or_else(|| aux_pool_counts.get(&pkey))
                .copied()
                .unwrap_or((0, 0));
            ProviderNode {
                key: pkey.clone(),
                label,
                latest_model: model_label.clone(),
                healthy_keys,
                total_keys,
                recent_requests: 0,
            }
        });
        let act_ms = trace_activity_at_ms(tr);
        let ts = provider_recency.entry(pkey.clone()).or_insert(0);
        if act_ms >= *ts {
            *ts = act_ms;
            if model_label.is_some() {
                entry.latest_model = model_label;
            }
        }
        entry.recent_requests += 1;

        let akey = canonical_agent_key(&tr.agent);
        if seen_edges.insert((akey.clone(), pkey.clone())) {
            recent_edges.push((akey, pkey));
        }
    }
    for fl in active_flights {
        let pkey = fl.provider_key.clone();
        let model_label = short_model_label(&fl.model_label);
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
            ProviderNode {
                key: pkey.clone(),
                label,
                latest_model: model_label.clone(),
                healthy_keys,
                total_keys,
                recent_requests: 0,
            }
        });
        if entry.recent_requests == 0 {
            entry.recent_requests = 1;
        }
        if entry.latest_model.is_none() && model_label.is_some() {
            entry.latest_model = model_label;
        }
        let ts = provider_recency.entry(pkey.clone()).or_insert(0);
        *ts = (*ts).max(now_ms);

        let akey = fl.agent_key.clone();
        if seen_edges.insert((akey.clone(), pkey.clone())) {
            recent_edges.push((akey, pkey));
        }
    }

    let mut provider_nodes: Vec<ProviderNode> = provider_map.into_values().collect();
    provider_nodes.sort_by(|a, b| {
        let ra = provider_recency.get(&a.key).copied().unwrap_or(0);
        let rb = provider_recency.get(&b.key).copied().unwrap_or(0);
        rb.cmp(&ra)
            .then_with(|| (b.total_keys > 0).cmp(&(a.total_keys > 0)))
            .then_with(|| b.healthy_keys.cmp(&a.healthy_keys))
            .then_with(|| a.label.cmp(&b.label))
    });
    provider_nodes.truncate(MAX_PROVIDER_NODES);
    provider_nodes.sort_by(|a, b| a.label.cmp(&b.label));

    let telemetry = compute_telemetry(traces, overview, keypools, agent_rows, now_ms);

    let ticker: Vec<TickerItem> = traces
        .iter()
        .take(3)
        .map(|tr| {
            let time_hms =
                format_timestamp_hms(tr.started_at_ms).unwrap_or_else(|| "--:--:--".into());
            let pkey = resolve_trace_provider_key(tr);
            let provider_label = descriptor_labels
                .get(&pkey)
                .cloned()
                .unwrap_or_else(|| friendly_provider_label(&pkey, Some(&tr.provider)));
            let target_label = resolve_trace_model_label(tr).unwrap_or_else(|| tr.target.clone());
            TickerItem {
                request_id: tr.request_id.clone(),
                time_hms,
                agent_label: friendly_agent_label(&tr.agent),
                provider_label,
                target_label,
                latency_label: format_duration_ms_compact(tr.total_ms),
                is_error: tr.status >= 400 || tr.error_summary.is_some(),
            }
        })
        .collect();

    FlowSnapshot {
        gateway_online,
        agents,
        providers: provider_nodes,
        telemetry,
        ticker,
        recent_edges,
        next_expiry_at_ms,
    }
}

pub(super) fn build_snapshot(
    live: &LiveMatrix,
    active_flights: &[FlowFlight],
    gateway_online: bool,
    now_ms: u64,
) -> FlowSnapshot {
    build_snapshot_from_parts(FlowSnapshotInput {
        traces: &live.traces,
        active_flights,
        agent_rows: &live.agent_rows,
        providers: &live.providers,
        keypools: &live.keypools,
        overview: live.overview.as_ref(),
        gateway_online,
        now_ms,
    })
}
