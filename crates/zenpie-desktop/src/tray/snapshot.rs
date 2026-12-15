//! Tray live-snapshot hydration, gateway admin IPC/HTTP probing, and local daemon helpers.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use crate::client::AdminClient;
use serde::Deserialize;
use zenpie_agent::{LocalHost, LocalState};
use zenpie_api::{
    InFlightRequest, McpServerInfo, ModelPolicyDto, PluginInfo, PluginState, ProviderQuotaResponse,
    ProviderQuotaStatus, ReflectedToolInfo, RequestPhase, RequestTrace, RouterConfigDto,
    Status as GatewayStatus,
};
use zenpie_x::dirs::Dirs;
use zenpie_x::ipc::Endpoint;

use crate::agent_sync::load_agent_sync_policies;
use crate::daemonctl::{ADMIN_KEY_FILE, DaemonCtl};
use crate::matrix::{MODULE as MATRIX_MODULE, PEER_PREFIX, active_mcp_capabilities};

use super::{
    TrayAgentItem, TrayInFlightItem, TrayMcpItem, TrayQuotaItem, TrayRequestItem, TrayStore,
    aggregate_today_usage, format_compact_tokens, format_endpoint_url,
};

#[derive(Debug, Deserialize)]
struct StoredAdminKey {
    secret: String,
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
    let val: serde_json::Value = serde_json::from_slice(&raw).ok()?;
    let ok = val.get("ok")?;
    let admin_addr = ok.get("admin_addr")?.as_str()?;
    let inference_addr = ok
        .get("inference_addr")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("127.0.0.1:3625")
        .to_string();
    let key_bytes = std::fs::read(dirs.data.join(ADMIN_KEY_FILE)).ok()?;
    let key: StoredAdminKey = serde_json::from_slice(&key_bytes).ok()?;
    let client = AdminClient::new(format!("http://{admin_addr}"), &key.secret).ok()?;
    Some((client, inference_addr))
}

fn provider_badge_for_model(model: &str, router: Option<&RouterConfigDto>) -> String {
    if let Some(cfg) = router {
        let route_provider = |target: &str| {
            cfg.routes
                .iter()
                .find(|r| r.name == target)
                .and_then(|r| r.candidates.first())
                .and_then(|c| c.provider.as_deref())
        };
        if let Some(prov) =
            route_provider(model).or_else(|| cfg.aliases.get(model).and_then(|t| route_provider(t)))
        {
            return pretty_provider_name(prov);
        }
    }
    if let Some((prefix, _)) = model.split_once('/') {
        return pretty_provider_name(prefix);
    }
    "模型供应商".into()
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
}

impl FileStamp {
    fn of(path: &Path) -> Self {
        match std::fs::metadata(path) {
            Ok(meta) => Self {
                exists: true,
                len: meta.len(),
                modified: meta.modified().ok(),
            },
            Err(_) => Self::default(),
        }
    }
}

/// Lightweight filesystem fingerprint of local `zenpie-agent` state shared between the main
/// window's `LocalHost` and the background tray `SyncWorker`.
///
/// Because `LocalHost` loads `agent-active.json`, `agent-trust-ledger.toml`, and
/// `state/agent-sync-state.json` in `open_with_dirs`, changes to `state_files` by the main window
/// require re-opening `LocalHost`, whereas changes only to `plugins_dir` require `host.refresh()`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) struct LocalAgentDiskStamp {
    pub(super) state_files: [FileStamp; 3],
    pub(super) plugins_dir: FileStamp,
}

pub(super) fn capture_agent_disk_stamp(dirs: &Dirs) -> LocalAgentDiskStamp {
    LocalAgentDiskStamp {
        state_files: [
            FileStamp::of(&dirs.data.join("agent-active.json")),
            FileStamp::of(&dirs.data.join("agent-trust-ledger.toml")),
            FileStamp::of(&dirs.agent_sync_state_path()),
        ],
        plugins_dir: FileStamp::of(&dirs.plugins()),
    }
}

