use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use zenpie_api::{OtaApplyRequest, OtaDownloadRequest, OtaSnapshotDto};
use zenpie_x::dirs::Dirs;
use zenpie_x::ota::UpdateState;

use super::snapshot::{
    apply_inflight_phase_event, apply_ota_dto, build_quota_items, find_daemon_binary,
    probe_local_admin, pull_live_snapshot, stop_local_daemon_ipc,
};
use super::{
    QuitScope, TrayStore, TrayUpdatePhase, format_tray_context_cap,
    format_tray_plugin_update_notice, should_refresh_tray_quotas, strip_leading_v,
};
use crate::model::client::AdminClient;
use crate::model::daemonctl::{DaemonCtl, DaemonOptions};
use crate::model::federation::compact_host_port;
use crate::model::plugins::PluginCenter;
use crate::model::tray_memory::{
    TrayRefreshThrottle, TraySyncMode, collect_allocator_memory, should_process_tray_event,
};
use crate::model::updater::GuiOtaManager;

#[derive(Debug)]
pub(super) enum SyncCommand {
    RefreshAll,
    RefreshQuotas {
        force: bool,
    },
    #[cfg(windows)]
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
    pub fn refresh_all(&self) {
        let _ = self.tx.send(SyncCommand::RefreshAll);
    }

    pub fn ensure_quotas_cached(&self) {
        let _ = self.tx.send(SyncCommand::RefreshQuotas { force: false });
    }

    pub fn refresh_quotas(&self) {
        let _ = self.tx.send(SyncCommand::RefreshQuotas { force: true });
    }

    #[cfg(windows)]
    pub fn toggle_gateway(&self) {
        let _ = self.tx.send(SyncCommand::ToggleGateway);
    }

    pub fn update_now(&self) {
        let _ = self.tx.send(SyncCommand::UpdateNow);
    }

    pub fn set_agent_context_cap(&self, agent_id: String, cap: Option<u64>) {
        let _ = self
            .tx
            .send(SyncCommand::SetAgentContextCap { agent_id, cap });
    }

    pub fn set_idle(&self, idle: bool) {
        self.idle_flag.store(idle, Ordering::Release);
        let _ = self.tx.send(SyncCommand::SetIdle(idle));
    }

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

pub(super) struct SyncWorker {
    store: TrayStore,
    dirs: Dirs,
    gui_ota: GuiOtaManager,
    on_changed: Arc<dyn Fn() + Send + Sync>,
    on_quit_for_update: Option<Arc<dyn Fn() + Send + Sync>>,
    admin: Option<(AdminClient, String)>,
    stream: Option<crate::model::client::EventStream>,
    owned_daemon: bool,
    user_paused: bool,
    throttle: TrayRefreshThrottle,
    idle_flag: Option<Arc<AtomicBool>>,
    quotas_fetched_at: Option<Instant>,
}

impl SyncWorker {
    fn new(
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
        let gui_ota = GuiOtaManager::new(dirs.clone(), true);
        Self {
            store,
            dirs,
            gui_ota,
            on_changed,
            on_quit_for_update,
            admin: None,
            stream: None,
            owned_daemon: !daemon_preexisting,
            user_paused: false,
            throttle: TrayRefreshThrottle::new(initial_mode),
            idle_flag: None,
            quotas_fetched_at: None,
        }
    }

    fn with_idle_flag(mut self, idle_flag: Arc<AtomicBool>) -> Self {
        self.idle_flag = Some(idle_flag);
        self
    }

    fn is_idle(&self) -> bool {
        self.throttle.mode() == TraySyncMode::Idle
            && self
                .idle_flag
                .as_ref()
                .is_none_or(|flag| flag.load(Ordering::Acquire))
    }

    async fn pull_current(&mut self, lightweight: bool) -> bool {
        let Some((client, addr)) = self.admin.as_ref() else {
            return false;
        };
        let ok = pull_live_snapshot(
            client,
            addr,
            &self.store,
            self.on_changed.as_ref(),
            lightweight,
        )
        .await;
        self.throttle.mark_pulled(Instant::now());
        if !ok {
            self.admin = None;
            self.stream = None;
        }
        ok
    }

