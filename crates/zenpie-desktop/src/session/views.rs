//! 会话视图快照、运行时状态推送、日志文件聚合与插件 `zenpie-decl 1.1` UI 读取。

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use crate::client::{AdminClient, InstanceConfig, InstanceManager};
use tokio::sync::mpsc::UnboundedSender;
use zenpie_agent::{LocalHost, LocalState};
use zenpie_api::{
    AgentPoliciesDto, AgentRulesDto, AgentSyncPolicyDto, LogFileInfo, ModelPolicyDto, PluginState,
    PluginUiDescribe, ProviderDescriptorInfo, ProviderModelsResponse, StatusView,
};
use zenpie_decl::PageLayout;
use zenpie_x::ota::UpdateState;

use super::models::{
    DetailedModelsQuery, fetch_detailed_models, synthesize_detailed_models_for_router,
};
use super::{LiveAgentRow, LiveOverview, OtaSnapshot, Update};
use crate::federation::{DesktopNodeRecord, DesktopNodeStore, TraceRow, trace_row};
use crate::matrix::{Capability, Matrix, MatrixRow};
use crate::shell::CapabilityPlugin;
use crate::updater::DesktopUpdater;

/// 「用量与日志」最多展示的入口请求数。
const TRACE_ROWS: usize = 60;
/// 最多向受管远程服务器追查调用链的条数。
const TRACE_LINK_LOOKUPS: usize = 20;

fn active_mcp_plugin_id(plugins: &[zenpie_api::PluginInfo]) -> Option<String> {
    plugins
        .iter()
        .find(|p| {
            matches!(p.state, PluginState::Active { .. }) && p.slots.iter().any(|s| s.slot == "mcp")
        })
        .map(|p| p.id.clone())
}

/// Derive known agent IDs dynamically in remote-workspace mode (`local_host.is_none()`)
/// from remote capability matrix targets, agent sync policies, per-agent model policies,
/// and any `agent`-slot plugins reported by the remote server.
pub(super) fn derive_remote_agent_ids(
    rows: &[MatrixRow],
    agent_policies: Option<&AgentPoliciesDto>,
    model_policy: Option<&ModelPolicyDto>,
    plugins: &[zenpie_api::PluginInfo],
) -> Vec<String> {
    let mut ids = BTreeSet::new();
    let mut insert = |raw: &str| {
        let key = crate::agent_labels::canonical_agent_key(raw);
        if !key.is_empty() && key != "direct" {
            ids.insert(key);
        }
    };

    for row in rows {
        if let zenpie_decl::Targets::Specific { agents } = &row.assignment.targets {
            for raw in agents {
                insert(raw);
            }
        }
    }
    if let Some(policies) = agent_policies {
        for plugin_id in policies.policies.keys() {
            insert(plugin_id);
        }
    }
    if let Some(mp) = model_policy {
        for key in mp
            .per_agent_max_context_tokens
            .keys()
            .chain(mp.per_agent_reasoning_effort.keys())
        {
            insert(key);
        }
    }
    for plugin in plugins {
        if plugin.slots.iter().any(|s| s.slot == "agent") {
            insert(&plugin.id);
        }
    }
    ids.into_iter().collect()
}

pub(super) async fn snapshot(
    admin: &AdminClient,
    local_host: Option<&LocalHost>,
    matrix: &Matrix,
) -> Result<Update, String> {
    let gw_plugins = admin.plugins().await.map_err(|e| e.to_string())?;
    let active_mcp_id = active_mcp_plugin_id(&gw_plugins);
    let active_skills_id = if let Some(host) = local_host {
        host.active_skills_plugin()
    } else if let Some(active) = gw_plugins
        .iter()
        .find(|p| {
            matches!(p.state, PluginState::Active { .. })
                && p.slots.iter().any(|s| s.slot == "skills")
        })
        .map(|p| p.id.clone())
    {
        Some(active)
    } else if admin.remote_skills().await.is_ok() {
        Some("skills".to_string())
    } else {
        None
    };
    let mut caps = Vec::new();
    for plugin in &gw_plugins {
        if !matches!(plugin.state, PluginState::Active { .. }) {
            continue;
        }
        let Some(ui) = plugin.ui.as_ref().filter(|ui| ui.nav_slot == "capability") else {
            continue;
        };
        if let Some(slot) = plugin.slots.iter().find(|s| s.cardinality == "exclusive") {
            caps.push(CapabilityPlugin {
                label: ui.label.clone().unwrap_or_else(|| plugin.name.clone()),
                plugin_id: plugin.id.clone(),
                slot: slot.slot.clone(),
                layout: PageLayout::MasterDetail,
            });
        }
    }
    if let Some(mcp_id) = active_mcp_id
        && !caps.iter().any(|c| c.slot == "mcp")
    {
        caps.push(CapabilityPlugin {
            label: "MCPs".into(),
            plugin_id: mcp_id,
            slot: "mcp".into(),
            layout: PageLayout::MasterDetail,
        });
    }
    if let Some(id) = active_skills_id.clone() {
        caps.push(CapabilityPlugin {
            label: "技能库".into(),
            plugin_id: id,
            slot: "skills".into(),
            layout: PageLayout::MasterDetail,
        });
    }
    let mut agents = local_host
        .map(LocalHost::detected_agent_ids)
        .unwrap_or_default();
    let (mut rows, reflected_tools) = matrix
        .rows_and_reflected_tools()
        .await
        .map_err(|e| e.to_string())?;
    if active_skills_id.is_none() {
        rows.retain(|r| r.capability != Capability::Skills);
    }
    if local_host.is_none() && agents.is_empty() {
        let (agent_policies, model_policy) =
            tokio::join!(admin.agent_policies(), admin.model_policy());
        agents = derive_remote_agent_ids(
            &rows,
            agent_policies.ok().as_ref(),
            model_policy.ok().as_ref(),
            &gw_plugins,
        );
    }
    Ok(Update::Snapshot(caps, rows, agents, reflected_tools))
}

