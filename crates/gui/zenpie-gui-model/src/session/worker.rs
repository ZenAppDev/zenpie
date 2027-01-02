pub(in crate::session) mod startup;
mod switch;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::time::Instant;
use zenpie_api::PeerInfo;

use startup::{drain_pending_shutdown_commands, init_gui_autostart_state};
pub(in crate::session) use switch::BgWorkerMsg;
use switch::{
    FullRefreshParams, SwitchJobParams, spawn_full_refresh, spawn_refresh_detailed_models,
    spawn_switch_bootstrap,
};

use super::commands::{CommandFlow, dispatch_command};
use super::plugin_sync::{
    ModelsFreshStamp, PluginSyncContext, push_plugins_local, spawn_ensure_provider_models_fresh,
};
use super::quota_cache::{QuotaFetchStamp, invalidate_quota_stamp, spawn_quota_refresh};
use super::remote::{
    RemoteHealthEntry, build_workspace_summaries, connect_remote_server,
    spawn_initial_managed_probes,
};
use super::views::{
    fetch_agent_rows, list_gui_log_files, load_gateway_log_files, load_managed_nodes,
    push_global_rules, push_monitor_views, push_runtime_views, snapshot,
    spawn_external_skills_scan,
};
use super::{
    Command, ConnectRemoteRequest, InstanceConnectionState, OtaSnapshot, SessionStartOptions,
    SessionWakeSlot, Update, WorkspaceTarget,
};
use crate::client::{AdminClient, ClientError, EventStream};
use crate::daemonctl::{DaemonCtl, DaemonOptions};
use crate::federation::{DesktopNodeRecord, FederationError, parse_pairing_uri};
use crate::i18n::{HostKey, host_f, host_t, sync_current_locale_from_pref};
use crate::local_gateway::{
    LocalGatewayAvailability, LocalGatewayLocation, LocalGatewayLocator, LocalGatewaySource,
    inspect_gateway_cli,
};
use crate::matrix::Matrix;
use crate::oauth_loopback::OAuthLoopbackManager;
use crate::plugins::PluginCenter;
use crate::prefs::DesktopPrefs;
use crate::updater::GuiOtaManager;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SseAction {
    RequestPhase,
    Monitor,
    Logs,
    Storage,
    Pipeline,
    Peers,
    Ota,
    OtaApplying,
    Full { refresh_traces: bool },
    Ignore,
}

pub fn classify_sse_event(event: &str) -> SseAction {
    match event {
        "request.phase" => SseAction::RequestPhase,
        "monitor.updated" => SseAction::Monitor,
        "logs.changed" => SseAction::Logs,
        "storage.changed" => SseAction::Storage,
        "observer.health_changed" | "pipeline.updated" | "protocol.updated" => SseAction::Pipeline,
        "peer.state_changed" | "peer.catalog_changed" | "workspace.nodes_changed" => {
            SseAction::Peers
        }
        "ota.updated" => SseAction::Ota,
        "ota.applying" => SseAction::OtaApplying,
        "hello" | "resync" => SseAction::Full {
            refresh_traces: true,
        },
        "config.changed"
        | "keypool.changed"
        | "provider.models_updated"
        | "models.policy_updated"
        | "web_search.policy_changed"
        | "network.updated"
        | "router.changed"
        | "router.updated"
        | "mcp.changed"
        | "skills.changed"
        | "skills.updated"
        | "agent_rules.updated"
        | "agent_policies.updated"
        | "agents.updated"
        | "plugin.settings_changed"
        | "plugin.state_changed"
        | "plugin.reloaded"
        | "plugin.catalog_updated"
        | "plugin.catalog_icons_updated"
        | "plugin.index_refreshed"
        | "plugin.updates_checked"
        | "plugin.updated"
        | "plugin.rolled_back"
        | "plugin.removed"
        | "plugin.sources_changed"
        | "plugin.exclusive_switched"
        | "sync.status_changed"
        | "system.changed" => SseAction::Full {
            refresh_traces: false,
        },
        _ => SseAction::Ignore,
    }
}

async fn sleep_until_opt(deadline: Option<Instant>) {
    match deadline {
        Some(at) => tokio::time::sleep_until(at).await,
        None => std::future::pending().await,
    }
}

#[derive(Clone)]
pub struct ActiveGateway {
    pub admin: AdminClient,
    pub matrix: Matrix,
    pub plugins: PluginCenter,
}

impl ActiveGateway {
    pub fn from_admin(admin: AdminClient) -> Self {
        let matrix = Matrix::new(admin.clone());
        let plugins = PluginCenter::new(admin.clone());
        Self {
            admin,
            matrix,
            plugins,
        }
    }
}

