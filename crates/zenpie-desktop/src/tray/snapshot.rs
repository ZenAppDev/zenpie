//! Tray live-snapshot hydration, gateway admin IPC/HTTP probing, and local daemon helpers.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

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

pub(super) fn build_agent_items(
    host: Option<&LocalHost>,
    config_dir: &Path,
    router: Option<&RouterConfigDto>,
    model_policy: Option<&ModelPolicyDto>,
) -> Vec<TrayAgentItem> {
    let policies = load_agent_sync_policies(config_dir);
    let default_route = router
        .and_then(|r| r.default_route.clone())
        .or_else(|| router.and_then(|r| r.routes.first().map(|rt| rt.name.clone())))
        .unwrap_or_else(|| "默认模型".into());
    let global_context_cap = model_policy.and_then(|mp| mp.global_max_context_tokens);

    let Some(host) = host else {
        return Vec::new();
    };
    crate::agent_labels::sync_from_local_host(host);
    let states = host.agent_sync_states();
    let detections = host.detect_agents();
    let mut rows = Vec::new();
    for p in host.plugins() {
        if !p.slots.iter().any(|s| s == "agent") {
            continue;
        }
        let detected = detections.get(&p.id).is_some_and(|(found, _)| *found);
        if p.state != LocalState::Active || !detected {
            continue;
        }
        let policy = policies.get(&p.id).cloned().unwrap_or_default();
        let active_model = policy
            .default_model
            .clone()
            .filter(|m| !m.trim().is_empty())
            .unwrap_or_else(|| default_route.clone());
        let provider_badge = provider_badge_for_model(&active_model, router);
        let synced = states.contains_key(&p.id);
        let agent_id = crate::agent_labels::canonical_agent_key(&p.id);
        let display_name = crate::agent_labels::resolve_agent_label_with_fallback(&p.id, &p.name);
        let context_cap =
            model_policy.and_then(|mp| mp.per_agent_max_context_tokens.get(&agent_id).copied());
        rows.push(TrayAgentItem {
            id: p.id,
            agent_id,
            name: display_name,
            active_model,
            provider_badge,
            synced,
            mode_label: policy.mode.label().into(),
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
    let target = req
        .model
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.rsplit('/').next().unwrap_or(s))
        .unwrap_or(if req.kind == "mcp" {
            "MCPs"
        } else {
            "路由中"
        })
        .to_string();
    let phase_label = match req.phase {
        RequestPhase::Routing => "连接中".into(),
        RequestPhase::Thinking => "思考中".into(),
        RequestPhase::ToolCalling => match req.active_tool.as_deref().map(str::trim) {
            Some(tool) if !tool.is_empty() => format!("工具 · {tool}"),
            _ => "调用工具".into(),
        },
        RequestPhase::Answering => match req.output_tokens_est {
            Some(tok) if tok > 0 => format!("回答中 · {} tok", format_compact_tokens(tok)),
            _ => "回答中".into(),
        },
        RequestPhase::Completed => "已完成".into(),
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
    let mut changed = false;
    store.update(|snap| {
        if req.phase.is_terminal() {
            let before = snap.in_flight.len();
            snap.in_flight
                .retain(|item| item.request_id != req.request_id);
            changed = snap.in_flight.len() != before;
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
    });
    changed
}

pub(super) fn build_recent_requests(traces: &[RequestTrace], limit: usize) -> Vec<TrayRequestItem> {
    traces
        .iter()
        .filter(|t| t.via.is_empty())
        .take(limit)
        .map(|t| {
            let target = t
                .model
                .as_deref()
                .or(t.actual_model.as_deref())
                .or(t.served_model.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(if t.kind == "mcp" {
                    "MCPs"
                } else {
                    "未命名模型"
                })
                .to_string();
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
            let is_error = t.status == 0 || t.status >= 400 || t.error_summary.is_some();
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
            if snap.summary.gateway_running || snap.uptime_secs != 0 {
                snap.summary.gateway_running = false;
                snap.uptime_secs = 0;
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

    let (traces_res, inflight_res, usage_status_res, usage_summary_res) = if lightweight_idle {
        let traces = admin.requests(None, 200).await;
        let summary = admin.usage_summary("today").await;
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
    let in_flight = inflight_res.ok().map(|list| {
        list.iter()
            .filter(|r| !r.phase.is_terminal())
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
        let mut summary_changed = false;
        store.update(|snap| {
            let prev_summary = snap.summary.clone();
            snap.summary.gateway_running = true;
            snap.summary.gateway_addr = gateway_addr;
            snap.summary.today_requests = today_requests;
            snap.summary.today_tokens = today_tokens;
            snap.summary.avg_latency_ms = avg_latency_ms;
            snap.summary.mcp_enabled = status.mcp_enabled;
            snap.uptime_secs = status.uptime_secs;
            if !status.version.trim().is_empty() {
                snap.version = status.version.clone();
            }
            snap.last_synced_secs = Some(zenpie_x::now_unix_secs());
            summary_changed = snap.summary != prev_summary;
        });
        if summary_changed {
            notify();
        }
        return true;
    }

    let (router, model_policy) = tokio::join!(admin.router_config(), admin.model_policy());
    let router = router.ok();
    let model_policy = model_policy.ok();
    let agents = build_agent_items(host, &dirs.config, router.as_ref(), model_policy.as_ref());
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
