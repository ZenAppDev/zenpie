//! Tray live-snapshot hydration, gateway admin IPC/HTTP probing, and local daemon helpers.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde::Deserialize;
use zenpie_agent::{LocalHost, LocalState};
use zenpie_api::{
    McpServerInfo, ModelPolicyDto, ProviderQuotaResponse, ProviderQuotaStatus, RouterConfigDto,
    Status as GatewayStatus,
};
use zenpie_client::AdminClient;
use zenpie_x::dirs::Dirs;
use zenpie_x::ipc::Endpoint;

use crate::agent_sync::load_agent_sync_policies;
use crate::daemonctl::{ADMIN_KEY_FILE, DaemonCtl};

use super::{TrayAgentItem, TrayMcpItem, TrayQuotaItem, TrayStore, aggregate_today_usage};

#[derive(Debug, Deserialize)]
struct StoredAdminKey {
    secret: String,
}

pub(super) fn strip_http_scheme(url: &str) -> String {
    url.trim_start_matches("http://")
        .trim_start_matches("https://")
        .to_string()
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
    let lower = model.to_ascii_lowercase();
    if lower.contains("claude") {
        "Anthropic".into()
    } else if lower.contains("gpt")
        || lower.contains("o1")
        || lower.contains("o3")
        || lower.contains("codex")
    {
        "OpenAI".into()
    } else if lower.contains("gemini") {
        "Google".into()
    } else if lower.contains("deepseek") {
        "DeepSeek".into()
    } else {
        "本地路由".into()
    }
}

fn pretty_provider_name(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "anthropic" => "Anthropic".into(),
        "openai" => "OpenAI".into(),
        "google" | "gemini" => "Google".into(),
        "deepseek" => "DeepSeek".into(),
        "openrouter" => "OpenRouter".into(),
        "github-copilot" | "copilot" => "Copilot".into(),
        "ollama" => "Ollama".into(),
        "" => "本地路由".into(),
        other => other.to_string(),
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
        .unwrap_or_else(|| "默认路由".into());
    let global_context_cap = model_policy.and_then(|mp| mp.global_max_context_tokens);

    let Some(host) = host else {
        return Vec::new();
    };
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
        let agent_id = p.id.strip_prefix("agent-").unwrap_or(&p.id).to_string();
        let context_cap =
            model_policy.and_then(|mp| mp.per_agent_max_context_tokens.get(&agent_id).copied());
        rows.push(TrayAgentItem {
            id: p.id,
            agent_id,
            name: p.name,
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

fn build_mcp_items(servers: Vec<McpServerInfo>) -> Vec<TrayMcpItem> {
    servers
        .into_iter()
        .map(|s| TrayMcpItem {
            label: if s.label.trim().is_empty() {
                s.id.clone()
            } else {
                s.label
            },
            id: s.id,
            url: s.url,
        })
        .collect()
}

fn count_local_skills(dirs: &Dirs) -> usize {
    let skills_dir = dirs.data.join("skills");
    let Ok(entries) = std::fs::read_dir(&skills_dir) else {
        return 0;
    };
    entries
        .flatten()
        .filter(|e| {
            e.file_type().is_ok_and(|ft| ft.is_dir() || ft.is_file())
                && !e.file_name().to_string_lossy().starts_with('.')
        })
        .count()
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

    let traces = admin.requests(None, 400).await.unwrap_or_default();
    let (today_requests, today_tokens, avg_latency_ms) =
        aggregate_today_usage(&traces, zenpie_x::now_unix_ms());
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
    let mcp_servers = if status.mcp_enabled {
        admin
            .mcp_servers()
            .await
            .map(build_mcp_items)
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    let skills_enabled = match host {
        Some(h) if h.has_installed_skills_plugin() => h.active_skills_plugin().is_some(),
        Some(h) => status.skills_enabled || h.skills_enabled(),
        None => status.skills_enabled,
    };
    let skills_count = if skills_enabled {
        count_local_skills(dirs)
    } else {
        0
    };
    let agents = build_agent_items(host, &dirs.config, router.as_ref(), model_policy.as_ref());
    let active_agents = agents.len();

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
