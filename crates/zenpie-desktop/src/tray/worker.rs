//! Lightweight background tray live sync worker: gateway SSE subscription, command dispatch,
//! quota pulls, pause/resume toggle, per-agent context cap persistence, and graceful quit.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crate::client::AdminClient;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use zenpie_agent::LocalHost;
use zenpie_x::dirs::Dirs;

use crate::daemonctl::{DaemonCtl, DaemonOptions};
use crate::tray_memory::{
    TrayRefreshThrottle, TraySyncMode, collect_allocator_memory, should_process_tray_sse_event,
};
use crate::updater::{
    DEFAULT_IDLE_AUTO_UPDATE_SECS, DesktopUpdater, IdleAutoUpdateGuard, UpdatePreferences,
};

use super::updates::TRAY_PERIODIC_OTA_CHECK_INTERVAL;

use super::snapshot::{
    LocalAgentDiskStamp, apply_inflight_phase_event, build_agent_items_with_traffic,
    build_quota_items, capture_agent_disk_stamp, find_daemon_binary, open_local_host_refreshed,
    probe_local_admin, pull_live_snapshot, stop_local_daemon_ipc,
};
use crate::agent_sync::{
    AgentOwnershipMode, load_agent_sync_policies, plan_agent_sync_unattended,
    prune_agent_keys_for_plugin,
};
use crate::federation::compact_host_port;

use super::{
    QuitScope, TrayStore, format_endpoint_url, format_tray_context_cap, should_refresh_tray_quotas,
};

/// Commands accepted by the background tray sync worker.
#[derive(Debug)]
pub(super) enum SyncCommand {
    RefreshAll,
    RefreshQuotas {
        force: bool,
    },
    ToggleGateway,
    UpdateNow,
    SetAgentContextCap {
        agent_id: String,
        cap: Option<u64>,
    },
    SetIdle(bool),
    GracefulShutdown {
        scope: QuitScope,
        reply: std::sync::mpsc::SyncSender<()>,
    },
}

/// Control handle for the lightweight background tray sync worker.
pub struct TraySyncHandle {
    tx: UnboundedSender<SyncCommand>,
    idle_flag: Arc<AtomicBool>,
}

impl std::fmt::Debug for TraySyncHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TraySyncHandle").finish_non_exhaustive()
    }
}

impl TraySyncHandle {
    /// Request an immediate lightweight refresh of gateway status, agents, and usage.
    pub fn refresh_all(&self) {
        let _ = self.tx.send(SyncCommand::RefreshAll);
    }

    /// Ensure provider quotas are loaded from the 60-second cache (fetches only if empty/expired).
    pub fn ensure_quotas_cached(&self) {
        let _ = self.tx.send(SyncCommand::RefreshQuotas { force: false });
    }

    /// Request an explicit manual provider quota refresh, bypassing the 60-second client cache.
    pub fn refresh_quotas(&self) {
        let _ = self.tx.send(SyncCommand::RefreshQuotas { force: true });
    }

    /// Pause a running local gateway or start a paused one.
    pub fn toggle_gateway(&self) {
        let _ = self.tx.send(SyncCommand::ToggleGateway);
    }

    /// Trigger a direct check -> download -> verify -> apply & relaunch update flow (or safe
    /// ADR-0013 plugin updates when the app itself is already up to date).
    pub fn update_now(&self) {
        let _ = self.tx.send(SyncCommand::UpdateNow);
    }

    /// Persist a per-agent context window cap (`None` = follow global policy) via gateway admin API.
    pub fn set_agent_context_cap(&self, agent_id: String, cap: Option<u64>) {
        let _ = self
            .tx
            .send(SyncCommand::SetAgentContextCap { agent_id, cap });
    }

    /// Notify the sync worker whether the desktop app has entered or exited pure tray-idle mode
    /// (zero windows open). In idle mode SSE pulls are throttled to minimize background wakeups.
    pub fn set_idle(&self, idle: bool) {
        self.idle_flag.store(idle, Ordering::Release);
        let _ = self.tx.send(SyncCommand::SetIdle(idle));
    }