pub(super) fn merge_log_files(
    remote: Vec<LogFileInfo>,
    local: Vec<zenpie_x::logging::LogFileEntry>,
) -> Vec<LogFileInfo> {
    let mut by_name: BTreeMap<String, LogFileInfo> = BTreeMap::new();
    for item in remote {
        by_name.insert(item.name.clone(), item);
    }
    for entry in local {
        let info = LogFileInfo {
            name: entry.name.clone(),
            path: entry.path.display().to_string(),
            size_bytes: entry.size_bytes,
            modified_at: entry.modified_at,
        };
        match by_name.get_mut(&entry.name) {
            Some(existing) => {
                if info.modified_at > existing.modified_at
                    || (info.modified_at == existing.modified_at
                        && info.size_bytes > existing.size_bytes)
                {
                    *existing = info;
                }
            }
            None => {
                by_name.insert(entry.name, info);
            }
        }
    }
    let mut out: Vec<LogFileInfo> = by_name.into_values().collect();
    out.sort_by(|a, b| {
        b.modified_at
            .cmp(&a.modified_at)
            .then_with(|| b.name.cmp(&a.name))
    });
    out
}

/// 加载当前工作区的日志文件：本机工作区合并后台服务与桌面端日志，远程工作区只展示远程服务器日志。
pub(super) async fn load_workspace_log_files(
    admin: &AdminClient,
    local_logs_dir: Option<&Path>,
) -> Vec<LogFileInfo> {
    let remote = admin.log_files().await.unwrap_or_default();
    if let Some(logs_dir) = local_logs_dir {
        let dir = logs_dir.to_path_buf();
        let local = tokio::task::spawn_blocking(move || zenpie_x::logging::list_log_files(&dir))
            .await
            .unwrap_or_default();
        merge_log_files(remote, local)
    } else {
        merge_log_files(remote, Vec::new())
    }
}

pub(super) fn list_local_only_log_files(logs_dir: &Path) -> Vec<LogFileInfo> {
    merge_log_files(Vec::new(), zenpie_x::logging::list_log_files(logs_dir))
}

pub(super) fn open_directory_in_explorer(dir: &Path) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("无法创建目录 {}：{e}", dir.display()))?;
    #[cfg(target_os = "windows")]
    let mut cmd = {
        let mut c = std::process::Command::new("explorer.exe");
        c.arg(dir);
        c
    };
    #[cfg(target_os = "macos")]
    let mut cmd = {
        let mut c = std::process::Command::new("open");
        c.arg(dir);
        c
    };
    #[cfg(all(unix, not(target_os = "macos")))]
    let mut cmd = {
        let mut c = std::process::Command::new("xdg-open");
        c.arg(dir);
        c
    };
    cmd.spawn()
        .map(|_| ())
        .map_err(|e| format!("无法打开目录 {}：{e}", dir.display()))
}

