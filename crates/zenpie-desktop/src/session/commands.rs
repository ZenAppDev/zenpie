//! 会话命令分发器（上半部）：远程工作区切换/配对、Hub 请求、能力分配与插件生命周期管理。

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::sync::mpsc::UnboundedSender;
use zenpie_api::{InstallRemoteSkillRequest, RefreshProviderModelsRequest};
use zenpie_decl::{LoadMode, Targets};

use super::agent_autosync::{
    AutoResyncContext, AutoResyncScope, auto_resync_local_agents, spawn_auto_resync_local_agents,
};
use super::commands_ops::dispatch_ops_command;
use super::plugin_sync::{
    push_plugins_local, spawn_catalog_sync, spawn_ensure_provider_models_fresh,
    spawn_safe_plugin_updates,
};
use super::plugin_ui::{spawn_invoke_plugin_action, spawn_load_plugin_ui};
use super::quota_cache::{mark_quota_fetched, spawn_quota_refresh};
use super::remote::{
    RemoteHealthEntry, connect_remote_server, probe_all_managed_servers, probe_remote_server,
};
use super::views::{fetch_plugin_ui, live_agent_rows, push_runtime_views, snapshot};
use super::worker::WorkspaceRuntime;
use super::{Command, Update, WorkspaceTarget};
use crate::federation::DesktopNodeStore;
use crate::plugins::{
    LocalPluginsSnapshot, PluginDrawerRequest, PluginDrawerResponse, dialog_allows_safe_auto_update,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CommandFlow {
    Continue,
    Break,
}

struct PluginUpdatingGuard {
    plugin_id: String,
    tx: UnboundedSender<Update>,
}

impl Drop for PluginUpdatingGuard {
    fn drop(&mut self) {
        let _ = self.tx.send(Update::PluginUpdating {
            plugin_id: self.plugin_id.clone(),
            updating: false,
        });
    }
}

/// 纯函数：根据发生安装、启用、更新、回退或重载的插件列表，决定应刷新的模型目录范围 `(plugin_id, provider_id)`。
///
/// - 未启用或未激活（如仅安装、停用、待确认或加载失败）的插件不触发刷新；
/// - 涉及任意活跃 `tools` 槽位插件（例如模型目录富化插件）或同时涉及多个活跃 `provider` 插件时，
///   刷新全部已配置供应商（`(None, None)`），以便全量重新富化缓存条目；
/// - 仅涉及单个活跃 `provider` 插件时，精确刷新该 `plugin_id`（`(Some(plugin_id), None)`）。
pub(super) fn plugin_model_refresh_target(
    local: &LocalPluginsSnapshot,
    changed_plugin_ids: &[&str],
) -> Option<(Option<String>, Option<String>)> {
    let mut has_tools = false;
    let mut provider_ids: BTreeSet<&str> = BTreeSet::new();
    for id in changed_plugin_ids {
        let Some(row) = local.installed.iter().find(|r| r.id == *id) else {
            continue;
        };
        if !row.active || !row.enabled {
            continue;
        }
        if row.slots.iter().any(|s| s == "tools") {
            has_tools = true;
        }
        if row.slots.iter().any(|s| s == "provider") {
            provider_ids.insert(row.id.as_str());
        }
    }
    if has_tools || provider_ids.len() > 1 {
        Some((None, None))
    } else {
        provider_ids
            .into_iter()
            .next()
            .map(|pid| (Some(pid.to_string()), None))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum PostInstallActivationPlan {
    /// 无需额外启停动作（已处于用户期望的启用/未启用状态）。
    Noop { is_provider: bool },
    /// 独占槽位插件：激活至对应独占槽位。
    SwitchExclusive { slot: String },
    /// 多例槽位插件：显式启用。
    Enable { is_provider: bool },
    /// 「仅安装」但后端默认自动启用了（例如 Provider / Tools）：回退为未启用状态。
    Disable,
}

/// 纯函数：根据刚安装插件的实际状态与用户的「仅安装 / 安装并启用」选择决定后续启停动作。
pub(super) fn plan_post_install_activation(
    local: &LocalPluginsSnapshot,
    plugin_id: &str,
    enable_after_install: bool,
) -> PostInstallActivationPlan {
    let Some(row) = local.installed.iter().find(|r| r.id == plugin_id) else {
        return PostInstallActivationPlan::Noop { is_provider: false };
    };
    let is_provider = row.slots.iter().any(|s| s == "provider");
    if !enable_after_install {
        return if row.active || row.enabled {
            PostInstallActivationPlan::Disable
        } else {
            PostInstallActivationPlan::Noop { is_provider: false }
        };
    }
    if let Some(slot) = row
        .slots
        .iter()
        .find(|s| matches!(s.as_str(), "mcp" | "skills" | "router" | "protocol"))
    {
        return if row.active && row.enabled {
            PostInstallActivationPlan::Noop { is_provider }
        } else {
            PostInstallActivationPlan::SwitchExclusive { slot: slot.clone() }
        };
    }
    if row.active && row.enabled {
        PostInstallActivationPlan::Noop { is_provider }
    } else {
        PostInstallActivationPlan::Enable { is_provider }
    }
}

/// 解析 `Command::Hub` 请求成功后应自动刷新的模型目录目标（补充覆盖自定义 `provider-std` 实例）。
pub(super) fn hub_model_refresh_target(
    request: &crate::hub::Request,
) -> Option<(Option<String>, Option<String>)> {
    if let Some(target) = crate::hub::model_refresh_target(request) {
        return Some(target);
    }
    if let crate::hub::Request::SaveProviderStdInstance { plugin_id, id, .. } = request {
        return Some((Some(plugin_id.clone()), Some(id.clone())));
    }
    None
}

pub(super) struct PostProviderRefreshSpec {
    pub(super) admin: crate::client::AdminClient,
    pub(super) active_host: Option<Arc<zenpie_agent::LocalHost>>,
    pub(super) data_dir: std::path::PathBuf,
    pub(super) tx: UnboundedSender<Update>,
    pub(super) plugin_id: Option<String>,
    pub(super) provider_id: Option<String>,
    pub(super) autosync_ctx: Option<AutoResyncContext>,
}

pub(super) fn spawn_provider_models_refresh_and_resync(spec: PostProviderRefreshSpec) {
    tokio::spawn(async move {
        let req = RefreshProviderModelsRequest {
            plugin_id: spec.plugin_id,
            provider_id: spec.provider_id,
            sync_routes: true,
        };
        if let Ok(resp) = spec.admin.refresh_provider_models(&req).await {
            let _ = spec.tx.send(Update::ProviderModels(resp));
            push_runtime_views(
                &spec.admin,
                spec.active_host.as_deref(),
                &spec.data_dir,
                &spec.tx,
            )
            .await;
        }
        if let Some(ctx) = spec.autosync_ctx {
            let _ = auto_resync_local_agents(&ctx, AutoResyncScope::models(), None, None).await;
        }
    });
}

fn maybe_spawn_plugin_model_refresh(
    rt: &WorkspaceRuntime,
    tx: &UnboundedSender<Update>,
    local: Option<&LocalPluginsSnapshot>,
    changed_plugin_ids: &[&str],
) {
    let Some(local) = local else {
        return;
    };
    if let Some((plugin_id, provider_id)) = plugin_model_refresh_target(local, changed_plugin_ids) {
        spawn_provider_models_refresh_and_resync(PostProviderRefreshSpec {
            admin: rt.admin.clone(),
            active_host: rt.active_local_host_arc(),
            data_dir: rt.data_dir.clone(),
            tx: tx.clone(),
            plugin_id,
            provider_id,
            autosync_ctx: rt.make_auto_resync_ctx(tx),
        });
    }
}

async fn refresh_after_plugin_mutation(
    rt: &WorkspaceRuntime,
    tx: &UnboundedSender<Update>,
) -> Option<LocalPluginsSnapshot> {
    if rt.active_workspace.is_local() {
        let _ = tx.send(Update::Agents(
            live_agent_rows(&rt.host, &rt.config_dir, &rt.data_dir).await,
        ));
    }
    let local = push_plugins_local(&rt.plugins, false, tx).await;
    if let Ok(s) = snapshot(&rt.admin, rt.active_local_host(), &rt.matrix).await {
        let _ = tx.send(s);
    }
    push_runtime_views(&rt.admin, rt.active_local_host(), &rt.data_dir, tx).await;
    if let Some(ctx) = rt.make_auto_resync_ctx(tx) {
        spawn_auto_resync_local_agents(ctx, AutoResyncScope::all(), None);
    }
    local
}

pub(super) async fn dispatch_command(
    rt: &mut WorkspaceRuntime,
    cmd: Command,
    tx: &UnboundedSender<Update>,
) -> CommandFlow {
    match cmd {
        Command::SelectWorkspaceScope(target) => {
            if target != rt.active_workspace
                && let Err(e) = rt.switch_workspace(target, true, tx).await
            {
                let _ = tx.send(Update::Error(e));
            }
        }
        Command::RefreshWorkspaceServers => {
            rt.managed_nodes = super::views::load_managed_nodes(rt.data_dir.clone()).await;
            rt.refresh_local_health().await;
            rt.refresh_local_peers().await;
            rt.remote_health =
                probe_all_managed_servers(&rt.managed_nodes, Some(&rt.local_admin)).await;
            rt.emit_workspace_state(tx);
        }
        Command::ProbeRemoteServer {
            admin_url,
            admin_key,
        } => {
            let _ = tx.send(Update::RemoteProbeTesting(true));
            let p_tx = tx.clone();
            let http_template = rt.local_admin.clone();
            tokio::spawn(async move {
                let res = probe_remote_server(&admin_url, &admin_key, Some(&http_template)).await;
                let _ = p_tx.send(Update::RemoteProbeResult(res));
                let _ = p_tx.send(Update::RemoteProbeTesting(false));
            });
        }
        Command::ConnectRemoteServer(req) => {
            let switch_now = req.switch_immediately;
            let _ = tx.send(Update::RemoteConnectBusy(true));
            match connect_remote_server(&rt.data_dir, &rt.local_admin, req).await {
                Ok(outcome) => {
                    let server_id = outcome.record.id.clone();
                    let server_name = outcome.record.name.clone();
                    rt.managed_nodes = outcome.managed_nodes;
                    rt.remote_health.insert(
                        server_id.clone(),
                        RemoteHealthEntry {
                            online: true,
                            latency_ms: Some(outcome.probe.latency_ms),
                            version: Some(outcome.probe.version),
                            last_error: None,
                        },
                    );
                    rt.refresh_local_peers().await;
                    rt.emit_workspace_state(tx);
                    let _ = tx.send(Update::RemoteConnectResult(Ok(server_id.clone())));
                    let _ = tx.send(Update::RemoteConnectBusy(false));

                    if switch_now {
                        if let Err(err) = rt
                            .switch_workspace(WorkspaceTarget::Remote(server_id), false, tx)
                            .await
                        {
                            let _ = tx.send(Update::Error(err));
                        } else if let Some(warn) = outcome.forwarding_warning {
                            let _ = tx.send(Update::Notice(format!(
                                "已连接并切换到远程服务器「{server_name}」（本机直接转发提示：{warn}）"
                            )));
                        } else {
                            let _ = tx.send(Update::Notice(format!(
                                "已连接并切换到远程服务器「{server_name}」"
                            )));
                        }
                    } else {
                        if rt.active_workspace.is_local() {
                            push_runtime_views(&rt.admin, Some(&rt.host), &rt.data_dir, tx).await;
                        }
                        let _ =
                            tx.send(Update::Notice(format!("已连接远程服务器「{server_name}」")));
                    }
                }
                Err(err) => {
                    let _ = tx.send(Update::RemoteConnectResult(Err(err.clone())));
                    let _ = tx.send(Update::RemoteConnectBusy(false));
                    let _ = tx.send(Update::Error(err));
                }
            }
        }
        Command::RemoveRemoteServer { id } => {
            let was_active = rt.active_workspace == WorkspaceTarget::Remote(id.clone());
            let store_dir = rt.data_dir.clone();
            let rm_id = id.clone();
            let res = tokio::task::spawn_blocking(move || {
                DesktopNodeStore::in_data_dir(store_dir)
                    .remove(&rm_id)
                    .map_err(|e| e.to_string())
            })
            .await
            .map_err(|e| e.to_string())
            .and_then(|r| r);
            match res {
                Ok(next_nodes) => {
                    rt.managed_nodes = next_nodes;
                    rt.remote_health.remove(&id);
                    let _ = rt.local_admin.remove_peer(&id).await;
                    rt.refresh_local_peers().await;
                    if was_active {
                        let _ = rt.switch_workspace(WorkspaceTarget::Local, false, tx).await;
                    } else {
                        rt.emit_workspace_state(tx);
                        if rt.active_workspace.is_local() {
                            push_runtime_views(&rt.admin, Some(&rt.host), &rt.data_dir, tx).await;
                        }
                    }
                    let _ = tx.send(Update::Notice(format!("已移除远程服务器 {id}")));
                }
                Err(e) => {
                    let _ = tx.send(Update::Error(e));
                }
            }
        }
        Command::Hub { request, reply } => {
            let is_mut = crate::hub::is_mutating(&request);
            let cred_mut = crate::hub::mutates_credentials(&request);
            let refresh_target = hub_model_refresh_target(&request);
            let resync_scope = AutoResyncScope::for_hub_request(&request);
            let mutated_keypool_plugin: Option<String> = match &*request {
                crate::hub::Request::AddPoolKey { plugin, .. }
                | crate::hub::Request::UpdatePoolKey { plugin, .. } => Some(plugin.clone()),
                _ => None,
            };
            if matches!(*request, crate::hub::Request::SkillsConfirm { .. }) {
                if rt.active_workspace.is_local() {
                    let res = crate::hub::run(*request, &rt.admin, &rt.host, reply).await;
                    rt.wake_ui();
                    if let Some(message) = res {
                        if let Ok(update) =
                            snapshot(&rt.admin, rt.active_local_host(), &rt.matrix).await
                        {
                            let _ = tx.send(update);
                        }
                        if let Some(ctx) = rt.make_auto_resync_ctx(tx) {
                            spawn_auto_resync_local_agents(ctx, AutoResyncScope::skills(), None);
                        }
                        let _ = tx.send(Update::Notice(message));
                    }
                } else if let crate::hub::Request::SkillsConfirm { review, agents, .. } = *request {
                    let files: BTreeMap<String, String> = review
                        .paths()
                        .filter_map(|p| {
                            review.file(p).map(|body| (p.to_string(), body.to_string()))
                        })
                        .collect();
                    let targets = if agents.is_empty() {
                        Targets::Global
                    } else {
                        Targets::Specific { agents }
                    };
                    let install_req = InstallRemoteSkillRequest {
                        id: review.name().to_string(),
                        name: Some(review.name().to_string()),
                        summary: None,
                        files,
                        targets,
                        load_mode: LoadMode::Static,
                    };
                    match rt.admin.install_remote_skill(&install_req).await {
                        Ok(_) => {
                            let msg = format!("{} 已加入远程服务器技能库", install_req.id);
                            let _ =
                                reply.send((true, Ok(crate::hub::Response::Added(msg.clone()))));
                            rt.wake_ui();
                            if let Ok(update) =
                                snapshot(&rt.admin, rt.active_local_host(), &rt.matrix).await
                            {
                                let _ = tx.send(update);
                            }
                            let _ = tx.send(Update::Notice(msg));
                        }
                        Err(e) => {
                            let err_msg = e.to_string();
                            let _ = reply.send((true, Err(err_msg.clone())));
                            rt.wake_ui();
                            let _ = tx.send(Update::Error(err_msg));
                        }
                    }
                }
            } else {
                let admin = rt.admin.clone();
                let host = Arc::clone(&rt.host);
                let active_host = rt.active_local_host_arc();
                let data_dir = rt.data_dir.clone();
                let matrix = rt.matrix.clone();
                let autosync_ctx = rt.make_auto_resync_ctx(tx);
                let quota_stamp = Arc::clone(&rt.last_quota_fetch);
                let wake_slot = rt.wake_slot.clone();
                let tx = tx.clone();
                tokio::spawn(async move {
                    let res = crate::hub::run(*request, &admin, &host, reply).await;
                    super::notify_wake_slot(&wake_slot);
                    if let Some(message) = res {
                        if is_mut {
                            if let Ok(update) =
                                snapshot(&admin, active_host.as_deref(), &matrix).await
                            {
                                let _ = tx.send(update);
                            }
                            push_runtime_views(&admin, active_host.as_deref(), &data_dir, &tx)
                                .await;
                            if let Some(pid) = mutated_keypool_plugin.as_deref() {
                                let (describe, status_view, error) =
                                    fetch_plugin_ui(&admin, active_host.as_deref(), pid).await;
                                let _ = tx.send(Update::PluginUiLoaded {
                                    plugin_id: pid.to_string(),
                                    describe,
                                    status_view,
                                    error,
                                });
                            }
                            if cred_mut
                                && let Ok(quotas) =
                                    admin.provider_quotas_configured_with_force(true).await
                            {
                                mark_quota_fetched(&quota_stamp, Instant::now());
                                let _ = tx.send(Update::ProviderQuotas(quotas));
                            }
                            if let Some((plugin_id, provider_id)) = refresh_target {
                                spawn_provider_models_refresh_and_resync(PostProviderRefreshSpec {
                                    admin: admin.clone(),
                                    active_host: active_host.clone(),
                                    data_dir: data_dir.clone(),
                                    tx: tx.clone(),
                                    plugin_id,
                                    provider_id,
                                    autosync_ctx,
                                });
                            } else if let Some(scope) = resync_scope
                                && let Some(ctx) = autosync_ctx
                            {
                                spawn_auto_resync_local_agents(ctx, scope, None);
                            }
                        }
                        let _ = tx.send(Update::Notice(message));
                    }
                });
            }
        }
        Command::SaveMatrix(row) => {
            match rt.matrix.set(row.capability, row.assignment.clone()).await {
                Ok(_) => {
                    let _ = tx.send(Update::Saved(row));
                    if let Some(ctx) = rt.make_auto_resync_ctx(tx) {
                        spawn_auto_resync_local_agents(ctx, AutoResyncScope::all(), None);
                    }
                }
                Err(e) => {
                    let _ = tx.send(Update::Error(e.to_string()));
                }
            }
        }
        Command::SaveMatrixBatch(rows) => {
            if let Some(first) = rows.first() {
                let cap = first.capability;
                let assignments: Vec<_> = rows.iter().map(|r| r.assignment.clone()).collect();
                match rt.matrix.set_batch(cap, &assignments).await {
                    Ok(_) => {
                        let _ = tx.send(Update::SavedBatch(rows));
                        if let Some(ctx) = rt.make_auto_resync_ctx(tx) {
                            spawn_auto_resync_local_agents(ctx, AutoResyncScope::all(), None);
                        }
                    }
                    Err(e) => {
                        let _ = tx.send(Update::Error(e.to_string()));
                    }
                }
            }
        }
        Command::RemoveMatrixEntry {
            capability,
            entry_id,
        } => match rt.matrix.remove(capability, &entry_id).await {
            Ok(_) => {
                if let Ok(update) = snapshot(&rt.admin, rt.active_local_host(), &rt.matrix).await {
                    let _ = tx.send(update);
                }
                if let Some(ctx) = rt.make_auto_resync_ctx(tx) {
                    spawn_auto_resync_local_agents(ctx, AutoResyncScope::all(), None);
                }
                let _ = tx.send(Update::Notice("已移除失效条目".into()));
            }
            Err(e) => {
                let _ = tx.send(Update::Error(format!("移除条目失败：{e}")));
            }
        },
        Command::ReadSkillMarkdown {
            skill_id,
            rel_path_hint,
            reply,
        } => {
            let content = super::views::read_skill_markdown(
                &rt.admin,
                rt.active_local_host(),
                &skill_id,
                rel_path_hint.as_deref(),
            )
            .await;
            let _ = reply.send(content);
            rt.wake_ui();
        }
        Command::DeleteRemoteSkill { id } => {
            if rt.active_workspace.is_local() {
                let res: Result<(), String> = if let Some(host) = rt.active_local_host() {
                    host.delete_remote_skill(&id)
                        .map_err(|e| e.to_string())
                        .map(|_| {
                            if let Some(pid) = host
                                .plugins()
                                .into_iter()
                                .find(|p| p.enabled && p.slots.iter().any(|s| s == "skills"))
                                .map(|p| p.id)
                            {
                                let mut settings = host.settings(&pid, "default");
                                if let Some(arr) = settings
                                    .get_mut("assignments")
                                    .and_then(serde_json::Value::as_array_mut)
                                {
                                    arr.retain(|a| {
                                        a.get("id").and_then(serde_json::Value::as_str)
                                            != Some(id.as_str())
                                    });
                                    let _ = host.set_settings(&pid, "default", settings);
                                }
                                crate::ui::matrix::refresh_skill_meta_cache(host.data_dir(), &pid);
                            }
                        })
                } else {
                    Err("本机插件运行环境未就绪".into())
                };
                match res {
                    Ok(()) => {
                        if let Ok(update) =
                            snapshot(&rt.admin, rt.active_local_host(), &rt.matrix).await
                        {
                            let _ = tx.send(update);
                        }
                        let _ = tx.send(Update::Notice(format!("已删除技能 {id}")));
                    }
                    Err(e) => {
                        let _ = tx.send(Update::Error(format!("删除技能 {id} 失败：{e}")));
                    }
                }
            } else {
                match rt.admin.delete_remote_skill(&id).await {
                    Ok(_) => {
                        if let Ok(update) =
                            snapshot(&rt.admin, rt.active_local_host(), &rt.matrix).await
                        {
                            let _ = tx.send(update);
                        }
                        let _ = tx.send(Update::Notice(format!("已从远程服务器删除技能 {id}")));
                    }
                    Err(e) => {
                        let _ = tx.send(Update::Error(format!("删除远程技能 {id} 失败：{e}")));
                    }
                }
            }
        }
        Command::RefreshProviderQuotas => {
            spawn_quota_refresh(
                rt.admin.clone(),
                tx.clone(),
                Arc::clone(&rt.quota_in_flight),
                Arc::clone(&rt.last_quota_fetch),
                true,
                true,
            );
        }
        Command::EnsureProviderQuotasFresh => {
            spawn_quota_refresh(
                rt.admin.clone(),
                tx.clone(),
                Arc::clone(&rt.quota_in_flight),
                Arc::clone(&rt.last_quota_fetch),
                false,
                false,
            );
        }
        Command::EnsureProviderModelsFresh => {
            spawn_ensure_provider_models_fresh(
                rt.admin.clone(),
                rt.active_local_host_arc(),
                rt.data_dir.clone(),
                tx.clone(),
                Arc::clone(&rt.models_fresh_in_flight),
                Arc::clone(&rt.last_models_fresh_check),
            );
        }
        Command::SyncPlugins { force, mark_seen } => {
            spawn_catalog_sync(rt.make_sync_ctx(tx), force, mark_seen);
        }
        Command::ApplySafePluginUpdates => {
            spawn_safe_plugin_updates(rt.make_sync_ctx(tx), true);
        }
        Command::SaveDesktopPrefs(prefs) => {
            if let Err(e) = prefs.save(&rt.config_dir) {
                let _ = tx.send(Update::Error(format!("保存桌面偏好失败：{e}")));
            }
        }
        Command::ClearCache => match rt.admin.clear_cache().await {
            Ok(res) => {
                let kib = res.freed_bytes.div_ceil(1024);
                let _ = tx.send(Update::Notice(format!("已清理缓存，释放 {kib} KiB")));
                push_runtime_views(&rt.admin, rt.active_local_host(), &rt.data_dir, tx).await;
                push_plugins_local(&rt.plugins, false, tx).await;
            }
            Err(e) => {
                let _ = tx.send(Update::Error(e.to_string()));
            }
        },
        Command::PreviewUpdate { id, host: h } => {
            let _ = tx.send(Update::PluginUpdating {
                plugin_id: id.clone(),
                updating: true,
            });
            let _guard = PluginUpdatingGuard {
                plugin_id: id.clone(),
                tx: tx.clone(),
            };
            match rt.plugins.preview_update(&id, h).await {
                Ok(dialog) if dialog_allows_safe_auto_update(&dialog) => {
                    let sha = dialog.new_combined_sha256.clone();
                    match rt.plugins.confirm_and_apply(&dialog, &sha).await {
                        Ok(res) => {
                            let msg = if res.applied {
                                format!("{} 已更新至 v{}", dialog.plugin_id, dialog.to_version)
                            } else {
                                format!(
                                    "{} 更新失败，已恢复到 v{}",
                                    dialog.plugin_id,
                                    res.rolled_back.unwrap_or_default()
                                )
                            };
                            let _ = tx.send(Update::Notice(msg));
                            let local = refresh_after_plugin_mutation(rt, tx).await;
                            if res.applied {
                                maybe_spawn_plugin_model_refresh(
                                    rt,
                                    tx,
                                    local.as_ref(),
                                    &[dialog.plugin_id.as_str()],
                                );
                            }
                        }
                        Err(e) => {
                            let _ = tx.send(Update::Error(e.to_string()));
                        }
                    }
                }
                Ok(dialog) => {
                    let _ = tx.send(Update::Approval(dialog));
                }
                Err(e) => {
                    let _ = tx.send(Update::Error(e.to_string()));
                }
            }
        }
        Command::PreviewInstall {
            request_id,
            id,
            source,
            host: h,
        } => {
            let plugins = rt.plugins.clone();
            let tx = tx.clone();
            tokio::spawn(async move {
                match plugins.preview_install(&id, source.as_deref(), h).await {
                    Ok(dialog) => {
                        let _ = tx.send(Update::InstallPreviewReady { request_id, dialog });
                    }
                    Err(e) => {
                        let _ = tx.send(Update::InstallPreviewFailed {
                            request_id,
                            error: e.to_string(),
                        });
                    }
                }
            });
        }
        Command::ConfirmApply {
            dialog,
            confirmed_sha256,
            enable_after_install,
        } => {
            let _updating_guard = dialog.from_version.is_some().then(|| {
                let _ = tx.send(Update::PluginUpdating {
                    plugin_id: dialog.plugin_id.clone(),
                    updating: true,
                });
                PluginUpdatingGuard {
                    plugin_id: dialog.plugin_id.clone(),
                    tx: tx.clone(),
                }
            });
            let apply_enable = dialog
                .from_version
                .is_none()
                .then_some(enable_after_install);
            match rt
                .plugins
                .confirm_and_apply_with_enable(&dialog, &confirmed_sha256, apply_enable)
                .await
            {
                Ok(res) => {
                    let is_first_install = dialog.from_version.is_none();
                    let mut enabled_provider = false;
                    let mut activation_err: Option<String> = None;
                    if res.applied
                        && is_first_install
                        && let Ok(local) = rt.plugins.local_snapshot().await
                    {
                        match plan_post_install_activation(
                            &local,
                            &dialog.plugin_id,
                            enable_after_install,
                        ) {
                            PostInstallActivationPlan::SwitchExclusive { slot } => {
                                if let Err(err) = rt
                                    .plugins
                                    .switch_exclusive(&dialog.plugin_id, &slot, dialog.host)
                                    .await
                                {
                                    activation_err = Some(err.to_string());
                                }
                            }
                            PostInstallActivationPlan::Enable { is_provider } => {
                                enabled_provider = is_provider;
                                if let Err(err) = rt
                                    .plugins
                                    .set_enabled(&dialog.plugin_id, dialog.host, true)
                                    .await
                                {
                                    activation_err = Some(err.to_string());
                                }
                            }
                            PostInstallActivationPlan::Disable => {
                                if let Err(err) = rt
                                    .plugins
                                    .set_enabled(&dialog.plugin_id, dialog.host, false)
                                    .await
                                {
                                    activation_err = Some(err.to_string());
                                }
                            }
                            PostInstallActivationPlan::Noop { is_provider } => {
                                enabled_provider = enable_after_install && is_provider;
                            }
                        }
                    }
                    let local_after = refresh_after_plugin_mutation(rt, tx).await;
                    if enabled_provider && activation_err.is_none() {
                        let _ = tx.send(Update::ProviderPluginInstalled {
                            plugin_id: dialog.plugin_id.clone(),
                        });
                    }
                    if res.applied && activation_err.is_none() {
                        let target = local_after
                            .as_ref()
                            .and_then(|local| {
                                plugin_model_refresh_target(local, &[dialog.plugin_id.as_str()])
                            })
                            .or_else(|| {
                                enabled_provider.then(|| (Some(dialog.plugin_id.clone()), None))
                            });
                        if let Some((plugin_id, provider_id)) = target {
                            spawn_provider_models_refresh_and_resync(PostProviderRefreshSpec {
                                admin: rt.admin.clone(),
                                active_host: rt.active_local_host_arc(),
                                data_dir: rt.data_dir.clone(),
                                tx: tx.clone(),
                                plugin_id,
                                provider_id,
                                autosync_ctx: rt.make_auto_resync_ctx(tx),
                            });
                        }
                    }
                    let msg = if res.applied {
                        if let Some(err) = activation_err {
                            if enable_after_install {
                                format!(
                                    "{} 已安装 v{}，但启用失败：{err}",
                                    dialog.plugin_id, dialog.to_version
                                )
                            } else {
                                format!(
                                    "{} 已安装 v{}，但保持未启用状态失败：{err}",
                                    dialog.plugin_id, dialog.to_version
                                )
                            }
                        } else if enabled_provider {
                            format!(
                                "{} 已安装并启用，请填写 API 密钥或完成账号登录",
                                dialog.plugin_id
                            )
                        } else if is_first_install && enable_after_install {
                            format!("{} 已安装并启用 v{}", dialog.plugin_id, dialog.to_version)
                        } else if is_first_install {
                            format!(
                                "{} 已安装 v{}（未启用）",
                                dialog.plugin_id, dialog.to_version
                            )
                        } else {
                            format!("{} 已更新至 v{}", dialog.plugin_id, dialog.to_version)
                        }
                    } else {
                        format!(
                            "{} 更新失败，已恢复到 v{}",
                            dialog.plugin_id,
                            res.rolled_back.unwrap_or_default()
                        )
                    };
                    let _ = tx.send(Update::Notice(msg));
                }
                Err(e) => {
                    let _ = tx.send(Update::Error(e.to_string()));
                }
            }
        }
        Command::Rollback { id, host: h } => match rt.plugins.rollback(&id, h).await {
            Ok(ver) => {
                let _ = tx.send(Update::Notice(format!("{id} 已恢复到 v{ver}")));
                let local = refresh_after_plugin_mutation(rt, tx).await;
                maybe_spawn_plugin_model_refresh(rt, tx, local.as_ref(), &[id.as_str()]);
            }
            Err(e) => {
                let _ = tx.send(Update::Error(e.to_string()));
            }
        },
        Command::RemovePlugin { id, host: h } => match rt.plugins.remove_plugin(&id, h).await {
            Ok(()) => {
                let _ = tx.send(Update::Notice(format!("已卸载插件 {id}")));
                refresh_after_plugin_mutation(rt, tx).await;
            }
            Err(e) => {
                let _ = tx.send(Update::Error(e.to_string()));
            }
        },
        Command::SetPluginEnabled {
            id,
            host: h,
            enabled,
        } => match rt.plugins.set_enabled(&id, h, enabled).await {
            Ok(()) => {
                let verb = if enabled { "已启用" } else { "已停用" };
                let _ = tx.send(Update::Notice(format!("{verb}插件 {id}")));
                let local = refresh_after_plugin_mutation(rt, tx).await;
                if enabled {
                    maybe_spawn_plugin_model_refresh(rt, tx, local.as_ref(), &[id.as_str()]);
                }
            }
            Err(e) => {
                let _ = tx.send(Update::Error(e.to_string()));
            }
        },
        Command::SwitchExclusive { id, slot, host: h } => {
            match rt.plugins.switch_exclusive(&id, &slot, h).await {
                Ok(()) => {
                    let _ = tx.send(Update::Notice(format!("已切换启用 {id}")));
                    refresh_after_plugin_mutation(rt, tx).await;
                }
                Err(e) => {
                    let _ = tx.send(Update::Error(e.to_string()));
                }
            }
        }
        Command::SetPluginPinned {
            id,
            host: h,
            pinned,
        } => match rt.plugins.set_pinned(&id, h, pinned).await {
            Ok(()) => {
                let verb = if pinned {
                    "已锁定版本"
                } else {
                    "已取消版本锁定"
                };
                let _ = tx.send(Update::Notice(format!("{id} {verb}")));
                push_plugins_local(&rt.plugins, false, tx).await;
            }
            Err(e) => {
                let _ = tx.send(Update::Error(e.to_string()));
            }
        },
        Command::SwitchPluginToRegistrySource { id, host: h } => {
            tracing::debug!(plugin = %id, host = ?h, "switching local plugin to subscribed registry source");
            match rt.plugins.switch_plugin_to_registry_source(&id) {
                Ok(source_id) => {
                    let _ = tx.send(Update::Notice(format!(
                        "已将 {id} 切换回 {source_id} 插件来源，可立即检测更新"
                    )));
                    push_plugins_local(&rt.plugins, false, tx).await;
                }
                Err(e) => {
                    let _ = tx.send(Update::Error(format!("切换 {id} 插件来源失败：{e}")));
                }
            }
        }
        Command::ReloadPlugin { id, host: h } => match rt.plugins.reload_plugin(&id, h).await {
            Ok(()) => {
                let _ = tx.send(Update::Notice(format!("已重新加载插件 {id}")));
                let local = refresh_after_plugin_mutation(rt, tx).await;
                maybe_spawn_plugin_model_refresh(rt, tx, local.as_ref(), &[id.as_str()]);
            }
            Err(e) => {
                let _ = tx.send(Update::Error(e.to_string()));
            }
        },
        Command::ConfirmPlugin {
            id,
            host: h,
            expected_sha256,
        } => match rt.plugins.confirm_plugin(&id, h, &expected_sha256).await {
            Ok(()) => {
                let _ = tx.send(Update::Notice(format!("已确认插件 {id} 权限")));
                let local = refresh_after_plugin_mutation(rt, tx).await;
                maybe_spawn_plugin_model_refresh(rt, tx, local.as_ref(), &[id.as_str()]);
            }
            Err(e) => {
                let _ = tx.send(Update::Error(e.to_string()));
            }
        },
        Command::PluginAction { request, reply } => match *request {
            PluginDrawerRequest::ListSources => {
                let out = rt
                    .plugins
                    .sources()
                    .await
                    .map(PluginDrawerResponse::Sources)
                    .map_err(|e| e.to_string());
                let _ = reply.send(out);
                rt.wake_ui();
            }
            PluginDrawerRequest::AddSource {
                id,
                repository,
                index_url,
            } => {
                let out = match rt
                    .plugins
                    .add_source(&id, &repository, index_url.as_deref())
                    .await
                {
                    Ok(_) => {
                        let _ = tx.send(Update::Notice(format!("已添加插件来源 {id}")));
                        spawn_catalog_sync(rt.make_sync_ctx(tx), true, false);
                        rt.plugins
                            .sources()
                            .await
                            .map(PluginDrawerResponse::Sources)
                            .map_err(|e| e.to_string())
                    }
                    Err(e) => Err(e.to_string()),
                };
                let _ = reply.send(out);
                rt.wake_ui();
            }
            PluginDrawerRequest::RemoveSource { id } => {
                let out = match rt.plugins.remove_source(&id).await {
                    Ok(()) => {
                        let _ = tx.send(Update::Notice(format!("已移除插件来源 {id}")));
                        push_plugins_local(&rt.plugins, false, tx).await;
                        rt.plugins
                            .sources()
                            .await
                            .map(PluginDrawerResponse::Sources)
                            .map_err(|e| e.to_string())
                    }
                    Err(e) => Err(e.to_string()),
                };
                let _ = reply.send(out);
                rt.wake_ui();
            }
            PluginDrawerRequest::PreviewInstallRepo { repository } => {
                let out = match rt.plugins.preview_install_repo(&repository).await {
                    Ok(dialog) => {
                        let _ = tx.send(Update::Approval(dialog));
                        Ok(PluginDrawerResponse::PreviewReady)
                    }
                    Err(e) => Err(e.to_string()),
                };
                let _ = reply.send(out);
                rt.wake_ui();
            }
            PluginDrawerRequest::LoadDetail {
                id,
                host: h,
                module,
            } => {
                let plugins = rt.plugins.clone();
                let wake_slot = rt.wake_slot.clone();
                tokio::spawn(async move {
                    let out = match tokio::time::timeout(
                        Duration::from_secs(15),
                        plugins.load_plugin_detail(&id, h, &module),
                    )
                    .await
                    {
                        Ok(res) => res
                            .map(PluginDrawerResponse::Detail)
                            .map_err(|e| e.to_string()),
                        Err(_) => Err("读取插件配置超时，请点击右上角刷新重试".into()),
                    };
                    let _ = reply.send(out);
                    super::notify_wake_slot(&wake_slot);
                });
            }
            PluginDrawerRequest::SaveDetail {
                id,
                host: h,
                module,
                granted_hosts,
                settings,
            } => {
                match rt
                    .plugins
                    .save_plugin_detail(&id, h, &module, granted_hosts.as_deref(), &settings)
                    .await
                {
                    Ok(detail) => {
                        let _ = reply.send(Ok(PluginDrawerResponse::Detail(detail)));
                        rt.wake_ui();
                        let _ = tx.send(Update::Notice(format!("已保存 {id} 权限与设置")));
                        if let Ok(s) = snapshot(&rt.admin, rt.active_local_host(), &rt.matrix).await
                        {
                            let _ = tx.send(s);
                        }
                        push_runtime_views(&rt.admin, rt.active_local_host(), &rt.data_dir, tx)
                            .await;
                        let (describe, status_view, error) =
                            fetch_plugin_ui(&rt.admin, rt.active_local_host(), &id).await;
                        let _ = tx.send(Update::PluginUiLoaded {
                            plugin_id: id,
                            describe,
                            status_view,
                            error,
                        });
                    }
                    Err(e) => {
                        let _ = reply.send(Err(e.to_string()));
                        rt.wake_ui();
                    }
                }
            }
        },
        Command::LoadPluginUi(plugin_id) => {
            let host = rt.ui_host_for_plugin(&plugin_id);
            spawn_load_plugin_ui(rt.admin.clone(), host, tx.clone(), plugin_id);
        }
        Command::LoadMcpCuratedMeta(plugin_id) => {
            super::plugin_ui::spawn_load_mcp_curated_meta(
                rt.admin.clone(),
                rt.active_local_host_arc(),
                tx.clone(),
                plugin_id,
            );
        }
        Command::LoadSkillsCuratedMeta(plugin_id) => {
            let host = rt.ui_host_for_plugin(&plugin_id);
            super::plugin_ui::spawn_load_skills_curated_meta(
                rt.admin.clone(),
                host,
                tx.clone(),
                plugin_id,
            );
        }
        Command::LoadProtocolMeta {
            plugin_id,
            base_url,
        } => {
            super::plugin_ui::spawn_load_protocol_meta(
                rt.admin.clone(),
                rt.active_local_host_arc(),
                tx.clone(),
                plugin_id,
                base_url,
            );
        }
        Command::LoadCustomProviderPresets(plugin_id) => {
            super::plugin_ui::spawn_load_custom_provider_presets(
                rt.admin.clone(),
                rt.active_local_host_arc(),
                tx.clone(),
                plugin_id,
            );
        }
        Command::InvokePluginAction {
            plugin_id,
            action_id,
            payload,
        } => {
            spawn_invoke_plugin_action(
                rt.admin.clone(),
                rt.active_local_host_arc(),
                rt.data_dir.clone(),
                tx.clone(),
                plugin_id,
                action_id,
                payload,
            );
        }
        other => return Box::pin(dispatch_ops_command(rt, other, tx)).await,
    }
    CommandFlow::Continue
}
