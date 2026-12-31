use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::time::Duration;

use serde::Deserialize;
use zenpie_api::{
    AgentModelSupport, AgentRowDto, InFlightRequest, McpServerInfo, ModelPolicyDto, OtaSnapshotDto,
    PeerInfo, ProviderQuotaResponse, ProviderQuotaStatus, ReflectedToolInfo, RequestPhase,
    RequestTrace, RouterConfigDto, Status as GatewayStatus, UsageStatusDto, UsageSummaryDto,
};
use zenpie_x::dirs::Dirs;
use zenpie_x::ipc::Endpoint;

use super::{
    TrayAgentItem, TrayInFlightItem, TrayMcpItem, TrayQuotaItem, TrayRequestItem, TraySnapshot,
    TrayStore, TrayUpdatePhase, aggregate_today_usage, format_compact_tokens, format_endpoint_url,
    strip_leading_v,
};
use crate::agent_labels::{
    canonical_agent_key, resolve_agent_label, resolve_agent_label_with_fallback,
};
use crate::client::AdminClient;
use crate::daemonctl::{ADMIN_KEY_FILE, DaemonCtl};
use crate::format::format_timestamp_hms;
use crate::i18n::{Locale, TrayKey, tray_fmt, tray_text};
use crate::matrix::{PEER_PREFIX, active_mcp_capabilities};
use crate::state::usage_state::{
    clean_mcp_tool_name, is_mcp_noise_inflight, is_mcp_noise_request_trace as is_mcp_noise_trace,
    strip_mcp_tool_prefix,
};

#[derive(Debug, Deserialize)]
struct StoredAdminKey {
    secret: String,
}

fn non_empty(raw: Option<&str>) -> Option<&str> {
    raw.map(str::trim).filter(|s| !s.is_empty())
}

pub(super) async fn probe_local_admin(dirs: &Dirs) -> Option<(AdminClient, String)> {
    let ep = Endpoint::for_runtime(&dirs.runtime);
    let raw = tokio::time::timeout(
        Duration::from_secs(3),
        zenpie_x::ipc::call(&ep, br#"{"cmd":"status"}"#),
    )
    .await
    .ok()?
    .ok()?;
    let val: zenpie_x::json::Value = zenpie_x::json::from_slice(&raw).ok()?;
    let ok = val.get("ok")?;
    let admin_addr = ok.get("admin_addr")?.as_str()?;
    let inference_addr = ok
        .get("inference_addr")
        .and_then(zenpie_x::json::Value::as_str)
        .unwrap_or("127.0.0.1:3625")
        .to_string();
    let key_path = dirs.data.join(ADMIN_KEY_FILE);
    let key_bytes = tokio::task::spawn_blocking(move || std::fs::read(key_path))
        .await
        .ok()?
        .ok()?;
    let key: StoredAdminKey = zenpie_x::json::from_slice(&key_bytes).ok()?;
    Some((
        AdminClient::new(format!("http://{admin_addr}"), &key.secret).ok()?,
        inference_addr,
    ))
}

fn pretty_provider_name(raw: &str, locale: Locale) -> String {
    let trimmed = raw.trim().strip_prefix("provider-").unwrap_or(raw.trim());
    if trimmed.is_empty() {
        return tray_text(locale, TrayKey::SnapshotProviderFallback).into();
    }
    let mut chars = trimmed.chars();
    match chars.next() {
        Some(first) if trimmed.chars().all(|c| !c.is_uppercase()) => {
            format!("{}{}", first.to_uppercase(), chars.as_str())
        }
        _ => trimmed.to_string(),
    }
}

fn is_meaningful_agent_slug(raw: &str) -> bool {
    let t = raw.trim();
    !t.is_empty()
        && !matches!(t, "—" | "-" | "unknown" | "none" | "local")
        && t != tray_text(Locale::ZhCn, TrayKey::SnapshotLocalClient)
        && !t.eq_ignore_ascii_case(tray_text(Locale::EnUs, TrayKey::SnapshotLocalClient))
}

fn clean_traffic_model(raw: Option<&str>) -> Option<String> {
    let m = non_empty(raw)?;
    (!matches!(m, "—" | "-" | "MCPs") && !m.starts_with("tool:"))
        .then(|| zenpie_api::model_names::display_model_name(m))
}

fn collect_traffic_agents(
    traces: &[RequestTrace],
    in_flight: &[InFlightRequest],
) -> HashMap<String, Option<String>> {
    let mut seen = HashMap::new();
    let mut record = |agent: Option<&str>, model: Option<String>| {
        let Some(raw) = agent.filter(|s| is_meaningful_agent_slug(s)) else {
            return;
        };
        let key = canonical_agent_key(raw);
        if key.is_empty() {
            return;
        }
        let entry = seen.entry(key).or_insert(None);
        if entry.is_none() && model.is_some() {
            *entry = model;
        }
    };
    for req in in_flight
        .iter()
        .filter(|r| !r.phase.is_terminal() && !is_mcp_noise_inflight(r))
    {
        record(
            req.agent.as_deref(),
            clean_traffic_model(req.model.as_deref()),
        );
    }
    for tr in traces
        .iter()
        .filter(|t| t.via.is_empty() && !is_mcp_noise_trace(t))
    {
        let model = clean_traffic_model(tr.model.as_deref())
            .or_else(|| clean_traffic_model(tr.actual_model.as_deref()))
            .or_else(|| clean_traffic_model(tr.served_model.as_deref()));
        record(tr.agent.as_deref(), model);
    }
    seen
}

struct AgentRowMeta<'a> {
    default_route: &'a str,
    model_policy: Option<&'a ModelPolicyDto>,
    global_cap: Option<u64>,
    plugin_id: String,
    agent_id: String,
    name: String,
    icon_svg: Option<String>,
    model_support: AgentModelSupport,
    policy_model: Option<&'a str>,
    traffic_model: Option<String>,
    synced: bool,
    mode_label: String,
}