pub(super) fn parse_status_view(
    raw: &serde_json::Value,
    fallback: Option<&StatusView>,
) -> Option<StatusView> {
    if let Some(nested) = raw.get("status").filter(|v| v.is_object())
        && let Ok(view) = serde_json::from_value::<StatusView>(nested.clone())
        && (view.summary.is_some() || !view.items.is_empty() || !view.notices.is_empty())
    {
        return Some(view);
    }
    if let Some(obj) = raw.as_object() {
        let looks_like_status = obj.contains_key("summary")
            || obj.contains_key("items")
            || obj.contains_key("notices")
            || obj.contains_key("tone");
        if looks_like_status && let Ok(view) = serde_json::from_value::<StatusView>(raw.clone()) {
            return Some(view);
        }
    }
    fallback.cloned()
}

pub(super) fn build_plugin_action_call(
    action_id: &str,
    payload: serde_json::Value,
) -> serde_json::Value {
    match payload {
        serde_json::Value::Object(mut map) => {
            map.insert(
                "action".into(),
                serde_json::Value::String(action_id.to_string()),
            );
            serde_json::Value::Object(map)
        }
        serde_json::Value::Null => serde_json::json!({ "action": action_id }),
        other => serde_json::json!({ "action": action_id, "payload": other }),
    }
}

pub(super) async fn fetch_plugin_ui(
    admin: &AdminClient,
    local_host: Option<&LocalHost>,
    plugin_id: &str,
) -> (Option<PluginUiDescribe>, Option<StatusView>, Option<String>) {
    let is_local = local_host.is_some_and(|h| h.plugins().iter().any(|p| p.id == plugin_id));
    let describe_res: Result<PluginUiDescribe, String> = if is_local {
        let host = local_host.expect("checked is_local");
        match host
            .ui_call(
                plugin_id,
                "describe",
                serde_json::json!({ "module": "default" }),
            )
            .await
            .map_err(|e| e.to_string())
            .and_then(|v| serde_json::from_value::<PluginUiDescribe>(v).map_err(|e| e.to_string()))
        {
            Ok(d) => Ok(d),
            Err(local_err) => admin
                .plugin_ui_describe(plugin_id, "default")
                .await
                .map_err(|_| local_err),
        }
    } else {
        match admin.plugin_ui_describe(plugin_id, "default").await {
            Ok(d) => Ok(d),
            Err(gw_err) => {
                if let Some(host) = local_host {
                    host.ui_call(
                        plugin_id,
                        "describe",
                        serde_json::json!({ "module": "default" }),
                    )
                    .await
                    .map_err(|_| gw_err.to_string())
                    .and_then(|v| {
                        serde_json::from_value::<PluginUiDescribe>(v).map_err(|e| e.to_string())
                    })
                } else {
                    Err(gw_err.to_string())
                }
            }
        }
    };

    let render_res: Result<serde_json::Value, String> = if is_local {
        let host = local_host.expect("checked is_local");
        match host
            .ui_call(
                plugin_id,
                "render-view",
                serde_json::json!({ "module": "default", "query": {} }),
            )
            .await
        {
            Ok(v) => Ok(v),
            Err(local_err) => admin
                .plugin_ui_render_view(plugin_id, "default", &serde_json::json!({}))
                .await
                .map_err(|_| local_err.to_string()),
        }
    } else {
        match admin
            .plugin_ui_render_view(plugin_id, "default", &serde_json::json!({}))
            .await
        {
            Ok(v) => Ok(v),
            Err(gw_err) => {
                if let Some(host) = local_host {
                    host.ui_call(
                        plugin_id,
                        "render-view",
                        serde_json::json!({ "module": "default", "query": {} }),
                    )
                    .await
                    .map_err(|_| gw_err.to_string())
                } else {
                    Err(gw_err.to_string())
                }
            }
        }
    };

    let (describe, desc_err) = match describe_res {
        Ok(d) => (Some(d), None),
        Err(e) => (None, Some(e)),
    };
    let fallback_status = describe.as_ref().and_then(|d| d.status.as_ref());
    let (status_view, render_err) = match render_res {
        Ok(raw) => (parse_status_view(&raw, fallback_status), None),
        Err(e) => (fallback_status.cloned(), Some(e)),
    };
    let error = if describe.is_none() && status_view.is_none() {
        desc_err.or(render_err)
    } else {
        None
    };
    (describe, status_view, error)
}

async fn join_boxed<'a, T>(
    mut futures: Vec<std::pin::Pin<Box<dyn std::future::Future<Output = T> + Send + 'a>>>,
) -> Vec<T> {
    let mut results: Vec<Option<T>> = (0..futures.len()).map(|_| None).collect();
    std::future::poll_fn(|cx| {
        let mut all_ready = true;
        for (idx, fut) in futures.iter_mut().enumerate() {
            if results[idx].is_none() {
                match fut.as_mut().poll(cx) {
                    std::task::Poll::Ready(val) => results[idx] = Some(val),
                    std::task::Poll::Pending => all_ready = false,
                }
            }
        }
        if all_ready {
            std::task::Poll::Ready(std::mem::take(&mut results).into_iter().flatten().collect())
        } else {
            std::task::Poll::Pending
        }
    })
    .await
}

