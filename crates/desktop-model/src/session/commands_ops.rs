use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use tokio::sync::mpsc::UnboundedSender;
use zenpie_api::{ProviderModelFetchStatus, ProviderModelsResponse, RefreshProviderModelsRequest};
use zenpie_x::ota::UpdateState;

use super::agent_autosync::{
    AutoResyncScope, auto_resync_local_agents, spawn_auto_resync_local_agents, stop_agent_takeover,
};
use super::commands::{CommandFlow, send_err, send_notice};
use super::commands_sync::dispatch_sync_and_io_command;
use super::plugin_sync::{mark_models_fresh_checked, push_plugins_local, run_safe_plugin_updates};
use super::quota_cache::mark_quota_fetched;
use super::runtime_views::{
    federated_traces, fetch_filtered_traces, has_active_trace_filter,
    set_active_usage_summary_query, set_active_usage_traces_query,
};
use super::views::{
    fetch_plugin_ui, live_agent_rows, manual_ota_check_feedback, ota_snapshot, policy_to_dto,
    push_runtime_views, remote_agent_rows, rules_snapshot_from_dto, snapshot,
};
use super::worker::{OtaBgEvent, WorkspaceRuntime};
use super::{Command, InstanceConnectionState, IssuedKeyBanner, Update};
use crate::agent_sync::AgentOwnershipMode;
use crate::autostart;
use crate::daemonctl::{DaemonCtl, DaemonOptions};
use crate::matrix::Matrix;
use crate::plugins::{PluginCenter, is_safe_batch_update_candidate};

fn format_refresh_models_outcome(
    req: &RefreshProviderModelsRequest,
    resp: &ProviderModelsResponse,
) -> Result<String, String> {
    let added = resp.routes_added.len();
    let suffix = if added > 0 {
        format!("，已自动补充 {added} 条模型路线")
    } else {
        String::new()
    };
    fn non_empty(s: &Option<String>) -> Option<&str> {
        s.as_deref().map(str::trim).filter(|v| !v.is_empty())
    }
    let (want_plugin, want_provider) = (non_empty(&req.plugin_id), non_empty(&req.provider_id));
    let scoped: Vec<_> = resp
        .providers
        .iter()
        .filter(|p| {
            want_plugin.is_none_or(|w| p.plugin_id == w)
                && want_provider.is_none_or(|w| p.provider_id == w)
        })
        .collect();
    if want_plugin.is_some()
        && want_provider.is_some()
        && let Some(entry) = scoped.first()
    {
        let label = if entry.label.trim().is_empty() {
            entry.provider_id.as_str()
        } else {
            entry.label.as_str()
        };
        return match entry.status {
            ProviderModelFetchStatus::Error => Err(format!(
                "刷新 {label} 模型列表失败：{}",
                entry.error.as_deref().unwrap_or("服务商请求失败")
            )),
            ProviderModelFetchStatus::Unconfigured => {
                Err(format!("{label} 尚未配置 API 密钥，无法刷新模型列表"))
            }
            _ if entry.models.len() > 10
                && entry.enabled_count == 0
                && entry.selection_mode.eq_ignore_ascii_case("allowlist") =>
            {
                Ok(format!(
                    "已刷新 {label} 模型列表（共 {} 个模型，超过 10 个未自动启用，请在「可用模型」按需开启）",
                    entry.models.len()
                ))
            }
            _ => Ok(format!(
                "已刷新 {label} 模型列表（共 {} 个模型{suffix}）",
                entry.models.len()
            )),
        };
    }
    let total: usize = scoped.iter().map(|p| p.models.len()).sum();
    Ok(format!("模型列表已刷新（共 {total} 个模型{suffix}）"))
}

fn reject_if_remote_for_local_files(rt: &WorkspaceRuntime, tx: &UnboundedSender<Update>) -> bool {
    if !rt.active_workspace.is_local() {
        send_err(
            tx,
            "当前正在操作远程服务器；为保护本机 AI 工具配置不被误改，请先切回「本机」",
        );
        true
    } else {
        false
    }
}

async fn finish_issued_key(
    rt: &WorkspaceRuntime,
    tx: &UnboundedSender<Update>,
    kind: &str,
    label: String,
    resp: zenpie_api::NewKeyResponse,
) {
    let _ = tx.send(Update::IssuedKey(IssuedKeyBanner {
        kind: kind.into(),
        id: resp.id,
        label,
        secret: resp.secret,
    }));
    send_notice(
        tx,
        format!("已生成新{kind}（请及时复制保存，关闭后不再显示）"),
    );
    push_runtime_views(&rt.admin, rt.active_local_host(), &rt.data_dir, tx).await;
}

