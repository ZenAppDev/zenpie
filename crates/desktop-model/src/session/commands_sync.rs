use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::atomic::Ordering;

use tokio::sync::mpsc::UnboundedSender;
use zenpie_api::{
    AgentSyncPolicyDto, ModelPolicyDto, NetworkTestRequest, SyncGatewaySnapshot, WebSearchMode,
};

use super::agent_autosync::{
    AutoResyncScope, auto_resync_local_agents, spawn_auto_resync_local_agents,
};
use super::commands::{CommandFlow, send_err, send_notice};
use super::remote::probe_all_managed_servers;
use super::sync_auto_install::auto_install_pending_sync_plugins;
use super::views::{
    live_agent_rows, load_managed_nodes, load_workspace_log_files, open_directory_in_explorer,
    ota_snapshot, push_global_rules, push_remote_global_rules, push_runtime_views,
    remote_agent_rows, snapshot, spawn_external_skills_scan,
};
use super::worker::WorkspaceRuntime;
use super::{Command, Update};
use crate::prefs::DesktopPrefs;
use crate::updater::UpdatePreferences;

pub(super) fn reload_local_prefs(rt: &mut WorkspaceRuntime, tx: &UnboundedSender<Update>) {
    if !rt.active_workspace.is_local() {
        return;
    }
    let (prefs, _) = DesktopPrefs::load(&rt.config_dir);
    let _ = tx.send(Update::DesktopPrefs(prefs));
    let disk_update = UpdatePreferences::load(&rt.config_dir);
    let prev_auto = rt.auto_update_plugins.load(Ordering::Acquire);
    let mut ota_changed = false;
    if let Some(updater) = &mut rt.updater
        && updater.prefs() != &disk_update
    {
        updater.adopt_prefs(disk_update.clone());
        let _ = tx.send(Update::Ota(ota_snapshot(updater)));
        ota_changed = true;
    }
    rt.auto_update_plugins
        .store(disk_update.auto_update_plugins, Ordering::Release);
    if ota_changed || prev_auto != disk_update.auto_update_plugins {
        rt.idle_ota_guard.reset();
        rt.idle_ota_earliest_at = None;
    }
}

async fn refresh_after_remote_sync(rt: &mut WorkspaceRuntime, tx: &UnboundedSender<Update>) {
    rt.managed_nodes = load_managed_nodes(rt.data_dir.clone()).await;
    rt.refresh_local_peers().await;
    rt.remote_health = probe_all_managed_servers(&rt.managed_nodes, Some(&rt.local_admin)).await;
    rt.emit_workspace_state(tx);
    if rt.active_workspace.is_local() {
        push_global_rules(&rt.config_dir, tx);
        let _ = tx.send(Update::Agents(
            live_agent_rows(&rt.host, &rt.config_dir, &rt.data_dir).await,
        ));
    } else {
        push_remote_global_rules(&rt.admin, tx).await;
        let _ = tx.send(Update::Agents(
            remote_agent_rows(&rt.admin, &rt.host, &rt.data_dir).await,
        ));
    }
    if let Ok(s) = snapshot(&rt.admin, rt.active_local_host(), &rt.matrix).await {
        let _ = tx.send(s);
    }
    reload_local_prefs(rt, tx);
    if let Some(ctx) = rt.make_auto_resync_ctx(tx) {
        spawn_auto_resync_local_agents(ctx, AutoResyncScope::all(), None);
    }
}

async fn install_and_notify_pending(
    rt: &mut WorkspaceRuntime,
    tx: &UnboundedSender<Update>,
    pending: &[String],
) {
    let remaining = auto_install_pending_sync_plugins(rt, pending, tx).await;
    if !remaining.is_empty() {
        send_notice(
            tx,
            format!("以下同步插件未能自动安装：{}", remaining.join("、")),
        );
    }
}

