//! CPUI system tray coordinator: manages native OS tray icon events, background
//! `TraySyncHandle`, floating CPUI `tray-popover` / `tray-menu` windows, anchor placement,
//! blur-toggle debounce, and graceful quit orchestration.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime};

use cpui::{AppControl, Ui, Waker, Window};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use zenpie_desktop::prefs::{DESKTOP_PREFS_FILE, DesktopPrefs};
use zenpie_desktop::shell::PageId;
#[cfg(windows)]
use zenpie_desktop::tray::compute_quick_menu_placement;
use zenpie_desktop::tray::{
    POPUP_TOGGLE_DEBOUNCE, QuitScope, TrayAnchor, TrayEvent, TraySnapshot, TrayStore,
    TraySyncHandle, compute_popover_placement, spawn_tray_sync_worker_with_callbacks,
};
use zenpie_desktop::tray_memory::{TrayWindowLifecycle, reclaim_tray_idle_memory};
#[cfg(windows)]
use zenpie_desktop::tray_popover::desired_quick_menu_height;
use zenpie_desktop::tray_popover::{TrayMenuView, TrayPopoverView, fixed_popover_height};

use super::launcher::build_tray_popup_options;
use super::native_tray::{NativeTray, NativeTrayEvent, note_tray_click, resolve_popover_anchor};
use super::single_instance::SingleInstanceRelease;
#[cfg(windows)]
use super::win_tray_anchor;

pub(super) const POPOVER_WINDOW_NAME: &str = "tray-popover";
pub(super) const QUICK_MENU_WINDOW_NAME: &str = "tray-menu";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TrayPopupKind {
    Popover,
    QuickMenu,
}

struct CachedDesktopPrefs {
    mtime: Option<SystemTime>,
    prefs: DesktopPrefs,
}

pub(super) enum TrayAction {
    OpenMain(Option<PageId>),
    OpenAgent(String),
    OpenTrace(String),
    QuitAll,
    QuitUiOnly,
    QuitForUpdate,
}

pub(super) struct TrayCoordinator {
    store: TrayStore,
    sync: Arc<TraySyncHandle>,
    dirs: zenpie_x::dirs::Dirs,
    native_tray: Option<NativeTray>,
    tray_init_tried: bool,
    event_tx: UnboundedSender<TrayEvent>,
    event_rx: UnboundedReceiver<TrayEvent>,
    snapshot_dirty: Arc<AtomicBool>,
    cached_prefs: Option<CachedDesktopPrefs>,
    popover_view: Option<TrayPopoverView>,
    quick_menu_view: Option<TrayMenuView>,
    dismiss_popover: Arc<AtomicBool>,
    dismiss_quick_menu: Arc<AtomicBool>,
    last_dismissed: Option<(TrayPopupKind, Instant)>,
    pub(super) lifecycle: TrayWindowLifecycle,
    explicit_quit: Arc<AtomicBool>,
    single_instance_release: SingleInstanceRelease,
    quit_started: bool,
}

impl TrayCoordinator {
    pub(super) fn new(
        dirs: zenpie_x::dirs::Dirs,
        explicit_quit: Arc<AtomicBool>,
        single_instance_release: SingleInstanceRelease,
        daemon_preexisting: bool,
        start_idle: bool,
        waker_slot: Arc<std::sync::RwLock<Option<Waker>>>,
    ) -> Self {
        let store = TrayStore::new(TraySnapshot::default());
        let (event_tx, event_rx) = unbounded_channel();
        let snapshot_dirty = Arc::new(AtomicBool::new(false));

        let dirty_cb = Arc::clone(&snapshot_dirty);
        let wake_on_snap = Arc::clone(&waker_slot);
        let event_tx_cb = event_tx.clone();
        let wake_on_event = Arc::clone(&waker_slot);

        let sync = Arc::new(spawn_tray_sync_worker_with_callbacks(
            store.clone(),
            dirs.clone(),
            daemon_preexisting,
            start_idle,
            start_idle,
            Arc::new(move || {
                dirty_cb.store(true, Ordering::SeqCst);
                if let Ok(guard) = wake_on_snap.read()
                    && let Some(waker) = guard.as_ref()
                {
                    waker.wake();
                }
            }),
            Some(Arc::new(move || {
                let _ = event_tx_cb.send(TrayEvent::QuitForUpdate);
                if let Ok(guard) = wake_on_event.read()
                    && let Some(waker) = guard.as_ref()
                {
                    waker.wake();
                }
            })),
        ));

        Self {
            store,
            sync,
            dirs,
            native_tray: None,
            tray_init_tried: false,
            event_tx,
            event_rx,
            snapshot_dirty,
            cached_prefs: None,
            popover_view: None,
            quick_menu_view: None,
            dismiss_popover: Arc::new(AtomicBool::new(false)),
            dismiss_quick_menu: Arc::new(AtomicBool::new(false)),
            last_dismissed: None,
            lifecycle: TrayWindowLifecycle::new(!start_idle, !start_idle),
            explicit_quit,
            single_instance_release,
            quit_started: false,
        }
    }