fn make_agent_row(meta: AgentRowMeta<'_>, locale: Locale) -> TrayAgentItem {
    let AgentRowMeta {
        default_route,
        model_policy,
        global_cap,
        plugin_id,
        agent_id,
        name,
        icon_svg,
        model_support,
        policy_model,
        traffic_model,
        synced,
        mode_label,
    } = meta;
    let (active_model, context_cap, global_context_cap) = match model_support {
        AgentModelSupport::None => (String::new(), None, None),
        AgentModelSupport::Manual => (
            traffic_model
                .map(|m| zenpie_api::model_names::display_model_name(&m))
                .unwrap_or_else(|| tray_text(locale, TrayKey::SnapshotManualConfig).into()),
            None,
            None,
        ),
        AgentModelSupport::Sync => {
            let raw = non_empty(policy_model)
                .map(str::to_string)
                .or(traffic_model)
                .unwrap_or_else(|| default_route.to_string());
            let cap =
                model_policy.and_then(|mp| mp.per_agent_max_context_tokens.get(&agent_id).copied());
            (
                zenpie_api::model_names::display_model_name(&raw),
                cap,
                global_cap,
            )
        }
    };
    TrayAgentItem {
        id: plugin_id,
        agent_id,
        name,
        active_model,
        icon_svg,
        synced,
        mode_label,
        context_cap,
        global_context_cap,
    }
}

