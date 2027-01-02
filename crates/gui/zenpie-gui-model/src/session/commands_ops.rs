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
    begin_summary_query, desktop_offset, federated_traces, fetch_filtered_traces,
    has_active_trace_filter, invalidate_summary, publish_summary, set_active_usage_traces_query,
};
use super::views::{
    fetch_agent_rows, fetch_plugin_ui, live_agent_row_from_dto, manual_ota_check_feedback,
    push_runtime_views, rules_snapshot_from_dto, snapshot,
};
use super::worker::{ActiveGateway, WorkspaceRuntime, startup};
use super::{Command, InstanceConnectionState, IssuedKeyBanner, Update};
use crate::client::AdminClient;
use crate::daemonctl::{DaemonCtl, DaemonOptions};
use crate::i18n::{HostKey, Locale, current_locale, host_f, host_plural, host_t};
use crate::local_gateway::{LocalGatewayAvailability, LocalGatewayLocator};

fn format_refresh_models_outcome(
    req: &RefreshProviderModelsRequest,
    resp: &ProviderModelsResponse,
) -> Result<String, String> {
    let added = resp.routes_added.len();
    let suffix = if added > 0 {
        let count = added.to_string();
        host_f(HostKey::OpsRoutesAutoAdded, &[("count", &count)])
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
        let count = entry.models.len().to_string();
        return match entry.status {
            ProviderModelFetchStatus::Error => {
                let detail = entry
                    .error
                    .as_deref()
                    .unwrap_or_else(|| host_t(HostKey::OpsProviderRequestFailed));
                Err(host_f(
                    HostKey::OpsRefreshModelsFailed,
                    &[("label", label), ("detail", detail)],
                ))
            }
            ProviderModelFetchStatus::Unconfigured => {
                Err(host_f(HostKey::OpsRefreshModelsNoKey, &[("label", label)]))
            }
            _ if entry.models.len() > 10
                && entry.enabled_count == 0
                && entry.selection_mode.eq_ignore_ascii_case("allowlist") =>
            {
                Ok(host_f(
                    HostKey::OpsRefreshModelsTooMany,
                    &[("label", label), ("count", &count)],
                ))
            }
            _ => Ok(host_f(
                HostKey::OpsRefreshModelsDone,
                &[("label", label), ("count", &count), ("suffix", &suffix)],
            )),
        };
    }
    let total = scoped
        .iter()
        .map(|p| p.models.len())
        .sum::<usize>()
        .to_string();
    Ok(host_f(
        HostKey::OpsRefreshAllModelsDone,
        &[("count", &total), ("suffix", &suffix)],
    ))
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
    send_notice(tx, host_f(HostKey::OpsKeyIssued, &[("kind", kind)]));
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
                    .map_err(|e| {
                        let detail = e.to_string();
                        host_f(HostKey::OpsAutostartUpdateFailed, &[("detail", &detail)])
                    })
                    .and_then(|r| r);
            match res {
                Ok(actual) => {
                    let _ = tx.send(Update::Autostart(actual));
                    send_notice(
                        tx,
                        host_t(if actual {
                            HostKey::OpsAutostartEnabled
                        } else {
                            HostKey::OpsAutostartDisabled
                        }),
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
                    send_notice(tx, host_t(HostKey::OpsUpdatePrefsSaved));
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
                        host_f(
                            HostKey::OpsRemoteAdded,
                            &[("name", &info.name), ("id", &info.id)],
                        ),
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
                Ok(_) => {
                    finish_peer_change(
                        rt,
                        &admin,
                        tx,
                        host_f(HostKey::CmdRemoteRemoved, &[("id", &id)]),
                    )
                    .await
                }
                Err(e) => send_err(tx, e),
            }
        }
        Command::CreateApiKey(req) => {
            let Some(admin) = rt.require_active_admin(tx) else {
                return CommandFlow::Continue;
            };
            let label = req.label.clone();
            match admin.add_api_key(&req).await {
                Ok(resp) => {
                    finish_issued_key(&admin, tx, host_t(HostKey::OpsKeyKindApi), label, resp).await
                }
                Err(e) => send_err(tx, e),
            }
        }
        Command::RemoveApiKey { id } => {
            let Some(admin) = rt.require_active_admin(tx) else {
                return CommandFlow::Continue;
            };
            match admin.remove_api_key(&id).await {
                Ok(_) => {
                    finish_runtime_notice(
                        &admin,
                        tx,
                        host_f(HostKey::OpsApiKeyDeleted, &[("id", &id)]),
                    )
                    .await
                }
                Err(e) => send_err(tx, e),
            }
        }
        Command::CreateAdminKey { label } => {
            let Some(admin) = rt.require_active_admin(tx) else {
                return CommandFlow::Continue;
            };
            match admin.add_admin_key(&label).await {
                Ok(resp) => {
                    finish_issued_key(&admin, tx, host_t(HostKey::OpsKeyKindAdmin), label, resp)
                        .await
                }
                Err(e) => send_err(tx, e),
            }
        }
        Command::RemoveAdminKey { id } => {
            let Some(admin) = rt.require_active_admin(tx) else {
                return CommandFlow::Continue;
            };
            match admin.remove_admin_key(&id).await {
                Ok(_) => {
                    finish_runtime_notice(
                        &admin,
                        tx,
                        host_f(HostKey::OpsAdminKeyDeleted, &[("id", &id)]),
                    )
                    .await
                }
                Err(e) => send_err(tx, e),
            }
        }
        Command::AddZoneProfile(profile) => {
            let Some(admin) = rt.require_active_admin(tx) else {
                return CommandFlow::Continue;
            };
            match admin.add_zone_profile(&profile).await {
                Ok(saved) => {
                    finish_runtime_notice(
                        &admin,
                        tx,
                        host_f(HostKey::OpsScopeRuleAdded, &[("id", &saved.id)]),
                    )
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
                    finish_runtime_notice(
                        &admin,
                        tx,
                        host_f(HostKey::OpsScopeRuleUpdated, &[("id", &saved.id)]),
                    )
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
                    finish_runtime_notice(
                        &admin,
                        tx,
                        host_f(HostKey::OpsScopeRuleDeleted, &[("id", &id)]),
                    )
                    .await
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
                        host_f(
                            HostKey::OpsPoolStrategySet,
                            &[
                                ("plugin", &plugin),
                                ("pool", &pool),
                                ("strategy", &strategy),
                            ],
                        ),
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
                    let key_id_str = key_id.to_string();
                    finish_runtime_notice(
                        &admin,
                        tx,
                        host_f(
                            HostKey::OpsPoolKeyRemoved,
                            &[("plugin", &plugin), ("pool", &pool), ("keyId", &key_id_str)],
                        ),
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
                    Err(e) => {
                        let detail = e.to_string();
                        send_err(
                            &m_tx,
                            host_f(HostKey::OpsRefreshProvidersFailed, &[("detail", &detail)]),
                        );
                    }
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
                        let ms = res.latency_ms.to_string();
                        let msg = if ok {
                            match res.tool_count {
                                Some(n) => {
                                    let count = n.to_string();
                                    host_plural(
                                        HostKey::OpsMcpTestOkToolsOne,
                                        HostKey::OpsMcpTestOkToolsOther,
                                        n as u64,
                                        &[("id", &id), ("count", &count), ("ms", &ms)],
                                    )
                                }
                                None => host_f(HostKey::OpsMcpTestOk, &[("id", &id), ("ms", &ms)]),
                            }
                        } else {
                            let detail = res
                                .message
                                .as_deref()
                                .unwrap_or_else(|| host_t(HostKey::OpsUnknownError));
                            host_f(
                                HostKey::OpsMcpTestFailed,
                                &[("id", &id), ("detail", detail)],
                            )
                        };
                        let _ = t_tx.send(Update::McpServerTested(res));
                        if ok {
                            send_notice(&t_tx, msg);
                        } else {
                            send_err(&t_tx, msg);
                        }
                    }
                    Err(e) => {
                        let detail = e.to_string();
                        send_err(
                            &t_tx,
                            host_f(
                                HostKey::OpsMcpTestError,
                                &[("id", &id), ("detail", &detail)],
                            ),
                        );
                    }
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
                        host_f(HostKey::OpsMcpDeleted, &[("id", &id)]),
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
                    send_notice(tx, host_t(HostKey::OpsPipelineUpdated));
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
                    send_notice(tx, host_t(HostKey::OpsProtocolUpdated));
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
                        let count = res.delivered_events.to_string();
                        send_notice(
                            tx,
                            host_f(
                                HostKey::OpsObserverFlushed,
                                &[("id", &id), ("count", &count)],
                            ),
                        );
                    } else {
                        let detail = res.error.unwrap_or_default();
                        send_err(
                            tx,
                            host_f(
                                HostKey::OpsObserverFlushFailed,
                                &[("id", &id), ("detail", &detail)],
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
                    send_notice(tx, host_t(HostKey::OpsGlobalRulesSaved));
                }
                Err(e) => {
                    let detail = e.to_string();
                    send_err(
                        tx,
                        host_f(HostKey::OpsGlobalRulesSaveFailed, &[("detail", &detail)]),
                    );
                }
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
                        host_t(HostKey::OpsDetectAgentsNone).into()
                    } else if detected_active == detected_total {
                        let total = detected_total.to_string();
                        host_f(HostKey::OpsDetectAgentsFound, &[("total", &total)])
                    } else {
                        let total = detected_total.to_string();
                        let active = detected_active.to_string();
                        host_f(
                            HostKey::OpsDetectAgentsFoundActive,
                            &[("total", &total), ("active", &active)],
                        )
                    };
                    send_notice(tx, notice);
                }
                Err(e) => {
                    let detail = e.to_string();
                    send_err(
                        tx,
                        host_f(HostKey::OpsDetectAgentsFailed, &[("detail", &detail)]),
                    );
                }
            }
        }
        Command::LoadUsageSummary(query) => {
            let (request, query) = begin_summary_query(Some(query));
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
                    publish_summary(request, sum, budget_res.ok(), &tx);
                }
            });
        }
        Command::LoadUsageTraces(mut query) => {
            query.tz_offset_mins.get_or_insert_with(desktop_offset);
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
        Command::InspectTrace {
            request_id,
            image_id,
            reply,
        } => {
            let Some(admin) = rt.active_admin().cloned() else {
                return CommandFlow::Continue;
            };
            let generation = Arc::clone(&rt.workspace_gen);
            let current = rt.current_gen();
            tokio::spawn(async move {
                let Ok(detail) = admin.usage_trace_detail(&request_id).await else {
                    return;
                };
                let Some(trace) = detail.trace.filter(|t| t.request_id == request_id) else {
                    return;
                };
                let mut inspection = super::TraceInspection {
                    context: trace.context_breakdown,
                    ..Default::default()
                };
                if detail.available
                    && (detail.has_preview || trace.has_preview)
                    && generation.load(Ordering::Acquire) == current
                    && let Ok(preview) = admin
                        .usage_trace_preview(
                            &request_id,
                            image_id.as_ref().map(|_| "browser_image"),
                            image_id.as_deref(),
                        )
                        .await
                    && preview.available
                    && preview.request_id == request_id
                {
                    inspection.sections = preview.sections;
                    for section in &mut inspection.sections {
                        section.pieces.retain(|piece| {
                            !matches!(piece.role.as_str(), "sealed" | "thinking" | "reasoning")
                                && !piece.text.is_empty()
                        });
                    }
                    inspection.sections.retain(|s| !s.pieces.is_empty());
                }
                if generation.load(Ordering::Acquire) == current {
                    let _ = reply.send(inspection);
                }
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
                    invalidate_summary();
                    send_notice(tx, host_t(HostKey::OpsUsageCleared));
                    let nodes: &[crate::federation::DesktopNodeRecord] =
                        if rt.active_workspace.is_local() {
                            &rt.managed_nodes
                        } else {
                            &[]
                        };
                    super::views::push_monitor_views(&admin, nodes, tx).await;
                }
                Err(e) => {
                    let detail = e.to_string();
                    send_err(
                        tx,
                        host_f(HostKey::OpsUsageClearFailed, &[("detail", &detail)]),
                    );
                }
            }
        }
        other => return Box::pin(dispatch_sync_and_io_command(rt, other, tx)).await,
    }
    CommandFlow::Continue
}