    /// Load `DesktopPrefs` from memory cache unless `config/desktop.json` changed on disk.
    fn load_prefs_cached(&mut self) -> DesktopPrefs {
        let mtime = std::fs::metadata(self.dirs.config.join(DESKTOP_PREFS_FILE))
            .and_then(|m| m.modified())
            .ok();
        if let Some(cached) = self.cached_prefs.as_ref()
            && cached.mtime == mtime
        {
            return cached.prefs.clone();
        }
        let prefs = DesktopPrefs::load(&self.dirs.config).0;
        self.cached_prefs = Some(CachedDesktopPrefs {
            mtime,
            prefs: prefs.clone(),
        });
        prefs
    }

    pub(super) fn ensure_tray_initialized(&mut self, waker: Waker) -> bool {
        if !self.tray_init_tried {
            self.tray_init_tried = true;
            let snap = self.store.snapshot();
            match NativeTray::create(&snap, waker) {
                Ok(tray) => {
                    self.native_tray = Some(tray);
                }
                Err(err) => {
                    tracing::warn!("系统托盘初始化失败，将回退到常规主窗口模式：{err}");
                }
            }
        }
        self.native_tray.is_some()
    }

    pub(super) fn has_tray(&self) -> bool {
        self.native_tray.is_some()
    }

    pub(super) fn set_idle(&self, idle: bool) {
        self.sync.set_idle(idle);
        if idle {
            reclaim_tray_idle_memory();
        }
    }

    pub(super) fn close_popups(&mut self, app: &mut AppControl<'_>) {
        let pop = Window::named(POPOVER_WINDOW_NAME);
        let menu = Window::named(QUICK_MENU_WINDOW_NAME);
        let mut closed_any = false;
        if app.windows().contains(&pop) {
            app.close_window(pop);
            closed_any = true;
        }
        if app.windows().contains(&menu) {
            app.close_window(menu);
            closed_any = true;
        }
        if self.popover_view.take().is_some() {
            closed_any = true;
        }
        if self.quick_menu_view.take().is_some() {
            closed_any = true;
        }
        if closed_any {
            self.lifecycle.on_popup_closed();
        }
        #[cfg(windows)]
        win_tray_anchor::hide_visible_popups();
    }

    /// Close all open tray popups because the main window is opening/focusing, and stamp the
    /// dismissal debounce so any trailing tray click never re-opens the popover over `Window::MAIN`.
    pub(super) fn dismiss_for_main(&mut self, app: &mut AppControl<'_>) {
        self.close_popups(app);
        self.dismiss_popover.store(false, Ordering::SeqCst);
        self.dismiss_quick_menu.store(false, Ordering::SeqCst);
        self.last_dismissed = Some((TrayPopupKind::Popover, Instant::now()));
    }

    fn toggle_popover(&mut self, opt_anchor: Option<TrayAnchor>, app: &mut AppControl<'_>) {
        let pop = Window::named(POPOVER_WINDOW_NAME);
        if app.windows().contains(&pop) || self.popover_view.is_some() {
            self.close_popups(app);
            self.last_dismissed = Some((TrayPopupKind::Popover, Instant::now()));
            if self.lifecycle.is_tray_idle() {
                self.set_idle(true);
            }
            return;
        }
        if let Some((TrayPopupKind::Popover, at)) = self.last_dismissed
            && at.elapsed() < POPUP_TOGGLE_DEBOUNCE
        {
            self.last_dismissed = None;
            return;
        }
        self.last_dismissed = None;
        self.close_popups(app);
        #[cfg(windows)]
        win_tray_anchor::allow_foreground_for_self();

        self.lifecycle.on_popup_opening();
        self.sync.set_idle(false);

        let prefs = self.load_prefs_cached();
        let anchor = opt_anchor.unwrap_or_else(|| resolve_popover_anchor(None));
        let height = fixed_popover_height(prefs.text_scale);
        let placement = compute_popover_placement(&anchor, height);

        let tx = self.event_tx.clone();
        let waker_ev = app.waker();
        let dismiss_flag = Arc::clone(&self.dismiss_popover);
        let waker_dis = app.waker();

        self.popover_view = Some(
            TrayPopoverView::new(
                self.store.clone(),
                prefs.clone(),
                placement.edge,
                Arc::new(move |ev| {
                    let _ = tx.send(ev);
                    waker_ev.wake();
                }),
                Arc::new(move || {
                    dismiss_flag.store(true, Ordering::SeqCst);
                    waker_dis.wake();
                }),
            )
            .with_anchor(anchor),
        );

        let opts = build_tray_popup_options(
            "ZenPie",
            &prefs,
            placement.bounds.x,
            placement.bounds.y,
            placement.bounds.width,
            placement.bounds.height,
        );
        app.open_window(pop, opts);
        self.sync.refresh_all();
    }

