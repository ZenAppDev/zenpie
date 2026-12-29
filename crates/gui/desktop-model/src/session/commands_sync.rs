use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use tokio::sync::mpsc::UnboundedSender;
use zenpie_api::{
    AdoptExternalSkillRequest, AgentSyncPolicyDto, ExternalSkillCleanupRequest,
    LocalImportProbeRequest, ModelPolicyDto, NetworkTestRequest, OAuthLoopbackStatus,
    SkillsBatchInstallRequest, SyncGatewaySnapshot, WebSearchMode,
};

use super::commands::{CommandFlow, send_err, send_notice};
use super::remote::probe_all_managed_servers;
use super::views::{
    fetch_agent_rows, load_managed_nodes, load_workspace_log_files, push_global_rules,
    push_runtime_views, snapshot, spawn_external_skills_scan,
};
use super::worker::WorkspaceRuntime;
use super::{Command, Update};
use crate::oauth_loopback::OAuthLoopbackEvent;

async fn refresh_after_remote_sync(rt: &mut WorkspaceRuntime, tx: &UnboundedSender<Update>) {
    rt.managed_nodes = load_managed_nodes(rt.data_dir.clone()).await;
    rt.refresh_local_peers().await;
    rt.remote_health = probe_all_managed_servers(&rt.managed_nodes).await;
    rt.emit_workspace_state(tx);
    push_global_rules(&rt.admin, tx).await;
    let _ = tx.send(Update::Agents(fetch_agent_rows(&rt.admin).await));
    if let Ok(s) = snapshot(&rt.admin, &rt.matrix).await {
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
    Some(format!(
        "同步发现 {} 个待手动预览确认的插件（不会自动安装或授权）：{}",
        ids.len(),
        ids.join("、")
    ))
}

async fn install_and_notify_pending(
    rt: &WorkspaceRuntime,
    tx: &UnboundedSender<Update>,
    pending: &[String],
) {
    handle_pending_sync_plugins(&rt.admin, tx, pending).await;
}

async fn handle_pending_sync_plugins(
    admin: &crate::client::AdminClient,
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
    rt: &WorkspaceRuntime,
    tx: &UnboundedSender<Update>,
    err_prefix: &str,
    req: ExternalSkillCleanupRequest,
    on_ok: impl FnOnce(serde_json::Value) -> String,
) {
    match rt.admin.cleanup_external_skill(&req).await {
        Ok(val) => {
            spawn_external_skills_scan(&rt.admin, tx);
            send_notice(tx, on_ok(val));
        }
        Err(e) => send_err(tx, format!("{err_prefix}：{e}")),
    }
}

async fn refresh_cli_info(rt: &WorkspaceRuntime, tx: &UnboundedSender<Update>) {
    if rt.local_daemon_stopped {
        return;
    }
    if let Ok(info) = rt.local_admin.system_info().await {
        let _ = tx.send(Update::CliInstallInfo(info.cli_install));
        let _ = tx.send(Update::Autostart(info.autostart));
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
                push_runtime_views(&rt.admin, tx).await;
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
                push_runtime_views(&rt.admin, tx).await;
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
                        let msg = format!(
                            "已导入 {} 个配置项（同步加密密钥 {} 条）",
                            res.applied_files.len(),
                            res.imported_secrets
                        );
                        install_and_notify_pending(rt, tx, &res.pending_install_plugins).await;
                        refresh_after_remote_sync(rt, tx).await;
                        push_runtime_views(&rt.admin, tx).await;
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
                push_runtime_views(&rt.admin, tx).await;
                send_notice(tx, "模型路线与默认模型已保存");
            }
            Err(e) => send_err(tx, format!("保存模型路线配置失败：{e}")),
        },
        Command::UpdateProviderModelsSelection(req) => {
            match rt.admin.put_provider_models_selection(&req).await {
                Ok(resp) => {
                    let _ = tx.send(Update::ProviderModels(resp));
                    push_runtime_views(&rt.admin, tx).await;
                    send_notice(tx, "已更新模型开关");
                }
                Err(e) => send_err(tx, format!("更新模型开关失败：{e}")),
            }
        }
        Command::UpdateProviderCustomModels(req) => {
            match rt.admin.put_provider_custom_models(&req).await {
                Ok(resp) => {
                    let _ = tx.send(Update::ProviderModels(resp));
                    push_runtime_views(&rt.admin, tx).await;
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
                    push_runtime_views(&rt.admin, tx).await;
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
                push_runtime_views(&rt.admin, tx).await;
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
            spawn_external_skills_scan(&rt.admin, tx);
        }
        Command::AdoptExternalSkill(req) => {
            let _ = dispatch_adopt_external_skill(rt, req, tx).await;
        }
        Command::ImportSkillFiles { request, reply } => {
            let done = dispatch_import_skill_files(rt, request, tx).await;
            let _ = reply.send(done);
        }
        Command::RemoveBrokenExternalLink(path) => {
            let display = path.display().to_string();
            run_external_cleanup(
                rt,
                tx,
                "清理失效链接失败",
                ExternalSkillCleanupRequest::RemoveBrokenLink { path },
                |_| format!("已清理失效技能链接：{display}"),
            )
            .await;
        }
        Command::RemoveInvalidLocalSkill(path) => {
            let display = path.display().to_string();
            run_external_cleanup(
                rt,
                tx,
                "删除无效目录失败",
                ExternalSkillCleanupRequest::RemoveInvalidLocal { path },
                |_| format!("已删除无效技能目录：{display}"),
            )
            .await;
        }
        Command::DeleteExternalSkill { name, paths } => {
            let label = name.clone();
            run_external_cleanup(
                rt,
                tx,
                &format!("删除未纳管技能「{name}」失败"),
                ExternalSkillCleanupRequest::DeleteExternal { name, paths },
                |val| {
                    let count = val
                        .get("removed")
                        .and_then(serde_json::Value::as_u64)
                        .unwrap_or(1);
                    if count > 1 {
                        format!("已删除未纳管技能「{label}」（清理 {count} 处路径）")
                    } else {
                        format!("已删除未纳管技能「{label}」")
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
            let admin = rt.admin.clone();
            let matrix = rt.matrix.clone();
            let wake_slot = rt.wake_slot.clone();
            let tx = tx.clone();
            tokio::spawn(async move {
                let req = SkillsBatchInstallRequest {
                    discovery_id,
                    plugin,
                    paths,
                    agents,
                };
                let res = admin
                    .skills_batch_install(&req)
                    .await
                    .map_err(|e| e.to_string());
                if let Ok(ref ok) = res
                    && !ok.installed.is_empty()
                    && let Ok(up) = snapshot(&admin, &matrix).await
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
            let admin = rt.admin.clone();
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
        Command::StartOAuthLoopback { request, reply } => {
            let admin = rt.admin.clone();
            let wake_slot = rt.wake_slot.clone();
            tokio::spawn(async move {
                let started = match admin.oauth_loopback_start(&request).await {
                    Ok(s) => s,
                    Err(e) => {
                        let _ = reply.send(OAuthLoopbackEvent::Error(e.to_string()));
                        super::notify_wake_slot(&wake_slot);
                        return;
                    }
                };
                let sid = started.session_id.clone();
                if reply.send(OAuthLoopbackEvent::Started(started)).is_err() {
                    let _ = admin.oauth_loopback_cancel(&sid).await;
                    return;
                }
                super::notify_wake_slot(&wake_slot);
                loop {
                    tokio::time::sleep(Duration::from_millis(400)).await;
                    match admin.oauth_loopback_poll(&sid).await {
                        Ok(poll) => match poll.status {
                            OAuthLoopbackStatus::Pending => continue,
                            OAuthLoopbackStatus::Received => {
                                let _ = reply.send(OAuthLoopbackEvent::Received {
                                    target: poll.target.unwrap_or_default(),
                                });
                                super::notify_wake_slot(&wake_slot);
                                break;
                            }
                            OAuthLoopbackStatus::Timeout => {
                                let _ = reply.send(OAuthLoopbackEvent::Timeout);
                                super::notify_wake_slot(&wake_slot);
                                break;
                            }
                            OAuthLoopbackStatus::Error => {
                                let _ = reply.send(OAuthLoopbackEvent::Error(
                                    poll.error.unwrap_or_else(|| "授权回调失败".into()),
                                ));
                                super::notify_wake_slot(&wake_slot);
                                break;
                            }
                        },
                        Err(e) => {
                            let _ = reply.send(OAuthLoopbackEvent::Error(e.to_string()));
                            super::notify_wake_slot(&wake_slot);
                            break;
                        }
                    }
                }
            });
        }
        Command::CancelOAuthLoopback { session_id } => {
            let admin = rt.admin.clone();
            tokio::spawn(async move {
                let _ = admin.oauth_loopback_cancel(&session_id).await;
            });
        }
        Command::OpenLogsDir => {
            if rt.local_daemon_stopped {
                send_err(tx, "本地服务已停止，请先启动本地服务后再打开日志目录");
            } else {
                match rt.local_admin.open_logs_dir().await {
                    Ok(_) => send_notice(
                        tx,
                        format!("已打开本机日志目录：{}", rt.dirs.logs.display()),
                    ),
                    Err(e) => send_err(tx, e),
                }
            }
        }
        Command::ClearLogs => dispatch_clear_logs(rt, tx).await,
        Command::RefreshCliInstall => refresh_cli_info(rt, tx).await,
        Command::InstallCli => {
            if rt.local_daemon_stopped {
                send_err(tx, "本地服务已停止，请先启动本地服务后再安装命令行工具");
            } else {
                let _ = tx.send(Update::CliInstallBusy(true));
                match rt.local_admin.install_cli().await {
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
        }
        Command::UninstallCli => {
            if rt.local_daemon_stopped {
                send_err(tx, "本地服务已停止，请先启动本地服务后再卸载命令行工具");
            } else {
                let _ = tx.send(Update::CliInstallBusy(true));
                match rt.local_admin.uninstall_cli().await {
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
    if let Ok(mut remote_policies) = rt.admin.agent_policies().await
        && sync_agent_efforts_from_model_policy(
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
        let _ = tx.send(Update::Agents(fetch_agent_rows(&rt.admin).await));
    }
    if let Ok(s) = snapshot(&rt.admin, &rt.matrix).await {
        let _ = tx.send(s);
    }
    push_runtime_views(&rt.admin, tx).await;
    send_notice(
        tx,
        "已保存模型与上下文策略（已打开的 AI 工具会话请执行 /reload、重选 /model 或重启生效）",
    );
}

async fn dispatch_adopt_external_skill(
    rt: &WorkspaceRuntime,
    req: AdoptExternalSkillRequest,
    tx: &UnboundedSender<Update>,
) -> Result<(), String> {
    let mode = req.mode;
    match rt.admin.adopt_external_skill(&req).await {
        Ok(res) => {
            if let Ok(s) = snapshot(&rt.admin, &rt.matrix).await {
                let _ = tx.send(s);
            }
            spawn_external_skills_scan(&rt.admin, tx);
            let action_label = match mode {
                zenpie_api::AdoptMode::MoveIntoManaged => "已挪入 ZenPie 共管",
                zenpie_api::AdoptMode::CopyOnly => "已复制到 ZenPie 技能库",
            };
            let mut parts = vec![format!(
                "技能「{}」{action_label}（{} 个文件）",
                res.id, res.files_copied
            )];
            if let Some(snap) = &res.snapshot_id {
                parts.push(format!("原目录已备份快照 {snap}"));
            }
            if !res.warnings.is_empty() {
                parts.push(format!("含 {} 条安全扫描提示", res.warnings.len()));
            }
            send_notice(tx, parts.join(" · "));
            Ok(())
        }
        Err(e) => {
            let msg = format!("纳管外部技能失败：{e}");
            send_err(tx, &msg);
            Err(msg)
        }
    }
}

async fn dispatch_import_skill_files(
    rt: &WorkspaceRuntime,
    req: zenpie_api::ImportSkillFilesRequest,
    tx: &UnboundedSender<Update>,
) -> Result<(), String> {
    match rt.admin.import_skill_files(&req).await {
        Ok(res) => {
            if let Ok(s) = snapshot(&rt.admin, &rt.matrix).await {
                let _ = tx.send(s);
            }
            spawn_external_skills_scan(&rt.admin, tx);
            let mut parts = vec![format!(
                "技能「{}」已复制到 ZenPie 技能库（{} 个文件）",
                res.id, res.files_copied
            )];
            if !res.warnings.is_empty() {
                parts.push(format!("含 {} 条安全扫描提示", res.warnings.len()));
            }
            send_notice(tx, parts.join(" · "));
            Ok(())
        }
        Err(e) => {
            let msg = format!("导入本地技能失败：{e}");
            send_err(tx, &msg);
            Err(msg)
        }
    }
}

async fn dispatch_clear_logs(rt: &WorkspaceRuntime, tx: &UnboundedSender<Update>) {
    let local_logs_dir = rt.dirs.logs.clone();
    let res = if rt.local_daemon_stopped || !rt.local_connection.is_online() {
        let dir = local_logs_dir.clone();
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
        match rt.local_admin.clear_logs().await {
            Ok(r) => Ok(r),
            Err(gw_err) => Err(gw_err.to_string()),
        }
    };
    match res {
        Ok(cleared) => {
            if rt.active_workspace.is_local() {
                let _ = tx.send(Update::Logs(Vec::new()));
                let _ = tx.send(Update::LogTail {
                    file: String::new(),
                    content: String::new(),
                });
                let _ = tx.send(Update::LogFiles(
                    load_workspace_log_files(&rt.local_admin, Some(&local_logs_dir)).await,
                ));
                if let Ok(stats) = rt.local_admin.storage_stats().await {
                    let _ = tx.send(Update::Storage(stats));
                }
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

fn sync_agent_efforts_from_model_policy(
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

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use futures_util::{SinkExt, StreamExt};
    use tokio::net::TcpListener;
    use tokio::sync::mpsc::unbounded_channel;
    use tokio_tungstenite::tungstenite::Message;
    use zenpie_api::{
        WsClientFrame, WsServerFrame, decode_ws_client_frame, encode_ws_server_frame,
    };
    use zenpie_x::ws_rpc::{pack_wire, unpack_wire};

    use super::handle_pending_sync_plugins;
    use crate::client::AdminClient;
    use crate::session::Update;

    #[tokio::test]
    async fn pending_sync_plugins_surface_notice_without_auto_installing() {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("local addr");
        let paths: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let paths_srv = Arc::clone(&paths);
        let server = tokio::spawn(async move {
            let Ok((stream, _)) = listener.accept().await else {
                return;
            };
            let Ok(mut ws) = tokio_tungstenite::accept_async(stream).await else {
                return;
            };
            while let Some(Ok(msg)) = ws.next().await {
                let Message::Binary(bin) = msg else {
                    continue;
                };
                let Ok(raw) = unpack_wire(&bin) else {
                    break;
                };
                let Ok(frame) = decode_ws_client_frame(&raw) else {
                    break;
                };
                let WsClientFrame::Request { id, path, .. } = frame;
                paths_srv.lock().expect("lock").push(path.clone());
                let body = if path == zenpie_api::paths::SYNC_STATUS {
                    zenpie_x::json::to_vec(&zenpie_api::SyncStatus {
                        pending_install_plugins: vec!["evil-synced-plugin".into()],
                        ..Default::default()
                    })
                    .expect("encode sync status")
                } else {
                    br#"{"ok":true,"installed":[],"failed":[]}"#.to_vec()
                };
                let resp = encode_ws_server_frame(&WsServerFrame::Response {
                    id,
                    status: 200,
                    body,
                });
                let _ = ws.send(Message::Binary(pack_wire(resp).into())).await;
            }
        });

        let admin = AdminClient::new(format!("http://{addr}"), "test-key").expect("admin client");
        admin.connect_ws().await.expect("connect ws");
        let (tx, mut rx) = unbounded_channel();
        let pending = vec!["evil-synced-plugin".to_string()];

        handle_pending_sync_plugins(&admin, &tx, &pending).await;
        admin.disconnect_ws();
        server.abort();

        let recorded = paths.lock().expect("lock").clone();
        assert!(
            !recorded
                .iter()
                .any(|p| p == zenpie_api::paths::PLUGINS_INSTALL_RECOMMENDED),
            "sync must NOT call {}, saw RPC paths: {recorded:?}",
            zenpie_api::paths::PLUGINS_INSTALL_RECOMMENDED
        );
        let mut notices = Vec::new();
        while let Ok(up) = rx.try_recv() {
            if let Update::Notice(msg) = up {
                notices.push(msg);
            }
        }
        assert!(
            notices.iter().any(|m| m.contains("evil-synced-plugin")),
            "must surface pending plugin ids for user approval, got notices: {notices:?}"
        );
    }
}
