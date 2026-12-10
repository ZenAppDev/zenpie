//! Main GPUI desktop window launcher, geometry restoration, and close-to-tray interception.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use gpui_kit::component::TitleBar;
use gpui_kit::*;
use zenpie_desktop::prefs::DesktopPrefs;
use zenpie_desktop::shell::PageId;
use zenpie_desktop::tokens::{ThemeMode, size};
#[cfg(any(target_os = "windows", target_os = "macos"))]
use zenpie_desktop::tray::QuitScope;
use zenpie_desktop::tray::{CloseAction, CloseDecisionInput, decide_window_close};
use zenpie_desktop::ui::{ShellView, apply_theme};
use zenpie_desktop::win_install;

use super::single_instance::{SingleInstanceRelease, stop_owned_daemon_blocking};
#[cfg(any(target_os = "windows", target_os = "macos"))]
use super::tray_coordinator::TrayCoordinator;
#[cfg(windows)]
use super::win_shell;
use super::win_window;

#[derive(Clone)]
pub(super) struct MainWindowLauncher {
    pub(super) dirs: Option<zenpie_x::dirs::Dirs>,
    pub(super) initial_window: zenpie_desktop::prefs::WindowPrefs,
    pub(super) explicit_size: bool,
    pub(super) initial_theme: ThemeMode,
    pub(super) initial_page: PageId,
    pub(super) initial_drawer: bool,
    pub(super) demo: bool,
    pub(super) has_exit_after: bool,
    pub(super) daemon_preexisting: bool,
    pub(super) first_open: Rc<Cell<bool>>,
    pub(super) applied_notice: Rc<RefCell<Option<String>>>,
    pub(super) resume_page: Rc<RefCell<Option<PageId>>>,
    pub(super) pending_open_page: Rc<RefCell<Option<PageId>>>,
    pub(super) pending_focus_agent: Rc<RefCell<Option<String>>>,
    pub(super) main_window_handle: Rc<Cell<Option<AnyWindowHandle>>>,
    pub(super) main_window_opening: Rc<Cell<bool>>,
    pub(super) main_scale_hint: Rc<Cell<f32>>,
    pub(super) explicit_quit: Arc<AtomicBool>,
    pub(super) single_instance_release: SingleInstanceRelease,
    #[cfg(any(target_os = "windows", target_os = "macos"))]
    pub(super) main_shell: Rc<RefCell<Option<WeakEntity<ShellView>>>>,
}

impl MainWindowLauncher {
    fn compute_window_options(
        &self,
        win_prefs_src: &zenpie_desktop::prefs::WindowPrefs,
        respect_explicit_size: bool,
        show: bool,
        cx: &App,
    ) -> WindowOptions {
        let mut win_prefs = win_prefs_src.clone();
        if !respect_explicit_size {
            let mut rects = Vec::new();
            if let Some(primary) = cx.primary_display() {
                let b = primary.visible_bounds();
                rects.push((
                    f32::from(b.origin.x),
                    f32::from(b.origin.y),
                    f32::from(b.size.width),
                    f32::from(b.size.height),
                ));
            }
            for d in cx.displays() {
                let b = d.visible_bounds();
                let rect = (
                    f32::from(b.origin.x),
                    f32::from(b.origin.y),
                    f32::from(b.size.width),
                    f32::from(b.size.height),
                );
                if !rects.contains(&rect) {
                    rects.push(rect);
                }
            }
            win_prefs.clamp_to_displays(&rects);
        }
        let win_size = gpui_kit::size(px(win_prefs.width), px(win_prefs.height));
        let bounds = match (win_prefs.x, win_prefs.y) {
            (Some(x), Some(y)) => Bounds::new(point(px(x), px(y)), win_size),
            _ => Bounds::centered(None, win_size, cx),
        };
        let window_bounds = if win_prefs.maximized && !respect_explicit_size {
            WindowBounds::Maximized(bounds)
        } else {
            WindowBounds::Windowed(bounds)
        };
        // 基于 TitleBar 的窗口选项：Windows / Linux 自绘窗口按钮并接管拖动，
        // macOS 红绿灯垂直居中于 44px 顶部栏
        WindowOptions {
            window_bounds: Some(window_bounds),
            window_min_size: Some(gpui_kit::size(
                px(size::MIN_WINDOW.0),
                px(size::MIN_WINDOW.1),
            )),
            app_id: Some("dev.zenpie.desktop".into()),
            show,
            focus: show,
            titlebar: Some(TitlebarOptions {
                title: Some("ZenPie".into()),
                appears_transparent: true,
                traffic_light_position: Some(point(px(12.), px(15.))),
            }),
            ..TitleBar::window_options()
        }
    }