    #[cfg(windows)]
    fn toggle_quick_menu(&mut self, opt_anchor: Option<TrayAnchor>, app: &mut AppControl<'_>) {
        let menu = Window::named(QUICK_MENU_WINDOW_NAME);
        if app.windows().contains(&menu) || self.quick_menu_view.is_some() {
            self.close_popups(app);
            self.last_dismissed = Some((TrayPopupKind::QuickMenu, Instant::now()));
            if self.lifecycle.is_tray_idle() {
                self.set_idle(true);
            }
            return;
        }
        if let Some((TrayPopupKind::QuickMenu, at)) = self.last_dismissed
            && at.elapsed() < POPUP_TOGGLE_DEBOUNCE
        {
            self.last_dismissed = None;
            return;
        }
        self.last_dismissed = None;
        self.close_popups(app);
        #[cfg(windows)]
        win_tray_anchor::allow_foreground_for_self();

        self.lifecycle.on_popup_opening();
        self.sync.set_idle(false);

        let prefs = self.load_prefs_cached();
        let anchor = opt_anchor.unwrap_or_else(|| resolve_popover_anchor(None));
        let height = desired_quick_menu_height(prefs.text_scale);
        let placement = compute_quick_menu_placement(&anchor, height);

        let tx = self.event_tx.clone();
        let waker_ev = app.waker();
        let dismiss_flag = Arc::clone(&self.dismiss_quick_menu);
        let waker_dis = app.waker();

        self.quick_menu_view = Some(
            TrayMenuView::new(
                self.store.clone(),
                prefs.clone(),
                Arc::new(move |ev| {
                    let _ = tx.send(ev);
                    waker_ev.wake();
                }),
                Arc::new(move || {
                    dismiss_flag.store(true, Ordering::SeqCst);
                    waker_dis.wake();
                }),
            )
            .with_anchor(anchor),
        );

        let opts = build_tray_popup_options(
            "ZenPie Menu",
            &prefs,
            placement.bounds.x,
            placement.bounds.y,
            placement.bounds.width,
            placement.bounds.height,
        );
        app.open_window(menu, opts);
        self.sync.refresh_all();
    }

    pub(super) fn poll(&mut self, app: &mut AppControl<'_>) -> Vec<TrayAction> {
        let mut actions = Vec::new();

        if self.snapshot_dirty.swap(false, Ordering::SeqCst) {
            let snap = self.store.snapshot();
            if let Some(tray) = self.native_tray.as_ref() {
                tray.sync_from_snapshot(&snap);
            }
            if self.popover_view.is_some() || self.quick_menu_view.is_some() {
                let prefs = self.load_prefs_cached();
                if let Some(view) = self.popover_view.as_mut() {
                    view.set_prefs(prefs.clone());
                }
                if let Some(view) = self.quick_menu_view.as_mut() {
                    view.set_prefs(prefs);
                }
            }
        }

        let pop_win = Window::named(POPOVER_WINDOW_NAME);
        let menu_win = Window::named(QUICK_MENU_WINDOW_NAME);

        if self.dismiss_popover.swap(false, Ordering::SeqCst)
            || (self.popover_view.is_some() && !app.windows().contains(&pop_win))
        {
            if app.windows().contains(&pop_win) {
                app.close_window(pop_win);
            }
            if self.popover_view.take().is_some() {
                self.last_dismissed = Some((TrayPopupKind::Popover, Instant::now()));
                self.lifecycle.on_popup_closed();
                if self.lifecycle.is_tray_idle() {
                    self.set_idle(true);
                }
            }
        }
        if self.dismiss_quick_menu.swap(false, Ordering::SeqCst)
            || (self.quick_menu_view.is_some() && !app.windows().contains(&menu_win))
        {
            if app.windows().contains(&menu_win) {
                app.close_window(menu_win);
            }
            if self.quick_menu_view.take().is_some() {
                self.last_dismissed = Some((TrayPopupKind::QuickMenu, Instant::now()));
                self.lifecycle.on_popup_closed();
                if self.lifecycle.is_tray_idle() {
                    self.set_idle(true);
                }
            }
        }

        let native_events: Vec<NativeTrayEvent> = self
            .native_tray
            .as_ref()
            .map(NativeTray::drain_events)
            .unwrap_or_default();

        for ev in native_events {
            note_tray_click();
            match ev {
                NativeTrayEvent::Primary(raw_rect) => {
                    let anchor = resolve_popover_anchor(raw_rect);
                    self.toggle_popover(Some(anchor), app);
                }
                #[cfg(windows)]
                NativeTrayEvent::ContextMenu(raw_rect) => {
                    let anchor = resolve_popover_anchor(raw_rect);
                    self.toggle_quick_menu(Some(anchor), app);
                }
                #[cfg(windows)]
                NativeTrayEvent::OpenMain => {
                    self.dismiss_for_main(app);
                    actions.push(TrayAction::OpenMain(None));
                }
            }
        }

        while let Ok(ev) = self.event_rx.try_recv() {
            match ev {
                TrayEvent::OpenMainWindow(page) => {
                    self.dismiss_for_main(app);
                    actions.push(TrayAction::OpenMain(page));
                }
                TrayEvent::OpenAgentInMainWindow(id) => {
                    self.dismiss_for_main(app);
                    actions.push(TrayAction::OpenAgent(id));
                }
                TrayEvent::OpenTraceInMainWindow(request_id) => {
                    self.dismiss_for_main(app);
                    actions.push(TrayAction::OpenTrace(request_id));
                }
                TrayEvent::SetAgentContextCap { agent_id, cap } => {
                    self.sync.set_agent_context_cap(agent_id, cap);
                }
                TrayEvent::ToggleGateway => self.sync.toggle_gateway(),
                TrayEvent::UpdateNow => self.sync.update_now(),
                TrayEvent::EnsureQuotasCached => self.sync.ensure_quotas_cached(),
                TrayEvent::RefreshQuotas => self.sync.refresh_quotas(),
                TrayEvent::RefreshNow => self.sync.refresh_all(),
                TrayEvent::QuitUiOnly => actions.push(TrayAction::QuitUiOnly),
                TrayEvent::QuitAll => actions.push(TrayAction::QuitAll),
                TrayEvent::QuitForUpdate => actions.push(TrayAction::QuitForUpdate),
            }
        }

        actions
    }

