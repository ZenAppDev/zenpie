//! ZenPie 桌面应用运行时入口（由 `zenpie --gui` 或平台桌面启动器调用），基于 CPUI（Windows 托盘走 Win32 `Shell_NotifyIconW`，macOS 托盘走 `cpui-desktop`）。

mod launcher;
#[cfg(target_os = "macos")]
mod macos_backdrop;
#[cfg(target_os = "macos")]
mod macos_login_item;
#[cfg(target_os = "macos")]
mod macos_tray_anchor;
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

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use cpui::{App, AppControl, Ui, Waker, Window};
use tokio::sync::mpsc::UnboundedReceiver;
use zenpie_desktop::prefs::{DesktopPrefs, WindowPrefs};
use zenpie_desktop::shell::PageId;
use zenpie_desktop::tokens::{ThemeMode, size};
#[cfg(any(target_os = "windows", target_os = "macos"))]
use zenpie_desktop::tray::QuitScope;
use zenpie_desktop::tray::{CloseAction, CloseDecisionInput, decide_window_close};
#[cfg(any(target_os = "windows", target_os = "macos"))]
use zenpie_desktop::tray_memory::should_start_tray_headless;
use zenpie_desktop::ui::ShellView;
use zenpie_desktop::win_install::{self, SelfInstallOutcome, WindowCommand};

use self::launcher::build_main_window_options;
use self::single_instance::{
    DesktopSingleInstance, SingleInstanceRelease, acquire_desktop_instance,
    probe_daemon_preexisting, process_memory, signal_existing_instance, stop_owned_daemon_blocking,
};
#[cfg(any(target_os = "windows", target_os = "macos"))]
use self::tray_coordinator::{
    POPOVER_WINDOW_NAME, QUICK_MENU_WINDOW_NAME, TrayAction, TrayCoordinator,
};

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

struct DesktopApp {
    dirs: Option<zenpie_x::dirs::Dirs>,
    demo: bool,
    explicit_size: bool,
    explicit_theme: bool,
    initial_window: WindowPrefs,
    initial_theme: ThemeMode,
    initial_page: PageId,
    initial_drawer: bool,
    has_exit_after: bool,
    daemon_preexisting: bool,
    applied_notice: Option<String>,
    resume_page: Option<PageId>,
    shell: Option<ShellView>,
    window_cmd_rx: UnboundedReceiver<WindowCommand>,
    exit_after_done: Arc<AtomicBool>,
    explicit_quit: Arc<AtomicBool>,
    quit_in_progress: bool,
    quit_ready: Arc<AtomicBool>,
    single_instance_release: SingleInstanceRelease,
    waker_slot: Arc<RwLock<Option<Waker>>>,
    waker_wired: bool,
    hide_to_tray_pending: bool,
    #[cfg(any(target_os = "windows", target_os = "macos"))]
    tray: Option<TrayCoordinator>,
    #[cfg(windows)]
    icons_applied: bool,
}

impl DesktopApp {
    fn create_shell(&mut self, target_page: Option<PageId>) -> ShellView {
        let prefs = self.load_prefs();
        self.create_shell_with_prefs(target_page, &prefs)
    }

    fn create_shell_with_prefs(
        &mut self,
        target_page: Option<PageId>,
        prefs: &DesktopPrefs,
    ) -> ShellView {
        let theme = if self.shell.is_none() && self.resume_page.is_none() {
            self.initial_theme
        } else {
            prefs.theme_mode()
        };
        let page = target_page
            .or_else(|| self.resume_page.take())
            .unwrap_or_else(|| self.initial_page.clone());
        let mut view = ShellView::new(page, theme, self.initial_drawer);
        if !self.demo && !self.explicit_theme {
            view = view.with_preview_appearance(
                prefs.theme_preset,
                prefs.appearance_mode,
                prefs.accent,
                prefs.reduce_motion,
            );
        }
        if let Some(ver) = self.applied_notice.take() {
            view.set_ota_hint(Some(format!("已更新到 v{ver}")));
        }
        if self.demo {
            view = view.with_preview_live();
        } else {
            view.connect_local();
        }
        if let Ok(guard) = self.waker_slot.read()
            && let Some(waker) = guard.as_ref()
        {
            view.attach_waker(waker.clone());
        }
        view
    }

