//! System tray popup & quick-menu lifecycle coordinator, warm HWND reuse, and graceful app quit.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime};

use gpui_kit::*;
use zenpie_desktop::prefs::DesktopPrefs;
use zenpie_desktop::shell::PageId;
use zenpie_desktop::tray::{
    POPUP_TOGGLE_DEBOUNCE, QuitScope, RectF, TrayAnchor, TrayEvent, TrayStore, TraySyncHandle,
    compute_popover_placement, compute_quick_menu_placement,
};
use zenpie_desktop::tray_memory::{
    GPU_DETACH_DELAY, MEMORY_RECLAIM_DELAY, TrayWindowLifecycle, reclaim_tray_idle_memory,
};
use zenpie_desktop::tray_popover::{
    TrayMenuView, TrayPopoverView, desired_quick_menu_height, fixed_popover_height,
    popover_backdrop,
};
use zenpie_desktop::ui::{ShellView, window_background_appearance};
use zenpie_desktop::win_install;

use super::launcher::MainWindowLauncher;
use super::native_tray::{self, resolve_popover_anchor};
use super::single_instance::SingleInstanceRelease;
#[cfg(windows)]
use super::win_tray_anchor;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TrayPopupKind {
    /// Left-click `440px` Google Material 3 frosted mini popover.
    MiniPopover,
    /// Right-click `248px` GPUI-rendered Google Material 3 frosted quick menu.
    QuickMenu,
}

#[cfg(windows)]
pub(super) struct WarmPopup<V> {
    pub(super) window: AnyWindowHandle,
    pub(super) view: Entity<V>,
    pub(super) display_id_raw: Option<u64>,
    pub(super) scale_factor: f32,
}

pub(super) struct CachedDesktopPrefs {
    mtime: Option<SystemTime>,
    prefs: DesktopPrefs,
}

#[derive(Clone)]
pub(super) struct TrayCoordinator {
    pub(super) store: TrayStore,
    pub(super) sync: Arc<TraySyncHandle>,
    pub(super) dirs: zenpie_x::dirs::Dirs,
    pub(super) event_tx: tokio::sync::mpsc::UnboundedSender<TrayEvent>,
    #[cfg(windows)]
    pub(super) raw_tx: tokio::sync::mpsc::UnboundedSender<native_tray::RawTraySignal>,
    pub(super) cached_prefs: Rc<RefCell<Option<CachedDesktopPrefs>>>,
    pub(super) active_popup: Rc<Cell<Option<(TrayPopupKind, AnyWindowHandle)>>>,
    #[cfg(windows)]
    pub(super) warm_popover: Rc<RefCell<Option<WarmPopup<TrayPopoverView>>>>,
    #[cfg(windows)]
    pub(super) warm_quick_menu: Rc<RefCell<Option<WarmPopup<TrayMenuView>>>>,
    #[cfg(windows)]
    pub(super) warm_dismissed_sync: Arc<std::sync::Mutex<Option<(TrayPopupKind, Instant)>>>,
    pub(super) popup_dismissed: Rc<Cell<Option<(TrayPopupKind, Instant)>>>,
    pub(super) suppress_next_up: Rc<Cell<Option<(TrayPopupKind, Instant)>>>,
    pub(super) popup_dismiss_flag: Arc<AtomicBool>,
    pub(super) popup_epoch: Rc<Cell<u64>>,
    pub(super) native_tray: Rc<RefCell<Option<native_tray::NativeTray>>>,
    pub(super) main_shell: Rc<RefCell<Option<WeakEntity<ShellView>>>>,
    pub(super) launcher: MainWindowLauncher,
    pub(super) lifecycle: Rc<RefCell<TrayWindowLifecycle>>,
    pub(super) explicit_quit: Arc<AtomicBool>,
    pub(super) single_instance_release: SingleInstanceRelease,
    pub(super) quit_started: Rc<Cell<bool>>,
}