async fn finish_peer_change(rt: &mut WorkspaceRuntime, tx: &UnboundedSender<Update>, msg: String) {
    send_notice(tx, msg);
    if rt.active_workspace.is_local() {
        rt.refresh_local_peers().await;
        rt.emit_workspace_state(tx);
    }
    push_runtime_views(&rt.admin, rt.active_local_host(), &rt.data_dir, tx).await;
}

async fn finish_runtime_notice(rt: &WorkspaceRuntime, tx: &UnboundedSender<Update>, msg: String) {
    send_notice(tx, msg);
    push_runtime_views(&rt.admin, rt.active_local_host(), &rt.data_dir, tx).await;
}

pub async fn dispatch_ops_command(
    rt: &mut WorkspaceRuntime,
    cmd: Command,
    tx: &UnboundedSender<Update>,
) -> CommandFlow {
    match cmd {
        Command::ProbePeer { id } => super::remote::handle_probe_peer(rt, id, tx).await,
        Command::AddPeer(req) => match rt.admin.add_peer(&req).await {
            Ok(info) => {
                finish_peer_change(
                    rt,
                    tx,
                    format!("已添加远程服务器 {}（{}）", info.name, info.id),
                )
                .await;
            }
            Err(e) => send_err(tx, e),
        },
        Command::RemovePeer { id } => match rt.admin.remove_peer(&id).await {
            Ok(_) => finish_peer_change(rt, tx, format!("已移除远程服务器 {id}")).await,
            Err(e) => send_err(tx, e),
        },
        Command::CreateApiKey(req) => {
            let label = req.label.clone();
            match rt.admin.add_api_key(&req).await {
                Ok(resp) => finish_issued_key(rt, tx, "AI 调用密钥", label, resp).await,
                Err(e) => send_err(tx, e),
            }
        }
        Command::RemoveApiKey { id } => match rt.admin.remove_api_key(&id).await {
            Ok(_) => finish_runtime_notice(rt, tx, format!("已删除 AI 调用密钥 {id}")).await,
            Err(e) => send_err(tx, e),
        },
        Command::CreateAdminKey { label } => match rt.admin.add_admin_key(&label).await {
            Ok(resp) => finish_issued_key(rt, tx, "管理密钥", label, resp).await,
            Err(e) => send_err(tx, e),
        },
        Command::RemoveAdminKey { id } => match rt.admin.remove_admin_key(&id).await {
            Ok(_) => finish_runtime_notice(rt, tx, format!("已删除管理密钥 {id}")).await,
            Err(e) => send_err(tx, e),
        },
        Command::AddZoneProfile(profile) => match rt.admin.add_zone_profile(&profile).await {
            Ok(saved) => {
                finish_runtime_notice(rt, tx, format!("已新增访问范围规则 {}", saved.id)).await
            }
            Err(e) => send_err(tx, e),
        },
        Command::UpdateZoneProfile(profile) => match rt.admin.update_zone_profile(&profile).await {
            Ok(saved) => {
                finish_runtime_notice(rt, tx, format!("已更新访问范围规则 {}", saved.id)).await
            }
            Err(e) => send_err(tx, e),
        },
        Command::RemoveZoneProfile { id } => match rt.admin.remove_zone_profile(&id).await {
            Ok(_) => finish_runtime_notice(rt, tx, format!("已删除访问范围规则 {id}")).await,
            Err(e) => send_err(tx, e),
        },
        Command::RestartDaemon => dispatch_restart_daemon(rt, tx).await,
        Command::ShutdownDaemon => dispatch_shutdown_daemon(rt, tx).await,
        Command::SetPoolStrategy {
            plugin,
            pool,
            strategy,
        } => match rt.admin.set_pool_strategy(&plugin, &pool, &strategy).await {
            Ok(_) => {
                finish_runtime_notice(rt, tx, format!("{plugin}/{pool} 轮换方式已设为 {strategy}"))
                    .await;
            }
            Err(e) => send_err(tx, e),
        },
        Command::RemovePoolKey {
            plugin,
            pool,
            key_id,
        } => match rt.admin.remove_pool_key(&plugin, &pool, key_id).await {
            Ok(_) => {
                finish_runtime_notice(rt, tx, format!("已从 {plugin}/{pool} 移除密钥 #{key_id}"))
                    .await;
                let (describe, status_view, error) =
                    fetch_plugin_ui(&rt.admin, rt.active_local_host(), &plugin).await;
                let _ = tx.send(Update::PluginUiLoaded {
                    plugin_id: plugin,
                    describe,
                    status_view,
                    error,
                });
                if let Ok(quotas) = rt.admin.provider_quotas_configured_with_force(true).await {
                    mark_quota_fetched(&rt.last_quota_fetch, Instant::now());
                    let _ = tx.send(Update::ProviderQuotas(quotas));
                }
                if let Some(ctx) = rt.make_auto_resync_ctx(tx) {
                    spawn_auto_resync_local_agents(ctx, AutoResyncScope::models(), None);
                }
            }
            Err(e) => send_err(tx, e),
        },
        Command::RefreshProviderModels {
            plugin_id,
            provider_id,
            sync_routes,
        } => {
            let _ = tx.send(Update::ProviderModelsRefreshing(true));
            let m_admin = rt.admin.clone();
            let m_host = rt.active_local_host_arc();
            let m_data = rt.data_dir.clone();
            let m_autosync = rt.make_auto_resync_ctx(tx);
            let m_stamp = Arc::clone(&rt.last_models_fresh_check);
            let m_tx = tx.clone();
            tokio::spawn(async move {
                let req = RefreshProviderModelsRequest {
                    plugin_id,
                    provider_id,
                    sync_routes,
                };
                match m_admin.refresh_provider_models(&req).await {
                    Ok(resp) => {
                        mark_models_fresh_checked(&m_stamp, Instant::now());
                        let outcome = format_refresh_models_outcome(&req, &resp);
                        let _ = m_tx.send(Update::ProviderModels(resp));
                        push_runtime_views(&m_admin, m_host.as_deref(), &m_data, &m_tx).await;
                        if let Some(ctx) = m_autosync {
                            let _ = auto_resync_local_agents(
                                &ctx,
                                AutoResyncScope::models(),
                                None,
                                None,
                            )
                            .await;
                        }
                        match outcome {
                            Ok(msg) => send_notice(&m_tx, msg),
                            Err(err) => send_err(&m_tx, err),
                        }
                    }
                    Err(e) => send_err(&m_tx, format!("刷新模型供应商列表失败：{e}")),
                }
                let _ = m_tx.send(Update::ProviderModelsRefreshing(false));
            });
        }
        Command::TestMcpServer { id } => {
            let t_admin = rt.admin.clone();
            let t_tx = tx.clone();
            tokio::spawn(async move {
                match t_admin.test_mcp_server(&id).await {
                    Ok(res) => {
                        let ok = res.ok;
                        let msg = if ok {
                            match res.tool_count {
                                Some(n) => format!(
                                    "MCPs「{id}」连接正常（{n} 个工具 · {}ms）",
                                    res.latency_ms
                                ),
                                None => format!("MCPs「{id}」连接正常（{}ms）", res.latency_ms),
                            }
                        } else {
                            format!(
                                "MCPs「{id}」连接测试失败：{}",
                                res.message.as_deref().unwrap_or("未知错误")
                            )
                        };
                        let _ = t_tx.send(Update::McpServerTested(res));
                        if ok {
                            send_notice(&t_tx, msg);
                        } else {
                            send_err(&t_tx, msg);
                        }
                    }
                    Err(e) => send_err(&t_tx, format!("测试 MCPs「{id}」失败：{e}")),
                }
            });
        }
        Command::DeleteMcpServer { id } => match rt.admin.delete_mcp_server(&id).await {
            Ok(_) => {
                if let Ok(update) = snapshot(&rt.admin, rt.active_local_host(), &rt.matrix).await {
                    let _ = tx.send(update);
                }
                finish_runtime_notice(rt, tx, format!("已删除 MCPs「{id}」并清理已保存的密钥"))
                    .await;
                if let Some(ctx) = rt.make_auto_resync_ctx(tx) {
                    spawn_auto_resync_local_agents(ctx, AutoResyncScope::mcp(), None);
                }
            }
            Err(e) => send_err(tx, e),
        },
        Command::SaveRouterSettings(next) => {
            let active_router = rt.admin.plugins().await.ok().and_then(|list| {
                list.into_iter()
                    .find(|p| {
                        matches!(p.state, zenpie_api::PluginState::Active { .. })
                            && p.slots.iter().any(|s| s.slot == "router")
                    })
                    .map(|p| p.id)
            });
            let Some(router_pid) = active_router else {
                send_err(tx, "未安装或未启用路由组件");
                return CommandFlow::Continue;
            };
            match rt.admin.put_settings(&router_pid, "default", &next).await {
                Ok(_) => {
                    finish_runtime_notice(rt, tx, "模型路线与默认模型已保存".into()).await;
                    if let Some(ctx) = rt.make_auto_resync_ctx(tx) {
                        spawn_auto_resync_local_agents(ctx, AutoResyncScope::models(), None);
                    }
                }
                Err(e) => send_err(tx, e),
            }
        }
        Command::SavePipeline(cfg) => match rt.admin.put_pipeline(&cfg).await {
            Ok(status) => {
                let _ = tx.send(Update::Pipeline(status));
                send_notice(tx, "请求处理与用量统计配置已更新");
            }
            Err(e) => send_err(tx, e),
        },
        Command::SaveProtocol(cfg) => match rt.admin.put_protocol(&cfg).await {
            Ok(status) => {
                let _ = tx.send(Update::Protocol(status));
                send_notice(tx, "接口协议转换配置已更新");
            }
            Err(e) => send_err(tx, e),
        },
        Command::FlushObserver { id } => match rt.admin.flush_observer(&id).await {
            Ok(res) => {
                if res.flushed {
                    send_notice(
                        tx,
                        format!(
                            "已将用量统计插件 {id} 的待保存记录立即写入（累计处理 {} 条）",
                            res.delivered_events
                        ),
                    );
                } else {
                    send_err(
                        tx,
                        format!(
                            "写入用量统计插件 {id} 的待保存记录失败：{}",
                            res.error.unwrap_or_default()
                        ),
                    );
                }
                if let Ok(p) = rt.admin.pipeline().await {
                    let _ = tx.send(Update::Pipeline(p));
                }
            }
            Err(e) => send_err(tx, e),
        },
        Command::SaveGlobalRules { content } => {
            if rt.active_workspace.is_local() {
                match crate::agent_sync::save_global_rules(&rt.config_dir, &content) {
                    Ok(snap) => {
                        let _ = tx.send(Update::GlobalRules(snap));
                        let _ = tx.send(Update::Agents(
                            live_agent_rows(&rt.host, &rt.config_dir, &rt.data_dir).await,
                        ));
                        if let Ok(st) = rt.admin.sync_status().await {
                            let _ = tx.send(Update::Sync(st));
                        }
                        if let Some(ctx) = rt.make_auto_resync_ctx(tx) {
                            spawn_auto_resync_local_agents(ctx, AutoResyncScope::rules(), None);
                        }
                        send_notice(tx, "全局指令规则（AGENTS.md）已保存");
                    }
                    Err(e) => send_err(tx, e),
                }
            } else {
                match rt.admin.put_agent_rules(&content).await {
                    Ok(dto) => {
                        let _ = tx.send(Update::GlobalRules(rules_snapshot_from_dto(dto)));
                        let _ = tx.send(Update::Agents(
                            remote_agent_rows(&rt.admin, &rt.host, &rt.data_dir).await,
                        ));
                        send_notice(tx, "远程服务器全局指令规则（AGENTS.md）已保存");
                    }
                    Err(e) => send_err(tx, format!("保存远程全局规则失败：{e}")),
                }
            }
        }
        Command::SaveAgentSyncPolicy { plugin_id, policy } => {
            dispatch_save_agent_policy(rt, plugin_id, policy, tx).await;
        }
        Command::ProbeAgentPending {
            plugin_id,
            policy,
            fingerprint,
        } => {
            if !rt.active_workspace.is_local() {
                return CommandFlow::Continue;
            }
            let has_changes = Box::pin(crate::agent_sync::probe_agent_sync_has_changes(
                &rt.local_admin,
                &rt.host,
                &rt.config_dir,
                &rt.data_dir,
                &rt.local_inference_url,
                &plugin_id,
                &policy,
            ))
            .await
            .unwrap_or(true);
            let _ = tx.send(Update::AgentPendingChanges {
                plugin_id,
                fingerprint,
                has_changes,
            });
        }
        Command::RollbackAgentSync {
            plugin_id,
            snapshot: snap_id,
        } => {
            if reject_if_remote_for_local_files(rt, tx) {
                return CommandFlow::Continue;
            }
            match rt.host.rollback(&snap_id) {
                Ok(()) => {
                    let _ = tx.send(Update::Agents(
                        live_agent_rows(&rt.host, &rt.config_dir, &rt.data_dir).await,
                    ));
                    send_notice(tx, format!("{plugin_id} 已恢复到备份版本 {snap_id}"));
                }
                Err(e) => send_err(tx, e),
            }
        }
        Command::CopyAgentLaunchCmd { plugin_id } => {
            dispatch_copy_launch_cmd(rt, plugin_id, tx).await;
        }
        Command::RedetectAgents => {
            let detections = rt.host.redetect_agents();
            let rows = live_agent_rows(&rt.host, &rt.config_dir, &rt.data_dir).await;
            let detected_active = rows.iter().filter(|r| r.active && r.detected).count();
            let detected_total = detections.values().filter(|(d, _)| *d).count();
            let _ = tx.send(Update::Agents(rows));
            if rt.active_workspace.is_local() {
                if let Ok(s) = snapshot(&rt.admin, Some(&rt.host), &rt.matrix).await {
                    let _ = tx.send(s);
                }
                push_runtime_views(&rt.admin, Some(&rt.host), &rt.data_dir, tx).await;
            }
            let notice = if detected_total == 0 {
                "重新检测完成：本机暂未检测到已安装的 AI 工具".into()
            } else if detected_active == detected_total {
                format!("重新检测完成：本机已检测到 {detected_total} 个 AI 工具")
            } else {
                format!(
                    "重新检测完成：本机已检测到 {detected_total} 个 AI 工具（其中 {detected_active} 个已启用）"
                )
            };
            send_notice(tx, notice);
        }
        Command::SetAutostart(enabled) => {
            let res = if enabled {
                autostart::enable(&rt.autostart_cfg)
            } else {
                autostart::disable(&rt.autostart_cfg)
            };
            match res {
                Ok(()) => {
                    let _ = tx.send(Update::Autostart(enabled));
                    send_notice(
                        tx,
                        if enabled {
                            "已开启登录自启（启动系统托盘）"
                        } else {
                            "已关闭登录自启"
                        },
                    );
                }
                Err(e) => {
                    let _ = tx.send(Update::Autostart(
                        autostart::is_enabled(&rt.autostart_cfg).unwrap_or(false),
                    ));
                    send_err(tx, e);
                }
            }
        }
        Command::SetUpdatePrefs(prefs) => {
            let prev_auto_plugins = rt.auto_update_plugins.load(Ordering::Acquire);
            let next_auto_plugins = prefs.auto_update_plugins;
            let saved_res = if let Some(u) = &mut rt.updater {
                u.set_prefs(prefs).map(|()| Some(ota_snapshot(u)))
            } else {
                prefs.save(&rt.config_dir).map(|()| None)
            };
            match saved_res {
                Ok(maybe_snap) => {
                    if let Some(snap) = maybe_snap {
                        let _ = tx.send(Update::Ota(snap));
                    }
                    rt.idle_ota_guard.reset();
                    rt.idle_ota_earliest_at = None;
                    rt.auto_update_plugins
                        .store(next_auto_plugins, Ordering::Release);
                    send_notice(tx, "更新偏好已保存");
                    if !prev_auto_plugins && next_auto_plugins {
                        let ctx = rt.make_sync_ctx(tx);
                        tokio::spawn(async move {
                            if let Ok(local) = ctx.plugins.local_snapshot().await
                                && local.installed.iter().any(is_safe_batch_update_candidate)
                            {
                                run_safe_plugin_updates(&ctx, false).await;
                            }
                        });
                    }
                }
                Err(e) => send_err(tx, e),
            }
        }
        Command::OtaCheck => dispatch_ota_check(rt, tx),
        Command::OtaDownload(offer) => dispatch_ota_download(rt, offer, tx),
        Command::OtaRestartAndApply => return dispatch_ota_restart(rt, tx).await,
        Command::LoadUsageSummary(query) => {
            set_active_usage_summary_query(query.clone());
            let admin = rt.admin.clone();
            let tx = tx.clone();
            tokio::spawn(async move {
                let (sum_res, budget_res) = tokio::join!(
                    admin.usage_summary_query(&query),
                    admin.usage_budget(query.tz_offset_mins),
                );
                if let Ok(sum) = sum_res {
                    let _ = tx.send(Update::UsageSummary(sum));
                }
                if let Ok(budget) = budget_res {
                    let _ = tx.send(Update::UsageBudget(Some(budget)));
                }
            });
        }
        Command::LoadUsageTraces(query) => {
            let filtered = has_active_trace_filter(&query);
            set_active_usage_traces_query(filtered.then(|| query.clone()));
            let admin = rt.admin.clone();
            let nodes = if rt.active_workspace.is_local() {
                rt.managed_nodes.clone()
            } else {
                Vec::new()
            };
            let tx = tx.clone();
            tokio::spawn(async move {
                let rows = if filtered || query.limit.is_some() {
                    fetch_filtered_traces(&admin, &query).await
                } else {
                    federated_traces(&admin, &nodes).await
                };
                let _ = tx.send(Update::Traces(rows));
            });
        }
        Command::LoadUsageBudget { tz_offset_mins } => {
            let admin = rt.admin.clone();
            let tx = tx.clone();
            tokio::spawn(async move {
                let _ = tx.send(Update::UsageBudget(
                    admin.usage_budget(tz_offset_mins).await.ok(),
                ));
            });
        }
        Command::LoadTraceDetail { request_id } => {
            let admin = rt.admin.clone();
            let tx = tx.clone();
            tokio::spawn(async move {
                let result = admin
                    .usage_trace_detail(&request_id)
                    .await
                    .map(Box::new)
                    .map_err(|e| e.to_string());
                let _ = tx.send(Update::TraceDetail { request_id, result });
            });
        }
        Command::LoadTracePreview {
            request_id,
            kind,
            item_name,
        } => {
            let admin = rt.admin.clone();
            let tx = tx.clone();
            tokio::spawn(async move {
                let result = admin
                    .usage_trace_preview(&request_id, kind.as_deref(), item_name.as_deref())
                    .await
                    .map_err(|e| e.to_string());
                let _ = tx.send(Update::TracePreview { request_id, result });
            });
        }
        Command::ClearUsageHistory => match rt.admin.usage_clear().await {
            Ok(_) => {
                send_notice(tx, "已清空历史用量与请求记录");
                let nodes: &[crate::federation::DesktopNodeRecord] =
                    if rt.active_workspace.is_local() {
                        &rt.managed_nodes
                    } else {
                        &[]
                    };
                super::views::push_monitor_views(&rt.admin, rt.active_local_host(), nodes, tx)
                    .await;
            }
            Err(e) => send_err(tx, format!("清空用量历史失败：{e}")),
        },
        other => return Box::pin(dispatch_sync_and_io_command(rt, other, tx)).await,
    }
    CommandFlow::Continue
}

