use std::collections::BTreeMap;
use std::sync::Arc;

use tokio::sync::mpsc::UnboundedSender;
use zenpie_api::{
    AdoptExternalSkillRequest, AgentSyncPolicy, ExternalSkillCleanupRequest,
    LocalImportProbeRequest, ModelPolicyDto, NetworkTestRequest, SkillsBatchInstallRequest,
    SyncGatewaySnapshot, WebSearchMode,
};

use super::commands::{CommandFlow, send_err, send_notice};
use super::remote::probe_all_managed_servers;
use super::views::{
    clear_gui_log_files, fetch_agent_rows, list_gui_log_files, load_gateway_log_files,
    load_managed_nodes, open_directory_in_explorer, push_global_rules, push_runtime_views,
    read_gui_log_tail, snapshot, spawn_external_skills_scan,
};
use super::worker::{ActiveGateway, WorkspaceRuntime};
use super::{Command, LogSource, Update};
use crate::client::AdminClient;
use crate::i18n::{HostKey, Locale, current_locale, host_f, host_t};
use crate::local_gateway::{inspect_gateway_cli, install_gateway_cli, uninstall_gateway_cli};

async fn refresh_after_remote_sync(
    rt: &mut WorkspaceRuntime,
    gw: &ActiveGateway,
    tx: &UnboundedSender<Update>,
) {
    rt.managed_nodes = load_managed_nodes(rt.data_dir.clone()).await;
    rt.refresh_local_peers().await;
    rt.remote_health = probe_all_managed_servers(&rt.managed_nodes).await;
    rt.emit_workspace_state(tx);
    push_global_rules(&gw.admin, tx).await;
    let _ = tx.send(Update::Agents(fetch_agent_rows(&gw.admin).await));
    if let Ok(s) = snapshot(&gw.admin, &gw.matrix).await {
        let _ = tx.send(s);
    }
}