    fn load_prefs(&self) -> DesktopPrefs {
        if !self.demo
            && let Some(dirs) = self.dirs.as_ref()
        {
            DesktopPrefs::load(&dirs.config).0
        } else {
            DesktopPrefs::default()
        }
    }

    fn open_or_focus_main(&mut self, target_page: Option<PageId>, app: &mut AppControl<'_>) {
        #[cfg(any(target_os = "windows", target_os = "macos"))]
        if let Some(tray) = self.tray.as_mut() {
            tray.dismiss_for_main(app);
            tray.lifecycle.on_main_window_opening();
            tray.set_idle(false);
        }

        if app.windows().contains(&Window::MAIN) {
            if let Some(shell) = self.shell.as_mut()
                && let Some(page) = target_page
            {
                shell.navigate_to(page);
            }
            app.focus_window(Window::MAIN);
            #[cfg(windows)]
            win_window::bring_main_to_foreground();
            return;
        }

        let prefs = self.load_prefs();
        let win_prefs = if self.explicit_size {
            self.initial_window.clone()
        } else {
            prefs.window.clone()
        };
        let view = self.create_shell_with_prefs(target_page, &prefs);
        self.shell = Some(view);
        let opts = build_main_window_options(&prefs, &win_prefs, self.explicit_size, true);
        app.open_window(Window::MAIN, opts);
        #[cfg(windows)]
        {
            self.icons_applied = false;
        }
    }

    fn hide_main_to_tray(&mut self, app: &mut AppControl<'_>) {
        if let Some(mut shell) = self.shell.take() {
            self.resume_page = Some(shell.prepare_hide_to_tray());
        }
        if app.windows().contains(&Window::MAIN) {
            app.close_window(Window::MAIN);
        }
        #[cfg(windows)]
        win_window::clear_main_hwnd();
        #[cfg(not(windows))]
        win_window::set_non_win_visible(false);
        #[cfg(any(target_os = "windows", target_os = "macos"))]
        if let Some(tray) = self.tray.as_mut() {
            tray.lifecycle.on_main_window_closed();
            tray.set_idle(true);
        }
    }

    fn quit_app(&mut self, stop_daemon: bool, app: &mut AppControl<'_>) {
        if self.quit_in_progress {
            return;
        }
        self.quit_in_progress = true;
        self.explicit_quit.store(true, Ordering::SeqCst);
        self.single_instance_release.release();

        // 立刻关闭主窗口并释放 ShellView，确保主界面与悬浮窗在一帧内干净消失，
        // 同时让 session 后台线程及时断开 SSE 并释放本地服务子进程句柄。
        if let Some(mut shell) = self.shell.take() {
            if !stop_daemon {
                let _ = shell.prepare_hide_to_tray();
            }
            drop(shell);
        }
        if app.windows().contains(&Window::MAIN) {
            app.close_window(Window::MAIN);
        }
        #[cfg(windows)]
        win_window::clear_main_hwnd();
        #[cfg(not(windows))]
        win_window::set_non_win_visible(false);

        #[cfg(any(target_os = "windows", target_os = "macos"))]
        if let Some(tray) = self.tray.as_mut() {
            let scope = if stop_daemon {
                QuitScope::All
            } else {
                QuitScope::UiOnly
            };
            tray.begin_quit(scope, app, Arc::clone(&self.quit_ready));
            return;
        }

        let drain_for_ota = zenpie_desktop::updater::is_ota_apply_in_progress();
        if (drain_for_ota || (stop_daemon && !self.daemon_preexisting))
            && let Some(dirs) = self.dirs.as_ref()
        {
            let runtime = dirs.runtime.clone();
            let quit_ready = Arc::clone(&self.quit_ready);
            let waker = app.waker();
            if std::thread::Builder::new()
                .name("zenpie-quit".into())
                .spawn(move || {
                    stop_owned_daemon_blocking(&runtime);
                    quit_ready.store(true, Ordering::SeqCst);
                    waker.wake();
                })
                .is_ok()
            {
                return;
            }
            stop_owned_daemon_blocking(&dirs.runtime);
        }
        self.quit_ready.store(true, Ordering::SeqCst);
        app.quit();
    }
}