    pub(super) fn open_or_focus(
        &self,
        target_page: Option<PageId>,
        show: bool,
        #[cfg(any(target_os = "windows", target_os = "macos"))] tray_coord: Option<TrayCoordinator>,
        cx: &mut App,
    ) {
        // Fast path: main window is already open — just focus/restore and navigate if requested.
        if let Some(handle) = self.main_window_handle.get() {
            if handle
                .update(cx, |_, window, _| {
                    if show {
                        window.activate_window();
                    }
                })
                .is_ok()
            {
                #[cfg(any(target_os = "windows", target_os = "macos"))]
                if let Some(entity) = self
                    .main_shell
                    .borrow()
                    .as_ref()
                    .and_then(WeakEntity::upgrade)
                {
                    if let Some(focus_pid) = self.pending_focus_agent.borrow_mut().take() {
                        entity.update(cx, |shell, cx| shell.navigate_to_agent(focus_pid, cx));
                    } else if let Some(page) = target_page {
                        entity.update(cx, |shell, cx| shell.navigate_to(page, cx));
                    }
                }
                if show {
                    #[cfg(windows)]
                    win_window::bring_main_to_foreground();
                    #[cfg(target_os = "macos")]
                    cx.activate(true);
                }
                return;
            }
            self.main_window_handle.set(None);
        }

        // Prevent duplicate main windows on rapid tray double-clicks or concurrent IPC wakes.
        if self.main_window_opening.get() {
            if let Some(page) = target_page {
                *self.pending_open_page.borrow_mut() = Some(page);
            }
            return;
        }

        #[cfg(any(target_os = "windows", target_os = "macos"))]
        if let Some(coord) = &tray_coord {
            coord.close_popup(cx);
            coord.lifecycle.borrow_mut().on_main_window_opening();
            coord.sync.set_idle(false);
            coord.ensure_windowed_for_open(true, cx);
        }

        let is_first = self.first_open.replace(false);
        let loaded_prefs = if !self.demo
            && let Some(dirs) = self.dirs.as_ref()
        {
            Some(DesktopPrefs::load(&dirs.config).0)
        } else {
            None
        };
        let (win_prefs, respect_explicit_size, theme, page, drawer) = if is_first {
            let page = target_page
                .or_else(|| self.resume_page.borrow().clone())
                .unwrap_or_else(|| self.initial_page.clone());
            (
                self.initial_window.clone(),
                self.explicit_size,
                self.initial_theme,
                page,
                self.initial_drawer,
            )
        } else {
            let prefs = loaded_prefs.unwrap_or_default();
            let page = target_page
                .or_else(|| self.resume_page.borrow().clone())
                .unwrap_or_else(|| PageId::parse(&prefs.last_page).unwrap_or(PageId::Overview));
            let theme = prefs.theme_mode();
            (prefs.window, false, theme, page, false)
        };

        apply_theme(theme, None, cx);
        let options = self.compute_window_options(&win_prefs, respect_explicit_size, show, cx);

        self.main_window_opening.set(true);
        let main_handle_open = self.main_window_handle.clone();
        let main_opening_open = self.main_window_opening.clone();
        let main_opening_done = self.main_window_opening.clone();
        let scale_for_open = self.main_scale_hint.clone();
        let close_explicit_quit = self.explicit_quit.clone();
        let close_single_instance = self.single_instance_release.clone();
        let close_dirs = self.dirs.clone();
        let demo = self.demo;
        let has_exit_after = self.has_exit_after;
        let daemon_preexisting = self.daemon_preexisting;
        let notice = self.applied_notice.borrow_mut().take();
        let pending_page = self.pending_open_page.clone();
        let pending_focus = self.pending_focus_agent.clone();
        let resume_page_close = self.resume_page.clone();
        #[cfg(any(target_os = "windows", target_os = "macos"))]
        let close_tray_coord = tray_coord.clone();
        #[cfg(any(target_os = "windows", target_os = "macos"))]
        let done_tray_coord = tray_coord;
        #[cfg(any(target_os = "windows", target_os = "macos"))]
        let shell_for_open = self.main_shell.clone();
        #[cfg(any(target_os = "windows", target_os = "macos"))]
        let shell_for_close = self.main_shell.clone();

        let task = gpui_kit::open_window(options, cx, move |window, cx| {
            main_opening_open.set(false);
            main_handle_open.set(Some(window.window_handle()));
            scale_for_open.set(window.scale_factor());
            #[cfg(windows)]
            {
                win_window::capture_main_hwnd();
                win_shell::apply_process_window_icons();
            }
            #[cfg(not(windows))]
            win_window::set_non_win_visible(show);

            // Wire main-window close interception: destroy the main GPUI window on hide-to-tray
            // (freeing D3D11Renderer, swapchain, atlases, ShellView, and session worker) while
            // keeping the app + system tray alive; cleanly exit and shut down owned service otherwise.
            window.on_window_should_close(cx, move |window, cx| {
                let close_to_tray_pref = close_dirs
                    .as_ref()
                    .map(|d| DesktopPrefs::load(&d.config).0.close_to_tray)
                    .unwrap_or(false);
                #[cfg(any(target_os = "windows", target_os = "macos"))]
                let supports_tray = close_tray_coord
                    .as_ref()
                    .is_some_and(|c| c.native_tray.borrow().is_some());
                #[cfg(not(any(target_os = "windows", target_os = "macos")))]
                let supports_tray = false;

                let action = decide_window_close(CloseDecisionInput {
                    supports_tray,
                    close_to_tray_pref,
                    explicit_quit: close_explicit_quit.load(Ordering::SeqCst),
                    demo_mode: demo,
                    has_exit_after,
                });
                match action {
                    CloseAction::HideToTray => {
                        #[cfg(any(target_os = "windows", target_os = "macos"))]
                        if let Some(entity) = shell_for_close
                            .borrow()
                            .as_ref()
                            .and_then(WeakEntity::upgrade)
                        {
                            let saved_page =
                                entity.update(cx, |shell, _| shell.prepare_hide_to_tray(window));
                            *resume_page_close.borrow_mut() = Some(saved_page);
                        }
                        #[cfg(not(any(target_os = "windows", target_os = "macos")))]
                        let _ = (&window, &resume_page_close);
                        true
                    }
                    CloseAction::AllowClose => {
                        if demo || has_exit_after {
                            cx.quit();
                            return true;
                        }
                        #[cfg(any(target_os = "windows", target_os = "macos"))]
                        if let Some(coord) = &close_tray_coord {
                            if coord.quit_started.get() {
                                return true;
                            }
                            coord.begin_graceful_quit(QuitScope::OwnedOnly, cx);
                            return false;
                        }
                        let pending_ota = close_dirs.as_ref().is_some_and(|d| {
                            zenpie_desktop::updater::has_pending_update(
                                &d.data,
                                env!("CARGO_PKG_VERSION"),
                            )
                        });
                        if (!daemon_preexisting || pending_ota)
                            && let Some(dirs) = close_dirs.clone()
                        {
                            close_single_instance.release();
                            let _ = win_install::hide_main_window();
                            let runtime = dirs.runtime;
                            let daemon_bin = zenpie_desktop::daemonctl::DaemonCtl::current_binary();
                            cx.spawn(async move |cx| {
                                cx.background_executor()
                                    .spawn(async move {
                                        if pending_ota {
                                            zenpie_desktop::updater::drain_local_daemon_blocking(
                                                &runtime,
                                                daemon_bin.as_deref(),
                                                Duration::from_secs(10),
                                            );
                                        } else {
                                            stop_owned_daemon_blocking(&runtime);
                                        }
                                    })
                                    .await;
                                cx.update(|cx| cx.quit());
                            })
                            .detach();
                            false
                        } else {
                            cx.quit();
                            true
                        }
                    }
                }
            });

            let view = cx.new(|cx| {
                let effective_page = pending_page.borrow_mut().take().unwrap_or(page);
                let mut view = ShellView::new(effective_page, theme, drawer).with_focus(cx);
                if let Some(ver) = notice {
                    view.set_ota_hint(Some(format!("已更新到 v{ver}")));
                }
                if !demo {
                    view.connect_local(cx);
                }
                if let Some(focus_pid) = pending_focus.borrow_mut().take() {
                    view.navigate_to_agent(focus_pid, cx);
                }
                view.observe_window(window, cx);
                view
            });
            #[cfg(any(target_os = "windows", target_os = "macos"))]
            {
                *shell_for_open.borrow_mut() = Some(view.downgrade());
            }
            view
        });

        cx.spawn(async move |cx| {
            let res = task.await;
            cx.update(|cx| {
                main_opening_done.set(false);
                match res {
                    Ok((handle, _)) => {
                        if show {
                            let _ = handle.update(cx, |_, window, _| window.activate_window());
                            #[cfg(windows)]
                            {
                                win_window::capture_main_hwnd();
                                win_window::bring_main_to_foreground();
                            }
                            #[cfg(target_os = "macos")]
                            cx.activate(true);
                        }
                    }
                    Err(err) => {
                        tracing::error!("打开主窗口失败：{err:#}");
                        #[cfg(any(target_os = "windows", target_os = "macos"))]
                        if let Some(coord) = &done_tray_coord {
                            coord.lifecycle.borrow_mut().on_main_window_closed();
                            coord.schedule_idle_cleanup_if_needed(cx);
                        }
                    }
                }
            });
        })
        .detach();
    }
}
