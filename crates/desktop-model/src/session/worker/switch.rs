use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use tokio::sync::mpsc::UnboundedSender;
use zenpie_agent::LocalHost;
use zenpie_api::PeerInfo;

use super::super::agent_autosync::{
    AutoResyncContext, AutoResyncScope, spawn_auto_resync_local_agents,
};
use super::super::plugin_sync::{
    ModelsFreshStamp, invalidate_models_fresh_stamp, push_plugins_local,
    spawn_ensure_provider_models_fresh,
};
use super::super::quota_cache::{QuotaFetchStamp, invalidate_quota_stamp, spawn_quota_refresh};
use super::super::remote::RemoteHealthEntry;
use super::super::runtime_views::{
    active_usage_summary_query, apply_bootstrap_dto, push_runtime_views, push_traces,
    spawn_external_skills_scan,
};
use super::super::views::{
    live_agent_rows, load_managed_nodes, load_workspace_log_files, push_global_rules,
    push_remote_global_rules, remote_agent_rows, snapshot,
};
use super::super::{Update, WorkspaceTarget};
use crate::client::AdminClient;
use crate::federation::DesktopNodeRecord;
use crate::matrix::Matrix;
use crate::plugins::PluginCenter;

pub(in crate::session) enum BgWorkerMsg {
    BootstrapFinished {
        ws_gen: u64,
        remote_id: Option<String>,
        health: RemoteHealthEntry,
        revision: u64,
        active_inflight: BTreeSet<String>,
        notice: Option<String>,
        error: Option<String>,
    },
    ServersRefreshed {
        managed: Vec<DesktopNodeRecord>,
        local_peers: Vec<PeerInfo>,
        local_conn: crate::session::InstanceConnectionState,
        local_version: Option<String>,
        remote_health: std::collections::BTreeMap<String, RemoteHealthEntry>,
    },
    MonitorFinished {
        ws_gen: u64,
        active_inflight: Option<BTreeSet<String>>,
    },
    FullRefreshFinished {
        ws_gen: u64,
        managed_nodes: Option<Vec<DesktopNodeRecord>>,
        local_peers: Option<Vec<PeerInfo>>,
        error: Option<String>,
    },
}

pub(super) struct FullRefreshParams {
    pub(super) ws_gen: u64,
    pub(super) workspace_gen: Arc<AtomicU64>,
    pub(super) is_local: bool,
    pub(super) refresh_traces: bool,
    pub(super) ev_name: Option<String>,
    pub(super) admin: AdminClient,
    pub(super) local_admin: AdminClient,
    pub(super) host: Arc<LocalHost>,
    pub(super) matrix: Matrix,
    pub(super) plugins: PluginCenter,
    pub(super) config_dir: PathBuf,
    pub(super) data_dir: PathBuf,
    pub(super) managed_nodes: Vec<DesktopNodeRecord>,
    pub(super) autosync_ctx: Option<AutoResyncContext>,
    pub(super) tx: UnboundedSender<Update>,
    pub(super) bg_tx: UnboundedSender<BgWorkerMsg>,
}

pub(super) struct SwitchJobParams {
    pub(super) target: WorkspaceTarget,
    pub(super) remote_name: Option<String>,
    pub(super) announce: bool,
    pub(super) ws_gen: u64,
    pub(super) workspace_gen: Arc<AtomicU64>,
    pub(super) last_applied_revision: Arc<AtomicU64>,
    pub(super) admin: AdminClient,
    pub(super) host: Arc<LocalHost>,
    pub(super) matrix: Matrix,
    pub(super) plugins: PluginCenter,
    pub(super) config_dir: PathBuf,
    pub(super) data_dir: PathBuf,
    pub(super) logs_dir: PathBuf,
    pub(super) managed_nodes: Vec<DesktopNodeRecord>,
    pub(super) tx: UnboundedSender<Update>,
    pub(super) bg_tx: UnboundedSender<BgWorkerMsg>,
    pub(super) quota_in_flight: Arc<AtomicU64>,
    pub(super) last_quota_fetch: QuotaFetchStamp,
    pub(super) models_fresh_in_flight: Arc<AtomicU64>,
    pub(super) last_models_fresh_check: ModelsFreshStamp,
}

fn is_current(cell: &AtomicU64, expected: u64) -> bool {
    cell.load(Ordering::Acquire) == expected
}