impl TrayCoordinator {
    /// Load `DesktopPrefs` from memory cache unless `config/desktop.json`'s modification timestamp
    /// changed on disk, avoiding redundant file reads and JSON parses on every tray click.
    fn load_prefs_cached(&self) -> DesktopPrefs {
        let mtime = std::fs::metadata(
            self.dirs
                .config
                .join(zenpie_desktop::prefs::DESKTOP_PREFS_FILE),
        )
        .and_then(|m| m.modified())
        .ok();
        if let Some(cached) = self.cached_prefs.borrow().as_ref()
            && cached.mtime == mtime
        {
            return cached.prefs.clone();
        }
        let prefs = DesktopPrefs::load(&self.dirs.config).0;
        *self.cached_prefs.borrow_mut() = Some(CachedDesktopPrefs {
            mtime,
            prefs: prefs.clone(),
        });
        prefs
    }

    fn recent_dismissed(&self) -> Option<(TrayPopupKind, Instant)> {
        let local = self.popup_dismissed.get();
        #[cfg(windows)]
        {
            let synced = self.warm_dismissed_sync.lock().ok().and_then(|g| *g);
            match (local, synced) {
                (Some(a), Some(b)) => Some(if b.1 > a.1 { b } else { a }),
                (Some(a), None) => Some(a),
                (None, Some(b)) => Some(b),
                (None, None) => None,
            }
        }
        #[cfg(not(windows))]
        {
            local
        }
    }

    fn clear_recent_dismissed(&self) {
        self.popup_dismissed.set(None);
        #[cfg(windows)]
        if let Ok(mut guard) = self.warm_dismissed_sync.lock() {
            *guard = None;
        }
    }

    pub(super) fn ensure_windowed_for_open(&self, opening_main: bool, cx: &mut App) {
        let needs_attach = self
            .lifecycle
            .borrow()
            .needs_attach_gpu_before_open(cfg!(windows), opening_main)
            || (cfg!(windows) && cx.graphical_environment().is_none());
        if !needs_attach {
            return;
        }
        if cx.graphical_environment().is_some() {
            self.lifecycle.borrow_mut().set_gpu_attached(true);
            return;
        }
        if !cx.windows().is_empty() {
            return;
        }
        cx.request_windowing(WindowingRequest::Windowed(GraphicalEnvironment::detect()))
            .detach();
        if cx.graphical_environment().is_some() {
            self.lifecycle.borrow_mut().set_gpu_attached(true);
        }
    }

    pub(super) fn schedule_idle_cleanup_if_needed(&self, cx: &mut App) {
        if self.quit_started.get() || !self.lifecycle.borrow().is_tray_idle() {
            return;
        }
        let expected_gen = self.lifecycle.borrow().idle_generation();
        let coord = self.clone();
        cx.spawn(async move |cx| {
            cx.background_executor().timer(GPU_DETACH_DELAY).await;
            let should_continue = cx.update(|cx| {
                // On Windows, warm hidden tray popup HWNDs stay alive in `cx.windows()`, so
                // idle status is governed strictly by `TrayWindowLifecycle::is_tray_idle()`.
                if coord.quit_started.get() || (!cfg!(windows) && !cx.windows().is_empty()) {
                    return false;
                }
                if !coord.lifecycle.borrow().should_reclaim_memory(expected_gen) {
                    return false;
                }
                coord.sync.set_idle(true);
                if coord
                    .lifecycle
                    .borrow()
                    .should_detach_gpu_for_platform(expected_gen, cfg!(windows))
                    && cx.windows().is_empty()
                    && cx.graphical_environment().is_some()
                {
                    cx.request_windowing(WindowingRequest::Headless).detach();
                    if cx.graphical_environment().is_none() {
                        coord.lifecycle.borrow_mut().set_gpu_attached(false);
                    }
                }
                true
            });
            if !should_continue {
                return;
            }
            cx.background_executor().timer(MEMORY_RECLAIM_DELAY).await;
            cx.update(|cx| {
                if coord.quit_started.get() || (!cfg!(windows) && !cx.windows().is_empty()) {
                    return;
                }
                if coord.lifecycle.borrow().should_reclaim_memory(expected_gen) {
                    reclaim_tray_idle_memory();
                }
            });
        })
        .detach();
    }