async fn run_local_skill_fs_op<T>(
    rt: &WorkspaceRuntime,
    tx: &UnboundedSender<Update>,
    remote_err: &str,
    err_prefix: &str,
    op: impl FnOnce(std::sync::Arc<zenpie_agent::LocalHost>) -> Result<T, String> + Send + 'static,
    on_ok: impl FnOnce(T) -> String,
) where
    T: Send + 'static,
{
    if !rt.active_workspace.is_local() {
        send_err(tx, remote_err);
        return;
    }
    let host = std::sync::Arc::clone(&rt.host);
    let res = tokio::task::spawn_blocking(move || op(host))
        .await
        .map_err(|e| e.to_string())
        .and_then(|r| r);
    match res {
        Ok(val) => {
            spawn_external_skills_scan(&rt.host, tx);
            send_notice(tx, on_ok(val));
        }
        Err(e) => send_err(tx, format!("{err_prefix}：{e}")),
    }
}

async fn refresh_cli_info(rt: &WorkspaceRuntime, tx: &UnboundedSender<Update>) {
    let dirs = rt.dirs.clone();
    if let Ok(info) = tokio::task::spawn_blocking(move || crate::cli_install::inspect(&dirs)).await
    {
        let _ = tx.send(Update::CliInstallInfo(info));
    }
}