fn load_disk_synced_agent_ids(sync_state_path: &Path) -> BTreeSet<String> {
    let Ok(bytes) = std::fs::read(sync_state_path) else {
        return BTreeSet::new();
    };
    let Ok(val) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
        return BTreeSet::new();
    };
    val.get("agents")
        .and_then(serde_json::Value::as_object)
        .map(|m| m.keys().cloned().collect())
        .unwrap_or_default()
}

fn is_meaningful_agent_slug(raw: &str) -> bool {
    let trimmed = raw.trim();
    !trimmed.is_empty()
        && !matches!(
            trimmed,
            "—" | "-" | "unknown" | "none" | "local" | "本地客户端"
        )
}

fn is_mcp_control_method(raw: &str) -> bool {
    let s = raw.trim();
    matches!(
        s,
        "initialize"
            | "ping"
            | "tools/list"
            | "resources/list"
            | "resources/templates/list"
            | "prompts/list"
            | "roots/list"
            | "logging/setLevel"
            | "completion/complete"
    ) || s.starts_with("notifications/")
}

fn strip_mcp_tool_prefix(raw: &str) -> &str {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed.strip_prefix("tool:")
        && let Some((_, tool)) = rest.split_once("::")
    {
        return tool.trim();
    }
    trimmed
}

fn clean_mcp_tool_name(raw: &str) -> Option<String> {
    let s = strip_mcp_tool_prefix(raw);
    if s.is_empty()
        || matches!(s, "—" | "–" | "-" | "tools/call" | "zenpie_find_tools")
        || is_mcp_control_method(s)
    {
        None
    } else {
        Some(s.to_string())
    }
}

fn is_mcp_noise_inflight(req: &InFlightRequest) -> bool {
    if req.kind != "mcp" {
        return false;
    }
    if req.provider.as_deref().is_some_and(is_mcp_control_method) {
        return true;
    }
    req.active_tool
        .as_deref()
        .and_then(clean_mcp_tool_name)
        .or_else(|| req.model.as_deref().and_then(clean_mcp_tool_name))
        .is_none()
}

fn is_mcp_noise_trace(tr: &RequestTrace) -> bool {
    if tr.kind != "mcp" {
        return false;
    }
    if tr
        .hops
        .last()
        .is_some_and(|h| is_mcp_control_method(&h.target))
    {
        return true;
    }
    let raw = tr.model.as_deref().unwrap_or_default();
    let stripped = strip_mcp_tool_prefix(raw);
    stripped.is_empty()
        || matches!(stripped, "—" | "–" | "-" | "zenpie_find_tools")
        || is_mcp_control_method(stripped)
        || (stripped == "tools/call" && tr.status < 400 && tr.error_summary.is_none())
}

fn clean_traffic_model(raw: Option<&str>) -> Option<String> {
    let m = raw?.trim();
    if m.is_empty() || matches!(m, "—" | "-" | "MCPs") || m.starts_with("tool:") {
        None
    } else {
        Some(m.to_string())
    }
}

/// Collect canonical agent IDs -> latest observed model from live in-flight requests and recent
/// local gateway traces so tools actively sending traffic through ZenPie always appear in the tray.
pub(super) fn collect_traffic_agents(
    traces: &[RequestTrace],
    in_flight: &[InFlightRequest],
) -> BTreeMap<String, Option<String>> {
    let mut seen: BTreeMap<String, Option<String>> = BTreeMap::new();
    for req in in_flight {
        if req.phase.is_terminal() || is_mcp_noise_inflight(req) {
            continue;
        }
        let Some(raw_agent) = req.agent.as_deref().filter(|s| is_meaningful_agent_slug(s)) else {
            continue;
        };
        let key = crate::agent_labels::canonical_agent_key(raw_agent);
        if key.is_empty() {
            continue;
        }
        let model = clean_traffic_model(req.model.as_deref());
        let entry = seen.entry(key).or_insert(None);
        if entry.is_none() && model.is_some() {
            *entry = model;
        }
    }
    for tr in traces {
        if !tr.via.is_empty() || is_mcp_noise_trace(tr) {
            continue;
        }
        let Some(raw_agent) = tr.agent.as_deref().filter(|s| is_meaningful_agent_slug(s)) else {
            continue;
        };
        let key = crate::agent_labels::canonical_agent_key(raw_agent);
        if key.is_empty() {
            continue;
        }
        let model = clean_traffic_model(tr.model.as_deref())
            .or_else(|| clean_traffic_model(tr.actual_model.as_deref()))
            .or_else(|| clean_traffic_model(tr.served_model.as_deref()));
        let entry = seen.entry(key).or_insert(None);
        if entry.is_none() && model.is_some() {
            *entry = model;
        }
    }
    seen
}