async fn dispatch_restart_daemon(rt: &mut WorkspaceRuntime, tx: &UnboundedSender<Update>) {
    if !rt.active_workspace.is_local() {
        send_err(tx, host_t(HostKey::OpsRemoteCannotRestartLocal));
        return;
    }
    let located = LocalGatewayLocator::locate(&rt.dirs, rt.explicit_gateway_bin.as_deref());
    let Some(loc) = located else {
        rt.local_gateway = LocalGatewayAvailability::NotInstalled;
        rt.local_connection = InstanceConnectionState::NotInstalled;
        rt.emit_workspace_state(tx);
        send_err(tx, host_t(HostKey::OpsLocalGwMissing));
        return;
    };
    rt.local_gateway = LocalGatewayAvailability::Available(loc.clone());
    rt.local_connection = InstanceConnectionState::Connecting;
    let _ = tx.send(Update::LocalServiceState {
        state: InstanceConnectionState::Connecting,
        version: rt.local_version.clone(),
    });
    send_notice(tx, host_t(HostKey::OpsRestartingLocal));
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
            send_notice(tx, host_t(HostKey::OpsRestartedLocal));
        }
        Err(e) => {
            rt.local_connection = InstanceConnectionState::Disconnected;
            rt.sse_reconnect_at = Some(tokio::time::Instant::now() + Duration::from_secs(2));
            let _ = tx.send(Update::LocalServiceState {
                state: InstanceConnectionState::Disconnected,
                version: rt.local_version.clone(),
            });
            let detail = e.to_string();
            send_err(
                tx,
                host_f(HostKey::OpsRestartLocalFailed, &[("detail", &detail)]),
            );
        }
    }
}

