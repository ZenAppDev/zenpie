mod ota_bg;
mod startup;
mod switch;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::client::{
    AdminClient, ClientError, EventStream, build_http_client, build_ws_http_client,
};
pub(in crate::session) use switch::BgWorkerMsg;
use switch::{FullRefreshParams, SwitchJobParams, spawn_full_refresh, spawn_switch_bootstrap};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use zenpie_agent::LocalHost;
use zenpie_api::PeerInfo;
use zenpie_x::ota::UpdateState;

pub use ota_bg::OtaBgEvent;
use ota_bg::{
    handle_ota_bg_event, maybe_auto_apply_when_idle, next_idle_ota_deadline,
    spawn_background_ota_check,
};
use startup::drain_pending_shutdown_commands;
#[cfg(test)]
pub use startup::wait_startup_retry_backoff_with_opener;
pub use startup::{StartupBackoffOutcome, startup_retry_delay_secs, wait_startup_retry_backoff};

use super::agent_autosync::AutoResyncContext;
use super::commands::{CommandFlow, dispatch_command};
use super::plugin_sync::{
    ModelsFreshStamp, PluginSyncContext, push_plugins_local, spawn_catalog_sync,
    spawn_ensure_provider_models_fresh,
};
use super::quota_cache::{QuotaFetchStamp, spawn_quota_refresh};
use super::remote::{
    RemoteHealthEntry, build_workspace_summaries, resolve_reachable_inference_url,
    spawn_initial_managed_probes,
};
use super::views::{
    list_local_only_log_files, live_agent_rows, load_managed_nodes, load_workspace_log_files,
    ota_snapshot, push_global_rules, push_monitor_views, push_runtime_views,
    session_autostart_config, snapshot, spawn_external_skills_scan,
};
use super::{Command, InstanceConnectionState, SessionWakeSlot, Update, WorkspaceTarget};
use crate::autostart;
use crate::daemonctl::{DaemonCtl, DaemonOptions};
use crate::federation::{DesktopNodeRecord, FederationError};
use crate::matrix::Matrix;
use crate::plugins::PluginCenter;
use crate::prefs::DesktopPrefs;
use crate::updater::{DesktopUpdater, IdleAutoUpdateGuard, UpdatePreferences};

pub const PERIODIC_OTA_CHECK_INTERVAL: Duration = Duration::from_secs(60 * 60);

pub const PERIODIC_PLUGIN_SYNC_INTERVAL: Duration = Duration::from_secs(15 * 60);

