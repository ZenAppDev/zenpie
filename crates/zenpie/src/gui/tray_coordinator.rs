//! CPUI system tray coordinator: manages `cpui-desktop::Tray`, background `TraySyncHandle`,
//! floating CPUI `tray-popover` / `tray-menu` windows, and graceful quit orchestration.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use cpui::{AppControl, Ui, Waker, Window};
use cpui_desktop::TrayEvent as CpuiTrayEvent;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use zenpie_desktop::prefs::DesktopPrefs;
use zenpie_desktop::shell::PageId;
use zenpie_desktop::tray::{
    QuitScope, TrayEvent, TraySnapshot, TrayStore, TraySyncHandle, compute_popover_placement,
    compute_quick_menu_placement, spawn_tray_sync_worker_with_callbacks,
};
use zenpie_desktop::tray_memory::{TrayWindowLifecycle, reclaim_tray_idle_memory};
use zenpie_desktop::tray_popover::{
    TrayMenuView, TrayPopoverView, desired_quick_menu_height, fixed_popover_height,
};

use super::launcher::build_tray_popup_options;
use super::native_tray::{
    MENU_CHECK_UPDATES, MENU_OPEN, MENU_POPOVER, MENU_QUIT_ALL, MENU_QUIT_UI, MENU_TOGGLE_GW,
    NativeTray, note_tray_click, resolve_popover_anchor,
};
use super::single_instance::{SingleInstanceRelease, stop_owned_daemon_blocking};
#[cfg(windows)]
use super::win_tray_anchor;

pub(super) const POPOVER_WINDOW_NAME: &str = "zenpie-tray-popover";
pub(super) const QUICK_MENU_WINDOW_NAME: &str = "zenpie-tray-quick-menu";