pub struct WorkspaceRuntime {
    pub dirs: zenpie_x::dirs::Dirs,
    pub config_dir: PathBuf,
    pub data_dir: PathBuf,
    pub explicit_gateway_bin: Option<PathBuf>,
    pub local_gateway: LocalGatewayAvailability,
    pub ctl: Option<DaemonCtl>,
    pub local_admin: Option<AdminClient>,
    pub local_inference_url: String,
    pub local_daemon_stopped: bool,
    pub local_connection: InstanceConnectionState,
    pub local_version: Option<String>,
    pub local_peers: Vec<PeerInfo>,
    pub active_workspace: WorkspaceTarget,
    pub active: Option<ActiveGateway>,
    pub managed_nodes: Vec<DesktopNodeRecord>,
    pub remote_health: HashMap<String, RemoteHealthEntry>,
    pub gui_ota: GuiOtaManager,
    pub last_gateway_ota: Option<OtaSnapshot>,
    pub oauth_loopback: Arc<OAuthLoopbackManager>,
    pub wake_slot: SessionWakeSlot,
    pub plugin_batch_update_in_flight: Arc<AtomicBool>,
    pub skills_update_in_flight: Arc<AtomicBool>,
    pub ota_action_in_flight: Arc<AtomicBool>,
    pub quota_in_flight: Arc<AtomicU64>,
    pub last_quota_fetch: QuotaFetchStamp,
    pub models_fresh_in_flight: Arc<AtomicU64>,
    pub last_models_fresh_check: ModelsFreshStamp,
    pub workspace_gen: Arc<AtomicU64>,
    pub last_applied_revision: Arc<AtomicU64>,
    pub bg_tx: UnboundedSender<BgWorkerMsg>,
    pub pending_switch_task: Option<tokio::task::JoinHandle<()>>,
    pub pending_sse_connect:
        Option<tokio::task::JoinHandle<(u64, Result<EventStream, ClientError>)>>,
    pub pending_monitor_task: Option<tokio::task::JoinHandle<()>>,
    pub pending_full_refresh_task: Option<tokio::task::JoinHandle<()>>,
    pub sse_debounce_at: Option<Instant>,
    pub pending_full_refresh: Option<bool>,
    pub last_monitor_at: Option<Instant>,
    pub stream: Option<EventStream>,
    pub sse_reconnect_at: Option<Instant>,
}

impl WorkspaceRuntime {
    pub fn wake_ui(&self) {
        super::notify_wake_slot(&self.wake_slot);
    }

    pub fn active_gateway(&self) -> Option<&ActiveGateway> {
        self.active.as_ref()
    }

    pub fn active_admin(&self) -> Option<&AdminClient> {
        self.active.as_ref().map(|g| &g.admin)
    }

    pub fn require_active(&self, tx: &UnboundedSender<Update>) -> Option<ActiveGateway> {
        match self.active.as_ref() {
            Some(gw) => Some(gw.clone()),
            None => {
                let _ = tx.send(Update::Error(host_t(HostKey::SessionNoServiceGuide).into()));
                None
            }
        }
    }

    pub fn require_active_admin(&self, tx: &UnboundedSender<Update>) -> Option<AdminClient> {
        self.require_active(tx).map(|gw| gw.admin)
    }

    fn trace_nodes_slice(&self) -> &[DesktopNodeRecord] {
        if self.active_workspace.is_local() {
            &self.managed_nodes
        } else {
            &[]
        }
    }

    fn mark_active_disconnected(&mut self) {
        if self.active_workspace.is_local() {
            if !matches!(
                self.local_connection,
                InstanceConnectionState::Stopped | InstanceConnectionState::NotInstalled
            ) {
                self.local_connection = InstanceConnectionState::Disconnected;
            }
        } else if let Some(id) = self.active_workspace.remote_id()
            && let Some(h) = self.remote_health.get_mut(id)
        {
            h.online = false;
        }
    }

    pub(super) fn abort_pending_tasks(&mut self) {
        if let Some(h) = self.pending_switch_task.take() {
            h.abort();
        }
        if let Some(h) = self.pending_sse_connect.take() {
            h.abort();
        }
        if let Some(h) = self.pending_monitor_task.take() {
            h.abort();
        }
        if let Some(h) = self.pending_full_refresh_task.take() {
            h.abort();
        }
    }

    pub fn make_sync_ctx(&self, tx: &UnboundedSender<Update>) -> Option<PluginSyncContext> {
        let gw = self.active.as_ref()?;
        Some(PluginSyncContext {
            plugins: gw.plugins.clone(),
            admin: gw.admin.clone(),
            matrix: gw.matrix.clone(),
            tx: tx.clone(),
            batch_update_in_flight: Arc::clone(&self.plugin_batch_update_in_flight),
        })
    }

    pub async fn refresh_local_health(&mut self) {
        if self.local_daemon_stopped {
            self.local_connection = InstanceConnectionState::Stopped;
            return;
        }
        let Some(ref local_admin) = self.local_admin else {
            self.local_connection = if self.local_gateway.is_available() {
                InstanceConnectionState::Disconnected
            } else {
                InstanceConnectionState::NotInstalled
            };
            return;
        };
        match tokio::time::timeout(Duration::from_secs(2), local_admin.status()).await {
            Ok(Ok(st)) => {
                self.local_connection = InstanceConnectionState::from_safe_mode(st.safe_mode);
                self.local_version = Some(st.version);
            }
            _ => self.local_connection = InstanceConnectionState::Disconnected,
        }
    }

    pub async fn refresh_local_peers(&mut self) {
        if !self.local_daemon_stopped
            && let Some(ref local_admin) = self.local_admin
            && let Ok(peers) = local_admin.peers().await
        {
            self.local_peers = peers;
        }
    }

    pub fn emit_workspace_state(&self, tx: &UnboundedSender<Update>) {
        let servers =
            build_workspace_summaries(&self.managed_nodes, &self.local_peers, &self.remote_health);
        let _ = tx.send(Update::LocalGatewayAvailability(self.local_gateway.clone()));
        let _ = tx.send(Update::LocalServiceState {
            state: self.local_connection,
            version: self.local_version.clone(),
        });
        let _ = tx.send(Update::WorkspaceState {
            active: self.active_workspace.clone(),
            local_inference_url: self.local_inference_url.clone(),
            servers,
        });
    }