#[cfg(test)]
pub(super) fn build_agent_items(
    host: Option<&LocalHost>,
    config_dir: &Path,
    router: Option<&RouterConfigDto>,
    model_policy: Option<&ModelPolicyDto>,
) -> Vec<TrayAgentItem> {
    let dirs = config_dir
        .parent()
        .filter(|p| {
            !p.as_os_str().is_empty()
                && config_dir.file_name().and_then(|n| n.to_str()) == Some("config")
        })
        .map(Dirs::under)
        .unwrap_or_else(|| Dirs::from_data_dir(config_dir));
    build_agent_items_with_traffic(
        host,
        &dirs,
        router,
        model_policy,
        &BTreeMap::new(),
        host.is_none(),
    )
}

pub(super) fn build_agent_items_with_traffic(
    host: Option<&LocalHost>,
    dirs: &Dirs,
    router: Option<&RouterConfigDto>,
    model_policy: Option<&ModelPolicyDto>,
    traffic_agents: &BTreeMap<String, Option<String>>,
    include_disk_synced_when_host_absent: bool,
) -> Vec<TrayAgentItem> {
    let policies = load_agent_sync_policies(&dirs.config);
    let disk_synced = load_disk_synced_agent_ids(&dirs.agent_sync_state_path());
    let default_route = router
        .and_then(|r| r.default_route.clone())
        .or_else(|| router.and_then(|r| r.routes.first().map(|rt| rt.name.clone())))
        .unwrap_or_else(|| "默认模型".into());
    let global_context_cap = model_policy.and_then(|mp| mp.global_max_context_tokens);

    let mut rows: Vec<TrayAgentItem> = Vec::new();
    let mut included_agent_ids: BTreeSet<String> = BTreeSet::new();

    if let Some(host) = host {
        crate::agent_labels::sync_from_local_host(host);
        let states = host.agent_sync_states();
        let detections = host.detect_agents();
        for p in host.plugins() {
            if !p.slots.iter().any(|s| s == "agent") {
                continue;
            }
            let agent_id = crate::agent_labels::canonical_agent_key(&p.id);
            let detected = detections.get(&p.id).is_some_and(|(found, _)| *found);
            let synced_record = states.contains_key(&p.id) || disk_synced.contains(&p.id);
            let seen_in_traffic = !agent_id.is_empty() && traffic_agents.contains_key(&agent_id);
            let eligible = (p.state == LocalState::Active
                && (detected || synced_record || seen_in_traffic))
                || (p.enabled && (synced_record || seen_in_traffic));
            if !eligible {
                continue;
            }
            let policy = policies.get(&p.id).cloned().unwrap_or_default();
            let traffic_model = traffic_agents.get(&agent_id).cloned().flatten();
            let active_model = policy
                .default_model
                .clone()
                .filter(|m| !m.trim().is_empty())
                .or(traffic_model)
                .unwrap_or_else(|| default_route.clone());
            let provider_badge = provider_badge_for_model(&active_model, router);
            let synced = synced_record || seen_in_traffic;
            let mode_label = if synced_record {
                policy.mode.label().into()
            } else if seen_in_traffic {
                "已接入流量".into()
            } else {
                policy.mode.label().into()
            };
            let display_name =
                crate::agent_labels::resolve_agent_label_with_fallback(&p.id, &p.name);
            let context_cap =
                model_policy.and_then(|mp| mp.per_agent_max_context_tokens.get(&agent_id).copied());
            included_agent_ids.insert(agent_id.clone());
            rows.push(TrayAgentItem {
                id: p.id,
                agent_id,
                name: display_name,
                active_model,
                provider_badge,
                synced,
                mode_label,
                context_cap,
                global_context_cap,
            });
        }
    }

    // Surface tools actively sending traffic through ZenPie (even if `agent-*` plugin is not yet
    // installed or `LocalHost` is unavailable) so active users never see an empty AI Tools tab.
    let mut fallback_ids: Vec<(String, Option<String>, bool)> = traffic_agents
        .iter()
        .map(|(aid, m)| (aid.clone(), m.clone(), true))
        .collect();
    if include_disk_synced_when_host_absent && host.is_none() {
        for pid in &disk_synced {
            let aid = crate::agent_labels::canonical_agent_key(pid);
            if !aid.is_empty() && !traffic_agents.contains_key(&aid) {
                fallback_ids.push((aid, None, false));
            }
        }
    }

    for (agent_id, traffic_model, from_traffic) in fallback_ids {
        if agent_id.is_empty() || !included_agent_ids.insert(agent_id.clone()) {
            continue;
        }
        let plugin_id = format!("agent-{agent_id}");
        let policy = policies
            .get(&plugin_id)
            .or_else(|| policies.get(&agent_id))
            .cloned()
            .unwrap_or_default();
        let synced_record = disk_synced.contains(&plugin_id) || disk_synced.contains(&agent_id);
        if !from_traffic && !synced_record {
            continue;
        }
        let active_model = policy
            .default_model
            .clone()
            .filter(|m| !m.trim().is_empty())
            .or(traffic_model)
            .unwrap_or_else(|| default_route.clone());
        let provider_badge = provider_badge_for_model(&active_model, router);
        let display_name = crate::agent_labels::read_manifest_ui_label(&dirs.plugins(), &plugin_id)
            .map(|lbl| crate::agent_labels::resolve_agent_label_with_fallback(&plugin_id, &lbl))
            .unwrap_or_else(|| crate::agent_labels::resolve_agent_label(&agent_id));
        let mode_label = if synced_record {
            policy.mode.label().into()
        } else {
            "已接入流量".into()
        };
        let context_cap =
            model_policy.and_then(|mp| mp.per_agent_max_context_tokens.get(&agent_id).copied());
        rows.push(TrayAgentItem {
            id: plugin_id,
            agent_id,
            name: display_name,
            active_model,
            provider_badge,
            synced: true,
            mode_label,
            context_cap,
            global_context_cap,
        });
    }

    rows.sort_by(|a, b| b.synced.cmp(&a.synced).then_with(|| a.name.cmp(&b.name)));
    rows
}