    /// Gracefully finish the sync worker for app quit according to [`QuitScope`].
    ///
    /// - [`QuitScope::UiOnly`]: detaches immediately without stopping `zenpie`.
    /// - [`QuitScope::All`]: stops local `zenpie` (spawned or attached) cleanly before returning.
    /// - [`QuitScope::OwnedOnly`]: stops `zenpie` only if desktop spawned it.
    pub fn shutdown_for_quit(&self, scope: QuitScope, timeout: Duration) {
        let (reply_tx, reply_rx) = std::sync::mpsc::sync_channel(1);
        if self
            .tx
            .send(SyncCommand::GracefulShutdown {
                scope,
                reply: reply_tx,
            })
            .is_err()
        {
            return;
        }
        let _ = reply_rx.recv_timeout(timeout);
    }
}

/// Spawn the background tray sync worker with an explicit `on_quit_for_update` callback fired once
/// a direct tray update has drained local `zenpie` and armed a single `--relaunch` replacer.
pub fn spawn_tray_sync_worker_with_callbacks(
    store: TrayStore,
    dirs: Dirs,
    daemon_preexisting: bool,
    start_idle: bool,
    ensure_daemon_on_start: bool,
    on_changed: Arc<dyn Fn() + Send + Sync>,
    on_quit_for_update: Option<Arc<dyn Fn() + Send + Sync>>,
) -> TraySyncHandle {
    let (tx, mut rx) = unbounded_channel::<SyncCommand>();
    let idle_flag = Arc::new(AtomicBool::new(start_idle));
    let worker_idle_flag = Arc::clone(&idle_flag);
    let _ = std::thread::Builder::new()
        .name("zenpie-tray-sync".into())
        .stack_size(8 * 1024 * 1024)
        .spawn(move || {
            let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            else {
                return;
            };
            rt.block_on(async move {
                let mut worker = SyncWorker::new(
                    store,
                    dirs,
                    daemon_preexisting,
                    start_idle,
                    on_changed,
                    on_quit_for_update,
                )
                .with_idle_flag(worker_idle_flag);
                worker
                    .initialize(ensure_daemon_on_start, daemon_preexisting)
                    .await;
                worker.run(&mut rx).await;
            });
            collect_allocator_memory();
        });
    TraySyncHandle { tx, idle_flag }
}

/// Cohesive runtime state of the background tray sync loop.
pub(super) struct SyncWorker {
    pub(super) store: TrayStore,
    pub(super) dirs: Dirs,
    pub(super) on_changed: Arc<dyn Fn() + Send + Sync>,
    pub(super) on_quit_for_update: Option<Arc<dyn Fn() + Send + Sync>>,
    pub(super) host: Option<Arc<LocalHost>>,
    pub(super) host_stamp: LocalAgentDiskStamp,
    pub(super) updater: Option<DesktopUpdater>,
    pub(super) idle_ota_guard: IdleAutoUpdateGuard,
    pub(super) idle_ota_earliest_at: Option<tokio::time::Instant>,
    pub(super) cached_update_prefs: Option<UpdatePreferences>,
    pub(super) admin: Option<(AdminClient, String)>,
    pub(super) stream: Option<crate::client::EventStream>,
    pub(super) owned_daemon: bool,
    pub(super) user_paused: bool,
    pub(super) throttle: TrayRefreshThrottle,
    pub(super) idle_flag: Option<Arc<AtomicBool>>,
    pub(super) quotas_fetched_at: Option<Instant>,
}

impl SyncWorker {
    pub(super) fn new(
        store: TrayStore,
        dirs: Dirs,
        daemon_preexisting: bool,
        start_idle: bool,
        on_changed: Arc<dyn Fn() + Send + Sync>,
        on_quit_for_update: Option<Arc<dyn Fn() + Send + Sync>>,
    ) -> Self {
        let initial_mode = if start_idle {
            TraySyncMode::Idle
        } else {
            TraySyncMode::Active
        };
        let cached_update_prefs = Some(UpdatePreferences::load_from_dirs(&dirs));
        Self {
            store,
            dirs,
            on_changed,
            on_quit_for_update,
            host: None,
            host_stamp: LocalAgentDiskStamp::default(),
            updater: None,
            idle_ota_guard: IdleAutoUpdateGuard::default(),
            idle_ota_earliest_at: None,
            cached_update_prefs,
            admin: None,
            stream: None,
            owned_daemon: !daemon_preexisting,
            user_paused: false,
            throttle: TrayRefreshThrottle::new(initial_mode),
            idle_flag: None,
            quotas_fetched_at: None,
        }
    }