    pub(super) fn hide_main_window_to_tray(&self, cx: &mut App) {
        let Some(handle) = self.launcher.main_window_handle.get() else {
            return;
        };
        let shell_ref = self.main_shell.clone();
        let resume_ref = self.launcher.resume_page.clone();
        let _ = handle.update(cx, |_, window, cx| {
            if let Some(entity) = shell_ref.borrow().as_ref().and_then(WeakEntity::upgrade) {
                let saved_page = entity.update(cx, |shell, _| shell.prepare_hide_to_tray(window));
                *resume_ref.borrow_mut() = Some(saved_page);
            }
            window.remove_window();
        });
    }

    /// Hide the active tray popup (keeping its warm HWND alive on Windows for instant <15ms
    /// reopen, or destroying the transient popup window on macOS).
    pub(super) fn close_popup(&self, cx: &mut App) {
        if let Some((kind, h)) = self.active_popup.take() {
            self.popup_dismissed.set(Some((kind, Instant::now())));
            self.lifecycle.borrow_mut().on_popup_closed();
            #[cfg(windows)]
            {
                let hid_warm = match kind {
                    TrayPopupKind::MiniPopover => {
                        let view = self
                            .warm_popover
                            .borrow()
                            .as_ref()
                            .filter(|w| w.window == h)
                            .map(|w| w.view.clone());
                        if let Some(view) = view {
                            let _ = h.update(cx, |_, window, cx| {
                                view.update(cx, |v, cx| v.hide_warm(window, cx));
                            });
                            true
                        } else {
                            false
                        }
                    }
                    TrayPopupKind::QuickMenu => {
                        let view = self
                            .warm_quick_menu
                            .borrow()
                            .as_ref()
                            .filter(|w| w.window == h)
                            .map(|w| w.view.clone());
                        if let Some(view) = view {
                            let _ = h.update(cx, |_, window, cx| {
                                view.update(cx, |v, cx| v.hide_warm(window, cx));
                            });
                            true
                        } else {
                            false
                        }
                    }
                };
                if !hid_warm {
                    win_tray_anchor::hide_visible_popups();
                    let _ = h.update(cx, |_, window, _| window.remove_window());
                }
            }
            #[cfg(not(windows))]
            {
                let _ = h.update(cx, |_, window, _| window.remove_window());
            }
        }
    }

    /// Permanently destroy all active and warm-cached tray popup windows during app shutdown.
    pub(super) fn destroy_all_popups(&self, cx: &mut App) {
        self.close_popup(cx);
        #[cfg(windows)]
        {
            if let Some(warm) = self.warm_popover.borrow_mut().take() {
                let _ = warm
                    .window
                    .update(cx, |_, window, _| window.remove_window());
            }
            if let Some(warm) = self.warm_quick_menu.borrow_mut().take() {
                let _ = warm
                    .window
                    .update(cx, |_, window, _| window.remove_window());
            }
        }
    }

    #[cfg(windows)]
    pub(super) fn on_warm_popup_hidden(&self, kind: TrayPopupKind, cx: &mut App) {
        if let Some((active_kind, _)) = self.active_popup.get()
            && active_kind == kind
        {
            self.active_popup.set(None);
            self.popup_dismissed.set(Some((kind, Instant::now())));
            self.lifecycle.borrow_mut().on_popup_closed();
            self.schedule_idle_cleanup_if_needed(cx);
        }
    }

    fn resolve_display_id(
        anchor: &TrayAnchor,
        bounds: RectF,
        cx: &App,
    ) -> Option<gpui_kit::DisplayId> {
        anchor
            .display_id_raw
            .and_then(|raw| {
                cx.displays()
                    .into_iter()
                    .find(|d| u64::from(d.id()) == raw)
                    .map(|d| d.id())
            })
            .or_else(|| {
                let cx_pt = bounds.center_x();
                let cy_pt = bounds.center_y();
                cx.displays()
                    .into_iter()
                    .find(|d| {
                        let b = d.bounds();
                        let bx = f32::from(b.origin.x);
                        let by = f32::from(b.origin.y);
                        let bw = f32::from(b.size.width);
                        let bh = f32::from(b.size.height);
                        cx_pt >= bx && cx_pt <= bx + bw && cy_pt >= by && cy_pt <= by + bh
                    })
                    .map(|d| d.id())
            })
    }