pub(super) fn build_quota_items(resp: &ProviderQuotaResponse) -> Vec<TrayQuotaItem> {
    let mut items = Vec::new();
    for entry in &resp.entries {
        if entry.status != ProviderQuotaStatus::Ok {
            continue;
        }
        let Some(q) = &entry.quota else {
            continue;
        };
        let label = q
            .label
            .clone()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| {
                if entry.label.trim().is_empty() {
                    pretty_provider_name(&entry.provider_id)
                } else {
                    entry.label.clone()
                }
            });
        let primary_win = q.windows.iter().find(|w| !w.aside).or(q.windows.first());
        let used_pct = primary_win.and_then(|w| {
            let ratio_pct = match (w.used, w.limit) {
                (Some(u), Some(l)) if l > 0.0 => Some((u / l) * 100.0),
                _ => None,
            };
            w.usage_percent
                .or(ratio_pct)
                .map(|pct| pct.clamp(0.0, 100.0) as f32)
        });
        let remaining_text = if let Some(pct) = used_pct {
            let rem = (100.0 - pct).clamp(0.0, 100.0).round() as u32;
            format!("剩余 {rem}%")
        } else if let Some(disp) = q.display.clone().filter(|s| !s.trim().is_empty()) {
            disp
        } else if let Some(bal) = q.balance {
            format!("{bal:.2}")
        } else {
            "正常".into()
        };
        let reset_hint = primary_win
            .map(|w| w.name.clone())
            .filter(|s| !s.trim().is_empty())
            .or_else(|| q.tier.clone().filter(|s| !s.trim().is_empty()));
        let healthy = q.healthy.unwrap_or(true) && q.warning.is_none();
        items.push(TrayQuotaItem {
            plugin_id: entry.plugin_id.clone(),
            provider_id: entry.provider_id.clone(),
            label,
            used_pct,
            remaining_text,
            reset_hint,
            healthy,
        });
    }
    items
}