async fn dispatch_restart_daemon(rt: &mut WorkspaceRuntime, tx: &UnboundedSender<Update>) {
    if !rt.active_workspace.is_local() {
        send_err(
            tx,
            "当前正在操作远程服务器；如需重启本地服务，请先切回「本机」工作区",
        );
        return;
    }
    rt.local_connection = InstanceConnectionState::Connecting;
    let _ = tx.send(Update::LocalServiceState {
        state: InstanceConnectionState::Connecting,
        version: rt.local_version.clone(),
    });
    send_notice(tx, "正在重启本地服务…");
    if let Some(c) = rt.ctl.take() {
        let _ = c.stop().await;
    } else {
        let _ = crate::daemonctl::stop_running_daemon(
            &rt.dirs.runtime,
            Some(&rt.daemon_path),
            crate::daemonctl::DEFAULT_STOP_TIMEOUT,
        )
        .await;
    }
    rt.local_daemon_stopped = false;
    rt.stream = None;
    let _ = tx.send(Update::SseConnected(false));
    match DaemonCtl::start(&DaemonOptions::new(rt.daemon_path.clone())).await {
        Ok(new_ctl) => {
            rt.local_inference_url = new_ctl.inference_url().to_string();
            rt.local_admin = new_ctl.admin().clone();
            rt.inference_url = rt.local_inference_url.clone();
            rt.admin = rt.local_admin.clone();
            rt.ctl = Some(new_ctl);
            rt.matrix = Matrix::new(rt.admin.clone(), Some(Arc::clone(&rt.host)));
            rt.plugins = PluginCenter::new(
                rt.admin.clone(),
                Some(Arc::clone(&rt.host)),
                rt.data_dir.clone(),
                rt.cache_dir.clone(),
            );
            rt.sse_reconnect_at = None;
            rt.refresh_local_health().await;
            rt.refresh_local_peers().await;
            rt.emit_workspace_state(tx);
            if let Ok(s) = snapshot(&rt.admin, Some(&rt.host), &rt.matrix).await {
                let _ = tx.send(s);
            }
            push_plugins_local(&rt.plugins, false, tx).await;
            push_runtime_views(&rt.admin, Some(&rt.host), &rt.data_dir, tx).await;
            send_notice(tx, "本地服务已重启");
        }
        Err(e) => {
            rt.local_connection = InstanceConnectionState::Disconnected;
            rt.sse_reconnect_at = Some(tokio::time::Instant::now() + Duration::from_secs(2));
            let _ = tx.send(Update::LocalServiceState {
                state: InstanceConnectionState::Disconnected,
                version: rt.local_version.clone(),
            });
            send_err(tx, format!("重启本地服务失败：{e}"));
        }
    }
}

