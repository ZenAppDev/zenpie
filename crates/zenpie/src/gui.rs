//! ZenPie 桌面应用运行时入口（由 `zenpie --gui` 或平台桌面启动器调用）。

mod launcher;
#[cfg(target_os = "macos")]
mod macos_login_item;
#[cfg(any(target_os = "windows", target_os = "macos"))]
mod native_tray;
mod single_instance;
#[cfg(test)]
mod tests;
#[cfg(any(target_os = "windows", target_os = "macos"))]
mod tray_coordinator;
#[cfg(windows)]
mod win_shell;
#[cfg(windows)]
mod win_tray_anchor;
mod win_window;

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::process::ExitCode;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
#[cfg(any(target_os = "windows", target_os = "macos"))]
use std::sync::atomic::Ordering;
use std::time::Duration;
#[cfg(any(target_os = "windows", target_os = "macos"))]
use std::time::Instant;

use gpui_kit::*;
use zenpie_desktop::shell::PageId;
use zenpie_desktop::tokens::{ThemeMode, size};
#[cfg(any(target_os = "windows", target_os = "macos"))]
use zenpie_desktop::tray::{
    QuitScope, TrayEvent, TraySnapshot, TrayStore, spawn_tray_sync_worker_with_callbacks,
};
#[cfg(any(target_os = "windows", target_os = "macos"))]
use zenpie_desktop::tray_memory::{TrayWindowLifecycle, should_start_tray_headless};
#[cfg(any(target_os = "windows", target_os = "macos"))]
use zenpie_desktop::ui::ShellView;
use zenpie_desktop::ui::apply_theme;
use zenpie_desktop::win_install::{self, SelfInstallOutcome, WindowCommand};

use self::launcher::MainWindowLauncher;
#[cfg(any(target_os = "windows", target_os = "macos"))]
use self::native_tray::resolve_popover_anchor;
use self::single_instance::{
    DesktopSingleInstance, acquire_desktop_instance, probe_daemon_preexisting, process_memory,
    signal_existing_instance,
};
#[cfg(any(target_os = "windows", target_os = "macos"))]
use self::tray_coordinator::{TrayCoordinator, TrayPopupKind};

#[derive(Debug, Default, PartialEq)]
pub(crate) struct GuiArgs {
    pub(crate) page: Option<PageId>,
    pub(crate) theme: Option<ThemeMode>,
    pub(crate) drawer: bool,
    pub(crate) size: Option<(f32, f32)>,
    pub(crate) exit_after: Option<Duration>,
    pub(crate) demo: bool,
    pub(crate) minimized: bool,
}

impl GuiArgs {
    pub(crate) fn from_cli(
        page: Option<&str>,
        theme: Option<&str>,
        drawer: bool,
        size_raw: Option<&str>,
        exit_after_ms: Option<u64>,
        demo: bool,
        minimized: bool,
    ) -> Result<Self, String> {
        let page = match page {
            Some(v) => Some(PageId::parse(v).ok_or_else(|| format!("未知页面 `{v}`"))?),
            None => None,
        };
        let theme = match theme {
            Some("light") => Some(ThemeMode::Light),
            Some("dark") => Some(ThemeMode::Dark),
            Some(other) => return Err(format!("未知主题 `{other}`")),
            None => None,
        };
        let size = match size_raw {
            Some(v) => {
                let (w, h) = v
                    .split_once('x')
                    .ok_or_else(|| format!("尺寸 `{v}` 应形如 1400x880"))?;
                let parse = |s: &str| s.parse::<f32>().map_err(|_| format!("尺寸 `{v}` 不合法"));
                Some((
                    parse(w)?.max(size::MIN_WINDOW.0),
                    parse(h)?.max(size::MIN_WINDOW.1),
                ))
            }
            None => None,
        };
        Ok(Self {
            page,
            theme,
            drawer,
            size,
            exit_after: exit_after_ms.map(Duration::from_millis),
            demo,
            minimized,
        })
    }
}

