use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use tokio::sync::mpsc::UnboundedSender;
use zenpie_api::PeerInfo;

use super::super::plugin_sync::{
    ModelsFreshStamp, invalidate_models_fresh_stamp, push_plugins_local,
    spawn_ensure_provider_models_fresh,
};
use super::super::quota_cache::{QuotaFetchStamp, invalidate_quota_stamp, spawn_quota_refresh};
use super::super::remote::RemoteHealthEntry;
use super::super::runtime_views::{
    active_usage_summary_query, apply_bootstrap_dto, push_runtime_views, push_traces,
    spawn_external_skills_scan, traces_have_forwarded_peer_hop,
};
use super::super::views::{
    fetch_agent_rows, load_managed_nodes, push_global_rules, rules_snapshot_from_dto, snapshot,
};
use super::super::{InstanceConnectionState, Update, WorkspaceTarget};
use crate::client::AdminClient;
use crate::federation::DesktopNodeRecord;
use crate::i18n::{HostKey, host_f, host_t};
use crate::local_gateway::LocalGatewayLocation;
use crate::matrix::Matrix;
use crate::plugins::PluginCenter;

pub(in crate::session) enum BgWorkerMsg {
    BootstrapFinished {
        ws_gen: u64,
        remote_id: Option<String>,
        health: RemoteHealthEntry,
        safe_mode: bool,
        revision: u64,
        active_inflight: BTreeSet<String>,
        notice: Option<String>,
        error: Option<String>,
    },
    ServersRefreshed {
        managed: Vec<DesktopNodeRecord>,
        local_peers: Vec<PeerInfo>,
        local_conn: InstanceConnectionState,
        local_version: Option<String>,
        remote_health: BTreeMap<String, RemoteHealthEntry>,
    },
    MonitorFinished {
        ws_gen: u64,
        active_inflight: Option<BTreeSet<String>>,
    },
    InFlightReconciled {
        ws_gen: u64,
        active_inflight: BTreeSet<String>,
    },
    FullRefreshFinished {
        ws_gen: u64,
        managed_nodes: Option<Vec<DesktopNodeRecord>>,
        local_peers: Option<Vec<PeerInfo>>,
        error: Option<String>,
    },
    LocalGatewayInstalled(Result<LocalGatewayLocation, String>),
}

pub(super) struct FullRefreshParams {
    pub(super) ws_gen: u64,
    pub(super) workspace_gen: Arc<AtomicU64>,
    pub(super) is_local: bool,
    pub(super) refresh_traces: bool,
    pub(super) admin: AdminClient,
    pub(super) local_admin: Option<AdminClient>,
    pub(super) matrix: Matrix,
    pub(super) plugins: PluginCenter,
    pub(super) data_dir: PathBuf,
    pub(super) managed_nodes: Vec<DesktopNodeRecord>,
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
    pub(super) matrix: Matrix,
    pub(super) plugins: PluginCenter,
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

fn send_bootstrap_err(p: &SwitchJobParams, err_msg: String) {
    if !is_current(&p.workspace_gen, p.ws_gen) {
        return;
    }
    let error = (!p.target.is_local()).then(|| {
        let name = p
            .remote_name
            .as_deref()
            .unwrap_or_else(|| host_t(HostKey::SessionRemoteLabel));
        host_f(
            HostKey::SessionRemoteConnectFailed,
            &[("name", name), ("detail", &err_msg)],
        )
    });
    let _ = p.bg_tx.send(BgWorkerMsg::BootstrapFinished {
        ws_gen: p.ws_gen,
        remote_id: p.target.remote_id().map(str::to_string),
        health: RemoteHealthEntry {
            online: false,
            latency_ms: None,
            version: None,
            last_error: Some(err_msg),
        },
        safe_mode: false,
        revision: 0,
        active_inflight: BTreeSet::new(),
        notice: None,
        error,
    });
}

pub(super) fn spawn_switch_bootstrap(p: SwitchJobParams) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let is_local = p.target.is_local();
        let started = Instant::now();
        let summary_query = active_usage_summary_query();

