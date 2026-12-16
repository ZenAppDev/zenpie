//! 会话命令分发器（下半部）：服务密钥、模型路线、本机 AI 工具同步、登录自启、OTA、多设备同步与诊断日志。

use tokio::sync::mpsc::UnboundedSender;
use zenpie_api::{ProviderModelFetchStatus, ProviderModelsResponse, RefreshProviderModelsRequest};
use zenpie_x::ota::UpdateState;

use super::agent_autosync::{
    AutoResyncScope, auto_resync_local_agents, spawn_auto_resync_local_agents,
};
use super::commands::CommandFlow;
use super::commands_sync::dispatch_sync_and_io_command;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use super::plugin_sync::{mark_models_fresh_checked, push_plugins_local, run_safe_plugin_updates};
use super::quota_cache::mark_quota_fetched;
use super::views::{
    fetch_plugin_ui, live_agent_rows, manual_ota_check_feedback, ota_snapshot, policy_to_dto,
    push_runtime_views, remote_agent_rows, rules_snapshot_from_dto, snapshot,
};
use super::worker::{OtaBgEvent, WorkspaceRuntime};
use super::{Command, InstanceConnectionState, IssuedKeyBanner, Update};
use crate::autostart::{self, EnableOutcome};
use crate::daemonctl::{DaemonCtl, DaemonOptions};
use crate::matrix::Matrix;
use crate::plugins::{PluginCenter, is_safe_batch_update_candidate};

fn format_refresh_models_outcome(
    req: &RefreshProviderModelsRequest,
    resp: &ProviderModelsResponse,
) -> Result<String, String> {
    let added_routes = resp.routes_added.len();
    let suffix = if added_routes > 0 {
        format!("，已自动补充 {added_routes} 条模型路线")
    } else {
        String::new()
    };

    let want_plugin = req
        .plugin_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let want_provider = req
        .provider_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let scoped: Vec<_> = resp
        .providers
        .iter()
        .filter(|p| {
            want_plugin.is_none_or(|want| p.plugin_id == want)
                && want_provider.is_none_or(|want| p.provider_id == want)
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
            _ => {
                if entry.models.len() > 10
                    && entry.enabled_count == 0
                    && entry.selection_mode.eq_ignore_ascii_case("allowlist")
                {
                    Ok(format!(
                        "已刷新 {label} 模型列表（共 {} 个模型，超过 10 个未自动启用，请在「可用模型」按需开启）",
                        entry.models.len()
                    ))
                } else {
                    Ok(format!(
                        "已刷新 {label} 模型列表（共 {} 个模型{suffix}）",
                        entry.models.len()
                    ))
                }
            }
        };
    }

    let total: usize = scoped.iter().map(|p| p.models.len()).sum();
    Ok(format!("模型列表已刷新（共 {total} 个模型{suffix}）"))
}

fn reject_if_remote_for_local_files(rt: &WorkspaceRuntime, tx: &UnboundedSender<Update>) -> bool {
    if !rt.active_workspace.is_local() {
        let _ = tx.send(Update::Error(
            "当前正在操作远程服务器；为保护本机 AI 编程工具配置不被误改，请先切回「本机」".into(),
        ));
        true
    } else {
        false
    }
}

