use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Instant;

use tokio::sync::mpsc::UnboundedSender;
use zenpie_api::{InstallRecommendedRequest, RefreshProviderModelsRequest};

use super::commands_ops::dispatch_ops_command;
use super::plugin_sync::{
    push_plugins_local, push_plugins_local_snapshot, spawn_catalog_sync,
    spawn_ensure_provider_models_fresh, spawn_safe_plugin_updates,
};
use super::plugin_ui::{
    handle_plugin_drawer_action, spawn_invoke_plugin_action, spawn_load_plugin_ui,
};
use super::quota_cache::{
    invalidate_quota_stamp, mark_quota_fetched, spawn_quota_refresh, spawn_single_quota_refresh,
};
use super::remote::{
    RemoteHealthEntry, connect_remote_server, handle_probe_managed_server,
    handle_update_remote_server, probe_all_managed_servers, probe_remote_server,
};
use super::views::{
    fetch_agent_rows, fetch_plugin_ui, push_runtime_views, snapshot, spawn_external_skills_scan,
};
use super::worker::{ActiveGateway, BgWorkerMsg, WorkspaceRuntime};
use super::{Command, ConnectRemoteRequest, InstanceConnectionState, Update, WorkspaceTarget};
use crate::federation::{DesktopNodeStore, parse_pairing_uri};
use crate::i18n::{HostKey, host_f, host_t};
use crate::local_gateway::{
    LocalGatewayAvailability, install_local_gateway, resolve_install_channel,
};
use crate::plugins::{LocalPluginsSnapshot, dialog_allows_safe_auto_update};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandFlow {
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

pub(super) fn send_err(tx: &UnboundedSender<Update>, e: impl std::fmt::Display) {
    let _ = tx.send(Update::Error(e.to_string()));
}

pub(super) fn send_notice(tx: &UnboundedSender<Update>, msg: impl Into<String>) {
    let _ = tx.send(Update::Notice(msg.into()));
}

pub fn plugin_model_refresh_target(
    local: &LocalPluginsSnapshot,
    changed_plugin_ids: &[&str],
) -> Option<(Option<String>, Option<String>)> {
    let mut has_tools = false;
    let mut provider_ids = BTreeSet::new();
    for id in changed_plugin_ids {
        let Some(row) = local
            .installed
            .iter()
            .find(|r| r.id == *id && r.active && r.enabled)
        else {
            continue;
        };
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
pub enum PostInstallActivationPlan {
    Noop { is_provider: bool },
    SwitchExclusive { slot: String },
    Enable { is_provider: bool },
    Disable,
}

pub fn plan_post_install_activation(
    local: &LocalPluginsSnapshot,
    plugin_id: &str,
    enable_after_install: bool,
) -> PostInstallActivationPlan {
    let Some(row) = local.installed.iter().find(|r| r.id == plugin_id) else {
        return PostInstallActivationPlan::Noop { is_provider: false };
    };
    let is_provider = row.slots.iter().any(|s| s == "provider");
    let is_on = row.active && row.enabled;
    if !enable_after_install {
        return if row.active || row.enabled {
            PostInstallActivationPlan::Disable
        } else {
            PostInstallActivationPlan::Noop { is_provider: false }
        };
    }
    if is_on {
        return PostInstallActivationPlan::Noop { is_provider };
    }
    if let Some(slot) = row
        .slots
        .iter()
        .find(|s| matches!(s.as_str(), "mcp" | "skills" | "router" | "protocol"))
    {
        PostInstallActivationPlan::SwitchExclusive { slot: slot.clone() }
    } else {
        PostInstallActivationPlan::Enable { is_provider }
    }
}

pub fn hub_model_refresh_target(
    request: &crate::hub::Request,
) -> Option<(Option<String>, Option<String>)> {
    crate::hub::model_refresh_target(request).or_else(|| match request {
        crate::hub::Request::SaveProviderStdInstance { plugin_id, id, .. } => {
            Some((Some(plugin_id.clone()), Some(id.clone())))
        }
        _ => None,
    })
}

pub struct PostProviderRefreshSpec {
    pub admin: crate::client::AdminClient,
    pub tx: UnboundedSender<Update>,
    pub plugin_id: Option<String>,
    pub provider_id: Option<String>,
}

pub fn spawn_provider_models_refresh_and_resync(spec: PostProviderRefreshSpec) {
    tokio::spawn(async move {
        let req = RefreshProviderModelsRequest {
            plugin_id: spec.plugin_id,
            provider_id: spec.provider_id,
            sync_routes: true,
        };
        if let Ok(resp) = spec.admin.refresh_provider_models(&req).await {
            let _ = spec.tx.send(Update::ProviderModels(resp));
            push_runtime_views(&spec.admin, &spec.tx).await;
        }
    });
}

fn spawn_model_refresh_target(
    gw: &ActiveGateway,
    tx: &UnboundedSender<Update>,
    plugin_id: Option<String>,
    provider_id: Option<String>,
) {
    spawn_provider_models_refresh_and_resync(PostProviderRefreshSpec {
        admin: gw.admin.clone(),
        tx: tx.clone(),
        plugin_id,
        provider_id,
    });
}

fn maybe_spawn_plugin_model_refresh(
    gw: &ActiveGateway,
    tx: &UnboundedSender<Update>,
    local: Option<&LocalPluginsSnapshot>,
    changed_plugin_ids: &[&str],
) {
    if let Some((plugin_id, provider_id)) =
        local.and_then(|l| plugin_model_refresh_target(l, changed_plugin_ids))
    {
        spawn_model_refresh_target(gw, tx, plugin_id, provider_id);
    }
}

pub(super) async fn refresh_after_plugin_mutation(
    gw: &ActiveGateway,
    is_local: bool,
    tx: &UnboundedSender<Update>,
) -> Option<LocalPluginsSnapshot> {
    let _ = tx.send(Update::Agents(fetch_agent_rows(&gw.admin).await));
    let local = push_plugins_local_snapshot(&gw.plugins, false, tx).await;
    if let Ok(s) = snapshot(&gw.admin, &gw.matrix).await {
        let _ = tx.send(s);
    }
    if is_local {
        spawn_external_skills_scan(&gw.admin, tx);
    }
    push_runtime_views(&gw.admin, tx).await;
    local
}

async fn finish_plugin_op(
    gw: &ActiveGateway,
    is_local: bool,
    tx: &UnboundedSender<Update>,
    plugin_id: &str,
    msg: String,
    refresh_models: bool,
) {
    send_notice(tx, msg);
    let local = refresh_after_plugin_mutation(gw, is_local, tx).await;
    if refresh_models {
        maybe_spawn_plugin_model_refresh(gw, tx, local.as_ref(), &[plugin_id]);
    }
}

async fn apply_dialog_result(
    gw: &ActiveGateway,
    is_local: bool,
    tx: &UnboundedSender<Update>,
    dialog: &crate::plugins::ApprovalDialogModel,
    res: zenpie_api::ApplyUpdateResult,
) {
    let msg = if res.applied {
        host_f(
            HostKey::CmdPluginUpdated,
            &[("id", &dialog.plugin_id), ("version", &dialog.to_version)],
        )
    } else {
        let rolled = res.rolled_back.unwrap_or_default();
        host_f(
            HostKey::CmdPluginUpdateRolledBack,
            &[("id", &dialog.plugin_id), ("version", &rolled)],
        )
    };
    finish_plugin_op(gw, is_local, tx, &dialog.plugin_id, msg, res.applied).await;
}

async fn run_connect_remote(
    rt: &mut WorkspaceRuntime,
    req: ConnectRemoteRequest,
    tx: &UnboundedSender<Update>,
) {
    let switch_now = req.switch_immediately;
    let _ = tx.send(Update::RemoteConnectBusy(true));
    match connect_remote_server(&rt.data_dir, rt.local_admin.as_ref(), req).await {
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
                    send_err(tx, err);
                } else if let Some(warn) = outcome.forwarding_warning {
                    send_notice(
                        tx,
                        host_f(
                            HostKey::CmdRemoteConnectedSwitchedWarn,
                            &[("name", &server_name), ("warn", &warn)],
                        ),
                    );
                } else {
                    send_notice(
                        tx,
                        host_f(
                            HostKey::CmdRemoteConnectedSwitched,
                            &[("name", &server_name)],
                        ),
                    );
                }
            } else {
                if rt.active_workspace.is_local()
                    && let Some(admin) = rt.active_admin().cloned()
                {
                    push_runtime_views(&admin, tx).await;
                    invalidate_quota_stamp(&rt.last_quota_fetch);
                    spawn_quota_refresh(
                        admin,
                        tx.clone(),
                        Arc::clone(&rt.quota_in_flight),
                        Arc::clone(&rt.last_quota_fetch),
                        (Arc::clone(&rt.workspace_gen), rt.current_gen()),
                        false,
                        false,
                        true,
                    );
                }
                send_notice(
                    tx,
                    host_f(HostKey::CmdRemoteConnected, &[("name", &server_name)]),
                );
            }
        }
        Err(err) => {
            let _ = tx.send(Update::RemoteConnectResult(Err(err.clone())));
            let _ = tx.send(Update::RemoteConnectBusy(false));
            send_err(tx, err);
        }
    }
}

