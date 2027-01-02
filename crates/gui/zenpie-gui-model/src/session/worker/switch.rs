use std::collections::{HashMap, HashSet};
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
    apply_bootstrap_dto, begin_summary_query, push_runtime_views, push_traces,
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
        active_inflight: HashSet<String>,
        notice: Option<String>,
        error: Option<String>,
    },
    ServersRefreshed {
        managed: Vec<DesktopNodeRecord>,
        local_peers: Vec<PeerInfo>,
        local_conn: InstanceConnectionState,
        local_version: Option<String>,
        remote_health: HashMap<String, RemoteHealthEntry>,
    },
    MonitorFinished {
        ws_gen: u64,
        active_inflight: Option<HashSet<String>>,
    },
    InFlightReconciled {
        ws_gen: u64,
        active_inflight: HashSet<String>,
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
        active_inflight: HashSet::new(),
        notice: None,
        error,
    });
}

pub(super) fn spawn_switch_bootstrap(p: SwitchJobParams) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let is_local = p.target.is_local();
        let started = Instant::now();
        let (request, summary_query) = begin_summary_query(None);

        if let Err(e) = p.admin.connect_ws().await
            && !is_local
        {
            return send_bootstrap_err(&p, e.to_string());
        }
        if !is_current(&p.workspace_gen, p.ws_gen) {
            return;
        }
        let requested_at = Instant::now();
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
        let enabled_peer_ids: Vec<String> = if is_local {
            dto.peers
                .iter()
                .filter(|peer| peer.enabled)
                .map(|peer| peer.id.clone())
                .collect()
        } else {
            Vec::new()
        };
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
            Box::pin(apply_bootstrap_dto(
                &p.admin,
                dto,
                &p.tx,
                request,
                requested_at
            )),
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
        if is_local && !enabled_peer_ids.is_empty() {
            spawn_probe_local_peers_for_models(
                p.admin.clone(),
                enabled_peer_ids,
                p.tx.clone(),
                Arc::clone(&p.workspace_gen),
                p.ws_gen,
            );
        }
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

trait PeerRefreshClient: Clone + Send + Sync + 'static {
    fn probe_peer(&self, id: String) -> impl std::future::Future<Output = Result<(), ()>> + Send;
    fn fetch_peers(&self) -> impl std::future::Future<Output = Result<Vec<PeerInfo>, ()>> + Send;
    fn fetch_detailed_models(
        &self,
    ) -> impl std::future::Future<Output = Result<Vec<zenpie_api::InferenceModelItem>, ()>> + Send;
}

impl PeerRefreshClient for AdminClient {
    async fn probe_peer(&self, id: String) -> Result<(), ()> {
        self.probe_peer(&id).await.map(|_| ()).map_err(|_| ())
    }

    async fn fetch_peers(&self) -> Result<Vec<PeerInfo>, ()> {
        self.peers().await.map_err(|_| ())
    }

    async fn fetch_detailed_models(&self) -> Result<Vec<zenpie_api::InferenceModelItem>, ()> {
        self.models_detailed().await.map_err(|_| ())
    }
}

fn spawn_refresh_detailed_models_with<C: PeerRefreshClient>(
    client: C,
    tx: UnboundedSender<Update>,
    workspace_gen: Arc<AtomicU64>,
    ws_gen: u64,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        if let Ok(Ok(models)) =
            tokio::time::timeout(Duration::from_secs(5), client.fetch_detailed_models()).await
            && is_current(&workspace_gen, ws_gen)
        {
            let _ = tx.send(Update::DetailedModels(models));
        }
    })
}

fn spawn_probe_local_peers_with<C: PeerRefreshClient>(
    client: C,
    peer_ids: Vec<String>,
    tx: UnboundedSender<Update>,
    workspace_gen: Arc<AtomicU64>,
    ws_gen: u64,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut set = tokio::task::JoinSet::new();
        for peer_id in peer_ids {
            let client_c = client.clone();
            set.spawn(async move {
                let _ = tokio::time::timeout(Duration::from_secs(6), client_c.probe_peer(peer_id))
                    .await;
            });
        }
        while set.join_next().await.is_some() {}
        if !is_current(&workspace_gen, ws_gen) {
            return;
        }
        let (peers_res, models_res) = tokio::join!(
            tokio::time::timeout(Duration::from_secs(5), client.fetch_peers()),
            tokio::time::timeout(Duration::from_secs(5), client.fetch_detailed_models()),
        );
        if !is_current(&workspace_gen, ws_gen) {
            return;
        }
        if let Ok(Ok(peers)) = peers_res {
            let _ = tx.send(Update::Peers(peers));
        }
        if let Ok(Ok(models)) = models_res {
            let _ = tx.send(Update::DetailedModels(models));
        }
    })
}

pub(super) fn spawn_refresh_detailed_models(
    admin: AdminClient,
    tx: UnboundedSender<Update>,
    workspace_gen: Arc<AtomicU64>,
    ws_gen: u64,
) -> tokio::task::JoinHandle<()> {
    spawn_refresh_detailed_models_with(admin, tx, workspace_gen, ws_gen)
}