pub(super) async fn live_agent_rows(
    host: &LocalHost,
    config_dir: &Path,
    data_dir: &Path,
) -> Vec<LiveAgentRow> {
    crate::agent_labels::sync_from_local_host(host);
    let states = host.agent_sync_states();
    let detections = host.detect_agents();
    let policies = crate::agent_sync::load_agent_sync_policies(config_dir);
    let plugins_dir = data_dir.join("plugins");
    let agent_plugins: Vec<_> = host
        .plugins()
        .into_iter()
        .filter(|p| p.slots.iter().any(|s| s == "agent"))
        .collect();
    let detect_futures: Vec<_> = agent_plugins
        .iter()
        .filter(|p| p.state == LocalState::Active)
        .map(|p| {
            let pid = p.id.clone();
            Box::pin(async move {
                let res = host.call_agent(&pid, "detect", serde_json::json!({})).await;
                let mcps = res
                    .ok()
                    .and_then(|v| crate::agent_sync::parse_detect_private_mcp_servers(&v));
                (pid, mcps)
            })
                as std::pin::Pin<
                    Box<
                        dyn std::future::Future<Output = (String, Option<Vec<String>>)> + Send + '_,
                    >,
                >
        })
        .collect();
    let detect_mcps: BTreeMap<String, Vec<String>> = join_boxed(detect_futures)
        .await
        .into_iter()
        .filter_map(|(pid, mcps)| mcps.map(|list| (pid, list)))
        .collect();

    let rows: Vec<LiveAgentRow> = agent_plugins
        .into_iter()
        .map(|p| {
            let (detected, binary_path) = detections.get(&p.id).cloned().unwrap_or((false, None));
            let last_snapshot = states.get(&p.id).map(|s| s.last_snapshot_id.clone());
            let rules_support = crate::agent_sync::rules_support_from_manifest(&plugins_dir, &p.id);
            let private_state = crate::agent_sync::inspect_agent_private_state_with_detect(
                &plugins_dir,
                &p.id,
                detect_mcps.get(&p.id).map(Vec::as_slice),
            );
            let policy = policies.get(&p.id).cloned().unwrap_or_default();
            LiveAgentRow {
                plugin_id: p.id,
                name: p.name,
                version: p.version,
                active: p.state == LocalState::Active,
                detected,
                binary_path,
                last_snapshot,
                rules_support,
                private_state,
                policy,
            }
        })
        .collect();
    crate::agent_labels::sync_from_live_agent_rows(&rows);
    rows
}

pub(super) fn push_global_rules(config_dir: &Path, tx: &UnboundedSender<Update>) {
    if let Ok(snap) = crate::agent_sync::load_global_rules_snapshot(config_dir) {
        let _ = tx.send(Update::GlobalRules(snap));
    }
}

pub(super) fn rules_snapshot_from_dto(
    dto: AgentRulesDto,
) -> crate::agent_sync::GlobalRulesSnapshot {
    let bytes = dto.content.len();
    crate::agent_sync::GlobalRulesSnapshot {
        path: PathBuf::from("~/.zenpie/config/AGENTS.md"),
        exists: dto.exists,
        content: dto.content,
        bytes,
    }
}

pub(super) fn policy_from_dto(dto: &AgentSyncPolicyDto) -> crate::agent_sync::AgentSyncPolicy {
    let mode = match dto.mode.trim().to_ascii_lowercase().as_str() {
        "private" => crate::agent_sync::AgentOwnershipMode::Private,
        "full_takeover" => crate::agent_sync::AgentOwnershipMode::FullTakeover,
        _ => crate::agent_sync::AgentOwnershipMode::Merge,
    };
    crate::agent_sync::AgentSyncPolicy {
        mode,
        sync_models: dto.sync_models,
        sync_mcp: dto.sync_mcp,
        sync_skills: dto.sync_skills,
        sync_rules: dto.sync_rules,
        default_model: dto.default_model.clone(),
        reasoning_effort: dto.reasoning_effort.clone(),
    }
}

pub(super) fn policy_to_dto(policy: &crate::agent_sync::AgentSyncPolicy) -> AgentSyncPolicyDto {
    AgentSyncPolicyDto {
        mode: policy.mode.as_plan_str().to_string(),
        sync_models: policy.sync_models,
        sync_mcp: policy.sync_mcp,
        sync_skills: policy.sync_skills,
        sync_rules: policy.sync_rules,
        default_model: policy.default_model.clone(),
        reasoning_effort: policy.reasoning_effort.clone(),
    }
}