fn build_agent_items(
    api_agents: &[AgentRowDto],
    router: Option<&RouterConfigDto>,
    model_policy: Option<&ModelPolicyDto>,
    traffic_agents: &HashMap<String, Option<String>>,
    locale: Locale,
) -> Vec<TrayAgentItem> {
    let default_route = router
        .and_then(|r| {
            r.default_route
                .clone()
                .or_else(|| r.routes.first().map(|rt| rt.name.clone()))
        })
        .unwrap_or_else(|| tray_text(locale, TrayKey::SnapshotDefaultModel).into());
    let global_cap = model_policy.and_then(|mp| mp.global_max_context_tokens);
    let mut rows = Vec::new();
    let mut included = HashSet::new();

    for dto in api_agents {
        let agent_id = canonical_agent_key(&dto.plugin_id);
        let synced_rec = dto.synced || dto.last_snapshot.is_some();
        let seen = !agent_id.is_empty() && traffic_agents.contains_key(&agent_id);
        if !((dto.active && (dto.detected || synced_rec || seen))
            || (dto.detected && (synced_rec || seen)))
        {
            continue;
        }
        let mode = if !synced_rec && seen {
            tray_text(locale, TrayKey::SnapshotTrafficConnected)
        } else {
            dto.policy.mode.label()
        }
        .into();
        let name = resolve_agent_label_with_fallback(&dto.plugin_id, &dto.name);
        included.insert(agent_id.clone());
        rows.push(make_agent_row(
            AgentRowMeta {
                default_route: &default_route,
                model_policy,
                global_cap,
                plugin_id: dto.plugin_id.clone(),
                agent_id: agent_id.clone(),
                name,
                icon_svg: dto.icon_svg.clone(),
                model_support: dto.capabilities.model_support,
                policy_model: dto.policy.default_model.as_deref(),
                traffic_model: traffic_agents.get(&agent_id).cloned().flatten(),
                synced: synced_rec || seen,
                mode_label: mode,
            },
            locale,
        ));
    }

    let mut traffic_ids: Vec<&String> = traffic_agents.keys().collect();
    zenpie_x::sort::sort_by(&mut traffic_ids, |a, b| a.cmp(b));
    for agent_id in traffic_ids {
        if agent_id.is_empty() || !included.insert(agent_id.clone()) {
            continue;
        }
        let plugin_id = format!("agent-{agent_id}");
        let name = resolve_agent_label(agent_id);
        let traffic_model = traffic_agents.get(agent_id).cloned().flatten();
        rows.push(make_agent_row(
            AgentRowMeta {
                default_route: &default_route,
                model_policy,
                global_cap,
                plugin_id,
                agent_id: agent_id.clone(),
                name,
                icon_svg: None,
                model_support: AgentModelSupport::Sync,
                policy_model: None,
                traffic_model,
                synced: true,
                mode_label: tray_text(locale, TrayKey::SnapshotTrafficConnected).into(),
            },
            locale,
        ));
    }

    zenpie_x::sort::sort_by(&mut rows, |a, b| {
        b.synced.cmp(&a.synced).then_with(|| a.name.cmp(&b.name))
    });
    rows
}

pub(super) fn apply_ota_dto(snap: &mut TraySnapshot, dto: &OtaSnapshotDto, locale: Locale) {
    snap.checking_updates = false;
    match dto
        .state
        .get("kind")
        .and_then(zenpie_x::json::Value::as_str)
    {
        Some("checking") => {
            snap.checking_updates = true;
            snap.update_phase = TrayUpdatePhase::Checking;
        }
        Some("available") => {
            let ver = dto
                .state
                .get("offer")
                .and_then(|o| o.get("version"))
                .and_then(zenpie_x::json::Value::as_str)
                .map(str::to_string);
            snap.summary.update_version = ver;
            if !snap.update_phase.is_busy() {
                snap.update_phase = TrayUpdatePhase::Idle;
            }
        }
        Some("downloading") => {
            let version = dto
                .state
                .get("version")
                .and_then(zenpie_x::json::Value::as_str)
                .unwrap_or_default()
                .to_string();
            let percent = dto.download_progress.and_then(|(done, total)| {
                total
                    .filter(|&t| t > 0)
                    .map(|t| ((done.saturating_mul(100)) / t).min(100) as u8)
            });
            snap.checking_updates = true;
            snap.summary.update_version = Some(version.clone());
            snap.update_phase = TrayUpdatePhase::Downloading {
                version: version.clone(),
                percent,
            };
            if let Some(pct) = percent {
                let pct_s = pct.to_string();
                snap.status_notice = Some(tray_fmt(
                    locale,
                    TrayKey::UpdateDownloadingVerify,
                    &[("version", strip_leading_v(&version)), ("percent", &pct_s)],
                ));
            }
        }
        Some("ready") => {
            let version = dto
                .state
                .get("version")
                .and_then(zenpie_x::json::Value::as_str)
                .unwrap_or_default()
                .to_string();
            snap.summary.update_version = Some(version.clone());
            snap.update_phase = TrayUpdatePhase::Ready { version };
        }
        Some("applying") => {
            let version = dto
                .state
                .get("version")
                .and_then(zenpie_x::json::Value::as_str)
                .unwrap_or_default()
                .to_string();
            snap.checking_updates = true;
            snap.summary.update_version = Some(version.clone());
            snap.update_phase = TrayUpdatePhase::Applying { version };
        }
        Some("failed") => {
            let msg = dto
                .state
                .get("message")
                .and_then(zenpie_x::json::Value::as_str)
                .unwrap_or_else(|| tray_text(locale, TrayKey::UpdateFailed))
                .to_string();
            snap.update_phase = TrayUpdatePhase::Failed(msg);
        }
        _ => {
            snap.summary.update_version = None;
            if !matches!(snap.update_phase, TrayUpdatePhase::Applying { .. }) {
                snap.update_phase = TrayUpdatePhase::Idle;
            }
        }
    }
}