pub async fn dispatch_command(
    rt: &mut WorkspaceRuntime,
    cmd: Command,
    tx: &UnboundedSender<Update>,
) -> CommandFlow {
    match cmd {
        Command::SelectWorkspaceScope(target) => {
            let needs_reconnect = target != rt.active_workspace
                || match target.remote_id() {
                    Some(id) => {
                        rt.stream.is_none() || rt.remote_health.get(id).is_some_and(|h| !h.online)
                    }
                    None => {
                        rt.local_connection == InstanceConnectionState::Disconnected
                            && !rt.local_daemon_stopped
                    }
                };
            if needs_reconnect && let Err(e) = rt.switch_workspace(target, true, tx).await {
                send_err(tx, e);
            }
        }
        Command::InstallLocalGateway => {
            if rt.local_gateway.is_installing() {
                send_notice(tx, host_t(HostKey::CmdLocalGwInstallingWait));
                return CommandFlow::Continue;
            }
            rt.local_gateway = LocalGatewayAvailability::Installing;
            rt.emit_workspace_state(tx);
            send_notice(tx, host_t(HostKey::CmdLocalGwInstalling));
            let dirs = rt.dirs.clone();
            let channel = resolve_install_channel(
                rt.gui_ota.snapshot().prefs.channel,
                env!("CARGO_PKG_VERSION"),
            );
            let bg_tx = rt.bg_tx.clone();
            tokio::spawn(async move {
                let res = install_local_gateway(&dirs, channel).await;
                let _ = bg_tx.send(BgWorkerMsg::LocalGatewayInstalled(res));
            });
        }
        Command::ConnectByPairingUri(raw) => match parse_pairing_uri(&raw) {
            Ok(parsed) => {
                let Some(admin_key) = parsed.admin_key else {
                    send_err(tx, host_t(HostKey::SessionPairingMissingKey));
                    return CommandFlow::Continue;
                };
                let req = ConnectRemoteRequest {
                    id: Some(parsed.id),
                    name: parsed.name,
                    zone: parsed.zone,
                    inference_url: parsed.inference_url,
                    admin_url: parsed.admin_url,
                    admin_key,
                    api_key: parsed.api_key,
                    allow_local_forwarding: rt.local_admin.is_some(),
                    allow_insecure_http: parsed.allow_insecure_http,
                    switch_immediately: true,
                };
                run_connect_remote(rt, req, tx).await;
            }
            Err(e) => send_err(tx, e),
        },
        Command::RefreshWorkspaceServers => {
            let data_dir = rt.data_dir.clone();
            let local_admin = rt.local_admin.clone();
            let local_stopped = rt.local_daemon_stopped;
            let local_installed = rt.local_gateway.is_available();
            let prev_version = rt.local_version.clone();
            let prev_peers = rt.local_peers.clone();
            let bg_tx = rt.bg_tx.clone();
            tokio::spawn(async move {
                let managed = super::views::load_managed_nodes(data_dir).await;
                let ((local_conn, local_version), local_peers, remote_health) = tokio::join!(
                    async {
                        if local_stopped {
                            return (InstanceConnectionState::Stopped, prev_version);
                        }
                        let Some(ref adm) = local_admin else {
                            return (
                                if local_installed {
                                    InstanceConnectionState::Disconnected
                                } else {
                                    InstanceConnectionState::NotInstalled
                                },
                                prev_version,
                            );
                        };
                        match tokio::time::timeout(std::time::Duration::from_secs(2), adm.status())
                            .await
                        {
                            Ok(Ok(st)) => (
                                InstanceConnectionState::from_safe_mode(st.safe_mode),
                                Some(st.version),
                            ),
                            _ => (InstanceConnectionState::Disconnected, prev_version),
                        }
                    },
                    async {
                        if local_stopped {
                            prev_peers
                        } else if let Some(ref adm) = local_admin {
                            adm.peers().await.unwrap_or(prev_peers)
                        } else {
                            prev_peers
                        }
                    },
                    probe_all_managed_servers(&managed),
                );
                let _ = bg_tx.send(BgWorkerMsg::ServersRefreshed {
                    managed,
                    local_peers,
                    local_conn,
                    local_version,
                    remote_health,
                });
            });
        }
        Command::ProbeManagedServer { id } => handle_probe_managed_server(rt, id, tx).await,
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
        Command::ConnectRemoteServer(req) => run_connect_remote(rt, req, tx).await,
        Command::UpdateRemoteServer(req) => handle_update_remote_server(rt, req, tx).await,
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
                    if let Some(ref local_admin) = rt.local_admin {
                        let _ = local_admin.remove_peer(&id).await;
                    }
                    rt.refresh_local_peers().await;
                    if was_active {
                        let _ = rt.switch_workspace(WorkspaceTarget::Local, false, tx).await;
                    } else {
                        rt.emit_workspace_state(tx);
                        if rt.active_workspace.is_local()
                            && let Some(admin) = rt.active_admin().cloned()
                        {
                            push_runtime_views(&admin, tx).await;
                            invalidate_quota_stamp(&rt.last_quota_fetch);
                            spawn_quota_refresh(
                                admin,
                                tx.clone(),
                                Arc::clone(&rt.quota_in_flight),
                                Arc::clone(&rt.last_quota_fetch),
                                (Arc::clone(&rt.workspace_gen), rt.current_gen()),
                                false,
                                false,
                                true,
                            );
                        }
                    }
                    send_notice(tx, host_f(HostKey::CmdRemoteRemoved, &[("id", &id)]));
                }
                Err(e) => send_err(tx, e),
            }
        }
        Command::SaveDesktopPrefs(prefs) => {
            // The window already applied the user's selection. Reapplying the startup
            // override here would race the menu refresh, even on unrelated saves.
            if let Err(e) = prefs.save(&rt.config_dir) {
                let detail = e.to_string();
                send_err(
                    tx,
                    host_f(HostKey::CmdSavePrefsFailed, &[("detail", &detail)]),
                );
            }
        }
        Command::Hub { request, reply } => {
            let Some(gw) = rt.active_gateway().cloned() else {
                let _ = reply.send((true, Err(host_t(HostKey::SessionNoServiceConnected).into())));
                rt.wake_ui();
                return CommandFlow::Continue;
            };
            dispatch_hub_command(rt, gw, *request, reply, tx).await;
        }
        Command::SaveMatrix(row) => {
            let Some(gw) = rt.require_active(tx) else {
                return CommandFlow::Continue;
            };
            match gw.matrix.set(&row).await {
                Ok(_) => {
                    let _ = tx.send(Update::Saved(row));
                }
                Err(e) => send_err(tx, e),
            }
        }
        Command::SaveMatrixBatch(rows) => {
            if !rows.is_empty() {
                let Some(gw) = rt.require_active(tx) else {
                    return CommandFlow::Continue;
                };
                match gw.matrix.set_batch(&rows).await {
                    Ok(_) => {
                        let _ = tx.send(Update::SavedBatch(rows));
                    }
                    Err(e) => send_err(tx, e),
                }
            }
        }
        Command::RemoveMatrixEntry {
            capability,
            entry_id,
        } => {
            let Some(gw) = rt.require_active(tx) else {
                return CommandFlow::Continue;
            };
            match gw.matrix.remove(capability, &entry_id).await {
                Ok(_) => {
                    if let Ok(update) = snapshot(&gw.admin, &gw.matrix).await {
                        let _ = tx.send(update);
                    }
                    send_notice(tx, host_t(HostKey::CmdStaleEntryRemoved));
                }
                Err(e) => {
                    let detail = e.to_string();
                    send_err(
                        tx,
                        host_f(HostKey::CmdRemoveEntryFailed, &[("detail", &detail)]),
                    );
                }
            }
        }
        Command::ReadSkillMarkdown { skill_id, reply } => {
            let content = match rt.active_admin() {
                Some(adm) => super::views::read_skill_markdown(adm, &skill_id).await,
                None => None,
            };
            let _ = reply.send(content);
            rt.wake_ui();
        }
        Command::PreviewAgentChanges {
            plugin_id,
            policy,
            applied,
            reply,
        } => {
            if !rt.active_workspace.is_local() {
                let _ = reply.send(Err(host_t(HostKey::SessionLocalOnlyChanges).into()));
                return CommandFlow::Continue;
            }
            let Some(admin) = rt.active_admin().cloned() else {
                let _ = reply.send(Err(host_t(HostKey::SessionNoLocalService).into()));
                return CommandFlow::Continue;
            };
            tokio::spawn(async move {
                let req = zenpie_api::AgentPreviewChangesRequest { policy, applied };
                let res = admin
                    .agent_preview_changes(&plugin_id, &req)
                    .await
                    .map_err(|e| e.to_string());
                let _ = reply.send(res);
            });
        }
        Command::Settle { reply } => {
            tokio::task::yield_now().await;
            let _ = reply.send(());
        }
        Command::DeleteRemoteSkill { id } => {
            let Some(gw) = rt.require_active(tx) else {
                return CommandFlow::Continue;
            };
            dispatch_delete_skill(&gw, rt.active_workspace.is_local(), id, tx).await;
        }
        Command::RefreshProviderQuotas | Command::EnsureProviderQuotasFresh => {
            let force = matches!(cmd, Command::RefreshProviderQuotas);
            let Some(admin) = rt.active_admin().cloned() else {
                let _ = tx.send(Update::ProviderQuotasLoading(false));
                return CommandFlow::Continue;
            };
            spawn_quota_refresh(
                admin,
                tx.clone(),
                Arc::clone(&rt.quota_in_flight),
                Arc::clone(&rt.last_quota_fetch),
                (Arc::clone(&rt.workspace_gen), rt.current_gen()),
                force,
                force,
                rt.active_workspace.is_local(),
            );
        }
        Command::RefreshProviderQuota {
            node_id,
            plugin_id,
            provider_id,
        } => {
            let Some(admin) = rt.active_admin().cloned() else {
                let _ = tx.send(Update::ProviderQuotaRefreshing {
                    node_id,
                    plugin_id,
                    provider_id,
                    loading: false,
                });
                return CommandFlow::Continue;
            };
            spawn_single_quota_refresh(
                admin,
                tx.clone(),
                (Arc::clone(&rt.workspace_gen), rt.current_gen()),
                node_id,
                plugin_id,
                provider_id,
            );
        }
        Command::EnsureProviderModelsFresh => {
            if let Some(admin) = rt.active_admin().cloned() {
                spawn_ensure_provider_models_fresh(
                    admin,
                    tx.clone(),
                    Arc::clone(&rt.models_fresh_in_flight),
                    Arc::clone(&rt.last_models_fresh_check),
                    Arc::clone(&rt.workspace_gen),
                    rt.current_gen(),
                );
            }
        }
        Command::SyncPlugins { force, mark_seen } => {
            if let Some(ctx) = rt.make_sync_ctx(tx) {
                spawn_catalog_sync(ctx, force, mark_seen);
            } else {
                let _ = tx.send(Update::CatalogSyncing(false));
            }
        }
        Command::InstallRecommendedPlugins { ids } => {
            if !ids.is_empty() {
                let Some(gw) = rt.require_active(tx) else {
                    return CommandFlow::Continue;
                };
                send_notice(tx, host_t(HostKey::CmdCorePluginsInstalling));
                match gw
                    .admin
                    .install_recommended_plugins(&InstallRecommendedRequest { ids })
                    .await
                {
                    Ok(_) => {
                        refresh_after_plugin_mutation(&gw, rt.active_workspace.is_local(), tx)
                            .await;
                        send_notice(tx, host_t(HostKey::CmdCorePluginsInstalled));
                    }
                    Err(e) => {
                        let detail = e.to_string();
                        send_err(
                            tx,
                            host_f(HostKey::CmdCorePluginsFailed, &[("detail", &detail)]),
                        );
                    }
                }
            }
        }
        Command::ApplySafePluginUpdates => {
            if let Some(ctx) = rt.make_sync_ctx(tx) {
                spawn_safe_plugin_updates(ctx, true);
            } else {
                let _ = tx.send(Update::SafePluginUpdatesRunning(false));
                send_err(tx, host_t(HostKey::SessionNoServiceConnected));
            }
        }
        Command::ClearCache => {
            let Some(gw) = rt.require_active(tx) else {
                return CommandFlow::Continue;
            };
            match gw.admin.clear_cache().await {
                Ok(res) => {
                    let kib = res.freed_bytes.div_ceil(1024).to_string();
                    send_notice(tx, host_f(HostKey::CmdCacheCleared, &[("kib", &kib)]));
                    push_runtime_views(&gw.admin, tx).await;
                    push_plugins_local(&gw.plugins, false, tx).await;
                }
                Err(e) => send_err(tx, e),
            }
        }
        Command::PreviewUpdate { id, host: h } => {
            let Some(gw) = rt.require_active(tx) else {
                let _ = tx.send(Update::PluginUpdating {
                    plugin_id: id,
                    updating: false,
                });
                return CommandFlow::Continue;
            };
            let _ = tx.send(Update::PluginUpdating {
                plugin_id: id.clone(),
                updating: true,
            });
            let _guard = PluginUpdatingGuard {
                plugin_id: id.clone(),
                tx: tx.clone(),
            };
            match gw.plugins.preview_update(&id, h).await {
                Ok(dialog) if dialog_allows_safe_auto_update(&dialog) => {
                    let sha = dialog.new_combined_sha256.clone();
                    match gw.plugins.confirm_and_apply(&dialog, &sha).await {
                        Ok(res) => {
                            apply_dialog_result(
                                &gw,
                                rt.active_workspace.is_local(),
                                tx,
                                &dialog,
                                res,
                            )
                            .await;
                        }
                        Err(e) => send_err(tx, e),
                    }
                }
                Ok(dialog) => {
                    let _ = tx.send(Update::Approval(dialog));
                }
                Err(e) => send_err(tx, e),
            }
        }
        Command::PreviewInstall {
            request_id,
            id,
            source,
            host: h,
        } => {
            let Some(gw) = rt.active_gateway().cloned() else {
                let _ = tx.send(Update::InstallPreviewFailed {
                    request_id,
                    error: host_t(HostKey::SessionNoServiceConnected).into(),
                });
                return CommandFlow::Continue;
            };
            let tx = tx.clone();
            tokio::spawn(async move {
                let msg = match gw.plugins.preview_install(&id, source.as_deref(), h).await {
                    Ok(dialog) => Update::InstallPreviewReady { request_id, dialog },
                    Err(e) => Update::InstallPreviewFailed {
                        request_id,
                        error: e.to_string(),
                    },
                };
                let _ = tx.send(msg);
            });
        }
        Command::ConfirmApply {
            dialog,
            confirmed_sha256,
            enable_after_install,
        } => {
            let Some(gw) = rt.require_active(tx) else {
                if dialog.from_version.is_some() {
                    let _ = tx.send(Update::PluginUpdating {
                        plugin_id: dialog.plugin_id,
                        updating: false,
                    });
                }
                return CommandFlow::Continue;
            };
            dispatch_confirm_apply(
                &gw,
                rt.active_workspace.is_local(),
                dialog,
                confirmed_sha256,
                enable_after_install,
                tx,
            )
            .await;
        }
        Command::Rollback { id, host: h } => {
            let Some(gw) = rt.require_active(tx) else {
                return CommandFlow::Continue;
            };
            match gw.plugins.rollback(&id, h).await {
                Ok(ver) => {
                    finish_plugin_op(
                        &gw,
                        rt.active_workspace.is_local(),
                        tx,
                        &id,
                        host_f(
                            HostKey::CmdPluginRolledBack,
                            &[("id", &id), ("version", &ver)],
                        ),
                        true,
                    )
                    .await;
                }
                Err(e) => send_err(tx, e),
            }
        }
        Command::RemovePlugin { id, host: h } => {
            let Some(gw) = rt.require_active(tx) else {
                return CommandFlow::Continue;
            };
            match gw.plugins.remove_plugin(&id, h).await {
                Ok(()) => {
                    finish_plugin_op(
                        &gw,
                        rt.active_workspace.is_local(),
                        tx,
                        &id,
                        host_f(HostKey::CmdPluginRemoved, &[("id", &id)]),
                        false,
                    )
                    .await;
                }
                Err(e) => send_err(tx, e),
            }
        }
        Command::SetPluginEnabled {
            id,
            host: h,
            enabled,
        } => {
            let Some(gw) = rt.require_active(tx) else {
                return CommandFlow::Continue;
            };
            match gw.plugins.set_enabled(&id, h, enabled).await {
                Ok(()) => {
                    let msg = host_f(
                        if enabled {
                            HostKey::CmdPluginEnabled
                        } else {
                            HostKey::CmdPluginDisabled
                        },
                        &[("id", &id)],
                    );
                    finish_plugin_op(&gw, rt.active_workspace.is_local(), tx, &id, msg, enabled)
                        .await;
                }
                Err(e) => send_err(tx, e),
            }
        }
        Command::SwitchExclusive { id, slot, host: h } => {
            let Some(gw) = rt.require_active(tx) else {
                return CommandFlow::Continue;
            };
            match gw.plugins.switch_exclusive(&id, &slot, h).await {
                Ok(()) => {
                    finish_plugin_op(
                        &gw,
                        rt.active_workspace.is_local(),
                        tx,
                        &id,
                        host_f(HostKey::CmdPluginSwitched, &[("id", &id)]),
                        false,
                    )
                    .await;
                }
                Err(e) => send_err(tx, e),
            }
        }
        Command::SetPluginPinned {
            id,
            host: h,
            pinned,
        } => {
            let Some(gw) = rt.require_active(tx) else {
                return CommandFlow::Continue;
            };
            match gw.plugins.set_pinned(&id, h, pinned).await {
                Ok(()) => {
                    send_notice(
                        tx,
                        host_f(
                            if pinned {
                                HostKey::CmdPluginPinned
                            } else {
                                HostKey::CmdPluginUnpinned
                            },
                            &[("id", &id)],
                        ),
                    );
                    push_plugins_local(&gw.plugins, false, tx).await;
                }
                Err(e) => send_err(tx, e),
            }
        }
        Command::ReloadPlugin { id, host: h } => {
            let Some(gw) = rt.require_active(tx) else {
                return CommandFlow::Continue;
            };
            match gw.plugins.reload_plugin(&id, h).await {
                Ok(()) => {
                    finish_plugin_op(
                        &gw,
                        rt.active_workspace.is_local(),
                        tx,
                        &id,
                        host_f(HostKey::CmdPluginReloaded, &[("id", &id)]),
                        true,
                    )
                    .await;
                }
                Err(e) => send_err(tx, e),
            }
        }
        Command::ConfirmPlugin {
            id,
            host: h,
            expected_sha256,
        } => {
            let Some(gw) = rt.require_active(tx) else {
                return CommandFlow::Continue;
            };
            match gw.plugins.confirm_plugin(&id, h, &expected_sha256).await {
                Ok(()) => {
                    finish_plugin_op(
                        &gw,
                        rt.active_workspace.is_local(),
                        tx,
                        &id,
                        host_f(HostKey::CmdPluginConfirmed, &[("id", &id)]),
                        true,
                    )
                    .await;
                }
                Err(e) => send_err(tx, e),
            }
        }
        Command::PluginAction { request, reply } => {
            handle_plugin_drawer_action(rt, *request, reply, tx).await;
        }
        Command::LoadPluginUi(plugin_id) => {
            if let Some(admin) = rt.active_admin().cloned() {
                spawn_load_plugin_ui(admin, tx.clone(), plugin_id);
            }
        }
        Command::LoadMcpCuratedMeta(plugin_id) => {
            if let Some(admin) = rt.active_admin().cloned() {
                super::plugin_ui::spawn_load_mcp_curated_meta(admin, tx.clone(), plugin_id);
            }
        }
        Command::LoadSkillsCuratedMeta(plugin_id) => {
            if let Some(admin) = rt.active_admin().cloned() {
                super::plugin_ui::spawn_load_skills_curated_meta(admin, tx.clone(), plugin_id);
            }
        }
        Command::LoadProtocolMeta {
            plugin_id,
            base_url,
        } => {
            if let Some(admin) = rt.active_admin().cloned() {
                super::plugin_ui::spawn_load_protocol_meta(admin, tx.clone(), plugin_id, base_url);
            }
        }
        Command::LoadCustomProviderPresets(plugin_id) => {
            if let Some(admin) = rt.active_admin().cloned() {
                super::plugin_ui::spawn_load_custom_provider_presets(admin, tx.clone(), plugin_id);
            }
        }
        Command::InvokePluginAction {
            plugin_id,
            action_id,
            payload,
        } => {
            if let Some(admin) = rt.require_active_admin(tx) {
                spawn_invoke_plugin_action(admin, tx.clone(), plugin_id, action_id, payload);
            }
        }
        other => return Box::pin(dispatch_ops_command(rt, other, tx)).await,
    }
    CommandFlow::Continue
}

