use std::collections::BTreeMap;
use std::path::Path;

use crate::client::{AdminClient, InstanceConfig, InstanceManager};
use tokio::sync::mpsc::UnboundedSender;
use zenpie_agent::{LocalHost, LocalState};
use zenpie_api::{
    LogFileInfo, McpConfigDto, ModelPolicyDto, PluginState, PluginUiDescribe,
    ProviderDescriptorInfo, ProviderModelsResponse, StatusView,
};
use zenpie_x::ota::UpdateState;

use super::models::{
    BUILTIN_MCP_HUB_ID, DetailedModelsFetchCtx, effective_skills_enabled, fetch_detailed_models,
    synthesize_detailed_models,
};
use super::types::{LiveAgentRow, LiveOverview, OtaSnapshot, Update};
use crate::agent_sync::AgentSyncPolicy;
use crate::federation::{DesktopNodeRecord, DesktopNodeStore, TraceRow, trace_row};
use crate::plugins::PluginCenter;
use crate::updater::DesktopUpdater;

/// Merge gateway `/api/v1/logs/files` with local `zenpie_x::logging::list_log_files` so both
/// `zenpied-runtime*.log` and `zenpie-desktop*.log` are listed without duplicates.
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

pub(super) async fn load_merged_log_files(
    admin: &AdminClient,
    logs_dir: &Path,
) -> Vec<LogFileInfo> {
    let remote = admin.log_files().await.unwrap_or_default();
    let dir = logs_dir.to_path_buf();
    let local = tokio::task::spawn_blocking(move || zenpie_x::logging::list_log_files(&dir))
        .await
        .unwrap_or_default();
    merge_log_files(remote, local)
}

pub(super) fn open_directory_in_explorer(dir: &Path) -> Result<(), String> {
    let _ = std::fs::create_dir_all(dir);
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
    host: &LocalHost,
    plugin_id: &str,
) -> (Option<PluginUiDescribe>, Option<StatusView>, Option<String>) {
    let is_local = host.plugins().iter().any(|p| p.id == plugin_id);
    let describe_res: Result<PluginUiDescribe, String> = if is_local {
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
            Err(gw_err) => host
                .ui_call(
                    plugin_id,
                    "describe",
                    serde_json::json!({ "module": "default" }),
                )
                .await
                .map_err(|_| gw_err.to_string())
                .and_then(|v| {
                    serde_json::from_value::<PluginUiDescribe>(v).map_err(|e| e.to_string())
                }),
        }
    };

    let render_res: Result<serde_json::Value, String> = if is_local {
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
            Err(gw_err) => host
                .ui_call(
                    plugin_id,
                    "render-view",
                    serde_json::json!({ "module": "default", "query": {} }),
                )
                .await
                .map_err(|_| gw_err.to_string()),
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

pub(super) fn live_agent_rows(
    host: &LocalHost,
    config_dir: &Path,
    data_dir: &Path,
) -> Vec<LiveAgentRow> {
    let states = host.agent_sync_states();
    let policies = crate::agent_sync::load_agent_sync_policies(config_dir);
    let plugins_dir = data_dir.join("plugins");
    host.plugins()
        .into_iter()
        .filter(|p| p.slots.iter().any(|s| s == "agent"))
        .map(|p| {
            let last_snapshot = states.get(&p.id).map(|s| s.last_snapshot_id.clone());
            let rules_support = crate::agent_sync::rules_support_from_manifest(&plugins_dir, &p.id);
            let private_state = crate::agent_sync::inspect_agent_private_state(&plugins_dir, &p.id);
            let policy = policies
                .get(&p.id)
                .cloned()
                .unwrap_or_else(AgentSyncPolicy::default_private);
            LiveAgentRow {
                plugin_id: p.id,
                name: p.name,
                version: p.version,
                active: p.state == LocalState::Active,
                last_snapshot,
                rules_support,
                private_state,
                policy,
            }
        })
        .collect()
}

/// 显式探测本机 Agent：对尚未保存策略的新发现 Agent 持久化初始化为 `Private`（不接管）。
pub(super) fn probe_and_init_local_agents(
    host: &LocalHost,
    config_dir: &Path,
    data_dir: &Path,
) -> Vec<LiveAgentRow> {
    let existing_policies = crate::agent_sync::load_agent_sync_policies(config_dir);
    for plugin in host.plugins() {
        if plugin.slots.iter().any(|s| s == "agent") && !existing_policies.contains_key(&plugin.id)
        {
            let _ = crate::agent_sync::save_agent_sync_policy(
                config_dir,
                &plugin.id,
                AgentSyncPolicy::default_private(),
            );
        }
    }
    live_agent_rows(host, config_dir, data_dir)
}

pub(super) fn push_agents_if_probed(
    agents_probed: bool,
    host: &LocalHost,
    config_dir: &Path,
    data_dir: &Path,
    tx: &UnboundedSender<Update>,
) {
    if agents_probed {
        let _ = tx.send(Update::Agents(live_agent_rows(host, config_dir, data_dir)));
    } else {
        let _ = tx.send(Update::Agents(Vec::new()));
    }
}

pub(super) fn push_global_rules(config_dir: &Path, tx: &UnboundedSender<Update>) {
    if let Ok(snap) = crate::agent_sync::load_global_rules_snapshot(config_dir) {
        let _ = tx.send(Update::GlobalRules(snap));
    }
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
                format!(
                    "发现{label} v{}，可在系统抽屉的「更新」中下载",
                    offer.version
                )
            }))
        }
        UpdateState::Failed(err) => Some(Update::Error(format!("检查更新失败：{err}"))),
        UpdateState::Ready(prep) => Some(Update::Notice(format!(
            "更新包 v{} 已校验就绪，点击「重启并应用更新」",
            prep.version
        ))),
        UpdateState::Downloading { version } => {
            Some(Update::Notice(format!("正在下载并校验更新 v{version}…")))
        }
        UpdateState::Idle | UpdateState::Checking => None,
    }
}