pub(super) async fn push_remote_global_rules(admin: &AdminClient, tx: &UnboundedSender<Update>) {
    if let Ok(dto) = admin.agent_rules().await {
        let _ = tx.send(Update::GlobalRules(rules_snapshot_from_dto(dto)));
    }
}

pub(super) async fn remote_agent_rows(
    admin: &AdminClient,
    host: &LocalHost,
    data_dir: &Path,
) -> Vec<LiveAgentRow> {
    crate::agent_labels::refresh_from_local_host_async(host).await;
    let policies_dto: AgentPoliciesDto = admin.agent_policies().await.unwrap_or_default();
    let plugins_dir = data_dir.join("plugins");
    let mut rows = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    for p in host
        .plugins()
        .into_iter()
        .filter(|p| p.slots.iter().any(|s| s == "agent"))
    {
        seen.insert(p.id.clone());
        let policy = policies_dto
            .policies
            .get(&p.id)
            .map(policy_from_dto)
            .unwrap_or_default();
        rows.push(LiveAgentRow {
            rules_support: crate::agent_sync::rules_support_from_manifest(&plugins_dir, &p.id),
            private_state: crate::agent_sync::AgentPrivateState::default(),
            plugin_id: p.id,
            name: p.name,
            version: p.version,
            active: p.state == LocalState::Active,
            detected: p.state == LocalState::Active,
            binary_path: None,
            last_snapshot: None,
            policy,
        });
    }
    for (plugin_id, dto) in &policies_dto.policies {
        if seen.insert(plugin_id.clone()) {
            rows.push(LiveAgentRow {
                plugin_id: plugin_id.clone(),
                name: plugin_id.clone(),
                version: String::new(),
                active: true,
                detected: true,
                binary_path: None,
                last_snapshot: None,
                rules_support: crate::agent_sync::rules_support_from_manifest(
                    &plugins_dir,
                    plugin_id,
                ),
                private_state: crate::agent_sync::AgentPrivateState::default(),
                policy: policy_from_dto(dto),
            });
        }
    }
    crate::agent_labels::sync_from_live_agent_rows(&rows);
    rows
}

pub(super) fn ota_snapshot(updater: &DesktopUpdater) -> OtaSnapshot {
    OtaSnapshot {
        prefs: updater.prefs().clone(),
        state: updater.state().clone(),
        topbar_hint: updater.topbar_hint(),
        auto_disabled: DesktopUpdater::auto_disabled(),
    }
}

pub(super) fn session_autostart_config(exe: &Path) -> zenpie_x::autostart::AutostartConfig {
    crate::win_install::autostart_desktop_config(exe)
}

pub(super) fn manual_ota_check_feedback(
    state: &UpdateState,
    auto_downloading: bool,
) -> Option<Update> {
    match state {
        UpdateState::UpToDate => Some(Update::Notice(format!(
            "当前已是最新版本 v{}",
            env!("CARGO_PKG_VERSION")
        ))),
        UpdateState::Available(offer) => {
            let label = if offer.is_prerelease {
                "预发布版本"
            } else {
                "新版本"
            };
            Some(Update::Notice(if auto_downloading {
                format!("发现{label} v{}，正在后台自动下载…", offer.version)
            } else {
                format!("发现{label} v{}，可前往设置页下载更新", offer.version)
            }))
        }
        UpdateState::Failed(err) => Some(Update::Error(format!("检查更新失败：{err}"))),
        UpdateState::Ready(prep) => Some(Update::Notice(format!(
            "更新包 v{} 已校验就绪，点击「立即重启更新」应用",
            prep.version
        ))),
        UpdateState::Downloading { version } => {
            Some(Update::Notice(format!("正在下载并校验更新 v{version}…")))
        }
        UpdateState::Idle | UpdateState::Checking => None,
    }
}

pub(super) async fn load_managed_nodes(data_dir: PathBuf) -> Vec<DesktopNodeRecord> {
    tokio::task::spawn_blocking(move || {
        DesktopNodeStore::in_data_dir(data_dir)
            .load()
            .unwrap_or_default()
    })
    .await
    .unwrap_or_default()
}