pub(super) fn build_quota_items(
    resp: &ProviderQuotaResponse,
    locale: Locale,
) -> Vec<TrayQuotaItem> {
    resp.entries
        .iter()
        .filter(|e| e.status == ProviderQuotaStatus::Ok)
        .filter_map(|entry| {
            let q = entry.quota.as_ref()?;
            let label = non_empty(q.label.as_deref())
                .map(str::to_string)
                .unwrap_or_else(|| {
                    if entry.label.trim().is_empty() {
                        pretty_provider_name(&entry.provider_id, locale)
                    } else {
                        entry.label.clone()
                    }
                });
            let win = q.windows.iter().find(|w| !w.aside).or(q.windows.first());
            let used_pct = win.and_then(|w| {
                w.usage_percent
                    .or(match (w.used, w.limit) {
                        (Some(u), Some(l)) if l > 0.0 => Some(u / l * 100.0),
                        _ => None,
                    })
                    .map(|pct| pct.clamp(0.0, 100.0) as f32)
            });
            let remaining_text = if let Some(pct) = used_pct {
                let rem_s = (100.0 - pct).clamp(0.0, 100.0).round() as u32;
                let rem_str = rem_s.to_string();
                tray_fmt(locale, TrayKey::QuotaRemainingPct, &[("pct", &rem_str)])
            } else if let Some(disp) = non_empty(q.display.as_deref()) {
                disp.into()
            } else if let Some(bal) = q.balance {
                format!("{bal:.2}")
            } else {
                tray_text(locale, TrayKey::QuotaHealthy).into()
            };
            let reset_hint = win
                .and_then(|w| non_empty(Some(&w.name)))
                .or_else(|| non_empty(q.tier.as_deref()))
                .map(str::to_string);
            let node_id = non_empty(entry.node_id.as_deref()).map(str::to_string);
            let node_name = node_id.as_ref().map(|nid| {
                non_empty(entry.node_name.as_deref())
                    .unwrap_or(nid)
                    .to_string()
            });
            Some(TrayQuotaItem {
                node_id,
                node_name,
                plugin_id: entry.plugin_id.clone(),
                provider_id: entry.provider_id.clone(),
                label,
                used_pct,
                remaining_text,
                reset_hint,
                healthy: q.healthy.unwrap_or(true) && q.warning.is_none(),
            })
        })
        .collect()
}

fn build_mcp_items(
    mcp_hub_id: &str,
    mcp_settings: &zenpie_x::json::Value,
    servers: &[McpServerInfo],
    peers: &[PeerInfo],
    reflected_tools: &[ReflectedToolInfo],
    known_agents: &[String],
    gateway_addr: &str,
) -> Vec<TrayMcpItem> {
    let local_url = format!("{}/mcp", format_endpoint_url(gateway_addr));
    active_mcp_capabilities(
        mcp_hub_id,
        mcp_settings,
        servers,
        peers,
        reflected_tools,
        known_agents,
    )
    .into_iter()
    .map(|cap| {
        let url = if cap.is_tool_plugin || cap.id.starts_with(PEER_PREFIX) {
            local_url.clone()
        } else {
            servers
                .iter()
                .find(|s| s.id == cap.id)
                .map(McpServerInfo::endpoint)
                .unwrap_or(cap.detail)
        };
        TrayMcpItem {
            id: cap.id,
            label: cap.label,
            url,
        }
    })
    .collect()
}

fn format_latency_compact(total_ms: u64) -> String {
    if total_ms >= 10_000 {
        format!("{:.0} s", total_ms as f64 / 1_000.0)
    } else if total_ms >= 1_000 {
        format!("{:.1} s", total_ms as f64 / 1_000.0)
    } else {
        format!("{total_ms} ms")
    }
}

fn pretty_agent_label(raw: Option<&str>, locale: Locale) -> String {
    non_empty(raw)
        .map(resolve_agent_label)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| tray_text(locale, TrayKey::SnapshotLocalClient).into())
}

fn req_target(kind: &str, primary: Option<&str>, fallback: Option<&str>, empty: &str) -> String {
    if kind == "mcp" {
        primary
            .and_then(clean_mcp_tool_name)
            .or_else(|| fallback.and_then(clean_mcp_tool_name))
            .unwrap_or_else(|| "MCPs".into())
    } else {
        non_empty(primary.or(fallback))
            .map(zenpie_api::model_names::display_model_name)
            .unwrap_or_else(|| empty.into())
    }
}