    pub(super) fn on_tray_button_down(&self, kind: TrayPopupKind, cx: &mut App) {
        if let Some((existing_kind, _)) = self.active_popup.get() {
            if existing_kind == kind {
                self.close_popup(cx);
                self.suppress_next_up.set(Some((kind, Instant::now())));
                self.schedule_idle_cleanup_if_needed(cx);
            }
        } else if let Some((dismissed_kind, at)) = self.recent_dismissed()
            && dismissed_kind == kind
            && at.elapsed() < POPUP_TOGGLE_DEBOUNCE
        {
            // Blur/outside-click dismissed the popup right as the user pressed down on the tray
            // icon; suppress the matching mouse-up so the click toggles closed instead of reopening.
            self.suppress_next_up.set(Some((kind, Instant::now())));
        }
    }

    pub(super) fn toggle_popup(&self, kind: TrayPopupKind, anchor: TrayAnchor, cx: &mut App) {
        if let Some((suppressed_kind, at)) = self.suppress_next_up.take()
            && suppressed_kind == kind
            && at.elapsed() < Duration::from_secs(5)
        {
            self.clear_recent_dismissed();
            return;
        }
        if let Some((existing_kind, _)) = self.active_popup.get() {
            self.close_popup(cx);
            if existing_kind == kind {
                self.schedule_idle_cleanup_if_needed(cx);
                return;
            }
            // Switching between left-click popover and right-click quick menu: open the new one immediately.
            self.clear_recent_dismissed();
        } else if let Some((dismissed_kind, at)) = self.recent_dismissed()
            && dismissed_kind == kind
            && at.elapsed() < POPUP_TOGGLE_DEBOUNCE
        {
            // Debounce blur-then-tray-click of the same popup kind so clicking the tray icon
            // cleanly toggles it closed rather than immediately reopening.
            self.clear_recent_dismissed();
            return;
        }

        self.clear_recent_dismissed();
        self.lifecycle.borrow_mut().on_popup_opening();
        self.sync.set_idle(false);
        self.ensure_windowed_for_open(false, cx);
        self.sync.refresh_all();
        let prefs = self.load_prefs_cached();

        let epoch = self.popup_epoch.get().wrapping_add(1);
        self.popup_epoch.set(epoch);

        // Windows warm fast-path: reuse the existing hidden HWND + D3D11Renderer + DirectComposition
        // visual + populated glyph/SVG atlas (<15ms open, zero DXGI/shader rebuild!). Only rebuild
        // when moving to a different display or DPI scale.
        #[cfg(windows)]
        {
            let reuse_ok =
                match kind {
                    TrayPopupKind::MiniPopover => {
                        let existing =
                            self.warm_popover.borrow().as_ref().map(|w| {
                                (w.window, w.view.clone(), w.display_id_raw, w.scale_factor)
                            });
                        if let Some((win, view, disp, scale)) = existing {
                            let alive = cx.windows().contains(&win);
                            let same_monitor = disp == anchor.display_id_raw
                                && (scale - anchor.scale_factor).abs() < 0.01;
                            if alive && same_monitor {
                                self.active_popup.set(Some((kind, win)));
                                self.popup_dismiss_flag.store(false, Ordering::SeqCst);
                                let res = win.update(cx, |_, window, cx| {
                                    view.update(cx, |v, cx| {
                                        v.present_warm(prefs.clone(), anchor, epoch, window, cx);
                                    });
                                });
                                res.is_ok()
                            } else {
                                let _ = self.warm_popover.borrow_mut().take();
                                if alive {
                                    let _ = win.update(cx, |_, window, _| window.remove_window());
                                }
                                false
                            }
                        } else {
                            false
                        }
                    }
                    TrayPopupKind::QuickMenu => {
                        let existing =
                            self.warm_quick_menu.borrow().as_ref().map(|w| {
                                (w.window, w.view.clone(), w.display_id_raw, w.scale_factor)
                            });
                        if let Some((win, view, disp, scale)) = existing {
                            let alive = cx.windows().contains(&win);
                            let same_monitor = disp == anchor.display_id_raw
                                && (scale - anchor.scale_factor).abs() < 0.01;
                            if alive && same_monitor {
                                self.active_popup.set(Some((kind, win)));
                                self.popup_dismiss_flag.store(false, Ordering::SeqCst);
                                let res = win.update(cx, |_, window, cx| {
                                    view.update(cx, |v, cx| {
                                        v.present_warm(prefs.clone(), anchor, epoch, window, cx);
                                    });
                                });
                                res.is_ok()
                            } else {
                                let _ = self.warm_quick_menu.borrow_mut().take();
                                if alive {
                                    let _ = win.update(cx, |_, window, _| window.remove_window());
                                }
                                false
                            }
                        } else {
                            false
                        }
                    }
                };
            if reuse_ok {
                return;
            }
        }

        let placed = match kind {
            TrayPopupKind::MiniPopover => {
                let desired_h = fixed_popover_height(prefs.text_scale);
                compute_popover_placement(&anchor, desired_h)
            }
            TrayPopupKind::QuickMenu => {
                let desired_h = desired_quick_menu_height(prefs.text_scale);
                compute_quick_menu_placement(&anchor, desired_h)
            }
        };
        let bounds = Bounds::new(
            point(px(placed.bounds.x), px(placed.bounds.y)),
            gpui_kit::size(px(placed.bounds.width), px(placed.bounds.height)),
        );
        let display_id = Self::resolve_display_id(&anchor, placed.bounds, cx);

        let preview_palette = prefs.resolve_palette(prefs.theme_preset.is_dark());
        let app_id = match kind {
            TrayPopupKind::MiniPopover => "dev.zenpie.desktop.popover",
            TrayPopupKind::QuickMenu => "dev.zenpie.desktop.tray-menu",
        };
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: None,
            focus: true,
            show: true,
            kind: WindowKind::PopUp,
            is_movable: false,
            is_resizable: false,
            is_minimizable: false,
            display_id,
            window_background: window_background_appearance(popover_backdrop(&preview_palette)),
            app_id: Some(app_id.into()),
            ..WindowOptions::default()
        };