pub(super) async fn federated_traces(
    admin: &AdminClient,
    nodes: &[DesktopNodeRecord],
) -> Vec<TraceRow> {
    let entries: Vec<_> = admin
        .requests(None, TRACE_ROWS * 2)
        .await
        .unwrap_or_default()
        .into_iter()
        .filter(|t| t.via.is_empty())
        .take(TRACE_ROWS)
        .collect();
    let mut remotes = InstanceManager::new();
    for n in nodes {
        let (Some(url), Some(key)) = (&n.admin_url, &n.admin_key) else {
            continue;
        };
        if let Ok(client) = AdminClient::new(url.clone(), key.clone()) {
            remotes.register_managed(
                InstanceConfig {
                    id: n.id.clone(),
                    name: n.name.clone(),
                    zone: n.zone,
                    env: n.env.clone(),
                    inference_url: n.inference_url.clone(),
                    admin_url: n.admin_url.clone(),
                    is_local: false,
                },
                client,
            );
        }
    }
    let mut lookups = 0;
    let mut rows = Vec::with_capacity(entries.len());
    for e in &entries {
        let forwarded = e
            .hops
            .iter()
            .any(|h| h.target == "peer" && h.status.is_some());
        let linked = if forwarded && !nodes.is_empty() && lookups < TRACE_LINK_LOOKUPS {
            lookups += 1;
            remotes.trace_request(&e.request_id).await
        } else {
            Vec::new()
        };
        rows.push(trace_row(e, &linked));
    }
    rows
}

pub(super) async fn push_traces(
    admin: &AdminClient,
    nodes: &[DesktopNodeRecord],
    tx: &UnboundedSender<Update>,
) {
    let _ = tx.send(Update::Traces(federated_traces(admin, nodes).await));
}

fn build_live_overview(
    mut status: super::GatewayStatus,
    local_host: Option<&LocalHost>,
    pools: &[zenpie_api::PoolStatus],
) -> LiveOverview {
    status.skills_enabled = match local_host {
        Some(h) => h.active_skills_plugin().is_some(),
        None => true,
    };
    let key_count: usize = pools.iter().map(|p| p.keys.len()).sum();
    let healthy_keys: usize = pools
        .iter()
        .flat_map(|p| &p.keys)
        .filter(|k| k.health == "healthy")
        .count();
    LiveOverview {
        status,
        agent_count: local_host
            .map(|h| h.detected_agent_ids().len())
            .unwrap_or(0),
        pool_count: pools.len(),
        key_count,
        healthy_keys,
    }
}