fn format_pending_sync_plugins_notice(pending: &[String]) -> Option<String> {
    let ids: Vec<&str> = pending
        .iter()
        .map(String::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if ids.is_empty() {
        return None;
    }
    let count = ids.len().to_string();
    let sep = if current_locale() == Locale::ZhCn {
        "、"
    } else {
        ", "
    };
    let names = ids.join(sep);
    Some(host_f(
        HostKey::SyncPendingPlugins,
        &[("count", &count), ("names", &names)],
    ))
}

async fn install_and_notify_pending(
    admin: &AdminClient,
    tx: &UnboundedSender<Update>,
    pending: &[String],
) {
    let Some(notice) = format_pending_sync_plugins_notice(pending) else {
        return;
    };
    if let Ok(st) = admin.sync_status().await {
        let _ = tx.send(Update::Sync(st));
    }
    send_notice(tx, notice);
}

async fn run_external_cleanup(
    admin: &AdminClient,
    tx: &UnboundedSender<Update>,
    err_prefix: &str,
    req: ExternalSkillCleanupRequest,
    label: &str,
    on_ok: fn(zenpie_x::json::Value, &str) -> String,
) {
    match admin.cleanup_external_skill(&req).await {
        Ok(val) => {
            spawn_external_skills_scan(admin, tx);
            send_notice(tx, on_ok(val, label));
        }
        Err(e) => {
            let colon = if current_locale() == Locale::ZhCn {
                "："
            } else {
                ": "
            };
            send_err(tx, format!("{err_prefix}{colon}{e}"));
        }
    }
}

async fn refresh_cli_info(rt: &WorkspaceRuntime, tx: &UnboundedSender<Update>) {
    let dirs = rt.dirs.clone();
    let explicit = rt.explicit_gateway_bin.clone();
    let info = tokio::task::spawn_blocking(move || inspect_gateway_cli(&dirs, explicit.as_deref()))
        .await
        .unwrap_or_default();
    let _ = tx.send(Update::CliInstallInfo(info));
}

pub async fn dispatch_sync_and_io_command(
    rt: &mut WorkspaceRuntime,
    cmd: Command,
    tx: &UnboundedSender<Update>,
) -> CommandFlow {
    match cmd {
        Command::SetLogSource(source) => {
            dispatch_load_log_files(rt, source, tx);
        }
        Command::LoadLogFiles(source) => {
            dispatch_load_log_files(rt, source, tx);
        }
        Command::LoadLogTail {
            source,
            file,
            lines,
        } => {
            dispatch_load_log_tail(rt, source, file, lines, tx);
        }
        Command::ClearLogs(source) => {
            dispatch_clear_logs(rt, source, tx).await;
        }
        Command::OpenLogsDir => {
            let dir = rt.dirs.logs.clone();
            let res = tokio::task::spawn_blocking(move || open_directory_in_explorer(&dir))
                .await
                .map_err(|e| {
                    let detail = e.to_string();
                    host_f(HostKey::SyncOpenLogsTaskError, &[("detail", &detail)])
                })
                .and_then(|r| r);
            match res {
                Ok(()) => {
                    let dir = rt.dirs.logs.display().to_string();
                    send_notice(tx, host_f(HostKey::SyncOpenedLogsDir, &[("dir", &dir)]));
                }
                Err(e) => send_err(tx, e),
            }
        }
        Command::StartOAuthLoopback { request, reply } => {
            let wake_slot = rt.wake_slot.clone();
            rt.oauth_loopback.spawn_start(
                request,
                reply,
                Arc::new(move || super::notify_wake_slot(&wake_slot)),
            );
        }
        Command::CancelOAuthLoopback { session_id } => {
            rt.oauth_loopback.cancel(&session_id);
        }
        Command::RefreshCliInstall => refresh_cli_info(rt, tx).await,
        Command::InstallCli => {
            let _ = tx.send(Update::CliInstallBusy(true));
            let dirs = rt.dirs.clone();
            let explicit = rt.explicit_gateway_bin.clone();
            let res = tokio::task::spawn_blocking(move || {
                install_gateway_cli(&dirs, explicit.as_deref())
            })
            .await
            .map_err(|e| {
                let detail = e.to_string();
                host_f(HostKey::SyncCliInstallTaskError, &[("detail", &detail)])
            })
            .and_then(|r| r);
            match res {
                Ok(info) => {
                    let target = info
                        .install_path
                        .as_ref()
                        .map(|p| p.display().to_string())
                        .unwrap_or_else(|| "PATH".to_string());
                    let _ = tx.send(Update::CliInstallInfo(info));
                    let msg = host_f(
                        if cfg!(target_os = "windows") {
                            HostKey::SyncCliInstalledPath
                        } else {
                            HostKey::SyncCliInstalled
                        },
                        &[("target", &target)],
                    );
                    send_notice(tx, msg);
                }
                Err(e) => {
                    refresh_cli_info(rt, tx).await;
                    send_err(tx, host_f(HostKey::SyncCliInstallFailed, &[("detail", &e)]));
                }
            }
            let _ = tx.send(Update::CliInstallBusy(false));
        }
        Command::UninstallCli => {
            let _ = tx.send(Update::CliInstallBusy(true));
            let dirs = rt.dirs.clone();
            let explicit = rt.explicit_gateway_bin.clone();
            let res = tokio::task::spawn_blocking(move || {
                uninstall_gateway_cli(&dirs, explicit.as_deref())
            })
            .await
            .map_err(|e| {
                let detail = e.to_string();
                host_f(HostKey::SyncCliUninstallTaskError, &[("detail", &detail)])
            })
            .and_then(|r| r);
            match res {
                Ok(info) => {
                    let _ = tx.send(Update::CliInstallInfo(info));
                    send_notice(
                        tx,
                        host_t(if cfg!(target_os = "windows") {
                            HostKey::SyncCliUninstalledPath
                        } else {
                            HostKey::SyncCliUninstalledLink
                        }),
                    );
                }
                Err(e) => {
                    refresh_cli_info(rt, tx).await;
                    send_err(
                        tx,
                        host_f(HostKey::SyncCliUninstallFailed, &[("detail", &e)]),
                    );
                }
            }
            let _ = tx.send(Update::CliInstallBusy(false));
        }
        #[cfg(windows)]
        Command::RecreateWindowsShortcuts => {
            run_recreate_windows_shortcuts(tx).await;
        }
        Command::CloseForTray => {
            return CommandFlow::Break;
        }
        Command::SyncFetch => {
            let Some(admin) = rt.require_active_admin(tx) else {
                return CommandFlow::Continue;
            };
            match admin.sync_fetch().await {
                Ok(st) => {
                    let pull = st.remote_ahead.len().to_string();
                    let push = st.local_ahead.len().to_string();
                    let msg = if st.conflicts.is_empty() {
                        host_f(HostKey::SyncFetchDone, &[("pull", &pull), ("push", &push)])
                    } else {
                        let conflicts = st.conflicts.len().to_string();
                        host_f(
                            HostKey::SyncFetchDoneConflicts,
                            &[("pull", &pull), ("push", &push), ("conflicts", &conflicts)],
                        )
                    };
                    let _ = tx.send(Update::Sync(st));
                    send_notice(tx, msg);
                }
                Err(e) => send_err(tx, e),
            }
        }
        Command::SyncPull { apply } => {
            let Some(gw) = rt.require_active(tx) else {
                return CommandFlow::Continue;
            };
            match gw.admin.sync_pull(apply).await {
                Ok(res) => {
                    let msg = if !res.conflicts.is_empty() {
                        let count = res.conflicts.len().to_string();
                        host_f(HostKey::SyncPullPausedConflicts, &[("count", &count)])
                    } else if res.applied {
                        let count = res.applied_files.len().to_string();
                        host_f(HostKey::SyncPullApplied, &[("count", &count)])
                    } else {
                        let count = res.remote_ahead.len().to_string();
                        host_f(HostKey::SyncPullPreview, &[("count", &count)])
                    };
                    send_notice(tx, msg);
                    if res.applied {
                        refresh_after_remote_sync(rt, &gw, tx).await;
                        install_and_notify_pending(&gw.admin, tx, &res.pending_install_plugins)
                            .await;
                    }
                    push_runtime_views(&gw.admin, tx).await;
                }
                Err(e) => send_err(tx, e),
            }
        }
        Command::SyncPush { message } => {
            let Some(gw) = rt.require_active(tx) else {
                return CommandFlow::Continue;
            };
            match gw.admin.sync_push(message.as_deref()).await {
                Ok(res) => {
                    let pulled = res.auto_merged_remote_files.len();
                    let pushed = res.pushed_files.len();
                    let msg = if !res.conflicts.is_empty() {
                        let count = res.conflicts.len().to_string();
                        host_f(HostKey::SyncPushPausedConflicts, &[("count", &count)])
                    } else {
                        let pushed_s = pushed.to_string();
                        let pulled_s = pulled.to_string();
                        match (res.pushed, pulled) {
                            (true, 0) => host_f(HostKey::SyncPushOnly, &[("pushed", &pushed_s)]),
                            (true, _) => host_f(
                                HostKey::SyncPushAndPull,
                                &[("pushed", &pushed_s), ("pulled", &pulled_s)],
                            ),
                            (false, y) if y > 0 => {
                                host_f(HostKey::SyncPulledAuto, &[("pulled", &pulled_s)])
                            }
                            _ => host_t(HostKey::SyncUpToDate).into(),
                        }
                    };
                    send_notice(tx, msg);
                    if pulled > 0 {
                        refresh_after_remote_sync(rt, &gw, tx).await;
                        let pending = gw
                            .admin
                            .sync_status()
                            .await
                            .map(|st| st.pending_install_plugins)
                            .unwrap_or_default();
                        install_and_notify_pending(&gw.admin, tx, &pending).await;
                    }
                    push_runtime_views(&gw.admin, tx).await;
                }
                Err(e) => send_err(tx, e),
            }
        }
        Command::SyncResolve { path, choice } => {
            let Some(admin) = rt.require_active_admin(tx) else {
                return CommandFlow::Continue;
            };
            match admin.sync_resolve(&path, choice).await {
                Ok(st) => {
                    let _ = tx.send(Update::Sync(st));
                    send_notice(tx, host_f(HostKey::SyncConflictResolved, &[("path", &path)]));
                }
                Err(e) => send_err(tx, e),
            }
        }
        Command::SyncUpdateConfig(cfg) => {
            let Some(admin) = rt.require_active_admin(tx) else {
                return CommandFlow::Continue;
            };
            match admin.put_sync_config(&cfg).await {
                Ok(resp) => {
                    if let Some(phrase) = resp.generated_sync_key {
                        let _ = tx.send(Update::GeneratedSyncKey(phrase));
                    }
                    send_notice(tx, host_t(HostKey::SyncConfigSaved));
                    if let Ok(st) = admin.sync_status().await {
                        let _ = tx.send(Update::Sync(st));
                    }
                }
                Err(e) => send_err(tx, e),
            }
        }
        Command::SyncTestConnection { request, reply } => {
            let Some(admin) = rt.active_admin().cloned() else {
                let _ = reply.send(Err(host_t(HostKey::SessionNoServiceConnected).into()));
                rt.wake_ui();
                return CommandFlow::Continue;
            };
            let wake_slot = rt.wake_slot.clone();
            tokio::spawn(async move {
                let _ = reply.send(admin.sync_test(&request).await.map_err(|e| e.to_string()));
                super::notify_wake_slot(&wake_slot);
            });
        }
        Command::SyncExportSnapshot {
            include_secrets,
            reply,
        } => {
            let out = match rt.active_admin() {
                Some(admin) => admin
                    .sync_export(include_secrets)
                    .await
                    .map_err(|e| e.to_string())
                    .and_then(|snap| {
                        zenpie_x::json::to_string_pretty(&snap).map_err(|e| e.to_string())
                    }),
                None => Err(host_t(HostKey::SessionNoServiceConnected).into()),
            };
            let _ = reply.send(out);
            rt.wake_ui();
        }
        Command::SyncImportSnapshot { json, reply } => {
            let Some(gw) = rt.active_gateway().cloned() else {
                let _ = reply.send(Err(host_t(HostKey::SessionNoServiceConnected).into()));
                rt.wake_ui();
                return CommandFlow::Continue;
            };
            let parsed = zenpie_x::json::from_str::<SyncGatewaySnapshot>(&json).map_err(|e| {
                let detail = e.to_string();
                host_f(HostKey::SyncSnapshotInvalidJson, &[("detail", &detail)])
            });
            let out = match parsed {
                Ok(snap) => match gw.admin.sync_import(&snap).await {
                    Ok(res) => {
                        let items = res.applied_files.len().to_string();
                        let secrets = res.imported_secrets.to_string();
                        let msg = host_f(
                            HostKey::SyncSnapshotImported,
                            &[("items", &items), ("secrets", &secrets)],
                        );
                        install_and_notify_pending(&gw.admin, tx, &res.pending_install_plugins)
                            .await;
                        refresh_after_remote_sync(rt, &gw, tx).await;
                        push_runtime_views(&gw.admin, tx).await;
                        send_notice(tx, msg.clone());
                        Ok(msg)
                    }
                    Err(e) => Err(e.to_string()),
                },
                Err(e) => Err(e),
            };
            let _ = reply.send(out);
            rt.wake_ui();
        }
        Command::SaveRouterConfig(cfg) => {
            let Some(admin) = rt.require_active_admin(tx) else {
                return CommandFlow::Continue;
            };
            match admin.put_router_config(&cfg).await {
                Ok(_) => {
                    push_runtime_views(&admin, tx).await;
                    send_notice(tx, host_t(HostKey::SyncRoutesSaved));
                }
                Err(e) => {
                    let detail = e.to_string();
                    send_err(
                        tx,
                        host_f(HostKey::SyncRoutesSaveFailed, &[("detail", &detail)]),
                    );
                }
            }
        }
        Command::UpdateProviderModelsSelection(req) => {
            let Some(admin) = rt.require_active_admin(tx) else {
                return CommandFlow::Continue;
            };
            match admin.put_provider_models_selection(&req).await {
                Ok(resp) => {
                    let _ = tx.send(Update::ProviderModels(resp));
                    push_runtime_views(&admin, tx).await;
                    send_notice(tx, host_t(HostKey::SyncModelTogglesUpdated));
                }
                Err(e) => {
                    let detail = e.to_string();
                    send_err(
                        tx,
                        host_f(HostKey::SyncModelTogglesFailed, &[("detail", &detail)]),
                    );
                }
            }
        }
        Command::UpdateProviderCustomModels(req) => {
            let Some(admin) = rt.require_active_admin(tx) else {
                return CommandFlow::Continue;
            };
            match admin.put_provider_custom_models(&req).await {
                Ok(resp) => {
                    let _ = tx.send(Update::ProviderModels(resp));
                    push_runtime_views(&admin, tx).await;
                    send_notice(tx, host_t(HostKey::SyncCustomModelsUpdated));
                }
                Err(e) => {
                    let detail = e.to_string();
                    send_err(
                        tx,
                        host_f(HostKey::SyncCustomModelsFailed, &[("detail", &detail)]),
                    );
                }
            }
        }
        Command::SaveModelPolicy(policy) => {
            let Some(gw) = rt.require_active(tx) else {
                return CommandFlow::Continue;
            };
            dispatch_save_model_policy(&gw, policy, tx).await;
        }
        Command::SetWebSearchMode(mode) => {
            let Some(admin) = rt.require_active_admin(tx) else {
                return CommandFlow::Continue;
            };
            let mut policy = match admin.web_search_policy().await {
                Ok(p) => p,
                Err(e) => {
                    let detail = e.to_string();
                    send_err(
                        tx,
                        host_f(HostKey::SyncWebSearchLoadFailed, &[("detail", &detail)]),
                    );
                    return CommandFlow::Continue;
                }
            };
            policy.mode = mode;
            match admin.put_web_search_policy(&policy).await {
                Ok(saved) => {
                    let label = host_t(match saved.mode {
                        WebSearchMode::NativeOnly => HostKey::SyncWebSearchNativeOnly,
                        WebSearchMode::Emulate => HostKey::SyncWebSearchEmulate,
                        WebSearchMode::Off => HostKey::SyncWebSearchOff,
                        _ => HostKey::SyncWebSearchAuto,
                    });
                    let _ = tx.send(Update::WebSearchPolicy(saved));
                    push_runtime_views(&admin, tx).await;
                    send_notice(
                        tx,
                        host_f(HostKey::SyncWebSearchSaved, &[("label", label)]),
                    );
                }
                Err(e) => {
                    let detail = e.to_string();
                    send_err(
                        tx,
                        host_f(HostKey::SyncWebSearchSaveFailed, &[("detail", &detail)]),
                    );
                }
            }
        }
        Command::LoadNetworkConfig => {
            let Some(admin) = rt.active_admin().cloned() else {
                return CommandFlow::Continue;
            };
            match admin.network_config().await {
                Ok(cfg) => {
                    let _ = tx.send(Update::NetworkConfig(cfg));
                }
                Err(e) => {
                    let detail = e.to_string();
                    send_err(
                        tx,
                        host_f(HostKey::SyncNetworkLoadFailed, &[("detail", &detail)]),
                    );
                }
            }
        }
        Command::SaveNetworkConfig(cfg) => {
            let Some(admin) = rt.require_active_admin(tx) else {
                return CommandFlow::Continue;
            };
            match admin.put_network_config(&cfg).await {
                Ok(saved) => {
                    let _ = tx.send(Update::NetworkConfig(saved));
                    send_notice(tx, host_t(HostKey::SyncNetworkSaved));
                }
                Err(e) => {
                    let detail = e.to_string();
                    send_err(
                        tx,
                        host_f(HostKey::SyncNetworkSaveFailed, &[("detail", &detail)]),
                    );
                }
            }
        }
        Command::SetProviderProtocol(req) => {
            let Some(admin) = rt.require_active_admin(tx) else {
                return CommandFlow::Continue;
            };
            match admin.set_provider_protocol(&req).await {
                Ok(_) => {
                    let label = req
                        .protocol
                        .as_deref()
                        .filter(|s| !s.trim().is_empty() && !s.eq_ignore_ascii_case("auto"))
                        .unwrap_or_else(|| host_t(HostKey::SyncUpstreamAuto));
                    send_notice(tx, host_f(HostKey::SyncUpstreamSaved, &[("label", label)]));
                    push_runtime_views(&admin, tx).await;
                }
                Err(e) => {
                    let detail = e.to_string();
                    send_err(
                        tx,
                        host_f(HostKey::SyncUpstreamSaveFailed, &[("detail", &detail)]),
                    );
                }
            }
        }
        Command::TestNetworkProxy {
            config,
            test_url,
            target,
            proxy_url,
        } => {
            let Some(t_admin) = rt.require_active_admin(tx) else {
                return CommandFlow::Continue;
            };
            let _ = tx.send(Update::NetworkTesting(true));
            let t_tx = tx.clone();
            tokio::spawn(async move {
                let req = NetworkTestRequest {
                    config,
                    test_url,
                    target,
                    proxy_url,
                };
                match t_admin.test_network_proxy(&req).await {
                    Ok(res) => {
                        let status = res.status.to_string();
                        let ms = res.latency_ms.to_string();
                        send_notice(
                            &t_tx,
                            host_f(
                                HostKey::SyncProxyTestOk,
                                &[("status", &status), ("ms", &ms), ("mode", &res.source)],
                            ),
                        );
                        let _ = t_tx.send(Update::NetworkTestResult(Ok(res)));
                    }
                    Err(e) => {
                        let msg = e.to_string();
                        let _ = t_tx.send(Update::NetworkTestResult(Err(msg.clone())));
                        send_err(
                            &t_tx,
                            host_f(HostKey::SyncProxyTestFailed, &[("detail", &msg)]),
                        );
                    }
                }
                let _ = t_tx.send(Update::NetworkTesting(false));
            });
        }
        Command::ScanExternalSkills => {
            if !rt.active_workspace.is_local() {
                let _ = tx.send(Update::ExternalSkills(Vec::new()));
                let _ = tx.send(Update::ExternalSkillsLoading(false));
            } else if let Some(admin) = rt.active_admin() {
                spawn_external_skills_scan(admin, tx);
            } else {
                let _ = tx.send(Update::ExternalSkills(Vec::new()));
                let _ = tx.send(Update::ExternalSkillsLoading(false));
            }
        }
        Command::UpdateSkillsSafe => {
            let Some(admin) = rt.local_admin.clone() else {
                send_err(tx, host_t(HostKey::SyncSkillsLocalDisconnected));
                return CommandFlow::Continue;
            };
            let matrix = rt
                .active_gateway()
                .map(|gw| gw.matrix.clone())
                .unwrap_or_else(|| crate::matrix::Matrix::new(admin.clone()));
            if rt
                .skills_update_in_flight
                .swap(true, std::sync::atomic::Ordering::AcqRel)
            {
                send_notice(tx, host_t(HostKey::SyncSkillsChecking));
            } else {
                let flag = Arc::clone(&rt.skills_update_in_flight);
                let is_local = rt.active_workspace.is_local();
                let tx = tx.clone();
                let _ = tx.send(Update::SkillsUpdating(true));
                tokio::spawn(async move {
                    struct Guard(Arc<std::sync::atomic::AtomicBool>, UnboundedSender<Update>);
                    impl Drop for Guard {
                        fn drop(&mut self) {
                            self.0.store(false, std::sync::atomic::Ordering::Release);
                            let _ = self.1.send(Update::SkillsUpdating(false));
                        }
                    }
                    let _guard = Guard(flag, tx.clone());
                    match admin.update_skills_safe().await {
                        Ok(res) => {
                            let bound = res.bound.len();
                            let updated = res.updated.len();
                            let review = res.needs_review.len();
                            let failed = res.failed.len();
                            if is_local && (bound > 0 || updated > 0) {
                                if let Ok(s) = snapshot(&admin, &matrix).await {
                                    let _ = tx.send(s);
                                }
                                spawn_external_skills_scan(&admin, &tx);
                            }
                            let msg = match (bound, updated, review, failed) {
                                (0, 0, 0, 0) => host_t(HostKey::SyncSkillsAllUpToDate).into(),
                                _ => {
                                    let mut parts = Vec::new();
                                    if bound > 0 {
                                        let count = bound.to_string();
                                        parts.push(host_f(
                                            HostKey::SyncSkillsBound,
                                            &[("count", &count)],
                                        ));
                                    }
                                    if updated > 0 {
                                        let count = updated.to_string();
                                        parts.push(host_f(
                                            HostKey::SyncSkillsUpdated,
                                            &[("count", &count)],
                                        ));
                                    }
                                    if review > 0 {
                                        let count = review.to_string();
                                        parts.push(host_f(
                                            HostKey::SyncSkillsNeedReview,
                                            &[("count", &count)],
                                        ));
                                    }
                                    if failed > 0 {
                                        let count = failed.to_string();
                                        parts.push(host_f(
                                            HostKey::SyncSkillsCheckFailedCount,
                                            &[("count", &count)],
                                        ));
                                    }
                                    let sep = if current_locale() == Locale::ZhCn {
                                        "，"
                                    } else {
                                        ", "
                                    };
                                    parts.join(sep)
                                }
                            };
                            send_notice(&tx, msg);
                        }
                        Err(e) => {
                            let detail = e.to_string();
                            send_err(
                                &tx,
                                host_f(HostKey::SyncSkillsCheckFailed, &[("detail", &detail)]),
                            );
                        }
                    }
                });
            }
        }
        Command::AdoptExternalSkill(req) => {
            let Some(gw) = rt.require_active(tx) else {
                return CommandFlow::Continue;
            };
            dispatch_adopt_external_skill(&gw, req, tx).await;
        }
        Command::ImportSkillFiles { request, reply } => {
            let Some(gw) = rt.active_gateway().cloned() else {
                let _ = reply.send(Err(host_t(HostKey::SessionNoServiceConnected).into()));
                return CommandFlow::Continue;
            };
            let is_local = rt.active_workspace.is_local();
            let done = dispatch_import_skill_files(&gw, is_local, request, tx).await;
            let _ = reply.send(done);
        }
        Command::RemoveBrokenExternalLink(path) => {
            let Some(admin) = rt.require_active_admin(tx) else {
                return CommandFlow::Continue;
            };
            let display = path.display().to_string();
            run_external_cleanup(
                &admin,
                tx,
                host_t(HostKey::SyncCleanupBrokenLinkFailed),
                ExternalSkillCleanupRequest::RemoveBrokenLink { path },
                &display,
                |_, d| host_f(HostKey::SyncCleanedBrokenLink, &[("detail", d)]),
            )
            .await;
        }
        Command::RemoveInvalidLocalSkill(path) => {
            let Some(admin) = rt.require_active_admin(tx) else {
                return CommandFlow::Continue;
            };
            let display = path.display().to_string();
            run_external_cleanup(
                &admin,
                tx,
                host_t(HostKey::SyncDeleteInvalidDirFailed),
                ExternalSkillCleanupRequest::RemoveInvalidLocal { path },
                &display,
                |_, d| host_f(HostKey::SyncDeletedInvalidDir, &[("detail", d)]),
            )
            .await;
        }
        Command::DeleteExternalSkill { name, paths } => {
            let Some(admin) = rt.require_active_admin(tx) else {
                return CommandFlow::Continue;
            };
            let label = name.clone();
            let err_prefix = host_f(HostKey::SyncDeleteUnmanagedFailed, &[("name", &name)]);
            run_external_cleanup(
                &admin,
                tx,
                &err_prefix,
                ExternalSkillCleanupRequest::DeleteExternal { name, paths },
                &label,
                |val, l| {
                    let count = val
                        .get("removed")
                        .and_then(zenpie_x::json::Value::as_u64)
                        .unwrap_or(1);
                    if count > 1 {
                        let count_s = count.to_string();
                        host_f(
                            HostKey::SyncDeletedUnmanagedCount,
                            &[("label", l), ("count", &count_s)],
                        )
                    } else {
                        host_f(HostKey::SyncDeletedUnmanaged, &[("label", l)])
                    }
                },
            )
            .await;
        }
        Command::SkillsBatchInstall {
            discovery_id,
            plugin,
            paths,
            agents,
            reply,
        } => {
            let Some(gw) = rt.active_gateway().cloned() else {
                let _ = reply.send(Err(host_t(HostKey::SessionNoServiceConnected).into()));
                rt.wake_ui();
                return CommandFlow::Continue;
            };
            let wake_slot = rt.wake_slot.clone();
            let tx = tx.clone();
            tokio::spawn(async move {
                let req = SkillsBatchInstallRequest {
                    discovery_id,
                    plugin,
                    paths,
                    agents,
                };
                let res = gw
                    .admin
                    .skills_batch_install(&req)
                    .await
                    .map_err(|e| e.to_string());
                if let Ok(ref ok) = res
                    && !ok.installed.is_empty()
                    && let Ok(up) = snapshot(&gw.admin, &gw.matrix).await
                {
                    let _ = tx.send(up);
                }
                let _ = reply.send(res);
                super::notify_wake_slot(&wake_slot);
            });
        }
        Command::ProbeLocalImport {
            plugin_id,
            authorize_response,
            reply,
        } => {
            if !rt.active_workspace.is_local() {
                let _ = reply.send(Err(host_t(HostKey::SyncProbeLocalImportLocalOnly).into()));
                rt.wake_ui();
                return CommandFlow::Continue;
            }
            let Some(admin) = rt.active_admin().cloned() else {
                let _ = reply.send(Err(host_t(HostKey::SessionNoServiceConnected).into()));
                rt.wake_ui();
                return CommandFlow::Continue;
            };
            let wake_slot = rt.wake_slot.clone();
            tokio::spawn(async move {
                let res = admin
                    .local_import_probe(&LocalImportProbeRequest {
                        plugin_id,
                        authorize_response,
                    })
                    .await
                    .map_err(|e| e.to_string());
                let _ = reply.send(res);
                super::notify_wake_slot(&wake_slot);
            });
        }
        _ => {}
    }
    CommandFlow::Continue
}

fn dispatch_load_log_files(rt: &WorkspaceRuntime, source: LogSource, tx: &UnboundedSender<Update>) {
    match source {
        LogSource::Gateway => {
            let Some(admin) = rt.active_admin().cloned() else {
                let _ = tx.send(Update::GatewayLogFiles(Vec::new()));
                return;
            };
            let l_tx = tx.clone();
            tokio::spawn(async move {
                let _ = l_tx.send(Update::GatewayLogFiles(
                    load_gateway_log_files(&admin).await,
                ));
            });
        }
        LogSource::Gui => {
            let dir = rt.dirs.logs.clone();
            let l_tx = tx.clone();
            tokio::spawn(async move {
                let files = tokio::task::spawn_blocking(move || list_gui_log_files(&dir))
                    .await
                    .unwrap_or_default();
                let _ = l_tx.send(Update::GuiLogFiles(files));
            });
        }
    }
}

fn dispatch_load_log_tail(
    rt: &WorkspaceRuntime,
    source: LogSource,
    file: String,
    lines: usize,
    tx: &UnboundedSender<Update>,
) {
    let max_lines = if lines == 0 { 200 } else { lines.min(5000) };
    let _ = tx.send(Update::LogTailLoading(true));
    let l_tx = tx.clone();
    match source {
        LogSource::Gateway => {
            let Some(admin) = rt.active_admin().cloned() else {
                let _ = l_tx.send(Update::LogTailLoading(false));
                send_err(&l_tx, host_t(HostKey::SyncGwLogsDisconnected));
                return;
            };
            tokio::spawn(async move {
                match admin.log_tail(&file, max_lines).await {
                    Ok(resp) => {
                        let _ = l_tx.send(Update::LogTail {
                            source: LogSource::Gateway,
                            file,
                            content: resp.content,
                        });
                    }
                    Err(e) => {
                        let detail = e.to_string();
                        send_err(
                            &l_tx,
                            host_f(
                                HostKey::SyncReadGwLogFailed,
                                &[("file", &file), ("detail", &detail)],
                            ),
                        );
                    }
                }
                let _ = l_tx.send(Update::LogTailLoading(false));
            });
        }
        LogSource::Gui => {
            let dir = rt.dirs.logs.clone();
            tokio::spawn(async move {
                let fname = file.clone();
                let res =
                    tokio::task::spawn_blocking(move || read_gui_log_tail(&dir, &fname, max_lines))
                        .await
                        .map_err(|e| e.to_string())
                        .and_then(|r| r.map_err(|e| e.to_string()));
                match res {
                    Ok(content) => {
                        let _ = l_tx.send(Update::LogTail {
                            source: LogSource::Gui,
                            file,
                            content,
                        });
                    }
                    Err(e) => send_err(
                        &l_tx,
                        host_f(
                            HostKey::SyncReadGuiLogFailed,
                            &[("file", &file), ("detail", &e)],
                        ),
                    ),
                }
                let _ = l_tx.send(Update::LogTailLoading(false));
            });
        }
    }
}

async fn dispatch_clear_logs(
    rt: &WorkspaceRuntime,
    source: LogSource,
    tx: &UnboundedSender<Update>,
) {
    match source {
        LogSource::Gateway => {
            let Some(admin) = rt.require_active_admin(tx) else {
                return;
            };
            match admin.clear_logs().await {
                Ok(cleared) => {
                    let _ = tx.send(Update::Logs(Vec::new()));
                    let _ = tx.send(Update::LogTail {
                        source: LogSource::Gateway,
                        file: String::new(),
                        content: String::new(),
                    });
                    let _ = tx.send(Update::GatewayLogFiles(
                        load_gateway_log_files(&admin).await,
                    ));
                    if let Ok(stats) = admin.storage_stats().await {
                        let _ = tx.send(Update::Storage(stats));
                    }
                    send_notice(
                        tx,
                        format_clear_logs_notice(
                            cleared.freed_bytes,
                            cleared.removed_files,
                            cleared.truncated_files,
                        ),
                    );
                }
                Err(e) => {
                    let detail = e.to_string();
                    send_err(
                        tx,
                        host_f(HostKey::SyncClearGwLogsFailed, &[("detail", &detail)]),
                    );
                }
            }
        }
        LogSource::Gui => {
            let dir = rt.dirs.logs.clone();
            let res = tokio::task::spawn_blocking(move || {
                let cleared = clear_gui_log_files(&dir)?;
                let files = list_gui_log_files(&dir);
                Ok::<_, std::io::Error>((cleared, files))
            })
            .await
            .map_err(|e| e.to_string())
            .and_then(|r| r.map_err(|e| e.to_string()));
            match res {
                Ok((cleared, files)) => {
                    let _ = tx.send(Update::LogTail {
                        source: LogSource::Gui,
                        file: String::new(),
                        content: String::new(),
                    });
                    let _ = tx.send(Update::GuiLogFiles(files));
                    send_notice(
                        tx,
                        format_clear_logs_notice(
                            cleared.freed_bytes,
                            cleared.removed_files,
                            cleared.truncated_files,
                        ),
                    );
                }
                Err(e) => send_err(
                    tx,
                    host_f(HostKey::SyncClearGuiLogsFailed, &[("detail", &e)]),
                ),
            }
        }
    }
}

#[cfg(windows)]
pub(crate) async fn run_recreate_windows_shortcuts(tx: &UnboundedSender<Update>) {
    let _ = tx.send(Update::WindowsShortcutsBusy(true));
    let res = tokio::task::spawn_blocking(crate::win_shortcuts::recreate_shortcuts)
        .await
        .map_err(|e| {
            let detail = e.to_string();
            host_f(HostKey::SyncShortcutsTaskError, &[("detail", &detail)])
        })
        .and_then(|r| r);
    match res {
        Ok(info) => {
            let _ = tx.send(Update::WindowsShortcuts(info));
            send_notice(tx, host_t(HostKey::SyncShortcutsRecreated));
        }
        Err(e) => {
            let info = tokio::task::spawn_blocking(crate::win_shortcuts::inspect)
                .await
                .unwrap_or_default();
            let _ = tx.send(Update::WindowsShortcuts(info));
            send_err(tx, host_f(HostKey::SyncShortcutsFailed, &[("detail", &e)]));
        }
    }
    let _ = tx.send(Update::WindowsShortcutsBusy(false));
}

async fn dispatch_save_model_policy(
    gw: &ActiveGateway,
    policy: ModelPolicyDto,
    tx: &UnboundedSender<Update>,
) {
    let prev_policy = gw.admin.model_policy().await.ok();
    let saved = match gw.admin.put_model_policy(&policy).await {
        Ok(s) => s,
        Err(e) => {
            let detail = e.to_string();
            send_err(
                tx,
                host_f(HostKey::SyncModelPolicyFailed, &[("detail", &detail)]),
            );
            return;
        }
    };
    let mut agents_updated = false;
    if let Ok(mut remote_policies) = gw.admin.agent_policies().await
        && sync_agent_efforts_from_model_policy(
            &mut remote_policies.policies,
            prev_policy.as_ref(),
            &saved,
        )
        && gw.admin.put_agent_policies(&remote_policies).await.is_ok()
    {
        agents_updated = true;
    }
    let _ = tx.send(Update::ModelPolicy(saved));
    if agents_updated {
        let _ = tx.send(Update::Agents(fetch_agent_rows(&gw.admin).await));
    }
    if let Ok(s) = snapshot(&gw.admin, &gw.matrix).await {
        let _ = tx.send(s);
    }
    push_runtime_views(&gw.admin, tx).await;
    send_notice(tx, host_t(HostKey::SyncModelPolicySaved));
}

async fn dispatch_adopt_external_skill(
    gw: &ActiveGateway,
    req: AdoptExternalSkillRequest,
    tx: &UnboundedSender<Update>,
) {
    let mode = req.mode;
    match gw.admin.adopt_external_skill(&req).await {
        Ok(res) => {
            if let Ok(s) = snapshot(&gw.admin, &gw.matrix).await {
                let _ = tx.send(s);
            }
            spawn_external_skills_scan(&gw.admin, tx);
            let action = host_t(match mode {
                zenpie_api::AdoptMode::MoveIntoManaged => HostKey::SyncAdoptMoved,
                zenpie_api::AdoptMode::CopyOnly => HostKey::SyncAdoptCopied,
            });
            let files = res.files_copied.to_string();
            let mut parts = vec![host_f(
                HostKey::SyncAdoptDone,
                &[("name", &res.id), ("action", action), ("files", &files)],
            )];
            if let Some(snap) = &res.snapshot_id {
                parts.push(host_f(HostKey::SyncAdoptSnapshotBackup, &[("snap", snap)]));
            }
            if !res.warnings.is_empty() {
                let count = res.warnings.len().to_string();
                parts.push(host_f(
                    HostKey::SyncAdoptSecurityWarnings,
                    &[("count", &count)],
                ));
            }
            send_notice(tx, parts.join(" · "));
        }
        Err(e) => {
            let detail = e.to_string();
            send_err(tx, host_f(HostKey::SyncAdoptFailed, &[("detail", &detail)]));
        }
    }
}

async fn dispatch_import_skill_files(
    gw: &ActiveGateway,
    is_local: bool,
    req: zenpie_api::ImportSkillFilesRequest,
    tx: &UnboundedSender<Update>,
) -> Result<(), String> {
    match gw.admin.import_skill_files(&req).await {
        Ok(res) => {
            if let Ok(s) = snapshot(&gw.admin, &gw.matrix).await {
                let _ = tx.send(s);
            }
            if is_local {
                spawn_external_skills_scan(&gw.admin, tx);
            }
            let files = res.files_copied.to_string();
            let mut parts = vec![host_f(
                HostKey::SyncImportLocalSkillDone,
                &[("name", &res.id), ("files", &files)],
            )];
            if !res.warnings.is_empty() {
                let count = res.warnings.len().to_string();
                parts.push(host_f(
                    HostKey::SyncAdoptSecurityWarnings,
                    &[("count", &count)],
                ));
            }
            send_notice(tx, parts.join(" · "));
            Ok(())
        }
        Err(e) => {
            let detail = e.to_string();
            let msg = host_f(HostKey::SyncImportLocalSkillFailed, &[("detail", &detail)]);
            send_err(tx, &msg);
            Err(msg)
        }
    }
}

fn clean_policy_effort(raw: Option<&str>) -> Option<String> {
    raw.map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty() && s != "default")
}