        let store = self.store.clone();
        let event_tx = self.event_tx.clone();
        let handle_slot = self.active_popup.clone();
        let dismiss_flag = self.popup_dismiss_flag.clone();
        dismiss_flag.store(false, Ordering::SeqCst);
        let edge = placed.edge;
        let coord_fail = self.clone();
        #[cfg(windows)]
        let raw_tx_dismiss = self.raw_tx.clone();
        #[cfg(windows)]
        let warm_dismissed_sync = self.warm_dismissed_sync.clone();

        match kind {
            TrayPopupKind::MiniPopover => {
                #[cfg(windows)]
                let warm_slot = self.warm_popover.clone();
                let task = gpui_kit::open_window(options, cx, move |window, cx| {
                    handle_slot.set(Some((TrayPopupKind::MiniPopover, window.window_handle())));
                    let on_event: Arc<dyn Fn(TrayEvent) + Send + Sync> = Arc::new(move |ev| {
                        let _ = event_tx.send(ev);
                    });
                    let on_dismiss: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
                        dismiss_flag.store(true, Ordering::SeqCst);
                        #[cfg(windows)]
                        {
                            if let Ok(mut guard) = warm_dismissed_sync.lock() {
                                *guard = Some((TrayPopupKind::MiniPopover, Instant::now()));
                            }
                            let _ = raw_tx_dismiss.send(native_tray::RawTraySignal::PopupHidden(
                                TrayPopupKind::MiniPopover,
                            ));
                        }
                    });
                    let view = cx.new(|cx| {
                        let mut view = TrayPopoverView::new(
                            store, prefs, edge, epoch, on_event, on_dismiss, cx,
                        )
                        .with_anchor(anchor)
                        .with_keep_warm(cfg!(windows));
                        view.observe_window(window, cx);
                        view
                    });
                    #[cfg(windows)]
                    {
                        *warm_slot.borrow_mut() = Some(WarmPopup {
                            window: window.window_handle(),
                            view: view.clone(),
                            display_id_raw: anchor.display_id_raw,
                            scale_factor: anchor.scale_factor,
                        });
                    }
                    view
                });
                cx.spawn(async move |cx| {
                    if let Err(err) = task.await {
                        tracing::error!("打开托盘小窗失败：{err:#}");
                        cx.update(|cx| {
                            coord_fail.lifecycle.borrow_mut().on_popup_closed();
                            coord_fail.schedule_idle_cleanup_if_needed(cx);
                        });
                    }
                })
                .detach();
            }
            TrayPopupKind::QuickMenu => {
                #[cfg(windows)]
                let warm_slot = self.warm_quick_menu.clone();
                let task = gpui_kit::open_window(options, cx, move |window, cx| {
                    handle_slot.set(Some((TrayPopupKind::QuickMenu, window.window_handle())));
                    let on_event: Arc<dyn Fn(TrayEvent) + Send + Sync> = Arc::new(move |ev| {
                        let _ = event_tx.send(ev);
                    });
                    let on_dismiss: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
                        dismiss_flag.store(true, Ordering::SeqCst);
                        #[cfg(windows)]
                        {
                            if let Ok(mut guard) = warm_dismissed_sync.lock() {
                                *guard = Some((TrayPopupKind::QuickMenu, Instant::now()));
                            }
                            let _ = raw_tx_dismiss.send(native_tray::RawTraySignal::PopupHidden(
                                TrayPopupKind::QuickMenu,
                            ));
                        }
                    });
                    let view = cx.new(|cx| {
                        let mut view =
                            TrayMenuView::new(store, prefs, epoch, on_event, on_dismiss, cx)
                                .with_anchor(anchor)
                                .with_keep_warm(cfg!(windows));
                        view.observe_window(window, cx);
                        view
                    });
                    #[cfg(windows)]
                    {
                        *warm_slot.borrow_mut() = Some(WarmPopup {
                            window: window.window_handle(),
                            view: view.clone(),
                            display_id_raw: anchor.display_id_raw,
                            scale_factor: anchor.scale_factor,
                        });
                    }
                    view
                });
                cx.spawn(async move |cx| {
                    if let Err(err) = task.await {
                        tracing::error!("打开托盘右键菜单失败：{err:#}");
                        cx.update(|cx| {
                            coord_fail.lifecycle.borrow_mut().on_popup_closed();
                            coord_fail.schedule_idle_cleanup_if_needed(cx);
                        });
                    }
                })
                .detach();
            }
        }
    }

    pub(super) fn begin_graceful_quit(&self, scope: QuitScope, cx: &mut App) {
        if self.quit_started.replace(true) {
            return;
        }
        self.explicit_quit.store(true, Ordering::SeqCst);
        // Release single-instance IPC immediately so a quick reopen never collides with this
        // exiting process while the local service finishes stopping in the background.
        self.single_instance_release.release();
        self.destroy_all_popups(cx);
        // Close the main GPUI window cleanly so `ShellView` drops and tears down its SSE stream
        // before stopping the local service.
        self.hide_main_window_to_tray(cx);
        let _ = win_install::hide_main_window();
        // Drop native tray immediately so Windows removes the notification icon cleanly.
        let _ = self.native_tray.borrow_mut().take();
        let sync = self.sync.clone();
        let dirs = self.dirs.clone();
        let main_handle_slot = self.launcher.main_window_handle.clone();
        cx.spawn(async move |cx| {
            // Wait briefly for GPUI to finish closing the main window and dropping `ShellView`
            // (which tears down its SSE stream) before stopping the local daemon.
            for _ in 0..12 {
                if main_handle_slot.get().is_none() {
                    break;
                }
                cx.background_executor()
                    .timer(Duration::from_millis(25))
                    .await;
            }
            cx.background_executor()
                .spawn(async move {
                    let pending_ota = scope != QuitScope::UiOnly
                        && zenpie_desktop::updater::has_pending_update(
                            &dirs.data,
                            env!("CARGO_PKG_VERSION"),
                        );
                    if pending_ota || scope == QuitScope::All {
                        // First let the tray sync worker disconnect its SSE stream, preserve any
                        // armed background OTA replacer (NEVER pass `QuitScope::UiOnly` here),
                        // and stop the local service.
                        sync.shutdown_for_quit(QuitScope::All, Duration::from_secs(10));
                        // Idempotent defense-in-depth recheck ensuring the daemon has fully exited
                        // and released IPC, ports, and executable image locks.
                        let daemon_bin = zenpie_desktop::daemonctl::DaemonCtl::current_binary();
                        zenpie_desktop::updater::drain_local_daemon_blocking(
                            &dirs.runtime,
                            daemon_bin.as_deref(),
                            Duration::from_secs(6),
                        );
                    } else {
                        sync.shutdown_for_quit(scope, Duration::from_secs(4));
                    }
                })
                .await;
            cx.update(|cx| cx.quit());
        })
        .detach();
    }

    pub(super) fn handle_event(&self, ev: TrayEvent, main_scale_hint: f32, cx: &mut App) {
        match ev {
            TrayEvent::TogglePopover(opt_anchor) => {
                let anchor =
                    opt_anchor.unwrap_or_else(|| resolve_popover_anchor(None, main_scale_hint, cx));
                self.toggle_popup(TrayPopupKind::MiniPopover, anchor, cx);
            }
            TrayEvent::ToggleQuickMenu(opt_anchor) => {
                let anchor =
                    opt_anchor.unwrap_or_else(|| resolve_popover_anchor(None, main_scale_hint, cx));
                self.toggle_popup(TrayPopupKind::QuickMenu, anchor, cx);
            }
            TrayEvent::OpenMainWindow(target_page) => {
                *self.launcher.pending_focus_agent.borrow_mut() = None;
                self.launcher
                    .open_or_focus(target_page, true, Some(self.clone()), cx);
            }
            TrayEvent::OpenAgentInMainWindow(plugin_id) => {
                *self.launcher.pending_focus_agent.borrow_mut() = Some(plugin_id);
                self.launcher
                    .open_or_focus(Some(PageId::Agents), true, Some(self.clone()), cx);
            }
            TrayEvent::SetAgentContextCap { agent_id, cap } => {
                self.sync.set_agent_context_cap(agent_id, cap);
            }
            TrayEvent::ToggleGateway => {
                self.sync.toggle_gateway();
            }
            TrayEvent::CheckUpdates => {
                self.sync.check_updates();
            }
            TrayEvent::UpdateNow => {
                self.sync.update_now();
            }
            TrayEvent::QuitForUpdate => {
                if !self.quit_started.replace(true) {
                    self.explicit_quit.store(true, Ordering::SeqCst);
                    self.single_instance_release.release();
                    self.destroy_all_popups(cx);
                    self.hide_main_window_to_tray(cx);
                    let _ = win_install::hide_main_window();
                    let _ = self.native_tray.borrow_mut().take();
                    let sync = self.sync.clone();
                    cx.spawn(async move |cx| {
                        cx.background_executor()
                            .spawn(async move {
                                // `DesktopUpdater::restart_to_apply` already stopped the local
                                // service and armed a single `--relaunch` replacer; pass
                                // `QuitScope::All` so the sync worker disconnects SSE without
                                // canceling any armed replacer and idempotently verifies no local
                                // daemon lingers before exit.
                                sync.shutdown_for_quit(QuitScope::All, Duration::from_secs(4));
                            })
                            .await;
                        cx.update(|cx| cx.quit());
                    })
                    .detach();
                }
            }
            TrayEvent::RefreshQuotas => {
                self.sync.refresh_quotas();
            }
            TrayEvent::RefreshNow => {
                self.sync.refresh_all();
            }
            TrayEvent::QuitUiOnly => {
                self.begin_graceful_quit(QuitScope::UiOnly, cx);
            }
            TrayEvent::QuitAll => {
                self.begin_graceful_quit(QuitScope::All, cx);
            }
        }
    }
}