    pub(super) fn with_idle_flag(mut self, idle_flag: Arc<AtomicBool>) -> Self {
        self.idle_flag = Some(idle_flag);
        self
    }

    pub(super) fn is_idle(&self) -> bool {
        self.throttle.mode() == TraySyncMode::Idle
            && self
                .idle_flag
                .as_ref()
                .is_none_or(|flag| flag.load(Ordering::Acquire))
    }

    fn publish_offline_agents(&self) {
        let empty = std::collections::BTreeMap::new();
        let agents = build_agent_items_with_traffic(
            self.host.as_deref(),
            &self.dirs,
            None,
            None,
            &empty,
            true,
        );
        self.store.update(|snap| {
            snap.summary.gateway_running = false;
            snap.summary.active_agents = agents.len();
            snap.agents = agents;
        });
        (self.on_changed)();
    }

    /// Ensure `self.host` is open and reflects any main-window changes to `agent-active.json`,
    /// `agent-trust-ledger.toml`, `state/agent-sync-state.json`, or `<data>/plugins`.
    pub(super) async fn ensure_fresh_host(&mut self, force_refresh: bool) {
        let next_stamp = capture_agent_disk_stamp(&self.dirs);
        if self.host.is_none() || next_stamp.state_files != self.host_stamp.state_files {
            self.host = open_local_host_refreshed(&self.dirs).await;
            self.host_stamp = capture_agent_disk_stamp(&self.dirs);
            return;
        }
        if force_refresh || next_stamp.plugins_dir != self.host_stamp.plugins_dir {
            if let Some(h) = self.host.as_ref() {
                let _ = h.refresh().await;
            }
            self.host_stamp = capture_agent_disk_stamp(&self.dirs);
        } else if self.store.read(|s| s.agents.is_empty())
            && let Some(h) = self.host.as_ref()
        {
            let _ = h.redetect_agents();
        }
    }

    fn is_agent_or_plugin_sse_event(event: &str) -> bool {
        let trimmed = event.trim();
        trimmed.starts_with("plugin.")
            || matches!(
                trimmed,
                "config.changed"
                    | "skills.changed"
                    | "sync.status_changed"
                    | "models.policy_updated"
            )
    }

    async fn initialize(&mut self, ensure_daemon_on_start: bool, daemon_preexisting: bool) {
        self.host = open_local_host_refreshed(&self.dirs).await;
        self.host_stamp = capture_agent_disk_stamp(&self.dirs);

        // Initial lightweight cached update check: preserve `DesktopUpdater` only when an update is
        // actually available or staged so `UpdateNow` reuses the discovered `ReleaseOffer` directly
        // without re-checking, while keeping zero idle HTTP client pinned when already up to date.
        if !DesktopUpdater::auto_disabled()
            && let Ok(mut u) = DesktopUpdater::for_current_process_dirs(self.dirs.clone())
        {
            if u.hydrate_from_shared_or_staged() {
                let state = u.state().clone();
                self.record_initial_update_state(u, state);
            } else if u.prefs().auto_check {
                let state = u.check_cached(false).await.clone();
                self.record_initial_update_state(u, state);
            }
        }

        // When booted directly into headless tray mode (`--minimized`), no main-window `session`
        // worker is spawned yet, so start local `zenpie` here to preserve autostart semantics.
        if ensure_daemon_on_start && !daemon_preexisting {
            if let Some(conn) = probe_local_admin(&self.dirs).await {
                self.admin = Some(conn);
                self.owned_daemon = false;
            } else if let Some(bin) = find_daemon_binary(&self.dirs)
                && let Ok(ctl) = DaemonCtl::start(&DaemonOptions::new(bin)).await
            {
                self.owned_daemon = !ctl.attached();
                self.admin = Some((ctl.admin().clone(), compact_host_port(ctl.inference_url())));
            }
        }

        // Perform one initial snapshot pull while `host` is populated so agent count & summary are
        // immediately accurate; keep `LocalHost` warm across tray-idle so opening the tray popover
        // never drops detected AI tools or incurs a cold wasmi rebuild.
        if self.admin.is_none() && !self.user_paused {
            self.admin = probe_local_admin(&self.dirs).await;
        }
        if let Some((client, addr)) = &self.admin {
            let ok = pull_live_snapshot(
                client,
                addr,
                &self.dirs,
                self.host.as_deref(),
                &self.store,
                self.on_changed.as_ref(),
                false,
            )
            .await;
            self.throttle.mark_pulled(Instant::now());
            if !ok {
                self.admin = None;
            }
        } else {
            self.publish_offline_agents();
        }
        if self.is_idle() {
            collect_allocator_memory();
        }
    }