pub fn should_run_periodic_ota_check(
    auto_disabled: bool,
    auto_check: bool,
    manual_check_in_flight: bool,
    state: &UpdateState,
) -> bool {
    !auto_disabled
        && auto_check
        && !manual_check_in_flight
        && !matches!(
            state,
            UpdateState::Checking | UpdateState::Downloading { .. } | UpdateState::Ready(_)
        )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SseAction {
    RequestPhase,
    Monitor,
    Logs,
    Storage,
    Pipeline,
    Peers,
    Full { refresh_traces: bool },
    Ignore,
}

pub fn classify_sse_event(event: &str) -> SseAction {
    match event {
        "request.phase" => SseAction::RequestPhase,
        "monitor.updated" => SseAction::Monitor,
        "logs.changed" => SseAction::Logs,
        "storage.changed" => SseAction::Storage,
        "observer.health_changed" => SseAction::Pipeline,
        "peer.state_changed" => SseAction::Peers,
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
        | "mcp.changed"
        | "skills.changed"
        | "skills.updated"
        | "agent_rules.updated"
        | "agent_policies.updated"
        | "plugin.settings_changed"
        | "plugin.state_changed"
        | "plugin.reloaded"
        | "plugin.catalog_updated"
        | "plugin.index_refreshed"
        | "plugin.updates_checked"
        | "plugin.updated"
        | "plugin.rolled_back"
        | "plugin.removed"
        | "plugin.sources_changed"
        | "plugin.exclusive_switched"
        | "peer.catalog_changed"
        | "pipeline.updated"
        | "protocol.updated"
        | "sync.status_changed" => SseAction::Full {
            refresh_traces: false,
        },
        _ => SseAction::Ignore,
    }
}

pub struct WorkspaceRuntime {
    pub dirs: zenpie_x::dirs::Dirs,
    pub config_dir: PathBuf,
    pub data_dir: PathBuf,
    pub cache_dir: PathBuf,
    pub daemon_path: PathBuf,
    pub autostart_cfg: zenpie_x::autostart::AutostartConfig,
    pub ctl: Option<DaemonCtl>,
    pub local_admin: AdminClient,
    pub remote_http: reqwest::Client,
    pub remote_ws_http: reqwest::Client,
    pub local_inference_url: String,
    pub local_daemon_stopped: bool,
    pub local_connection: InstanceConnectionState,
    pub local_version: Option<String>,
    pub local_peers: Vec<PeerInfo>,
    pub host: Arc<LocalHost>,
    pub active_workspace: WorkspaceTarget,
    pub admin: AdminClient,
    pub inference_url: String,
    pub matrix: Matrix,
    pub plugins: PluginCenter,
    pub managed_nodes: Vec<DesktopNodeRecord>,
    pub remote_health: BTreeMap<String, RemoteHealthEntry>,
    pub updater: Option<DesktopUpdater>,
    pub ota_bg_tx: UnboundedSender<OtaBgEvent>,
    pub idle_ota_guard: IdleAutoUpdateGuard,
    pub idle_ota_earliest_at: Option<tokio::time::Instant>,
    pub ui_busy: Arc<AtomicBool>,
    pub wake_slot: SessionWakeSlot,
    pub last_user_cmd_at: tokio::time::Instant,
    pub manual_check_in_flight: bool,
    pub pending_manual_download: bool,
    pub restarting_for_update: bool,
    pub closing_for_tray: bool,
    pub auto_update_plugins: Arc<AtomicBool>,
    pub plugin_batch_update_in_flight: Arc<AtomicBool>,
    pub quota_in_flight: Arc<AtomicU64>,
    pub last_quota_fetch: QuotaFetchStamp,
    pub models_fresh_in_flight: Arc<AtomicU64>,
    pub last_models_fresh_check: ModelsFreshStamp,
    pub agent_autosync_lock: Arc<tokio::sync::Mutex<()>>,
    pub workspace_gen: Arc<AtomicU64>,
    pub last_applied_revision: Arc<AtomicU64>,
    pub bg_tx: UnboundedSender<BgWorkerMsg>,
    pub pending_switch_task: Option<tokio::task::JoinHandle<()>>,
    pub pending_sse_connect:
        Option<tokio::task::JoinHandle<(u64, Result<EventStream, ClientError>)>>,
    pub pending_monitor_task: Option<tokio::task::JoinHandle<()>>,
    pub pending_full_refresh_task: Option<tokio::task::JoinHandle<()>>,
    pub sse_debounce_at: Option<tokio::time::Instant>,
    pub pending_full_refresh: Option<(bool, Option<String>)>,
    pub last_monitor_at: Option<tokio::time::Instant>,
    pub stream: Option<EventStream>,
    pub sse_reconnect_at: Option<tokio::time::Instant>,
}

impl WorkspaceRuntime {
    pub fn wake_ui(&self) {
        super::notify_wake_slot(&self.wake_slot);
    }

    pub fn active_local_host(&self) -> Option<&LocalHost> {
        if self.active_workspace.is_local() {
            Some(&self.host)
        } else {
            None
        }
    }

    pub fn active_local_host_arc(&self) -> Option<Arc<LocalHost>> {
        if self.active_workspace.is_local() {
            Some(Arc::clone(&self.host))
        } else {
            None
        }
    }

    pub fn ui_host_for_plugin(&self, plugin_id: &str) -> Option<Arc<LocalHost>> {
        if self.active_workspace.is_local() || plugin_id == "skills" {
            Some(Arc::clone(&self.host))
        } else {
            None
        }
    }

    pub fn active_local_logs_dir(&self) -> Option<&Path> {
        if self.active_workspace.is_local() {
            Some(&self.dirs.logs)
        } else {
            None
        }
    }

    pub fn make_sync_ctx(&self, tx: &UnboundedSender<Update>) -> PluginSyncContext {
        PluginSyncContext {
            plugins: self.plugins.clone(),
            admin: self.admin.clone(),
            local_host: self.active_local_host_arc(),
            matrix: self.matrix.clone(),
            config_dir: self.config_dir.clone(),
            data_dir: self.data_dir.clone(),
            tx: tx.clone(),
            auto_update_plugins: Arc::clone(&self.auto_update_plugins),
            batch_update_in_flight: Arc::clone(&self.plugin_batch_update_in_flight),
            autosync_ctx: self.make_auto_resync_ctx(tx),
        }
    }

    pub fn make_auto_resync_ctx(&self, tx: &UnboundedSender<Update>) -> Option<AutoResyncContext> {
        self.active_workspace.is_local().then(|| AutoResyncContext {
            admin: self.local_admin.clone(),
            host: Arc::clone(&self.host),
            config_dir: self.config_dir.clone(),
            data_dir: self.data_dir.clone(),
            inference_url: self.local_inference_url.clone(),
            lock: Arc::clone(&self.agent_autosync_lock),
            tx: tx.clone(),
        })
    }

    pub async fn refresh_local_health(&mut self) {
        if self.local_daemon_stopped {
            self.local_connection = InstanceConnectionState::Stopped;
            return;
        }
        match tokio::time::timeout(Duration::from_secs(2), self.local_admin.status()).await {
            Ok(Ok(st)) => {
                self.local_connection = InstanceConnectionState::from_safe_mode(st.safe_mode);
                self.local_version = Some(st.version);
            }
            _ => {
                self.local_connection = InstanceConnectionState::Disconnected;
            }
        }
    }

    pub async fn refresh_local_peers(&mut self) {
        if self.local_daemon_stopped {
            return;
        }
        if let Ok(peers) = self.local_admin.peers().await {
            self.local_peers = peers;
        }
    }

    pub fn emit_workspace_state(&self, tx: &UnboundedSender<Update>) {
        let servers =
            build_workspace_summaries(&self.managed_nodes, &self.local_peers, &self.remote_health);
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

    pub async fn switch_workspace(
        &mut self,
        target: WorkspaceTarget,
        announce: bool,
        tx: &UnboundedSender<Update>,
    ) -> Result<(), String> {
        let (next_admin, next_inf_url, next_host, remote_name) = match &target {
            WorkspaceTarget::Local => (
                self.local_admin.clone(),
                self.local_inference_url.clone(),
                Some(Arc::clone(&self.host)),
                None,
            ),
            WorkspaceTarget::Remote(id) => {
                let Some(record) = self.managed_nodes.iter().find(|r| r.id == *id).cloned() else {
                    return Err(FederationError::UnknownNode(id.clone()).to_string());
                };
                let (Some(admin_url), Some(admin_key)) =
                    (record.admin_url.clone(), record.admin_key.clone())
                else {
                    return Err(FederationError::ReadOnlyNode(record.name).to_string());
                };
                if admin_url.trim().is_empty() || admin_key.trim().is_empty() {
                    return Err(FederationError::ReadOnlyNode(record.name).to_string());
                }
                let (normalized_admin, _) =
                    crate::federation::derive_endpoints(&admin_url, None, None)
                        .map_err(|e| format!("服务器地址格式不正确：{e}"))?;
                let inf_url =
                    resolve_reachable_inference_url(&normalized_admin, &record.inference_url);
                let client = self.local_admin.with_http_clients(
                    &self.remote_http,
                    &self.remote_ws_http,
                    normalized_admin,
                    admin_key,
                );
                (client, inf_url, None, Some(record.name))
            }
        };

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
        let next_gen = self.workspace_gen.fetch_add(1, Ordering::AcqRel) + 1;
        self.last_applied_revision.store(0, Ordering::Release);
        self.sse_debounce_at = None;
        self.pending_full_refresh = None;
        self.last_monitor_at = None;
        self.stream = None;
        self.sse_reconnect_at = None;

        self.admin.disconnect_ws();
        self.active_workspace = target.clone();
        self.admin = next_admin.clone();
        self.inference_url = next_inf_url;
        self.matrix = Matrix::new(next_admin.clone(), next_host.clone());
        self.plugins = PluginCenter::new(
            next_admin.clone(),
            next_host,
            self.data_dir.clone(),
            self.cache_dir.clone(),
        );
        let _ = tx.send(Update::SseConnected(false));
        self.persist_workspace_scope();
        self.emit_workspace_state(tx);

        self.pending_switch_task = Some(spawn_switch_bootstrap(SwitchJobParams {
            target,
            remote_name,
            announce,
            ws_gen: next_gen,
            workspace_gen: Arc::clone(&self.workspace_gen),
            last_applied_revision: Arc::clone(&self.last_applied_revision),
            admin: next_admin,
            host: Arc::clone(&self.host),
            matrix: self.matrix.clone(),
            plugins: self.plugins.clone(),
            config_dir: self.config_dir.clone(),
            data_dir: self.data_dir.clone(),
            managed_nodes: self.managed_nodes.clone(),
            tx: tx.clone(),
            bg_tx: self.bg_tx.clone(),
            quota_in_flight: Arc::clone(&self.quota_in_flight),
            last_quota_fetch: Arc::clone(&self.last_quota_fetch),
            models_fresh_in_flight: Arc::clone(&self.models_fresh_in_flight),
            last_models_fresh_check: Arc::clone(&self.last_models_fresh_check),
        }));
        Ok(())
    }
}

pub async fn run(
    mut commands: UnboundedReceiver<Command>,
    tx: &UnboundedSender<Update>,
    ui_busy: Arc<AtomicBool>,
    wake_slot: SessionWakeSlot,
) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let autostart_cfg = session_autostart_config(&exe);
    let _ = tx.send(Update::Autostart(
        autostart::is_enabled(&autostart_cfg).unwrap_or(false),
    ));
    let fallback_logs_dir = zenpie_x::dirs::Dirs::resolve(None).ok().map(|d| d.logs);

    let daemon_path = exe.clone();
    let mut start_attempt: u32 = 0;
    let ctl = loop {
        match DaemonCtl::start(&DaemonOptions::new(daemon_path.clone())).await {
            Ok(c) => break c,
            Err(e) => {
                start_attempt = start_attempt.saturating_add(1);
                if start_attempt == 1
                    && let Some(dir) = fallback_logs_dir.as_deref()
                {
                    let d = dir.to_path_buf();
                    if let Ok(files) =
                        tokio::task::spawn_blocking(move || list_local_only_log_files(&d)).await
                    {
                        let _ = tx.send(Update::LogFiles(files));
                    }
                }
                let delay = Duration::from_secs(startup_retry_delay_secs(start_attempt));
                let _ = tx.send(Update::LocalServiceState {
                    state: InstanceConnectionState::Disconnected,
                    version: None,
                });
                if tx
                    .send(Update::Error(format!(
                        "本地服务暂未就绪，正在自动重试：{e}"
                    )))
                    .is_err()
                {
                    return Ok(());
                }
                if wait_startup_retry_backoff(
                    delay,
                    &mut commands,
                    tx,
                    &autostart_cfg,
                    fallback_logs_dir.as_deref(),
                )
                .await
                    == StartupBackoffOutcome::Exit
                {
                    return Ok(());
                }
            }
        }
    };
    let recovered_after_retry = start_attempt > 0;
    let dirs = ctl.dirs().clone();
    let _ = tx.send(Update::InstallInfo(
        crate::win_install::windows_install_info(&dirs),
    ));
    let _ = tx.send(Update::CliInstallInfo(crate::cli_install::inspect(&dirs)));
    let config_dir = dirs.config.clone();
    let data_dir = dirs.data.clone();
    let cache_dir = dirs.cache.clone();
    let local_inference_url = ctl.inference_url().to_string();
    let local_admin = ctl.admin().clone();

    let (loaded_prefs, quarantined) = DesktopPrefs::load(&config_dir);
    let initial_scope = WorkspaceTarget::from_scope_key(&loaded_prefs.last_scope);
    let _ = tx.send(Update::DesktopPrefs(loaded_prefs));
    if let Some(backup) = quarantined {
        let _ = tx.send(Update::Notice(format!(
            "desktop.json 已损坏并备份至 {}，已恢复默认布局",
            backup
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("backup")
        )));
    }

    let host =
        Arc::new(LocalHost::open_for_current_user_dirs(dirs.clone()).map_err(|e| e.to_string())?);
    host.refresh().await.map_err(|e| e.to_string())?;
    let matrix = Matrix::new(local_admin.clone(), Some(Arc::clone(&host)));
    let plugins = PluginCenter::new(
        local_admin.clone(),
        Some(Arc::clone(&host)),
        data_dir.clone(),
        cache_dir.clone(),
    );

    let managed_nodes = load_managed_nodes(data_dir.clone()).await;
    let initial_local_status = local_admin.status().await.ok();
    let initial_local_connection = initial_local_status
        .as_ref()
        .map_or(InstanceConnectionState::Running, |s| {
            InstanceConnectionState::from_safe_mode(s.safe_mode)
        });
    let initial_local_version = initial_local_status.map(|s| s.version);
    let local_peers = local_admin.peers().await.unwrap_or_default();

    let mut updater = DesktopUpdater::for_current_process_dirs(dirs.clone()).ok();
    let hydrated_ota = updater
        .as_mut()
        .is_some_and(DesktopUpdater::hydrate_from_shared_or_staged);
    if let Some(u) = &updater {
        let _ = tx.send(Update::Ota(ota_snapshot(u)));
    }
    let auto_update_plugins = Arc::new(AtomicBool::new(updater.as_ref().map_or_else(
        || UpdatePreferences::load_from_dirs(&dirs).auto_update_plugins,
        |u| u.prefs().auto_update_plugins,
    )));
    let (ota_bg_tx, mut ota_bg_rx) = unbounded_channel::<OtaBgEvent>();
    let (bg_tx, mut bg_rx) = unbounded_channel::<BgWorkerMsg>();
    let remote_http = build_http_client(None, true).unwrap_or_else(|_| local_admin.http.clone());
    let remote_ws_http =
        build_ws_http_client(true).unwrap_or_else(|_| local_admin.ws_http().clone());
    let workspace_gen = Arc::new(AtomicU64::new(1));
    let last_applied_revision = Arc::new(AtomicU64::new(0));

    let mut rt = WorkspaceRuntime {
        dirs: dirs.clone(),
        config_dir: config_dir.clone(),
        data_dir: data_dir.clone(),
        cache_dir,
        daemon_path,
        autostart_cfg,
        ctl: Some(ctl),
        local_admin: local_admin.clone(),
        remote_http,
        remote_ws_http,
        local_inference_url: local_inference_url.clone(),
        local_daemon_stopped: false,
        local_connection: initial_local_connection,
        local_version: initial_local_version,
        local_peers,
        host: Arc::clone(&host),
        active_workspace: WorkspaceTarget::Local,
        admin: local_admin,
        inference_url: local_inference_url,
        matrix,
        plugins,
        managed_nodes,
        remote_health: BTreeMap::new(),
        updater,
        ota_bg_tx: ota_bg_tx.clone(),
        idle_ota_guard: IdleAutoUpdateGuard::default(),
        idle_ota_earliest_at: None,
        ui_busy,
        wake_slot,
        last_user_cmd_at: tokio::time::Instant::now(),
        manual_check_in_flight: false,
        pending_manual_download: false,
        restarting_for_update: false,
        closing_for_tray: false,
        auto_update_plugins,
        plugin_batch_update_in_flight: Arc::new(AtomicBool::new(false)),
        quota_in_flight: Arc::new(AtomicU64::new(0)),
        last_quota_fetch: Arc::new(Mutex::new(None)),
        models_fresh_in_flight: Arc::new(AtomicU64::new(0)),
        last_models_fresh_check: Arc::new(Mutex::new(None)),
        agent_autosync_lock: Arc::new(tokio::sync::Mutex::new(())),
        workspace_gen,
        last_applied_revision,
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
    push_global_rules(&rt.config_dir, tx);
    crate::agent_labels::refresh_from_local_host_async(&rt.host).await;
    let _ = tx.send(Update::Agents(
        live_agent_rows(&rt.host, &rt.config_dir, &rt.data_dir).await,
    ));
    if let Ok(s) = snapshot(&rt.admin, Some(&rt.host), &rt.matrix).await {
        let _ = tx.send(s);
    }
    let _ = rt.admin.connect_ws().await;
    spawn_external_skills_scan(&rt.host, tx);
    push_plugins_local(&rt.plugins, false, tx).await;
    push_runtime_views(&rt.admin, Some(&rt.host), &rt.data_dir, tx).await;
    let init_gen = rt.current_gen();
    spawn_quota_refresh(
        rt.admin.clone(),
        tx.clone(),
        Arc::clone(&rt.quota_in_flight),
        Arc::clone(&rt.last_quota_fetch),
        (Arc::clone(&rt.workspace_gen), init_gen),
        false,
        false,
    );
    let _ = tx.send(Update::LogFiles(
        load_workspace_log_files(&rt.admin, Some(&rt.dirs.logs)).await,
    ));
    if recovered_after_retry {
        let _ = tx.send(Update::Notice("本地服务已就绪".into()));
    }

    if !initial_scope.is_local()
        && let Err(err) = rt.switch_workspace(initial_scope, false, tx).await
    {
        let _ = tx.send(Update::Notice(format!("{err}，已自动切回本机服务")));
    }

    let mut startup_deferred_at = Some(tokio::time::Instant::now() + Duration::from_millis(1500));
    let (probe_tx, mut probe_rx) = unbounded_channel::<(String, RemoteHealthEntry)>();
    if !rt.managed_nodes.is_empty() {
        spawn_initial_managed_probes(&rt.managed_nodes, &rt.local_admin, &probe_tx);
    }
    if !hydrated_ota
        && let Some(u) = &rt.updater
        && !DesktopUpdater::auto_disabled()
        && u.prefs().auto_check
    {
        spawn_background_ota_check(u, &dirs, &ota_bg_tx, Some(Duration::from_millis(1500)));
    }

    let mut ota_check_interval = tokio::time::interval(PERIODIC_OTA_CHECK_INTERVAL);
    ota_check_interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    ota_check_interval.tick().await;

    let mut plugin_sync_interval = tokio::time::interval(PERIODIC_PLUGIN_SYNC_INTERVAL);
    plugin_sync_interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    plugin_sync_interval.tick().await;

    let mut active_inflight_ids: BTreeSet<String> = BTreeSet::new();
    let _ = rt.host.cleanup_stale_staging_dirs();
    let mut last_local_plugins_rev = rt.host.local_plugins_rev();

    loop {
        let local_intentionally_stopped = rt.active_workspace.is_local() && rt.local_daemon_stopped;
        if !local_intentionally_stopped
            && rt.stream.is_none()
            && rt.pending_sse_connect.is_none()
            && rt
                .sse_reconnect_at
                .is_none_or(|at| tokio::time::Instant::now() >= at)
        {
            let ws_gen = rt.current_gen();
            let admin = rt.admin.clone();
            rt.pending_sse_connect = Some(tokio::spawn(async move {
                let res = match tokio::time::timeout(Duration::from_secs(5), admin.events()).await {
                    Ok(r) => r,
                    Err(_) => Err(ClientError::Http(
                        "连接实时事件流超时，正在自动重试…".into(),
                    )),
                };
                (ws_gen, res)
            }));
        }
        let reconnect_deadline = rt.sse_reconnect_at;
        let debounce_deadline = rt.sse_debounce_at;
        let has_stream = rt.stream.is_some();
        let has_sse_connect = rt.pending_sse_connect.is_some();
        let has_active_inflight = has_stream && !active_inflight_ids.is_empty();
        let idle_ota_deadline = next_idle_ota_deadline(&rt, has_active_inflight);
        tokio::select! {
            _ = tx.closed() => break,
            Some(bg_msg) = bg_rx.recv() => {
                match bg_msg {
                    BgWorkerMsg::BootstrapFinished {
                        ws_gen,
                        remote_id,
                        health,
                        revision,
                        active_inflight,
                        notice,
                        error,
                    } => {
                        if ws_gen == rt.current_gen() {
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
                                rt.local_connection = InstanceConnectionState::Running;
                                if let Some(v) = health.version {
                                    rt.local_version = Some(v);
                                }
                            }
                            rt.emit_workspace_state(tx);
                            if let Some(msg) = notice {
                                let _ = tx.send(Update::Notice(msg));
                            }
                            if let Some(err) = error {
                                let _ = tx.send(Update::Error(err));
                            }
                        }
                    }
                    BgWorkerMsg::ServersRefreshed {
                        managed,
                        local_peers,
                        local_conn,
                        local_version,
                        remote_health,
                    } => {
                        rt.managed_nodes = managed;
                        rt.local_peers = local_peers;
                        rt.local_connection = local_conn;
                        if local_version.is_some() {
                            rt.local_version = local_version;
                        }
                        rt.remote_health = remote_health;
                        rt.emit_workspace_state(tx);
                    }
                    BgWorkerMsg::MonitorFinished {
                        ws_gen,
                        active_inflight,
                    } => {
                        if ws_gen == rt.current_gen() {
                            rt.pending_monitor_task = None;
                            if let Some(ids) = active_inflight {
                                active_inflight_ids = ids;
                            }
                        }
                    }
                    BgWorkerMsg::FullRefreshFinished {
                        ws_gen,
                        managed_nodes,
                        local_peers,
                        error,
                    } => {
                        if ws_gen == rt.current_gen() {
                            rt.pending_full_refresh_task = None;
                            if let Some(nodes) = managed_nodes {
                                rt.managed_nodes = nodes;
                            }
                            if let Some(peers) = local_peers {
                                rt.local_peers = peers;
                            }
                            if rt.active_workspace.is_local() {
                                last_local_plugins_rev = rt.host.local_plugins_rev();
                                rt.emit_workspace_state(tx);
                            }
                            if let Some(err) = error
                                && tx.send(Update::Error(err)).is_err()
                            {
                                break;
                            }
                        }
                    }
                }
            }
            sse_res = async {
                match rt.pending_sse_connect.as_mut() {
                    Some(handle) => handle.await,
                    None => std::future::pending().await,
                }
            }, if has_sse_connect => {
                rt.pending_sse_connect = None;
                if let Ok((ws_gen, res)) = sse_res
                    && ws_gen == rt.current_gen()
                {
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
                            let admin = rt.admin.clone();
                            let wgen = Arc::clone(&rt.workspace_gen);
                            let tx_clone = tx.clone();
                            let bg_tx = rt.bg_tx.clone();
                            tokio::spawn(async move {
                                let mut ids = BTreeSet::new();
                                super::runtime_views::reconcile_inflight_snapshot(
                                    &admin, &mut ids, &tx_clone,
                                )
                                .await;
                                if wgen.load(Ordering::Acquire) == ws_gen {
                                    let _ = bg_tx.send(BgWorkerMsg::MonitorFinished {
                                        ws_gen,
                                        active_inflight: Some(ids),
                                    });
                                }
                            });
                        }
                        Err(e) => {
                            if rt.active_workspace.is_local() {
                                rt.local_connection = InstanceConnectionState::Disconnected;
                            } else if let Some(id) = rt.active_workspace.remote_id()
                                && let Some(h) = rt.remote_health.get_mut(id)
                            {
                                h.online = false;
                            }
                            let _ = tx.send(Update::SseConnected(false));
                            let _ = tx.send(Update::ActiveConnectionLost);
                            if tx.send(Update::Error(e.to_string())).is_err() {
                                break;
                            }
                            rt.sse_reconnect_at =
                                Some(tokio::time::Instant::now() + Duration::from_secs(2));
                        }
                    }
                }
            }
            _ = async {
                if let Some(at) = debounce_deadline {
                    tokio::time::sleep_until(at).await;
                } else {
                    std::future::pending::<()>().await;
                }
            }, if debounce_deadline.is_some() => {
                rt.sse_debounce_at = None;
                if let Some((refresh_traces, ev_name)) = rt.pending_full_refresh.take() {
                    if let Some(h) = rt.pending_full_refresh_task.take() {
                        h.abort();
                    }
                    let is_local = rt.active_workspace.is_local();
                    if is_local {
                        super::commands_sync::reload_local_prefs(&mut rt, tx);
                    }
                    let autosync_ctx = rt.make_auto_resync_ctx(tx);
                    rt.pending_full_refresh_task = Some(spawn_full_refresh(FullRefreshParams {
                        ws_gen: rt.current_gen(),
                        workspace_gen: Arc::clone(&rt.workspace_gen),
                        is_local,
                        refresh_traces,
                        ev_name,
                        admin: rt.admin.clone(),
                        local_admin: rt.local_admin.clone(),
                        host: Arc::clone(&rt.host),
                        matrix: rt.matrix.clone(),
                        plugins: rt.plugins.clone(),
                        config_dir: rt.config_dir.clone(),
                        data_dir: rt.data_dir.clone(),
                        managed_nodes: rt.managed_nodes.clone(),
                        autosync_ctx,
                        tx: tx.clone(),
                        bg_tx: rt.bg_tx.clone(),
                    }));
                }
            }
            _ = async {
                if let Some(at) = idle_ota_deadline {
                    tokio::time::sleep_until(at).await;
                } else {
                    std::future::pending::<()>().await;
                }
            }, if idle_ota_deadline.is_some() => {
                if maybe_auto_apply_when_idle(&mut rt, tx).await {
                    break;
                }
            }
            _ = async {
                if let Some(at) = reconnect_deadline {
                    tokio::time::sleep_until(at).await;
                } else {
                    std::future::pending::<()>().await;
                }
            }, if !has_stream && !has_sse_connect => {}
            _ = async {
                if let Some(at) = startup_deferred_at {
                    tokio::time::sleep_until(at).await;
                } else {
                    std::future::pending::<()>().await;
                }
            }, if startup_deferred_at.is_some() => {
                startup_deferred_at = None;
                if !local_intentionally_stopped {
                    spawn_catalog_sync(rt.make_sync_ctx(tx), false, false);
                    let cur_gen = rt.current_gen();
                    spawn_ensure_provider_models_fresh(
                        rt.admin.clone(),
                        tx.clone(),
                        Arc::clone(&rt.models_fresh_in_flight),
                        Arc::clone(&rt.last_models_fresh_check),
                        Arc::clone(&rt.workspace_gen),
                        cur_gen,
                    );
                }
            }
            Some((id, entry)) = probe_rx.recv() => {
                rt.remote_health.entry(id).or_insert(entry);
                rt.emit_workspace_state(tx);
            }
            _ = ota_check_interval.tick() => {
                if let Some(u) = &rt.updater
                    && should_run_periodic_ota_check(
                        DesktopUpdater::auto_disabled(),
                        u.prefs().auto_check,
                        rt.manual_check_in_flight,
                        u.state(),
                    )
                {
                    spawn_background_ota_check(u, &rt.dirs, &rt.ota_bg_tx, None);
                }
            }
            _ = plugin_sync_interval.tick(), if !local_intentionally_stopped => {
                if rt.active_workspace.is_local() {
                    let rev = rt.host.local_plugins_rev();
                    if rev != last_local_plugins_rev {
                        last_local_plugins_rev = rev;
                        let _ = rt.host.refresh().await;
                        push_plugins_local(&rt.plugins, false, tx).await;
                    }
                }
                spawn_catalog_sync(rt.make_sync_ctx(tx), false, false);
            }
            Some(bg) = ota_bg_rx.recv() => {
                handle_ota_bg_event(&mut rt, bg, tx);
            }
            req = commands.recv() => {
                let Some(cmd) = req else { break };
                rt.last_user_cmd_at = tokio::time::Instant::now();
                let prev_workspace = rt.active_workspace.clone();
                if Box::pin(dispatch_command(&mut rt, cmd, tx)).await == CommandFlow::Break {
                    break;
                }
                if rt.active_workspace != prev_workspace {
                    active_inflight_ids.clear();
                }
                if rt.active_workspace.is_local() {
                    last_local_plugins_rev = rt.host.local_plugins_rev();
                }
            }
            ev = async {
                match rt.stream.as_mut() {
                    Some(sse) => sse.next().await,
                    None => std::future::pending().await,
                }
            }, if has_stream => match ev {
                Some(Ok(e)) => match classify_sse_event(&e.event) {
                    SseAction::RequestPhase => {
                        if let Ok(flight) =
                            zenpie_x::json::from_value::<zenpie_api::InFlightRequest>(e.data)
                        {
                            if flight.phase.is_terminal() {
                                active_inflight_ids.remove(&flight.request_id);
                            } else if !flight.request_id.trim().is_empty() {
                                active_inflight_ids.insert(flight.request_id.clone());
                            }
                            let _ = tx.send(Update::RequestPhaseEvent(flight));
                        }
                    }
                    SseAction::Monitor => {
                        let now = tokio::time::Instant::now();
                        let throttled = rt
                            .last_monitor_at
                            .is_some_and(|t| now.saturating_duration_since(t) < Duration::from_millis(1500));
                        if !throttled && rt.pending_monitor_task.is_none() {
                            rt.last_monitor_at = Some(now);
                            let ws_gen = rt.current_gen();
                            let admin = rt.admin.clone();
                            let active_host = rt.active_local_host_arc();
                            let trace_nodes: Vec<DesktopNodeRecord> = if rt.active_workspace.is_local() {
                                rt.managed_nodes.clone()
                            } else {
                                Vec::new()
                            };
                            let tx_clone = tx.clone();
                            let bg_tx = rt.bg_tx.clone();
                            let quota_in_flight = Arc::clone(&rt.quota_in_flight);
                            let last_quota_fetch = Arc::clone(&rt.last_quota_fetch);
                            let wgen = Arc::clone(&rt.workspace_gen);
                            rt.pending_monitor_task = Some(tokio::spawn(async move {
                                let ids = push_monitor_views(
                                    &admin,
                                    active_host.as_deref(),
                                    &trace_nodes,
                                    &tx_clone,
                                )
                                .await;
                                if wgen.load(Ordering::Acquire) == ws_gen {
                                    spawn_quota_refresh(
                                        admin,
                                        tx_clone,
                                        quota_in_flight,
                                        last_quota_fetch,
                                        (wgen, ws_gen),
                                        false,
                                        false,
                                    );
                                    let _ = bg_tx.send(BgWorkerMsg::MonitorFinished {
                                        ws_gen,
                                        active_inflight: ids,
                                    });
                                }
                            }));
                        }
                    }
                    SseAction::Peers => {
                        if rt.active_workspace.is_local() {
                            rt.refresh_local_peers().await;
                            let _ = tx.send(Update::Peers(rt.local_peers.clone()));
                            rt.emit_workspace_state(tx);
                        } else if let Ok(peers) = rt.admin.peers().await {
                            let _ = tx.send(Update::Peers(peers));
                        }
                    }
                    SseAction::Logs => {
                        let trace_nodes: &[DesktopNodeRecord] = if rt.active_workspace.is_local() {
                            &rt.managed_nodes
                        } else {
                            &[]
                        };
                        if let Some(ids) = push_monitor_views(
                            &rt.admin,
                            rt.active_local_host(),
                            trace_nodes,
                            tx,
                        )
                        .await
                        {
                            active_inflight_ids = ids;
                        }
                        let files = load_workspace_log_files(
                            &rt.admin,
                            rt.active_local_logs_dir(),
                        )
                        .await;
                        let _ = tx.send(Update::LogFiles(files));
                    }
                    SseAction::Storage => {
                        if let Ok(stats) = rt.admin.storage_stats().await {
                            let _ = tx.send(Update::Storage(stats));
                        }
                    }
                    SseAction::Pipeline => {
                        if let Ok(pipeline) = rt.admin.pipeline().await {
                            let _ = tx.send(Update::Pipeline(pipeline));
                        }
                    }
                    SseAction::Full { refresh_traces } => {
                        if e.event == "hello" && rt.pending_switch_task.is_some() {
                            continue;
                        }
                        let applied_rev = rt.last_applied_revision.load(Ordering::Acquire);
                        if e.event == "hello" && e.revision > 0 && e.revision <= applied_rev {
                            continue;
                        }
                        if e.revision > 0 && e.revision <= applied_rev && !refresh_traces {
                            continue;
                        }
                        let prev_traces = rt.pending_full_refresh.as_ref().is_some_and(|p| p.0);
                        rt.pending_full_refresh = Some((
                            refresh_traces || prev_traces,
                            Some(e.event.clone()),
                        ));
                        rt.sse_debounce_at =
                            Some(tokio::time::Instant::now() + Duration::from_millis(80));
                    }
                    SseAction::Ignore => {}
                },
                _ => {
                    rt.stream = None;
                    active_inflight_ids.clear();
                    rt.sse_reconnect_at = Some(tokio::time::Instant::now() + Duration::from_secs(2));
                    let _ = tx.send(Update::SseConnected(false));
                    if !(rt.active_workspace.is_local() && rt.local_daemon_stopped)
                        && !matches!(
                            tokio::time::timeout(Duration::from_millis(800), rt.admin.status())
                                .await,
                            Ok(Ok(_))
                        )
                    {
                        if rt.active_workspace.is_local() {
                            rt.local_connection = InstanceConnectionState::Disconnected;
                        } else if let Some(id) = rt.active_workspace.remote_id()
                            && let Some(h) = rt.remote_health.get_mut(id)
                        {
                            h.online = false;
                        }
                        let _ = tx.send(Update::ActiveConnectionLost);
                    }
                }
            }
        }
    }

    drain_pending_shutdown_commands(&rt.config_dir, &mut rt.closing_for_tray, &mut commands);
    Ok(())
}