pub(super) async fn dispatch_ops_command(
    rt: &mut WorkspaceRuntime,
    cmd: Command,
    tx: &UnboundedSender<Update>,
) -> CommandFlow {
    match cmd {
        Command::ProbePeer { id } => {
            let _ = tx.send(Update::RemoteServerProbing {
                id: id.clone(),
                testing: true,
            });
            rt.wake_ui();
            match rt.admin.probe_peer(&id).await {
                Ok(info) => {
                    if rt.active_workspace.is_local()
                        && let Some(rec) = rt.managed_nodes.iter().find(|r| r.id == id).cloned()
                        && let (Some(url), Some(key)) = (&rec.admin_url, &rec.admin_key)
                        && !url.trim().is_empty()
                        && !key.trim().is_empty()
                    {
                        let entry = match super::remote::probe_remote_server(
                            url,
                            key,
                            Some(&rt.local_admin),
                        )
                        .await
                        {
                            Ok(rep) => super::remote::RemoteHealthEntry {
                                online: true,
                                latency_ms: Some(rep.latency_ms),
                                version: Some(rep.version),
                                last_error: None,
                            },
                            Err(err) => super::remote::RemoteHealthEntry {
                                online: false,
                                latency_ms: None,
                                version: None,
                                last_error: Some(err),
                            },
                        };
                        rt.remote_health.insert(id.clone(), entry);
                    }
                    let _ = tx.send(Update::Notice(format!(
                        "远程服务器 {} 连接测试完成（{:?}）",
                        info.name, info.health
                    )));
                    if rt.active_workspace.is_local() {
                        rt.refresh_local_peers().await;
                        rt.emit_workspace_state(tx);
                    }
                    push_runtime_views(&rt.admin, rt.active_local_host(), &rt.data_dir, tx).await;
                }
                Err(e) => {
                    let _ = tx.send(Update::Error(e.to_string()));
                }
            }
            let _ = tx.send(Update::RemoteServerProbing { id, testing: false });
            rt.wake_ui();
        }
        Command::AddPeer(req) => match rt.admin.add_peer(&req).await {
            Ok(info) => {
                let _ = tx.send(Update::Notice(format!(
                    "已添加远程服务器 {}（{}）",
                    info.name, info.id
                )));
                if rt.active_workspace.is_local() {
                    rt.refresh_local_peers().await;
                    rt.emit_workspace_state(tx);
                }
                push_runtime_views(&rt.admin, rt.active_local_host(), &rt.data_dir, tx).await;
            }
            Err(e) => {
                let _ = tx.send(Update::Error(e.to_string()));
            }
        },
        Command::RemovePeer { id } => match rt.admin.remove_peer(&id).await {
            Ok(_) => {
                let _ = tx.send(Update::Notice(format!("已移除远程服务器 {id}")));
                if rt.active_workspace.is_local() {
                    rt.refresh_local_peers().await;
                    rt.emit_workspace_state(tx);
                }
                push_runtime_views(&rt.admin, rt.active_local_host(), &rt.data_dir, tx).await;
            }
            Err(e) => {
                let _ = tx.send(Update::Error(e.to_string()));
            }
        },
        Command::CreateApiKey(req) => {
            let label = req.label.clone();
            match rt.admin.add_api_key(&req).await {
                Ok(resp) => {
                    let _ = tx.send(Update::IssuedKey(IssuedKeyBanner {
                        kind: "AI 调用密钥".into(),
                        id: resp.id,
                        label,
                        secret: resp.secret,
                    }));
                    let _ = tx.send(Update::Notice(
                        "已生成新 AI 调用密钥（请及时复制保存，关闭后不再显示）".into(),
                    ));
                    push_runtime_views(&rt.admin, rt.active_local_host(), &rt.data_dir, tx).await;
                }
                Err(e) => {
                    let _ = tx.send(Update::Error(e.to_string()));
                }
            }
        }
        Command::RemoveApiKey { id } => match rt.admin.remove_api_key(&id).await {
            Ok(_) => {
                let _ = tx.send(Update::Notice(format!("已删除 AI 调用密钥 {id}")));
                push_runtime_views(&rt.admin, rt.active_local_host(), &rt.data_dir, tx).await;
            }
            Err(e) => {
                let _ = tx.send(Update::Error(e.to_string()));
            }
        },
        Command::CreateAdminKey { label } => match rt.admin.add_admin_key(&label).await {
            Ok(resp) => {
                let _ = tx.send(Update::IssuedKey(IssuedKeyBanner {
                    kind: "管理密钥".into(),
                    id: resp.id,
                    label,
                    secret: resp.secret,
                }));
                let _ = tx.send(Update::Notice(
                    "已生成新管理密钥（请及时复制保存，关闭后不再显示）".into(),
                ));
                push_runtime_views(&rt.admin, rt.active_local_host(), &rt.data_dir, tx).await;
            }
            Err(e) => {
                let _ = tx.send(Update::Error(e.to_string()));
            }
        },
        Command::RemoveAdminKey { id } => match rt.admin.remove_admin_key(&id).await {
            Ok(_) => {
                let _ = tx.send(Update::Notice(format!("已删除管理密钥 {id}")));
                push_runtime_views(&rt.admin, rt.active_local_host(), &rt.data_dir, tx).await;
            }
            Err(e) => {
                let _ = tx.send(Update::Error(e.to_string()));
            }
        },
        Command::AddZoneProfile(profile) => match rt.admin.add_zone_profile(&profile).await {
            Ok(saved) => {
                let _ = tx.send(Update::Notice(format!("已新增访问范围规则 {}", saved.id)));
                push_runtime_views(&rt.admin, rt.active_local_host(), &rt.data_dir, tx).await;
            }
            Err(e) => {
                let _ = tx.send(Update::Error(e.to_string()));
            }
        },
        Command::UpdateZoneProfile(profile) => match rt.admin.update_zone_profile(&profile).await {
            Ok(saved) => {
                let _ = tx.send(Update::Notice(format!("已更新访问范围规则 {}", saved.id)));
                push_runtime_views(&rt.admin, rt.active_local_host(), &rt.data_dir, tx).await;
            }
            Err(e) => {
                let _ = tx.send(Update::Error(e.to_string()));
            }
        },
        Command::RemoveZoneProfile { id } => match rt.admin.remove_zone_profile(&id).await {
            Ok(_) => {
                let _ = tx.send(Update::Notice(format!("已删除访问范围规则 {id}")));
                push_runtime_views(&rt.admin, rt.active_local_host(), &rt.data_dir, tx).await;
            }
            Err(e) => {
                let _ = tx.send(Update::Error(e.to_string()));
            }
        },
        Command::RestartDaemon => {
            if !rt.active_workspace.is_local() {
                let _ = tx.send(Update::Error(
                    "当前正在操作远程服务器；如需重启本地服务，请先切回「本机」工作区".into(),
                ));
                return CommandFlow::Continue;
            }
            rt.local_connection = InstanceConnectionState::Connecting;
            let _ = tx.send(Update::LocalServiceState {
                state: InstanceConnectionState::Connecting,
                version: rt.local_version.clone(),
            });
            let _ = tx.send(Update::Notice("正在重启本地服务…".into()));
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
            match DaemonCtl::start(&DaemonOptions::new(rt.daemon_path.clone())).await {
                Ok(new_ctl) => {
                    rt.local_daemon_stopped = false;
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
                    rt.stream = None;
                    rt.sse_reconnect_at = None;
                    let _ = tx.send(Update::SseConnected(false));
                    rt.refresh_local_health().await;
                    rt.refresh_local_peers().await;
                    rt.emit_workspace_state(tx);
                    if let Ok(s) = snapshot(&rt.admin, Some(&rt.host), &rt.matrix).await {
                        let _ = tx.send(s);
                    }
                    push_plugins_local(&rt.plugins, false, tx).await;
                    push_runtime_views(&rt.admin, Some(&rt.host), &rt.data_dir, tx).await;
                    let _ = tx.send(Update::Notice("本地服务已重启".into()));
                }
                Err(e) => {
                    rt.local_daemon_stopped = false;
                    rt.local_connection = InstanceConnectionState::Disconnected;
                    rt.stream = None;
                    rt.sse_reconnect_at =
                        Some(tokio::time::Instant::now() + Duration::from_secs(2));
                    let _ = tx.send(Update::SseConnected(false));
                    let _ = tx.send(Update::LocalServiceState {
                        state: InstanceConnectionState::Disconnected,
                        version: rt.local_version.clone(),
                    });
                    let _ = tx.send(Update::Error(format!("重启本地服务失败：{e}")));
                }
            }
        }
        Command::ShutdownDaemon => {
            if !rt.active_workspace.is_local() {
                let _ = tx.send(Update::Error(
                    "当前正在操作远程服务器；如需停止本地服务，请先切回「本机」工作区".into(),
                ));
                return CommandFlow::Continue;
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
                    let _ = tx.send(Update::Notice("本地服务已停止".into()));
                }
                Err(e) => {
                    let _ = tx.send(Update::Error(format!("停止本地服务失败：{e}")));
                }
            }
        }
        Command::SetPoolStrategy {
            plugin,
            pool,
            strategy,
        } => match rt.admin.set_pool_strategy(&plugin, &pool, &strategy).await {
            Ok(_) => {
                let _ = tx.send(Update::Notice(format!(
                    "{plugin}/{pool} 轮换方式已设为 {strategy}"
                )));
                push_runtime_views(&rt.admin, rt.active_local_host(), &rt.data_dir, tx).await;
            }
            Err(e) => {
                let _ = tx.send(Update::Error(e.to_string()));
            }
        },
        Command::RemovePoolKey {
            plugin,
            pool,
            key_id,
        } => match rt.admin.remove_pool_key(&plugin, &pool, key_id).await {
            Ok(_) => {
                let _ = tx.send(Update::Notice(format!(
                    "已从 {plugin}/{pool} 移除密钥 #{key_id}"
                )));
                push_runtime_views(&rt.admin, rt.active_local_host(), &rt.data_dir, tx).await;
                let (describe, status_view, error) =
                    fetch_plugin_ui(&rt.admin, rt.active_local_host(), &plugin).await;
                let _ = tx.send(Update::PluginUiLoaded {
                    plugin_id: plugin,
                    describe,
                    status_view,
                    error,
                });
                if let Ok(quotas) = rt.admin.provider_quotas_configured_with_force(true).await {
                    mark_quota_fetched(&rt.last_quota_fetch, std::time::Instant::now());
                    let _ = tx.send(Update::ProviderQuotas(quotas));
                }
                if let Some(ctx) = rt.make_auto_resync_ctx(tx) {
                    spawn_auto_resync_local_agents(ctx, AutoResyncScope::models(), None);
                }
            }
            Err(e) => {
                let _ = tx.send(Update::Error(e.to_string()));
            }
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
                        mark_models_fresh_checked(&m_stamp, std::time::Instant::now());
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
                            Ok(msg) => {
                                let _ = m_tx.send(Update::Notice(msg));
                            }
                            Err(err) => {
                                let _ = m_tx.send(Update::Error(err));
                            }
                        }
                    }
                    Err(e) => {
                        let _ = m_tx.send(Update::Error(format!("刷新模型供应商列表失败：{e}")));
                    }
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
                            let _ = t_tx.send(Update::Notice(msg));
                        } else {
                            let _ = t_tx.send(Update::Error(msg));
                        }
                    }
                    Err(e) => {
                        let _ = t_tx.send(Update::Error(format!("测试 MCPs「{id}」失败：{e}")));
                    }
                }
            });
        }
        Command::DeleteMcpServer { id } => match rt.admin.delete_mcp_server(&id).await {
            Ok(_) => {
                if let Ok(update) = snapshot(&rt.admin, rt.active_local_host(), &rt.matrix).await {
                    let _ = tx.send(update);
                }
                push_runtime_views(&rt.admin, rt.active_local_host(), &rt.data_dir, tx).await;
                if let Some(ctx) = rt.make_auto_resync_ctx(tx) {
                    spawn_auto_resync_local_agents(ctx, AutoResyncScope::mcp(), None);
                }
                let _ = tx.send(Update::Notice(format!(
                    "已删除 MCPs「{id}」并清理已保存的密钥"
                )));
            }
            Err(e) => {
                let _ = tx.send(Update::Error(e.to_string()));
            }
        },
        Command::SaveRouterSettings(next) => {
            let active_router = rt
                .admin
                .plugins()
                .await
                .ok()
                .and_then(|list| {
                    list.into_iter().find(|p| {
                        matches!(p.state, zenpie_api::PluginState::Active { .. })
                            && p.slots.iter().any(|s| s.slot == "router")
                    })
                })
                .map(|p| p.id);
            let Some(router_pid) = active_router else {
                let _ = tx.send(Update::Error("未安装或未启用路由组件".into()));
                return CommandFlow::Continue;
            };
            match rt.admin.put_settings(&router_pid, "default", &next).await {
                Ok(_) => {
                    push_runtime_views(&rt.admin, rt.active_local_host(), &rt.data_dir, tx).await;
                    if let Some(ctx) = rt.make_auto_resync_ctx(tx) {
                        spawn_auto_resync_local_agents(ctx, AutoResyncScope::models(), None);
                    }
                    let _ = tx.send(Update::Notice("模型路线与默认模型已保存".into()));
                }
                Err(e) => {
                    let _ = tx.send(Update::Error(e.to_string()));
                }
            }
        }
        Command::SavePipeline(cfg) => match rt.admin.put_pipeline(&cfg).await {
            Ok(status) => {
                let _ = tx.send(Update::Pipeline(status));
                let _ = tx.send(Update::Notice("请求处理与用量统计配置已更新".into()));
            }
            Err(e) => {
                let _ = tx.send(Update::Error(e.to_string()));
            }
        },
        Command::SaveProtocol(cfg) => match rt.admin.put_protocol(&cfg).await {
            Ok(status) => {
                let _ = tx.send(Update::Protocol(status));
                let _ = tx.send(Update::Notice("接口协议转换配置已更新".into()));
            }
            Err(e) => {
                let _ = tx.send(Update::Error(e.to_string()));
            }
        },
        Command::FlushObserver { id } => match rt.admin.flush_observer(&id).await {
            Ok(res) => {
                if res.flushed {
                    let _ = tx.send(Update::Notice(format!(
                        "已将用量统计插件 {id} 的待保存记录立即写入（累计处理 {} 条）",
                        res.delivered_events
                    )));
                } else {
                    let _ = tx.send(Update::Error(format!(
                        "写入用量统计插件 {id} 的待保存记录失败：{}",
                        res.error.unwrap_or_default()
                    )));
                }
                if let Ok(p) = rt.admin.pipeline().await {
                    let _ = tx.send(Update::Pipeline(p));
                }
            }
            Err(e) => {
                let _ = tx.send(Update::Error(e.to_string()));
            }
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
                        let _ = tx.send(Update::Notice("全局指令规则（AGENTS.md）已保存".into()));
                    }
                    Err(e) => {
                        let _ = tx.send(Update::Error(e));
                    }
                }
            } else {
                match rt.admin.put_agent_rules(&content).await {
                    Ok(dto) => {
                        let _ = tx.send(Update::GlobalRules(rules_snapshot_from_dto(dto)));
                        let _ = tx.send(Update::Agents(
                            remote_agent_rows(&rt.admin, &rt.host, &rt.data_dir).await,
                        ));
                        let _ = tx.send(Update::Notice(
                            "远程服务器全局指令规则（AGENTS.md）已保存".into(),
                        ));
                    }
                    Err(e) => {
                        let _ = tx.send(Update::Error(format!("保存远程全局规则失败：{e}")));
                    }
                }
            }
        }
        Command::SaveAgentSyncPolicy { plugin_id, policy } => {
            if rt.active_workspace.is_local() {
                match crate::agent_sync::save_agent_sync_policy(&rt.config_dir, &plugin_id, policy)
                {
                    Ok(_) => {
                        if let Some(ctx) = rt.make_auto_resync_ctx(tx) {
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
                        let _ =
                            tx.send(Update::Notice(format!("已保存 {plugin_id} 同步方式与范围")));
                    }
                    Err(e) => {
                        let _ = tx.send(Update::Error(e));
                    }
                }
            } else {
                let mut policies_dto = match rt.admin.agent_policies().await {
                    Ok(dto) => dto,
                    Err(e) => {
                        let _ = tx.send(Update::Error(format!("读取远程同步策略失败：{e}")));
                        return CommandFlow::Continue;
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
                        let _ = tx.send(Update::Notice(format!(
                            "已保存远程服务器 {plugin_id} 同步策略"
                        )));
                    }
                    Err(e) => {
                        let _ = tx.send(Update::Error(format!("保存远程同步策略失败：{e}")));
                    }
                }
            }
        }
        Command::PlanAgentSync { plugin_id, policy } => {
            if reject_if_remote_for_local_files(rt, tx) {
                return CommandFlow::Continue;
            }
            let _ = crate::agent_sync::save_agent_sync_policy(
                &rt.config_dir,
                &plugin_id,
                policy.clone(),
            );
            match Box::pin(crate::agent_sync::plan_agent_sync_preview(
                &rt.local_admin,
                &rt.host,
                &rt.config_dir,
                &rt.data_dir,
                &rt.local_inference_url,
                &plugin_id,
                &policy,
            ))
            .await
            {
                Ok((preview, deferred)) => {
                    if deferred {
                        rt.deferred_agent_sync_plans
                            .insert(plugin_id.clone(), (preview.digest.clone(), policy));
                    } else {
                        rt.deferred_agent_sync_plans.remove(&plugin_id);
                    }
                    let _ = tx.send(Update::AgentPreview { plugin_id, preview });
                }
                Err(e) => {
                    let _ = tx.send(Update::Error(e));
                }
            }
        }
        Command::ProbeAgentPending {
            plugin_id,
            policy,
            fingerprint,
        } => {
            if !rt.active_workspace.is_local() {
                return CommandFlow::Continue;
            }
            // Keep button clickable on unexpected probe error so user can inspect the error.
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
        Command::PlanAgentUnsync { plugin_id } => {
            if reject_if_remote_for_local_files(rt, tx) {
                return CommandFlow::Continue;
            }
            match crate::agent_sync::plan_agent_unsync(&rt.host, &plugin_id, None, None).await {
                Ok(preview) => {
                    let _ = tx.send(Update::AgentPreview { plugin_id, preview });
                }
                Err(e) => {
                    let _ = tx.send(Update::Error(e));
                }
            }
        }
        Command::ApplyAgentSync { plugin_id, preview } => {
            if reject_if_remote_for_local_files(rt, tx) {
                return CommandFlow::Continue;
            }
            let effective_preview = match rt.deferred_agent_sync_plans.remove(&plugin_id) {
                Some((saved_digest, saved_policy)) if saved_digest == preview.digest => {
                    match Box::pin(crate::agent_sync::plan_agent_sync_with_policy(
                        &rt.local_admin,
                        &rt.host,
                        &rt.config_dir,
                        &rt.data_dir,
                        &rt.local_inference_url,
                        &plugin_id,
                        &saved_policy,
                    ))
                    .await
                    {
                        Ok(fresh) => fresh,
                        Err(e) => {
                            let _ = tx.send(Update::Error(e));
                            return CommandFlow::Continue;
                        }
                    }
                }
                _ => preview,
            };
            let digest = effective_preview.digest.clone();
            match rt.host.apply(&effective_preview, &digest) {
                Ok(snap_id) => {
                    let mut notice = format!("{plugin_id} 配置已保存并写入");
                    let store = crate::agent_sync::AgentKeyStore::in_data_dir(&rt.data_dir);
                    if let Some(delivery) = crate::agent_labels::auth_delivery_for(&plugin_id)
                        && delivery.kind == "desktop_key_store"
                        && crate::agent_sync::ensure_agent_api_key(
                            &rt.local_admin,
                            &store,
                            &delivery.agent_key_id,
                        )
                        .await
                        .is_ok()
                    {
                        let detail = if delivery.notice.trim().is_empty() {
                            "API Key 已保存在 .zenpie/data/desktop-agent-keys.json"
                        } else {
                            delivery.notice.trim()
                        };
                        notice = format!("{plugin_id} 配置已保存并写入（{detail}）");
                    }
                    if effective_preview.keychain.iter().any(|c| c.value.is_some()) {
                        notice = format!(
                            "{plugin_id} 配置已保存并写入，API Key 已写入系统钥匙串（如工具仍提示认证，重启该工具即可）"
                        );
                    }
                    let _ = crate::agent_sync::prune_agent_keys_for_plugin(
                        &rt.local_admin,
                        &rt.host,
                        &rt.data_dir,
                        &plugin_id,
                    )
                    .await;
                    if let Ok(keys) = rt.local_admin.api_keys().await {
                        let _ = tx.send(Update::ApiKeys(keys));
                    }
                    let _ = tx.send(Update::AgentSynced {
                        plugin_id: plugin_id.clone(),
                        snapshot: snap_id,
                    });
                    let _ = tx.send(Update::Agents(
                        live_agent_rows(&rt.host, &rt.config_dir, &rt.data_dir).await,
                    ));
                    let _ = tx.send(Update::Notice(notice));
                }
                Err(e) => {
                    let _ = tx.send(Update::Error(e.to_string()));
                }
            }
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
                    let _ = tx.send(Update::Notice(format!(
                        "{plugin_id} 已恢复到备份版本 {snap_id}"
                    )));
                }
                Err(e) => {
                    let _ = tx.send(Update::Error(e.to_string()));
                }
            }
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
                "重新检测完成：本机暂未检测到已安装的 AI 工具".to_string()
            } else if detected_active == detected_total {
                format!("重新检测完成：本机已检测到 {detected_total} 个 AI 工具")
            } else {
                format!(
                    "重新检测完成：本机已检测到 {detected_total} 个 AI 工具（其中 {detected_active} 个已启用）"
                )
            };
            let _ = tx.send(Update::Notice(notice));
        }
        Command::SetAutostart(enabled) => {
            if enabled {
                match autostart::enable(&rt.autostart_cfg) {
                    Ok(EnableOutcome::Enabled) => {
                        let _ = tx.send(Update::Autostart(true));
                        let _ = tx.send(Update::Notice("已开启登录自启".into()));
                    }
                    Ok(EnableOutcome::RequiresApproval) => {
                        let _ = tx.send(Update::Autostart(false));
                        let _ = tx.send(Update::Notice(
                            "已提交登录项，请在系统设置「登录项与扩展」中允许 ZenPie".into(),
                        ));
                    }
                    Err(e) => {
                        let _ = tx.send(Update::Autostart(
                            autostart::is_enabled(&rt.autostart_cfg).unwrap_or(false),
                        ));
                        let _ = tx.send(Update::Error(e));
                    }
                }
            } else {
                match autostart::disable(&rt.autostart_cfg) {
                    Ok(()) => {
                        let _ = tx.send(Update::Autostart(false));
                        let _ = tx.send(Update::Notice("已关闭登录自启".into()));
                    }
                    Err(e) => {
                        let _ = tx.send(Update::Autostart(
                            autostart::is_enabled(&rt.autostart_cfg).unwrap_or(false),
                        ));
                        let _ = tx.send(Update::Error(e));
                    }
                }
            }
        }
        Command::SetUpdatePrefs(prefs) => {
            let prev_auto_plugins = rt.auto_update_plugins.load(Ordering::Acquire);
            let next_auto_plugins = prefs.auto_update_plugins;
            let saved_ok = if let Some(u) = &mut rt.updater {
                match u.set_prefs(prefs) {
                    Ok(()) => {
                        let _ = tx.send(Update::Ota(ota_snapshot(u)));
                        true
                    }
                    Err(e) => {
                        let _ = tx.send(Update::Error(e.to_string()));
                        false
                    }
                }
            } else {
                match prefs.save(&rt.config_dir) {
                    Ok(()) => true,
                    Err(e) => {
                        let _ = tx.send(Update::Error(e.to_string()));
                        false
                    }
                }
            };
            if saved_ok {
                rt.idle_ota_guard.reset();
                rt.idle_ota_earliest_at = None;
                rt.auto_update_plugins
                    .store(next_auto_plugins, Ordering::Release);
                let _ = tx.send(Update::Notice("更新偏好已保存".into()));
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
        }
        Command::OtaCheck => {
            rt.idle_ota_guard.reset();
            rt.idle_ota_earliest_at = None;
            if let Some(u) = &mut rt.updater {
                match u.begin_background_check() {
                    Ok(Some((bg_client, bg_cfg, bg_cache))) => {
                        rt.manual_check_in_flight = true;
                        let _ = tx.send(Update::Ota(ota_snapshot(u)));
                        let bg_ota_tx = rt.ota_bg_tx.clone();
                        tokio::spawn(async move {
                            let result = zenpie_x::ota::check_latest_cached(
                                &bg_client, &bg_cfg, &bg_cache, true,
                            )
                            .await;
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
                        let _ = tx.send(Update::Error(format!("检查更新失败：{e}")));
                    }
                }
            } else {
                let _ = tx.send(Update::Error("更新器未初始化，无法检查更新".into()));
            }
        }
        Command::OtaDownload(offer) => {
            rt.idle_ota_guard.reset();
            rt.idle_ota_earliest_at = None;
            if let Some(u) = &mut rt.updater {
                if matches!(u.state(), UpdateState::Downloading { .. }) {
                    rt.pending_manual_download = true;
                    let _ = tx.send(Update::Ota(ota_snapshot(u)));
                } else if let UpdateState::Ready(prep) = u.state() {
                    let ready_ver = prep.version.clone();
                    let _ = tx.send(Update::Ota(ota_snapshot(u)));
                    let _ = tx.send(Update::Notice(format!(
                        "更新包 v{ready_ver} 已校验就绪，点击「立即重启更新」应用"
                    )));
                } else {
                    let version = offer.version.clone();
                    match u.begin_background_download(version.clone()) {
                        Ok((dl_client, dl_cfg, dl_data, dl_target)) => {
                            let _ = tx.send(Update::Ota(ota_snapshot(u)));
                            let bg_ota_tx = rt.ota_bg_tx.clone();
                            tokio::spawn(async move {
                                let result = zenpie_x::ota::download_and_stage(
                                    &dl_client, &dl_cfg, &offer, &dl_data, &dl_target,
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
                            let _ = tx.send(Update::Error(format!("无法开始下载更新：{e}")));
                        }
                    }
                }
            } else {
                let _ = tx.send(Update::Error("更新器未初始化，无法下载更新".into()));
            }
        }
        Command::OtaRestartAndApply => {
            rt.idle_ota_guard.reset();
            rt.idle_ota_earliest_at = None;
            let Some(apply_lock) = crate::updater::OtaApplyLock::try_acquire() else {
                let _ = tx.send(Update::Notice("正在重启并完成更新，请稍候…".into()));
                return CommandFlow::Continue;
            };
            if let Some(u) = &mut rt.updater {
                if !u.is_ready() {
                    let _ = u.hydrate_staged_from_disk();
                }
                if !u.is_ready() {
                    drop(apply_lock);
                    let _ = tx.send(Update::Ota(ota_snapshot(u)));
                    let _ = tx.send(Update::Error("尚未下载就绪，无法重启更新".into()));
                    return CommandFlow::Continue;
                }
                match u.restart_to_apply(rt.ctl.take()).await {
                    Ok(armed) => {
                        armed.keep_until_exit();
                        apply_lock.keep_until_exit();
                        rt.restarting_for_update = true;
                        let _ = tx.send(Update::QuitApp);
                        return CommandFlow::Break;
                    }
                    Err(e) => {
                        drop(apply_lock);
                        let _ = tx.send(Update::Ota(ota_snapshot(u)));
                        let _ = tx.send(Update::Error(e.to_string()));
                    }
                }
            } else {
                drop(apply_lock);
                let _ = tx.send(Update::Error("更新器未初始化，无法重启更新".into()));
            }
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
                let _ = tx.send(Update::Notice("已清空历史用量与请求记录".into()));
                let trace_nodes: &[crate::federation::DesktopNodeRecord] =
                    if rt.active_workspace.is_local() {
                        &rt.managed_nodes
                    } else {
                        &[]
                    };
                super::views::push_monitor_views(
                    &rt.admin,
                    rt.active_local_host(),
                    trace_nodes,
                    tx,
                )
                .await;
            }
            Err(e) => {
                let _ = tx.send(Update::Error(format!("清空用量历史失败：{e}")));
            }
        },
        other => return Box::pin(dispatch_sync_and_io_command(rt, other, tx)).await,
    }
    CommandFlow::Continue
}