    pub(super) fn render_popover(&mut self, ui: &mut Ui<'_>) {
        if let Some(view) = self.popover_view.as_mut() {
            view.render_ui(ui);
        }
    }

    pub(super) fn render_quick_menu(&mut self, ui: &mut Ui<'_>) {
        if let Some(view) = self.quick_menu_view.as_mut() {
            view.render_ui(ui);
        }
    }

    /// Start graceful quit without blocking the UI thread: close tray popups, remove the native
    /// tray icon, and release the single-instance lock immediately, then drain `zenpie-tray-sync`
    /// and any local daemon on a background thread before waking the event loop to call `app.quit()`.
    pub(super) fn begin_quit(
        &mut self,
        scope: QuitScope,
        app: &mut AppControl<'_>,
        quit_ready: Arc<AtomicBool>,
    ) {
        if self.quit_started {
            return;
        }
        self.quit_started = true;
        self.explicit_quit.store(true, Ordering::SeqCst);
        self.close_popups(app);
        self.native_tray = None;
        self.single_instance_release.release();

        let sync = Arc::clone(&self.sync);
        let dirs = self.dirs.clone();
        let waker = app.waker();
        let quit_ready_bg = Arc::clone(&quit_ready);
        let spawn_res = std::thread::Builder::new()
            .name("zenpie-quit".into())
            .spawn(move || {
                let restarting_for_ota = zenpie_desktop::updater::is_ota_apply_in_progress();
                let pending_ota = scope != QuitScope::UiOnly
                    && zenpie_desktop::updater::has_pending_update(
                        &dirs.data,
                        env!("CARGO_PKG_VERSION"),
                    );

                if restarting_for_ota {
                    // Cancel any tray-side `relaunch = false` background helper via `UiOnly`
                    // while still draining any lingering local daemon before exiting into the
                    // single armed `--relaunch` helper.
                    sync.shutdown_for_quit(QuitScope::UiOnly, Duration::from_secs(4));
                    let daemon_bin = zenpie_desktop::daemonctl::DaemonCtl::current_binary();
                    zenpie_desktop::updater::drain_local_daemon_blocking(
                        &dirs.runtime,
                        daemon_bin.as_deref(),
                        Duration::from_secs(4),
                    );
                } else if pending_ota || matches!(scope, QuitScope::All) {
                    sync.shutdown_for_quit(QuitScope::All, Duration::from_secs(6));
                    let daemon_bin = zenpie_desktop::daemonctl::DaemonCtl::current_binary();
                    zenpie_desktop::updater::drain_local_daemon_blocking(
                        &dirs.runtime,
                        daemon_bin.as_deref(),
                        Duration::from_secs(4),
                    );
                } else {
                    sync.shutdown_for_quit(scope, Duration::from_secs(3));
                }
                quit_ready_bg.store(true, Ordering::SeqCst);
                waker.wake();
            });
        if spawn_res.is_err() {
            quit_ready.store(true, Ordering::SeqCst);
            app.quit();
        }
    }
}