pub async fn dispatch_sync_and_io_command(
    rt: &mut WorkspaceRuntime,
    cmd: Command,
    tx: &UnboundedSender<Update>,
) -> CommandFlow {
    match cmd {
        Command::SyncFetch => match rt.admin.sync_fetch().await {
            Ok(st) => {
                let msg = if st.conflicts.is_empty() {
                    format!(
                        "检查完成：待拉取 {} 项，待推送 {} 项",
                        st.remote_ahead.len(),
                        st.local_ahead.len()
                    )
                } else {
                    format!(
                        "检查完成：待拉取 {} 项，待推送 {} 项，冲突 {} 项",
                        st.remote_ahead.len(),
                        st.local_ahead.len(),
                        st.conflicts.len()
                    )
                };
                let _ = tx.send(Update::Sync(st));
                send_notice(tx, msg);
            }
            Err(e) => send_err(tx, e),
        },
        Command::SyncPull { apply } => match rt.admin.sync_pull(apply).await {
            Ok(res) => {
                let msg = if !res.conflicts.is_empty() {
                    format!("拉取已暂停：发现 {} 项配置冲突", res.conflicts.len())
                } else if res.applied {
                    format!("已应用 {} 项远程配置变更", res.applied_files.len())
                } else {
                    format!("预览：有 {} 项待拉取变更", res.remote_ahead.len())
                };
                send_notice(tx, msg);
                if res.applied {
                    refresh_after_remote_sync(rt, tx).await;
                    install_and_notify_pending(rt, tx, &res.pending_install_plugins).await;
                }
                push_runtime_views(&rt.admin, rt.active_local_host(), &rt.data_dir, tx).await;
            }
            Err(e) => send_err(tx, e),
        },
        Command::SyncPush { message } => match rt.admin.sync_push(message.as_deref()).await {
            Ok(res) => {
                let pulled = res.auto_merged_remote_files.len();
                let pushed = res.pushed_files.len();
                let msg = if !res.conflicts.is_empty() {
                    format!("同步已暂停：发现 {} 项配置冲突", res.conflicts.len())
                } else {
                    match (res.pushed, pulled) {
                        (true, 0) => format!("已推送 {pushed} 项配置变更"),
                        (true, y) => format!("已完成同步：推送 {pushed} 项，拉取 {y} 项"),
                        (false, y) if y > 0 => format!("已自动拉取 {y} 项远程配置变更"),
                        _ => "当前与远程仓库已同步".into(),
                    }
                };
                send_notice(tx, msg);
                if pulled > 0 {
                    refresh_after_remote_sync(rt, tx).await;
                    let pending = rt
                        .admin
                        .sync_status()
                        .await
                        .map(|st| st.pending_install_plugins)
                        .unwrap_or_default();
                    install_and_notify_pending(rt, tx, &pending).await;
                }
                push_runtime_views(&rt.admin, rt.active_local_host(), &rt.data_dir, tx).await;
            }
            Err(e) => send_err(tx, e),
        },
        Command::SyncResolve { path, choice } => match rt.admin.sync_resolve(&path, choice).await {
            Ok(st) => {
                let _ = tx.send(Update::Sync(st));
                send_notice(tx, format!("已解决冲突：{path}"));
            }
            Err(e) => send_err(tx, e),
        },
        Command::SyncUpdateConfig(cfg) => match rt.admin.put_sync_config(&cfg).await {
            Ok(resp) => {
                if let Some(phrase) = resp.generated_sync_key {
                    let _ = tx.send(Update::GeneratedSyncKey(phrase));
                }
                send_notice(tx, "备份与同步配置已保存");
                if let Ok(st) = rt.admin.sync_status().await {
                    let _ = tx.send(Update::Sync(st));
                }
            }
            Err(e) => send_err(tx, e),
        },
        Command::SyncTestConnection { request, reply } => {
            let admin = rt.admin.clone();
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
            let out = rt
                .admin
                .sync_export(include_secrets)
                .await
                .map_err(|e| e.to_string())
                .and_then(|snap| {
                    zenpie_x::json::to_string_pretty(&snap).map_err(|e| e.to_string())
                });
            let _ = reply.send(out);
            rt.wake_ui();
        }
        Command::SyncImportSnapshot { json, reply } => {
            let parsed = zenpie_x::json::from_str::<SyncGatewaySnapshot>(&json)
                .map_err(|e| format!("配置快照 JSON 格式无效：{e}"));
            let out = match parsed {
                Ok(snap) => match rt.admin.sync_import(&snap).await {
                    Ok(res) => {
                        let mut msg = format!(
                            "已导入 {} 个配置项（同步加密密钥 {} 条）",
                            res.applied_files.len(),
                            res.imported_secrets
                        );
                        let remaining =
                            auto_install_pending_sync_plugins(rt, &res.pending_install_plugins, tx)
                                .await;
                        if !remaining.is_empty() {
                            msg.push_str(&format!(
                                "；{} 个插件未能自动安装：{}",
                                remaining.len(),
                                remaining.join("、")
                            ));
                        }
                        refresh_after_remote_sync(rt, tx).await;
                        push_runtime_views(&rt.admin, rt.active_local_host(), &rt.data_dir, tx)
                            .await;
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
        Command::SaveRouterConfig(cfg) => match rt.admin.put_router_config(&cfg).await {
            Ok(_) => {
                push_runtime_views(&rt.admin, rt.active_local_host(), &rt.data_dir, tx).await;
                if let Some(ctx) = rt.make_auto_resync_ctx(tx) {
                    spawn_auto_resync_local_agents(ctx, AutoResyncScope::models(), None);
                }
                send_notice(tx, "模型路线与默认模型已保存");
            }
            Err(e) => send_err(tx, format!("保存模型路线配置失败：{e}")),
        },
        Command::UpdateProviderModelsSelection(req) => {
            match rt.admin.put_provider_models_selection(&req).await {
                Ok(resp) => {
                    let _ = tx.send(Update::ProviderModels(resp));
                    push_runtime_views(&rt.admin, rt.active_local_host(), &rt.data_dir, tx).await;
                    if let Some(ctx) = rt.make_auto_resync_ctx(tx) {
                        spawn_auto_resync_local_agents(ctx, AutoResyncScope::models(), None);
                    }
                    send_notice(tx, "已更新模型开关");
                }
                Err(e) => send_err(tx, format!("更新模型开关失败：{e}")),
            }
        }
        Command::UpdateProviderCustomModels(req) => {
            match rt.admin.put_provider_custom_models(&req).await {
                Ok(resp) => {
                    let _ = tx.send(Update::ProviderModels(resp));
                    push_runtime_views(&rt.admin, rt.active_local_host(), &rt.data_dir, tx).await;
                    if let Some(ctx) = rt.make_auto_resync_ctx(tx) {
                        spawn_auto_resync_local_agents(ctx, AutoResyncScope::models(), None);
                    }
                    send_notice(tx, "已更新自定义模型列表");
                }
                Err(e) => send_err(tx, format!("更新自定义模型列表失败：{e}")),
            }
        }
        Command::SaveModelPolicy(policy) => dispatch_save_model_policy(rt, policy, tx).await,
        Command::SetWebSearchMode(mode) => {
            let mut policy = match rt.admin.web_search_policy().await {
                Ok(p) => p,
                Err(e) => {
                    send_err(tx, format!("读取联网搜索策略失败：{e}"));
                    return CommandFlow::Continue;
                }
            };
            policy.mode = mode;
            match rt.admin.put_web_search_policy(&policy).await {
                Ok(saved) => {
                    let label = match saved.mode {
                        WebSearchMode::NativeOnly => "仅使用模型自带搜索",
                        WebSearchMode::Emulate => "使用搜索工具",
                        WebSearchMode::Off => "关闭",
                        _ => "自动",
                    };
                    let _ = tx.send(Update::WebSearchPolicy(saved));
                    push_runtime_views(&rt.admin, rt.active_local_host(), &rt.data_dir, tx).await;
                    send_notice(tx, format!("已将联网搜索模式设为「{label}」"));
                }
                Err(e) => send_err(tx, format!("更新联网搜索模式失败：{e}")),
            }
        }
        Command::LoadNetworkConfig => match rt.admin.network_config().await {
            Ok(cfg) => {
                let _ = tx.send(Update::NetworkConfig(cfg));
            }
            Err(e) => send_err(tx, format!("读取网络与代理配置失败：{e}")),
        },
        Command::SaveNetworkConfig(cfg) => match rt.admin.put_network_config(&cfg).await {
            Ok(saved) => {
                if rt.active_workspace.is_local() {
                    if let Some(u) = &mut rt.updater
                        && let Err(err) = u.refresh_http_client()
                    {
                        tracing::warn!("刷新桌面端更新器 HTTP 代理客户端失败：{err}");
                    }
                    if let Err(err) = rt.host.refresh_http_client() {
                        tracing::warn!("刷新本机插件环境 HTTP 代理客户端失败：{err}");
                    }
                }
                let _ = tx.send(Update::NetworkConfig(saved));
                send_notice(tx, "已保存网络与代理配置并立即生效");
            }
            Err(e) => send_err(tx, format!("保存网络与代理配置失败：{e}")),
        },
        Command::SetProviderProtocol(req) => match rt.admin.set_provider_protocol(&req).await {
            Ok(_) => {
                let label = req
                    .protocol
                    .as_deref()
                    .filter(|s| !s.trim().is_empty() && !s.eq_ignore_ascii_case("auto"))
                    .unwrap_or("自动匹配");
                send_notice(tx, format!("已更新上游协议：{label}"));
                push_runtime_views(&rt.admin, rt.active_local_host(), &rt.data_dir, tx).await;
            }
            Err(e) => send_err(tx, format!("更新上游协议失败：{e}")),
        },
        Command::TestNetworkProxy {
            config,
            test_url,
            target,
            proxy_url,
        } => {
            let _ = tx.send(Update::NetworkTesting(true));
            let t_admin = rt.admin.clone();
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
                        send_notice(
                            &t_tx,
                            format!(
                                "代理连通测试成功：HTTP {}（{}ms · {}）",
                                res.status, res.latency_ms, res.source
                            ),
                        );
                        let _ = t_tx.send(Update::NetworkTestResult(Ok(res)));
                    }
                    Err(e) => {
                        let msg = e.to_string();
                        let _ = t_tx.send(Update::NetworkTestResult(Err(msg.clone())));
                        send_err(&t_tx, format!("代理连通测试失败：{msg}"));
                    }
                }
                let _ = t_tx.send(Update::NetworkTesting(false));
            });
        }
        Command::LoadLogFiles => {
            let l_admin = rt.admin.clone();
            let l_dir = rt.active_local_logs_dir().map(Path::to_path_buf);
            let l_tx = tx.clone();
            tokio::spawn(async move {
                let _ = l_tx.send(Update::LogFiles(
                    load_workspace_log_files(&l_admin, l_dir.as_deref()).await,
                ));
            });
        }
        Command::LoadLogTail { file, lines } => {
            let _ = tx.send(Update::LogTailLoading(true));
            let l_admin = rt.admin.clone();
            let l_dir = rt.active_local_logs_dir().map(Path::to_path_buf);
            let l_tx = tx.clone();
            tokio::spawn(async move {
                let max_lines = if lines == 0 { 200 } else { lines.min(5000) };
                let content_res = match l_admin.log_tail(&file, max_lines).await {
                    Ok(resp) => Ok(resp.content),
                    Err(gw_err) => {
                        if let Some(dir) = l_dir {
                            let fname = file.clone();
                            tokio::task::spawn_blocking(move || {
                                zenpie_x::logging::read_log_tail(&dir, Path::new(&fname), max_lines)
                            })
                            .await
                            .map_err(|e| e.to_string())
                            .and_then(|r| r.map_err(|_| gw_err.to_string()))
                        } else {
                            Err(gw_err.to_string())
                        }
                    }
                };
                match content_res {
                    Ok(content) => {
                        let _ = l_tx.send(Update::LogTail { file, content });
                    }
                    Err(e) => send_err(&l_tx, format!("读取日志文件「{file}」失败：{e}")),
                }
                let _ = l_tx.send(Update::LogTailLoading(false));
            });
        }
        Command::ScanExternalSkills => {
            if !rt.active_workspace.is_local() {
                let _ = tx.send(Update::ExternalSkills(Vec::new()));
                let _ = tx.send(Update::ExternalSkillsLoading(false));
            } else {
                spawn_external_skills_scan(&rt.host, tx);
            }
        }
        Command::AdoptExternalSkill(req) => dispatch_adopt_external_skill(rt, req, tx).await,
        Command::RemoveBrokenExternalLink(path) => {
            let target = path.clone();
            run_local_skill_fs_op(
                rt,
                tx,
                "清理失效链接仅适用于本机工作区",
                "清理失效链接失败",
                move |host| {
                    host.remove_broken_external_link(&target)
                        .map_err(|e| e.to_string())
                },
                |()| format!("已清理失效技能链接：{}", path.display()),
            )
            .await;
        }
        Command::RemoveInvalidLocalSkill(path) => {
            let target = path.clone();
            run_local_skill_fs_op(
                rt,
                tx,
                "删除无效目录仅适用于本机工作区",
                "删除无效目录失败",
                move |host| {
                    host.remove_invalid_local_skill(&target)
                        .map_err(|e| e.to_string())
                },
                |()| format!("已删除无效技能目录：{}", path.display()),
            )
            .await;
        }
        Command::DeleteExternalSkill { name, paths } => {
            let target_paths = paths.clone();
            run_local_skill_fs_op(
                rt,
                tx,
                "删除未纳管技能仅适用于本机工作区",
                &format!("删除未纳管技能「{name}」失败"),
                move |host| {
                    host.remove_external_skill(&target_paths)
                        .map_err(|e| e.to_string())
                },
                |count| {
                    if count > 1 {
                        format!("已删除未纳管技能「{name}」（清理 {count} 处路径）")
                    } else {
                        format!("已删除未纳管技能「{name}」")
                    }
                },
            )
            .await;
        }
        Command::OpenLogsDir => match open_directory_in_explorer(&rt.dirs.logs) {
            Ok(()) => send_notice(
                tx,
                format!("已打开本机日志目录：{}", rt.dirs.logs.display()),
            ),
            Err(e) => send_err(tx, e),
        },
        Command::ClearLogs => dispatch_clear_logs(rt, tx).await,
        Command::RefreshCliInstall => refresh_cli_info(rt, tx).await,
        Command::InstallCli => {
            let _ = tx.send(Update::CliInstallBusy(true));
            let s_dirs = rt.dirs.clone();
            match tokio::task::spawn_blocking(move || crate::cli_install::install(&s_dirs))
                .await
                .map_err(|e| e.to_string())
                .and_then(|r| r)
            {
                Ok(info) => {
                    let target = info
                        .install_path
                        .as_ref()
                        .map(|p| p.display().to_string())
                        .unwrap_or_else(|| "PATH".to_string());
                    let _ = tx.send(Update::CliInstallInfo(info));
                    let msg = if cfg!(target_os = "windows") {
                        format!("已将 {target} 添加到用户 PATH，重新打开终端即可运行 zenpie")
                    } else {
                        format!("已安装命令行工具：{target}")
                    };
                    send_notice(tx, msg);
                }
                Err(e) => {
                    refresh_cli_info(rt, tx).await;
                    send_err(tx, format!("安装命令行工具失败：{e}"));
                }
            }
            let _ = tx.send(Update::CliInstallBusy(false));
        }
        Command::UninstallCli => {
            let _ = tx.send(Update::CliInstallBusy(true));
            let s_dirs = rt.dirs.clone();
            match tokio::task::spawn_blocking(move || crate::cli_install::uninstall(&s_dirs))
                .await
                .map_err(|e| e.to_string())
                .and_then(|r| r)
            {
                Ok(info) => {
                    let _ = tx.send(Update::CliInstallInfo(info));
                    send_notice(
                        tx,
                        if cfg!(target_os = "windows") {
                            "已从用户 PATH 移除 ZenPie 命令行目录"
                        } else {
                            "已卸载 zenpie 命令行软链"
                        },
                    );
                }
                Err(e) => {
                    refresh_cli_info(rt, tx).await;
                    send_err(tx, format!("卸载命令行工具失败：{e}"));
                }
            }
            let _ = tx.send(Update::CliInstallBusy(false));
        }
        #[cfg(target_os = "windows")]
        Command::RecreateWindowsShortcuts => {
            let s_dirs = rt.dirs.clone();
            match tokio::task::spawn_blocking(move || {
                crate::win_install::ensure_windows_shortcuts(&s_dirs)
            })
            .await
            .map_err(|e| e.to_string())
            .and_then(|r| r)
            {
                Ok(_) => {
                    let _ = tx.send(Update::InstallInfo(
                        crate::win_install::windows_install_info(&rt.dirs),
                    ));
                    send_notice(tx, "已重新创建桌面与开始菜单快捷方式");
                }
                Err(e) => send_err(tx, format!("重新创建快捷方式失败：{e}")),
            }
        }
        Command::CloseForTray => {
            rt.closing_for_tray = true;
            return CommandFlow::Break;
        }
        _ => {}
    }
    CommandFlow::Continue
}