pub(super) fn spawn_switch_bootstrap(p: SwitchJobParams) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let is_local = p.target.is_local();
        let active_host = is_local.then_some(p.host.as_ref());
        let active_logs = is_local.then_some(p.logs_dir.as_path());
        let started = Instant::now();
        let summary_query = active_usage_summary_query();

        match tokio::time::timeout(
            Duration::from_secs(15),
            p.admin
                .workspace_bootstrap(summary_query.range.as_deref(), summary_query.tz_offset_mins),
        )
        .await
        {
            Ok(Ok(Some(dto))) => {
                if !is_current(&p.workspace_gen, p.ws_gen) {
                    return;
                }
                let latency_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
                let version = dto.status.version.clone();
                let revision = dto.status.revision;
                let remote_id = p.target.remote_id().map(str::to_string);
                if is_local {
                    push_global_rules(&p.config_dir, &p.tx);
                    spawn_external_skills_scan(&p.host, &p.tx);
                } else {
                    let _ = p.tx.send(Update::ExternalSkills(Vec::new()));
                    let _ = p.tx.send(Update::ExternalSkillsLoading(false));
                    if let Some(rules) = &dto.agent_rules {
                        let _ = p.tx.send(Update::GlobalRules(
                            super::super::views::rules_snapshot_from_dto(rules.clone()),
                        ));
                    }
                }
                let (agents_res, snap_res, (_, _, active_inflight), ()) = tokio::join!(
                    async {
                        if is_local {
                            crate::agent_labels::refresh_from_local_host_async(&p.host).await;
                            live_agent_rows(&p.host, &p.config_dir, &p.data_dir).await
                        } else {
                            remote_agent_rows(&p.admin, &p.host, &p.data_dir).await
                        }
                    },
                    snapshot(&p.admin, active_host, &p.matrix),
                    apply_bootstrap_dto(&p.admin, active_host, &p.data_dir, dto, &p.tx),
                    push_plugins_local(&p.plugins, false, &p.tx),
                );
                if !is_current(&p.workspace_gen, p.ws_gen) {
                    return;
                }
                let _ = p.tx.send(Update::Agents(agents_res));
                if let Ok(snap) = snap_res {
                    let _ = p.tx.send(snap);
                }
                p.last_applied_revision.store(revision, Ordering::Release);
                invalidate_quota_stamp(&p.last_quota_fetch);
                spawn_quota_refresh(
                    p.admin.clone(),
                    p.tx.clone(),
                    Arc::clone(&p.quota_in_flight),
                    Arc::clone(&p.last_quota_fetch),
                    (Arc::clone(&p.workspace_gen), p.ws_gen),
                    false,
                    false,
                );
                invalidate_models_fresh_stamp(&p.last_models_fresh_check);
                spawn_ensure_provider_models_fresh(
                    p.admin.clone(),
                    p.tx.clone(),
                    Arc::clone(&p.models_fresh_in_flight),
                    Arc::clone(&p.last_models_fresh_check),
                    Arc::clone(&p.workspace_gen),
                    p.ws_gen,
                );
                let notice = p.announce.then(|| {
                    if is_local {
                        "已切回本机服务".into()
                    } else {
                        format!(
                            "已切换到远程服务器「{}」（{} ms）",
                            p.remote_name.as_deref().unwrap_or("远程"),
                            latency_ms
                        )
                    }
                });
                let _ = p.bg_tx.send(BgWorkerMsg::BootstrapFinished {
                    ws_gen: p.ws_gen,
                    remote_id,
                    health: RemoteHealthEntry {
                        online: true,
                        latency_ms: Some(latency_ms),
                        version: Some(version),
                        last_error: None,
                    },
                    revision,
                    active_inflight,
                    notice,
                    error: None,
                });
                return;
            }
            Ok(Ok(None)) => {}
            Ok(Err(e)) if !is_local => {
                if !is_current(&p.workspace_gen, p.ws_gen) {
                    return;
                }
                let err = format!(
                    "无法连接远程服务器「{}」：{e}",
                    p.remote_name.as_deref().unwrap_or("远程")
                );
                let _ = p.bg_tx.send(BgWorkerMsg::BootstrapFinished {
                    ws_gen: p.ws_gen,
                    remote_id: p.target.remote_id().map(str::to_string),
                    health: RemoteHealthEntry {
                        online: false,
                        latency_ms: None,
                        version: None,
                        last_error: Some(e.to_string()),
                    },
                    revision: 0,
                    active_inflight: BTreeSet::new(),
                    notice: None,
                    error: Some(err),
                });
                return;
            }
            Err(_) if !is_local => {
                if !is_current(&p.workspace_gen, p.ws_gen) {
                    return;
                }
                let msg = "连接远程服务器超时（15 秒），请检查网络与防火墙设置".to_string();
                let _ = p.bg_tx.send(BgWorkerMsg::BootstrapFinished {
                    ws_gen: p.ws_gen,
                    remote_id: p.target.remote_id().map(str::to_string),
                    health: RemoteHealthEntry {
                        online: false,
                        latency_ms: None,
                        version: None,
                        last_error: Some(msg.clone()),
                    },
                    revision: 0,
                    active_inflight: BTreeSet::new(),
                    notice: None,
                    error: Some(format!(
                        "无法连接远程服务器「{}」：{msg}",
                        p.remote_name.as_deref().unwrap_or("远程")
                    )),
                });
                return;
            }
            Ok(Err(_)) | Err(_) => {}
        }

        if !is_current(&p.workspace_gen, p.ws_gen) {
            return;
        }
        let status = tokio::time::timeout(Duration::from_secs(6), p.admin.status()).await;
        if !is_current(&p.workspace_gen, p.ws_gen) {
            return;
        }
        let (revision, version, latency_ms) = match status {
            Ok(Ok(st)) => (
                st.revision,
                st.version,
                u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
            ),
            Ok(Err(e)) if !is_local => {
                let _ = p.bg_tx.send(BgWorkerMsg::BootstrapFinished {
                    ws_gen: p.ws_gen,
                    remote_id: p.target.remote_id().map(str::to_string),
                    health: RemoteHealthEntry {
                        online: false,
                        latency_ms: None,
                        version: None,
                        last_error: Some(e.to_string()),
                    },
                    revision: 0,
                    active_inflight: BTreeSet::new(),
                    notice: None,
                    error: Some(format!(
                        "无法连接远程服务器「{}」：{e}",
                        p.remote_name.as_deref().unwrap_or("远程")
                    )),
                });
                return;
            }
            Err(_) if !is_local => {
                let msg = "连接远程服务器超时（6 秒）".to_string();
                let _ = p.bg_tx.send(BgWorkerMsg::BootstrapFinished {
                    ws_gen: p.ws_gen,
                    remote_id: p.target.remote_id().map(str::to_string),
                    health: RemoteHealthEntry {
                        online: false,
                        latency_ms: None,
                        version: None,
                        last_error: Some(msg.clone()),
                    },
                    revision: 0,
                    active_inflight: BTreeSet::new(),
                    notice: None,
                    error: Some(format!(
                        "无法连接远程服务器「{}」：{msg}",
                        p.remote_name.as_deref().unwrap_or("远程")
                    )),
                });
                return;
            }
            _ => (0, String::new(), 0),
        };

        if is_local {
            push_global_rules(&p.config_dir, &p.tx);
            crate::agent_labels::refresh_from_local_host_async(&p.host).await;
            if is_current(&p.workspace_gen, p.ws_gen) {
                let _ = p.tx.send(Update::Agents(
                    live_agent_rows(&p.host, &p.config_dir, &p.data_dir).await,
                ));
            }
            spawn_external_skills_scan(&p.host, &p.tx);
        } else {
            let _ = p.tx.send(Update::ExternalSkills(Vec::new()));
            let _ = p.tx.send(Update::ExternalSkillsLoading(false));
            push_remote_global_rules(&p.admin, &p.tx).await;
            if is_current(&p.workspace_gen, p.ws_gen) {
                let _ = p.tx.send(Update::Agents(
                    remote_agent_rows(&p.admin, &p.host, &p.data_dir).await,
                ));
            }
        }
        if !is_current(&p.workspace_gen, p.ws_gen) {
            return;
        }
        let trace_nodes: &[DesktopNodeRecord] = if is_local { &p.managed_nodes } else { &[] };
        let (snap_res, _, _, log_files, _) = tokio::join!(
            snapshot(&p.admin, active_host, &p.matrix),
            push_plugins_local(&p.plugins, false, &p.tx),
            push_runtime_views(&p.admin, active_host, &p.data_dir, &p.tx),
            load_workspace_log_files(&p.admin, active_logs),
            push_traces(&p.admin, trace_nodes, &p.tx),
        );
        if !is_current(&p.workspace_gen, p.ws_gen) {
            return;
        }
        if let Ok(s) = snap_res {
            let _ = p.tx.send(s);
        }
        let _ = p.tx.send(Update::LogFiles(log_files));
        p.last_applied_revision.store(revision, Ordering::Release);
        invalidate_quota_stamp(&p.last_quota_fetch);
        spawn_quota_refresh(
            p.admin.clone(),
            p.tx.clone(),
            Arc::clone(&p.quota_in_flight),
            Arc::clone(&p.last_quota_fetch),
            (Arc::clone(&p.workspace_gen), p.ws_gen),
            false,
            false,
        );
        invalidate_models_fresh_stamp(&p.last_models_fresh_check);
        spawn_ensure_provider_models_fresh(
            p.admin.clone(),
            p.tx.clone(),
            Arc::clone(&p.models_fresh_in_flight),
            Arc::clone(&p.last_models_fresh_check),
            Arc::clone(&p.workspace_gen),
            p.ws_gen,
        );
        let notice = p.announce.then(|| {
            if is_local {
                "已切回本机服务".into()
            } else {
                format!(
                    "已切换到远程服务器「{}」（{} ms）",
                    p.remote_name.as_deref().unwrap_or("远程"),
                    latency_ms
                )
            }
        });
        let _ = p.bg_tx.send(BgWorkerMsg::BootstrapFinished {
            ws_gen: p.ws_gen,
            remote_id: p.target.remote_id().map(str::to_string),
            health: RemoteHealthEntry {
                online: true,
                latency_ms: Some(latency_ms),
                version: (!version.is_empty()).then_some(version),
                last_error: None,
            },
            revision,
            active_inflight: BTreeSet::new(),
            notice,
            error: None,
        });
    })
}