async fn dispatch_shutdown_daemon(rt: &mut WorkspaceRuntime, tx: &UnboundedSender<Update>) {
    if !rt.active_workspace.is_local() {
        send_err(
            tx,
            "当前正在操作远程服务器；如需停止本地服务，请先切回「本机」工作区",
        );
        return;
    }
    let res = if let Some(c) = rt.ctl.take() {
        c.stop().await.map_err(|e| e.to_string())
    } else {
        rt.local_admin
            .shutdown()
            .await
            .map(|_| ())
            .map_err(|e| e.to_string())
    };
    match res {
        Ok(()) => {
            rt.local_daemon_stopped = true;
            rt.local_connection = InstanceConnectionState::Stopped;
            rt.stream = None;
            rt.sse_reconnect_at = None;
            let _ = tx.send(Update::SseConnected(false));
            let _ = tx.send(Update::LocalServiceState {
                state: InstanceConnectionState::Stopped,
                version: rt.local_version.clone(),
            });
            send_notice(tx, "本地服务已停止");
        }
        Err(e) => send_err(tx, format!("停止本地服务失败：{e}")),
    }
}

async fn dispatch_save_agent_policy(
    rt: &mut WorkspaceRuntime,
    plugin_id: String,
    policy: crate::agent_sync::AgentSyncPolicy,
    tx: &UnboundedSender<Update>,
) {
    if rt.active_workspace.is_local() {
        let was_taken_over = crate::agent_sync::load_agent_sync_policies(&rt.config_dir)
            .get(&plugin_id)
            .is_some_and(|p| p.mode != AgentOwnershipMode::Private);
        let stops_takeover = policy.mode == AgentOwnershipMode::Private;
        match crate::agent_sync::save_agent_sync_policy(&rt.config_dir, &plugin_id, policy) {
            Ok(_) => {
                send_notice(tx, format!("已保存 {plugin_id} 同步方式与范围"));
                if was_taken_over && stops_takeover {
                    stop_agent_takeover(rt, &plugin_id, tx).await;
                } else {
                    if !stops_takeover && let Some(ctx) = rt.make_auto_resync_ctx(tx) {
                        let _ = auto_resync_local_agents(
                            &ctx,
                            AutoResyncScope::all(),
                            Some(&plugin_id),
                            None,
                        )
                        .await;
                    }
                    let _ = tx.send(Update::Agents(
                        live_agent_rows(&rt.host, &rt.config_dir, &rt.data_dir).await,
                    ));
                }
            }
            Err(e) => send_err(tx, e),
        }
    } else {
        let mut policies_dto = match rt.admin.agent_policies().await {
            Ok(dto) => dto,
            Err(e) => {
                send_err(tx, format!("读取远程同步策略失败：{e}"));
                return;
            }
        };
        policies_dto
            .policies
            .insert(plugin_id.clone(), policy_to_dto(&policy));
        match rt.admin.put_agent_policies(&policies_dto).await {
            Ok(_) => {
                let _ = tx.send(Update::Agents(
                    remote_agent_rows(&rt.admin, &rt.host, &rt.data_dir).await,
                ));
                send_notice(tx, format!("已保存远程服务器 {plugin_id} 同步策略"));
            }
            Err(e) => send_err(tx, format!("保存远程同步策略失败：{e}")),
        }
    }
}