async fn dispatch_save_model_policy(
    rt: &WorkspaceRuntime,
    policy: ModelPolicyDto,
    tx: &UnboundedSender<Update>,
) {
    let prev_policy = rt.admin.model_policy().await.ok();
    let saved = match rt.admin.put_model_policy(&policy).await {
        Ok(s) => s,
        Err(e) => {
            send_err(tx, format!("保存模型与上下文策略失败：{e}"));
            return;
        }
    };
    let mut agents_updated = false;
    if rt.active_workspace.is_local() {
        let installed: Vec<String> = rt
            .host
            .plugins()
            .into_iter()
            .filter(|p| p.slots.iter().any(|s| s == "agent"))
            .map(|p| p.id)
            .collect();
        agents_updated = !sync_local_agent_efforts_from_model_policy(
            &rt.config_dir,
            &installed,
            prev_policy.as_ref(),
            &saved,
        )
        .is_empty();
    } else if let Ok(mut remote_policies) = rt.admin.agent_policies().await
        && sync_remote_agent_efforts_from_model_policy(
            &mut remote_policies.policies,
            prev_policy.as_ref(),
            &saved,
        )
        && rt.admin.put_agent_policies(&remote_policies).await.is_ok()
    {
        agents_updated = true;
    }
    let _ = tx.send(Update::ModelPolicy(saved));
    if agents_updated {
        let rows = if rt.active_workspace.is_local() {
            live_agent_rows(&rt.host, &rt.config_dir, &rt.data_dir).await
        } else {
            remote_agent_rows(&rt.admin, &rt.host, &rt.data_dir).await
        };
        let _ = tx.send(Update::Agents(rows));
    }
    let report = if let Some(ctx) = rt.make_auto_resync_ctx(tx) {
        auto_resync_local_agents(&ctx, AutoResyncScope::models(), None, None).await
    } else {
        Default::default()
    };
    if let Ok(s) = snapshot(&rt.admin, rt.active_local_host(), &rt.matrix).await {
        let _ = tx.send(s);
    }
    push_runtime_views(&rt.admin, rt.active_local_host(), &rt.data_dir, tx).await;
    let notice = if !report.synced_names.is_empty() {
        let target_desc = if report.synced_names.len() == 1 {
            format!("{} 配置", report.synced_names[0])
        } else {
            format!(
                "{} 等 {} 个 AI 工具",
                report.synced_names[0],
                report.synced_names.len()
            )
        };
        let fail_suffix = if report.failed_count > 0 {
            format!("，另有 {} 个 AI 工具同步失败", report.failed_count)
        } else {
            String::new()
        };
        format!(
            "已保存模型与上下文策略，并自动同步 {target_desc}{fail_suffix}（已打开的会话请执行 /reload、重选 /model 或重启生效）"
        )
    } else if report.failed_count > 0 {
        format!(
            "已保存模型与上下文策略，但自动同步 {} 个 AI 工具失败，请到「AI 工具」页手动同步",
            report.failed_count
        )
    } else {
        "已保存模型与上下文策略（已打开的 AI 工具会话请执行 /reload、重选 /model 或重启生效）"
            .into()
    };
    send_notice(tx, notice);
}