async fn dispatch_hub_command(
    rt: &WorkspaceRuntime,
    gw: ActiveGateway,
    request: crate::hub::Request,
    reply: std::sync::mpsc::Sender<(bool, Result<crate::hub::Response, String>)>,
    tx: &UnboundedSender<Update>,
) {
    let is_mut = crate::hub::is_mutating(&request);
    let cred_mut = crate::hub::mutates_credentials(&request);
    let refresh_target = hub_model_refresh_target(&request);
    let mutated_keypool_plugin = match &request {
        crate::hub::Request::AddPoolKey { plugin, .. }
        | crate::hub::Request::UpdatePoolKey { plugin, .. } => Some(plugin.clone()),
        _ => None,
    };
    let admin = gw.admin;
    let matrix = gw.matrix;
    let include_remotes = rt.active_workspace.is_local();
    let quota_stamp = Arc::clone(&rt.last_quota_fetch);
    let wake_slot = rt.wake_slot.clone();
    let tx = tx.clone();
    let (tok_tx, mut tok_rx) = tokio::sync::mpsc::unbounded_channel();
    let fwd_wake = wake_slot.clone();
    tokio::spawn(async move {
        while let Some(ev) = tok_rx.recv().await {
            if reply.send(ev).is_err() {
                break;
            }
            super::notify_wake_slot(&fwd_wake);
        }
    });
    tokio::spawn(async move {
        let res = crate::hub::run(request, &admin, tok_tx).await;
        super::notify_wake_slot(&wake_slot);
        if let Some(message) = res {
            if is_mut {
                if let Ok(update) = snapshot(&admin, &matrix).await {
                    let _ = tx.send(update);
                }
                push_runtime_views(&admin, &tx).await;
                if let Some(pid) = mutated_keypool_plugin.as_deref() {
                    let (describe, status_view, error) = fetch_plugin_ui(&admin, pid).await;
                    let _ = tx.send(Update::PluginUiLoaded {
                        plugin_id: pid.to_string(),
                        describe,
                        status_view,
                        error,
                    });
                }
                if cred_mut
                    && let Ok(quotas) = admin
                        .provider_quotas_configured_with_options(true, include_remotes)
                        .await
                {
                    mark_quota_fetched(&quota_stamp, Instant::now());
                    let _ = tx.send(Update::ProviderQuotas(quotas));
                }
                if let Some((plugin_id, provider_id)) = refresh_target {
                    spawn_provider_models_refresh_and_resync(PostProviderRefreshSpec {
                        admin,
                        tx: tx.clone(),
                        plugin_id,
                        provider_id,
                    });
                }
            }
            send_notice(&tx, message);
        }
    });
}