async fn dispatch_copy_launch_cmd(
    rt: &WorkspaceRuntime,
    plugin_id: String,
    tx: &UnboundedSender<Update>,
) {
    if reject_if_remote_for_local_files(rt, tx) {
        return;
    }
    crate::agent_labels::refresh_from_local_host_async(&rt.host).await;
    let Some(spec) = crate::agent_labels::launch_spec_for(&plugin_id) else {
        send_err(tx, "该 AI 工具未声明终端启动命令配置");
        return;
    };
    if let Err(e) = spec.validate() {
        send_err(tx, format!("启动配置无效：{e}"));
        return;
    }
    let agent_id = crate::agent_labels::canonical_agent_key(&plugin_id);
    let display_name =
        crate::agent_labels::resolve_agent_label_with_fallback(&plugin_id, &plugin_id);
    if !rt
        .host
        .inspect_shell_wrapper_status(&plugin_id, &agent_id)
        .launcher_active
    {
        send_err(
            tx,
            "终端自动启动尚未写入，请先打开「接管」开关并重新保存后再复制启动命令",
        );
        return;
    }
    let cli_info = crate::cli_install::inspect(&rt.dirs);
    let zenpie_in_path =
        cli_info.status == crate::cli_install::CliInstallStatus::Installed && cli_info.dir_in_path;
    let zenpie_exe = cli_info
        .executable_path
        .or_else(|| std::env::current_exe().ok());
    match crate::agent_sync::build_manual_launch_command(
        crate::agent_sync::ManualLaunchCommandInput {
            agent_id: &agent_id,
            zenpie_exe: zenpie_exe.as_deref(),
            zenpie_in_path,
            is_windows: cfg!(windows),
        },
    ) {
        Ok(command) => {
            let _ = tx.send(Update::AgentLaunchCommandReady {
                display_name,
                command,
            });
        }
        Err(e) => send_err(tx, e),
    }
}