impl App for DesktopApp {
    fn ui(&mut self, ui: &mut Ui<'_>) {
        let win = ui.window();
        if win == Window::MAIN {
            #[cfg(windows)]
            if !self.icons_applied {
                self.icons_applied = true;
                win_window::capture_main_hwnd();
                win_shell::apply_process_window_icons();
            }
            if let Some(shell) = self.shell.as_mut() {
                shell.render_ui(ui);
            }
            return;
        }

        #[cfg(any(target_os = "windows", target_os = "macos"))]
        if let Some(tray) = self.tray.as_mut() {
            if win == Window::named(POPOVER_WINDOW_NAME) {
                tray.render_popover(ui);
            } else if win == Window::named(QUICK_MENU_WINDOW_NAME) {
                tray.render_quick_menu(ui);
            }
        }
    }

    fn close_requested(&mut self, window: Window) -> bool {
        if window != Window::MAIN {
            return true;
        }
        let close_to_tray_pref = self
            .shell
            .as_ref()
            .map(ShellView::close_to_tray)
            .unwrap_or_else(|| self.load_prefs().close_to_tray);
        #[cfg(any(target_os = "windows", target_os = "macos"))]
        let tray_active = self.tray.as_ref().is_some_and(TrayCoordinator::has_tray);
        #[cfg(not(any(target_os = "windows", target_os = "macos")))]
        let tray_active = false;

        let decision = decide_window_close(CloseDecisionInput {
            explicit_quit: self.explicit_quit.load(Ordering::SeqCst),
            demo_mode: self.demo,
            has_exit_after: self.has_exit_after,
            supports_tray: tray_active,
            close_to_tray_pref,
        });
        match decision {
            CloseAction::HideToTray => {
                self.hide_to_tray_pending = true;
                if let Some(mut shell) = self.shell.take() {
                    self.resume_page = Some(shell.prepare_hide_to_tray());
                }
                true
            }
            CloseAction::AllowClose => {
                self.explicit_quit.store(true, Ordering::SeqCst);
                true
            }
        }
    }

