use std::collections::{BTreeMap, BTreeSet};
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use crate::client::AdminClient;
use serde::Deserialize;
use zenpie_agent::{LocalHost, LocalState};
use zenpie_api::{
    InFlightRequest, McpServerInfo, ModelPolicyDto, PeerInfo, ProviderQuotaResponse,
    ProviderQuotaStatus, ReflectedToolInfo, RequestPhase, RequestTrace, RouterConfigDto,
    Status as GatewayStatus, UsageStatusDto, UsageSummaryDto,
};
use zenpie_x::dirs::Dirs;
use zenpie_x::ipc::Endpoint;

use crate::agent_labels::{
    AgentModelSupport, canonical_agent_key, capabilities_for, read_manifest_ui_label,
    resolve_agent_label, resolve_agent_label_with_fallback, sync_from_local_host,
};
use crate::agent_sync::load_agent_sync_policies;
use crate::daemonctl::{ADMIN_KEY_FILE, DaemonCtl};
use crate::matrix::{PEER_PREFIX, active_mcp_capabilities};
use crate::ui::{
    clean_mcp_tool_name, is_mcp_noise_inflight, is_mcp_noise_request_trace as is_mcp_noise_trace,
    strip_mcp_tool_prefix,
};

use super::{
    TrayAgentItem, TrayInFlightItem, TrayMcpItem, TrayQuotaItem, TrayRequestItem, TrayStore,
    aggregate_today_usage, format_compact_tokens, format_endpoint_url,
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
    let val: serde_json::Value = zenpie_x::json::from_slice(&raw).ok()?;
    let ok = val.get("ok")?;
    let admin_addr = ok.get("admin_addr")?.as_str()?;
    let inference_addr = ok
        .get("inference_addr")
        .and_then(serde_json::Value::as_str)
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

fn pretty_provider_name(raw: &str) -> String {
    let trimmed = raw.trim().strip_prefix("provider-").unwrap_or(raw.trim());
    if trimmed.is_empty() {
        return "模型供应商".into();
    }
    let mut chars = trimmed.chars();
    match chars.next() {
        Some(first) if trimmed.chars().all(|c| !c.is_uppercase()) => {
            format!("{}{}", first.to_uppercase(), chars.as_str())
        }
        _ => trimmed.to_string(),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) struct FileStamp {
    exists: bool,
    len: u64,
    modified: Option<SystemTime>,
    content_hash: Option<u64>,
}

impl FileStamp {
    fn of(path: &Path) -> Self {
        std::fs::metadata(path).map_or_else(
            |_| Self::default(),
            |meta| Self {
                exists: true,
                len: meta.len(),
                modified: meta.modified().ok(),
                content_hash: None,
            },
        )
    }

    fn of_with_content(path: &Path) -> Self {
        let mut stamp = Self::of(path);
        if stamp.exists {
            stamp.content_hash = std::fs::read(path).ok().map(|bytes| {
                let mut h = std::collections::hash_map::DefaultHasher::new();
                bytes.hash(&mut h);
                h.finish()
            });
        }
        stamp
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) struct LocalAgentDiskStamp {
    pub(super) state_files: [FileStamp; 5],
    pub(super) plugins_dir: FileStamp,
}

fn capture_agent_disk_stamp(dirs: &Dirs) -> LocalAgentDiskStamp {
    let plugins_dir = dirs.plugins();
    LocalAgentDiskStamp {
        state_files: [
            FileStamp::of(&dirs.data.join("agent-active.json")),
            FileStamp::of(&dirs.trust_ledger_path()),
            FileStamp::of(&dirs.sync_state_path()),
            FileStamp::of(&dirs.legacy_agent_sync_state_path()),
            FileStamp::of_with_content(&plugins_dir.join(".local-rev")),
        ],
        plugins_dir: FileStamp::of(&plugins_dir),
    }
}

pub(super) async fn capture_agent_disk_stamp_async(dirs: &Dirs) -> LocalAgentDiskStamp {
    let dirs = dirs.clone();
    tokio::task::spawn_blocking(move || capture_agent_disk_stamp(&dirs))
        .await
        .unwrap_or_default()
}

fn load_disk_synced_agent_ids(dirs: &Dirs) -> BTreeSet<String> {
    zenpie_x::sync::SyncState::load_readonly_with_legacy_agents(
        &dirs.sync_state_path(),
        &dirs.legacy_agent_sync_state_path(),
    )
    .agents
    .into_keys()
    .collect()
}

fn is_meaningful_agent_slug(raw: &str) -> bool {
    let t = raw.trim();
    !t.is_empty() && !matches!(t, "—" | "-" | "unknown" | "none" | "local" | "本地客户端")
}

fn read_agent_icon(dirs: &Dirs, plugin_id: &str) -> Option<String> {
    let svg = std::fs::read_to_string(dirs.plugins().join(plugin_id).join("icon.svg")).ok()?;
    zenpie_x::icon::validate_icon_svg(&svg).ok()?;
    Some(svg)
}

fn clean_traffic_model(raw: Option<&str>) -> Option<String> {
    let m = non_empty(raw)?;
    (!matches!(m, "—" | "-" | "MCPs") && !m.starts_with("tool:"))
        .then(|| desktop_model::model_names::display_model_name(m))
}

fn collect_traffic_agents(
    traces: &[RequestTrace],
    in_flight: &[InFlightRequest],
) -> BTreeMap<String, Option<String>> {
    let mut seen = BTreeMap::new();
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

struct AgentBuildCtx<'a> {
    dirs: &'a Dirs,
    default_route: &'a str,
    model_policy: Option<&'a ModelPolicyDto>,
    global_cap: Option<u64>,
}

fn make_agent_row(
    ctx: &AgentBuildCtx<'_>,
    (plugin_id, agent_id, name): (String, String, String),
    policy_model: Option<&str>,
    traffic_model: Option<String>,
    synced: bool,
    mode_label: String,
) -> TrayAgentItem {
    let (active_model, context_cap, global_context_cap) =
        match capabilities_for(&plugin_id).model_support {
            AgentModelSupport::None => (String::new(), None, None),
            AgentModelSupport::Manual => (
                traffic_model
                    .map(|m| desktop_model::model_names::display_model_name(&m))
                    .unwrap_or_else(|| "手动配置".into()),
                None,
                None,
            ),
            AgentModelSupport::Sync => {
                let raw = non_empty(policy_model)
                    .map(str::to_string)
                    .or(traffic_model)
                    .unwrap_or_else(|| ctx.default_route.to_string());
                let cap = ctx
                    .model_policy
                    .and_then(|mp| mp.per_agent_max_context_tokens.get(&agent_id).copied());
                (
                    desktop_model::model_names::display_model_name(&raw),
                    cap,
                    ctx.global_cap,
                )
            }
        };
    TrayAgentItem {
        icon_svg: read_agent_icon(ctx.dirs, &plugin_id),
        id: plugin_id,
        agent_id,
        name,
        active_model,
        synced,
        mode_label,
        context_cap,
        global_context_cap,
    }
}

fn build_agent_items_with_traffic(
    host: Option<&LocalHost>,
    dirs: &Dirs,
    router: Option<&RouterConfigDto>,
    model_policy: Option<&ModelPolicyDto>,
    traffic_agents: &BTreeMap<String, Option<String>>,
) -> Vec<TrayAgentItem> {
    let policies = load_agent_sync_policies(&dirs.config);
    let disk_synced = load_disk_synced_agent_ids(dirs);
    let default_route = router
        .and_then(|r| {
            r.default_route
                .clone()
                .or_else(|| r.routes.first().map(|rt| rt.name.clone()))
        })
        .unwrap_or_else(|| "默认模型".into());
    let ctx = AgentBuildCtx {
        dirs,
        default_route: &default_route,
        model_policy,
        global_cap: model_policy.and_then(|mp| mp.global_max_context_tokens),
    };
    let mut rows = Vec::new();
    let mut included = BTreeSet::new();

    if let Some(host) = host {
        sync_from_local_host(host);
        let states = host.agent_sync_states();
        let detections = host.detect_agents();
        for p in host
            .plugins()
            .into_iter()
            .filter(|p| p.slots.iter().any(|s| s == "agent"))
        {
            let agent_id = canonical_agent_key(&p.id);
            let detected = detections.get(&p.id).is_some_and(|(found, _)| *found);
            let synced_rec = states.contains_key(&p.id) || disk_synced.contains(&p.id);
            let seen = !agent_id.is_empty() && traffic_agents.contains_key(&agent_id);
            if !((p.state == LocalState::Active && (detected || synced_rec || seen))
                || (p.enabled && (synced_rec || seen)))
            {
                continue;
            }
            let policy = policies.get(&p.id).cloned().unwrap_or_default();
            let mode = if !synced_rec && seen {
                "已接入流量"
            } else {
                policy.mode.label()
            }
            .into();
            included.insert(agent_id.clone());
            rows.push(make_agent_row(
                &ctx,
                (
                    p.id.clone(),
                    agent_id.clone(),
                    resolve_agent_label_with_fallback(&p.id, &p.name),
                ),
                policy.default_model.as_deref(),
                traffic_agents.get(&agent_id).cloned().flatten(),
                synced_rec || seen,
                mode,
            ));
        }
    }

    let mut fallback: Vec<(String, Option<String>, bool)> = traffic_agents
        .iter()
        .map(|(a, m)| (a.clone(), m.clone(), true))
        .collect();
    if host.is_none() {
        for pid in &disk_synced {
            let aid = canonical_agent_key(pid);
            if !aid.is_empty() && !traffic_agents.contains_key(&aid) {
                fallback.push((aid, None, false));
            }
        }
    }
    for (agent_id, traffic_model, from_traffic) in fallback {
        if agent_id.is_empty() || !included.insert(agent_id.clone()) {
            continue;
        }
        let plugin_id = format!("agent-{agent_id}");
        let synced_rec = disk_synced.contains(&plugin_id) || disk_synced.contains(&agent_id);
        if !from_traffic && !synced_rec {
            continue;
        }
        let policy = policies
            .get(&plugin_id)
            .or_else(|| policies.get(&agent_id))
            .cloned()
            .unwrap_or_default();
        let name = read_manifest_ui_label(&dirs.plugins(), &plugin_id)
            .map(|lbl| resolve_agent_label_with_fallback(&plugin_id, &lbl))
            .unwrap_or_else(|| resolve_agent_label(&agent_id));
        let mode = if synced_rec {
            policy.mode.label()
        } else {
            "已接入流量"
        }
        .into();
        rows.push(make_agent_row(
            &ctx,
            (plugin_id, agent_id, name),
            policy.default_model.as_deref(),
            traffic_model,
            true,
            mode,
        ));
    }

    rows.sort_by(|a, b| b.synced.cmp(&a.synced).then_with(|| a.name.cmp(&b.name)));
    rows
}

pub(super) async fn build_agent_items_async(
    host: Option<Arc<LocalHost>>,
    dirs: Dirs,
    router: Option<RouterConfigDto>,
    model_policy: Option<ModelPolicyDto>,
    traffic_agents: BTreeMap<String, Option<String>>,
) -> Vec<TrayAgentItem> {
    tokio::task::spawn_blocking(move || {
        build_agent_items_with_traffic(
            host.as_deref(),
            &dirs,
            router.as_ref(),
            model_policy.as_ref(),
            &traffic_agents,
        )
    })
    .await
    .unwrap_or_default()
}

pub(super) fn build_quota_items(resp: &ProviderQuotaResponse) -> Vec<TrayQuotaItem> {
    resp.entries
        .iter()
        .filter(|e| e.status == ProviderQuotaStatus::Ok)
        .filter_map(|entry| {
            let q = entry.quota.as_ref()?;
            let label = non_empty(q.label.as_deref())
                .map(str::to_string)
                .unwrap_or_else(|| {
                    if entry.label.trim().is_empty() {
                        pretty_provider_name(&entry.provider_id)
                    } else {
                        entry.label.clone()
                    }
                });
            let win = q.windows.iter().find(|w| !w.aside).or(q.windows.first());
            let used_pct = win.and_then(|w| {
                w.usage_percent
                    .or_else(|| match (w.used, w.limit) {
                        (Some(u), Some(l)) if l > 0.0 => Some(u / l * 100.0),
                        _ => None,
                    })
                    .map(|pct| pct.clamp(0.0, 100.0) as f32)
            });
            let remaining_text = if let Some(pct) = used_pct {
                format!("剩余 {}%", (100.0 - pct).clamp(0.0, 100.0).round() as u32)
            } else if let Some(disp) = non_empty(q.display.as_deref()) {
                disp.into()
            } else if let Some(bal) = q.balance {
                format!("{bal:.2}")
            } else {
                "正常".into()
            };
            let reset_hint = win
                .and_then(|w| non_empty(Some(&w.name)))
                .or_else(|| non_empty(q.tier.as_deref()))
                .map(str::to_string);
            Some(TrayQuotaItem {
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
    mcp_settings: &serde_json::Value,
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

fn count_skills_in_settings(val: &serde_json::Value) -> Option<usize> {
    let skills = val.get("skills")?;
    skills
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter(|i| i.get("id").and_then(serde_json::Value::as_str).is_some())
                .count()
        })
        .or_else(|| skills.as_object().map(serde_json::Map::len))
}

fn count_skill_dirs(root: &Path) -> usize {
    let Ok(entries) = std::fs::read_dir(root) else {
        return 0;
    };
    entries.flatten().fold(0usize, |acc, entry| {
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        let path = entry.path();
        if name_str.starts_with('.') || !path.is_dir() {
            acc
        } else if path.join("SKILL.md").is_file() {
            acc + 1
        } else if name_str == "local" {
            acc + count_skill_dirs(&path)
        } else {
            acc
        }
    })
}

fn count_local_skills(dirs: &Dirs, host: Option<&LocalHost>) -> usize {
    if let Some(h) = host
        && let Some(pid) = h.active_skills_plugin()
    {
        return count_skills_in_settings(&h.settings(&pid, "default")).unwrap_or(0);
    }
    std::fs::read(dirs.data.join("agent-settings.json"))
        .ok()
        .and_then(|raw| {
            zenpie_x::json::from_slice::<BTreeMap<String, BTreeMap<String, serde_json::Value>>>(
                &raw,
            )
            .ok()
        })
        .and_then(|saved| {
            saved
                .values()
                .find_map(|m| m.get("default").and_then(count_skills_in_settings))
        })
        .unwrap_or_else(|| count_skill_dirs(&dirs.data.join("skills")))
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

fn pretty_agent_label(raw: Option<&str>) -> String {
    non_empty(raw)
        .map(resolve_agent_label)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "本地客户端".into())
}

fn req_target(kind: &str, primary: Option<&str>, fallback: Option<&str>, empty: &str) -> String {
    if kind == "mcp" {
        primary
            .and_then(clean_mcp_tool_name)
            .or_else(|| fallback.and_then(clean_mcp_tool_name))
            .unwrap_or_else(|| "MCPs".into())
    } else {
        non_empty(primary.or(fallback))
            .map(desktop_model::model_names::display_model_name)
            .unwrap_or_else(|| empty.into())
    }
}

fn inflight_to_tray_item(req: &InFlightRequest) -> TrayInFlightItem {
    let target = req_target(
        &req.kind,
        req.active_tool.as_deref(),
        req.model.as_deref(),
        "路由中",
    );
    let phase_label = match req.phase {
        RequestPhase::Routing => "等待响应".into(),
        RequestPhase::Thinking => "思考中".into(),
        RequestPhase::ToolCalling => req
            .active_tool
            .as_deref()
            .map(strip_mcp_tool_prefix)
            .filter(|s| !s.is_empty())
            .map_or_else(|| "调用工具".into(), |t| format!("工具 · {t}")),
        RequestPhase::Answering => req.output_tokens_est.filter(|&tok| tok > 0).map_or_else(
            || "回答中".into(),
            |tok| format!("回答中 · {} tok", format_compact_tokens(tok)),
        ),
        RequestPhase::Completed => "已完成".into(),
        RequestPhase::Cancelled => "已取消".into(),
        RequestPhase::Failed => "失败".into(),
        _ => "处理中".into(),
    };
    TrayInFlightItem {
        request_id: req.request_id.clone(),
        target,
        agent_label: pretty_agent_label(req.agent.as_deref()),
        phase: req.phase,
        phase_label,
        active_tool: req.active_tool.clone(),
        output_tokens_est: req.output_tokens_est,
    }
}

pub(super) fn apply_inflight_phase_event(store: &TrayStore, req: InFlightRequest) -> bool {
    if req.request_id.trim().is_empty() {
        return false;
    }
    let mut changed = false;
    store.update(|snap| {
        if req.phase.is_terminal() {
            let before = snap.in_flight.len();
            snap.in_flight
                .retain(|item| item.request_id != req.request_id);
            changed = snap.in_flight.len() != before;
            return;
        }
        if is_mcp_noise_inflight(&req) {
            return;
        }
        let next = inflight_to_tray_item(&req);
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
                        .unwrap_or_else(|| "默认模型".into()),
                    icon_svg: None,
                    synced: true,
                    mode_label: "已接入流量".into(),
                    context_cap: None,
                    global_context_cap,
                });
                snap.summary.active_agents = snap.agents.len();
                changed = true;
            }
        }
    });
    changed
}

fn build_recent_requests(traces: &[RequestTrace], limit: usize) -> Vec<TrayRequestItem> {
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
                    "未命名模型",
                )
            };
            let tokens = t
                .input_tokens
                .unwrap_or(0)
                .saturating_add(t.output_tokens.unwrap_or(0));
            TrayRequestItem {
                request_id: t.request_id.clone(),
                time_label: crate::ui::usage::format_timestamp_hms(t.started_at_ms)
                    .unwrap_or_else(|| "--:--:--".into()),
                target,
                agent_label: pretty_agent_label(t.agent.as_deref()),
                latency_label: format_latency_compact(t.total_ms),
                status: t.status,
                is_error: t.status != 499
                    && (t.status == 0 || t.status >= 400 || t.error_summary.is_some()),
                tokens_label: (tokens > 0)
                    .then(|| format!("{} Token", format_compact_tokens(tokens))),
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
    usage_summary: &serde_json::Value,
    usage_status: &serde_json::Value,
) -> (u64, u64, Option<u64>, Option<bool>) {
    let summary = zenpie_x::json::from_value::<UsageSummaryDto>(usage_summary.clone()).ok();
    let (reqs, tokens, avg_lat) = match summary {
        Some(sum) if sum.available => (
            sum.today_requests,
            sum.input_tokens.saturating_add(sum.output_tokens),
            sum.avg_latency_ms.filter(|&ms| ms > 0),
        ),
        _ => aggregate_today_usage(traces, zenpie_x::now_unix_ms()),
    };
    let avail = zenpie_x::json::from_value::<UsageStatusDto>(usage_status.clone())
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
    snap: &mut super::TraySnapshot,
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
    store.update(|snap| {
        if snap.summary.gateway_running || snap.uptime_secs != 0 || !snap.in_flight.is_empty() {
            snap.summary.gateway_running = false;
            snap.uptime_secs = 0;
            snap.in_flight.clear();
            changed = true;
        }
    });
    if changed {
        notify();
    }
}

pub(super) async fn pull_live_snapshot(
    admin: &AdminClient,
    fallback_addr: &str,
    dirs: &Dirs,
    host: Option<Arc<LocalHost>>,
    store: &TrayStore,
    notify: &dyn Fn(),
    lightweight_idle: bool,
) -> bool {
    if lightweight_idle {
        let Ok(mon) = admin.workspace_monitor(Some("today"), None).await else {
            mark_gateway_offline(store, notify);
            return false;
        };
        let (today_requests, today_tokens, avg_latency_ms, _) =
            resolve_usage_totals(&mon.traces, &mon.usage_summary, &mon.usage_status);
        let traffic_agents = collect_traffic_agents(&mon.traces, &mon.inflight);
        let idle_agents = if store.read(|s| s.agents.is_empty()) && !traffic_agents.is_empty() {
            Some(build_agent_items_async(host, dirs.clone(), None, None, traffic_agents).await)
        } else {
            None
        };
        let mut changed = false;
        store.update(|snap| {
            let prev = snap.summary.clone();
            apply_status_summary(
                snap,
                &mon.status,
                fallback_addr,
                today_requests,
                today_tokens,
                avg_latency_ms,
            );
            if let Some(agents) = idle_agents {
                snap.summary.active_agents = agents.len();
                snap.agents = agents;
                changed = true;
            }
            changed |= snap.summary != prev;
        });
        if changed {
            notify();
        }
        return true;
    }

    if let Some(h) = host.as_deref() {
        crate::agent_labels::refresh_from_local_host_async(h).await;
    }
    let Ok(boot) = admin.workspace_bootstrap(Some("today"), None).await else {
        mark_gateway_offline(store, notify);
        return false;
    };
    let (today_requests, today_tokens, avg_latency_ms, usage_available) =
        resolve_usage_totals(&boot.traces, &boot.usage_summary, &boot.usage_status);
    let traffic_agents = collect_traffic_agents(&boot.traces, &boot.inflight);
    let in_flight: Vec<TrayInFlightItem> = boot
        .inflight
        .iter()
        .filter(|r| !r.phase.is_terminal() && !is_mcp_noise_inflight(r))
        .take(8)
        .map(inflight_to_tray_item)
        .collect();
    let recent_requests = build_recent_requests(&boot.traces, 20);
    let agents = build_agent_items_async(
        host.clone(),
        dirs.clone(),
        Some(boot.router_config),
        Some(boot.model_policy),
        traffic_agents,
    )
    .await;
    let known_agents: Vec<String> = agents.iter().map(|a| a.agent_id.clone()).collect();
    let gateway_addr = resolve_gateway_addr(&boot.status, fallback_addr);
    let mcp_servers = if boot.status.mcp_enabled {
        desktop_model::session::active_mcp_plugin_id(&boot.plugins)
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
    let skills_enabled = match host.as_deref() {
        Some(h) if h.has_installed_skills_plugin() => h.active_skills_plugin().is_some(),
        Some(h) => boot.status.skills_enabled || h.skills_enabled(),
        None => boot.status.skills_enabled,
    };
    let skills_count = if skills_enabled {
        let (dirs, host) = (dirs.clone(), host.clone());
        tokio::task::spawn_blocking(move || count_local_skills(&dirs, host.as_deref()))
            .await
            .unwrap_or(0)
    } else {
        0
    };

    store.update(|snap| {
        apply_status_summary(
            snap,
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
    });
    notify();
    true
}

pub(super) fn find_daemon_binary(dirs: &Dirs) -> Option<PathBuf> {
    DaemonCtl::current_binary().or_else(|| {
        let canonical = crate::win_install::canonical_exe(dirs);
        canonical.is_file().then_some(canonical)
    })
}

pub(super) async fn stop_local_daemon_ipc(dirs: &Dirs) -> Result<(), String> {
    crate::daemonctl::stop_running_daemon(
        &dirs.runtime,
        find_daemon_binary(dirs).as_deref(),
        Duration::from_secs(6),
    )
    .await
    .map(|_| ())
    .map_err(|e| format!("停止本地服务失败：{e}"))
}

pub(super) async fn open_local_host_refreshed(dirs: &Dirs) -> Option<Arc<LocalHost>> {
    let dirs = dirs.clone();
    let host =
        tokio::task::spawn_blocking(move || LocalHost::open_for_current_user_dirs(dirs).ok())
            .await
            .ok()??;
    let _ = host.refresh().await;
    Some(Arc::new(host))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    struct TempDirs(PathBuf, Dirs);

    impl TempDirs {
        fn new(prefix: &str) -> Self {
            static SEQ: AtomicU64 = AtomicU64::new(0);
            let n = SEQ.fetch_add(1, Ordering::Relaxed);
            let root = std::env::temp_dir().join(format!(
                "zenpie-tray-snapshot-{prefix}-{}-{n}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&root);
            let dirs = Dirs::under(&root);
            dirs.ensure().expect("ensure dirs");
            Self(root, dirs)
        }
    }

    impl Drop for TempDirs {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn load_disk_synced_agent_ids_is_readonly_across_new_and_legacy_files() {
        let tmp = TempDirs::new("readonly-ids");
        let dirs = &tmp.1;

        let stamp_before = capture_agent_disk_stamp(dirs);
        std::fs::write(
            dirs.legacy_agent_sync_state_path(),
            serde_json::json!({
                "schema_version": 1,
                "agents": {
                    "agent-opencode": { "last_snapshot_id": "snap-legacy", "last_synced_at": 100 }
                }
            })
            .to_string(),
        )
        .expect("write legacy");
        let stamp_after_legacy = capture_agent_disk_stamp(dirs);
        assert_ne!(stamp_before.state_files, stamp_after_legacy.state_files);

        let ids_legacy_only = load_disk_synced_agent_ids(dirs);
        assert!(ids_legacy_only.contains("agent-opencode"));
        assert!(!dirs.sync_state_path().exists());
        assert!(dirs.legacy_agent_sync_state_path().exists());

        std::fs::write(
            dirs.sync_state_path(),
            serde_json::json!({
                "schema_version": 1,
                "agents": {
                    "agent-claude": { "last_snapshot_id": "snap-new", "last_synced_at": 200 }
                }
            })
            .to_string(),
        )
        .expect("write target");

        let ids_both = load_disk_synced_agent_ids(dirs);
        assert!(ids_both.contains("agent-claude"));
        assert!(ids_both.contains("agent-opencode"));
        assert!(dirs.legacy_agent_sync_state_path().exists());
    }
}