    async fn pull_throttled_event_snapshot(&mut self, force_host_refresh: bool) {
        let lightweight = self.is_idle();
        if !lightweight || self.host.is_none() || force_host_refresh {
            self.ensure_fresh_host(force_host_refresh).await;
        }
        if let Some((client, addr)) = &self.admin {
            let ok = pull_live_snapshot(
                client,
                addr,
                &self.dirs,
                self.host.as_deref(),
                &self.store,
                self.on_changed.as_ref(),
                lightweight,
            )
            .await;
            self.throttle.mark_pulled(Instant::now());
            if !ok {
                self.admin = None;
                self.stream = None;
            } else if lightweight {
                collect_allocator_memory();
            }
        } else {
            self.throttle.mark_pulled(Instant::now());
        }
    }

    async fn run(&mut self, rx: &mut UnboundedReceiver<SyncCommand>) {
        let mut reconnect_delay = Duration::from_millis(600);
        let mut ota_check_interval = tokio::time::interval(TRAY_PERIODIC_OTA_CHECK_INTERVAL);
        ota_check_interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        ota_check_interval.tick().await;
        loop {
            if self.admin.is_none() && !self.user_paused {
                let lightweight = self.is_idle();
                if !lightweight || self.host.is_none() {
                    self.ensure_fresh_host(false).await;
                }
                if let Some(conn) = probe_local_admin(&self.dirs).await {
                    if pull_live_snapshot(
                        &conn.0,
                        &conn.1,
                        &self.dirs,
                        self.host.as_deref(),
                        &self.store,
                        self.on_changed.as_ref(),
                        lightweight,
                    )
                    .await
                    {
                        self.admin = Some(conn);
                        reconnect_delay = Duration::from_millis(600);
                        self.throttle.mark_pulled(Instant::now());
                    }
                } else if self.host.is_some() {
                    // Still show locally installed agents even before gateway finishes booting.
                    self.publish_offline_agents();
                }
            }

            if let Some((client, _)) = &self.admin
                && self.stream.is_none()
                && let Ok(s) = client.events().await
            {
                self.stream = Some(s);
            }

            if self.stream.is_some() {
                let deferred_wait = self.throttle.next_deferred_delay(Instant::now());
                let tray_idle = self.is_idle();
                let idle_ota_deadline = self.next_idle_ota_deadline();
                enum Wake {
                    Command(Option<SyncCommand>),
                    Deferred,
                    OtaPeriodicCheck,
                    OtaIdleApply,
                    Sse(Option<Result<zenpie_api::Event, crate::client::ClientError>>),
                }
                let Some(wake) = (if let Some(sse) = self.stream.as_mut() {
                    Some(tokio::select! {
                        cmd = rx.recv() => Wake::Command(cmd),
                        () = async {
                            if let Some(delay) = deferred_wait {
                                tokio::time::sleep(delay).await;
                            }
                        }, if deferred_wait.is_some() => Wake::Deferred,
                        _ = ota_check_interval.tick(), if tray_idle => Wake::OtaPeriodicCheck,
                        () = async {
                            if let Some(at) = idle_ota_deadline {
                                tokio::time::sleep_until(at).await;
                            } else {
                                std::future::pending::<()>().await;
                            }
                        }, if idle_ota_deadline.is_some() => Wake::OtaIdleApply,
                        ev = sse.next() => Wake::Sse(ev),
                    })
                } else {
                    None
                }) else {
                    continue;
                };
                match wake {
                    Wake::Command(Some(cmd)) => {
                        if self.handle_command(cmd).await {
                            break;
                        }
                    }
                    Wake::Command(None) => break,
                    Wake::Deferred => {
                        self.pull_throttled_event_snapshot(false).await;
                    }
                    Wake::OtaPeriodicCheck => {
                        self.handle_periodic_ota_check().await;
                    }
                    Wake::OtaIdleApply => {
                        self.handle_idle_auto_apply().await;
                    }
                    Wake::Sse(Some(Ok(event))) => {
                        let mut force_host_refresh = false;
                        if event.event.trim() == "request.phase" {
                            if let Ok(req) =
                                serde_json::from_value::<zenpie_api::InFlightRequest>(event.data)
                            {
                                let terminal = req.phase.is_terminal();
                                self.idle_ota_earliest_at = Some(
                                    tokio::time::Instant::now()
                                        + Duration::from_secs(DEFAULT_IDLE_AUTO_UPDATE_SECS),
                                );
                                if apply_inflight_phase_event(&self.store, req) {
                                    (self.on_changed)();
                                }
                                if !terminal {
                                    continue;
                                }
                            } else {
                                continue;
                            }
                        } else if !should_process_tray_sse_event(&event.event) {
                            continue;
                        } else {
                            if event.event.trim() == "config.changed" {
                                let _ = self.refresh_cached_update_prefs();
                            }
                            force_host_refresh = Self::is_agent_or_plugin_sse_event(&event.event);
                        }
                        let now = Instant::now();
                        if !force_host_refresh && !self.throttle.should_pull_for_sse(now) {
                            self.throttle.mark_deferred();
                            continue;
                        }
                        self.pull_throttled_event_snapshot(force_host_refresh).await;
                    }
                    Wake::Sse(_) => {
                        self.stream = None;
                        let lightweight = self.is_idle();
                        if !lightweight || self.host.is_none() {
                            self.ensure_fresh_host(false).await;
                        }
                        if let Some((client, addr)) = &self.admin {
                            if !pull_live_snapshot(
                                client,
                                addr,
                                &self.dirs,
                                self.host.as_deref(),
                                &self.store,
                                self.on_changed.as_ref(),
                                lightweight,
                            )
                            .await
                            {
                                self.admin = None;
                            }
                            self.throttle.mark_pulled(Instant::now());
                        }
                    }
                }
            } else {
                let tray_idle = self.is_idle();
                let idle_ota_deadline = self.next_idle_ota_deadline();
                let allow_reconnect = !self.user_paused;
                tokio::select! {
                    cmd = rx.recv() => {
                        let Some(cmd) = cmd else { break };
                        if self.handle_command(cmd).await {
                            break;
                        }
                    }
                    _ = ota_check_interval.tick(), if tray_idle => {
                        self.handle_periodic_ota_check().await;
                    }
                    () = async {
                        if let Some(at) = idle_ota_deadline {
                            tokio::time::sleep_until(at).await;
                        } else {
                            std::future::pending::<()>().await;
                        }
                    }, if idle_ota_deadline.is_some() => {
                        self.handle_idle_auto_apply().await;
                    }
                    () = tokio::time::sleep(reconnect_delay), if allow_reconnect => {
                        reconnect_delay = (reconnect_delay * 2).min(Duration::from_secs(5));
                    }
                }
            }
        }
    }