fn inflight_to_tray_item(req: &InFlightRequest, locale: Locale) -> TrayInFlightItem {
    let target = req_target(
        &req.kind,
        req.active_tool.as_deref(),
        req.model.as_deref(),
        tray_text(locale, TrayKey::SnapshotRouting),
    );
    let phase_label = match req.phase {
        RequestPhase::Routing => tray_text(locale, TrayKey::SnapshotWaitingResponse).into(),
        RequestPhase::Thinking => tray_text(locale, TrayKey::PhaseThinking).into(),
        RequestPhase::ToolCalling => req
            .active_tool
            .as_deref()
            .map(strip_mcp_tool_prefix)
            .filter(|s| !s.is_empty())
            .map_or_else(
                || tray_text(locale, TrayKey::PhaseTool).into(),
                |t| tray_fmt(locale, TrayKey::PhaseToolWithName, &[("tool", t)]),
            ),
        RequestPhase::Answering => req.output_tokens_est.filter(|&tok| tok > 0).map_or_else(
            || tray_text(locale, TrayKey::PhaseAnswering).into(),
            |tok| {
                let tok_s = format_compact_tokens(tok);
                tray_fmt(locale, TrayKey::PhaseAnsweringTokens, &[("tokens", &tok_s)])
            },
        ),
        RequestPhase::Completed => tray_text(locale, TrayKey::PhaseCompleted).into(),
        RequestPhase::Cancelled => tray_text(locale, TrayKey::PhaseCancelled).into(),
        RequestPhase::Failed => tray_text(locale, TrayKey::PhaseFailedShort).into(),
        _ => tray_text(locale, TrayKey::PhaseProcessing).into(),
    };
    TrayInFlightItem {
        request_id: req.request_id.clone(),
        target,
        agent_label: pretty_agent_label(req.agent.as_deref(), locale),
        phase: req.phase,
        phase_label,
        active_tool: req.active_tool.clone(),
        output_tokens_est: req.output_tokens_est,
    }
}

pub(super) fn apply_inflight_phase_event(
    store: &TrayStore,
    req: InFlightRequest,
    locale: Locale,
) -> bool {
    if req.request_id.trim().is_empty() {
        return false;
    }
    let mut changed = false;
    let mut snap = store.edit();
    if req.phase.is_terminal() {
        let before = snap.in_flight.len();
        snap.in_flight
            .retain(|item| item.request_id != req.request_id);
        changed = snap.in_flight.len() != before;
    } else if !is_mcp_noise_inflight(&req) {
        let next = inflight_to_tray_item(&req, locale);
        if let Some(existing) = snap
            .in_flight
            .iter_mut()
            .find(|item| item.request_id == next.request_id)
        {
            if *existing != next {
                *existing = next;
                changed = true;
            }
        } else {
            snap.in_flight.insert(0, next);
            snap.in_flight.truncate(8);
            changed = true;
        }
        if let Some(raw_agent) = req.agent.as_deref().filter(|s| is_meaningful_agent_slug(s)) {
            let agent_id = canonical_agent_key(raw_agent);
            if !agent_id.is_empty() && !snap.agents.iter().any(|a| a.agent_id == agent_id) {
                let global_context_cap = snap.agents.first().and_then(|a| a.global_context_cap);
                snap.agents.push(TrayAgentItem {
                    id: format!("agent-{agent_id}"),
                    name: resolve_agent_label(&agent_id),
                    agent_id,
                    active_model: clean_traffic_model(req.model.as_deref())
                        .unwrap_or_else(|| tray_text(locale, TrayKey::SnapshotDefaultModel).into()),
                    icon_svg: None,
                    synced: true,
                    mode_label: tray_text(locale, TrayKey::SnapshotTrafficConnected).into(),
                    context_cap: None,
                    global_context_cap,
                });
                snap.summary.active_agents = snap.agents.len();
                changed = true;
            }
        }
    }
    changed
}