pub(super) fn spawn_full_refresh(p: FullRefreshParams) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let active_host = p.is_local.then_some(p.host.as_ref());
        if p.is_local {
            push_global_rules(&p.config_dir, &p.tx);
            spawn_external_skills_scan(&p.host, &p.tx);
        } else {
            push_remote_global_rules(&p.admin, &p.tx).await;
        }
        if !is_current(&p.workspace_gen, p.ws_gen) {
            return;
        }
        let managed_nodes = if p.refresh_traces && p.is_local {
            Some(load_managed_nodes(p.data_dir.clone()).await)
        } else {
            None
        };
        let trace_nodes: &[DesktopNodeRecord] = if p.is_local {
            managed_nodes.as_deref().unwrap_or(&p.managed_nodes)
        } else {
            &[]
        };
        let (snap_res, agents, (), (), local_peers, ()) = tokio::join!(
            snapshot(&p.admin, active_host, &p.matrix),
            async {
                if p.is_local {
                    crate::agent_labels::refresh_from_local_host_async(&p.host).await;
                    live_agent_rows(&p.host, &p.config_dir, &p.data_dir).await
                } else {
                    remote_agent_rows(&p.admin, &p.host, &p.data_dir).await
                }
            },
            push_runtime_views(&p.admin, active_host, &p.data_dir, &p.tx),
            async {
                if p.is_local {
                    let _ = p.host.refresh().await;
                }
                push_plugins_local(&p.plugins, false, &p.tx).await;
            },
            async {
                if p.is_local {
                    p.local_admin.peers().await.ok()
                } else {
                    None
                }
            },
            async {
                if p.refresh_traces {
                    push_traces(&p.admin, trace_nodes, &p.tx).await;
                }
            },
        );
        if !is_current(&p.workspace_gen, p.ws_gen) {
            return;
        }
        let error = match snap_res {
            Ok(update) => {
                let _ = p.tx.send(update);
                None
            }
            Err(e) => Some(e),
        };
        let _ = p.tx.send(Update::Agents(agents));
        if let Some(name) = p.ev_name.as_deref()
            && let Some(scope) = AutoResyncScope::for_sse_event(name)
            && let Some(ctx) = p.autosync_ctx
        {
            spawn_auto_resync_local_agents(ctx, scope, None);
        }
        let _ = p.bg_tx.send(BgWorkerMsg::FullRefreshFinished {
            ws_gen: p.ws_gen,
            managed_nodes,
            local_peers,
            error,
        });
    })
}