    fn update(&mut self, app: &mut AppControl<'_>) {
        if !self.waker_wired {
            self.waker_wired = true;
            let waker = app.waker();
            if let Ok(mut guard) = self.waker_slot.write() {
                *guard = Some(waker.clone());
            }
            win_window::attach_waker(waker.clone());
            if let Some(shell) = self.shell.as_mut() {
                shell.attach_waker(waker.clone());
            }
            #[cfg(any(target_os = "windows", target_os = "macos"))]
            if let Some(tray) = self.tray.as_mut() {
                let ok = tray.ensure_tray_initialized(waker);
                #[cfg(windows)]
                win_window::set_tray_destroys_main(ok);
                if !ok && !app.windows().contains(&Window::MAIN) {
                    self.open_or_focus_main(None, app);
                }
            }
        }

        if self.quit_ready.load(Ordering::SeqCst) {
            app.quit();
            return;
        }
        if self.quit_in_progress {
            return;
        }

        if self.exit_after_done.load(Ordering::SeqCst) {
            self.quit_app(false, app);
            return;
        }

        if let Some(shell) = self.shell.as_mut() {
            shell.poll_updates();
            if shell.take_quit_request() {
                self.quit_app(false, app);
                return;
            }
        }

        if self.hide_to_tray_pending {
            self.hide_to_tray_pending = false;
            #[cfg(windows)]
            win_window::clear_main_hwnd();
            #[cfg(not(windows))]
            win_window::set_non_win_visible(false);
            #[cfg(any(target_os = "windows", target_os = "macos"))]
            if let Some(tray) = self.tray.as_mut() {
                tray.lifecycle.on_main_window_closed();
                tray.set_idle(true);
            }
        }

        if app.reopened() {
            #[cfg(any(target_os = "windows", target_os = "macos"))]
            let allow_reopen = native_tray::should_show_main_on_reopen();
            #[cfg(not(any(target_os = "windows", target_os = "macos")))]
            let allow_reopen = true;
            if allow_reopen {
                self.open_or_focus_main(None, app);
            }
        }

        let mut pending_cmds = Vec::new();
        while let Ok(cmd) = self.window_cmd_rx.try_recv() {
            pending_cmds.push(cmd);
        }
        for cmd in pending_cmds {
            match cmd {
                WindowCommand::Show | WindowCommand::Focus => {
                    self.open_or_focus_main(None, app);
                }
                WindowCommand::Hide => {
                    self.hide_main_to_tray(app);
                }
                WindowCommand::ToggleVisible => {
                    if app.is_window_visible(Window::MAIN) {
                        self.hide_main_to_tray(app);
                    } else {
                        self.open_or_focus_main(None, app);
                    }
                }
            }
        }

        #[cfg(any(target_os = "windows", target_os = "macos"))]
        let tray_actions = self.tray.as_mut().map(|t| t.poll(app)).unwrap_or_default();
        #[cfg(any(target_os = "windows", target_os = "macos"))]
        for action in tray_actions {
            match action {
                TrayAction::OpenMain(page) => self.open_or_focus_main(page, app),
                TrayAction::OpenAgent(agent_id) => {
                    self.open_or_focus_main(Some(PageId::Agents), app);
                    if let Some(shell) = self.shell.as_mut() {
                        shell.navigate_to_agent(agent_id);
                    }
                }
                TrayAction::OpenTrace(request_id) => {
                    self.open_or_focus_main(Some(PageId::Requests), app);
                    if let Some(shell) = self.shell.as_mut() {
                        shell.navigate_to_trace(request_id);
                    }
                }
                TrayAction::QuitUiOnly => {
                    self.quit_app(false, app);
                    return;
                }
                TrayAction::QuitAll => {
                    self.quit_app(true, app);
                    return;
                }
                TrayAction::QuitForUpdate => {
                    self.quit_app(false, app);
                    return;
                }
            }
        }

        #[cfg(any(target_os = "windows", target_os = "macos"))]
        let keep_in_tray = self.tray.as_ref().is_some_and(TrayCoordinator::has_tray)
            && !self.explicit_quit.load(Ordering::SeqCst);
        #[cfg(not(any(target_os = "windows", target_os = "macos")))]
        let keep_in_tray = false;

        if app.windows().is_empty() && !keep_in_tray {
            self.quit_app(true, app);
        }
    }
}