async fn dispatch_shutdown_daemon(rt: &mut WorkspaceRuntime, tx: &UnboundedSender<Update>) {
    if !rt.active_workspace.is_local() {
        send_err(tx, host_t(HostKey::OpsRemoteCannotStopLocal));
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
            send_notice(tx, host_t(HostKey::OpsStoppedLocal));
        }
        Err(e) => send_err(tx, host_f(HostKey::OpsStopLocalFailed, &[("detail", &e)])),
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
        Err(e) => {
            let detail = e.to_string();
            send_err(
                tx,
                host_f(HostKey::OpsSaveSyncPolicyFailed, &[("detail", &detail)]),
            );
        }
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
                        .download(
                            offer,
                            false,
                            Arc::new(move |s| {
                                let _ = tx_progress.send(Update::GuiOta(s));
                            }),
                        )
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
                    parts.push(host_f(
                        HostKey::OpsOtaGuiNewVersion,
                        &[("version", &o.version)],
                    ));
                }
            }
            Err(e) => {
                let _ = tx.send(Update::GuiOta(gui_ota.snapshot()));
                let detail = e.to_string();
                send_err(
                    &tx,
                    host_f(HostKey::OpsOtaGuiCheckFailed, &[("detail", &detail)]),
                );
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
                        parts.push(host_f(HostKey::OpsOtaGwNewVersion, &[("version", &v)]));
                    }
                }
                Err(e) => {
                    let detail = e.to_string();
                    send_err(
                        &tx,
                        host_f(HostKey::OpsOtaGwCheckFailed, &[("detail", &detail)]),
                    );
                }
            }
        }
        if parts.is_empty() {
            send_notice(&tx, host_t(HostKey::OpsOtaAllUpToDate));
        } else {
            let sep = if current_locale() == Locale::ZhCn {
                "；"
            } else {
                "; "
            };
            send_notice(&tx, parts.join(sep));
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
                let feedback = manual_ota_check_feedback(
                    host_t(HostKey::OpsOtaClientLabel),
                    &snap.state,
                    false,
                );
                let _ = tx.send(Update::GuiOta(snap));
                if let Some(msg) = feedback {
                    let _ = tx.send(msg);
                }
            }
            Err(e) => {
                let _ = tx.send(Update::GuiOta(gui_ota.snapshot()));
                let detail = e.to_string();
                send_err(
                    &tx,
                    host_f(HostKey::OpsOtaGuiCheckFailed, &[("detail", &detail)]),
                );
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
                let feedback = resp.notice.map(Update::Notice).or_else(|| {
                    manual_ota_check_feedback(
                        host_t(HostKey::OpsOtaGatewayLabel),
                        &snap.state,
                        false,
                    )
                });
                let _ = tx.send(Update::GatewayOta(snap));
                if let Some(msg) = feedback {
                    let _ = tx.send(msg);
                }
            }
            Err(e) => {
                let detail = e.to_string();
                send_err(
                    &tx,
                    host_f(HostKey::OpsOtaGwCheckFailed, &[("detail", &detail)]),
                );
            }
        }
    });
}