fn dispatch_ota_check(rt: &mut WorkspaceRuntime, tx: &UnboundedSender<Update>) {
    rt.idle_ota_guard.reset();
    rt.idle_ota_earliest_at = None;
    let Some(u) = &mut rt.updater else {
        send_err(tx, "更新器未初始化，无法检查更新");
        return;
    };
    match u.begin_background_check() {
        Ok(Some((bg_client, bg_cfg, bg_cache))) => {
            rt.manual_check_in_flight = true;
            let _ = tx.send(Update::Ota(ota_snapshot(u)));
            let bg_ota_tx = rt.ota_bg_tx.clone();
            tokio::spawn(async move {
                let result =
                    zenpie_x::ota::check_latest_cached(&bg_client, &bg_cfg, &bg_cache, true).await;
                let _ = bg_ota_tx.send(OtaBgEvent::Checked {
                    manual: true,
                    result,
                });
            });
        }
        Ok(None) => {
            let _ = tx.send(Update::Ota(ota_snapshot(u)));
            if matches!(u.state(), UpdateState::Checking) {
                rt.manual_check_in_flight = true;
            } else if let Some(feedback) = manual_ota_check_feedback(u.state(), false) {
                let _ = tx.send(feedback);
            }
        }
        Err(e) => {
            let _ = tx.send(Update::Ota(ota_snapshot(u)));
            send_err(tx, format!("检查更新失败：{e}"));
        }
    }
}