fn agent_key_for_plugin(plugin_id: &str) -> String {
    let key = crate::agent_labels::canonical_agent_key(plugin_id);
    if key.is_empty() {
        zenpie_api::canonical_agent_policy_key(plugin_id)
    } else {
        key
    }
}

fn resolve_effort_change(
    plugin_id: &str,
    prev: Option<&ModelPolicyDto>,
    saved: &ModelPolicyDto,
) -> Option<Option<String>> {
    if !crate::agent_labels::capabilities_for(plugin_id).supports_effort() {
        return None;
    }
    let agent_id = agent_key_for_plugin(plugin_id);
    if agent_id.is_empty() {
        return None;
    }
    let prev_eff =
        prev.and_then(|p| clean_policy_effort(p.reasoning_effort_for_agent(Some(&agent_id))));
    let next_eff = clean_policy_effort(saved.reasoning_effort_for_agent(Some(&agent_id)));
    (prev.is_none() || prev_eff != next_eff).then_some(next_eff)
}

fn sync_agent_efforts_from_model_policy(
    policies: &mut BTreeMap<String, AgentSyncPolicy>,
    prev: Option<&ModelPolicyDto>,
    saved: &ModelPolicyDto,
) -> bool {
    let mut changed = false;
    for (plugin_id, pol) in policies.iter_mut() {
        let Some(next_eff) = resolve_effort_change(plugin_id, prev, saved) else {
            continue;
        };
        if clean_policy_effort(pol.reasoning_effort.as_deref()) != next_eff {
            pol.reasoning_effort = next_eff;
            changed = true;
        }
    }
    changed
}

pub fn format_clear_logs_notice(
    freed_bytes: u64,
    removed_files: usize,
    truncated_files: usize,
) -> String {
    if freed_bytes == 0 && removed_files == 0 && truncated_files == 0 {
        return host_t(HostKey::SyncLogsAlreadyEmpty).into();
    }
    let size = crate::format::format_bytes(freed_bytes);
    match (removed_files, truncated_files) {
        (0, t) => {
            let truncated = t.to_string();
            host_f(
                HostKey::SyncLogsTruncated,
                &[("size", &size), ("truncated", &truncated)],
            )
        }
        (r, 0) => {
            let removed = r.to_string();
            host_f(
                HostKey::SyncLogsRemoved,
                &[("size", &size), ("removed", &removed)],
            )
        }
        (r, t) => {
            let removed = r.to_string();
            let truncated = t.to_string();
            host_f(
                HostKey::SyncLogsRemovedTruncated,
                &[
                    ("size", &size),
                    ("removed", &removed),
                    ("truncated", &truncated),
                ],
            )
        }
    }
}
