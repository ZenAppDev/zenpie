//! 会话命令分发器（上半部）：远程工作区切换/配对、Hub 请求、能力分配与插件生命周期管理。

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use tokio::sync::mpsc::UnboundedSender;
use zenpie_api::{InstallRemoteSkillRequest, RefreshProviderModelsRequest};
use zenpie_decl::{LoadMode, Targets};

use super::commands_ops::dispatch_ops_command;
use super::plugin_sync::{push_plugins_local, spawn_catalog_sync, spawn_safe_plugin_updates};
use super::remote::{
    RemoteHealthEntry, connect_remote_server, probe_all_managed_servers, probe_remote_server,
};
use super::views::{
    build_plugin_action_call, fetch_plugin_ui, live_agent_rows, push_runtime_views, snapshot,
};
use super::worker::WorkspaceRuntime;
use super::{Command, Update, WorkspaceTarget};
use crate::federation::DesktopNodeStore;
use crate::plugins::{PluginDrawerRequest, PluginDrawerResponse, dialog_allows_safe_auto_update};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CommandFlow {
    Continue,
    Break,
}

async fn refresh_after_plugin_mutation(rt: &WorkspaceRuntime, tx: &UnboundedSender<Update>) {
    if rt.active_workspace.is_local() {
        let _ = tx.send(Update::Agents(live_agent_rows(
            &rt.host,
            &rt.config_dir,
            &rt.data_dir,
        )));
    }
    push_plugins_local(&rt.plugins, false, tx).await;
    if let Ok(s) = snapshot(&rt.admin, rt.active_local_host(), &rt.matrix).await {
        let _ = tx.send(s);
    }
    push_runtime_views(&rt.admin, rt.active_local_host(), &rt.data_dir, tx).await;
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
            rt.refresh_local_peers().await;
            rt.remote_health = probe_all_managed_servers(&rt.managed_nodes).await;
            rt.emit_workspace_state(tx);
        }
        Command::ProbeRemoteServer {
            admin_url,
            admin_key,
        } => {
            let _ = tx.send(Update::RemoteProbeTesting(true));
            let p_tx = tx.clone();
            tokio::spawn(async move {
                let res = probe_remote_server(&admin_url, &admin_key).await;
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
            let refresh_target = crate::hub::model_refresh_target(&request);
            if matches!(*request, crate::hub::Request::SkillsConfirm { .. }) {
                if rt.active_workspace.is_local() {
                    if let Some(message) =
                        crate::hub::run(*request, &rt.admin, &rt.host, reply).await
                    {
                        if let Ok(update) =
                            snapshot(&rt.admin, rt.active_local_host(), &rt.matrix).await
                        {
                            let _ = tx.send(update);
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
                let tx = tx.clone();
                tokio::spawn(async move {
                    if let Some(message) = crate::hub::run(*request, &admin, &host, reply).await {
                        if is_mut {
                            if let Ok(update) =
                                snapshot(&admin, active_host.as_deref(), &matrix).await
                            {
                                let _ = tx.send(update);
                            }
                            push_runtime_views(&admin, active_host.as_deref(), &data_dir, &tx)
                                .await;
                            if cred_mut && let Ok(quotas) = admin.provider_quotas_configured().await
                            {
                                let _ = tx.send(Update::ProviderQuotas(quotas));
                            }
                            if let Some((plugin_id, provider_id)) = refresh_target {
                                let m_admin = admin.clone();
                                let m_host = active_host.clone();
                                let m_data = data_dir.clone();
                                let m_tx = tx.clone();
                                tokio::spawn(async move {
                                    let req = RefreshProviderModelsRequest {
                                        plugin_id,
                                        provider_id,
                                        sync_routes: true,
                                    };
                                    if let Ok(resp) = m_admin.refresh_provider_models(&req).await {
                                        let _ = m_tx.send(Update::ProviderModels(resp));
                                        push_runtime_views(
                                            &m_admin,
                                            m_host.as_deref(),
                                            &m_data,
                                            &m_tx,
                                        )
                                        .await;
                                    }
                                });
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
                    }
                    Err(e) => {
                        let _ = tx.send(Update::Error(e.to_string()));
                    }
                }
            }
        }
        Command::DeleteRemoteSkill { id } => match rt.admin.delete_remote_skill(&id).await {
            Ok(_) => {
                if let Ok(update) = snapshot(&rt.admin, rt.active_local_host(), &rt.matrix).await {
                    let _ = tx.send(update);
                }
                let _ = tx.send(Update::Notice(format!("已从远程服务器删除技能 {id}")));
            }
            Err(e) => {
                let _ = tx.send(Update::Error(format!("删除远程技能 {id} 失败：{e}")));
            }
        },
        Command::RefreshProviderQuotas => {
            if !rt.quota_in_flight.swap(true, Ordering::AcqRel) {
                let _ = tx.send(Update::ProviderQuotasLoading(true));
                let q_admin = rt.admin.clone();
                let q_tx = tx.clone();
                let q_guard = Arc::clone(&rt.quota_in_flight);
                tokio::spawn(async move {
                    match q_admin.provider_quotas_configured().await {
                        Ok(resp) => {
                            let _ = q_tx.send(Update::ProviderQuotas(resp));
                        }
                        Err(e) => {
                            let _ = q_tx.send(Update::Error(format!("查询供应商配额失败：{e}")));
                        }
                    }
                    let _ = q_tx.send(Update::ProviderQuotasLoading(false));
                    q_guard.store(false, Ordering::Release);
                });
            }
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
        Command::PreviewUpdate { id, host: h } => match rt.plugins.preview_update(&id, h).await {
            Ok(dialog) if dialog_allows_safe_auto_update(&dialog) => {
                let sha = dialog.new_combined_sha256.clone();
                match rt.plugins.confirm_and_apply(&dialog, &sha).await {
                    Ok(res) => {
                        let msg = if res.applied {
                            format!("{} 已更新至 v{}", dialog.plugin_id, dialog.to_version)
                        } else {
                            format!(
                                "{} 更新失败已回退至 v{}",
                                dialog.plugin_id,
                                res.rolled_back.unwrap_or_default()
                            )
                        };
                        let _ = tx.send(Update::Notice(msg));
                        refresh_after_plugin_mutation(rt, tx).await;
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
        },
        Command::PreviewInstall {
            id,
            source,
            host: h,
        } => match rt.plugins.preview_install(&id, source.as_deref(), h).await {
            Ok(dialog) => {
                let _ = tx.send(Update::Approval(dialog));
            }
            Err(e) => {
                let _ = tx.send(Update::Error(e.to_string()));
            }
        },
        Command::ConfirmApply {
            dialog,
            confirmed_sha256,
        } => match rt
            .plugins
            .confirm_and_apply(&dialog, &confirmed_sha256)
            .await
        {
            Ok(res) => {
                let msg = if res.applied {
                    if dialog.from_version.is_none() {
                        format!("{} 已安装 v{}", dialog.plugin_id, dialog.to_version)
                    } else {
                        format!("{} 已更新至 v{}", dialog.plugin_id, dialog.to_version)
                    }
                } else {
                    format!(
                        "{} 更新失败已回退至 v{}",
                        dialog.plugin_id,
                        res.rolled_back.unwrap_or_default()
                    )
                };
                let _ = tx.send(Update::Notice(msg));
                refresh_after_plugin_mutation(rt, tx).await;
            }
            Err(e) => {
                let _ = tx.send(Update::Error(e.to_string()));
            }
        },
        Command::Rollback { id, host: h } => match rt.plugins.rollback(&id, h).await {
            Ok(ver) => {
                let _ = tx.send(Update::Notice(format!("{id} 已回退至 v{ver}")));
                refresh_after_plugin_mutation(rt, tx).await;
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
                refresh_after_plugin_mutation(rt, tx).await;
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
                refresh_after_plugin_mutation(rt, tx).await;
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
                refresh_after_plugin_mutation(rt, tx).await;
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
            }
            PluginDrawerRequest::LoadDetail {
                id,
                host: h,
                module,
            } => {
                let plugins = rt.plugins.clone();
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
                        let _ = tx.send(Update::Notice(format!("已保存 {id} 权限与设置")));
                        if let Ok(s) = snapshot(&rt.admin, rt.active_local_host(), &rt.matrix).await
                        {
                            let _ = tx.send(s);
                        }
                        push_runtime_views(&rt.admin, rt.active_local_host(), &rt.data_dir, tx)
                            .await;
                    }
                    Err(e) => {
                        let _ = reply.send(Err(e.to_string()));
                    }
                }
            }
        },
        Command::LoadPluginUi(plugin_id) => {
            let _ = tx.send(Update::PluginUiLoading {
                plugin_id: plugin_id.clone(),
                loading: true,
            });
            let p_admin = rt.admin.clone();
            let p_host = rt.active_local_host_arc();
            let p_tx = tx.clone();
            tokio::spawn(async move {
                let (describe, status_view, error) =
                    fetch_plugin_ui(&p_admin, p_host.as_deref(), &plugin_id).await;
                let _ = p_tx.send(Update::PluginUiLoaded {
                    plugin_id: plugin_id.clone(),
                    describe,
                    status_view,
                    error,
                });
                let _ = p_tx.send(Update::PluginUiLoading {
                    plugin_id,
                    loading: false,
                });
            });
        }
        Command::InvokePluginAction {
            plugin_id,
            action_id,
            payload,
        } => {
            let p_admin = rt.admin.clone();
            let p_host = rt.active_local_host_arc();
            let p_data = rt.data_dir.clone();
            let p_tx = tx.clone();
            tokio::spawn(async move {
                let call = build_plugin_action_call(&action_id, payload);
                let is_local = p_host
                    .as_deref()
                    .is_some_and(|h| h.plugins().iter().any(|p| p.id == plugin_id));
                let invoke_res: Result<serde_json::Value, String> = if is_local {
                    let host = p_host.as_deref().expect("checked is_local");
                    match host
                        .ui_call(
                            &plugin_id,
                            "invoke-action",
                            serde_json::json!({ "module": "default", "call": call }),
                        )
                        .await
                    {
                        Ok(v) => Ok(v),
                        Err(local_err) => p_admin
                            .plugin_ui_invoke_action(&plugin_id, "default", &call)
                            .await
                            .map_err(|_| local_err.to_string()),
                    }
                } else {
                    match p_admin
                        .plugin_ui_invoke_action(&plugin_id, "default", &call)
                        .await
                    {
                        Ok(v) => Ok(v),
                        Err(gw_err) => {
                            if let Some(host) = p_host.as_deref() {
                                host.ui_call(
                                    &plugin_id,
                                    "invoke-action",
                                    serde_json::json!({ "module": "default", "call": call }),
                                )
                                .await
                                .map_err(|_| gw_err.to_string())
                            } else {
                                Err(gw_err.to_string())
                            }
                        }
                    }
                };
                match invoke_res {
                    Ok(res) => {
                        let msg = res
                            .get("message")
                            .and_then(serde_json::Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(ToString::to_string)
                            .unwrap_or_else(|| format!("已执行插件 {plugin_id} 操作 {action_id}"));
                        let (describe, status_view, error) =
                            fetch_plugin_ui(&p_admin, p_host.as_deref(), &plugin_id).await;
                        let _ = p_tx.send(Update::PluginUiLoaded {
                            plugin_id: plugin_id.clone(),
                            describe,
                            status_view,
                            error,
                        });
                        let _ = p_tx.send(Update::PluginActionResult {
                            plugin_id: plugin_id.clone(),
                            action_id: action_id.clone(),
                            result: res.clone(),
                        });
                        push_runtime_views(&p_admin, p_host.as_deref(), &p_data, &p_tx).await;
                        if res.get("ok").and_then(serde_json::Value::as_bool) == Some(false) {
                            let _ = p_tx.send(Update::Error(msg));
                        } else {
                            let _ = p_tx.send(Update::Notice(msg));
                        }
                    }
                    Err(e) => {
                        let _ = p_tx.send(Update::Error(format!(
                            "执行插件 {plugin_id} 操作 {action_id} 失败：{e}"
                        )));
                    }
                }
            });
        }
        other => return dispatch_ops_command(rt, other, tx).await,
    }
    CommandFlow::Continue
}