    async fn initialize(&mut self, ensure_daemon_on_start: bool, daemon_preexisting: bool) {
        if ensure_daemon_on_start && !daemon_preexisting {
            if let Some(conn) = probe_local_admin(&self.dirs).await {
                self.admin = Some(conn);
                self.owned_daemon = false;
            } else if let Some(bin) = find_daemon_binary(&self.dirs)
                && let Ok(ctl) = DaemonCtl::start(&DaemonOptions::new(bin)).await
            {
                self.owned_daemon = !ctl.attached();
                self.admin = Some((ctl.admin().clone(), compact_host_port(ctl.inference_url())));
            } else {
                self.owned_daemon = false;
            }
        }
        if self.admin.is_none() && !self.user_paused {
            self.admin = probe_local_admin(&self.dirs).await;
        }
        if self.admin.is_some() {
            let _ = self.pull_current(false).await;
        } else {
            self.store.update(|snap| {
                snap.summary.gateway_running = false;
            });
            (self.on_changed)();
        }
        if self.is_idle() {
            collect_allocator_memory();
        }
    }

    async fn pull_throttled_event_snapshot(&mut self) {
        let lightweight = self.is_idle();
        if self.admin.is_some() {
            if self.pull_current(lightweight).await && lightweight {
                collect_allocator_memory();
            }
        } else {
            self.throttle.mark_pulled(Instant::now());
        }
    }