    pub(super) async fn handle_command(&mut self, cmd: SyncCommand) -> bool {
        match cmd {
            SyncCommand::SetIdle(idle) => {
                if idle {
                    self.throttle.set_mode(TraySyncMode::Idle);
                    let _ = self.refresh_cached_update_prefs();
                    let now = tokio::time::Instant::now();
                    if self.idle_ota_earliest_at.is_some_and(|at| at <= now) {
                        self.idle_ota_earliest_at = None;
                    }
                    // Keep `LocalHost` warm across tray-idle so opening the tray popup never has to
                    // cold-rebuild the wasmi engine and re-scan local plugins from disk; only throttle
                    // background SSE pulls.
                    collect_allocator_memory();
                } else {
                    let was_idle = self.is_idle();
                    let host_was_missing = self.host.is_none();
                    self.throttle.set_mode(TraySyncMode::Active);
                    self.ensure_fresh_host(false).await;
                    if was_idle || host_was_missing || self.store.read(|s| s.agents.is_empty()) {
                        if self.admin.is_none() && !self.user_paused {
                            self.admin = probe_local_admin(&self.dirs).await;
                        }
                        if let Some((client, addr)) = self.admin.as_ref() {
                            let ok = pull_live_snapshot(
                                client,
                                addr,
                                &self.dirs,
                                self.host.as_deref(),
                                &self.store,
                                self.on_changed.as_ref(),
                                false,
                            )
                            .await;
                            self.throttle.mark_pulled(Instant::now());
                            if !ok {
                                self.admin = None;
                                self.stream = None;
                            }
                        } else if !self.user_paused {
                            self.publish_offline_agents();
                        }
                    }
                }
                false
            }
            SyncCommand::RefreshAll => {
                self.ensure_fresh_host(true).await;
                if self.admin.is_none() {
                    self.admin = probe_local_admin(&self.dirs).await;
                }
                if let Some((client, addr)) = self.admin.as_ref() {
                    let ok = pull_live_snapshot(
                        client,
                        addr,
                        &self.dirs,
                        self.host.as_deref(),
                        &self.store,
                        self.on_changed.as_ref(),
                        false,
                    )
                    .await;
                    self.throttle.mark_pulled(Instant::now());
                    if ok {
                        self.user_paused = false;
                    } else {
                        self.admin = None;
                        self.stream = None;
                    }
                } else {
                    self.publish_offline_agents();
                }
                false
            }
            SyncCommand::SetAgentContextCap { agent_id, cap } => {
                self.handle_set_agent_context_cap(agent_id, cap).await;
                false
            }
            SyncCommand::RefreshQuotas { force } => {
                self.handle_refresh_quotas(force).await;
                false
            }
            SyncCommand::ToggleGateway => {
                self.handle_toggle_gateway().await;
                false
            }
            SyncCommand::UpdateNow => {
                self.handle_update_now().await;
                false
            }
            SyncCommand::GracefulShutdown { scope, reply } => {
                self.handle_graceful_shutdown(scope, reply).await;
                true
            }
        }
    }