async fn apply_gui_update_and_quit(
    gui_ota: &crate::updater::GuiOtaManager,
    tx: &UnboundedSender<Update>,
    notice: &str,
    err_prefix: &str,
) {
    let colon = if current_locale() == Locale::ZhCn {
        "："
    } else {
        ": "
    };
    match gui_ota.mark_applying() {
        Ok((_, snap)) => {
            let _ = tx.send(Update::GuiOta(snap));
        }
        Err(e) => {
            send_err(tx, format!("{err_prefix}{colon}{e}"));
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
            send_err(tx, format!("{err_prefix}{colon}{e}"));
        }
        Err(e) => {
            let _ = tx.send(Update::GuiOta(gui_ota.snapshot()));
            send_err(tx, format!("{err_prefix}{colon}{e}"));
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
            .download(
                offer,
                true,
                Arc::new(move |snap| {
                    let _ = tx_progress.send(Update::GuiOta(snap));
                }),
            )
            .await
        {
            Ok((snap, _)) => {
                let ready_ver = match &snap.state {
                    zenpie_x::ota::UpdateState::Ready(p) => Some(p.version.clone()),
                    _ => None,
                };
                let _ = tx.send(Update::GuiOta(snap));
                if let Some(ver) = ready_ver {
                    send_notice(&tx, host_f(HostKey::OpsOtaGuiReady, &[("version", &ver)]));
                }
            }
            Err(e) => {
                let _ = tx.send(Update::GuiOta(gui_ota.snapshot()));
                let detail = e.to_string();
                send_err(
                    &tx,
                    host_f(HostKey::OpsOtaGuiDownloadFailed, &[("detail", &detail)]),
                );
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
            send_err(&tx, host_t(HostKey::OpsOtaGwSerializeFailed));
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
                    send_notice(&tx, host_f(HostKey::OpsOtaGwReady, &[("version", &ver)]));
                }
            }
            Err(e) => {
                let detail = e.to_string();
                send_err(
                    &tx,
                    host_f(HostKey::OpsOtaGwDownloadFailed, &[("detail", &detail)]),
                );
            }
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
            host_t(HostKey::OpsOtaGuiApplying),
            host_t(HostKey::OpsOtaGuiApplyFailed),
        )
        .await;
    });
}