async fn dispatch_adopt_external_skill(
    rt: &WorkspaceRuntime,
    req: zenpie_agent::AdoptExternalSkillRequest,
    tx: &UnboundedSender<Update>,
) {
    if !rt.active_workspace.is_local() {
        send_err(tx, "外部全局技能属于本机电脑配置，请先切回「本机」工作区");
        return;
    }
    let targets_for_sync = req.targets.clone();
    let mode = req.mode;
    let host = std::sync::Arc::clone(&rt.host);
    match tokio::task::spawn_blocking(move || host.adopt_external_skill(req))
        .await
        .map_err(|e| e.to_string())
        .and_then(|r| r.map_err(|e| e.to_string()))
    {
        Ok(res) => {
            let synced_agents = if let Some(ctx) = rt.make_auto_resync_ctx(tx) {
                auto_resync_local_agents(
                    &ctx,
                    AutoResyncScope::skills(),
                    None,
                    Some(&targets_for_sync),
                )
                .await
                .synced_names
                .len()
            } else {
                0
            };
            if let Ok(s) = snapshot(&rt.admin, rt.active_local_host(), &rt.matrix).await {
                let _ = tx.send(s);
            }
            spawn_external_skills_scan(&rt.host, tx);
            let action_label = match mode {
                zenpie_agent::AdoptMode::MoveIntoManaged => "已挪入 ZenPie 共管",
                zenpie_agent::AdoptMode::CopyOnly => "已复制到 ZenPie 技能库",
            };
            let mut parts = vec![format!(
                "技能「{}」{action_label}（{} 个文件）",
                res.id, res.files_copied
            )];
            if synced_agents > 0 {
                parts.push(format!("已自动同步 {synced_agents} 个 AI 工具"));
            }
            if let Some(snap) = &res.snapshot_id {
                parts.push(format!("原目录已备份快照 {snap}"));
            }
            if !res.warnings.is_empty() {
                parts.push(format!("含 {} 条安全扫描提示", res.warnings.len()));
            }
            send_notice(tx, parts.join(" · "));
        }
        Err(e) => send_err(tx, format!("纳管外部技能失败：{e}")),
    }
}