    async fn handle_set_agent_context_cap(&mut self, agent_id: String, cap: Option<u64>) {
        self.store.update(|s| {
            for agent in &mut s.agents {
                if agent.agent_id == agent_id {
                    agent.context_cap = cap;
                }
            }
        });
        (self.on_changed)();

        if self.admin.is_none() {
            self.admin = probe_local_admin(&self.dirs).await;
        }
        let Some((client, addr)) = self.admin.clone() else {
            self.store.update(|s| {
                s.status_notice = Some("本地服务未运行，无法保存上下文上限".into());
            });
            (self.on_changed)();
            return;
        };
        let mut policy = match client.model_policy().await {
            Ok(p) => p,
            Err(err) => {
                self.store.update(|s| {
                    s.status_notice = Some(format!("读取模型策略失败，已取消修改：{err}"));
                });
                (self.on_changed)();
                return;
            }
        };
        match cap {
            Some(tokens) => {
                policy
                    .per_agent_max_context_tokens
                    .insert(agent_id.clone(), tokens);
            }
            None => {
                policy.per_agent_max_context_tokens.remove(&agent_id);
            }
        }
        match client.put_model_policy(&policy).await {
            Ok(saved) => {
                let cap_label = cap
                    .map(format_tray_context_cap)
                    .unwrap_or_else(|| "跟随全局".to_string());
                let notice = self
                    .sync_agent_after_context_cap(&client, &addr, &agent_id, &cap_label)
                    .await;
                self.store.update(|s| {
                    for agent in &mut s.agents {
                        agent.global_context_cap = saved.global_max_context_tokens;
                        agent.context_cap = saved
                            .per_agent_max_context_tokens
                            .get(&agent.agent_id)
                            .copied();
                    }
                    s.status_notice = Some(notice);
                });
            }
            Err(err) => {
                self.store.update(|s| {
                    s.status_notice = Some(format!("切换上下文上限失败：{err}"));
                });
            }
        }
        (self.on_changed)();
    }