fn build_recent_requests(
    traces: &[RequestTrace],
    limit: usize,
    locale: Locale,
) -> Vec<TrayRequestItem> {
    traces
        .iter()
        .filter(|t| t.via.is_empty() && !is_mcp_noise_trace(t))
        .take(limit)
        .map(|t| {
            let target = if t.kind == "mcp" {
                t.model
                    .as_deref()
                    .and_then(clean_mcp_tool_name)
                    .or_else(|| non_empty(t.actual_model.as_deref()).map(String::from))
                    .unwrap_or_else(|| "MCPs".into())
            } else {
                req_target(
                    &t.kind,
                    t.model.as_deref(),
                    t.actual_model.as_deref().or(t.served_model.as_deref()),
                    tray_text(locale, TrayKey::SnapshotUnnamedModel),
                )
            };
            let tokens = t
                .input_tokens
                .unwrap_or(0)
                .saturating_add(t.output_tokens.unwrap_or(0));
            TrayRequestItem {
                request_id: t.request_id.clone(),
                time_label: format_timestamp_hms(t.started_at_ms)
                    .unwrap_or_else(|| "--:--:--".into()),
                target,
                agent_label: pretty_agent_label(t.agent.as_deref(), locale),
                latency_label: format_latency_compact(t.total_ms),
                status: t.status,
                is_error: t.status != 499
                    && (t.status == 0 || t.status >= 400 || t.error_summary.is_some()),
                tokens_label: (tokens > 0).then(|| {
                    let tok_s = format_compact_tokens(tokens);
                    tray_fmt(locale, TrayKey::UsageTokens, &[("tokens", &tok_s)])
                }),
                tool_call_count: t
                    .tool_calls
                    .iter()
                    .fold(0u32, |acc, tc| acc.saturating_add(tc.count)),
            }
        })
        .collect()
}

fn resolve_usage_totals(
    traces: &[RequestTrace],
    usage_summary: zenpie_x::json::Value,
    usage_status: zenpie_x::json::Value,
) -> (u64, u64, Option<u64>, Option<bool>) {
    let summary = zenpie_x::json::from_value::<UsageSummaryDto>(usage_summary).ok();
    let (reqs, tokens, avg_lat) = match summary {
        Some(sum) if sum.available => (
            sum.today_requests,
            sum.input_tokens.saturating_add(sum.output_tokens),
            sum.avg_latency_ms.filter(|&ms| ms > 0),
        ),
        _ => aggregate_today_usage(traces, zenpie_x::now_unix_ms()),
    };
    let avail = zenpie_x::json::from_value::<UsageStatusDto>(usage_status)
        .ok()
        .map(|s| s.available);
    (reqs, tokens, avg_lat, avail)
}

fn resolve_gateway_addr(status: &GatewayStatus, fallback_addr: &str) -> String {
    if status.inference_addr.trim().is_empty() {
        fallback_addr.to_string()
    } else {
        status.inference_addr.clone()
    }
}

fn apply_status_summary(
    snap: &mut TraySnapshot,
    status: &GatewayStatus,
    fallback_addr: &str,
    today_requests: u64,
    today_tokens: u64,
    avg_latency_ms: Option<u64>,
) -> String {
    let addr = resolve_gateway_addr(status, fallback_addr);
    snap.summary.gateway_running = true;
    snap.summary.gateway_addr = addr.clone();
    snap.summary.today_requests = today_requests;
    snap.summary.today_tokens = today_tokens;
    snap.summary.avg_latency_ms = avg_latency_ms;
    snap.summary.mcp_enabled = status.mcp_enabled;
    snap.uptime_secs = status.uptime_secs;
    if !status.version.trim().is_empty() {
        snap.version = status.version.clone();
    }
    snap.last_synced_secs = Some(zenpie_x::now_unix_secs());
    addr
}

fn mark_gateway_offline(store: &TrayStore, notify: &dyn Fn()) {
    let mut changed = false;
    {
        let mut snap = store.edit();
        if snap.summary.gateway_running || snap.uptime_secs != 0 || !snap.in_flight.is_empty() {
            snap.summary.gateway_running = false;
            snap.uptime_secs = 0;
            snap.in_flight.clear();
            changed = true;
        }
    }
    if changed {
        notify();
    }
}