pub(super) enum TrayAction {
    OpenMain(Option<PageId>),
    OpenAgent(String),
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
    popover_view: Option<TrayPopoverView>,
    quick_menu_view: Option<TrayMenuView>,
    dismiss_popover: Arc<AtomicBool>,
    dismiss_quick_menu: Arc<AtomicBool>,
    pub(super) lifecycle: TrayWindowLifecycle,
    explicit_quit: Arc<AtomicBool>,
    single_instance_release: SingleInstanceRelease,
    daemon_preexisting: bool,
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
            popover_view: None,
            quick_menu_view: None,
            dismiss_popover: Arc::new(AtomicBool::new(false)),
            dismiss_quick_menu: Arc::new(AtomicBool::new(false)),
            lifecycle: TrayWindowLifecycle::new(!start_idle, !start_idle),
            explicit_quit,
            single_instance_release,
            daemon_preexisting,
            quit_started: false,
        }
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
        if app.windows().contains(&pop) {
            app.close_window(pop);
        }
        if app.windows().contains(&menu) {
            app.close_window(menu);
        }
        self.popover_view = None;
        self.quick_menu_view = None;
        #[cfg(windows)]
        win_tray_anchor::hide_visible_popups();
    }

    fn toggle_popover(&mut self, app: &mut AppControl<'_>) {
        let pop = Window::named(POPOVER_WINDOW_NAME);
        if app.windows().contains(&pop) {
            self.close_popups(app);
            return;
        }
        self.close_popups(app);
        #[cfg(windows)]
        win_tray_anchor::allow_foreground_for_self();

        let prefs = DesktopPrefs::load(&self.dirs.config).0;
        let anchor = resolve_popover_anchor();
        let height = fixed_popover_height(prefs.text_scale);
        let placement = compute_popover_placement(&anchor, height);

        let tx = self.event_tx.clone();
        let waker_ev = app.waker();
        let dismiss_flag = Arc::clone(&self.dismiss_popover);
        let waker_dis = app.waker();

        self.popover_view = Some(TrayPopoverView::new(
            self.store.clone(),
            prefs.clone(),
            anchor.edge,
            Arc::new(move |ev| {
                let _ = tx.send(ev);
                waker_ev.wake();
            }),
            Arc::new(move || {
                dismiss_flag.store(true, Ordering::SeqCst);
                waker_dis.wake();
            }),
        ));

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

    fn toggle_quick_menu(&mut self, app: &mut AppControl<'_>) {
        let menu = Window::named(QUICK_MENU_WINDOW_NAME);
        if app.windows().contains(&menu) {
            self.close_popups(app);
            return;
        }
        self.close_popups(app);
        #[cfg(windows)]
        win_tray_anchor::allow_foreground_for_self();

        let prefs = DesktopPrefs::load(&self.dirs.config).0;
        let anchor = resolve_popover_anchor();
        let height = desired_quick_menu_height(prefs.text_scale);
        let placement = compute_quick_menu_placement(&anchor, height);

        let tx = self.event_tx.clone();
        let waker_ev = app.waker();
        let dismiss_flag = Arc::clone(&self.dismiss_quick_menu);
        let waker_dis = app.waker();

        self.quick_menu_view = Some(TrayMenuView::new(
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
        ));

        let opts = build_tray_popup_options(
            "ZenPie Menu",
            &prefs,
            placement.bounds.x,
            placement.bounds.y,
            placement.bounds.width,
            placement.bounds.height,
        );
        app.open_window(menu, opts);
    }

    pub(super) fn poll(&mut self, app: &mut AppControl<'_>) -> Vec<TrayAction> {
        let mut actions = Vec::new();

        if self.snapshot_dirty.swap(false, Ordering::SeqCst)
            && let Some(tray) = self.native_tray.as_ref()
        {
            let snap = self.store.snapshot();
            tray.sync_from_snapshot(&snap);
            if let Some(view) = self.popover_view.as_mut() {
                view.set_prefs(DesktopPrefs::load(&self.dirs.config).0);
            }
            if let Some(view) = self.quick_menu_view.as_mut() {
                view.set_prefs(DesktopPrefs::load(&self.dirs.config).0);
            }
        }

        if self.dismiss_popover.swap(false, Ordering::SeqCst) {
            app.close_window(Window::named(POPOVER_WINDOW_NAME));
            self.popover_view = None;
        }
        if self.dismiss_quick_menu.swap(false, Ordering::SeqCst) {
            app.close_window(Window::named(QUICK_MENU_WINDOW_NAME));
            self.quick_menu_view = None;
        }

        let native_events: Vec<CpuiTrayEvent> = self
            .native_tray
            .as_ref()
            .map(NativeTray::drain_events)
            .unwrap_or_default();

        for ev in native_events {
            note_tray_click();
            match ev {
                CpuiTrayEvent::Clicked => {
                    self.toggle_popover(app);
                }
                CpuiTrayEvent::Menu(id) => match id.as_str() {
                    MENU_OPEN => actions.push(TrayAction::OpenMain(None)),
                    MENU_POPOVER => self.toggle_popover(app),
                    MENU_TOGGLE_GW => self.sync.toggle_gateway(),
                    MENU_CHECK_UPDATES => self.sync.check_updates(),
                    MENU_QUIT_UI => actions.push(TrayAction::QuitUiOnly),
                    MENU_QUIT_ALL => actions.push(TrayAction::QuitAll),
                    _ => {}
                },
                _ => {}
            }
        }

        while let Ok(ev) = self.event_rx.try_recv() {
            match ev {
                TrayEvent::TogglePopover(_) => self.toggle_popover(app),
                TrayEvent::ToggleQuickMenu(_) => self.toggle_quick_menu(app),
                TrayEvent::OpenMainWindow(page) => actions.push(TrayAction::OpenMain(page)),
                TrayEvent::OpenAgentInMainWindow(id) => actions.push(TrayAction::OpenAgent(id)),
                TrayEvent::SetAgentContextCap { agent_id, cap } => {
                    self.sync.set_agent_context_cap(agent_id, cap);
                }
                TrayEvent::ToggleGateway => self.sync.toggle_gateway(),
                TrayEvent::CheckUpdates => self.sync.check_updates(),
                TrayEvent::UpdateNow => self.sync.update_now(),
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

    pub(super) fn begin_quit(&mut self, scope: QuitScope, app: &mut AppControl<'_>) {
        if self.quit_started {
            return;
        }
        self.quit_started = true;
        self.explicit_quit.store(true, Ordering::SeqCst);
        self.close_popups(app);
        self.native_tray = None;
        self.single_instance_release.release();
        self.sync
            .shutdown_for_quit(scope, std::time::Duration::from_secs(3));

        if matches!(scope, QuitScope::All) && !self.daemon_preexisting {
            stop_owned_daemon_blocking(&self.dirs.runtime);
        }
        app.quit();
    }
}