    async fn sync_agent_after_context_cap(
        &mut self,
        client: &AdminClient,
        inference_addr: &str,
        agent_id: &str,
        cap_label: &str,
    ) -> String {
        self.ensure_fresh_host(false).await;
        let Some(host) = self.host.as_ref() else {
            return format!("已切换上下文上限为 {cap_label}（已打开会话需重载/重启生效）");
        };
        let target = host.plugins().into_iter().find(|p| {
            p.slots.iter().any(|s| s == "agent")
                && p.id.strip_prefix("agent-").unwrap_or(&p.id) == agent_id
        });
        let Some(plugin) = target else {
            return format!("已切换上下文上限为 {cap_label}（已打开会话需重载/重启生效）");
        };
        let states = host.agent_sync_states();
        if !states.contains_key(&plugin.id) {
            return format!(
                "已切换上下文上限为 {cap_label}（{} 尚未接入同步，请在主界面同步后生效）",
                plugin.name
            );
        }
        let policies = load_agent_sync_policies(&self.dirs.config);
        let agent_policy = policies.get(&plugin.id).cloned().unwrap_or_default();
        if agent_policy.mode == AgentOwnershipMode::Private || !agent_policy.sync_models {
            return format!(
                "已切换上下文上限为 {cap_label}（{} 当前设为仅保留本地，未自动写回配置）",
                plugin.name
            );
        }
        let inference_url = format_endpoint_url(inference_addr);
        match Box::pin(plan_agent_sync_unattended(
            client,
            host,
            &self.dirs.config,
            &self.dirs.data,
            &inference_url,
            &plugin.id,
            &agent_policy,
        ))
        .await
        {
            Ok(preview) => {
                // 托盘无人值守切换不触发系统钥匙串弹窗
                let preview = preview.without_keychain();
                if preview.is_empty() {
                    return format!(
                        "已切换上下文上限为 {cap_label}（{} 配置已是最新）",
                        plugin.name
                    );
                }
                match host.apply(&preview, &preview.digest) {
                    Ok(_) => {
                        let _ =
                            prune_agent_keys_for_plugin(client, host, &self.dirs.data, &plugin.id)
                                .await;
                        format!(
                            "已切换上下文上限为 {cap_label}，并已同步 {} 配置（已打开会话需重载/重启生效）",
                            plugin.name
                        )
                    }
                    Err(err) => {
                        tracing::warn!(
                            plugin = %plugin.id,
                            "tray context cap auto-sync apply failed: {err}"
                        );
                        format!(
                            "已切换上下文上限为 {cap_label}，但写回 {} 配置失败：{err}",
                            plugin.name
                        )
                    }
                }
            }
            Err(err) => {
                tracing::warn!(
                    plugin = %plugin.id,
                    "tray context cap auto-sync plan failed: {err}"
                );
                format!(
                    "已切换上下文上限为 {cap_label}，但生成 {} 同步方案失败：{err}",
                    plugin.name
                )
            }
        }
    }

    async fn handle_refresh_quotas(&mut self, force: bool) {
        let elapsed = self.quotas_fetched_at.map(|t| t.elapsed());
        if !should_refresh_tray_quotas(elapsed, force) {
            return;
        }
        if self.store.read(|s| s.quotas_loading) {
            return;
        }
        if self.admin.is_none() {
            self.admin = probe_local_admin(&self.dirs).await;
        }
        let Some((client, _)) = self.admin.as_ref() else {
            return;
        };
        self.store.update(|s| s.quotas_loading = true);
        (self.on_changed)();
        match client.provider_quotas_configured_with_force(force).await {
            Ok(resp) => {
                let items = build_quota_items(&resp);
                self.quotas_fetched_at = Some(Instant::now());
                self.store.update(|s| {
                    s.quotas = items;
                    s.quotas_loading = false;
                    s.status_notice = None;
                });
            }
            Err(e) => {
                self.store.update(|s| {
                    s.quotas_loading = false;
                    s.status_notice = Some(format!("额度刷新失败：{e}"));
                });
            }
        }
        (self.on_changed)();
    }