    fn persist_workspace_scope(&self) {
        let (mut prefs, _) = DesktopPrefs::load(&self.config_dir);
        let next_key = self.active_workspace.to_scope_key();
        if prefs.last_scope != next_key {
            prefs.last_scope = next_key;
            let _ = prefs.save(&self.config_dir);
        }
    }

    pub fn current_gen(&self) -> u64 {
        self.workspace_gen.load(Ordering::Acquire)
    }

    pub async fn attach_started_local_daemon(
        &mut self,
        ctl: DaemonCtl,
        tx: &UnboundedSender<Update>,
    ) {
        self.local_inference_url = ctl.inference_url().to_string();
        let admin = ctl.admin().clone();
        self.local_admin = Some(admin.clone());
        self.ctl = Some(ctl);
        self.local_daemon_stopped = false;
        self.refresh_local_health().await;
        self.refresh_local_peers().await;
        let cli_dirs = self.dirs.clone();
        let cli_explicit = self.explicit_gateway_bin.clone();
        if let Ok(info) = tokio::task::spawn_blocking(move || {
            inspect_gateway_cli(&cli_dirs, cli_explicit.as_deref())
        })
        .await
        {
            let _ = tx.send(Update::CliInstallInfo(info));
        }
    }

    pub async fn switch_workspace(
        &mut self,
        target: WorkspaceTarget,
        announce: bool,
        tx: &UnboundedSender<Update>,
    ) -> Result<(), String> {
        let (next_gw, remote_name) = match &target {
            WorkspaceTarget::Local => {
                let gw = self.local_admin.clone().map(ActiveGateway::from_admin);
                (gw, None)
            }
            WorkspaceTarget::Remote(id) => {
                let record = self
                    .managed_nodes
                    .iter()
                    .find(|r| r.id == *id)
                    .cloned()
                    .ok_or_else(|| FederationError::UnknownNode(id.clone()).to_string())?;
                let (Some(admin_url), Some(admin_key)) =
                    (record.admin_url.clone(), record.admin_key.clone())
                else {
                    return Err(FederationError::ReadOnlyNode(record.name).to_string());
                };
                if admin_url.trim().is_empty() || admin_key.trim().is_empty() {
                    return Err(FederationError::ReadOnlyNode(record.name).to_string());
                }
                let (normalized_admin, _) =
                    crate::federation::derive_endpoints(&admin_url, None, None).map_err(|e| {
                        let detail = e.to_string();
                        host_f(HostKey::SessionInvalidServerUrl, &[("detail", &detail)])
                    })?;
                let client = AdminClient::for_remote(normalized_admin, admin_key);
                (Some(ActiveGateway::from_admin(client)), Some(record.name))
            }
        };

        self.abort_pending_tasks();
        let next_gen = self.workspace_gen.fetch_add(1, Ordering::AcqRel) + 1;
        self.last_applied_revision.store(0, Ordering::Release);
        super::runtime_views::reset_active_usage_queries();
        super::quota_cache::clear_quota_entries();
        self.sse_debounce_at = None;
        self.pending_full_refresh = None;
        self.last_monitor_at = None;
        self.stream = None;
        self.sse_reconnect_at = None;
        self.last_gateway_ota = None;

        if let Some(prev) = self.active.take() {
            prev.admin.disconnect_ws();
        }
        self.active_workspace = target.clone();
        self.active = next_gw.clone();
        let _ = tx.send(Update::SseConnected(false));
        self.persist_workspace_scope();
        self.emit_workspace_state(tx);

        if let Some(gw) = next_gw {
            self.pending_switch_task = Some(spawn_switch_bootstrap(SwitchJobParams {
                target,
                remote_name,
                announce,
                ws_gen: next_gen,
                workspace_gen: Arc::clone(&self.workspace_gen),
                last_applied_revision: Arc::clone(&self.last_applied_revision),
                admin: gw.admin,
                matrix: gw.matrix,
                plugins: gw.plugins,
                managed_nodes: self.managed_nodes.clone(),
                tx: tx.clone(),
                bg_tx: self.bg_tx.clone(),
                quota_in_flight: Arc::clone(&self.quota_in_flight),
                last_quota_fetch: Arc::clone(&self.last_quota_fetch),
                models_fresh_in_flight: Arc::clone(&self.models_fresh_in_flight),
                last_models_fresh_check: Arc::clone(&self.last_models_fresh_check),
            }));
        }
        Ok(())
    }
}

async fn try_boot_local_gateway(
    dirs: &zenpie_x::dirs::Dirs,
    explicit: Option<&std::path::Path>,
    no_local_gateway: bool,
) -> (
    LocalGatewayAvailability,
    Option<DaemonCtl>,
    InstanceConnectionState,
    Option<String>,
) {
    if no_local_gateway {
        let loc = LocalGatewayLocator::locate(dirs, explicit);
        let avail = loc.map_or(
            LocalGatewayAvailability::NotInstalled,
            LocalGatewayAvailability::Available,
        );
        let state = if avail.is_available() {
            InstanceConnectionState::Stopped
        } else {
            InstanceConnectionState::NotInstalled
        };
        return (avail, None, state, None);
    }
    let located = LocalGatewayLocator::locate(dirs, explicit);
    if let Some(loc) = located {
        let avail = LocalGatewayAvailability::Available(loc.clone());
        match DaemonCtl::start(&DaemonOptions::new(loc.path)).await {
            Ok(ctl) => return (avail, Some(ctl), InstanceConnectionState::Running, None),
            Err(err) => {
                let detail = err.to_string();
                return (
                    avail,
                    None,
                    InstanceConnectionState::Disconnected,
                    Some(host_f(
                        HostKey::SessionStartLocalFailed,
                        &[("detail", &detail)],
                    )),
                );
            }
        }
    }
    if let Ok(Some(ctl)) = DaemonCtl::attach_running(dirs).await {
        let avail = LocalGatewayAvailability::Available(LocalGatewayLocation {
            path: ctl.bin_path().to_path_buf(),
            source: LocalGatewaySource::Attached,
        });
        return (avail, Some(ctl), InstanceConnectionState::Running, None);
    }
    (
        LocalGatewayAvailability::NotInstalled,
        None,
        InstanceConnectionState::NotInstalled,
        None,
    )
}

