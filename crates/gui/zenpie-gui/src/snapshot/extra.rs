//! Projections for Live, Usage, and Settings pages.

use std::collections::{BTreeMap, HashMap, HashSet};

use serde::{Deserialize, Serialize};
use zenpie_api::{
    NetworkConfigDto, NetworkZone, PeerHealth, ProxyTargetDto, RouterCandidateDto, RouterRouteDto,
    UsageBucketDto, UsageSummaryDto, UsageTimePointDto,
};
use zenpie_gui_model::agent_sync::is_pure_passthrough_protocols;
use zenpie_gui_model::cli_install::CliInstallStatus;
use zenpie_gui_model::federation::TraceRow;
use zenpie_gui_model::local_gateway::LocalGatewayAvailability;
use zenpie_gui_model::matrix::canonical_agent_id;
use zenpie_gui_model::model_names::agent_title;
use zenpie_gui_model::plugins::PluginHost;
use zenpie_gui_model::session::{OtaSnapshot, WorkspaceTarget};
use zenpie_x::ota::{UpdateChannel, UpdateState};

use crate::live::{Live, phase_text_for};

use super::{now_unix_ms, phase_str};

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UiInFlight {
    pub request_id: String,
    pub kind: String,
    pub agent_id: String,
    pub agent_name: String,
    pub canonical_id: String,
    pub agent_icon: Option<String>,
    pub model: Option<String>,
    pub provider: Option<String>,
    pub phase: &'static str,
    pub phase_text: String,
    pub active_tool: Option<String>,
    pub elapsed_secs: u64,
    pub ttft_ms: Option<u64>,
    pub output_tokens_est: Option<u64>,
    pub input_tokens_est: Option<u64>,
    pub input_tokens: Option<u64>,
    pub cache_read_tokens: Option<u64>,
    pub live_tps: Option<f64>,
    pub context_window: Option<u64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UiFlow {
    pub tok_per_sec: f64,
    pub p50_ttft_ms: Option<u64>,
    pub requests_last_min: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UiTraceHop {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub browser_call: Option<zenpie_api::BrowserCall>,
    pub provider: String,
    pub model: Option<String>,
    pub status: Option<u16>,
    pub latency_ms: u64,
    pub outcome: String,
    pub detail: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UiTraceRow {
    pub request_id: String,
    pub kind: String,
    pub started_at_ms: u64,
    pub agent: String,
    pub canonical_id: String,
    pub agent_icon: Option<String>,
    pub model: String,
    pub provider: String,
    pub route_name: Option<String>,
    pub status: u16,
    pub total_ms: u64,
    pub ttft_ms: Option<u64>,
    pub generation_ms: Option<u64>,
    pub tps: Option<f64>,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub cache_read_tokens: Option<u64>,
    pub cache_write_tokens: Option<u64>,
    pub reasoning_tokens: Option<u64>,
    pub context_window: Option<u64>,
    pub billed_cost_usd: f64,
    pub list_cost_usd: f64,
    pub cache_saved_usd: f64,
    pub translated: bool,
    pub stop_reason: Option<String>,
    pub error_summary: Option<String>,
    pub chain: String,
    pub tool_calls: Vec<zenpie_api::TraceToolCall>,
    pub hops_count: usize,
    pub hops: Vec<UiTraceHop>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UiUsageStatus {
    pub available: bool,
    pub reason: Option<String>,
    pub plugin_id: Option<String>,
    pub capture_prompt_preview: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UiUsagePoint {
    pub bucket_start_ms: u64,
    pub requests: u64,
    pub error_requests: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub total_tokens: u64,
    pub billed_cost_usd: f64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UiUsageBucket {
    pub key: String,
    pub label: String,
    pub icon: Option<String>,
    pub requests: u64,
    pub failed_requests: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub total_tokens: u64,
    pub billed_cost_usd: f64,
    pub avg_ttft_ms: Option<u64>,
    pub avg_tps: Option<f64>,
    pub cache_hit_rate_pct: Option<f64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UiUsageSummary {
    pub available: bool,
    pub range: String,
    pub requests: u64,
    pub error_requests: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    pub reasoning_tokens: u64,
    pub total_tokens: u64,
    pub cache_hit_rate_pct: Option<f64>,
    pub avg_ttft_ms: Option<u64>,
    pub p50_ttft_ms: Option<u64>,
    pub output_tps: Option<f64>,
    pub billed_cost_usd: f64,
    pub cache_saved_usd: f64,
    pub timeseries: Vec<UiUsagePoint>,
    pub by_agent: Vec<UiUsageBucket>,
    pub by_model: Vec<UiUsageBucket>,
    pub by_provider: Vec<UiUsageBucket>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UiBudget {
    pub available: bool,
    pub today_spent_usd: f64,
    pub month_spent_usd: f64,
    pub daily_limit_usd: Option<f64>,
    pub monthly_limit_usd: Option<f64>,
    pub alert_level: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiRouteCandidate {
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    pub provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peer_id: Option<String>,
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub qualified_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiRoute {
    pub enabled: bool,
    pub name: String,
    pub display_name: Option<String>,
    pub strategy: String,
    pub candidates: Vec<UiRouteCandidate>,
    #[serde(default)]
    pub breaker_state: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UiDirectModel {
    pub id: String,
    pub model: String,
    pub name: String,
    pub vendor_id: String,
    pub vendor_name: String,
    pub vendor_icon: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub peer_id: Option<String>,
    pub enabled: bool,
    pub is_peer: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UiRouterState {
    pub active: bool,
    pub plugin_id: Option<String>,
    pub default_route: Option<String>,
    pub routes: Vec<UiRoute>,
    pub direct_models: Vec<UiDirectModel>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UiInstalledPlugin {
    pub id: String,
    pub name: String,
    pub version: String,
    pub kind: String,
    pub slots: Vec<String>,
    pub host: &'static str,
    pub enabled: bool,
    pub active: bool,
    pub state_label: String,
    pub has_update: bool,
    pub updating: bool,
    pub icon: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UiProxyProfile {
    pub id: String,
    pub name: String,
    pub url: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UiNetworkTestResult {
    pub ok: bool,
    pub message: String,
    pub latency_ms: Option<u64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UiNetworkState {
    pub default_target: String,
    pub proxies: Vec<UiProxyProfile>,
    pub no_proxy: String,
    pub effective_source: Option<String>,
    pub effective_proxy: Option<String>,
    pub testing: bool,
    pub test_result: Option<UiNetworkTestResult>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UiSyncState {
    pub enabled: bool,
    pub git_available: bool,
    pub remote_url: String,
    pub branch: String,
    pub device_name: String,
    pub has_sync_key: bool,
    pub last_synced_at: Option<u64>,
    pub local_ahead: usize,
    pub remote_ahead: usize,
    pub conflicts: usize,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UiWorkspaceServer {
    pub id: String,
    pub name: String,
    pub inference_url: String,
    pub online: Option<bool>,
    pub latency_ms: Option<u64>,
    pub version: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UiRemoteProbeReport {
    pub admin_url: String,
    pub inference_url: String,
    pub version: String,
    pub instance_id: String,
    pub zone: &'static str,
    pub model_count: usize,
    pub latency_ms: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UiRemotePairingState {
    pub probing: bool,
    pub probe_ok: Option<UiRemoteProbeReport>,
    pub probe_error: Option<String>,
    pub connecting: bool,
    pub connect_error: Option<String>,
    pub last_connected_id: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UiLocalGatewayState {
    /// `"available" | "not_installed" | "installing" | "install_failed"`
    pub status: &'static str,
    pub path: Option<String>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UiWorkspaceState {
    pub active: String,
    pub local_url: String,
    pub local_gateway: UiLocalGatewayState,
    pub servers: Vec<UiWorkspaceServer>,
    pub pairing: UiRemotePairingState,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UiOtaComponentState {
    pub current_version: String,
    pub state: &'static str,
    pub available_version: Option<String>,
    pub ready_version: Option<String>,
    pub notes_url: Option<String>,
    pub error: Option<String>,
    pub auto_disabled: bool,
    pub downloaded_bytes: u64,
    pub total_bytes: Option<u64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UiOtaPrefs {
    pub channel: &'static str,
    pub auto_check: bool,
    pub auto_download: bool,
    pub auto_apply: bool,
    pub auto_update_plugins: bool,
    pub auto_update_skills: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UiOtaState {
    pub current_version: String,
    pub state: &'static str,
    pub available_version: Option<String>,
    pub ready_version: Option<String>,
    pub notes_url: Option<String>,
    pub error: Option<String>,
    pub auto_disabled: bool,
    pub downloaded_bytes: u64,
    pub total_bytes: Option<u64>,
    pub prefs: UiOtaPrefs,
    pub gui: UiOtaComponentState,
    pub gateway: UiOtaComponentState,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UiPrefs {
    pub appearance_mode: &'static str,
    pub locale: String,
    pub resolved_locale: &'static str,
    pub close_to_tray: bool,
    pub reduce_motion: bool,
    pub hide_accounts: bool,
    pub favorite_models: Vec<String>,
    pub hidden_agents: Vec<String>,
    pub autostart: bool,
    pub cli_installed: bool,
    pub cli_path: Option<String>,
    pub cli_busy: bool,
    pub service_version: Option<String>,
}

struct ContextWindowIndex<'a> {
    exact: HashMap<&'a str, u64>,
    tail: HashMap<&'a str, u64>,
}

impl<'a> ContextWindowIndex<'a> {
    fn from_live(live: &'a Live) -> Self {
        let choices = live.choices();
        let mut exact = HashMap::with_capacity(choices.len() * 2);
        let mut tail = HashMap::with_capacity(choices.len());
        for c in choices {
            let Some(ctx) = c.context else {
                continue;
            };
            exact.entry(c.id.as_str()).or_insert(ctx);
            exact.entry(c.name.as_str()).or_insert(ctx);
            if let Some(t) = c.id.rsplit('/').next() {
                tail.entry(t).or_insert(ctx);
            }
        }
        Self { exact, tail }
    }

    fn get(&self, model: Option<&str>) -> Option<u64> {
        let model = model?;
        self.exact.get(model).copied().or_else(|| {
            let tail = model.rsplit('/').next().unwrap_or(model);
            self.tail.get(tail).copied()
        })
    }
}

fn compute_tps(out_tokens: u64, gen_ms: u64) -> Option<f64> {
    if out_tokens == 0 || gen_ms < 50 {
        return None;
    }
    Some((out_tokens as f64) / (gen_ms as f64 / 1000.0))
}

pub fn project_inflight(live: &Live) -> Vec<UiInFlight> {
    project_inflight_with_locale(live, zenpie_gui_model::i18n::current_locale())
}

pub fn project_inflight_with_locale(
    live: &Live,
    locale: zenpie_gui_model::i18n::Locale,
) -> Vec<UiInFlight> {
    let now_ms = now_unix_ms();
    let ctx_index = ContextWindowIndex::from_live(live);
    live.inflight_requests()
        .into_iter()
        .map(|r| {
            let raw_agent = r.agent.as_deref().unwrap_or("unknown");
            let canonical_id = canonical_agent_id(raw_agent);
            let agent_row = live
                .agents()
                .find(|a| canonical_agent_id(&a.plugin_id) == canonical_id);
            let phase = phase_str(r.phase);
            let elapsed_ms = now_ms.saturating_sub(r.started_at_ms);
            let live_tps = match (r.output_tokens_est, r.ttft_ms) {
                (Some(toks), Some(ttft)) if toks > 0 => {
                    compute_tps(toks, elapsed_ms.saturating_sub(ttft))
                }
                (Some(toks), None) if toks > 0 => compute_tps(toks, elapsed_ms),
                _ => None,
            };
            let agent_id = agent_row
                .map(|a| a.plugin_id.clone())
                .unwrap_or_else(|| raw_agent.to_string());
            let agent_icon = live.agent_icon(&agent_id).map(Into::into);
            UiInFlight {
                request_id: r.request_id.clone(),
                kind: r.kind.clone(),
                input_tokens_est: r.input_tokens_est,
                agent_id,
                agent_name: agent_row
                    .map(|a| a.name.clone())
                    .unwrap_or_else(|| raw_agent.to_string()),
                canonical_id,
                agent_icon,
                context_window: ctx_index.get(r.model.as_deref()),
                model: r.model.clone(),
                provider: r.provider.clone(),
                phase,
                phase_text: phase_text_for(r, locale).to_string(),
                active_tool: r.active_tool.clone(),
                elapsed_secs: elapsed_ms / 1000,
                ttft_ms: r.ttft_ms,
                output_tokens_est: r.output_tokens_est,
                input_tokens: r.input_tokens,
                cache_read_tokens: r.cache_read_tokens,
                live_tps,
            }
        })
        .collect()
}

pub fn project_flow(live: &Live) -> Option<UiFlow> {
    let f = live.flow.as_ref()?;
    if !f.available {
        return None;
    }
    Some(UiFlow {
        tok_per_sec: f.tok_per_sec,
        p50_ttft_ms: f.p50_ttft_ms,
        requests_last_min: f.requests_last_min,
    })
}

pub fn project_traces(live: &Live) -> Vec<UiTraceRow> {
    let ctx_index = ContextWindowIndex::from_live(live);
    live.traces
        .iter()
        .take(60)
        .map(|t| project_trace_row(live, &ctx_index, t))
        .collect()
}

fn project_trace_row(live: &Live, ctx_index: &ContextWindowIndex<'_>, t: &TraceRow) -> UiTraceRow {
    let model = t
        .served_model
        .as_deref()
        .or(t.actual_model.as_deref())
        .unwrap_or(&t.target)
        .to_string();
    // Output already includes reasoning tokens.
    let total_out = t.output_tokens.unwrap_or(0);
    let gen_ms = t.generation_ms.or_else(|| {
        t.ttft_ms
            .map(|ttft| t.total_ms.saturating_sub(ttft))
            .filter(|ms| *ms > 0)
    });
    let tps = gen_ms.and_then(|ms| compute_tps(total_out, ms));
    let hops = t
        .hops
        .iter()
        .map(|h| UiTraceHop {
            browser_call: h.browser_call.clone(),
            provider: h
                .provider
                .clone()
                .or_else(|| h.peer_id.clone())
                .or_else(|| h.plugin.clone())
                .unwrap_or_else(|| h.target.clone()),
            model: h.model.clone(),
            status: h.status,
            latency_ms: h.latency_ms,
            outcome: h.outcome.clone(),
            detail: h.detail.clone(),
        })
        .collect::<Vec<_>>();
    let canonical_id = canonical_agent_id(&t.agent);
    let agent_icon = live
        .agent_icon(&t.agent)
        .or_else(|| live.agent_icon(&canonical_id))
        .map(Into::into);
    UiTraceRow {
        request_id: t.request_id.clone(),
        kind: t.kind.clone(),
        started_at_ms: t.started_at_ms,
        agent: t.agent.clone(),
        canonical_id,
        agent_icon,
        context_window: ctx_index.get(Some(&model)),
        model,
        provider: t.provider.clone(),
        route_name: t.route_name.clone(),
        status: t.status,
        total_ms: t.total_ms,
        ttft_ms: t.ttft_ms,
        generation_ms: gen_ms,
        tps,
        input_tokens: t.input_tokens,
        output_tokens: t.output_tokens,
        cache_read_tokens: t.cache_read_tokens,
        cache_write_tokens: t.cache_write_tokens,
        reasoning_tokens: t.reasoning_tokens,
        billed_cost_usd: t.billed_cost_micros as f64 / 1_000_000.0,
        list_cost_usd: t.list_cost_micros as f64 / 1_000_000.0,
        cache_saved_usd: t.cache_saved_micros as f64 / 1_000_000.0,
        translated: t.translated,
        stop_reason: t.stop_reason.clone(),
        error_summary: t.error_summary.clone(),
        chain: t.chain.clone(),
        tool_calls: if t.kind == "mcp"
            && t.tool_calls.is_empty()
            && !matches!(t.target.as_str(), "" | "—")
        {
            vec![zenpie_api::TraceToolCall {
                name: t
                    .target
                    .strip_prefix("tool:")
                    .unwrap_or(&t.target)
                    .to_owned(),
                kind: "mcp".to_owned(),
                count: 1,
            }]
        } else {
            t.tool_calls.clone()
        },
        hops_count: hops.len(),
        hops,
    }
}

pub fn project_usage_status(live: &Live) -> Option<UiUsageStatus> {
    let s = live.usage_status.as_ref()?;
    Some(UiUsageStatus {
        available: s.available,
        reason: s.reason.clone(),
        plugin_id: s.plugin_id.clone().or_else(|| live.observer_plugin_id()),
        capture_prompt_preview: s.capture_prompt_preview,
    })
}

fn project_buckets(
    map: &BTreeMap<String, UsageBucketDto>,
    icon_for: impl Fn(&str, Option<&str>) -> Option<String>,
) -> Vec<UiUsageBucket> {
    let mut list: Vec<UiUsageBucket> = map
        .iter()
        .map(|(k, b)| {
            // Z4 normalizes `input_tokens` to TOTAL prompt tokens (already including cache_read + cache_write).
            let prompt_total = b
                .input_tokens
                .max(b.cache_read_tokens.saturating_add(b.cache_write_tokens));
            let cache_hit_rate_pct = (prompt_total > 0 && b.cache_read_tokens > 0)
                .then_some((b.cache_read_tokens as f64 / prompt_total as f64) * 100.0);
            let avg_tps = compute_tps(b.output_tokens, b.generation_ms_sum);
            UiUsageBucket {
                icon: icon_for(k, b.label.as_deref()),
                key: k.clone(),
                label: b.label.clone().unwrap_or_else(|| k.clone()),
                requests: b.requests,
                failed_requests: b.failed_requests,
                input_tokens: b.input_tokens,
                output_tokens: b.output_tokens,
                cache_read_tokens: b.cache_read_tokens,
                total_tokens: prompt_total.saturating_add(b.output_tokens),
                billed_cost_usd: b.billed_cost_usd,
                avg_ttft_ms: (b.ttft_samples > 0).then(|| b.ttft_ms_sum / b.ttft_samples),
                avg_tps,
                cache_hit_rate_pct,
            }
        })
        .collect();
    zenpie_x::sort::sort_by(&mut list, |a, b| {
        b.total_tokens
            .cmp(&a.total_tokens)
            .then_with(|| b.requests.cmp(&a.requests))
    });
    list
}

fn project_point(p: &UsageTimePointDto) -> UiUsagePoint {
    let prompt_total = p
        .input_tokens
        .max(p.cache_read_tokens.saturating_add(p.cache_write_tokens));
    UiUsagePoint {
        bucket_start_ms: p.bucket_start_ms,
        requests: p.requests,
        error_requests: p.error_requests,
        input_tokens: p.input_tokens,
        output_tokens: p.output_tokens,
        cache_read_tokens: p.cache_read_tokens,
        total_tokens: prompt_total.saturating_add(p.output_tokens),
        billed_cost_usd: p.billed_cost_usd,
    }
}

pub fn project_usage_summary(live: &Live) -> Option<UiUsageSummary> {
    let s: &UsageSummaryDto = live.usage_summary.as_ref()?;
    Some(UiUsageSummary {
        available: s.available,
        range: s.range.clone(),
        requests: s.requests,
        error_requests: s.error_requests,
        input_tokens: s.input_tokens,
        output_tokens: s.output_tokens,
        cache_read_tokens: s.cache_read_tokens,
        cache_write_tokens: s.cache_write_tokens,
        reasoning_tokens: s.reasoning_tokens,
        total_tokens: s.total_tokens,
        cache_hit_rate_pct: s.cache_hit_rate_pct,
        avg_ttft_ms: s.avg_ttft_ms,
        p50_ttft_ms: s.p50_ttft_ms,
        output_tps: s.output_tps.or(s.avg_tokens_per_sec),
        billed_cost_usd: s.billed_cost_usd,
        cache_saved_usd: s.cache_saved_usd,
        timeseries: s.timeseries.iter().map(project_point).collect(),
        by_agent: project_buckets(&s.by_agent, |k, _| live.agent_icon(k).map(Into::into)),
        by_model: project_buckets(&s.by_model, |_, _| None),
        by_provider: project_buckets(&s.by_provider, |k, label| {
            live.provider_icon(k)
                .or_else(|| label.and_then(|l| live.provider_icon(l)))
                .map(Into::into)
        }),
    })
}

pub fn project_budget(live: &Live) -> Option<UiBudget> {
    let b = live.usage_budget.as_ref()?;
    Some(UiBudget {
        available: b.available,
        today_spent_usd: b.today_spent_usd,
        month_spent_usd: b.month_spent_usd,
        daily_limit_usd: b.daily_limit_usd,
        monthly_limit_usd: b.monthly_limit_usd,
        alert_level: b.alert_level.clone(),
    })
}

fn project_direct_models(live: &Live) -> Vec<UiDirectModel> {
    let disabled = live
        .router_config
        .as_ref()
        .map(|cfg| &cfg.disabled_direct_models);
    let mut seen = HashSet::new();
    let mut out = Vec::new();

    for vendor in live.vendor_rows() {
        let vendor_icon = if vendor.address.is_none() {
            live.vendor_icon(&vendor.at.plugin)
                .or_else(|| live.provider_icon(&vendor.at.id))
                .map(Into::into)
        } else {
            None
        };
        let vendor_name = vendor.title();
        for offer in vendor.models.into_iter().filter(|m| m.on) {
            let id = format!("{}/{}", vendor.at.id, offer.id);
            if !seen.insert(id.clone()) {
                continue;
            }
            let enabled = !disabled.is_some_and(|set| set.contains(&id));
            out.push(UiDirectModel {
                id,
                model: offer.id,
                name: offer.name,
                vendor_id: vendor.at.id.clone(),
                vendor_name: vendor_name.clone(),
                vendor_icon: vendor_icon.clone(),
                peer_id: None,
                enabled,
                is_peer: false,
            });
        }
    }

    for peer in live.peers() {
        if !peer.enabled
            || matches!(peer.health, PeerHealth::Unreachable | PeerHealth::Probing)
            || peer.models.is_empty()
        {
            continue;
        }
        let prefix = format!("{}/", peer.id);
        let vendor_id = format!("peer:{}", peer.id);
        let vendor_name = if peer.name.trim().is_empty() {
            peer.id.clone()
        } else {
            peer.name.clone()
        };
        for m in &peer.models {
            let raw = m.id.trim();
            if raw.is_empty() || is_pure_passthrough_protocols(&m.protocols) {
                continue;
            }
            let id = format!("{prefix}{raw}");
            if !seen.insert(id.clone()) {
                continue;
            }
            let name = m
                .display_name
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| agent_title(raw, None, &vendor_name));
            let enabled = !disabled.is_some_and(|set| set.contains(&id));
            out.push(UiDirectModel {
                id,
                model: raw.to_string(),
                name,
                vendor_id: vendor_id.clone(),
                vendor_name: vendor_name.clone(),
                vendor_icon: None,
                peer_id: Some(peer.id.clone()),
                enabled,
                is_peer: true,
            });
        }
    }

    out
}

fn project_route_candidate(c: &RouterCandidateDto) -> UiRouteCandidate {
    let mut norm = c.clone();
    norm.normalize();
    let qualified = norm.qualified_model_id();
    let qualified_id = (!qualified.is_empty()).then_some(qualified);
    if norm.is_peer() {
        UiRouteCandidate {
            enabled: norm.enabled,
            target: Some("peer".to_string()),
            provider: None,
            peer_id: norm.peer_id,
            model: norm.model,
            qualified_id,
        }
    } else {
        UiRouteCandidate {
            enabled: norm.enabled,
            target: Some("provider".to_string()),
            provider: norm.provider,
            peer_id: None,
            model: norm.model,
            qualified_id,
        }
    }
}

pub fn project_router(live: &Live) -> UiRouterState {
    let groups = live
        .router_status
        .as_ref()
        .map(|s| s.groups.as_slice())
        .unwrap_or(&[]);
    let routes = live
        .router_config
        .as_ref()
        .map(|cfg| {
            cfg.routes
                .iter()
                .map(|r| {
                    let breaker = groups
                        .iter()
                        .find(|g| g.name == r.name)
                        .map(|g| g.breaker_state.clone());
                    UiRoute {
                        enabled: r.enabled,
                        name: r.name.clone(),
                        display_name: r.display_name.clone(),
                        strategy: r.strategy.clone(),
                        candidates: r.candidates.iter().map(project_route_candidate).collect(),
                        breaker_state: breaker,
                    }
                })
                .collect()
        })
        .unwrap_or_default();

    UiRouterState {
        active: live.router_active(),
        plugin_id: live.router_plugin_id(),
        default_route: live
            .router_config
            .as_ref()
            .and_then(|c| c.default_route.clone()),
        routes,
        direct_models: project_direct_models(live),
    }
}

pub fn build_router_routes(
    routes: Vec<UiRoute>,
    existing: &[RouterRouteDto],
) -> Vec<RouterRouteDto> {
    build_router_routes_with_plugins(routes, existing, &HashMap::new())
}

pub fn build_router_routes_with_plugins(
    routes: Vec<UiRoute>,
    existing: &[RouterRouteDto],
    plugin_by_provider: &HashMap<String, String>,
) -> Vec<RouterRouteDto> {
    routes
        .into_iter()
        .map(|r| {
            let name = r.name.trim().to_string();
            let display_name = r
                .display_name
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let prev = existing.iter().find(|p| p.name == name);
            let candidates = r
                .candidates
                .into_iter()
                .map(|c| {
                    let mut incoming = RouterCandidateDto {
                        enabled: c.enabled,
                        target: c.target,
                        provider: c.provider,
                        peer_id: c.peer_id,
                        model: c.model,
                        ..Default::default()
                    };
                    incoming.normalize();

                    let prev_cand = prev.and_then(|p| {
                        p.candidates.iter().find(|pc| {
                            let mut norm = (*pc).clone();
                            norm.normalize();
                            norm.target == incoming.target
                                && norm.peer_id == incoming.peer_id
                                && norm.provider == incoming.provider
                                && norm.model == incoming.model
                        })
                    });
                    let mut dto = prev_cand.cloned().unwrap_or_default();
                    dto.enabled = incoming.enabled;
                    dto.target = incoming.target;
                    dto.peer_id = incoming.peer_id;
                    dto.provider = incoming.provider;
                    dto.model = incoming.model;
                    if dto.is_peer() {
                        dto.plugin = None;
                        dto.pool = None;
                    } else {
                        if dto.target.is_none() {
                            dto.target = Some("provider".to_string());
                        }
                        if dto.plugin.is_none()
                            && let Some(prov) = dto.provider.as_deref()
                            && let Some(plugin) = plugin_by_provider.get(prov)
                        {
                            dto.plugin = Some(plugin.clone());
                        }
                    }
                    dto.normalize();
                    dto
                })
                .collect();
            let mut dto = prev.cloned().unwrap_or_default();
            dto.enabled = r.enabled;
            dto.name = name;
            dto.display_name = display_name;
            dto.strategy = r.strategy;
            dto.candidates = candidates;
            dto
        })
        .collect()
}

pub fn project_plugins(live: &Live) -> Vec<UiInstalledPlugin> {
    let offered = live.catalog_plugins();
    live.installed_plugins()
        .iter()
        .map(|p| {
            let has_update = offered
                .iter()
                .find(|c| c.entry.id == p.id)
                .is_some_and(|c| c.entry.version != p.version);
            let updating =
                (live.plugins_updating && has_update) || live.updating_plugins.contains(&p.id);
            UiInstalledPlugin {
                id: p.id.clone(),
                name: p.name.clone(),
                version: p.version.clone(),
                kind: p.kind.clone(),
                slots: p.slots.clone(),
                host: match p.host {
                    PluginHost::Local => "local",
                    PluginHost::Gateway => "gateway",
                },
                enabled: p.enabled,
                active: p.active,
                state_label: p.state_label.clone(),
                has_update,
                updating,
                icon: live.icon(&p.id).map(Into::into),
            }
        })
        .collect()
}

pub fn project_network(live: &Live) -> Option<UiNetworkState> {
    let cfg: &NetworkConfigDto = live.network_config.as_ref()?;
    let test_result = live.network_test_result.as_ref().map(|res| match res {
        Ok(ok) => UiNetworkTestResult {
            ok: ok.status >= 200 && ok.status < 400,
            message: format!("HTTP {} · {} ms（{}）", ok.status, ok.latency_ms, ok.mode),
            latency_ms: Some(ok.latency_ms),
        },
        Err(err) => UiNetworkTestResult {
            ok: false,
            message: err.clone(),
            latency_ms: None,
        },
    });
    Some(UiNetworkState {
        default_target: cfg.default_target.to_wire_string(),
        proxies: cfg
            .proxies
            .iter()
            .map(|p| UiProxyProfile {
                id: p.id.clone(),
                name: p.name.clone(),
                url: p.url.clone(),
            })
            .collect(),
        no_proxy: cfg.no_proxy.clone(),
        effective_source: cfg.effective_source.clone(),
        effective_proxy: cfg.effective_proxy.clone(),
        testing: live.network_testing,
        test_result,
    })
}

pub fn parse_proxy_target(raw: &str) -> ProxyTargetDto {
    match raw.trim() {
        "direct" => ProxyTargetDto::Direct,
        "system" => ProxyTargetDto::System,
        other => match other.strip_prefix("profile:") {
            Some(id) if !id.is_empty() => ProxyTargetDto::Profile(id.to_string()),
            _ => ProxyTargetDto::System,
        },
    }
}

pub fn project_sync(live: &Live) -> Option<UiSyncState> {
    let s = live.sync_status.as_ref()?;
    Some(UiSyncState {
        enabled: s.enabled,
        git_available: s.git_available,
        remote_url: s.config.remote_url.clone(),
        branch: s.config.branch.clone(),
        device_name: s.config.device_name.clone(),
        has_sync_key: s.config.has_sync_key,
        last_synced_at: s.last_synced_at,
        local_ahead: s.local_ahead.len(),
        remote_ahead: s.remote_ahead.len(),
        conflicts: s.conflicts.len(),
    })
}

pub fn project_workspace(live: &Live) -> UiWorkspaceState {
    let active = match &live.workspace_active {
        WorkspaceTarget::Local => "local".to_string(),
        WorkspaceTarget::Remote(id) => id.clone(),
    };
    let (probe_ok, probe_error) = match &live.remote_probe_result {
        Some(Ok(r)) => (
            Some(UiRemoteProbeReport {
                admin_url: r.admin_url.clone(),
                inference_url: r.inference_url.clone(),
                version: r.version.clone(),
                instance_id: r.instance_id.clone(),
                zone: match r.zone {
                    NetworkZone::Local => "local",
                    NetworkZone::Intranet => "intranet",
                    NetworkZone::External | _ => "external",
                },
                model_count: r.model_count,
                latency_ms: r.latency_ms,
            }),
            None,
        ),
        Some(Err(err)) => (None, Some(err.clone())),
        None => (None, None),
    };
    let (last_connected_id, connect_error) = match &live.remote_connect_result {
        Some(Ok(id)) => (Some(id.clone()), None),
        Some(Err(err)) => (None, Some(err.clone())),
        None => (None, None),
    };
    let local_gateway = match &live.local_gateway {
        LocalGatewayAvailability::Available(loc) => UiLocalGatewayState {
            status: "available",
            path: (!loc.path.as_os_str().is_empty()).then(|| loc.path.display().to_string()),
            error: None,
        },
        LocalGatewayAvailability::NotInstalled => UiLocalGatewayState {
            status: "not_installed",
            path: None,
            error: None,
        },
        LocalGatewayAvailability::Installing => UiLocalGatewayState {
            status: "installing",
            path: None,
            error: None,
        },
        LocalGatewayAvailability::InstallFailed(err) => UiLocalGatewayState {
            status: "install_failed",
            path: None,
            error: Some(err.clone()),
        },
    };
    UiWorkspaceState {
        active,
        local_url: live.workspace_local_url.clone(),
        local_gateway,
        servers: live
            .workspace_servers
            .iter()
            .map(|s| UiWorkspaceServer {
                id: s.id.clone(),
                name: s.name.clone(),
                inference_url: s.inference_url.clone(),
                online: s.online,
                latency_ms: s.latency_ms,
                version: s.version.clone(),
            })
            .collect(),
        pairing: UiRemotePairingState {
            probing: live.remote_probe_testing,
            probe_ok,
            probe_error,
            connecting: live.remote_connect_busy,
            connect_error,
            last_connected_id,
        },
    }
}

fn project_ota_component(
    current_version: String,
    ota: Option<&OtaSnapshot>,
) -> UiOtaComponentState {
    let Some(ota) = ota else {
        return UiOtaComponentState {
            current_version,
            state: "idle",
            available_version: None,
            ready_version: None,
            notes_url: None,
            error: None,
            auto_disabled: false,
            downloaded_bytes: 0,
            total_bytes: None,
        };
    };
    let (state, available_version, ready_version, notes_url, error) = match &ota.state {
        UpdateState::Idle => ("idle", None, None, None, None),
        UpdateState::Checking => ("checking", None, None, None, None),
        UpdateState::UpToDate => ("up_to_date", None, None, None, None),
        UpdateState::Available(offer) => (
            "available",
            Some(offer.version.clone()),
            None,
            offer.notes_url.clone(),
            None,
        ),
        UpdateState::Downloading { version } => (
            "downloading",
            Some(version.clone()),
            None,
            ota.status.offer.as_ref().and_then(|o| o.notes_url.clone()),
            None,
        ),
        UpdateState::Applying { version } => (
            "applying",
            Some(version.clone()),
            Some(version.clone()),
            ota.status.offer.as_ref().and_then(|o| o.notes_url.clone()),
            None,
        ),
        UpdateState::Ready(prepared) => (
            "ready",
            Some(prepared.version.clone()),
            Some(prepared.version.clone()),
            prepared.manifest.notes_url.clone(),
            None,
        ),
        UpdateState::Failed(msg) => ("failed", None, None, None, Some(msg.clone())),
    };
    UiOtaComponentState {
        current_version,
        state,
        available_version,
        ready_version,
        notes_url,
        error,
        auto_disabled: ota.auto_disabled,
        downloaded_bytes: ota.status.downloaded_bytes,
        total_bytes: ota.status.total_bytes,
    }
}

fn ota_state_priority(state: &str) -> u8 {
    match state {
        "applying" => 7,
        "ready" => 6,
        "downloading" => 5,
        "available" => 4,
        "checking" => 3,
        "failed" => 2,
        "up_to_date" => 1,
        _ => 0,
    }
}

pub fn project_ota(live: &Live) -> UiOtaState {
    let gui_version = env!("CARGO_PKG_VERSION").to_string();
    let gw_version = match &live.workspace_active {
        WorkspaceTarget::Local => live.service_version.clone().unwrap_or_default(),
        WorkspaceTarget::Remote(id) => live
            .workspace_servers
            .iter()
            .find(|s| s.id == *id)
            .and_then(|s| s.version.clone())
            .unwrap_or_default(),
    };
    let gui = project_ota_component(gui_version.clone(), live.gui_ota.as_ref());
    let gateway = project_ota_component(gw_version, live.gateway_ota.as_ref());
    let primary = if ota_state_priority(gateway.state) > ota_state_priority(gui.state) {
        &gateway
    } else {
        &gui
    };
    let raw_prefs = live
        .gui_ota
        .as_ref()
        .or(live.gateway_ota.as_ref())
        .map(|o| o.prefs.clone())
        .unwrap_or_default();
    let prefs = UiOtaPrefs {
        channel: match raw_prefs.channel {
            UpdateChannel::Prerelease => "prerelease",
            UpdateChannel::Stable => "stable",
        },
        auto_check: raw_prefs.auto_check,
        auto_download: raw_prefs.auto_download,
        auto_apply: raw_prefs.auto_apply_when_idle,
        auto_update_plugins: raw_prefs.auto_update_plugins,
        auto_update_skills: raw_prefs.auto_update_skills,
    };
    UiOtaState {
        current_version: gui_version,
        state: primary.state,
        available_version: primary.available_version.clone(),
        ready_version: primary.ready_version.clone(),
        notes_url: primary
            .notes_url
            .clone()
            .or_else(|| gui.notes_url.clone())
            .or_else(|| gateway.notes_url.clone()),
        error: primary.error.clone(),
        auto_disabled: gui.auto_disabled && gateway.auto_disabled,
        downloaded_bytes: primary.downloaded_bytes,
        total_bytes: primary.total_bytes,
        prefs,
        gui,
        gateway,
    }
}

pub fn project_prefs(live: &Live) -> UiPrefs {
    let p = live.prefs();
    let cli_installed = live
        .cli_install
        .as_ref()
        .is_some_and(|c| matches!(c.status, CliInstallStatus::Installed));
    let cli_path = live
        .cli_install
        .as_ref()
        .and_then(|c| c.install_path.as_ref())
        .map(|p| p.display().to_string());
    UiPrefs {
        appearance_mode: p.appearance_mode.as_key(),
        locale: p.locale.as_key().to_string(),
        resolved_locale: crate::locale::resolve_preference_locale(p.locale).code(),
        close_to_tray: p.close_to_tray,
        reduce_motion: p.reduce_motion,
        hide_accounts: p.hide_accounts,
        favorite_models: p.favorite_models.clone(),
        hidden_agents: p.hidden_agents.clone(),
        autostart: live.autostart,
        cli_installed,
        cli_path,
        cli_busy: live.cli_busy,
        service_version: live.service_version.clone(),
    }
}

#[cfg(test)]
mod tests {
    use zenpie_api::RouterCandidateDto;

    use super::*;

    #[test]
    fn build_router_routes_normalizes_optional_display_name_and_preserves_metadata() {
        let existing = vec![RouterRouteDto {
            enabled: true,
            name: "coding-fallback".into(),
            display_name: Some("旧名称".into()),
            max_context_tokens: Some(200_000),
            strategy: "failover".into(),
            allow_protocol_translation: false,
            reasoning_efforts: vec!["high".into()],
            candidates: vec![RouterCandidateDto {
                enabled: true,
                target: Some("provider".into()),
                plugin: Some("provider-anthropic".into()),
                provider: Some("anthropic".into()),
                pool: Some("default".into()),
                model: "claude-sonnet-4-6".into(),
                ..Default::default()
            }],
            ..Default::default()
        }];

        let built = build_router_routes(
            vec![
                UiRoute {
                    enabled: true,
                    name: " coding-fallback ".into(),
                    display_name: Some("   ".into()),
                    strategy: "round_robin".into(),
                    candidates: vec![
                        UiRouteCandidate {
                            enabled: true,
                            target: Some("provider".into()),
                            provider: Some("anthropic".into()),
                            peer_id: None,
                            model: "claude-sonnet-4-6".into(),
                            qualified_id: Some("anthropic/claude-sonnet-4-6".into()),
                        },
                        UiRouteCandidate {
                            enabled: true,
                            target: Some("provider".into()),
                            provider: Some("openai".into()),
                            peer_id: None,
                            model: "gpt-5.3-codex".into(),
                            qualified_id: Some("openai/gpt-5.3-codex".into()),
                        },
                    ],
                    breaker_state: None,
                },
                UiRoute {
                    enabled: true,
                    name: "fast-route".into(),
                    display_name: Some(" 极速路由 ".into()),
                    strategy: "failover".into(),
                    candidates: vec![UiRouteCandidate {
                        enabled: true,
                        target: Some("provider".into()),
                        provider: Some("deepseek".into()),
                        peer_id: None,
                        model: "deepseek-v4".into(),
                        qualified_id: Some("deepseek/deepseek-v4".into()),
                    }],
                    breaker_state: None,
                },
            ],
            &existing,
        );

        assert_eq!(built.len(), 2);
        assert_eq!(built[0].name, "coding-fallback");
        assert_eq!(built[0].display_name, None);
        assert_eq!(built[0].strategy, "round_robin");
        assert_eq!(built[0].max_context_tokens, Some(200_000));
        assert!(!built[0].allow_protocol_translation);
        assert_eq!(built[0].reasoning_efforts, vec!["high".to_string()]);
        assert_eq!(built[0].candidates.len(), 2);
        assert_eq!(
            built[0].candidates[0].plugin.as_deref(),
            Some("provider-anthropic")
        );
        assert_eq!(built[0].candidates[0].pool.as_deref(), Some("default"));
        assert_eq!(built[0].candidates[0].model, "claude-sonnet-4-6");
        assert_eq!(built[0].candidates[1].target.as_deref(), Some("provider"));
        assert_eq!(built[0].candidates[1].provider.as_deref(), Some("openai"));
        assert_eq!(built[0].candidates[1].model, "gpt-5.3-codex");

        assert_eq!(built[1].name, "fast-route");
        assert_eq!(built[1].display_name.as_deref(), Some("极速路由"));
        assert_eq!(built[1].candidates[0].model, "deepseek-v4");
    }

    #[test]
    fn build_and_project_router_roundtrips_local_same_prefix_and_peer_candidates() {
        use zenpie_api::RouterConfigDto;
        use zenpie_gui_model::session::Update;

        let plugin_by_provider = HashMap::from([
            ("openrouter".to_string(), "provider-openrouter".to_string()),
            (
                "tencent-intranet".to_string(),
                "provider-tencent".to_string(),
            ),
        ]);
        let built = build_router_routes_with_plugins(
            vec![UiRoute {
                enabled: true,
                name: "mixed-route".into(),
                display_name: Some("Mixed Route".into()),
                strategy: "failover".into(),
                candidates: vec![
                    UiRouteCandidate {
                        enabled: true,
                        target: Some("provider".into()),
                        provider: Some("openrouter".into()),
                        peer_id: None,
                        model: "openrouter/free".into(),
                        qualified_id: Some("openrouter/openrouter/free".into()),
                    },
                    UiRouteCandidate {
                        enabled: true,
                        target: Some("provider".into()),
                        provider: Some("tencent-intranet".into()),
                        peer_id: None,
                        model: "gpt-6.3-astra".into(),
                        qualified_id: Some("tencent-intranet/gpt-6.3-astra".into()),
                    },
                    UiRouteCandidate {
                        enabled: true,
                        target: Some("peer".into()),
                        provider: None,
                        peer_id: Some("vm-us-0-5".into()),
                        model: "codex/gpt-6.3-astra".into(),
                        qualified_id: Some("vm-us-0-5/codex/gpt-6.3-astra".into()),
                    },
                    UiRouteCandidate {
                        enabled: true,
                        target: Some("peer".into()),
                        provider: None,
                        peer_id: Some("alpha".into()),
                        model: "alpha/foo".into(),
                        qualified_id: Some("alpha/alpha/foo".into()),
                    },
                ],
                breaker_state: None,
            }],
            &[],
            &plugin_by_provider,
        );

        assert_eq!(built.len(), 1);
        let c0 = &built[0].candidates[0];
        assert_eq!(c0.target.as_deref(), Some("provider"));
        assert_eq!(c0.plugin.as_deref(), Some("provider-openrouter"));
        assert_eq!(c0.provider.as_deref(), Some("openrouter"));
        assert_eq!(c0.peer_id, None);
        assert_eq!(c0.model, "openrouter/free");

        let c1 = &built[0].candidates[1];
        assert_eq!(c1.target.as_deref(), Some("provider"));
        assert_eq!(c1.plugin.as_deref(), Some("provider-tencent"));
        assert_eq!(c1.provider.as_deref(), Some("tencent-intranet"));
        assert_eq!(c1.model, "gpt-6.3-astra");

        let c2 = &built[0].candidates[2];
        assert_eq!(c2.target.as_deref(), Some("peer"));
        assert_eq!(c2.plugin, None);
        assert_eq!(c2.provider, None);
        assert_eq!(c2.peer_id.as_deref(), Some("vm-us-0-5"));
        assert_eq!(c2.model, "codex/gpt-6.3-astra");

        let c3 = &built[0].candidates[3];
        assert_eq!(c3.target.as_deref(), Some("peer"));
        assert_eq!(c3.peer_id.as_deref(), Some("alpha"));
        assert_eq!(c3.model, "alpha/foo");

        let mut live = Live::default();
        live.receive(Update::RouterConfig(RouterConfigDto {
            routes: built.clone(),
            ..Default::default()
        }));
        let projected = project_router(&live);
        assert_eq!(projected.routes.len(), 1);
        let p = &projected.routes[0].candidates;

        assert_eq!(p[0].target.as_deref(), Some("provider"));
        assert_eq!(p[0].provider.as_deref(), Some("openrouter"));
        assert_eq!(p[0].model, "openrouter/free");
        assert_eq!(
            p[0].qualified_id.as_deref(),
            Some("openrouter/openrouter/free")
        );

        assert_eq!(p[1].provider.as_deref(), Some("tencent-intranet"));
        assert_eq!(p[1].model, "gpt-6.3-astra");
        assert_eq!(
            p[1].qualified_id.as_deref(),
            Some("tencent-intranet/gpt-6.3-astra")
        );

        assert_eq!(p[2].target.as_deref(), Some("peer"));
        assert_eq!(p[2].provider, None);
        assert_eq!(p[2].peer_id.as_deref(), Some("vm-us-0-5"));
        assert_eq!(p[2].model, "codex/gpt-6.3-astra");
        assert_eq!(
            p[2].qualified_id.as_deref(),
            Some("vm-us-0-5/codex/gpt-6.3-astra")
        );

        assert_eq!(p[3].target.as_deref(), Some("peer"));
        assert_eq!(p[3].peer_id.as_deref(), Some("alpha"));
        assert_eq!(p[3].model, "alpha/foo");
        assert_eq!(p[3].qualified_id.as_deref(), Some("alpha/alpha/foo"));

        // Second round-trip save must produce identical DTOs.
        let rebuilt =
            build_router_routes_with_plugins(projected.routes, &built, &plugin_by_provider);
        assert_eq!(rebuilt, built);
    }

    #[test]
    fn project_router_lists_checked_provider_and_peer_direct_models() {
        use zenpie_api::{
            FederationModel, PeerInfo, PoolKeyStatus, PoolStatus, ProviderDescriptorInfo,
            ProviderModelFetchStatus, ProviderModelItem, ProviderModelsEntry,
            ProviderModelsResponse, RouterConfigDto,
        };
        use zenpie_gui_model::session::Update;

        let mut live = Live::default();
        live.receive(Update::Providers(vec![ProviderDescriptorInfo {
            plugin_id: "provider-anthropic".into(),
            provider_id: "anthropic".into(),
            name: "Anthropic".into(),
            auth: vec!["api_key".into()],
            ..Default::default()
        }]));
        live.receive(Update::KeyPools(vec![PoolStatus {
            plugin: "provider-anthropic".into(),
            pool: "anthropic".into(),
            keys: vec![PoolKeyStatus {
                id: 1,
                ..Default::default()
            }],
            ..Default::default()
        }]));
        live.receive(Update::ProviderModels(ProviderModelsResponse {
            ttl_secs: 600,
            updated_at: 1,
            routes_added: Vec::new(),
            providers: vec![ProviderModelsEntry {
                plugin_id: "provider-anthropic".into(),
                provider_id: "anthropic".into(),
                label: "Anthropic".into(),
                pool: "anthropic".into(),
                status: ProviderModelFetchStatus::Ok,
                models: vec![
                    ProviderModelItem {
                        id: "claude-sonnet-4-6".into(),
                        name: "Claude Sonnet 4.6".into(),
                        enabled: true,
                        ..Default::default()
                    },
                    ProviderModelItem {
                        id: "claude-haiku-4-5".into(),
                        name: "Claude Haiku 4.5".into(),
                        enabled: false,
                        ..Default::default()
                    },
                ],
                ..Default::default()
            }],
        }));
        live.receive(Update::Peers(vec![PeerInfo {
            id: "vm-us-0-5".into(),
            name: "US Node".into(),
            instance_id: None,
            zone: NetworkZone::External,
            env: None,
            inference_url: "http://127.0.0.1:9".into(),
            admin_url: None,
            has_admin_key: false,
            enabled: true,
            health: PeerHealth::Online,
            latency_ms: Some(20),
            last_error: None,
            model_count: 2,
            models: vec![
                FederationModel {
                    id: "kimi-cn/kimi-k2.5".into(),
                    display_name: Some("Kimi K2.5".into()),
                    protocols: vec!["openai_chat".into()],
                    health: "healthy".into(),
                    upstream_summary: None,
                    reasoning_efforts: Vec::new(),
                    default_reasoning_effort: None,
                    limit: None,
                },
                FederationModel {
                    id: "vm-us-0-5/custom".into(),
                    display_name: Some("Same Prefix Peer Model".into()),
                    protocols: vec!["openai_chat".into()],
                    health: "healthy".into(),
                    upstream_summary: None,
                    reasoning_efforts: Vec::new(),
                    default_reasoning_effort: None,
                    limit: None,
                },
            ],
            mcp_tool_count: 0,
            mcp_services: Vec::new(),
            revision: 1,
            proxy: None,
            allow_insecure_http: true,
        }]));
        let mut disabled = std::collections::BTreeSet::new();
        disabled.insert("anthropic/claude-sonnet-4-6".to_string());
        live.receive(Update::RouterConfig(RouterConfigDto {
            disabled_direct_models: disabled,
            ..Default::default()
        }));

        let router = project_router(&live);
        assert_eq!(router.direct_models.len(), 3);
        assert_eq!(router.direct_models[0].id, "anthropic/claude-sonnet-4-6");
        assert_eq!(router.direct_models[0].model, "claude-sonnet-4-6");
        assert!(!router.direct_models[0].enabled);
        assert!(!router.direct_models[0].is_peer);

        assert_eq!(router.direct_models[1].id, "vm-us-0-5/kimi-cn/kimi-k2.5");
        assert_eq!(router.direct_models[1].model, "kimi-cn/kimi-k2.5");
        assert_eq!(
            router.direct_models[1].peer_id.as_deref(),
            Some("vm-us-0-5")
        );
        assert_eq!(router.direct_models[1].name, "Kimi K2.5");
        assert!(router.direct_models[1].enabled);
        assert!(router.direct_models[1].is_peer);

        assert_eq!(router.direct_models[2].id, "vm-us-0-5/vm-us-0-5/custom");
        assert_eq!(router.direct_models[2].model, "vm-us-0-5/custom");
        assert_eq!(
            router.direct_models[2].peer_id.as_deref(),
            Some("vm-us-0-5")
        );
        assert!(router.direct_models[2].is_peer);
    }
}