#[expect(
    unsafe_code,
    reason = "在任何后台线程启动前将显式 --home 同步写入 ZENPIE_HOME，确保会话、托盘与本地服务子进程使用同一数据目录"
)]
fn apply_explicit_home_env(home: &std::path::Path) {
    // SAFETY: called on the main thread at the very beginning of `run_gui` before any worker threads are spawned.
    unsafe { std::env::set_var("ZENPIE_HOME", home) };
}

pub(crate) fn run_gui(home: Option<PathBuf>, args: GuiArgs) -> ExitCode {
    if let Some(ref h) = home {
        apply_explicit_home_env(h);
    }

    // 通过 `cargo run` 启动时挂接开发终端便于观察日志与 panic；直接从终端启动桌面应用时保持脱离，
    // 防止关闭终端或按 Ctrl+C 误杀运行中的桌面窗口。
    #[cfg(windows)]
    if std::env::var_os("CARGO").is_some() {
        crate::win_console::attach_parent_console();
    }

    // 注册跨平台托盘空闲内存回收钩子（mimalloc `mi_collect` + Windows working-set hook）
    process_memory::register_hooks();

    // 注册 Windows COM 快捷方式、已知目录与托盘锚点定位后端（供自安装、设置页与托盘小窗共用）
    #[cfg(windows)]
    {
        win_shell::register_backends();
        win_tray_anchor::register_probe();
    }
    // 注册 macOS 13+ 原生登录项（SMAppService.mainApp）后端，优先写入系统「登录时打开」
    #[cfg(target_os = "macos")]
    {
        macos_login_item::register_hooks();
    }

    let resolved_dirs = match home.as_deref() {
        Some(h) => Some(zenpie_x::dirs::Dirs::under(h)),
        None => zenpie_x::dirs::Dirs::resolve(None).ok(),
    };

    // 初始化按日滚动持久化文件日志（自动桥接 GPUI 的 log::* 与 tracing::*），
    // 守卫 `_log_guard` 持有至进程退出，避免 Windows GUI 子系统静默丢弃诊断输出。
    let _log_guard = resolved_dirs.as_ref().map(|dirs| {
        zenpie_x::logging::init_file_logging(&dirs.logs, "zenpie-gui", cfg!(debug_assertions))
    });

    // Windows 自安装（必须严格位于 Step 1 `--zenpie-apply-update` 之后、单实例锁之前）：
    // 发布版从 `~/.zenpie/bin/` 之外启动时，自动安装到 `~/.zenpie/bin/zenpie.exe`、创建桌面与开始菜单快捷方式并重拉起。
    if let Some(dirs) = resolved_dirs.as_ref() {
        let mut forward_args: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
        if !forward_args.iter().any(|a| a == win_install::GUI_ARG) {
            forward_args.insert(0, std::ffi::OsString::from(win_install::GUI_ARG));
        }
        match win_install::maybe_self_install(
            dirs,
            args.demo,
            args.exit_after.is_some(),
            &forward_args,
            signal_existing_instance,
        ) {
            SelfInstallOutcome::InstalledAndRelaunched { .. }
            | SelfInstallOutcome::FocusedExisting { .. } => {
                return ExitCode::SUCCESS;
            }
            SelfInstallOutcome::FallbackInPlace(reason) => {
                tracing::warn!("Windows 自动安装未完成，已直接从当前目录启动：{reason}");
                eprintln!("zenpie: Windows 自动安装未完成，已直接从当前目录启动：{reason}");
            }
            SelfInstallOutcome::Skipped(_) => {}
        }
    }

    // 注册跨平台主窗口控制钩子（单实例 IPC 唤起与系统托盘复用）
    win_install::set_started_minimized(args.minimized);
    let mut window_cmd_rx = win_window::init_window_control(args.minimized);

    // Phase 0：先秒读 config/desktop.json 恢复上次主题、窗口尺寸与页面（11 规范 §3.1 / §4.1）
    let saved_prefs = if !args.demo
        && let Some(dirs) = resolved_dirs.as_ref()
    {
        zenpie_desktop::prefs::DesktopPrefs::load(&dirs.config).0
    } else {
        zenpie_desktop::prefs::DesktopPrefs::default()
    };
    let initial_theme = args.theme.unwrap_or_else(|| saved_prefs.theme_mode());
    let initial_page = args.page.clone().unwrap_or_else(|| {
        if args.demo {
            saved_prefs.resolve_page(&[])
        } else {
            PageId::parse(&saved_prefs.last_page).unwrap_or(PageId::Overview)
        }
    });
    let initial_window = if let Some((w, h)) = args.size {
        zenpie_desktop::prefs::WindowPrefs {
            x: None,
            y: None,
            width: w.max(size::MIN_WINDOW.0),
            height: h.max(size::MIN_WINDOW.1),
            maximized: false,
        }
    } else {
        saved_prefs.window.clone()
    };
    let explicit_size = args.size.is_some();

    // 04-cicd-ota.md §5.5.4 第 3 步：非演示 / 非冒烟模式下先抢占单实例锁，再做清理与启动对账
    let mut _single_instance: Option<DesktopSingleInstance> = None;
    let mut applied_notice: Option<String> = None;
    if !args.demo
        && args.exit_after.is_none()
        && let Some(dirs) = resolved_dirs.as_ref()
    {
        let _ = dirs.ensure();
        match acquire_desktop_instance(&dirs.runtime) {
            Ok(Some(guard)) => _single_instance = Some(guard),
            Ok(None) => {
                #[cfg(windows)]
                crate::win_console::attach_parent_console();
                eprintln!("zenpie: 桌面应用已在运行，已为你唤起窗口");
                return ExitCode::SUCCESS;
            }
            Err(e) => {
                tracing::warn!("单实例检查未生效（将继续启动）：{e}");
                eprintln!("zenpie: 单实例检查未生效（将继续启动）：{e}");
            }
        }
        // 第 4–5 步：非豁免环境下清理残留并执行启动对账
        if !zenpie_desktop::updater::DesktopUpdater::auto_disabled()
            && let Ok(exe) = std::env::current_exe()
        {
            match zenpie_desktop::updater::DesktopUpdater::startup_reconcile(
                &dirs.data,
                env!("CARGO_PKG_VERSION"),
                &exe,
            ) {
                zenpie_x::ota::PendingUpdate::Armed(_) => {
                    drop(_single_instance);
                    return ExitCode::SUCCESS;
                }
                zenpie_x::ota::PendingUpdate::Applied(ver) => applied_notice = Some(ver),
                zenpie_x::ota::PendingUpdate::None => {}
            }
        }
        // If an older local `zenpie serve` survived OTA or manual upgrade (e.g. background QuitUiOnly
        // or Windows rename-aside), stop it before tray sync starts so Desktop spawns the updated
        // `zenpie serve` binary cleanly and immediately cleans up unlocked `.zenpie-previous*`.
        if let Some(daemon_bin) = zenpie_desktop::daemonctl::DaemonCtl::current_binary() {
            match zenpie_desktop::daemonctl::align_running_daemon_version_blocking(
                dirs,
                &daemon_bin,
                env!("CARGO_PKG_VERSION"),
                zenpie_desktop::daemonctl::DEFAULT_STOP_TIMEOUT,
            ) {
                Ok(zenpie_desktop::daemonctl::AlignOutcome::DrainedStale {
                    from_version,
                    to_version,
                }) => {
                    tracing::info!(
                        from = %from_version,
                        to = %to_version,
                        "stopped older local zenpie service on startup for automatic upgrade"
                    );
                }
                Ok(_) => {}
                Err(e) => {
                    tracing::warn!("启动时重启旧版本地服务未完成（稍后将自动重试）：{e}");
                }
            }
        }
    }
    let single_instance_release = _single_instance
        .as_ref()
        .map(DesktopSingleInstance::release_handle)
        .unwrap_or_default();
    let daemon_preexisting = if !args.demo
        && args.exit_after.is_none()
        && let Some(dirs) = resolved_dirs.as_ref()
    {
        probe_daemon_preexisting(&dirs.runtime)
    } else {
        true
    };
    let tray_runtime_enabled = cfg!(any(target_os = "windows", target_os = "macos"))
        && !args.demo
        && args.exit_after.is_none()
        && resolved_dirs.is_some();
    let has_exit_after = args.exit_after.is_some();
    let dirs_for_app = resolved_dirs.clone();
    #[cfg(any(target_os = "windows", target_os = "macos"))]
    let start_tray_headless =
        should_start_tray_headless(true, tray_runtime_enabled, args.minimized);
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    let start_tray_headless = false;

    tracing::info!(
        version = env!("CARGO_PKG_VERSION"),
        minimized = args.minimized,
        demo = args.demo,
        tray_enabled = tray_runtime_enabled,
        start_tray_headless,
        "zenpie gui starting"
    );
    let mut app = gpui_kit::application().with_assets(gpui_kit::assets::Assets);
    if tray_runtime_enabled {
        app = app.with_quit_mode(QuitMode::Explicit);
    }
    if start_tray_headless {
        app = app.with_windowing(WindowingRequest::Headless);
    }
    app.on_reopen(|_cx| {
        #[cfg(any(target_os = "windows", target_os = "macos"))]
        if !native_tray::should_show_main_on_reopen() {
            return;
        }
        let _ = win_install::show_main_window();
    });
    app.run(move |cx| {
        #[cfg(target_os = "macos")]
        let (launched_minimized, start_tray_headless) =
            if !args.minimized && macos_login_item::launched_as_login_item() {
                win_install::set_started_minimized(true);
                win_window::mark_started_minimized();
                let headless = should_start_tray_headless(true, tray_runtime_enabled, true);
                if headless {
                    cx.request_windowing(WindowingRequest::Headless).detach();
                }
                tracing::info!(
                    launched_as_login_item = true,
                    start_tray_headless = headless,
                    "detected macOS Login Item launch; booting minimized to menu bar"
                );
                (true, headless)
            } else {
                (args.minimized, start_tray_headless)
            };
        #[cfg(not(target_os = "macos"))]
        let launched_minimized = args.minimized;

        gpui_kit::init(cx);
        apply_theme(initial_theme, None, cx);

        let explicit_quit = Arc::new(AtomicBool::new(false));
        let main_window_handle: Rc<Cell<Option<AnyWindowHandle>>> = Rc::new(Cell::new(None));
        let main_scale_hint: Rc<Cell<f32>> = Rc::new(Cell::new(1.0));
        #[cfg(any(target_os = "windows", target_os = "macos"))]
        let main_shell_entity: Rc<RefCell<Option<WeakEntity<ShellView>>>> =
            Rc::new(RefCell::new(None));

        let launcher = MainWindowLauncher {
            dirs: dirs_for_app.clone(),
            initial_window: initial_window.clone(),
            explicit_size,
            initial_theme,
            initial_page: initial_page.clone(),
            initial_drawer: args.drawer,
            demo: args.demo,
            has_exit_after,
            daemon_preexisting,
            first_open: Rc::new(Cell::new(true)),
            applied_notice: Rc::new(RefCell::new(applied_notice.clone())),
            resume_page: Rc::new(RefCell::new(None)),
            pending_open_page: Rc::new(RefCell::new(None)),
            pending_focus_agent: Rc::new(RefCell::new(None)),
            main_window_handle: main_window_handle.clone(),
            main_window_opening: Rc::new(Cell::new(false)),
            main_scale_hint: main_scale_hint.clone(),
            explicit_quit: explicit_quit.clone(),
            single_instance_release: single_instance_release.clone(),
            #[cfg(any(target_os = "windows", target_os = "macos"))]
            main_shell: main_shell_entity.clone(),
        };

        // Windows & macOS: initialize always-on System Tray + GPUI frosted mini popover (left-click)
        // + GPUI frosted quick menu (right-click) coordinator.
        // `--demo` and `--exit-after-ms` intentionally skip tray creation so headless/smoke runs never hang.
        #[cfg(any(target_os = "windows", target_os = "macos"))]
        let tray_coordinator: Option<TrayCoordinator> = if tray_runtime_enabled
            && let Some(dirs) = dirs_for_app.clone()
        {
            let initial_snap = TraySnapshot::default();
            let store = TrayStore::new(initial_snap.clone());
            let (raw_tx, mut raw_rx) =
                tokio::sync::mpsc::unbounded_channel::<native_tray::RawTraySignal>();
            let (event_tx, mut event_rx) = tokio::sync::mpsc::unbounded_channel::<TrayEvent>();

            let notify_tx = raw_tx.clone();
            let quit_for_update_tx = event_tx.clone();
            let sync = Arc::new(spawn_tray_sync_worker_with_callbacks(
                store.clone(),
                dirs.clone(),
                daemon_preexisting,
                start_tray_headless,
                start_tray_headless,
                Arc::new(move || {
                    let _ = notify_tx.send(native_tray::RawTraySignal::SnapshotUpdated);
                }),
                Some(Arc::new(move || {
                    let _ = quit_for_update_tx.send(TrayEvent::QuitForUpdate);
                })),
            ));

            #[cfg(windows)]
            let coord_raw_tx = raw_tx.clone();
            match native_tray::NativeTray::create(&initial_snap, raw_tx, cx) {
                Ok(native) => {
                    #[cfg(windows)]
                    win_window::set_tray_destroys_main(true);
                    let lifecycle = Rc::new(RefCell::new(TrayWindowLifecycle::new(
                        !start_tray_headless,
                        !start_tray_headless,
                    )));
                    let coord = TrayCoordinator {
                        store,
                        sync,
                        dirs: dirs.clone(),
                        event_tx,
                        #[cfg(windows)]
                        raw_tx: coord_raw_tx,
                        cached_prefs: Rc::new(RefCell::new(None)),
                        active_popup: Rc::new(Cell::new(None)),
                        #[cfg(windows)]
                        warm_popover: Rc::new(RefCell::new(None)),
                        #[cfg(windows)]
                        warm_quick_menu: Rc::new(RefCell::new(None)),
                        #[cfg(windows)]
                        warm_dismissed_sync: Arc::new(std::sync::Mutex::new(None)),
                        popup_dismissed: Rc::new(Cell::new(None)),
                        suppress_next_up: Rc::new(Cell::new(None)),
                        popup_dismiss_flag: Arc::new(AtomicBool::new(false)),
                        popup_epoch: Rc::new(Cell::new(0)),
                        native_tray: Rc::new(RefCell::new(Some(native))),
                        main_shell: main_shell_entity.clone(),
                        launcher: launcher.clone(),
                        lifecycle,
                        explicit_quit: explicit_quit.clone(),
                        single_instance_release: single_instance_release.clone(),
                        quit_started: Rc::new(Cell::new(false)),
                    };
                    // Register a single global window-closed observer to clear popup/main handles
                    // and schedule deferred GPU detach + memory reclamation when entering tray-idle.
                    let coord_closed = coord.clone();
                    cx.on_window_closed(move |cx, closed_id| {
                        let mut state_changed = false;
                        #[cfg(windows)]
                        {
                            if coord_closed
                                .warm_popover
                                .borrow()
                                .as_ref()
                                .is_some_and(|w| w.window.window_id() == closed_id)
                            {
                                *coord_closed.warm_popover.borrow_mut() = None;
                            }
                            if coord_closed
                                .warm_quick_menu
                                .borrow()
                                .as_ref()
                                .is_some_and(|w| w.window.window_id() == closed_id)
                            {
                                *coord_closed.warm_quick_menu.borrow_mut() = None;
                            }
                        }
                        if let Some((kind, handle)) = coord_closed.active_popup.get()
                            && handle.window_id() == closed_id
                        {
                            coord_closed.active_popup.set(None);
                            if coord_closed
                                .popup_dismiss_flag
                                .swap(false, Ordering::SeqCst)
                            {
                                coord_closed
                                    .popup_dismissed
                                    .set(Some((kind, Instant::now())));
                            }
                            coord_closed.lifecycle.borrow_mut().on_popup_closed();
                            state_changed = true;
                        }
                        if let Some(handle) = coord_closed.launcher.main_window_handle.get()
                            && handle.window_id() == closed_id
                        {
                            coord_closed.launcher.main_window_handle.set(None);
                            coord_closed.launcher.main_window_opening.set(false);
                            *coord_closed.main_shell.borrow_mut() = None;
                            #[cfg(windows)]
                            win_window::clear_main_hwnd();
                            #[cfg(not(windows))]
                            win_window::set_non_win_visible(false);
                            coord_closed.lifecycle.borrow_mut().on_main_window_closed();
                            state_changed = true;
                        }
                        if state_changed {
                            coord_closed.schedule_idle_cleanup_if_needed(cx);
                        }
                    })
                    .detach();
                    let coord_raw = coord.clone();
                    let scale_for_raw = main_scale_hint.clone();
                    cx.spawn(async move |cx| {
                        while let Some(sig) = raw_rx.recv().await {
                            let c = coord_raw.clone();
                            let scale = scale_for_raw.get();
                            cx.update(|cx| match sig {
                                native_tray::RawTraySignal::LeftDown => {
                                    c.on_tray_button_down(TrayPopupKind::MiniPopover, cx);
                                }
                                native_tray::RawTraySignal::RightDown => {
                                    c.on_tray_button_down(TrayPopupKind::QuickMenu, cx);
                                }
                                native_tray::RawTraySignal::LeftClick(raw_rect) => {
                                    let anchor = resolve_popover_anchor(raw_rect, scale, cx);
                                    c.toggle_popup(TrayPopupKind::MiniPopover, anchor, cx);
                                }
                                native_tray::RawTraySignal::RightClick(raw_rect) => {
                                    let anchor = resolve_popover_anchor(raw_rect, scale, cx);
                                    c.toggle_popup(TrayPopupKind::QuickMenu, anchor, cx);
                                }
                                native_tray::RawTraySignal::DoubleClick => {
                                    c.handle_event(TrayEvent::OpenMainWindow(None), scale, cx);
                                }
                                native_tray::RawTraySignal::SnapshotUpdated => {
                                    let snap = c.store.snapshot();
                                    if let Some(tray) = c.native_tray.borrow().as_ref() {
                                        tray.sync_from_snapshot(&snap);
                                    }
                                }
                                #[cfg(windows)]
                                native_tray::RawTraySignal::PopupHidden(kind) => {
                                    c.on_warm_popup_hidden(kind, cx);
                                }
                            });
                        }
                    })
                    .detach();

                    let coord_ev = coord.clone();
                    let scale_for_ev = main_scale_hint.clone();
                    cx.spawn(async move |cx| {
                        while let Some(ev) = event_rx.recv().await {
                            let c = coord_ev.clone();
                            let scale = scale_for_ev.get();
                            cx.update(|cx| c.handle_event(ev, scale, cx));
                        }
                    })
                    .detach();

                    // Ensure OS-level quit (Cmd+Q / OTA QuitApp) also removes the tray icon
                    // immediately and stops any owned local service (or any local service when
                    // an OTA update is staged to swap binaries on exit).
                    let coord_quit = coord.clone();
                    cx.on_app_quit(move |cx| {
                        let already = coord_quit.quit_started.replace(true);
                        coord_quit.explicit_quit.store(true, Ordering::SeqCst);
                        coord_quit.single_instance_release.release();
                        coord_quit.destroy_all_popups(cx);
                        coord_quit.hide_main_window_to_tray(cx);
                        let _ = coord_quit.native_tray.borrow_mut().take();
                        let sync = coord_quit.sync.clone();
                        let dirs = coord_quit.dirs.clone();
                        let bg = cx.background_executor().clone();
                        async move {
                            if !already {
                                bg.spawn(async move {
                                    let pending_ota = zenpie_desktop::updater::has_pending_update(
                                        &dirs.data,
                                        env!("CARGO_PKG_VERSION"),
                                    );
                                    if pending_ota {
                                        let daemon_bin =
                                            zenpie_desktop::daemonctl::DaemonCtl::current_binary();
                                        zenpie_desktop::updater::drain_local_daemon_blocking(
                                            &dirs.runtime,
                                            daemon_bin.as_deref(),
                                            Duration::from_secs(10),
                                        );
                                        sync.shutdown_for_quit(
                                            QuitScope::UiOnly,
                                            Duration::from_secs(2),
                                        );
                                    } else {
                                        sync.shutdown_for_quit(
                                            QuitScope::OwnedOnly,
                                            Duration::from_secs(3),
                                        );
                                    }
                                })
                                .await;
                            }
                        }
                    })
                    .detach();

                    Some(coord)
                }
                Err(err) => {
                    tracing::warn!("系统托盘初始化失败（将降级为直接关闭退出）：{err}");
                    cx.set_quit_mode(QuitMode::Default);
                    if start_tray_headless && cx.graphical_environment().is_none() {
                        cx.request_windowing(WindowingRequest::Windowed(
                            GraphicalEnvironment::detect(),
                        ))
                        .detach();
                    }
                    None
                }
            }
        } else {
            None
        };

        #[cfg(not(any(target_os = "windows", target_os = "macos")))]
        let _ = (tray_runtime_enabled, start_tray_headless);

        // Open the main window immediately unless booted headless into system tray (`--minimized`
        // or macOS Login Item auto-launch).
        #[cfg(any(target_os = "windows", target_os = "macos"))]
        if start_tray_headless && let Some(coord) = &tray_coordinator {
            coord.schedule_idle_cleanup_if_needed(cx);
        } else {
            launcher.open_or_focus(None, !launched_minimized, tray_coordinator.clone(), cx);
        }
        #[cfg(not(any(target_os = "windows", target_os = "macos")))]
        launcher.open_or_focus(None, !launched_minimized, cx);

        let cmd_launcher = launcher.clone();
        #[cfg(any(target_os = "windows", target_os = "macos"))]
        let cmd_tray_coord = tray_coordinator.clone();
        cx.spawn(async move |cx| {
            while let Some(cmd) = window_cmd_rx.recv().await {
                let l = cmd_launcher.clone();
                #[cfg(any(target_os = "windows", target_os = "macos"))]
                let tc = cmd_tray_coord.clone();
                cx.update(|cx| match cmd {
                    WindowCommand::Focus | WindowCommand::Show => {
                        #[cfg(any(target_os = "windows", target_os = "macos"))]
                        l.open_or_focus(None, true, tc, cx);
                        #[cfg(not(any(target_os = "windows", target_os = "macos")))]
                        l.open_or_focus(None, true, cx);
                    }
                    WindowCommand::Hide =>
                    {
                        #[cfg(any(target_os = "windows", target_os = "macos"))]
                        if let Some(coord) = &tc {
                            coord.hide_main_window_to_tray(cx);
                        } else {
                            #[cfg(target_os = "macos")]
                            cx.hide();
                        }
                    }
                    WindowCommand::ToggleVisible => {
                        if l.main_window_handle.get().is_some() {
                            #[cfg(any(target_os = "windows", target_os = "macos"))]
                            if let Some(coord) = &tc {
                                coord.hide_main_window_to_tray(cx);
                            } else {
                                #[cfg(target_os = "macos")]
                                cx.hide();
                            }
                        } else {
                            #[cfg(any(target_os = "windows", target_os = "macos"))]
                            l.open_or_focus(None, true, tc, cx);
                            #[cfg(not(any(target_os = "windows", target_os = "macos")))]
                            l.open_or_focus(None, true, cx);
                        }
                    }
                });
            }
        })
        .detach();
        if let Some(after) = args.exit_after {
            cx.spawn(async move |cx| {
                cx.background_executor().timer(after).await;
                cx.update(|cx| cx.quit());
            })
            .detach();
        }
    });
    ExitCode::SUCCESS
}
