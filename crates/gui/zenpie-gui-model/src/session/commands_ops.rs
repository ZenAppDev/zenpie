use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use tokio::sync::mpsc::UnboundedSender;
use zenpie_api::{
    AgentProbePendingRequest, AgentRollbackRequest, OtaApplyRequest, OtaDownloadRequest,
    ProviderModelFetchStatus, ProviderModelsResponse, RefreshProviderModelsRequest,
};

use super::commands::{CommandFlow, send_err, send_notice};
use super::commands_sync::dispatch_sync_and_io_command;
use super::plugin_sync::{mark_models_fresh_checked, push_plugins_local};
use super::quota_cache::mark_quota_fetched;
use super::runtime_views::{
    federated_traces, fetch_filtered_traces, has_active_trace_filter,
    set_active_usage_summary_query, set_active_usage_traces_query,
};
use super::views::{
    fetch_agent_rows, fetch_plugin_ui, live_agent_row_from_dto, manual_ota_check_feedback,
    push_runtime_views, rules_snapshot_from_dto, snapshot,
};
use super::worker::{ActiveGateway, WorkspaceRuntime, startup};
use super::{Command, InstanceConnectionState, IssuedKeyBanner, Update};
use crate::client::AdminClient;
use crate::daemonctl::{DaemonCtl, DaemonOptions};
use crate::local_gateway::{LocalGatewayAvailability, LocalGatewayLocator};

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

async fn finish_issued_key(
    admin: &AdminClient,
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
    push_runtime_views(admin, tx).await;
}

async fn finish_peer_change(
    rt: &mut WorkspaceRuntime,
    admin: &AdminClient,
    tx: &UnboundedSender<Update>,
    msg: String,
) {
    send_notice(tx, msg);
    if rt.active_workspace.is_local() {
        rt.refresh_local_peers().await;
        rt.emit_workspace_state(tx);
    }
    push_runtime_views(admin, tx).await;
}

async fn finish_runtime_notice(admin: &AdminClient, tx: &UnboundedSender<Update>, msg: String) {
    send_notice(tx, msg);
    push_runtime_views(admin, tx).await;
}