pub(super) async fn push_runtime_views(
    admin: &AdminClient,
    local_host: Option<&LocalHost>,
    data_dir: &Path,
    tx: &UnboundedSender<Update>,
) {
    let pools = admin.keypools().await.unwrap_or_default();
    let peers = admin.peers().await.unwrap_or_default();
    let logs = admin.logs().await.unwrap_or_default();
    let plugins = admin.plugins().await.unwrap_or_default();
    let mut inference_url: Option<String> = None;
    if let Ok(status) = admin.status().await {
        inference_url = Some(
            if status.inference_addr.starts_with("http://")
                || status.inference_addr.starts_with("https://")
            {
                status.inference_addr.clone()
            } else {
                format!("http://{}", status.inference_addr)
            },
        );
        let _ = tx.send(Update::Overview(build_live_overview(
            status, local_host, &pools,
        )));
    }
    let _ = tx.send(Update::KeyPools(pools));
    let mut custom_instances_pid: Option<String> = None;
    let mut listed_provider_plugins: BTreeSet<String> = BTreeSet::new();
    if let Ok(caps) = admin.provider_capabilities().await {
        for cap in &caps {
            listed_provider_plugins.insert(cap.plugin_id.clone());
        }
        custom_instances_pid = caps
            .iter()
            .find(|c| c.supports_custom_instances)
            .map(|c| c.plugin_id.clone());
        let descriptors: Vec<ProviderDescriptorInfo> = caps
            .iter()
            .cloned()
            .map(ProviderDescriptorInfo::from)
            .collect();
        let _ = tx.send(Update::Providers(descriptors));
        let _ = tx.send(Update::ProviderCapabilities(caps));
    } else if let Ok(providers) = admin.providers().await {
        let _ = tx.send(Update::Providers(providers));
    }
    let provider_models = match admin.provider_models().await {
        Ok(models) => {
            let _ = tx.send(Update::ProviderModels(models.clone()));
            models
        }
        Err(_) => ProviderModelsResponse::default(),
    };
    if let Ok(policy) = admin.web_search_policy().await {
        let _ = tx.send(Update::WebSearchPolicy(policy));
    }
    if let Ok(servers) = admin.mcp_servers().await {
        let _ = tx.send(Update::McpServers(servers));
    }
    if let Ok(reflected) = admin.mcp_tools().await {
        let _ = tx.send(Update::ReflectedTools(reflected.tools));
    }
    let active_mcp = active_mcp_plugin_id(&plugins);
    if let Some(mcp_id) = active_mcp.as_deref() {
        if let Ok(mcp_settings) = admin.settings(mcp_id, "default").await {
            let _ = tx.send(Update::McpSettings(mcp_settings));
        }
    } else {
        let _ = tx.send(Update::McpSettings(serde_json::Value::Null));
    }
    let active_skills = local_host
        .and_then(|h| h.active_skills_plugin())
        .or_else(|| {
            plugins
                .iter()
                .find(|p| {
                    matches!(p.state, PluginState::Active { .. })
                        && p.slots.iter().any(|s| s.slot == "skills")
                })
                .map(|p| p.id.clone())
        });
    let router_cfg_opt = admin.router_config().await.ok();
    if let Some(router_cfg) = &router_cfg_opt {
        let _ = tx.send(Update::RouterConfig(router_cfg.clone()));
    }
    let router_status_opt = admin.router_status().await.ok();
    if let Some(router_status) = &router_status_opt {
        let _ = tx.send(Update::RouterStatus(router_status.clone()));
    }
    let active_router_id = plugins
        .iter()
        .find(|p| {
            matches!(p.state, PluginState::Active { .. })
                && p.slots.iter().any(|s| s.slot == "router")
        })
        .map(|p| p.id.as_str())
        .or_else(|| {
            router_status_opt
                .as_ref()
                .and_then(|rs| rs.plugin_id.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty())
        });
    let router_active = active_router_id.is_some();
    let router_settings = if let Some(active_router) = active_router_id {
        match admin.settings(active_router, "default").await {
            Ok(val) if val.as_object().is_some_and(|o| !o.is_empty()) => val,
            Ok(val) => router_cfg_opt
                .as_ref()
                .and_then(|c| serde_json::to_value(c).ok())
                .unwrap_or(val),
            Err(_) => router_cfg_opt
                .as_ref()
                .and_then(|c| serde_json::to_value(c).ok())
                .unwrap_or(serde_json::Value::Null),
        }
    } else {
        serde_json::Value::Null
    };
    let _ = tx.send(Update::RouterSettings(router_settings.clone()));
    let mut custom_pid = custom_instances_pid.or_else(|| {
        plugins
            .iter()
            .find(|p| {
                matches!(p.state, PluginState::Active { .. })
                    && p.capabilities
                        .get("supports_custom_instances")
                        .and_then(serde_json::Value::as_bool)
                        == Some(true)
            })
            .map(|p| p.id.clone())
    });
    if custom_pid.is_none() {
        for p in plugins.iter().filter(|p| {
            matches!(p.state, PluginState::Active { .. })
                && p.slots.iter().any(|s| s.slot == "provider")
                && !listed_provider_plugins.contains(&p.id)
        }) {
            let (desc, status_view, _) = fetch_plugin_ui(admin, local_host, &p.id).await;
            if let Some(desc) = desc {
                let supports_custom = crate::hub::describe_supports_custom_instances(&desc);
                let _ = tx.send(Update::PluginUiLoaded {
                    plugin_id: p.id.clone(),
                    describe: Some(desc),
                    status_view,
                    error: None,
                });
                if supports_custom {
                    custom_pid = Some(p.id.clone());
                    break;
                }
            }
        }
    }
    if let Some(std_plugin_id) = custom_pid.as_deref()
        && let Ok(std_settings) = admin.settings(std_plugin_id, "default").await
    {
        let _ = tx.send(Update::ProviderStdSettings(std_settings));
    }
    let _ = tx.send(Update::Peers(peers));
    let api_keys = match admin.api_keys().await {
        Ok(keys) => {
            let _ = tx.send(Update::ApiKeys(keys.clone()));
            keys
        }
        Err(_) => Vec::new(),
    };
    if let Ok(keys) = admin.admin_keys().await {
        let _ = tx.send(Update::AdminKeys(keys));
    }
    if let Ok(profiles) = admin.zone_profiles().await {
        let _ = tx.send(Update::ZoneProfiles(profiles));
    }
    let model_policy = match admin.model_policy().await {
        Ok(policy) => {
            let _ = tx.send(Update::ModelPolicy(policy.clone()));
            policy
        }
        Err(_) => ModelPolicyDto::default(),
    };
    let detailed_models = if let Some(inf_url) = inference_url.as_deref() {
        fetch_detailed_models(DetailedModelsQuery {
            admin,
            local_host,
            data_dir,
            inference_url: inf_url,
            api_keys: &api_keys,
            provider_models: &provider_models,
            router_settings: &router_settings,
            model_policy: &model_policy,
            router_active,
        })
        .await
    } else {
        synthesize_detailed_models_for_router(
            &provider_models,
            &router_settings,
            &model_policy,
            router_active,
        )
    };
    let _ = tx.send(Update::DetailedModels(detailed_models));
    if let Ok(net_cfg) = admin.network_config().await {
        let _ = tx.send(Update::NetworkConfig(net_cfg));
    }
    let _ = tx.send(Update::Logs(logs));
    if let Ok(pipeline) = admin.pipeline().await {
        let _ = tx.send(Update::Pipeline(pipeline));
    }
    let protocol_opt = admin.protocol().await.ok();
    if let Some(protocol) = &protocol_opt {
        let _ = tx.send(Update::Protocol(protocol.clone()));
    }
    let active_proto_pid = protocol_opt
        .as_ref()
        .and_then(|p| p.active_plugin.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != "builtin")
        .map(str::to_string);
    let base_url_for_meta = inference_url.as_deref().unwrap_or("http://127.0.0.1:3625");

    let (mcp_meta, skills_meta, proto_meta, custom_presets) = tokio::join!(
        async {
            match active_mcp.as_deref() {
                Some(pid) => super::plugin_ui::fetch_mcp_curated_meta(admin, local_host, pid).await,
                None => Default::default(),
            }
        },
        async {
            match active_skills.as_deref() {
                Some(pid) => {
                    super::plugin_ui::fetch_skills_curated_meta(admin, local_host, pid).await
                }
                None => Default::default(),
            }
        },
        async {
            match active_proto_pid.as_deref() {
                Some(pid) => {
                    super::plugin_ui::fetch_protocol_meta(admin, local_host, pid, base_url_for_meta)
                        .await
                }
                None => (None, None),
            }
        },
        async {
            match custom_pid.as_deref() {
                Some(pid) => {
                    super::plugin_ui::fetch_custom_provider_presets(admin, local_host, pid).await
                }
                None => None,
            }
        }
    );
    let _ = tx.send(Update::McpCuratedMeta {
        plugin_id: active_mcp,
        meta: mcp_meta,
    });
    let _ = tx.send(Update::SkillsCuratedMeta {
        plugin_id: active_skills,
        meta: skills_meta,
    });
    let _ = tx.send(Update::ProtocolMeta {
        plugin_id: active_proto_pid,
        catalog: proto_meta.0,
        snippets: proto_meta.1,
    });
    let _ = tx.send(Update::CustomProviderPresets {
        plugin_id: custom_pid,
        meta: custom_presets,
    });

    if let Ok(stats) = admin.storage_stats().await {
        let _ = tx.send(Update::Storage(stats));
    }
    if let Ok(sync) = admin.sync_status().await {
        let _ = tx.send(Update::Sync(sync));
    }
}