    async fn handle_toggle_gateway(&mut self) {
        let running = self.store.read(|s| s.summary.gateway_running);
        self.store.update(|s| {
            s.gateway_busy = true;
            s.status_notice = None;
        });
        (self.on_changed)();

        if running {
            self.user_paused = true;
            self.stream = None;
            self.admin = None;
            self.quotas_fetched_at = None;
            match stop_local_daemon_ipc(&self.dirs).await {
                Ok(()) => {
                    self.store.update(|s| {
                        s.summary.gateway_running = false;
                        s.uptime_secs = 0;
                        s.gateway_busy = false;
                        s.status_notice = Some("本地服务已暂停".into());
                    });
                }
                Err(err) => {
                    self.store.update(|s| {
                        s.gateway_busy = false;
                        s.status_notice = Some(err);
                    });
                }
            }
        } else {
            self.user_paused = false;
            if let Some(bin) = find_daemon_binary(&self.dirs) {
                match DaemonCtl::start(&DaemonOptions::new(bin)).await {
                    Ok(ctl) => {
                        self.owned_daemon = !ctl.attached();
                        let client = ctl.admin().clone();
                        let addr = compact_host_port(ctl.inference_url());
                        let lightweight = self.is_idle();
                        if !lightweight || self.host.is_none() {
                            self.ensure_fresh_host(false).await;
                        }
                        let _ = pull_live_snapshot(
                            &client,
                            &addr,
                            &self.dirs,
                            self.host.as_deref(),
                            &self.store,
                            self.on_changed.as_ref(),
                            lightweight,
                        )
                        .await;
                        self.throttle.mark_pulled(Instant::now());
                        self.admin = Some((client, addr));
                        self.store.update(|s| {
                            s.gateway_busy = false;
                            s.status_notice = Some("本地服务已启动".into());
                        });
                    }
                    Err(err) => {
                        self.store.update(|s| {
                            s.gateway_busy = false;
                            s.status_notice = Some(format!("启动本地服务失败：{err}"));
                        });
                    }
                }
            } else {
                self.store.update(|s| {
                    s.gateway_busy = false;
                    s.status_notice = Some("未找到本地服务程序（zenpie）".into());
                });
            }
        }
        (self.on_changed)();
    }

    async fn handle_graceful_shutdown(
        &mut self,
        scope: QuitScope,
        reply: std::sync::mpsc::SyncSender<()>,
    ) {
        self.stream = None;
        self.host = None;
        if let Some(u) = self.updater.as_mut() {
            if scope == QuitScope::UiOnly {
                // Never let an un-restarted background helper try to replace `zenpie.exe`
                // when the user chose UI-only exit (leaving `zenpie` running). Note that a
                // `QuitForUpdate` `--relaunch` helper was already detached via `keep_until_exit`.
                u.cancel_armed_background();
            } else {
                u.keep_armed_until_exit();
            }
        }
        self.updater = None;
        let active_admin = self.admin.take();
        if scope.should_stop_daemon(self.owned_daemon)
            && stop_local_daemon_ipc(&self.dirs).await.is_err()
            && let Some((client, _)) = active_admin
        {
            let _ = client.shutdown().await;
        }
        let _ = reply.send(());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn set_idle_false_flips_worker_is_idle_immediately_before_command_is_drained() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let dirs = Dirs::under(tmp.path());
        let (tx, mut rx) = unbounded_channel::<SyncCommand>();
        let idle_flag = Arc::new(AtomicBool::new(true));
        let handle = TraySyncHandle {
            tx,
            idle_flag: Arc::clone(&idle_flag),
        };
        let worker = SyncWorker::new(
            TrayStore::new(super::super::TraySnapshot::default()),
            dirs,
            true,
            true,
            Arc::new(|| {}),
            None,
        )
        .with_idle_flag(idle_flag);

        assert!(
            worker.is_idle(),
            "starts idle when both mode and flag are idle"
        );

        // Opening main window / tray popover calls set_idle(false) on the UI thread while the
        // worker may still be mid-await and hasn't drained `rx` yet.
        handle.set_idle(false);
        assert!(
            !worker.is_idle(),
            "worker.is_idle() must turn false immediately before SetIdle(false) is drained"
        );
        assert!(
            matches!(rx.try_recv(), Ok(SyncCommand::SetIdle(false))),
            "SetIdle(false) must still be queued for throttle transition"
        );
    }
}