pub async fn dispatch_ops_command(
    rt: &mut WorkspaceRuntime,
    cmd: Command,
    tx: &UnboundedSender<Update>,
) -> CommandFlow {
    match cmd {
        Command::SetAutostart(enabled) => {
            let res =
                tokio::task::spawn_blocking(move || startup::set_gui_autostart_state(enabled))
                    .await
                    .map_err(|e| format!("更新登录自启失败：{e}"))
                    .and_then(|r| r);
            match res {
                Ok(actual) => {
                    let _ = tx.send(Update::Autostart(actual));
                    send_notice(
                        tx,
                        if actual {
                            "已开启登录自启（启动系统托盘）"
                        } else {
                            "已关闭登录自启"
                        },
                    );
                }
                Err(e) => {
                    let actual = tokio::task::spawn_blocking(startup::init_gui_autostart_state)
                        .await
                        .unwrap_or(false);
                    let _ = tx.send(Update::Autostart(actual));
                    send_err(tx, e);
                }
            }
        }
        Command::SetUpdatePrefs(prefs) => {
            let channel_changed = rt.gui_ota.snapshot().prefs.channel != prefs.channel;
            match rt.gui_ota.set_prefs(prefs.clone()) {
                Ok(gui_snap) => {
                    let _ = tx.send(Update::GuiOta(gui_snap));
                    if let Some(local_admin) = rt.local_admin.clone() {
                        let dto = crate::updater::ota_prefs_to_dto(&prefs);
                        if let Ok(gw_dto) = local_admin.ota_set_prefs(&dto).await {
                            let snap = crate::updater::ota_snapshot_from_dto(gw_dto);
                            rt.last_gateway_ota = Some(snap.clone());
                            let _ = tx.send(Update::GatewayOta(snap));
                        }
                    }
                    send_notice(tx, "更新偏好已保存");
                    if channel_changed {
                        dispatch_ota_check_both(rt, tx);
                    }
                }
                Err(e) => send_err(tx, e),
            }
        }
        Command::OtaCheck => dispatch_ota_check_both(rt, tx),
        Command::OtaCheckGui => dispatch_ota_check_gui(rt, tx),
        Command::OtaCheckGateway => dispatch_ota_check_gateway(rt, tx),
        Command::OtaDownloadGui(offer) => dispatch_ota_download_gui(rt, offer, tx),
        Command::OtaDownloadGateway(offer) => dispatch_ota_download_gateway(rt, offer, tx),
        Command::OtaRestartGui => dispatch_ota_restart_gui(rt, tx),
        Command::OtaRestartGateway => dispatch_ota_restart_gateway(rt, tx).await,
        Command::OtaApplyBoth => dispatch_ota_apply_both(rt, tx),
        Command::RestartDaemon => dispatch_restart_daemon(rt, tx).await,
        Command::ShutdownDaemon => dispatch_shutdown_daemon(rt, tx).await,
        Command::ProbePeer { id } => super::remote::handle_probe_peer(rt, id, tx).await,
        Command::AddPeer(req) => {
            let Some(admin) = rt.require_active_admin(tx) else {
                return CommandFlow::Continue;
            };
            match admin.add_peer(&req).await {
                Ok(info) => {
                    finish_peer_change(
                        rt,
                        &admin,
                        tx,
                        format!("已添加远程服务器 {}（{}）", info.name, info.id),
                    )
                    .await;
                }
                Err(e) => send_err(tx, e),
            }
        }
        Command::RemovePeer { id } => {
            let Some(admin) = rt.require_active_admin(tx) else {
                return CommandFlow::Continue;
            };
            match admin.remove_peer(&id).await {
                Ok(_) => finish_peer_change(rt, &admin, tx, format!("已移除远程服务器 {id}")).await,
                Err(e) => send_err(tx, e),
            }
        }
        Command::CreateApiKey(req) => {
            let Some(admin) = rt.require_active_admin(tx) else {
                return CommandFlow::Continue;
            };
            let label = req.label.clone();
            match admin.add_api_key(&req).await {
                Ok(resp) => finish_issued_key(&admin, tx, "AI 调用密钥", label, resp).await,
                Err(e) => send_err(tx, e),
            }
        }
        Command::RemoveApiKey { id } => {
            let Some(admin) = rt.require_active_admin(tx) else {
                return CommandFlow::Continue;
            };
            match admin.remove_api_key(&id).await {
                Ok(_) => {
                    finish_runtime_notice(&admin, tx, format!("已删除 AI 调用密钥 {id}")).await
                }
                Err(e) => send_err(tx, e),
            }
        }
        Command::CreateAdminKey { label } => {
            let Some(admin) = rt.require_active_admin(tx) else {
                return CommandFlow::Continue;
            };
            match admin.add_admin_key(&label).await {
                Ok(resp) => finish_issued_key(&admin, tx, "管理密钥", label, resp).await,
                Err(e) => send_err(tx, e),
            }
        }
        Command::RemoveAdminKey { id } => {
            let Some(admin) = rt.require_active_admin(tx) else {
                return CommandFlow::Continue;
            };
            match admin.remove_admin_key(&id).await {
                Ok(_) => finish_runtime_notice(&admin, tx, format!("已删除管理密钥 {id}")).await,
                Err(e) => send_err(tx, e),
            }
        }
        Command::AddZoneProfile(profile) => {
            let Some(admin) = rt.require_active_admin(tx) else {
                return CommandFlow::Continue;
            };
            match admin.add_zone_profile(&profile).await {
                Ok(saved) => {
                    finish_runtime_notice(&admin, tx, format!("已新增访问范围规则 {}", saved.id))
                        .await
                }
                Err(e) => send_err(tx, e),
            }
        }
        Command::UpdateZoneProfile(profile) => {
            let Some(admin) = rt.require_active_admin(tx) else {
                return CommandFlow::Continue;
            };
            match admin.update_zone_profile(&profile).await {
                Ok(saved) => {
                    finish_runtime_notice(&admin, tx, format!("已更新访问范围规则 {}", saved.id))
                        .await
                }
                Err(e) => send_err(tx, e),
            }
        }
        Command::RemoveZoneProfile { id } => {
            let Some(admin) = rt.require_active_admin(tx) else {
                return CommandFlow::Continue;
            };
            match admin.remove_zone_profile(&id).await {
                Ok(_) => {
                    finish_runtime_notice(&admin, tx, format!("已删除访问范围规则 {id}")).await
                }
                Err(e) => send_err(tx, e),
            }
        }
        Command::SetPoolStrategy {
            plugin,
            pool,
            strategy,
        } => {
            let Some(admin) = rt.require_active_admin(tx) else {
                return CommandFlow::Continue;
            };
            match admin.set_pool_strategy(&plugin, &pool, &strategy).await {
                Ok(_) => {
                    finish_runtime_notice(
                        &admin,
                        tx,
                        format!("{plugin}/{pool} 轮换方式已设为 {strategy}"),
                    )
                    .await;
                }
                Err(e) => send_err(tx, e),
            }
        }
        Command::RemovePoolKey {
            plugin,
            pool,
            key_id,
        } => {
            let Some(admin) = rt.require_active_admin(tx) else {
                return CommandFlow::Continue;
            };
            match admin.remove_pool_key(&plugin, &pool, key_id).await {
                Ok(_) => {
                    finish_runtime_notice(
                        &admin,
                        tx,
                        format!("已从 {plugin}/{pool} 移除密钥 #{key_id}"),
                    )
                    .await;
                    let (describe, status_view, error) = fetch_plugin_ui(&admin, &plugin).await;
                    let _ = tx.send(Update::PluginUiLoaded {
                        plugin_id: plugin,
                        describe,
                        status_view,
                        error,
                    });
                    if let Ok(quotas) = admin
                        .provider_quotas_configured_with_options(
                            true,
                            rt.active_workspace.is_local(),
                        )
                        .await
                    {
                        mark_quota_fetched(&rt.last_quota_fetch, Instant::now());
                        let _ = tx.send(Update::ProviderQuotas(quotas));
                    }
                }
                Err(e) => send_err(tx, e),
            }
        }
        Command::RefreshProviderModels {
            plugin_id,
            provider_id,
            sync_routes,
        } => {
            let Some(m_admin) = rt.require_active_admin(tx) else {
                return CommandFlow::Continue;
            };
            let _ = tx.send(Update::ProviderModelsRefreshing(true));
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
                        push_runtime_views(&m_admin, &m_tx).await;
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
            let Some(t_admin) = rt.require_active_admin(tx) else {
                return CommandFlow::Continue;
            };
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
        Command::DeleteMcpServer { id } => {
            let Some(gw) = rt.require_active(tx) else {
                return CommandFlow::Continue;
            };
            match gw.admin.delete_mcp_server(&id).await {
                Ok(_) => {
                    if let Ok(update) = snapshot(&gw.admin, &gw.matrix).await {
                        let _ = tx.send(update);
                    }
                    finish_runtime_notice(
                        &gw.admin,
                        tx,
                        format!("已删除 MCPs「{id}」并清理已保存的密钥"),
                    )
                    .await;
                }
                Err(e) => send_err(tx, e),
            }
        }
        Command::SavePipeline(cfg) => {
            let Some(admin) = rt.require_active_admin(tx) else {
                return CommandFlow::Continue;
            };
            match admin.put_pipeline(&cfg).await {
                Ok(status) => {
                    let _ = tx.send(Update::Pipeline(status));
                    send_notice(tx, "请求处理与用量统计配置已更新");
                }
                Err(e) => send_err(tx, e),
            }
        }
        Command::SaveProtocol(cfg) => {
            let Some(admin) = rt.require_active_admin(tx) else {
                return CommandFlow::Continue;
            };
            match admin.put_protocol(&cfg).await {
                Ok(status) => {
                    let _ = tx.send(Update::Protocol(status));
                    send_notice(tx, "接口协议转换配置已更新");
                }
                Err(e) => send_err(tx, e),
            }
        }
        Command::FlushObserver { id } => {
            let Some(admin) = rt.require_active_admin(tx) else {
                return CommandFlow::Continue;
            };
            match admin.flush_observer(&id).await {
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
                    if let Ok(p) = admin.pipeline().await {
                        let _ = tx.send(Update::Pipeline(p));
                    }
                }
                Err(e) => send_err(tx, e),
            }
        }
        Command::SaveGlobalRules { content } => {
            let Some(admin) = rt.require_active_admin(tx) else {
                return CommandFlow::Continue;
            };
            match admin.put_agent_rules(&content).await {
                Ok(dto) => {
                    let _ = tx.send(Update::GlobalRules(rules_snapshot_from_dto(dto)));
                    let _ = tx.send(Update::Agents(fetch_agent_rows(&admin).await));
                    if let Ok(st) = admin.sync_status().await {
                        let _ = tx.send(Update::Sync(st));
                    }
                    send_notice(tx, "全局指令规则（AGENTS.md）已保存");
                }
                Err(e) => send_err(tx, format!("保存全局规则失败：{e}")),
            }
        }
        Command::SaveAgentSyncPolicy { plugin_id, policy } => {
            let Some(admin) = rt.require_active_admin(tx) else {
                return CommandFlow::Continue;
            };
            dispatch_save_agent_policy(&admin, plugin_id, policy, tx).await;
        }
        Command::ProbeAgentPending {
            plugin_id,
            policy,
            fingerprint,
        } => {
            let Some(admin) = rt.active_admin().cloned() else {
                return CommandFlow::Continue;
            };
            let req = AgentProbePendingRequest { policy };
            let has_changes = admin
                .probe_agent_pending(&plugin_id, &req)
                .await
                .map(|r| r.has_changes)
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
            let Some(admin) = rt.require_active_admin(tx) else {
                return CommandFlow::Continue;
            };
            let req = AgentRollbackRequest { snapshot: snap_id };
            match admin.rollback_agent(&plugin_id, &req).await {
                Ok(resp) => {
                    let rows: Vec<_> = resp.rows.into_iter().map(live_agent_row_from_dto).collect();
                    crate::agent_labels::sync_from_live_agent_rows(&rows);
                    let _ = tx.send(Update::Agents(rows));
                    send_notice(tx, resp.notice);
                }
                Err(e) => send_err(tx, e),
            }
        }
        Command::CopyAgentLaunchCmd { plugin_id } => {
            let Some(admin) = rt.require_active_admin(tx) else {
                return CommandFlow::Continue;
            };
            dispatch_copy_launch_cmd(&admin, plugin_id, tx).await;
        }
        Command::RedetectAgents => {
            let Some(gw) = rt.require_active(tx) else {
                return CommandFlow::Continue;
            };
            match gw.admin.redetect_agents().await {
                Ok(raw_rows) => {
                    let rows: Vec<_> = raw_rows.into_iter().map(live_agent_row_from_dto).collect();
                    let detected_active = rows.iter().filter(|r| r.active && r.detected).count();
                    let detected_total = rows.iter().filter(|r| r.detected).count();
                    crate::agent_labels::sync_from_live_agent_rows(&rows);
                    let _ = tx.send(Update::Agents(rows));
                    if let Ok(s) = snapshot(&gw.admin, &gw.matrix).await {
                        let _ = tx.send(s);
                    }
                    push_runtime_views(&gw.admin, tx).await;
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
                Err(e) => send_err(tx, format!("重新检测 AI 工具失败：{e}")),
            }
        }
        Command::LoadUsageSummary(query) => {
            set_active_usage_summary_query(query.clone());
            let Some(admin) = rt.active_admin().cloned() else {
                return CommandFlow::Continue;
            };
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
            let Some(admin) = rt.active_admin().cloned() else {
                return CommandFlow::Continue;
            };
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
            let Some(admin) = rt.active_admin().cloned() else {
                return CommandFlow::Continue;
            };
            let tx = tx.clone();
            tokio::spawn(async move {
                let _ = tx.send(Update::UsageBudget(
                    admin.usage_budget(tz_offset_mins).await.ok(),
                ));
            });
        }
        Command::LoadTraceDetail { request_id } => {
            let Some(admin) = rt.active_admin().cloned() else {
                return CommandFlow::Continue;
            };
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
            let Some(admin) = rt.active_admin().cloned() else {
                return CommandFlow::Continue;
            };
            let tx = tx.clone();
            tokio::spawn(async move {
                let result = admin
                    .usage_trace_preview(&request_id, kind.as_deref(), item_name.as_deref())
                    .await
                    .map_err(|e| e.to_string());
                let _ = tx.send(Update::TracePreview { request_id, result });
            });
        }
        Command::ClearUsageHistory => {
            let Some(admin) = rt.require_active_admin(tx) else {
                return CommandFlow::Continue;
            };
            match admin.usage_clear().await {
                Ok(_) => {
                    send_notice(tx, "已清空历史用量与请求记录");
                    let nodes: &[crate::federation::DesktopNodeRecord] =
                        if rt.active_workspace.is_local() {
                            &rt.managed_nodes
                        } else {
                            &[]
                        };
                    super::views::push_monitor_views(&admin, nodes, tx).await;
                }
                Err(e) => send_err(tx, format!("清空用量历史失败：{e}")),
            }
        }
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
    let located = LocalGatewayLocator::locate(&rt.dirs, rt.explicit_gateway_bin.as_deref());
    let Some(loc) = located else {
        rt.local_gateway = LocalGatewayAvailability::NotInstalled;
        rt.local_connection = InstanceConnectionState::NotInstalled;
        rt.emit_workspace_state(tx);
        send_err(tx, "未找到本地 ZenPie 服务程序（zenpie），请先安装本地服务");
        return;
    };
    rt.local_gateway = LocalGatewayAvailability::Available(loc.clone());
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
            Some(&loc.path),
            crate::daemonctl::DEFAULT_STOP_TIMEOUT,
        )
        .await;
    }
    rt.abort_pending_tasks();
    rt.workspace_gen.fetch_add(1, Ordering::AcqRel);
    rt.last_applied_revision.store(0, Ordering::Release);
    rt.sse_debounce_at = None;
    rt.pending_full_refresh = None;
    rt.last_monitor_at = None;
    rt.local_daemon_stopped = false;
    rt.stream = None;
    let _ = tx.send(Update::SseConnected(false));
    match DaemonCtl::start(&DaemonOptions::new(loc.path)).await {
        Ok(new_ctl) => {
            rt.attach_started_local_daemon(new_ctl, tx).await;
            if let Some(adm) = rt.local_admin.clone() {
                let gw = ActiveGateway::from_admin(adm);
                rt.active = Some(gw.clone());
                rt.sse_reconnect_at = None;
                rt.emit_workspace_state(tx);
                if let Ok(s) = snapshot(&gw.admin, &gw.matrix).await {
                    let _ = tx.send(s);
                }
                push_plugins_local(&gw.plugins, false, tx).await;
                push_runtime_views(&gw.admin, tx).await;
            }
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
    } else if let Some(ref adm) = rt.local_admin {
        adm.shutdown().await.map(|_| ()).map_err(|e| e.to_string())
    } else {
        let bin = rt.local_gateway.path();
        crate::daemonctl::stop_running_daemon(
            &rt.dirs.runtime,
            bin,
            crate::daemonctl::DEFAULT_STOP_TIMEOUT,
        )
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
    admin: &AdminClient,
    plugin_id: String,
    policy: crate::agent_sync::AgentSyncPolicy,
    tx: &UnboundedSender<Update>,
) {
    match admin.save_agent_policy(&plugin_id, &policy).await {
        Ok(resp) => {
            let rows: Vec<_> = resp.rows.into_iter().map(live_agent_row_from_dto).collect();
            crate::agent_labels::sync_from_live_agent_rows(&rows);
            let _ = tx.send(Update::Agents(rows));
            if let Some(snapshot) = resp.snapshot {
                let _ = tx.send(Update::AgentSynced {
                    plugin_id,
                    snapshot,
                });
            }
            send_notice(tx, resp.notice);
        }
        Err(e) => send_err(tx, format!("保存同步策略失败：{e}")),
    }
}

async fn dispatch_copy_launch_cmd(
    admin: &AdminClient,
    plugin_id: String,
    tx: &UnboundedSender<Update>,
) {
    match admin.agent_launch_cmd(&plugin_id).await {
        Ok(resp) => {
            let _ = tx.send(Update::AgentLaunchCommandReady {
                display_name: resp.display_name,
                command: resp.command,
            });
        }
        Err(e) => send_err(tx, e),
    }
}

struct OtaActionGuard(Arc<AtomicBool>);

impl Drop for OtaActionGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

pub(super) fn dispatch_gui_auto_ota(rt: &WorkspaceRuntime, tx: &UnboundedSender<Update>) {
    if crate::updater::DesktopUpdater::auto_disabled() {
        return;
    }
    let prefs = rt.gui_ota.snapshot().prefs;
    if !prefs.auto_check {
        return;
    }
    if rt.ota_action_in_flight.swap(true, Ordering::AcqRel) {
        return;
    }
    let guard = OtaActionGuard(Arc::clone(&rt.ota_action_in_flight));
    let gui_ota = rt.gui_ota.clone();
    let tx = tx.clone();
    tokio::spawn(async move {
        let _guard = guard;
        match gui_ota.check(false).await {
            Ok((snap, offer)) => {
                let _ = tx.send(Update::GuiOta(snap));
                if prefs.should_auto_download()
                    && let Some(offer) = offer
                    && gui_ota.can_auto_attempt(&offer.version)
                {
                    let tx_progress = tx.clone();
                    let _ = gui_ota
                        .download(offer, false, move |s| {
                            let _ = tx_progress.send(Update::GuiOta(s));
                        })
                        .await;
                    let _ = tx.send(Update::GuiOta(gui_ota.snapshot()));
                }
            }
            Err(_) => {
                let _ = tx.send(Update::GuiOta(gui_ota.snapshot()));
            }
        }
    });
}

fn dispatch_ota_check_both(rt: &WorkspaceRuntime, tx: &UnboundedSender<Update>) {
    if rt.ota_action_in_flight.swap(true, Ordering::AcqRel) {
        return;
    }
    let guard = OtaActionGuard(Arc::clone(&rt.ota_action_in_flight));
    let gui_ota = rt.gui_ota.clone();
    let gw_admin = rt.active_admin().cloned();
    let tx = tx.clone();
    tokio::spawn(async move {
        let _guard = guard;
        let (gui_res, gw_res) = tokio::join!(gui_ota.check(true), async {
            match gw_admin {
                Some(admin) => Some(admin.ota_check().await),
                None => None,
            }
        });
        let mut parts = Vec::new();
        match gui_res {
            Ok((snap, offer)) => {
                let _ = tx.send(Update::GuiOta(snap));
                if let Some(o) = offer {
                    parts.push(format!("客户端发现新版本 v{}", o.version));
                }
            }
            Err(e) => {
                let _ = tx.send(Update::GuiOta(gui_ota.snapshot()));
                send_err(&tx, format!("检查客户端更新失败：{e}"));
            }
        }
        if let Some(res) = gw_res {
            match res {
                Ok(resp) => {
                    let snap = crate::updater::ota_snapshot_from_dto(resp.snapshot);
                    let offer_ver = match &snap.state {
                        zenpie_x::ota::UpdateState::Available(o) => Some(o.version.clone()),
                        zenpie_x::ota::UpdateState::Ready(p) => Some(p.version.clone()),
                        _ => None,
                    };
                    let _ = tx.send(Update::GatewayOta(snap));
                    if let Some(v) = offer_ver {
                        parts.push(format!("服务发现新版本 v{v}"));
                    }
                }
                Err(e) => send_err(&tx, format!("检查服务更新失败：{e}")),
            }
        }
        if parts.is_empty() {
            send_notice(&tx, "客户端与服务均已是最新版本");
        } else {
            send_notice(&tx, parts.join("；"));
        }
    });
}

fn dispatch_ota_check_gui(rt: &WorkspaceRuntime, tx: &UnboundedSender<Update>) {
    if rt.ota_action_in_flight.swap(true, Ordering::AcqRel) {
        return;
    }
    let guard = OtaActionGuard(Arc::clone(&rt.ota_action_in_flight));
    let gui_ota = rt.gui_ota.clone();
    let tx = tx.clone();
    tokio::spawn(async move {
        let _guard = guard;
        match gui_ota.check(true).await {
            Ok((snap, _)) => {
                let feedback = manual_ota_check_feedback("客户端", &snap.state, false);
                let _ = tx.send(Update::GuiOta(snap));
                if let Some(msg) = feedback {
                    let _ = tx.send(msg);
                }
            }
            Err(e) => {
                let _ = tx.send(Update::GuiOta(gui_ota.snapshot()));
                send_err(&tx, format!("检查客户端更新失败：{e}"));
            }
        }
    });
}

fn dispatch_ota_check_gateway(rt: &WorkspaceRuntime, tx: &UnboundedSender<Update>) {
    let Some(admin) = rt.require_active_admin(tx) else {
        return;
    };
    if rt.ota_action_in_flight.swap(true, Ordering::AcqRel) {
        return;
    }
    let guard = OtaActionGuard(Arc::clone(&rt.ota_action_in_flight));
    let tx = tx.clone();
    tokio::spawn(async move {
        let _guard = guard;
        match admin.ota_check().await {
            Ok(resp) => {
                let snap = crate::updater::ota_snapshot_from_dto(resp.snapshot);
                let feedback = resp
                    .notice
                    .map(Update::Notice)
                    .or_else(|| manual_ota_check_feedback("服务", &snap.state, false));
                let _ = tx.send(Update::GatewayOta(snap));
                if let Some(msg) = feedback {
                    let _ = tx.send(msg);
                }
            }
            Err(e) => send_err(&tx, format!("检查服务更新失败：{e}")),
        }
    });
}

async fn apply_gui_update_and_quit(
    gui_ota: &crate::updater::GuiOtaManager,
    tx: &UnboundedSender<Update>,
    notice: &str,
    err_prefix: &str,
) {
    match gui_ota.mark_applying() {
        Ok((_, snap)) => {
            let _ = tx.send(Update::GuiOta(snap));
        }
        Err(e) => {
            send_err(tx, format!("{err_prefix}：{e}"));
            return;
        }
    }
    send_notice(tx, notice);
    let apply_ota = gui_ota.clone();
    match tokio::task::spawn_blocking(move || apply_ota.apply_ready()).await {
        Ok(Ok(_)) => {
            let _ = tx.send(Update::QuitApp);
        }
        Ok(Err(e)) => {
            let _ = tx.send(Update::GuiOta(gui_ota.snapshot()));
            send_err(tx, format!("{err_prefix}：{e}"));
        }
        Err(e) => {
            let _ = tx.send(Update::GuiOta(gui_ota.snapshot()));
            send_err(tx, format!("{err_prefix}：{e}"));
        }
    }
}

fn dispatch_ota_download_gui(
    rt: &WorkspaceRuntime,
    offer: zenpie_x::ota::ReleaseOffer,
    tx: &UnboundedSender<Update>,
) {
    if rt.ota_action_in_flight.swap(true, Ordering::AcqRel) {
        return;
    }
    let guard = OtaActionGuard(Arc::clone(&rt.ota_action_in_flight));
    let gui_ota = rt.gui_ota.clone();
    let tx = tx.clone();
    tokio::spawn(async move {
        let _guard = guard;
        let tx_progress = tx.clone();
        match gui_ota
            .download(offer, true, move |snap| {
                let _ = tx_progress.send(Update::GuiOta(snap));
            })
            .await
        {
            Ok((snap, _)) => {
                let ready_ver = match &snap.state {
                    zenpie_x::ota::UpdateState::Ready(p) => Some(p.version.clone()),
                    _ => None,
                };
                let _ = tx.send(Update::GuiOta(snap));
                if let Some(ver) = ready_ver {
                    send_notice(
                        &tx,
                        format!("客户端更新包 v{ver} 已校验就绪，点击「立即重启更新」应用"),
                    );
                }
            }
            Err(e) => {
                let _ = tx.send(Update::GuiOta(gui_ota.snapshot()));
                send_err(&tx, format!("下载客户端更新失败：{e}"));
            }
        }
    });
}

fn dispatch_ota_download_gateway(
    rt: &WorkspaceRuntime,
    offer: zenpie_x::ota::ReleaseOffer,
    tx: &UnboundedSender<Update>,
) {
    let Some(admin) = rt.require_active_admin(tx) else {
        return;
    };
    if rt.ota_action_in_flight.swap(true, Ordering::AcqRel) {
        return;
    }
    let guard = OtaActionGuard(Arc::clone(&rt.ota_action_in_flight));
    let tx = tx.clone();
    tokio::spawn(async move {
        let _guard = guard;
        let Ok(offer_val) = zenpie_x::json::to_value(offer) else {
            send_err(&tx, "序列化服务更新版本信息失败");
            return;
        };
        match admin
            .ota_download(&OtaDownloadRequest { offer: offer_val })
            .await
        {
            Ok(snap_dto) => {
                let snap = crate::updater::ota_snapshot_from_dto(snap_dto);
                let ready_ver = match &snap.state {
                    zenpie_x::ota::UpdateState::Ready(p) => Some(p.version.clone()),
                    _ => None,
                };
                let _ = tx.send(Update::GatewayOta(snap));
                if let Some(ver) = ready_ver {
                    send_notice(
                        &tx,
                        format!("服务更新包 v{ver} 已校验就绪，点击「立即重启更新」应用"),
                    );
                }
            }
            Err(e) => send_err(&tx, format!("下载服务更新失败：{e}")),
        }
    });
}

fn dispatch_ota_restart_gui(rt: &WorkspaceRuntime, tx: &UnboundedSender<Update>) {
    if rt.ota_action_in_flight.swap(true, Ordering::AcqRel) {
        return;
    }
    let guard = OtaActionGuard(Arc::clone(&rt.ota_action_in_flight));
    let gui_ota = rt.gui_ota.clone();
    let tx = tx.clone();
    tokio::spawn(async move {
        let _guard = guard;
        apply_gui_update_and_quit(
            &gui_ota,
            &tx,
            "正在重启并安装客户端更新…",
            "重启更新客户端失败",
        )
        .await;
    });
}

async fn dispatch_ota_restart_gateway(rt: &WorkspaceRuntime, tx: &UnboundedSender<Update>) {
    let Some(admin) = rt.require_active_admin(tx) else {
        return;
    };
    match admin.ota_apply(&OtaApplyRequest {}).await {
        Ok(_) => send_notice(tx, "服务正在更新重启，连接将自动恢复…"),
        Err(e) => send_err(tx, format!("重启更新服务失败：{e}")),
    }
}

fn dispatch_ota_apply_both(rt: &WorkspaceRuntime, tx: &UnboundedSender<Update>) {
    if !rt.active_workspace.is_local() {
        send_err(tx, "一键同时更新仅适用于本机服务与客户端");
        return;
    }
    let Some(local_admin) = rt.local_admin.clone() else {
        send_err(tx, "本地服务未连接，请单独更新客户端或先启动本地服务");
        return;
    };
    if rt.ota_action_in_flight.swap(true, Ordering::AcqRel) {
        return;
    }
    let guard = OtaActionGuard(Arc::clone(&rt.ota_action_in_flight));
    let gui_ota = rt.gui_ota.clone();
    let gw_snap_hint = rt.last_gateway_ota.clone();
    let tx = tx.clone();
    tokio::spawn(async move {
        let _guard = guard;
        send_notice(&tx, "正在准备客户端与本地服务更新包…");

        let gui_snap = gui_ota.snapshot();
        if let zenpie_x::ota::UpdateState::Available(offer) = gui_snap.state {
            let tx_p = tx.clone();
            if let Err(e) = gui_ota
                .download(offer, true, move |s| {
                    let _ = tx_p.send(Update::GuiOta(s));
                })
                .await
            {
                let _ = tx.send(Update::GuiOta(gui_ota.snapshot()));
                send_err(&tx, format!("下载客户端更新失败，已中止同时更新：{e}"));
                return;
            }
        }
        if !matches!(
            gui_ota.snapshot().state,
            zenpie_x::ota::UpdateState::Ready(_)
        ) {
            send_err(&tx, "客户端暂无已就绪更新包，已中止同时更新");
            return;
        }

        let gw_snap = match gw_snap_hint {
            Some(s) if s.has_pending_or_available() => s,
            _ => match local_admin.ota_status().await {
                Ok(dto) => crate::updater::ota_snapshot_from_dto(dto),
                Err(e) => {
                    send_err(&tx, format!("读取本地服务更新状态失败：{e}"));
                    return;
                }
            },
        };
        let gw_ready = match gw_snap.state {
            zenpie_x::ota::UpdateState::Ready(_) => true,
            zenpie_x::ota::UpdateState::Available(offer) => {
                let Ok(offer_val) = zenpie_x::json::to_value(offer) else {
                    send_err(&tx, "序列化服务更新版本信息失败");
                    return;
                };
                match local_admin
                    .ota_download(&OtaDownloadRequest { offer: offer_val })
                    .await
                {
                    Ok(dto) => {
                        let snap = crate::updater::ota_snapshot_from_dto(dto);
                        let ok = matches!(snap.state, zenpie_x::ota::UpdateState::Ready(_));
                        let _ = tx.send(Update::GatewayOta(snap));
                        ok
                    }
                    Err(e) => {
                        send_err(&tx, format!("下载本地服务更新失败，已中止同时更新：{e}"));
                        return;
                    }
                }
            }
            _ => false,
        };
        if !gw_ready {
            send_err(&tx, "本地服务暂无已就绪更新包，已中止同时更新");
            return;
        }

        if let Err(e) = local_admin.ota_apply(&OtaApplyRequest {}).await {
            send_err(&tx, format!("触发本地服务重启更新失败：{e}"));
            return;
        }
        apply_gui_update_and_quit(
            &gui_ota,
            &tx,
            "正在同时更新本地服务与客户端并重启…",
            "本地服务已开始更新，但客户端重启失败",
        )
        .await;
    });
}