pub(super) async fn push_monitor_views(
    admin: &AdminClient,
    local_host: Option<&LocalHost>,
    nodes: &[DesktopNodeRecord],
    tx: &UnboundedSender<Update>,
) {
    let (pools, logs, status, pipeline, traces) = tokio::join!(
        admin.keypools(),
        admin.logs(),
        admin.status(),
        admin.pipeline(),
        federated_traces(admin, nodes),
    );
    if let Ok(pools) = pools {
        if let Ok(status) = status {
            let _ = tx.send(Update::Overview(build_live_overview(
                status, local_host, &pools,
            )));
        }
        let _ = tx.send(Update::KeyPools(pools));
    }
    if let Ok(logs) = logs {
        let _ = tx.send(Update::Logs(logs));
    }
    let _ = tx.send(Update::Traces(traces));
    if let Ok(pipeline) = pipeline {
        let _ = tx.send(Update::Pipeline(pipeline));
    }
}

pub(super) fn spawn_external_skills_scan(
    host: &std::sync::Arc<LocalHost>,
    tx: &UnboundedSender<Update>,
) {
    let host = std::sync::Arc::clone(host);
    let tx = tx.clone();
    let _ = tx.send(Update::ExternalSkillsLoading(true));
    tokio::spawn(async move {
        let res = tokio::task::spawn_blocking(move || host.scan_external_skills())
            .await
            .map_err(|e| e.to_string())
            .and_then(|r| r.map_err(|e| e.to_string()));
        match res {
            Ok(skills) => {
                let _ = tx.send(Update::ExternalSkills(skills));
            }
            Err(e) => {
                tracing::warn!(error = %e, "scan external global skills failed");
            }
        }
        let _ = tx.send(Update::ExternalSkillsLoading(false));
    });
}