fn dispatch_ota_download(
    rt: &mut WorkspaceRuntime,
    offer: zenpie_x::ota::ReleaseOffer,
    tx: &UnboundedSender<Update>,
) {
    rt.idle_ota_guard.reset();
    rt.idle_ota_earliest_at = None;
    let Some(u) = &mut rt.updater else {
        send_err(tx, "更新器未初始化，无法下载更新");
        return;
    };
    if matches!(u.state(), UpdateState::Downloading { .. }) {
        rt.pending_manual_download = true;
        let _ = tx.send(Update::Ota(ota_snapshot(u)));
        return;
    }
    if let UpdateState::Ready(prep) = u.state() {
        let ready_ver = prep.version.clone();
        let _ = tx.send(Update::Ota(ota_snapshot(u)));
        send_notice(
            tx,
            format!("更新包 v{ready_ver} 已校验就绪，点击「立即重启更新」应用"),
        );
        return;
    }
    let version = offer.version.clone();
    match u.begin_background_download(version.clone()) {
        Ok((dl_client, dl_cfg, dl_data, dl_target)) => {
            let _ = tx.send(Update::Ota(ota_snapshot(u)));
            let bg_ota_tx = rt.ota_bg_tx.clone();
            let prog_tx = rt.ota_bg_tx.clone();
            let prog_ver = version.clone();
            let last_sent = std::sync::Mutex::new(Instant::now() - Duration::from_secs(1));
            tokio::spawn(async move {
                let result = zenpie_x::ota::download_and_stage_with_progress(
                    &dl_client,
                    &dl_cfg,
                    &offer,
                    &dl_data,
                    &dl_target,
                    move |downloaded_bytes, total_bytes| {
                        let emit = last_sent
                            .lock()
                            .map(|mut ts| {
                                let due = ts.elapsed() >= Duration::from_millis(250)
                                    || total_bytes.is_some_and(|t| downloaded_bytes >= t);
                                if due {
                                    *ts = Instant::now();
                                }
                                due
                            })
                            .unwrap_or(false);
                        if emit {
                            let _ = prog_tx.send(OtaBgEvent::Progress {
                                version: prog_ver.clone(),
                                downloaded_bytes,
                                total_bytes,
                            });
                        }
                    },
                )
                .await;
                let _ = bg_ota_tx.send(OtaBgEvent::Staged {
                    manual: true,
                    version,
                    result,
                });
            });
        }
        Err(e) => {
            let _ = tx.send(Update::Ota(ota_snapshot(u)));
            send_err(tx, format!("无法开始下载更新：{e}"));
        }
    }
}