    async fn run(&mut self, rx: &mut UnboundedReceiver<SyncCommand>) {
        let mut reconnect_delay = Duration::from_millis(600);
        loop {
            if self.admin.is_none() && !self.user_paused {
                let lightweight = self.is_idle();
                if let Some(conn) = probe_local_admin(&self.dirs).await
                    && pull_live_snapshot(
                        &conn.0,
                        &conn.1,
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
            }

            if let Some((client, _)) = &self.admin
                && self.stream.is_none()
                && let Ok(s) = client.events().await
            {
                self.stream = Some(s);
            }

            if self.stream.is_some() {
                let deferred_wait = self.throttle.next_deferred_delay(Instant::now());
                enum Wake {
                    Command(Option<SyncCommand>),
                    Deferred,
                    Sse(Option<Result<zenpie_api::Event, crate::model::client::ClientError>>),
                }
                let Some(wake) = (if let Some(sse) = self.stream.as_mut() {
                    Some(tokio::select! {
                        cmd = rx.recv() => Wake::Command(cmd),
                        () = async {
                            if let Some(delay) = deferred_wait {
                                tokio::time::sleep(delay).await;
                            }
                        }, if deferred_wait.is_some() => Wake::Deferred,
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
                        self.pull_throttled_event_snapshot().await;
                    }
                    Wake::Sse(Some(Ok(event))) => {
                        let ev_name = event.event.trim();
                        if ev_name == "ota.applying" {
                            let version = event
                                .data
                                .get("version")
                                .and_then(zenpie_x::json::Value::as_str)
                                .unwrap_or_default()
                                .to_string();
                            self.store.update(|s| {
                                s.checking_updates = false;
                                s.summary.update_version = Some(version.clone());
                                s.update_phase = TrayUpdatePhase::Applying { version };
                                s.status_notice =
                                    Some("本地服务正在更新重启，连接将自动恢复…".into());
                            });
                            (self.on_changed)();
                            continue;
                        }
                        if ev_name == "ota.updated" {
                            self.handle_ota_event(event.data);
                            continue;
                        }
                        if matches!(ev_name, "peer.state_changed" | "workspace.nodes_changed") {
                            self.quotas_fetched_at = None;
                        }
                        if ev_name == "request.phase" {
                            if let Ok(req) = zenpie_x::json::from_value::<zenpie_api::InFlightRequest>(
                                event.data,
                            ) {
                                let terminal = req.phase.is_terminal();
                                if apply_inflight_phase_event(&self.store, req) {
                                    (self.on_changed)();
                                }
                                if !terminal {
                                    continue;
                                }
                            } else {
                                continue;
                            }
                        } else if !should_process_tray_event(ev_name) {
                            continue;
                        }
                        let force_refresh = ev_name.starts_with("plugin.")
                            || matches!(
                                ev_name,
                                "agents.updated"
                                    | "config.changed"
                                    | "skills.changed"
                                    | "sync.status_changed"
                                    | "models.policy_updated"
                            );
                        let now = Instant::now();
                        if !force_refresh && !self.throttle.should_pull_for_event(now) {
                            self.throttle.mark_deferred();
                            continue;
                        }
                        self.pull_throttled_event_snapshot().await;
                    }
                    Wake::Sse(_) => {
                        self.stream = None;
                        let lightweight = self.is_idle();
                        if self.admin.is_some() {
                            let _ = self.pull_current(lightweight).await;
                        }
                    }
                }
            } else {
                let allow_reconnect = !self.user_paused;
                tokio::select! {
                    cmd = rx.recv() => {
                        let Some(cmd) = cmd else { break };
                        if self.handle_command(cmd).await {
                            break;
                        }
                    }
                    () = tokio::time::sleep(reconnect_delay), if allow_reconnect => {
                        reconnect_delay = (reconnect_delay * 2).min(Duration::from_secs(5));
                    }
                }
            }
        }
    }

    fn handle_ota_event(&self, data: zenpie_x::json::Value) {
        if let Ok(dto) = zenpie_x::json::from_value::<OtaSnapshotDto>(data) {
            self.store.update(|s| apply_ota_dto(s, &dto));
            (self.on_changed)();
        }
    }

    async fn handle_command(&mut self, cmd: SyncCommand) -> bool {
        match cmd {
            SyncCommand::SetIdle(idle) => {
                if idle {
                    self.throttle.set_mode(TraySyncMode::Idle);
                    collect_allocator_memory();
                } else {
                    let was_idle = self.throttle.mode() == TraySyncMode::Idle;
                    self.throttle.set_mode(TraySyncMode::Active);
                    if was_idle || self.store.read(|s| s.agents.is_empty()) {
                        if self.admin.is_none() && !self.user_paused {
                            self.admin = probe_local_admin(&self.dirs).await;
                        }
                        if self.admin.is_some() {
                            let _ = self.pull_current(false).await;
                        }
                    }
                }
                false
            }
            SyncCommand::RefreshAll => {
                if self.admin.is_none() {
                    self.admin = probe_local_admin(&self.dirs).await;
                }
                if self.admin.is_some() && self.pull_current(false).await {
                    self.user_paused = false;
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
            #[cfg(windows)]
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
        let Some((client, _)) = self.admin.clone() else {
            self.store.update(|s| {
                s.status_notice = Some("本地服务未运行，无法保存上下文上限".into());
            });
            (self.on_changed)();
            return;
        };
        match client.set_agent_context_cap(&agent_id, cap).await {
            Ok(resp) => {
                let cap_label = cap
                    .map(format_tray_context_cap)
                    .unwrap_or_else(|| "跟随全局".to_string());
                let notice = resp
                    .get("notice")
                    .and_then(zenpie_x::json::Value::as_str)
                    .map(str::to_string)
                    .unwrap_or_else(|| {
                        format!("已切换上下文上限为 {cap_label}（已打开会话需重载/重启生效）")
                    });
                self.store.update(|s| {
                    s.status_notice = Some(notice);
                });
                let _ = self.pull_current(false).await;
            }
            Err(err) => {
                self.store.update(|s| {
                    s.status_notice = Some(format!("切换上下文上限失败：{err}"));
                });
                (self.on_changed)();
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
        match client
            .provider_quotas_configured_with_options(force, true)
            .await
        {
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

    async fn handle_update_now(&mut self) {
        if self.store.read(|s| s.update_phase.is_busy()) {
            return;
        }
        if self.admin.is_none() {
            self.admin = probe_local_admin(&self.dirs).await;
        }
        let client_opt = self.admin.as_ref().map(|(c, _)| c.clone());
        let gui_ota = self.gui_ota.clone();

        self.store.update(|s| {
            s.checking_updates = true;
            s.update_phase = TrayUpdatePhase::Checking;
            s.status_notice = Some("正在检查更新…".into());
        });
        (self.on_changed)();

        let store = self.store.clone();
        let on_changed = Arc::clone(&self.on_changed);
        let on_quit_for_update = self.on_quit_for_update.clone();
        tokio::spawn(async move {
            let gui_check = gui_ota.check(true).await;
            let gw_check = match client_opt.as_ref() {
                Some(client) => Some(client.ota_check().await),
                None => None,
            };

            let gui_offer = gui_check.as_ref().ok().and_then(|(_, o)| o.clone());
            let gui_ready_ver = match gui_ota.snapshot().state {
                UpdateState::Ready(p) => Some(p.version),
                _ => None,
            };
            let mut gw_dto = gw_check
                .as_ref()
                .and_then(|r| r.as_ref().ok())
                .map(|resp| resp.snapshot.clone());
            let gw_kind = gw_dto
                .as_ref()
                .and_then(|d| d.state.get("kind").and_then(zenpie_x::json::Value::as_str))
                .unwrap_or("idle")
                .to_string();
            let gw_has_update = matches!(gw_kind.as_str(), "available" | "ready");

            if gui_offer.is_none() && gui_ready_ver.is_none() && !gw_has_update {
                let notice = if let Some(client) = client_opt.as_ref() {
                    let center = PluginCenter::new(client.clone());
                    match center.batch_update_unchanged_local().await {
                        Ok(outcome) => format_tray_plugin_update_notice(&outcome),
                        Err(err) => {
                            tracing::warn!("tray safe plugin update failed: {err}");
                            "客户端与服务均已是最新".into()
                        }
                    }
                } else if let Err(err) = gui_check {
                    format!("检查客户端更新失败：{err}")
                } else {
                    "客户端已是最新版本".into()
                };
                store.update(|s| {
                    s.checking_updates = false;
                    s.update_phase = TrayUpdatePhase::Idle;
                    s.summary.update_version = None;
                    s.status_notice = Some(notice);
                });
                (on_changed)();
                return;
            }

            let mut gui_ready = gui_ready_ver.is_some();
            if let Some(offer) = gui_offer {
                let ver = offer.version.clone();
                store.update(|s| {
                    s.checking_updates = true;
                    s.summary.update_version = Some(ver.clone());
                    s.update_phase = TrayUpdatePhase::Downloading {
                        version: ver.clone(),
                        percent: None,
                    };
                    s.status_notice = Some(format!("正在下载客户端 v{}…", strip_leading_v(&ver)));
                });
                (on_changed)();
                let store_p = store.clone();
                let on_ch_p = Arc::clone(&on_changed);
                match gui_ota
                    .download(offer, true, move |snap| {
                        if let zenpie_x::ota::OtaPhase::Downloading {
                            version,
                            downloaded_bytes,
                            total_bytes,
                        } = snap.status.phase
                        {
                            let pct = total_bytes.filter(|&t| t > 0).map(|t| {
                                ((downloaded_bytes.saturating_mul(100)) / t).min(100) as u8
                            });
                            store_p.update(|s| {
                                s.update_phase = TrayUpdatePhase::Downloading {
                                    version: version.clone(),
                                    percent: pct,
                                };
                            });
                            (on_ch_p)();
                        }
                    })
                    .await
                {
                    Ok((snap, _)) => {
                        gui_ready = matches!(snap.state, UpdateState::Ready(_));
                    }
                    Err(err) => {
                        store.update(|s| {
                            s.checking_updates = false;
                            s.update_phase = TrayUpdatePhase::Failed(err.clone());
                            s.status_notice = Some(format!("下载客户端更新失败：{err}"));
                        });
                        (on_changed)();
                        return;
                    }
                }
            }

            let mut gw_ready = gw_kind == "ready";
            if gw_kind == "available"
                && let Some(client) = client_opt.as_ref()
                && let Some(dto) = gw_dto.as_ref()
            {
                let offer = dto
                    .state
                    .get("offer")
                    .cloned()
                    .unwrap_or(zenpie_x::json::Value::Null);
                let ver = offer
                    .get("version")
                    .and_then(zenpie_x::json::Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                store.update(|s| {
                    s.checking_updates = true;
                    s.summary.update_version = Some(ver.clone());
                    s.update_phase = TrayUpdatePhase::Downloading {
                        version: ver.clone(),
                        percent: None,
                    };
                    s.status_notice = Some(format!("正在下载服务 v{}…", strip_leading_v(&ver)));
                });
                (on_changed)();
                match client.ota_download(&OtaDownloadRequest { offer }).await {
                    Ok(next) => {
                        gw_ready = next
                            .state
                            .get("kind")
                            .and_then(zenpie_x::json::Value::as_str)
                            == Some("ready");
                        store.update(|s| apply_ota_dto(s, &next));
                        gw_dto = Some(next);
                    }
                    Err(err) => {
                        store.update(|s| {
                            s.checking_updates = false;
                            s.update_phase = TrayUpdatePhase::Failed(err.to_string());
                            s.status_notice = Some(format!("下载服务更新失败：{err}"));
                        });
                        (on_changed)();
                        return;
                    }
                }
            }

            if gw_ready && let Some(client) = client_opt.as_ref() {
                if let Err(err) = client.ota_apply(&OtaApplyRequest {}).await {
                    store.update(|s| {
                        s.checking_updates = false;
                        s.update_phase = TrayUpdatePhase::Failed(err.to_string());
                        s.status_notice = Some(format!("触发服务更新重启失败：{err}"));
                    });
                    (on_changed)();
                    return;
                }
                if !gui_ready {
                    let ver = gw_dto
                        .as_ref()
                        .and_then(|d| {
                            d.state
                                .get("version")
                                .and_then(zenpie_x::json::Value::as_str)
                        })
                        .unwrap_or_default()
                        .to_string();
                    store.update(|s| {
                        s.checking_updates = false;
                        s.update_phase = TrayUpdatePhase::Applying { version: ver };
                        s.status_notice = Some("本地服务正在更新重启，连接将自动恢复…".into());
                    });
                    (on_changed)();
                    return;
                }
            }

            if gui_ready {
                match gui_ota.apply_ready() {
                    Ok(ver) => {
                        store.update(|s| {
                            s.checking_updates = false;
                            s.update_phase = TrayUpdatePhase::Applying {
                                version: ver.clone(),
                            };
                            s.status_notice =
                                Some(format!("正在重启以应用 v{}…", strip_leading_v(&ver)));
                        });
                        (on_changed)();
                        if let Some(cb) = on_quit_for_update.as_deref() {
                            cb();
                        }
                    }
                    Err(err) => {
                        store.update(|s| {
                            s.checking_updates = false;
                            s.update_phase = TrayUpdatePhase::Failed(err.clone());
                            s.status_notice = Some(format!("重启更新客户端失败：{err}"));
                        });
                        (on_changed)();
                    }
                }
            }
        });
    }

    #[cfg(windows)]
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
                        let _ = pull_live_snapshot(
                            &client,
                            &addr,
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
        let active_admin = self.admin.take();
        if scope.should_stop_daemon(self.owned_daemon)
            && (active_admin.is_some() || find_daemon_binary(&self.dirs).is_some())
            && stop_local_daemon_ipc(&self.dirs).await.is_err()
            && let Some((client, _)) = active_admin
        {
            let _ = client.shutdown().await;
        }
        let _ = reply.send(());
    }
}