/// 跨节点调用链追踪最多展示的入口请求数。
const TRACE_ROWS: usize = 60;
/// 其中最多向受管对端节点追查调用链的条数（每条对每个受管节点一次请求）。
const TRACE_LINK_LOOKUPS: usize = 20;

/// 读取桌面端受管节点清单（管理 Key 可能在系统安全存储里，属阻塞调用，放到阻塞线程池）。
pub(super) async fn load_managed_nodes(
    data_dir: std::path::PathBuf,
) -> Result<Vec<DesktopNodeRecord>, String> {
    tokio::task::spawn_blocking(move || {
        DesktopNodeStore::in_data_dir(data_dir)
            .load()
            .map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

/// 本机入口记录 + 受管对端节点上同 `X-Zenpie-Request-Id` 的记录 → 跨节点调用链（08 规范 §6.2）。
async fn federated_traces(admin: &AdminClient, nodes: &[DesktopNodeRecord]) -> Vec<TraceRow> {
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

pub(super) async fn push_runtime_views(
    admin: &AdminClient,
    host: &LocalHost,
    tx: &UnboundedSender<Update>,
) {
    let pools = admin.keypools().await.unwrap_or_default();
    let peers = admin.peers().await.unwrap_or_default();
    let logs = admin.logs().await.unwrap_or_default();
    let plugins = admin.plugins().await.unwrap_or_default();
    let mut inference_url: Option<String> = None;
    let mut mcp_enabled_flag = false;
    if let Ok(mut status) = admin.status().await {
        mcp_enabled_flag = status.mcp_enabled;
        status.skills_enabled = effective_skills_enabled(status.skills_enabled, host);
        inference_url = Some(
            if status.inference_addr.starts_with("http://")
                || status.inference_addr.starts_with("https://")
            {
                status.inference_addr.clone()
            } else {
                format!("http://{}", status.inference_addr)
            },
        );
        let _ = tx.send(Update::Overview(LiveOverview { status }));
    }
    let _ = tx.send(Update::KeyPools(pools));
    if let Ok(caps) = admin.provider_capabilities().await {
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
    let mcp_servers = match admin.mcp_servers().await {
        Ok(servers) => {
            let _ = tx.send(Update::McpServers(servers.clone()));
            servers
        }
        Err(_) => Vec::new(),
    };
    let active_mcp = plugins
        .iter()
        .find(|p| {
            matches!(p.state, PluginState::Active { .. }) && p.slots.iter().any(|s| s.slot == "mcp")
        })
        .map(|p| p.id.as_str())
        .unwrap_or(BUILTIN_MCP_HUB_ID);
    let mcp_settings = admin
        .settings(active_mcp, "default")
        .await
        .unwrap_or_else(|_| serde_json::json!({}));
    let search_settings = admin
        .settings(crate::matrix::WEB_SEARCH_PLUGIN_ID, "default")
        .await
        .unwrap_or_else(|_| serde_json::json!({}));
    let mcp_search = crate::hub::search_config_from_settings(&search_settings);
    let _ = tx.send(Update::McpSearch(mcp_search.clone()));
    let _ = tx.send(Update::McpConfig(McpConfigDto {
        enabled: mcp_enabled_flag,
        servers: mcp_servers,
        assignments: zenpie_decl::assignments_of(&mcp_settings),
        search: mcp_search,
    }));
    let _ = tx.send(Update::McpSettings(mcp_settings));
    if let Ok(ws_policy) = admin.web_search_policy().await {
        let _ = tx.send(Update::WebSearchPolicy(ws_policy));
    }
    let router_cfg_opt = admin.router_config().await.ok();
    if let Some(router_cfg) = &router_cfg_opt {
        let _ = tx.send(Update::RouterConfig(router_cfg.clone()));
    }
    let active_router = plugins
        .iter()
        .find(|p| {
            matches!(p.state, PluginState::Active { .. })
                && p.slots.iter().any(|s| s.slot == "router")
        })
        .map(|p| p.id.as_str())
        .unwrap_or("router-core");
    let router_settings = match admin.settings(active_router, "default").await {
        Ok(val) if val.as_object().is_some_and(|o| !o.is_empty()) => val,
        Ok(val) => router_cfg_opt
            .as_ref()
            .and_then(|c| serde_json::to_value(c).ok())
            .unwrap_or(val),
        Err(_) => router_cfg_opt
            .as_ref()
            .and_then(|c| serde_json::to_value(c).ok())
            .unwrap_or(serde_json::Value::Null),
    };
    if !router_settings.is_null() {
        let _ = tx.send(Update::RouterSettings(router_settings.clone()));
    }
    if plugins.iter().any(|p| p.id == "provider-std")
        && let Ok(std_settings) = admin.settings("provider-std", "default").await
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
        fetch_detailed_models(DetailedModelsFetchCtx {
            admin,
            host,
            data_dir: &host.dirs().data,
            inference_url: inf_url,
            api_keys: &api_keys,
            provider_models: &provider_models,
            router_settings: &router_settings,
            model_policy: &model_policy,
        })
        .await
    } else {
        synthesize_detailed_models(&provider_models, &router_settings, &model_policy)
    };
    let _ = tx.send(Update::DetailedModels(detailed_models));
    if let Ok(net_cfg) = admin.network_config().await {
        let _ = tx.send(Update::NetworkConfig(net_cfg));
    }
    let _ = tx.send(Update::Logs(logs));
    if let Ok(pipeline) = admin.pipeline().await {
        let _ = tx.send(Update::Pipeline(pipeline));
    }
    if let Ok(protocol) = admin.protocol().await {
        let _ = tx.send(Update::Protocol(protocol));
    }
    if let Ok(stats) = admin.storage_stats().await {
        let _ = tx.send(Update::Storage(stats));
    }
    if let Ok(sync) = admin.sync_status().await {
        let _ = tx.send(Update::Sync(sync));
    }
}

/// 纯本地推送插件中心双状态槽（严禁发起任何外网请求，11 规范 §4.1 / §4.3）。
pub(super) async fn push_plugins_local(
    plugins: &PluginCenter,
    mark_seen: bool,
    tx: &UnboundedSender<Update>,
) -> Option<crate::plugins::LocalPluginsSnapshot> {
    let local = plugins.local_snapshot().await.ok();
    if let Some(snap) = &local {
        let _ = tx.send(Update::LocalPlugins(snap.clone()));
    }
    if let Ok(remote) = plugins.cached_catalog(mark_seen).await {
        let _ = tx.send(Update::RemoteCatalog(remote));
    }
    local
}

/// 后台异步执行 SWR/强制索引同步，不阻塞主事件循环与本地视图。
pub(super) fn spawn_catalog_sync(
    plugins: PluginCenter,
    tx: UnboundedSender<Update>,
    force: bool,
    mark_seen: bool,
) {
    let _ = tx.send(Update::CatalogSyncing(true));
    tokio::spawn(async move {
        let res = plugins.sync_catalog(None, force, mark_seen).await;
        match res {
            Ok(remote) => {
                let _ = tx.send(Update::RemoteCatalog(remote));
                if let Ok(local) = plugins.local_snapshot().await {
                    let _ = tx.send(Update::LocalPlugins(local));
                }
            }
            Err(e) => {
                if force {
                    let _ = tx.send(Update::Error(e.to_string()));
                }
            }
        }
        let _ = tx.send(Update::CatalogSyncing(false));
    });
}

pub(super) async fn push_traces(
    admin: &AdminClient,
    nodes: &[DesktopNodeRecord],
    tx: &UnboundedSender<Update>,
) {
    let _ = tx.send(Update::Traces(federated_traces(admin, nodes).await));
}

/// 轻量监控推送：仅响应 `monitor.updated` 并发读取日志、调用链、总览健康计数与观测器状态，
/// 避免重拉静态配置/插件目录/外部网络。
pub(super) async fn push_monitor_views(
    admin: &AdminClient,
    host: &LocalHost,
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
        if let Ok(mut status) = status {
            status.skills_enabled = effective_skills_enabled(status.skills_enabled, host);
            let _ = tx.send(Update::Overview(LiveOverview { status }));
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