pub(super) async fn pull_live_snapshot(
    admin: &AdminClient,
    fallback_addr: &str,
    store: &TrayStore,
    notify: &dyn Fn(),
    lightweight_idle: bool,
    locale: Locale,
) -> bool {
    if lightweight_idle {
        let Ok(mon) = admin.workspace_monitor(Some("today"), None).await else {
            mark_gateway_offline(store, notify);
            return false;
        };
        let (today_requests, today_tokens, avg_latency_ms, _) =
            resolve_usage_totals(&mon.traces, mon.usage_summary, mon.usage_status);
        let traffic_agents = collect_traffic_agents(&mon.traces, &mon.inflight);
        let idle_agents = if store.read().agents.is_empty()
            && (!mon.agents.is_empty() || !traffic_agents.is_empty())
        {
            Some(build_agent_items(
                &mon.agents,
                None,
                None,
                &traffic_agents,
                locale,
            ))
        } else {
            None
        };
        let mut changed = false;
        {
            let mut snap = store.edit();
            let prev = snap.summary.clone();
            apply_status_summary(
                &mut snap,
                &mon.status,
                fallback_addr,
                today_requests,
                today_tokens,
                avg_latency_ms,
            );
            snap.skills_count = mon.skills_count;
            if let Some(ota) = mon.ota.as_ref() {
                apply_ota_dto(&mut snap, ota, locale);
            }
            if let Some(agents) = idle_agents {
                snap.summary.active_agents = agents.len();
                snap.agents = agents;
                changed = true;
            }
            changed |= snap.summary != prev;
        }
        if changed {
            notify();
        }
        return true;
    }

    let Ok(boot) = admin.workspace_bootstrap(Some("today"), None).await else {
        mark_gateway_offline(store, notify);
        return false;
    };
    if !boot.agent_labels.is_empty() {
        crate::agent_labels::sync_from_api_entries(&boot.agent_labels);
    }
    let (today_requests, today_tokens, avg_latency_ms, usage_available) =
        resolve_usage_totals(&boot.traces, boot.usage_summary, boot.usage_status);
    let traffic_agents = collect_traffic_agents(&boot.traces, &boot.inflight);
    let in_flight: Vec<TrayInFlightItem> = boot
        .inflight
        .iter()
        .filter(|r| !r.phase.is_terminal() && !is_mcp_noise_inflight(r))
        .take(8)
        .map(|req| inflight_to_tray_item(req, locale))
        .collect();
    let recent_requests = build_recent_requests(&boot.traces, 20, locale);
    let agents = build_agent_items(
        &boot.agents,
        Some(&boot.router_config),
        Some(&boot.model_policy),
        &traffic_agents,
        locale,
    );
    let known_agents: Vec<String> = agents.iter().map(|a| a.agent_id.clone()).collect();
    let gateway_addr = resolve_gateway_addr(&boot.status, fallback_addr);
    let mcp_servers = if boot.status.mcp_enabled {
        crate::session::active_mcp_plugin_id(&boot.plugins)
            .map(|hub_id| {
                build_mcp_items(
                    &hub_id,
                    &boot.mcp_settings,
                    &boot.mcp_servers,
                    &boot.peers,
                    &boot.mcp_tools.tools,
                    &known_agents,
                    &gateway_addr,
                )
            })
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    let skills_enabled = boot.status.skills_enabled;
    let skills_count = boot.skills_count;

    {
        let mut snap = store.edit();
        apply_status_summary(
            &mut snap,
            &boot.status,
            fallback_addr,
            today_requests,
            today_tokens,
            avg_latency_ms,
        );
        snap.summary.active_agents = agents.len();
        snap.summary.skills_enabled = skills_enabled;
        snap.agents = agents;
        snap.mcp_servers = mcp_servers;
        snap.in_flight = in_flight;
        if let Some(avail) = usage_available {
            snap.usage_available = avail;
        }
        snap.recent_requests = recent_requests;
        snap.skills_count = skills_count;
        if let Some(ota) = boot.ota.as_ref() {
            apply_ota_dto(&mut snap, ota, locale);
        }
    }
    notify();
    true
}

pub(super) fn find_daemon_binary(dirs: &Dirs) -> Option<PathBuf> {
    DaemonCtl::locate_binary(dirs, None)
}

pub(super) async fn stop_local_daemon_ipc(dirs: &Dirs, locale: Locale) -> Result<(), String> {
    crate::daemonctl::stop_running_daemon(
        &dirs.runtime,
        find_daemon_binary(dirs).as_deref(),
        Duration::from_secs(6),
    )
    .await
    .map(|_| ())
    .map_err(|e| {
        let err_s = e.to_string();
        tray_fmt(
            locale,
            TrayKey::WorkerStopGatewayFailed,
            &[("error", &err_s)],
        )
    })
}