        if let Err(e) = p.admin.connect_ws().await
            && !is_local
        {
            return send_bootstrap_err(&p, e.to_string());
        }
        if !is_current(&p.workspace_gen, p.ws_gen) {
            return;
        }
        let dto = match tokio::time::timeout(
            Duration::from_secs(15),
            p.admin
                .workspace_bootstrap(summary_query.range.as_deref(), summary_query.tz_offset_mins),
        )
        .await
        {
            Ok(Ok(dto)) => dto,
            Ok(Err(e)) => return send_bootstrap_err(&p, e.to_string()),
            Err(_) => {
                return send_bootstrap_err(&p, host_t(HostKey::SessionRemoteTimeout15s).into());
            }
        };
        if !is_current(&p.workspace_gen, p.ws_gen) {
            return;
        }
        let latency_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        let version = dto.status.version.clone();
        let revision = dto.status.revision;
        let need_peer_enrichment =
            is_local && !p.managed_nodes.is_empty() && traces_have_forwarded_peer_hop(&dto.traces);
        if is_local {
            spawn_external_skills_scan(&p.admin, &p.tx);
        } else {
            let _ = p.tx.send(Update::ExternalSkills(Vec::new()));
            let _ = p.tx.send(Update::ExternalSkillsLoading(false));
            if let Some(rules) = &dto.agent_rules {
                let _ =
                    p.tx.send(Update::GlobalRules(rules_snapshot_from_dto(rules.clone())));
            }
        }
        let (agents_res, snap_res, (_, _, safe_mode, active_inflight), ()) = tokio::join!(
            fetch_agent_rows(&p.admin),
            snapshot(&p.admin, &p.matrix),
            Box::pin(apply_bootstrap_dto(&p.admin, dto, &p.tx)),
            push_plugins_local(&p.plugins, false, &p.tx),
        );
        if !is_current(&p.workspace_gen, p.ws_gen) {
            return;
        }
        if need_peer_enrichment {
            push_traces(&p.admin, &p.managed_nodes, &p.tx).await;
            if !is_current(&p.workspace_gen, p.ws_gen) {
                return;
            }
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
            is_local,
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
                host_t(HostKey::SessionSwitchedLocal).into()
            } else {
                let name = p
                    .remote_name
                    .as_deref()
                    .unwrap_or_else(|| host_t(HostKey::SessionRemoteLabel));
                let ms = latency_ms.to_string();
                host_f(
                    HostKey::SessionSwitchedRemote,
                    &[("name", name), ("ms", &ms)],
                )
            }
        });
        let _ = p.bg_tx.send(BgWorkerMsg::BootstrapFinished {
            ws_gen: p.ws_gen,
            remote_id: p.target.remote_id().map(str::to_string),
            health: RemoteHealthEntry {
                online: true,
                latency_ms: Some(latency_ms),
                version: Some(version),
                last_error: None,
            },
            safe_mode,
            revision,
            active_inflight,
            notice,
            error: None,
        });
    })
}

pub(super) fn spawn_full_refresh(p: FullRefreshParams) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        push_global_rules(&p.admin, &p.tx).await;
        if p.is_local {
            spawn_external_skills_scan(&p.admin, &p.tx);
        }
        if !is_current(&p.workspace_gen, p.ws_gen) {
            return;
        }
        let managed_nodes = (p.refresh_traces && p.is_local)
            .then_some(())
            .map(|()| load_managed_nodes(p.data_dir.clone()));
        let managed_nodes = match managed_nodes {
            Some(fut) => Some(fut.await),
            None => None,
        };
        let trace_nodes: &[DesktopNodeRecord] = if p.is_local {
            managed_nodes.as_deref().unwrap_or(&p.managed_nodes)
        } else {
            &[]
        };
        let (snap_res, agents, (), (), local_peers, ()) = tokio::join!(
            snapshot(&p.admin, &p.matrix),
            fetch_agent_rows(&p.admin),
            push_runtime_views(&p.admin, &p.tx),
            push_plugins_local(&p.plugins, false, &p.tx),
            async {
                if p.is_local
                    && let Some(ref local_admin) = p.local_admin
                {
                    local_admin.peers().await.ok()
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
        let _ = p.bg_tx.send(BgWorkerMsg::FullRefreshFinished {
            ws_gen: p.ws_gen,
            managed_nodes,
            local_peers,
            error,
        });
    })
}
