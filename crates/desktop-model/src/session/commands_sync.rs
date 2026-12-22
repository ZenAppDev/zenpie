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
use super::commands::CommandFlow;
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

pub async fn dispatch_sync_and_io_command(
    rt: &mut WorkspaceRuntime,
    cmd: Command,
    tx: &UnboundedSender<Update>,
) -> CommandFlow {
    match cmd {
        Command::SyncFetch => match rt.admin.sync_fetch().await {
            Ok(st) => {
                let msg = format!(
                    "远程仓库检查完成：待拉取 {} 项，待推送 {} 项，冲突 {} 项",
                    st.remote_ahead.len(),
                    st.local_ahead.len(),
                    st.conflicts.len()
                );
                let _ = tx.send(Update::Sync(st));
                let _ = tx.send(Update::Notice(msg));
            }
            Err(e) => {
                let _ = tx.send(Update::Error(e.to_string()));
            }
        },
        Command::SyncPull { apply } => match rt.admin.sync_pull(apply).await {
            Ok(res) => {
                let msg = if !res.conflicts.is_empty() {
                    format!(
                        "拉取已暂停：发现 {} 项配置冲突，请选择保留哪一版",
                        res.conflicts.len()
                    )
                } else if res.applied {
                    format!("已应用 {} 项远程配置变更", res.applied_files.len())
                } else {
                    format!("预览：远程仓库有 {} 项待拉取变更", res.remote_ahead.len())
                };
                let _ = tx.send(Update::Notice(msg));
                if res.applied {
                    rt.managed_nodes = load_managed_nodes(rt.data_dir.clone()).await;
                    rt.refresh_local_peers().await;
                    rt.remote_health =
                        probe_all_managed_servers(&rt.managed_nodes, Some(&rt.local_admin)).await;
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
                    let remaining =
                        auto_install_pending_sync_plugins(rt, &res.pending_install_plugins, tx)
                            .await;
                    if !remaining.is_empty() {
                        let _ = tx.send(Update::Notice(format!(
                            "以下同步插件未能自动安装：{}",
                            remaining.join("、")
                        )));
                    }
                }
                push_runtime_views(&rt.admin, rt.active_local_host(), &rt.data_dir, tx).await;
            }
            Err(e) => {
                let _ = tx.send(Update::Error(e.to_string()));
            }
        },
        Command::SyncPush { message } => match rt.admin.sync_push(message.as_deref()).await {
            Ok(res) => {
                let msg = if !res.conflicts.is_empty() {
                    format!(
                        "推送已暂停：发现 {} 项配置冲突，请选择保留哪一版",
                        res.conflicts.len()
                    )
                } else if res.pushed {
                    format!("已推送 {} 项配置变更", res.pushed_files.len())
                } else {
                    "当前与远程仓库一致，无需推送".into()
                };
                let _ = tx.send(Update::Notice(msg));
                push_runtime_views(&rt.admin, rt.active_local_host(), &rt.data_dir, tx).await;
            }
            Err(e) => {
                let _ = tx.send(Update::Error(e.to_string()));
            }
        },
        Command::SyncResolve { path, choice } => match rt.admin.sync_resolve(&path, choice).await {
            Ok(st) => {
                let _ = tx.send(Update::Sync(st));
                let _ = tx.send(Update::Notice(format!("已解决冲突：{path}")));
            }
            Err(e) => {
                let _ = tx.send(Update::Error(e.to_string()));
            }
        },
        Command::SyncUpdateConfig(cfg) => match rt.admin.put_sync_config(&cfg).await {
            Ok(resp) => {
                if let Some(phrase) = resp.generated_sync_key {
                    let _ = tx.send(Update::GeneratedSyncKey(phrase));
                }
                let _ = tx.send(Update::Notice("备份与同步配置已保存".into()));
                if let Ok(st) = rt.admin.sync_status().await {
                    let _ = tx.send(Update::Sync(st));
                }
            }
            Err(e) => {
                let _ = tx.send(Update::Error(e.to_string()));
            }
        },
        Command::SyncTestConnection { request, reply } => {
            let admin = rt.admin.clone();
            let wake_slot = rt.wake_slot.clone();
            tokio::spawn(async move {
                let res = admin.sync_test(&request).await.map_err(|e| e.to_string());
                let _ = reply.send(res);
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
                        rt.managed_nodes = load_managed_nodes(rt.data_dir.clone()).await;
                        rt.refresh_local_peers().await;
                        rt.remote_health =
                            probe_all_managed_servers(&rt.managed_nodes, Some(&rt.local_admin))
                                .await;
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
                        if let Ok(s) = snapshot(&rt.admin, rt.active_local_host(), &rt.matrix).await
                        {
                            let _ = tx.send(s);
                        }
                        push_runtime_views(&rt.admin, rt.active_local_host(), &rt.data_dir, tx)
                            .await;
                        reload_local_prefs(rt, tx);
                        if let Some(ctx) = rt.make_auto_resync_ctx(tx) {
                            spawn_auto_resync_local_agents(ctx, AutoResyncScope::all(), None);
                        }
                        let _ = tx.send(Update::Notice(msg.clone()));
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
                let _ = tx.send(Update::Notice("模型路线与默认模型已保存".into()));
            }
            Err(e) => {
                let _ = tx.send(Update::Error(format!("保存模型路线配置失败：{e}")));
            }
        },
        Command::UpdateProviderModelsSelection(req) => {
            match rt.admin.put_provider_models_selection(&req).await {
                Ok(resp) => {
                    let _ = tx.send(Update::ProviderModels(resp));
                    push_runtime_views(&rt.admin, rt.active_local_host(), &rt.data_dir, tx).await;
                    if let Some(ctx) = rt.make_auto_resync_ctx(tx) {
                        spawn_auto_resync_local_agents(ctx, AutoResyncScope::models(), None);
                    }
                    let _ = tx.send(Update::Notice("已更新模型开关".into()));
                }
                Err(e) => {
                    let _ = tx.send(Update::Error(format!("更新模型开关失败：{e}")));
                }
            }
        }
        Command::SaveModelPolicy(policy) => {
            let prev_policy = rt.admin.model_policy().await.ok();
            match rt.admin.put_model_policy(&policy).await {
                Ok(saved) => {
                    let mut agents_updated = false;
                    if rt.active_workspace.is_local() {
                        let installed_agent_plugins: Vec<String> = rt
                            .host
                            .plugins()
                            .into_iter()
                            .filter(|p| p.slots.iter().any(|s| s == "agent"))
                            .map(|p| p.id)
                            .collect();
                        let changed = sync_local_agent_efforts_from_model_policy(
                            &rt.config_dir,
                            &installed_agent_plugins,
                            prev_policy.as_ref(),
                            &saved,
                        );
                        agents_updated = !changed.is_empty();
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
                        if rt.active_workspace.is_local() {
                            let _ = tx.send(Update::Agents(
                                live_agent_rows(&rt.host, &rt.config_dir, &rt.data_dir).await,
                            ));
                        } else {
                            let _ = tx.send(Update::Agents(
                                remote_agent_rows(&rt.admin, &rt.host, &rt.data_dir).await,
                            ));
                        }
                    }
                    let report = if let Some(ctx) = rt.make_auto_resync_ctx(tx) {
                        auto_resync_local_agents(&ctx, AutoResyncScope::models(), None, None).await
                    } else {
                        Default::default()
                    };
                    let synced_names = report.synced_names;
                    let failed_count = report.failed_count;
                    if let Ok(s) = snapshot(&rt.admin, rt.active_local_host(), &rt.matrix).await {
                        let _ = tx.send(s);
                    }
                    push_runtime_views(&rt.admin, rt.active_local_host(), &rt.data_dir, tx).await;
                    let notice = if !synced_names.is_empty() {
                        let first = &synced_names[0];
                        let target_desc = if synced_names.len() == 1 {
                            format!("{first} 配置")
                        } else {
                            format!("{first} 等 {} 个 AI 工具", synced_names.len())
                        };
                        let fail_suffix = if failed_count > 0 {
                            format!("，另有 {failed_count} 个 AI 工具同步失败")
                        } else {
                            String::new()
                        };
                        format!(
                            "已保存模型与上下文策略，并自动同步 {target_desc}{fail_suffix}（已打开的会话请执行 /reload、重选 /model 或重启生效）"
                        )
                    } else if failed_count > 0 {
                        format!(
                            "已保存模型与上下文策略，但自动同步 {failed_count} 个 AI 工具失败，请到「AI 工具」页手动同步"
                        )
                    } else {
                        "已保存模型与上下文策略（已打开的 AI 工具会话请执行 /reload、重选 /model 或重启生效）"
                            .to_string()
                    };
                    let _ = tx.send(Update::Notice(notice));
                }
                Err(e) => {
                    let _ = tx.send(Update::Error(format!("保存模型与上下文策略失败：{e}")));
                }
            }
        }
        Command::SetWebSearchMode(mode) => {
            let mut policy = match rt.admin.web_search_policy().await {
                Ok(p) => p,
                Err(e) => {
                    let _ = tx.send(Update::Error(format!("读取联网搜索策略失败：{e}")));
                    return CommandFlow::Continue;
                }
            };
            policy.mode = mode;
            match rt.admin.put_web_search_policy(&policy).await {
                Ok(saved) => {
                    let label = match saved.mode {
                        WebSearchMode::Auto => "自动",
                        WebSearchMode::NativeOnly => "仅使用模型自带搜索",
                        WebSearchMode::Emulate => "使用搜索工具",
                        WebSearchMode::Off => "关闭",
                        _ => "自动",
                    };
                    let _ = tx.send(Update::WebSearchPolicy(saved));
                    push_runtime_views(&rt.admin, rt.active_local_host(), &rt.data_dir, tx).await;
                    let _ = tx.send(Update::Notice(format!("已将联网搜索模式设为「{label}」")));
                }
                Err(e) => {
                    let _ = tx.send(Update::Error(format!("更新联网搜索模式失败：{e}")));
                }
            }
        }
        Command::LoadNetworkConfig => match rt.admin.network_config().await {
            Ok(cfg) => {
                let _ = tx.send(Update::NetworkConfig(cfg));
            }
            Err(e) => {
                let _ = tx.send(Update::Error(format!("读取网络与代理配置失败：{e}")));
            }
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
                let _ = tx.send(Update::Notice("已保存网络与代理配置并立即生效".into()));
            }
            Err(e) => {
                let _ = tx.send(Update::Error(format!("保存网络与代理配置失败：{e}")));
            }
        },
        Command::SetProviderProtocol(req) => match rt.admin.set_provider_protocol(&req).await {
            Ok(_) => {
                let label = req
                    .protocol
                    .as_deref()
                    .filter(|s| !s.trim().is_empty() && !s.eq_ignore_ascii_case("auto"))
                    .unwrap_or("自动匹配");
                let _ = tx.send(Update::Notice(format!("已更新上游协议：{label}")));
                super::views::push_runtime_views(
                    &rt.admin,
                    rt.active_local_host(),
                    &rt.data_dir,
                    tx,
                )
                .await;
            }
            Err(e) => {
                let _ = tx.send(Update::Error(format!("更新上游协议失败：{e}")));
            }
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
                        let msg = format!(
                            "代理连通测试成功：HTTP {}（{}ms · {}）",
                            res.status, res.latency_ms, res.source
                        );
                        let _ = t_tx.send(Update::NetworkTestResult(Ok(res)));
                        let _ = t_tx.send(Update::Notice(msg));
                    }
                    Err(e) => {
                        let msg = e.to_string();
                        let _ = t_tx.send(Update::NetworkTestResult(Err(msg.clone())));
                        let _ = t_tx.send(Update::Error(format!("代理连通测试失败：{msg}")));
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
                let files = load_workspace_log_files(&l_admin, l_dir.as_deref()).await;
                let _ = l_tx.send(Update::LogFiles(files));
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
                    Err(e) => {
                        let _ =
                            l_tx.send(Update::Error(format!("读取日志文件「{file}」失败：{e}")));
                    }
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
        Command::AdoptExternalSkill(req) => {
            if !rt.active_workspace.is_local() {
                let _ = tx.send(Update::Error(
                    "外部全局技能属于本机电脑配置，请先切回「本机」工作区".into(),
                ));
            } else {
                let targets_for_sync = req.targets.clone();
                let mode = req.mode;
                let host = std::sync::Arc::clone(&rt.host);
                let adopt_res = tokio::task::spawn_blocking(move || host.adopt_external_skill(req))
                    .await
                    .map_err(|e| e.to_string())
                    .and_then(|r| r.map_err(|e| e.to_string()));
                match adopt_res {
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
                        if let Ok(s) = snapshot(&rt.admin, rt.active_local_host(), &rt.matrix).await
                        {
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
                        let _ = tx.send(Update::Notice(parts.join(" · ")));
                    }
                    Err(e) => {
                        let _ = tx.send(Update::Error(format!("纳管外部技能失败：{e}")));
                    }
                }
            }
        }
        Command::RemoveBrokenExternalLink(path) => {
            if !rt.active_workspace.is_local() {
                let _ = tx.send(Update::Error("清理失效链接仅适用于本机工作区".into()));
            } else {
                let host = std::sync::Arc::clone(&rt.host);
                let target = path.clone();
                let res =
                    tokio::task::spawn_blocking(move || host.remove_broken_external_link(&target))
                        .await
                        .map_err(|e| e.to_string())
                        .and_then(|r| r.map_err(|e| e.to_string()));
                match res {
                    Ok(()) => {
                        spawn_external_skills_scan(&rt.host, tx);
                        let _ = tx.send(Update::Notice(format!(
                            "已清理失效技能链接：{}",
                            path.display()
                        )));
                    }
                    Err(e) => {
                        let _ = tx.send(Update::Error(format!("清理失效链接失败：{e}")));
                    }
                }
            }
        }
        Command::RemoveInvalidLocalSkill(path) => {
            if !rt.active_workspace.is_local() {
                let _ = tx.send(Update::Error("删除无效目录仅适用于本机工作区".into()));
            } else {
                let host = std::sync::Arc::clone(&rt.host);
                let target = path.clone();
                let res =
                    tokio::task::spawn_blocking(move || host.remove_invalid_local_skill(&target))
                        .await
                        .map_err(|e| e.to_string())
                        .and_then(|r| r.map_err(|e| e.to_string()));
                match res {
                    Ok(()) => {
                        spawn_external_skills_scan(&rt.host, tx);
                        let _ = tx.send(Update::Notice(format!(
                            "已删除无效技能目录：{}",
                            path.display()
                        )));
                    }
                    Err(e) => {
                        let _ = tx.send(Update::Error(format!("删除无效目录失败：{e}")));
                    }
                }
            }
        }
        Command::DeleteExternalSkill { name, paths } => {
            if !rt.active_workspace.is_local() {
                let _ = tx.send(Update::Error("删除未纳管技能仅适用于本机工作区".into()));
            } else {
                let host = std::sync::Arc::clone(&rt.host);
                let target_paths = paths.clone();
                let res =
                    tokio::task::spawn_blocking(move || host.remove_external_skill(&target_paths))
                        .await
                        .map_err(|e| e.to_string())
                        .and_then(|r| r.map_err(|e| e.to_string()));
                match res {
                    Ok(count) => {
                        spawn_external_skills_scan(&rt.host, tx);
                        let msg = if count > 1 {
                            format!("已删除未纳管技能「{name}」（清理 {count} 处路径）")
                        } else {
                            format!("已删除未纳管技能「{name}」")
                        };
                        let _ = tx.send(Update::Notice(msg));
                    }
                    Err(e) => {
                        let _ =
                            tx.send(Update::Error(format!("删除未纳管技能「{name}」失败：{e}")));
                    }
                }
            }
        }
        Command::OpenLogsDir => match open_directory_in_explorer(&rt.dirs.logs) {
            Ok(()) => {
                let _ = tx.send(Update::Notice(format!(
                    "已打开本机日志目录：{}",
                    rt.dirs.logs.display()
                )));
            }
            Err(e) => {
                let _ = tx.send(Update::Error(e));
            }
        },
        Command::ClearLogs => {
            let local_logs_dir = rt.active_local_logs_dir().map(Path::to_path_buf);
            let res = match rt.admin.clear_logs().await {
                Ok(r) => Ok(r),
                Err(gw_err) => {
                    if let Some(dir) = local_logs_dir.clone()
                        && (rt.local_daemon_stopped || !rt.local_connection.is_online())
                    {
                        tokio::task::spawn_blocking(move || {
                            zenpie_x::logging::clear_log_files(&dir)
                        })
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
                    let files =
                        load_workspace_log_files(&rt.admin, local_logs_dir.as_deref()).await;
                    let _ = tx.send(Update::LogFiles(files));
                    if let Ok(stats) = rt.admin.storage_stats().await {
                        let _ = tx.send(Update::Storage(stats));
                    }
                    let _ = tx.send(Update::Notice(format_clear_logs_notice(
                        cleared.freed_bytes,
                        cleared.removed_files,
                        cleared.truncated_files,
                    )));
                }
                Err(e) => {
                    let _ = tx.send(Update::Error(format!("清理日志失败：{e}")));
                }
            }
        }
        Command::RefreshCliInstall => {
            let s_dirs = rt.dirs.clone();
            if let Ok(info) =
                tokio::task::spawn_blocking(move || crate::cli_install::inspect(&s_dirs)).await
            {
                let _ = tx.send(Update::CliInstallInfo(info));
            }
        }
        Command::InstallCli => {
            let _ = tx.send(Update::CliInstallBusy(true));
            let s_dirs = rt.dirs.clone();
            let res = tokio::task::spawn_blocking(move || crate::cli_install::install(&s_dirs))
                .await
                .map_err(|e| e.to_string())
                .and_then(|r| r);
            match res {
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
                    let _ = tx.send(Update::Notice(msg));
                }
                Err(e) => {
                    let s_dirs = rt.dirs.clone();
                    if let Ok(info) =
                        tokio::task::spawn_blocking(move || crate::cli_install::inspect(&s_dirs))
                            .await
                    {
                        let _ = tx.send(Update::CliInstallInfo(info));
                    }
                    let _ = tx.send(Update::Error(format!("安装命令行工具失败：{e}")));
                }
            }
            let _ = tx.send(Update::CliInstallBusy(false));
        }
        Command::UninstallCli => {
            let _ = tx.send(Update::CliInstallBusy(true));
            let s_dirs = rt.dirs.clone();
            let res = tokio::task::spawn_blocking(move || crate::cli_install::uninstall(&s_dirs))
                .await
                .map_err(|e| e.to_string())
                .and_then(|r| r);
            match res {
                Ok(info) => {
                    let _ = tx.send(Update::CliInstallInfo(info));
                    let msg = if cfg!(target_os = "windows") {
                        "已从用户 PATH 移除 ZenPie 命令行目录".to_string()
                    } else {
                        "已卸载 zenpie 命令行软链".to_string()
                    };
                    let _ = tx.send(Update::Notice(msg));
                }
                Err(e) => {
                    let s_dirs = rt.dirs.clone();
                    if let Ok(info) =
                        tokio::task::spawn_blocking(move || crate::cli_install::inspect(&s_dirs))
                            .await
                    {
                        let _ = tx.send(Update::CliInstallInfo(info));
                    }
                    let _ = tx.send(Update::Error(format!("卸载命令行工具失败：{e}")));
                }
            }
            let _ = tx.send(Update::CliInstallBusy(false));
        }
        #[cfg(target_os = "windows")]
        Command::RecreateWindowsShortcuts => {
            let s_dirs = rt.dirs.clone();
            let res = tokio::task::spawn_blocking(move || {
                crate::win_install::ensure_windows_shortcuts(&s_dirs)
            })
            .await
            .map_err(|e| e.to_string())
            .and_then(|r| r);
            match res {
                Ok(_report) => {
                    let info = crate::win_install::windows_install_info(&rt.dirs);
                    let _ = tx.send(Update::InstallInfo(info));
                    let _ = tx.send(Update::Notice("已重新创建桌面与开始菜单快捷方式".into()));
                }
                Err(e) => {
                    let _ = tx.send(Update::Error(format!("重新创建快捷方式失败：{e}")));
                }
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

pub fn sync_local_agent_efforts_from_model_policy(
    config_dir: &Path,
    installed_agent_plugins: &[String],
    prev: Option<&ModelPolicyDto>,
    saved: &ModelPolicyDto,
) -> Vec<String> {
    let existing = crate::agent_sync::load_agent_sync_policies(config_dir);
    let mut candidate_plugins: BTreeSet<String> = existing.keys().cloned().collect();
    for pid in installed_agent_plugins {
        let trimmed = pid.trim();
        if !trimmed.is_empty() {
            candidate_plugins.insert(trimmed.to_string());
        }
    }

    let mut updated = Vec::new();
    for plugin_id in candidate_plugins {
        if !crate::agent_labels::capabilities_for(&plugin_id).supports_effort() {
            continue;
        }
        let agent_id = agent_key_for_plugin(&plugin_id);
        if agent_id.is_empty() {
            continue;
        }
        let prev_eff =
            prev.and_then(|p| clean_policy_effort(p.reasoning_effort_for_agent(Some(&agent_id))));
        let next_eff = clean_policy_effort(saved.reasoning_effort_for_agent(Some(&agent_id)));
        if prev.is_some() && prev_eff == next_eff {
            continue;
        }
        match existing.get(&plugin_id) {
            Some(pol) => {
                if clean_policy_effort(pol.reasoning_effort.as_deref()) == next_eff {
                    continue;
                }
                let mut next_pol = pol.clone();
                next_pol.reasoning_effort = next_eff;
                if crate::agent_sync::save_agent_sync_policy(config_dir, &plugin_id, next_pol)
                    .is_ok()
                {
                    updated.push(plugin_id);
                }
            }
            None => {
                if next_eff.is_some() {
                    let next_pol = crate::agent_sync::AgentSyncPolicy {
                        reasoning_effort: next_eff,
                        ..Default::default()
                    };
                    if crate::agent_sync::save_agent_sync_policy(config_dir, &plugin_id, next_pol)
                        .is_ok()
                    {
                        updated.push(plugin_id);
                    }
                }
            }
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
        if !crate::agent_labels::capabilities_for(plugin_id).supports_effort() {
            continue;
        }
        let agent_id = agent_key_for_plugin(plugin_id);
        if agent_id.is_empty() {
            continue;
        }
        let prev_eff =
            prev.and_then(|p| clean_policy_effort(p.reasoning_effort_for_agent(Some(&agent_id))));
        let next_eff = clean_policy_effort(saved.reasoning_effort_for_agent(Some(&agent_id)));
        if prev.is_some() && prev_eff == next_eff {
            continue;
        }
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
    use super::*;
    use crate::agent_sync::{
        AgentOwnershipMode, AgentSyncPolicy, load_agent_sync_policies, save_agent_sync_policy,
    };

    #[test]
    fn sync_local_agent_efforts_updates_and_clears_without_clobbering_unrelated_agents() {
        let dir = tempfile::tempdir().expect("tempdir");
        save_agent_sync_policy(
            dir.path(),
            "agent-alpha",
            AgentSyncPolicy {
                mode: AgentOwnershipMode::FullTakeover,
                default_model: Some("model-a".into()),
                reasoning_effort: Some("high".into()),
                ..Default::default()
            },
        )
        .expect("seed alpha");
        save_agent_sync_policy(
            dir.path(),
            "agent-beta",
            AgentSyncPolicy {
                default_model: Some("model-b".into()),
                reasoning_effort: Some("medium".into()),
                ..Default::default()
            },
        )
        .expect("seed beta");

        let installed = vec![
            "agent-alpha".to_string(),
            "agent-beta".to_string(),
            "agent-gamma".to_string(),
        ];

        let prev = ModelPolicyDto {
            per_agent_reasoning_effort: BTreeMap::from([("alpha".into(), "high".into())]),
            ..Default::default()
        };
        let saved_reset = ModelPolicyDto {
            global_max_context_tokens: Some(262_144),
            ..Default::default()
        };
        let changed = sync_local_agent_efforts_from_model_policy(
            dir.path(),
            &installed,
            Some(&prev),
            &saved_reset,
        );
        assert_eq!(changed, vec!["agent-alpha"]);

        let loaded = load_agent_sync_policies(dir.path());
        assert_eq!(loaded["agent-alpha"].reasoning_effort, None);
        assert_eq!(loaded["agent-alpha"].mode, AgentOwnershipMode::FullTakeover);
        assert_eq!(
            loaded["agent-alpha"].default_model.as_deref(),
            Some("model-a")
        );

        assert_eq!(
            loaded["agent-beta"].reasoning_effort.as_deref(),
            Some("medium")
        );
        assert_eq!(loaded["agent-beta"].mode, AgentOwnershipMode::Private);

        assert!(!loaded.contains_key("agent-gamma"));

        let saved_set = ModelPolicyDto {
            global_max_context_tokens: Some(262_144),
            per_agent_reasoning_effort: BTreeMap::from([
                ("alpha".into(), "low".into()),
                ("Gamma Agent".into(), "MAX".into()),
            ]),
            ..Default::default()
        };
        let changed2 = sync_local_agent_efforts_from_model_policy(
            dir.path(),
            &installed,
            Some(&saved_reset),
            &saved_set,
        );
        assert_eq!(changed2, vec!["agent-alpha", "agent-gamma"]);

        let loaded2 = load_agent_sync_policies(dir.path());
        assert_eq!(
            loaded2["agent-alpha"].reasoning_effort.as_deref(),
            Some("low")
        );
        assert_eq!(
            loaded2["agent-gamma"].reasoning_effort.as_deref(),
            Some("max")
        );
        assert_eq!(loaded2["agent-gamma"].mode, AgentOwnershipMode::Private);
        assert_eq!(
            loaded2["agent-beta"].reasoning_effort.as_deref(),
            Some("medium")
        );

        let saved_ctx_only = ModelPolicyDto {
            global_max_context_tokens: Some(524_288),
            ..saved_set.clone()
        };
        let changed3 = sync_local_agent_efforts_from_model_policy(
            dir.path(),
            &installed,
            Some(&saved_set),
            &saved_ctx_only,
        );
        assert!(changed3.is_empty());
    }

    #[test]
    fn sync_remote_agent_efforts_clears_and_updates_in_place() {
        let mut policies = BTreeMap::from([
            (
                "agent-alpha".to_string(),
                AgentSyncPolicyDto {
                    reasoning_effort: Some("high".into()),
                    ..Default::default()
                },
            ),
            (
                "agent-beta".to_string(),
                AgentSyncPolicyDto {
                    reasoning_effort: Some("low".into()),
                    ..Default::default()
                },
            ),
        ]);
        let prev = ModelPolicyDto {
            per_agent_reasoning_effort: BTreeMap::from([("alpha".into(), "high".into())]),
            ..Default::default()
        };
        let saved = ModelPolicyDto::default();
        assert!(sync_remote_agent_efforts_from_model_policy(
            &mut policies,
            Some(&prev),
            &saved
        ));
        assert_eq!(policies["agent-alpha"].reasoning_effort, None);
        assert_eq!(
            policies["agent-beta"].reasoning_effort.as_deref(),
            Some("low")
        );
    }

    #[test]
    fn format_clear_logs_notice_summarizes_empty_removed_and_truncated() {
        assert_eq!(
            format_clear_logs_notice(0, 0, 0),
            "已清空实时日志，当前日志文件已为空"
        );
        assert!(format_clear_logs_notice(2048, 2, 0).contains("删除 2 个"));
        assert!(format_clear_logs_notice(4096, 0, 1).contains("清空 1 个活跃"));
        let mixed = format_clear_logs_notice(8192, 3, 2);
        assert!(mixed.contains("删除 3 个") && mixed.contains("清空 2 个"));
    }
}