async fn dispatch_ota_restart(
    rt: &mut WorkspaceRuntime,
    tx: &UnboundedSender<Update>,
) -> CommandFlow {
    rt.idle_ota_guard.reset();
    rt.idle_ota_earliest_at = None;
    let Some(apply_lock) = crate::updater::OtaApplyLock::try_acquire(&rt.dirs.data.join("update"))
    else {
        send_notice(tx, "正在重启并完成更新，请稍候…");
        return CommandFlow::Continue;
    };
    let Some(u) = &mut rt.updater else {
        drop(apply_lock);
        send_err(tx, "更新器未初始化，无法重启更新");
        return CommandFlow::Continue;
    };
    if !u.is_ready() {
        let _ = u.hydrate_staged_from_disk();
    }
    if !u.is_ready() {
        drop(apply_lock);
        let _ = tx.send(Update::Ota(ota_snapshot(u)));
        send_err(tx, "尚未下载就绪，无法重启更新");
        return CommandFlow::Continue;
    }
    match u.restart_to_apply(rt.ctl.take()).await {
        Ok(armed) => {
            armed.keep_until_exit();
            apply_lock.keep_until_exit();
            rt.restarting_for_update = true;
            let _ = tx.send(Update::QuitApp);
            CommandFlow::Break
        }
        Err(e) => {
            drop(apply_lock);
            let _ = tx.send(Update::Ota(ota_snapshot(u)));
            send_err(tx, e);
            CommandFlow::Continue
        }
    }
}