async fn dispatch_ota_restart_gateway(rt: &WorkspaceRuntime, tx: &UnboundedSender<Update>) {
    let Some(admin) = rt.require_active_admin(tx) else {
        return;
    };
    match admin.ota_apply(&OtaApplyRequest {}).await {
        Ok(_) => send_notice(tx, host_t(HostKey::SessionServiceRestartingReconnect)),
        Err(e) => {
            let detail = e.to_string();
            send_err(
                tx,
                host_f(HostKey::OpsOtaGwApplyFailed, &[("detail", &detail)]),
            );
        }
    }
}

fn dispatch_ota_apply_both(rt: &WorkspaceRuntime, tx: &UnboundedSender<Update>) {
    if !rt.active_workspace.is_local() {
        send_err(tx, host_t(HostKey::OpsOtaApplyBothLocalOnly));
        return;
    }
    let Some(local_admin) = rt.local_admin.clone() else {
        send_err(tx, host_t(HostKey::OpsOtaApplyBothLocalDisconnected));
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
        send_notice(&tx, host_t(HostKey::OpsOtaApplyBothPreparing));

        let gui_snap = gui_ota.snapshot();
        if let zenpie_x::ota::UpdateState::Available(offer) = gui_snap.state {
            let tx_p = tx.clone();
            if let Err(e) = gui_ota
                .download(
                    offer,
                    true,
                    Arc::new(move |s| {
                        let _ = tx_p.send(Update::GuiOta(s));
                    }),
                )
                .await
            {
                let _ = tx.send(Update::GuiOta(gui_ota.snapshot()));
                let detail = e.to_string();
                send_err(
                    &tx,
                    host_f(
                        HostKey::OpsOtaApplyBothGuiDownloadFailed,
                        &[("detail", &detail)],
                    ),
                );
                return;
            }
        }
        if !matches!(
            gui_ota.snapshot().state,
            zenpie_x::ota::UpdateState::Ready(_)
        ) {
            send_err(&tx, host_t(HostKey::OpsOtaApplyBothGuiNotReady));
            return;
        }

        let gw_snap = match gw_snap_hint {
            Some(s) if s.has_pending_or_available() => s,
            _ => match local_admin.ota_status().await {
                Ok(dto) => crate::updater::ota_snapshot_from_dto(dto),
                Err(e) => {
                    let detail = e.to_string();
                    send_err(
                        &tx,
                        host_f(
                            HostKey::OpsOtaApplyBothGwStatusFailed,
                            &[("detail", &detail)],
                        ),
                    );
                    return;
                }
            },
        };
        let gw_ready = match gw_snap.state {
            zenpie_x::ota::UpdateState::Ready(_) => true,
            zenpie_x::ota::UpdateState::Available(offer) => {
                let Ok(offer_val) = zenpie_x::json::to_value(offer) else {
                    send_err(&tx, host_t(HostKey::OpsOtaGwSerializeFailed));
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
                        let detail = e.to_string();
                        send_err(
                            &tx,
                            host_f(
                                HostKey::OpsOtaApplyBothGwDownloadFailed,
                                &[("detail", &detail)],
                            ),
                        );
                        return;
                    }
                }
            }
            _ => false,
        };
        if !gw_ready {
            send_err(&tx, host_t(HostKey::OpsOtaApplyBothGwNotReady));
            return;
        }

        if let Err(e) = local_admin.ota_apply(&OtaApplyRequest {}).await {
            let detail = e.to_string();
            send_err(
                &tx,
                host_f(
                    HostKey::OpsOtaApplyBothGwTriggerFailed,
                    &[("detail", &detail)],
                ),
            );
            return;
        }
        apply_gui_update_and_quit(
            &gui_ota,
            &tx,
            host_t(HostKey::OpsOtaApplyBothApplying),
            host_t(HostKey::OpsOtaApplyBothPartialFail),
        )
        .await;
    });
}