async fn dispatch_clear_logs(rt: &WorkspaceRuntime, tx: &UnboundedSender<Update>) {
    let local_logs_dir = rt.active_local_logs_dir().map(Path::to_path_buf);
    let res = match rt.admin.clear_logs().await {
        Ok(r) => Ok(r),
        Err(gw_err) => {
            if let Some(dir) = local_logs_dir.clone()
                && (rt.local_daemon_stopped || !rt.local_connection.is_online())
            {
                tokio::task::spawn_blocking(move || zenpie_x::logging::clear_log_files(&dir))
                    .await
                    .map_err(|e| e.to_string())
                    .and_then(|r| r.map_err(|e| e.to_string()))
                    .map(|s| zenpie_api::ClearLogsResult {
                        freed_bytes: s.freed_bytes,
                        removed_files: s.removed_files,
                        truncated_files: s.truncated_files,
                    })
            } else {
                Err(gw_err.to_string())
            }
        }
    };
    match res {
        Ok(cleared) => {
            let _ = tx.send(Update::Logs(Vec::new()));
            let _ = tx.send(Update::LogTail {
                file: String::new(),
                content: String::new(),
            });
            let _ = tx.send(Update::LogFiles(
                load_workspace_log_files(&rt.admin, local_logs_dir.as_deref()).await,
            ));
            if let Ok(stats) = rt.admin.storage_stats().await {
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
        Err(e) => send_err(tx, format!("清理日志失败：{e}")),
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

pub fn sync_local_agent_efforts_from_model_policy(
    config_dir: &Path,
    installed_agent_plugins: &[String],
    prev: Option<&ModelPolicyDto>,
    saved: &ModelPolicyDto,
) -> Vec<String> {
    let existing = crate::agent_sync::load_agent_sync_policies(config_dir);
    let mut candidates: BTreeSet<String> = existing.keys().cloned().collect();
    for pid in installed_agent_plugins {
        let trimmed = pid.trim();
        if !trimmed.is_empty() {
            candidates.insert(trimmed.to_string());
        }
    }
    let mut updated = Vec::new();
    for plugin_id in candidates {
        let Some(next_eff) = resolve_effort_change(&plugin_id, prev, saved) else {
            continue;
        };
        let next_pol = match existing.get(&plugin_id) {
            Some(pol) if clean_policy_effort(pol.reasoning_effort.as_deref()) != next_eff => {
                let mut p = pol.clone();
                p.reasoning_effort = next_eff;
                p
            }
            None if next_eff.is_some() => crate::agent_sync::AgentSyncPolicy {
                reasoning_effort: next_eff,
                ..Default::default()
            },
            _ => continue,
        };
        if crate::agent_sync::save_agent_sync_policy(config_dir, &plugin_id, next_pol).is_ok() {
            updated.push(plugin_id);
        }
    }
    updated
}

fn sync_remote_agent_efforts_from_model_policy(
    policies: &mut BTreeMap<String, AgentSyncPolicyDto>,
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
        return "已清空实时日志，当前日志文件已为空".into();
    }
    let size = crate::format::format_bytes(freed_bytes);
    match (removed_files, truncated_files) {
        (0, t) => format!("已清理日志，释放 {size}（清空 {t} 个活跃日志文件）"),
        (r, 0) => format!("已清理日志，释放 {size}（删除 {r} 个日志文件）"),
        (r, t) => format!("已清理日志，释放 {size}（删除 {r} 个、清空 {t} 个日志文件）"),
    }
}