fn active_mcp_hub_id(plugins: &[PluginInfo]) -> Option<String> {
    plugins
        .iter()
        .find(|p| {
            p.enabled
                && matches!(p.state, PluginState::Active { .. })
                && p.slots.iter().any(|s| s.slot == "mcp")
        })
        .map(|p| p.id.clone())
}

/// Build the tray popover's enabled MCP list from the exact same plugin-grouped capability model
/// used by the main window MCP matrix (`crate::matrix::active_mcp_capabilities`).
///
/// Combines active `Slot::Tools` plugins (1 entry per plugin), enabled external MCP servers, and
/// active federated peers while excluding disabled, unassigned, detached-plugin, and removed-peer
/// rows. Never injects demo fixtures into live runtime state.
pub(super) fn build_mcp_items(
    mcp_hub_id: &str,
    mcp_settings: &serde_json::Value,
    servers: &[McpServerInfo],
    peers: &[(String, String)],
    reflected_tools: &[ReflectedToolInfo],
    known_agents: &[String],
    gateway_addr: &str,
) -> Vec<TrayMcpItem> {
    let local_mcp_url = format!("{}/mcp", format_endpoint_url(gateway_addr));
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
            local_mcp_url.clone()
        } else {
            servers
                .iter()
                .find(|s| s.id == cap.id)
                .map(McpServerInfo::endpoint)
                .unwrap_or_else(|| cap.detail.clone())
        };
        TrayMcpItem {
            id: cap.id,
            label: cap.label,
            url,
        }
    })
    .collect()
}

fn count_skills_in_settings_value(val: &serde_json::Value) -> Option<usize> {
    let skills = val.get("skills")?;
    if let Some(arr) = skills.as_array() {
        Some(
            arr.iter()
                .filter(|item| item.get("id").and_then(serde_json::Value::as_str).is_some())
                .count(),
        )
    } else {
        skills.as_object().map(serde_json::Map::len)
    }
}

fn count_skills_from_agent_settings_file(data_dir: &Path) -> Option<usize> {
    let raw = std::fs::read(data_dir.join("agent-settings.json")).ok()?;
    let saved: std::collections::BTreeMap<
        String,
        std::collections::BTreeMap<String, serde_json::Value>,
    > = serde_json::from_slice(&raw).ok()?;
    for mods in saved.values() {
        if let Some(count) = mods.get("default").and_then(count_skills_in_settings_value) {
            return Some(count);
        }
    }
    None
}

fn count_skill_dirs_with_manifest(root: &Path) -> usize {
    let Ok(entries) = std::fs::read_dir(root) else {
        return 0;
    };
    let mut count = 0usize;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if name_str.starts_with('.') {
            continue;
        }
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        if path.join("SKILL.md").is_file() {
            count += 1;
        } else if name_str == "local" {
            // `data/skills/local/` is a container directory; only count actual skill subdirectories
            // that contain a `SKILL.md` file inside it.
            count += count_skill_dirs_with_manifest(&path);
        }
    }
    count
}

pub(super) fn count_local_skills(dirs: &Dirs, host: Option<&LocalHost>) -> usize {
    if let Some(h) = host
        && let Some(plugin_id) = h.active_skills_plugin()
    {
        let settings = h.settings(&plugin_id, "default");
        if let Some(count) = count_skills_in_settings_value(&settings) {
            return count;
        }
        return 0;
    }
    if let Some(count) = count_skills_from_agent_settings_file(&dirs.data) {
        return count;
    }
    count_skill_dirs_with_manifest(&dirs.data.join("skills"))
}