pub async fn run(
    options: SessionStartOptions,
    mut commands: UnboundedReceiver<Command>,
    tx: &UnboundedSender<Update>,
    ui_busy: Arc<AtomicBool>,
    wake_slot: SessionWakeSlot,
) -> Result<(), String> {
    crate::updater::register_gui_ui_busy(ui_busy);
    let dirs = zenpie_x::dirs::Dirs::resolve(None).map_err(|e| {
        let detail = e.to_string();
        host_f(HostKey::SessionInitDirsFailed, &[("detail", &detail)])
    })?;
    let (config_dir, data_dir) = (dirs.config.clone(), dirs.data.clone());

    let autostart_enabled = tokio::task::spawn_blocking(init_gui_autostart_state)
        .await
        .unwrap_or(false);
    let _ = tx.send(Update::Autostart(autostart_enabled));

    let gui_ota = GuiOtaManager::new(dirs.clone(), false);
    let _ = tx.send(Update::GuiOta(gui_ota.snapshot()));

    let (loaded_prefs, quarantined) = DesktopPrefs::load(&config_dir);
    sync_current_locale_from_pref(loaded_prefs.locale);
    let initial_scope = WorkspaceTarget::from_scope_key(&loaded_prefs.last_scope);
    let _ = tx.send(Update::DesktopPrefs(loaded_prefs));
    if let Some(backup) = quarantined {
        let backup_name = backup
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("backup");
        let _ = tx.send(Update::Notice(host_f(
            HostKey::SessionPrefsCorrupted,
            &[("backup", backup_name)],
        )));
    }

    let cli_dirs = dirs.clone();
    let cli_explicit = options.gateway_bin.clone();
    let cli_info = tokio::task::spawn_blocking(move || {
        inspect_gateway_cli(&cli_dirs, cli_explicit.as_deref())
    })
    .await
    .unwrap_or_default();
    let _ = tx.send(Update::CliInstallInfo(cli_info));

    let logs_dir = dirs.logs.clone();
    if let Ok(gui_logs) = tokio::task::spawn_blocking(move || list_gui_log_files(&logs_dir)).await {
        let _ = tx.send(Update::GuiLogFiles(gui_logs));
    }

    let skip_local_boot =
        options.no_local_gateway || options.pairing_uri.is_some() || options.connect_url.is_some();
    let (local_gateway, ctl, mut local_connection, local_boot_err) =
        try_boot_local_gateway(&dirs, options.gateway_bin.as_deref(), skip_local_boot).await;
    let _ = tx.send(Update::LocalGatewayAvailability(local_gateway.clone()));

    let local_inference_url = ctl.as_ref().map_or_else(
        || format!("http://127.0.0.1:{}", zenpie_api::DEFAULT_INFERENCE_PORT),
        |c| c.inference_url().to_string(),
    );
    let local_admin = ctl.as_ref().map(|c| c.admin().clone());
    let mut local_version = None;
    let mut local_peers = Vec::new();
    if let Some(ref adm) = local_admin {
        if let Ok(st) = adm.status().await {
            local_connection = InstanceConnectionState::from_safe_mode(st.safe_mode);
            local_version = Some(st.version);
        }
        local_peers = adm.peers().await.unwrap_or_default();
    }

    let managed_nodes = load_managed_nodes(data_dir.clone()).await;
    let initial_active = local_admin.clone().map(ActiveGateway::from_admin);

    let (bg_tx, mut bg_rx) = unbounded_channel();
    let mut rt = WorkspaceRuntime {
        dirs: dirs.clone(),
        config_dir,
        data_dir,
        explicit_gateway_bin: options.gateway_bin,
        local_gateway,
        ctl,
        local_admin,
        local_inference_url,
        local_daemon_stopped: false,
        local_connection,
        local_version,
        local_peers,
        active_workspace: WorkspaceTarget::Local,
        active: initial_active,
        managed_nodes,
        remote_health: HashMap::new(),
        gui_ota,
        last_gateway_ota: None,
        oauth_loopback: Arc::new(OAuthLoopbackManager::new()),
        wake_slot,
        plugin_batch_update_in_flight: Arc::new(AtomicBool::new(false)),
        skills_update_in_flight: Arc::new(AtomicBool::new(false)),
        ota_action_in_flight: Arc::new(AtomicBool::new(false)),
        quota_in_flight: Arc::new(AtomicU64::new(0)),
        last_quota_fetch: Arc::new(Mutex::new(None)),
        models_fresh_in_flight: Arc::new(AtomicU64::new(0)),
        last_models_fresh_check: Arc::new(Mutex::new(None)),
        workspace_gen: Arc::new(AtomicU64::new(1)),
        last_applied_revision: Arc::new(AtomicU64::new(0)),
        bg_tx,
        pending_switch_task: None,
        pending_sse_connect: None,
        pending_monitor_task: None,
        pending_full_refresh_task: None,
        sse_debounce_at: None,
        pending_full_refresh: None,
        last_monitor_at: None,
        stream: None,
        sse_reconnect_at: None,
    };

    rt.emit_workspace_state(tx);
    if let Some(err) = local_boot_err {
        let _ = tx.send(Update::Error(err));
    }

    let mut cli_switched = false;
    if let Some(uri) = options.pairing_uri.as_deref() {
        match parse_pairing_uri(uri) {
            Ok(parsed) => {
                if let Some(admin_key) = parsed.admin_key {
                    let req = ConnectRemoteRequest {
                        id: Some(parsed.id),
                        name: parsed.name,
                        zone: parsed.zone,
                        inference_url: parsed.inference_url,
                        admin_url: parsed.admin_url,
                        admin_key,
                        api_key: parsed.api_key,
                        allow_local_forwarding: rt.local_admin.is_some(),
                        allow_insecure_http: parsed.allow_insecure_http,
                        switch_immediately: true,
                    };
                    match connect_remote_server(&rt.data_dir, rt.local_admin.as_ref(), req).await {
                        Ok(outcome) => {
                            let id = outcome.record.id.clone();
                            rt.managed_nodes = outcome.managed_nodes;
                            rt.remote_health.insert(
                                id.clone(),
                                RemoteHealthEntry {
                                    online: true,
                                    latency_ms: Some(outcome.probe.latency_ms),
                                    version: Some(outcome.probe.version),
                                    last_error: None,
                                },
                            );
                            if rt
                                .switch_workspace(WorkspaceTarget::Remote(id), false, tx)
                                .await
                                .is_ok()
                            {
                                cli_switched = true;
                            }
                        }
                        Err(e) => {
                            let _ = tx.send(Update::Error(e));
                        }
                    }
                } else {
                    let _ = tx.send(Update::Error(
                        host_t(HostKey::SessionPairingMissingKey).into(),
                    ));
                }
            }
            Err(e) => {
                let _ = tx.send(Update::Error(e.to_string()));
            }
        }
    } else if let Some(connect_url) = options.connect_url {
        let admin_key = options.connect_key.unwrap_or_default();
        let req = ConnectRemoteRequest {
            id: None,
            name: String::new(),
            zone: zenpie_api::NetworkZone::Local,
            inference_url: String::new(),
            admin_url: connect_url,
            admin_key,
            api_key: None,
            allow_local_forwarding: rt.local_admin.is_some(),
            allow_insecure_http: true,
            switch_immediately: true,
        };
        match connect_remote_server(&rt.data_dir, rt.local_admin.as_ref(), req).await {
            Ok(outcome) => {
                let id = outcome.record.id.clone();
                rt.managed_nodes = outcome.managed_nodes;
                rt.remote_health.insert(
                    id.clone(),
                    RemoteHealthEntry {
                        online: true,
                        latency_ms: Some(outcome.probe.latency_ms),
                        version: Some(outcome.probe.version),
                        last_error: None,
                    },
                );
                if rt
                    .switch_workspace(WorkspaceTarget::Remote(id), false, tx)
                    .await
                    .is_ok()
                {
                    cli_switched = true;
                }
            }
            Err(e) => {
                let _ = tx.send(Update::Error(e));
            }
        }
    }

    if !cli_switched {
        if !initial_scope.is_local() {
            if let Err(err) = rt.switch_workspace(initial_scope, false, tx).await {
                let _ = tx.send(Update::Notice(host_f(
                    HostKey::SessionFallbackLocal,
                    &[("err", &err)],
                )));
            }
        } else if let Some(gw) = rt.active_gateway().cloned() {
            let _ = gw.admin.connect_ws().await;
            push_global_rules(&gw.admin, tx).await;
            let _ = tx.send(Update::Agents(fetch_agent_rows(&gw.admin).await));
            if let Ok(s) = snapshot(&gw.admin, &gw.matrix).await {
                let _ = tx.send(s);
            }
            spawn_external_skills_scan(&gw.admin, tx);
            push_plugins_local(&gw.plugins, false, tx).await;
            push_runtime_views(&gw.admin, tx).await;
            let init_gen = rt.current_gen();
            spawn_quota_refresh(
                gw.admin.clone(),
                tx.clone(),
                Arc::clone(&rt.quota_in_flight),
                Arc::clone(&rt.last_quota_fetch),
                (Arc::clone(&rt.workspace_gen), init_gen),
                false,
                false,
                true,
            );
            let _ = tx.send(Update::GatewayLogFiles(
                load_gateway_log_files(&gw.admin).await,
            ));
        }
    }

    let mut startup_deferred_at = Some(Instant::now() + Duration::from_millis(1500));
    let (probe_tx, mut probe_rx) = unbounded_channel();
    if !rt.managed_nodes.is_empty() {
        spawn_initial_managed_probes(&rt.managed_nodes, &probe_tx);
    }

    let mut active_inflight_ids: HashSet<String> = HashSet::new();
    let mut monitor_due = None;

    loop {
        let local_intentionally_stopped = rt.active_workspace.is_local() && rt.local_daemon_stopped;
        if !local_intentionally_stopped
            && rt.stream.is_none()
            && rt.pending_sse_connect.is_none()
            && rt.sse_reconnect_at.is_none_or(|at| Instant::now() >= at)
            && let Some(admin) = rt.active_admin().cloned()
        {
            let ws_gen = rt.current_gen();
            rt.pending_sse_connect = Some(tokio::spawn(async move {
                let res = tokio::time::timeout(Duration::from_secs(5), admin.events())
                    .await
                    .unwrap_or_else(|_| {
                        Err(ClientError::Http(host_t(HostKey::SessionSseTimeout).into()))
                    });
                (ws_gen, res)
            }));
        }
        let reconnect_deadline = rt.sse_reconnect_at;
        let debounce_deadline = rt.sse_debounce_at;
        let (has_stream, has_sse_connect) = (rt.stream.is_some(), rt.pending_sse_connect.is_some());
        tokio::select! {
            _ = tx.closed() => break,
            Some(bg_msg) = bg_rx.recv() => match bg_msg {
                BgWorkerMsg::BootstrapFinished { ws_gen, remote_id, health, safe_mode, revision, active_inflight, notice, error }
                    if ws_gen == rt.current_gen() =>
                {
                    rt.pending_switch_task = None;
                    if revision > 0 {
                        rt.last_applied_revision.store(revision, Ordering::Release);
                    }
                    if !active_inflight.is_empty() {
                        active_inflight_ids = active_inflight;
                    }
                    if let Some(id) = remote_id {
                        rt.remote_health.insert(id, health);
                    } else if health.online {
                        rt.local_connection = InstanceConnectionState::from_safe_mode(safe_mode);
                        if let Some(v) = health.version { rt.local_version = Some(v); }
                    }
                    rt.emit_workspace_state(tx);
                    if let Some(msg) = notice { let _ = tx.send(Update::Notice(msg)); }
                    if let Some(err) = error { let _ = tx.send(Update::Error(err)); }
                }
                BgWorkerMsg::ServersRefreshed { managed, local_peers, local_conn, local_version, remote_health } => {
                    rt.managed_nodes = managed;
                    rt.local_peers = local_peers;
                    rt.local_connection = local_conn;
                    if local_version.is_some() { rt.local_version = local_version; }
                    rt.remote_health = remote_health;
                    rt.emit_workspace_state(tx);
                }
                BgWorkerMsg::MonitorFinished { ws_gen, active_inflight } if ws_gen == rt.current_gen() => {
                    rt.pending_monitor_task = None;
                    if let Some(ids) = active_inflight { active_inflight_ids = ids; }
                }
                BgWorkerMsg::InFlightReconciled { ws_gen, active_inflight } if ws_gen == rt.current_gen() => {
                    active_inflight_ids = active_inflight;
                }
                BgWorkerMsg::FullRefreshFinished { ws_gen, managed_nodes, local_peers, error }
                    if ws_gen == rt.current_gen() =>
                {
                    rt.pending_full_refresh_task = None;
                    if let Some(nodes) = managed_nodes { rt.managed_nodes = nodes; }
                    if let Some(peers) = local_peers { rt.local_peers = peers; }
                    if rt.active_workspace.is_local() {
                        rt.emit_workspace_state(tx);
                    }
                    if let Some(err) = error && tx.send(Update::Error(err)).is_err() { break; }
                }
                BgWorkerMsg::LocalGatewayInstalled(res) => match res {
                    Ok(loc) => {
                        rt.local_gateway = LocalGatewayAvailability::Available(loc.clone());
                        rt.local_connection = InstanceConnectionState::Connecting;
                        rt.emit_workspace_state(tx);
                        match DaemonCtl::start(&DaemonOptions::new(loc.path)).await {
                            Ok(ctl) => {
                                rt.attach_started_local_daemon(ctl, tx).await;
                                let _ = rt.switch_workspace(WorkspaceTarget::Local, false, tx).await;
                                let _ = tx.send(Update::Notice(
                                    host_t(HostKey::SessionLocalGwInstalled).into(),
                                ));
                            }
                            Err(err) => {
                                rt.local_connection = InstanceConnectionState::Disconnected;
                                rt.emit_workspace_state(tx);
                                let detail = err.to_string();
                                let _ = tx.send(Update::Error(host_f(
                                    HostKey::SessionLocalGwInstalledStartFailed,
                                    &[("detail", &detail)],
                                )));
                            }
                        }
                    }
                    Err(err) => {
                        rt.local_gateway = LocalGatewayAvailability::InstallFailed(err.clone());
                        rt.emit_workspace_state(tx);
                        let _ = tx.send(Update::Error(host_f(
                            HostKey::SessionLocalGwInstallFailed,
                            &[("detail", &err)],
                        )));
                    }
                },
                _ => {}
            },
            sse_res = async {
                match rt.pending_sse_connect.as_mut() {
                    Some(handle) => handle.await,
                    None => std::future::pending().await,
                }
            }, if has_sse_connect => {
                rt.pending_sse_connect = None;
                if let Ok((ws_gen, res)) = sse_res && ws_gen == rt.current_gen() {
                    match res {
                        Ok(s) => {
                            rt.stream = Some(s);
                            rt.sse_reconnect_at = None;
                            if rt.active_workspace.is_local() && !rt.local_connection.is_online() {
                                rt.refresh_local_health().await;
                                let _ = tx.send(Update::LocalServiceState {
                                    state: rt.local_connection,
                                    version: rt.local_version.clone(),
                                });
                            }
                            let _ = tx.send(Update::SseConnected(true));
                            if let Some(admin) = rt.active_admin().cloned() {
                                let (wgen, tx_c, bg_tx) = (Arc::clone(&rt.workspace_gen), tx.clone(), rt.bg_tx.clone());
                                tokio::spawn(async move {
                                    let mut ids = HashSet::new();
                                    super::runtime_views::reconcile_inflight_snapshot(&admin, &mut ids, &tx_c).await;
                                    if wgen.load(Ordering::Acquire) == ws_gen {
                                        let _ = bg_tx.send(BgWorkerMsg::InFlightReconciled { ws_gen, active_inflight: ids });
                                    }
                                });
                            }
                        }
                        Err(e) => {
                            rt.mark_active_disconnected();
                            let _ = tx.send(Update::SseConnected(false));
                            let _ = tx.send(Update::ActiveConnectionLost);
                            if tx.send(Update::Error(e.to_string())).is_err() { break; }
                            rt.sse_reconnect_at = Some(Instant::now() + Duration::from_secs(2));
                        }
                    }
                }
            }
            _ = sleep_until_opt(debounce_deadline), if debounce_deadline.is_some() => {
                rt.sse_debounce_at = None;
                if let Some(refresh_traces) = rt.pending_full_refresh.take()
                    && let Some(gw) = rt.active_gateway().cloned()
                {
                    if let Some(h) = rt.pending_full_refresh_task.take() { h.abort(); }
                    let is_local = rt.active_workspace.is_local();
                    rt.pending_full_refresh_task = Some(spawn_full_refresh(FullRefreshParams {
                        ws_gen: rt.current_gen(),
                        workspace_gen: Arc::clone(&rt.workspace_gen),
                        is_local,
                        refresh_traces,
                        admin: gw.admin,
                        local_admin: rt.local_admin.clone(),
                        matrix: gw.matrix,
                        plugins: gw.plugins,
                        data_dir: rt.data_dir.clone(),
                        managed_nodes: rt.managed_nodes.clone(),
                        tx: tx.clone(),
                        bg_tx: rt.bg_tx.clone(),
                    }));
                }
            }
            _ = sleep_until_opt(reconnect_deadline), if !has_stream && !has_sse_connect => {}
            _ = sleep_until_opt(startup_deferred_at), if startup_deferred_at.is_some() => {
                startup_deferred_at = None;
                if !local_intentionally_stopped
                    && let Some(admin) = rt.active_admin().cloned()
                {
                    let cur_gen = rt.current_gen();
                    spawn_ensure_provider_models_fresh(
                        admin,
                        tx.clone(),
                        Arc::clone(&rt.models_fresh_in_flight),
                        Arc::clone(&rt.last_models_fresh_check),
                        Arc::clone(&rt.workspace_gen),
                        cur_gen,
                    );
                }
                super::commands_ops::dispatch_gui_auto_ota(&rt, tx);
            }
            Some((id, entry)) = probe_rx.recv() => {
                rt.remote_health.entry(id).or_insert(entry);
                rt.emit_workspace_state(tx);
            }
            _ = sleep_until_opt(monitor_due), if monitor_due.is_some() && rt.pending_monitor_task.is_none() => {
                monitor_due = None;
                if let Some(admin) = rt.active_admin().cloned() {
                    let now = Instant::now();
                    rt.last_monitor_at = Some(now);
                    let ws_gen = rt.current_gen();
                    let is_local = rt.active_workspace.is_local();
                    let trace_nodes = rt.trace_nodes_slice().to_vec();
                    let (tx_c, bg_tx, q_in, q_last, wgen) = (
                        tx.clone(),
                        rt.bg_tx.clone(),
                        Arc::clone(&rt.quota_in_flight),
                        Arc::clone(&rt.last_quota_fetch),
                        Arc::clone(&rt.workspace_gen),
                    );
                    rt.pending_monitor_task = Some(tokio::spawn(async move {
                        let ids = push_monitor_views(&admin, &trace_nodes, &tx_c).await;
                        if wgen.load(Ordering::Acquire) == ws_gen {
                            spawn_quota_refresh(admin, tx_c, q_in, q_last, (wgen, ws_gen), false, false, is_local);
                            let _ = bg_tx.send(BgWorkerMsg::MonitorFinished { ws_gen, active_inflight: ids });
                        }
                    }));
                }
            }
            req = commands.recv() => {
                let Some(cmd) = req else { break };
                if matches!(cmd, Command::RefreshLive) {
                    monitor_due = Some(Instant::now());
                    continue;
                }
                let prev_workspace = rt.active_workspace.clone();
                if Box::pin(dispatch_command(&mut rt, cmd, tx)).await == CommandFlow::Break {
                    break;
                }
                if rt.active_workspace != prev_workspace { active_inflight_ids.clear(); monitor_due = None; }
            }
            ev = async {
                match rt.stream.as_mut() {
                    Some(sse) => sse.next().await,
                    None => std::future::pending().await,
                }
            }, if has_stream => match ev {
                Some(Ok(e)) => match classify_sse_event(&e.event) {
                    SseAction::RequestPhase => {
                        if let Ok(flight) = zenpie_x::json::from_value::<zenpie_api::InFlightRequest>(e.data) {
                            if flight.phase.is_terminal() {
                                active_inflight_ids.remove(&flight.request_id);
                                // The phase event precedes the async observer ledger write.
                                let next = rt.last_monitor_at.map_or_else(Instant::now, |t| t + Duration::from_millis(1500));
                                monitor_due.get_or_insert(next.max(Instant::now() + Duration::from_millis(350)));
                            } else if !flight.request_id.trim().is_empty() {
                                active_inflight_ids.insert(flight.request_id.clone());
                            }
                            let _ = tx.send(Update::RequestPhaseEvent(flight));
                        }
                    }
                    SseAction::Monitor => {
                        // Keep the trailing notification even while a query is in flight.
                        let next = rt.last_monitor_at.map_or_else(Instant::now, |t| t + Duration::from_millis(1500));
                        monitor_due.get_or_insert(next);
                    }
                    SseAction::Ota => {
                        if let Ok(dto) =
                            zenpie_x::json::from_value::<zenpie_api::OtaSnapshotDto>(e.data)
                        {
                            let snap = crate::updater::ota_snapshot_from_dto(dto);
                            rt.last_gateway_ota = Some(snap.clone());
                            let _ = tx.send(Update::GatewayOta(snap));
                        }
                    }
                    SseAction::OtaApplying => {
                        let ver = e
                            .data
                            .get("version")
                            .and_then(zenpie_x::json::Value::as_str)
                            .unwrap_or_default()
                            .to_string();
                        let mut snap = rt.last_gateway_ota.clone().unwrap_or_default();
                        snap.state = zenpie_x::ota::UpdateState::Applying {
                            version: ver.clone(),
                        };
                        snap.topbar_hint = Some(if ver.is_empty() {
                            host_t(HostKey::SessionServiceRestarting).into()
                        } else {
                            host_f(HostKey::SessionServiceUpdatingTo, &[("version", &ver)])
                        });
                        rt.last_gateway_ota = Some(snap.clone());
                        let _ = tx.send(Update::GatewayOta(snap));
                        if rt.active_workspace.is_local() {
                            rt.local_connection = InstanceConnectionState::Connecting;
                            let _ = tx.send(Update::LocalServiceState {
                                state: InstanceConnectionState::Connecting,
                                version: rt.local_version.clone(),
                            });
                        }
                        let _ = tx.send(Update::Notice(
                            host_t(HostKey::SessionServiceRestartingReconnect).into(),
                        ));
                    }
                    SseAction::Peers => {
                        let ws_gen = rt.current_gen();
                        if rt.active_workspace.is_local() {
                            rt.refresh_local_peers().await;
                            let _ = tx.send(Update::Peers(rt.local_peers.clone()));
                            rt.emit_workspace_state(tx);
                            if let Some(admin) = rt.active_admin().cloned() {
                                spawn_refresh_detailed_models(
                                    admin.clone(),
                                    tx.clone(),
                                    Arc::clone(&rt.workspace_gen),
                                    ws_gen,
                                );
                                invalidate_quota_stamp(&rt.last_quota_fetch);
                                spawn_quota_refresh(
                                    admin,
                                    tx.clone(),
                                    Arc::clone(&rt.quota_in_flight),
                                    Arc::clone(&rt.last_quota_fetch),
                                    (Arc::clone(&rt.workspace_gen), ws_gen),
                                    false,
                                    false,
                                    true,
                                );
                            }
                        } else if let Some(admin) = rt.active_admin().cloned() {
                            spawn_refresh_detailed_models(
                                admin.clone(),
                                tx.clone(),
                                Arc::clone(&rt.workspace_gen),
                                ws_gen,
                            );
                            if let Ok(peers) = admin.peers().await {
                                let _ = tx.send(Update::Peers(peers));
                            }
                        }
                    }
                    SseAction::Logs => {
                        if let Some(admin) = rt.active_admin().cloned() {
                            if let Some(ids) = push_monitor_views(&admin, rt.trace_nodes_slice(), tx).await {
                                active_inflight_ids = ids;
                            }
                            let _ = tx.send(Update::GatewayLogFiles(load_gateway_log_files(&admin).await));
                        }
                    }
                    SseAction::Storage => {
                        if let Some(admin) = rt.active_admin()
                            && let Ok(stats) = admin.storage_stats().await
                        {
                            let _ = tx.send(Update::Storage(stats));
                        }
                    }
                    SseAction::Pipeline => {
                        if let Some(admin) = rt.active_admin()
                            && let Ok(pipeline) = admin.pipeline().await
                        {
                            let _ = tx.send(Update::Pipeline(pipeline));
                        }
                    }
                    SseAction::Full { refresh_traces } => {
                        if e.event == "hello" && rt.pending_switch_task.is_some() { continue; }
                        let applied_rev = rt.last_applied_revision.load(Ordering::Acquire);
                        if e.revision > 0 && e.revision <= applied_rev && (e.event == "hello" || !refresh_traces) {
                            continue;
                        }
                        let prev_traces = rt.pending_full_refresh.unwrap_or(false);
                        rt.pending_full_refresh = Some(refresh_traces || prev_traces);
                        rt.sse_debounce_at = Some(Instant::now() + Duration::from_millis(80));
                    }
                    SseAction::Ignore => {}
                },
                _ => {
                    rt.stream = None;
                    active_inflight_ids.clear();
                    rt.sse_reconnect_at = Some(Instant::now() + Duration::from_secs(2));
                    let _ = tx.send(Update::SseConnected(false));
                    if !local_intentionally_stopped
                        && let Some(admin) = rt.active_admin()
                        && !matches!(tokio::time::timeout(Duration::from_millis(800), admin.status()).await, Ok(Ok(_)))
                    {
                        rt.mark_active_disconnected();
                        let _ = tx.send(Update::ActiveConnectionLost);
                    }
                }
            }
        }
    }

    drain_pending_shutdown_commands(&rt.config_dir, &mut commands);
    Ok(())
}