async fn dispatch_delete_skill(
    gw: &ActiveGateway,
    is_local: bool,
    id: String,
    tx: &UnboundedSender<Update>,
) {
    match gw.admin.delete_remote_skill(&id).await {
        Ok(_) => {
            if let Ok(update) = snapshot(&gw.admin, &gw.matrix).await {
                let _ = tx.send(update);
            }
            if is_local {
                spawn_external_skills_scan(&gw.admin, tx);
            }
            send_notice(tx, host_f(HostKey::CmdSkillDeleted, &[("id", &id)]));
        }
        Err(e) => {
            let detail = e.to_string();
            send_err(
                tx,
                host_f(
                    HostKey::CmdSkillDeleteFailed,
                    &[("id", &id), ("detail", &detail)],
                ),
            );
        }
    }
}

async fn dispatch_confirm_apply(
    gw: &ActiveGateway,
    is_local: bool,
    dialog: crate::plugins::ApprovalDialogModel,
    confirmed_sha256: String,
    enable_after_install: bool,
    tx: &UnboundedSender<Update>,
) {
    let is_first_install = dialog.from_version.is_none();
    let _updating_guard = (!is_first_install).then(|| {
        let _ = tx.send(Update::PluginUpdating {
            plugin_id: dialog.plugin_id.clone(),
            updating: true,
        });
        PluginUpdatingGuard {
            plugin_id: dialog.plugin_id.clone(),
            tx: tx.clone(),
        }
    });
    let apply_enable = is_first_install.then_some(enable_after_install);
    let res = match gw
        .plugins
        .confirm_and_apply_with_enable(&dialog, &confirmed_sha256, apply_enable)
        .await
    {
        Ok(r) => r,
        Err(e) => {
            send_err(tx, e);
            return;
        }
    };
    let mut enabled_provider = false;
    let mut activation_err = None;
    if res.applied
        && is_first_install
        && let Ok(local) = gw.plugins.local_snapshot().await
    {
        match plan_post_install_activation(&local, &dialog.plugin_id, enable_after_install) {
            PostInstallActivationPlan::SwitchExclusive { slot } => {
                activation_err = gw
                    .plugins
                    .switch_exclusive(&dialog.plugin_id, &slot, dialog.host)
                    .await
                    .err()
                    .map(|e| e.to_string());
            }
            PostInstallActivationPlan::Enable { is_provider } => {
                enabled_provider = is_provider;
                activation_err = gw
                    .plugins
                    .set_enabled(&dialog.plugin_id, dialog.host, true)
                    .await
                    .err()
                    .map(|e| e.to_string());
            }
            PostInstallActivationPlan::Disable => {
                activation_err = gw
                    .plugins
                    .set_enabled(&dialog.plugin_id, dialog.host, false)
                    .await
                    .err()
                    .map(|e| e.to_string());
            }
            PostInstallActivationPlan::Noop { is_provider } => {
                enabled_provider = enable_after_install && is_provider;
            }
        }
    }
    let local_after = refresh_after_plugin_mutation(gw, is_local, tx).await;
    if enabled_provider && activation_err.is_none() {
        let _ = tx.send(Update::ProviderPluginInstalled {
            plugin_id: dialog.plugin_id.clone(),
        });
    }
    if res.applied && activation_err.is_none() {
        let target = local_after
            .as_ref()
            .and_then(|local| plugin_model_refresh_target(local, &[dialog.plugin_id.as_str()]))
            .or_else(|| enabled_provider.then(|| (Some(dialog.plugin_id.clone()), None)));
        if let Some((plugin_id, provider_id)) = target {
            spawn_model_refresh_target(gw, tx, plugin_id, provider_id);
        }
    }
    let msg = if !res.applied {
        let rolled = res.rolled_back.unwrap_or_default();
        host_f(
            HostKey::CmdPluginUpdateRolledBack,
            &[("id", &dialog.plugin_id), ("version", &rolled)],
        )
    } else if let Some(err) = activation_err {
        let action = host_t(if enable_after_install {
            HostKey::CmdPluginEnableVerb
        } else {
            HostKey::CmdPluginKeepDisabledVerb
        });
        host_f(
            HostKey::CmdPluginInstalledActivateFailed,
            &[
                ("id", &dialog.plugin_id),
                ("version", &dialog.to_version),
                ("action", action),
                ("detail", &err),
            ],
        )
    } else if enabled_provider {
        host_f(
            HostKey::CmdPluginProviderInstalled,
            &[("id", &dialog.plugin_id)],
        )
    } else if is_first_install && enable_after_install {
        host_f(
            HostKey::CmdPluginInstalledEnabled,
            &[("id", &dialog.plugin_id), ("version", &dialog.to_version)],
        )
    } else if is_first_install {
        host_f(
            HostKey::CmdPluginInstalledDisabled,
            &[("id", &dialog.plugin_id), ("version", &dialog.to_version)],
        )
    } else {
        host_f(
            HostKey::CmdPluginUpdated,
            &[("id", &dialog.plugin_id), ("version", &dialog.to_version)],
        )
    };
    send_notice(tx, msg);
}