fn format_request_time_hms(started_at_ms: u64) -> String {
    if started_at_ms == 0 {
        return "--:--:--".into();
    }
    let (_, _, _, h, m, s, _) =
        zenpie_x::local_time::civil_local_from_unix_secs(started_at_ms / 1_000);
    format!("{h:02}:{m:02}:{s:02}")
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
    let Some(agent) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return "本地客户端".into();
    };
    let resolved = crate::agent_labels::resolve_agent_label(agent);
    if resolved.is_empty() {
        "本地客户端".into()
    } else {
        resolved
    }
}

pub(super) fn inflight_to_tray_item(req: &InFlightRequest) -> TrayInFlightItem {
    let target = if req.kind == "mcp" {
        req.active_tool
            .as_deref()
            .and_then(clean_mcp_tool_name)
            .or_else(|| req.model.as_deref().and_then(clean_mcp_tool_name))
            .unwrap_or_else(|| "MCPs".into())
    } else {
        req.model
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.rsplit('/').next().unwrap_or(s))
            .unwrap_or("路由中")
            .to_string()
    };
    let phase_label = match req.phase {
        RequestPhase::Routing => "连接中".into(),
        RequestPhase::Thinking => "思考中".into(),
        RequestPhase::ToolCalling => match req
            .active_tool
            .as_deref()
            .map(strip_mcp_tool_prefix)
            .filter(|s| !s.is_empty())
        {
            Some(tool) => format!("工具 · {tool}"),
            None => "调用工具".into(),
        },
        RequestPhase::Answering => match req.output_tokens_est {
            Some(tok) if tok > 0 => format!("回答中 · {} tok", format_compact_tokens(tok)),
            _ => "回答中".into(),
        },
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
            let agent_id = crate::agent_labels::canonical_agent_key(raw_agent);
            if !agent_id.is_empty() && !snap.agents.iter().any(|a| a.agent_id == agent_id) {
                let active_model =
                    clean_traffic_model(req.model.as_deref()).unwrap_or_else(|| "默认模型".into());
                let provider_badge = req
                    .provider
                    .as_deref()
                    .filter(|p| !p.trim().is_empty())
                    .map(pretty_provider_name)
                    .unwrap_or_else(|| provider_badge_for_model(&active_model, None));
                let global_context_cap = snap.agents.first().and_then(|a| a.global_context_cap);
                snap.agents.push(TrayAgentItem {
                    id: format!("agent-{agent_id}"),
                    name: crate::agent_labels::resolve_agent_label(&agent_id),
                    agent_id,
                    active_model,
                    provider_badge,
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

pub(super) fn build_recent_requests(traces: &[RequestTrace], limit: usize) -> Vec<TrayRequestItem> {
    traces
        .iter()
        .filter(|t| t.via.is_empty() && !is_mcp_noise_trace(t))
        .take(limit)
        .map(|t| {
            let target = if t.kind == "mcp" {
                t.model
                    .as_deref()
                    .and_then(clean_mcp_tool_name)
                    .or_else(|| {
                        t.actual_model
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(String::from)
                    })
                    .unwrap_or_else(|| "MCPs".into())
            } else {
                t.model
                    .as_deref()
                    .or(t.actual_model.as_deref())
                    .or(t.served_model.as_deref())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("未命名模型")
                    .to_string()
            };
            let total_tokens = t
                .input_tokens
                .unwrap_or(0)
                .saturating_add(t.output_tokens.unwrap_or(0));
            let tokens_label = if total_tokens > 0 {
                Some(format!("{} Token", format_compact_tokens(total_tokens)))
            } else {
                None
            };
            let tool_call_count: u32 = t
                .tool_calls
                .iter()
                .map(|tc| tc.count)
                .fold(0u32, u32::saturating_add);
            let is_cancelled = t.status == 499;
            let is_error =
                !is_cancelled && (t.status == 0 || t.status >= 400 || t.error_summary.is_some());
            TrayRequestItem {
                request_id: t.request_id.clone(),
                time_label: format_request_time_hms(t.started_at_ms),
                target,
                agent_label: pretty_agent_label(t.agent.as_deref()),
                latency_label: format_latency_compact(t.total_ms),
                status: t.status,
                is_error,
                tokens_label,
                tool_call_count,
            }
        })
        .collect()
}

pub(super) async fn pull_live_snapshot(
    admin: &AdminClient,
    fallback_addr: &str,
    dirs: &Dirs,
    host: Option<&LocalHost>,
    store: &TrayStore,
    notify: &dyn Fn(),
    lightweight_idle: bool,
) -> bool {
    let Ok(status): Result<GatewayStatus, _> = admin.status().await else {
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
        return false;
    };

    if !lightweight_idle && let Some(h) = host {
        crate::agent_labels::refresh_from_local_host_async(h).await;
    }

    let agents_empty_for_idle = lightweight_idle && store.read(|s| s.agents.is_empty());
    let (traces_res, inflight_res, usage_status_res, usage_summary_res) = if lightweight_idle {
        let summary = admin.usage_summary("today").await;
        let need_traces = agents_empty_for_idle || !matches!(&summary, Ok(s) if s.available);
        let traces = if need_traces {
            admin.requests(None, 200).await
        } else {
            Ok(Vec::new())
        };
        (traces, Err(()), Err(()), summary)
    } else {
        let (tr, inf, st, sum) = tokio::join!(
            admin.requests(None, 200),
            admin.inflight_requests(),
            admin.usage_status(),
            admin.usage_summary("today"),
        );
        (tr, inf.map_err(|_| ()), st.map_err(|_| ()), sum)
    };
    let traces = traces_res.unwrap_or_default();
    let (fallback_reqs, fallback_tokens, fallback_latency) =
        aggregate_today_usage(&traces, zenpie_x::now_unix_ms());
    let (today_requests, today_tokens, avg_latency_ms) = match usage_summary_res {
        Ok(ref sum) if sum.available => (
            sum.today_requests,
            sum.input_tokens.saturating_add(sum.output_tokens),
            sum.avg_latency_ms.filter(|&ms| ms > 0),
        ),
        _ => (fallback_reqs, fallback_tokens, fallback_latency),
    };
    let usage_available = usage_status_res.ok().map(|s| s.available);
    let inflight_raw = inflight_res.ok();
    let traffic_agents = collect_traffic_agents(&traces, inflight_raw.as_deref().unwrap_or(&[]));
    let in_flight = inflight_raw.map(|list| {
        list.iter()
            .filter(|r| !r.phase.is_terminal() && !is_mcp_noise_inflight(r))
            .take(8)
            .map(inflight_to_tray_item)
            .collect::<Vec<_>>()
    });
    let recent_requests = if lightweight_idle {
        None
    } else {
        Some(build_recent_requests(&traces, 20))
    };
    drop(traces);

    let gateway_addr = if status.inference_addr.trim().is_empty() {
        fallback_addr.to_string()
    } else {
        status.inference_addr.clone()
    };

    if lightweight_idle {
        let idle_agents = if agents_empty_for_idle && !traffic_agents.is_empty() {
            Some(build_agent_items_with_traffic(
                host,
                dirs,
                None,
                None,
                &traffic_agents,
                true,
            ))
        } else {
            None
        };
        let mut summary_changed = false;
        store.update(|snap| {
            let prev_summary = snap.summary.clone();
            snap.summary.gateway_running = true;
            snap.summary.gateway_addr = gateway_addr;
            snap.summary.today_requests = today_requests;
            snap.summary.today_tokens = today_tokens;
            snap.summary.avg_latency_ms = avg_latency_ms;
            snap.summary.mcp_enabled = status.mcp_enabled;
            if let Some(agents) = idle_agents {
                snap.summary.active_agents = agents.len();
                snap.agents = agents;
                summary_changed = true;
            }
            snap.uptime_secs = status.uptime_secs;
            if !status.version.trim().is_empty() {
                snap.version = status.version.clone();
            }
            snap.last_synced_secs = Some(zenpie_x::now_unix_secs());
            summary_changed |= snap.summary != prev_summary;
        });
        if summary_changed {
            notify();
        }
        return true;
    }

    let (router, model_policy) = tokio::join!(admin.router_config(), admin.model_policy());
    let router = router.ok();
    let model_policy = model_policy.ok();
    let agents = build_agent_items_with_traffic(
        host,
        dirs,
        router.as_ref(),
        model_policy.as_ref(),
        &traffic_agents,
        true,
    );
    let active_agents = agents.len();
    let known_agents: Vec<String> = agents.iter().map(|a| a.agent_id.clone()).collect();

    let mcp_servers = if status.mcp_enabled {
        let (plugins_res, servers_res, tools_res, peers_res) = tokio::join!(
            admin.plugins(),
            admin.mcp_servers(),
            admin.mcp_tools(),
            admin.peers(),
        );
        let hub_id = match plugins_res {
            Ok(plugins) => active_mcp_hub_id(&plugins),
            Err(_) => None,
        };
        if let Some(hub_id) = hub_id {
            let mcp_settings = admin
                .settings(&hub_id, MATRIX_MODULE)
                .await
                .unwrap_or(serde_json::Value::Null);
            let servers = servers_res.unwrap_or_default();
            let reflected_tools = tools_res.map(|r| r.tools).unwrap_or_default();
            let peers: Vec<(String, String)> = peers_res
                .unwrap_or_default()
                .into_iter()
                .map(|p| {
                    let name = if p.name.is_empty() {
                        p.id.clone()
                    } else {
                        p.name
                    };
                    (p.id, name)
                })
                .collect();
            build_mcp_items(
                &hub_id,
                &mcp_settings,
                &servers,
                &peers,
                &reflected_tools,
                &known_agents,
                &gateway_addr,
            )
        } else {
            Vec::new()
        }
    } else {
        Vec::new()
    };
    let skills_enabled = match host {
        Some(h) if h.has_installed_skills_plugin() => h.active_skills_plugin().is_some(),
        Some(h) => status.skills_enabled || h.skills_enabled(),
        None => status.skills_enabled,
    };
    let skills_count = if skills_enabled {
        count_local_skills(dirs, host)
    } else {
        0
    };

    store.update(|snap| {
        snap.summary.gateway_running = true;
        snap.summary.gateway_addr = gateway_addr;
        snap.summary.active_agents = active_agents;
        snap.summary.today_requests = today_requests;
        snap.summary.today_tokens = today_tokens;
        snap.summary.avg_latency_ms = avg_latency_ms;
        snap.summary.mcp_enabled = status.mcp_enabled;
        snap.summary.skills_enabled = skills_enabled;
        snap.uptime_secs = status.uptime_secs;
        if !status.version.trim().is_empty() {
            snap.version = status.version.clone();
        }
        snap.agents = agents;
        snap.mcp_servers = mcp_servers;
        if let Some(live) = in_flight {
            snap.in_flight = live;
        }
        if let Some(avail) = usage_available {
            snap.usage_available = avail;
        }
        if let Some(reqs) = recent_requests {
            snap.recent_requests = reqs;
        }
        snap.skills_count = skills_count;
        snap.last_synced_secs = Some(zenpie_x::now_unix_secs());
    });
    notify();
    true
}

pub(super) fn find_daemon_binary(dirs: &Dirs) -> Option<PathBuf> {
    if let Some(current) = DaemonCtl::current_binary() {
        return Some(current);
    }
    let canonical = crate::win_install::canonical_exe(dirs);
    canonical.is_file().then_some(canonical)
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
    let host = LocalHost::open_for_current_user_dirs(dirs.clone()).ok()?;
    let _ = host.refresh().await;
    Some(Arc::new(host))
}