pub(crate) fn run_gui(home: Option<PathBuf>, args: GuiArgs) -> ExitCode {
    if let Some(ref h) = home {
        apply_explicit_home_env(h);
    }
    crate::apply_standard_unix_path_env();

    #[cfg(windows)]
    if std::env::var_os("CARGO").is_some() {
        crate::win_console::attach_parent_console();
    }

    process_memory::register_hooks();
    win_window::register_backdrop_hook();

    #[cfg(windows)]
    {
        win_shell::register_backends();
        win_tray_anchor::register_probe();
    }
    #[cfg(target_os = "macos")]
    {
        macos_login_item::register_hooks();
        macos_tray_anchor::register_probe();
    }

    let resolved_dirs = match home.as_deref() {
        Some(h) => Some(zenpie_x::dirs::Dirs::under(h)),
        None => zenpie_x::dirs::Dirs::resolve(None).ok(),
    };

    let _log_guard = resolved_dirs.as_ref().map(|dirs| {
        zenpie_x::logging::init_file_logging(&dirs.logs, "zenpie-gui", cfg!(debug_assertions))
    });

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

    #[cfg(target_os = "macos")]
    let launched_minimized = args.minimized || macos_login_item::launched_as_login_item();
    #[cfg(not(target_os = "macos"))]
    let launched_minimized = args.minimized;

    win_install::set_started_minimized(launched_minimized);
    let window_cmd_rx = win_window::init_window_control(launched_minimized);

    let saved_prefs = if !args.demo
        && let Some(dirs) = resolved_dirs.as_ref()
    {
        DesktopPrefs::load(&dirs.config).0
    } else {
        DesktopPrefs::default()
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
        WindowPrefs {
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
    #[cfg(any(target_os = "windows", target_os = "macos"))]
    let start_tray_headless =
        should_start_tray_headless(true, tray_runtime_enabled, launched_minimized);
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    let start_tray_headless = false;

    tracing::info!(
        version = env!("CARGO_PKG_VERSION"),
        minimized = launched_minimized,
        demo = args.demo,
        tray_enabled = tray_runtime_enabled,
        start_tray_headless,
        "zenpie cpui gui starting"
    );

    let explicit_quit = Arc::new(AtomicBool::new(false));
    let exit_after_done = Arc::new(AtomicBool::new(false));
    let waker_slot: Arc<RwLock<Option<Waker>>> = Arc::new(RwLock::new(None));

    if let Some(delay) = args.exit_after {
        let done = Arc::clone(&exit_after_done);
        let slot = Arc::clone(&waker_slot);
        std::thread::spawn(move || {
            std::thread::sleep(delay);
            done.store(true, Ordering::SeqCst);
            if let Ok(guard) = slot.read()
                && let Some(waker) = guard.as_ref()
            {
                waker.wake();
            }
        });
    }

    #[cfg(any(target_os = "windows", target_os = "macos"))]
    let tray = if tray_runtime_enabled && let Some(dirs) = resolved_dirs.clone() {
        Some(TrayCoordinator::new(
            dirs,
            Arc::clone(&explicit_quit),
            single_instance_release.clone(),
            daemon_preexisting,
            start_tray_headless,
            Arc::clone(&waker_slot),
        ))
    } else {
        None
    };

    let options = build_main_window_options(
        &saved_prefs,
        &initial_window,
        explicit_size,
        !start_tray_headless,
    );

    let mut desktop_app = DesktopApp {
        dirs: resolved_dirs,
        demo: args.demo,
        explicit_size,
        explicit_theme: args.theme.is_some(),
        initial_window,
        initial_theme,
        initial_page,
        initial_drawer: args.drawer,
        has_exit_after: args.exit_after.is_some(),
        daemon_preexisting,
        applied_notice,
        resume_page: None,
        shell: None,
        window_cmd_rx,
        exit_after_done,
        explicit_quit,
        quit_in_progress: false,
        quit_ready: Arc::new(AtomicBool::new(false)),
        single_instance_release,
        waker_slot,
        waker_wired: false,
        hide_to_tray_pending: false,
        #[cfg(any(target_os = "windows", target_os = "macos"))]
        tray,
        #[cfg(windows)]
        icons_applied: false,
    };

    if !start_tray_headless {
        let shell = desktop_app.create_shell(None);
        desktop_app.shell = Some(shell);
    }

    let run_result = if start_tray_headless {
        cpui::run_in_background(options, desktop_app)
    } else {
        cpui::run(options, desktop_app)
    };

    if let Err(err) = run_result {
        tracing::error!("zenpie cpui gui exited with error: {err}");
        eprintln!("zenpie: 桌面界面启动失败：{err}");
        return ExitCode::FAILURE;
    }

    ExitCode::SUCCESS
}