pub(super) fn spawn_probe_local_peers_for_models(
    admin: AdminClient,
    peer_ids: Vec<String>,
    tx: UnboundedSender<Update>,
    workspace_gen: Arc<AtomicU64>,
    ws_gen: u64,
) -> tokio::task::JoinHandle<()> {
    spawn_probe_local_peers_with(admin, peer_ids, tx, workspace_gen, ws_gen)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::sync::mpsc::unbounded_channel;
    use zenpie_api::{InferenceModelItem, NetworkZone, PeerHealth};

    #[derive(Clone)]
    struct MockPeerClient {
        peer_id: &'static str,
        initial: Vec<InferenceModelItem>,
        probed: Vec<InferenceModelItem>,
        probe_hits: Arc<AtomicU64>,
    }

    impl PeerRefreshClient for MockPeerClient {
        async fn probe_peer(&self, id: String) -> Result<(), ()> {
            assert_eq!(id, self.peer_id);
            self.probe_hits.fetch_add(1, Ordering::AcqRel);
            Ok(())
        }

        async fn fetch_peers(&self) -> Result<Vec<PeerInfo>, ()> {
            let count = if self.probe_hits.load(Ordering::Acquire) > 0 {
                self.probed.len()
            } else {
                self.initial.len()
            };
            Ok(vec![PeerInfo {
                id: self.peer_id.into(),
                name: self.peer_id.into(),
                instance_id: None,
                zone: NetworkZone::External,
                env: None,
                inference_url: "http://127.0.0.1:9".into(),
                admin_url: None,
                has_admin_key: false,
                enabled: true,
                health: PeerHealth::Online,
                latency_ms: Some(12),
                last_error: None,
                model_count: count,
                models: Vec::new(),
                mcp_tool_count: 0,
                mcp_services: Vec::new(),
                revision: 2,
                proxy: None,
                allow_insecure_http: true,
            }])
        }

        async fn fetch_detailed_models(&self) -> Result<Vec<InferenceModelItem>, ()> {
            if self.probe_hits.load(Ordering::Acquire) > 0 {
                Ok(self.probed.clone())
            } else {
                Ok(self.initial.clone())
            }
        }
    }

    fn peer_model(id: &str) -> InferenceModelItem {
        InferenceModelItem {
            id: id.into(),
            display_name: None,
            owned_by: "peer:vm-us-0-5".into(),
            zone: Some("external".into()),
            env: None,
            translated: false,
            protocols: vec!["openai_chat".into()],
            providers: Vec::new(),
            reasoning_efforts: Vec::new(),
            default_reasoning_effort: None,
            limit: None,
        }
    }

    #[tokio::test]
    async fn refresh_detailed_models_respects_workspace_gen() {
        let models = vec![
            peer_model("vm-us-0-5/codex/gpt-5.3-codex"),
            peer_model("vm-us-0-5/deepseek/deepseek-chat"),
        ];
        let client = MockPeerClient {
            peer_id: "vm-us-0-5",
            initial: models.clone(),
            probed: models,
            probe_hits: Arc::new(AtomicU64::new(0)),
        };
        let (tx, mut rx) = unbounded_channel();
        let ws_gen = Arc::new(AtomicU64::new(3));

        spawn_refresh_detailed_models_with(client.clone(), tx.clone(), Arc::clone(&ws_gen), 3)
            .await
            .expect("join");
        let update = rx.try_recv().expect("expected DetailedModels update");
        match update {
            Update::DetailedModels(items) => assert_eq!(items.len(), 2),
            other => panic!("unexpected update: {other:?}"),
        }

        // Stale workspace generation must not emit an update.
        ws_gen.store(4, Ordering::Release);
        spawn_refresh_detailed_models_with(client, tx, Arc::clone(&ws_gen), 3)
            .await
            .expect("join");
        assert!(rx.try_recv().is_err());
    }

    #[tokio::test]
    async fn probe_local_peers_refreshes_peers_and_detailed_models() {
        let probe_hits = Arc::new(AtomicU64::new(0));
        let client = MockPeerClient {
            peer_id: "vm-us-0-5",
            initial: vec![peer_model("vm-us-0-5/kimi-cn/kimi-k3.2-flash")],
            probed: vec![
                peer_model("vm-us-0-5/codex/gpt-5.3-codex"),
                peer_model("vm-us-0-5/deepseek/deepseek-chat"),
                peer_model("vm-us-0-5/kimi-cn/kimi-k3.2-flash"),
            ],
            probe_hits: Arc::clone(&probe_hits),
        };
        let (tx, mut rx) = unbounded_channel();
        let ws_gen = Arc::new(AtomicU64::new(1));

        spawn_probe_local_peers_with(client, vec!["vm-us-0-5".into()], tx, Arc::clone(&ws_gen), 1)
            .await
            .expect("join");

        assert_eq!(probe_hits.load(Ordering::Acquire), 1);
        let mut saw_peers = false;
        let mut detailed_count = 0usize;
        while let Ok(update) = rx.try_recv() {
            match update {
                Update::Peers(peers) => {
                    saw_peers = peers.len() == 1 && peers[0].model_count == 3;
                }
                Update::DetailedModels(items) => {
                    detailed_count = items.len();
                }
                _ => {}
            }
        }
        assert!(saw_peers, "expected updated Peers list");
        assert_eq!(detailed_count, 3, "expected refreshed DetailedModels list");
    }
}
