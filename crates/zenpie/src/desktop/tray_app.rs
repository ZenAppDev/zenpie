use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};

use cpui::{App, AppControl, Options, Ui, Waker, Window};
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};
use zenpie_desktop::prefs::DesktopPrefs;
use zenpie_desktop::shell::PageId;
use zenpie_desktop::tray::QuitScope;

use super::launcher::build_tray_base_options;
use super::process_link::{open_main_window_async, quit_gui_async};
use super::single_instance::{
    TrayCommand, acquire_tray_instance, probe_daemon_preexisting, quiesce_gui_async,
};
use super::tray_coordinator::{
    POPOVER_WINDOW_NAME, QUICK_MENU_WINDOW_NAME, TrayAction, TrayCoordinator,
};

struct TrayApp {
    dirs: zenpie_x::dirs::Dirs,
    home: Option<PathBuf>,
    tray: TrayCoordinator,
    tray_cmd_rx: UnboundedReceiver<TrayCommand>,
    quit_ready: Arc<AtomicBool>,
    waker_slot: Arc<RwLock<Option<Waker>>>,
    waker_wired: bool,
    #[cfg(target_os = "macos")]
    activation_applied: bool,
    #[cfg(target_os = "macos")]
    previous_frontmost_pid: Option<i32>,
}

impl App for TrayApp {
    fn ui(&mut self, ui: &mut Ui<'_>) {
        let win = ui.window();
        if win == Window::named(POPOVER_WINDOW_NAME) {
            self.tray.render_popover(ui);
        } else if win == Window::named(QUICK_MENU_WINDOW_NAME) {
            self.tray.render_quick_menu(ui);
        }
    }

    fn update(&mut self, app: &mut AppControl<'_>) {
        if !self.waker_wired {
            self.waker_wired = true;
            let waker = app.waker();
            if let Ok(mut guard) = self.waker_slot.write() {
                *guard = Some(waker.clone());
            }
            if !self.tray.ensure_tray_initialized(waker) {
                eprintln!("zenpie: 系统托盘图标初始化失败，已切换打开主界面");
                open_main_window_async(
                    self.home.clone(),
                    self.dirs.runtime.clone(),
                    None,
                    None,
                    None,
                );
                app.quit();
                return;
            }
        }

        #[cfg(target_os = "macos")]
        {
            super::macos_activation::ensure_accessory();
            if app.windows().contains(&Window::named(POPOVER_WINDOW_NAME)) {
                super::macos_activation::configure_popover_windows();
            }
            if !self.activation_applied {
                self.activation_applied = true;
                super::macos_activation::allow_tray_activation();
                if let Some(pid) = self.previous_frontmost_pid
                    && pid != std::process::id() as i32
                    && super::macos_activation::frontmost_pid() == Some(std::process::id() as i32)
                {
                    super::macos_activation::activate_pid(pid);
                }
            }
        }

        if self.quit_ready.load(Ordering::SeqCst) {
            app.quit();
            return;
        }

        while let Ok(cmd) = self.tray_cmd_rx.try_recv() {
            match cmd {
                TrayCommand::Quit => {
                    self.tray.shutdown_now(app);
                    app.quit();
                    return;
                }
                TrayCommand::QuiesceForUpdate => {
                    self.tray
                        .begin_quit(QuitScope::UiOnly, app, Arc::clone(&self.quit_ready));
                    return;
                }
                TrayCommand::OtaChanged => {
                    self.tray.notify_ota_changed();
                }
            }
        }

        if app.reopened() && super::native_tray::should_show_main_on_reopen() {
            open_main_window_async(
                self.home.clone(),
                self.dirs.runtime.clone(),
                None,
                None,
                None,
            );
        }

        for action in self.tray.poll(app) {
            match action {
                TrayAction::OpenMain(page) => {
                    open_main_window_async(
                        self.home.clone(),
                        self.dirs.runtime.clone(),
                        page,
                        None,
                        None,
                    );
                }
                TrayAction::OpenAgent(agent_id) => {
                    open_main_window_async(
                        self.home.clone(),
                        self.dirs.runtime.clone(),
                        Some(PageId::Agents),
                        Some(agent_id),
                        None,
                    );
                }
                TrayAction::OpenTrace(request_id) => {
                    open_main_window_async(
                        self.home.clone(),
                        self.dirs.runtime.clone(),
                        Some(PageId::Requests),
                        None,
                        Some(request_id),
                    );
                }
                TrayAction::QuitUiOnly => {
                    quit_gui_async(self.dirs.runtime.clone());
                    self.tray
                        .begin_quit(QuitScope::UiOnly, app, Arc::clone(&self.quit_ready));
                }
                TrayAction::QuitAll => {
                    quit_gui_async(self.dirs.runtime.clone());
                    self.tray
                        .begin_quit(QuitScope::All, app, Arc::clone(&self.quit_ready));
                }
                TrayAction::QuitForUpdate => {
                    quiesce_gui_async(self.dirs.runtime.clone());
                    self.tray
                        .begin_quit(QuitScope::UiOnly, app, Arc::clone(&self.quit_ready));
                }
            }
        }
    }
}

fn ensure_default_autostart(dirs: &zenpie_x::dirs::Dirs, exe: &std::path::Path) {
    let marker = dirs.config.join("tray-autostart-default-v1");
    let cfg = zenpie_desktop::win_install::autostart_desktop_config(exe);
    if marker.is_file() {
        if zenpie_x::autostart::is_enabled(&cfg).unwrap_or(false) {
            let _ = zenpie_x::autostart::enable(&cfg);
        }
        return;
    }
    let _ = zenpie_x::autostart::enable(&cfg);
    let _ = zenpie_x::atomic_write(&marker, b"1");
}

pub(crate) fn run_tray(home: Option<PathBuf>) -> ExitCode {
    if let Some(ref h) = home {
        super::apply_explicit_home_env(h);
    }
    crate::apply_standard_unix_path_env();
    super::register_memory_hooks();
    super::win_window::register_backdrop_hook();

    #[cfg(windows)]
    super::win_tray_anchor::register_probe();
    #[cfg(target_os = "macos")]
    super::macos_tray_anchor::register_probe();

    let dirs = match home.as_deref() {
        Some(h) => zenpie_x::dirs::Dirs::under(h),
        None => match zenpie_x::dirs::Dirs::resolve(None) {
            Ok(d) => d,
            Err(e) => {
                eprintln!("zenpie: 无法解析数据目录：{e}");
                return ExitCode::FAILURE;
            }
        },
    };
    let _log_guard =
        zenpie_x::logging::init_file_logging(&dirs.logs, "zenpie-tray", cfg!(debug_assertions));

    let waker_slot: Arc<RwLock<Option<Waker>>> = Arc::new(RwLock::new(None));
    let (tray_cmd_tx, tray_cmd_rx) = unbounded_channel();
    let _instance_guard = match acquire_tray_instance(&dirs.runtime, &tray_cmd_tx, &waker_slot) {
        Ok(Some(guard)) => guard,
        Ok(None) => return ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("zenpie: 绑定托盘单实例失败：{e}");
            return ExitCode::FAILURE;
        }
    };

    let exe = match std::env::current_exe() {
        Ok(p) => zenpie_x::ota::resolve_main_app_exe(&p),
        Err(e) => {
            eprintln!("zenpie: 无法确定当前可执行文件路径：{e}");
            return ExitCode::FAILURE;
        }
    };
    let _ = zenpie_x::ota::PendingHealth::confirm_healthy(&dirs.data, env!("CARGO_PKG_VERSION"));
    if !zenpie_desktop::updater::DesktopUpdater::auto_disabled() {
        match zenpie_desktop::updater::DesktopUpdater::startup_reconcile(
            &dirs.data,
            env!("CARGO_PKG_VERSION"),
            &exe,
        ) {
            zenpie_x::ota::PendingUpdate::Armed(_) => return ExitCode::SUCCESS,
            zenpie_x::ota::PendingUpdate::Applied(ver) => {
                tracing::info!(version = %ver, "本地托盘已完成版本更新");
            }
            zenpie_x::ota::PendingUpdate::None => {}
        }
        if let Err(e) = zenpie_desktop::daemonctl::align_running_daemon_version_blocking(
            &dirs,
            &exe,
            env!("CARGO_PKG_VERSION"),
            zenpie_desktop::daemonctl::DEFAULT_STOP_TIMEOUT,
        ) {
            tracing::warn!("启动时对齐本地服务版本未完成：{e}");
        }
    }

    ensure_default_autostart(&dirs, &exe);

    let daemon_preexisting = probe_daemon_preexisting(&dirs.runtime);
    let prefs = DesktopPrefs::load(&dirs.config).0;

    #[cfg(target_os = "macos")]
    let previous_frontmost_pid = {
        let prev = super::macos_activation::frontmost_pid();
        super::macos_activation::lock_tray_accessory_mode();
        prev
    };

    let tray = TrayCoordinator::new(
        dirs.clone(),
        daemon_preexisting,
        true,
        Arc::clone(&waker_slot),
    );
    let quit_ready = Arc::new(AtomicBool::new(false));
    let app = TrayApp {
        dirs,
        home,
        tray,
        tray_cmd_rx,
        quit_ready,
        waker_slot,
        waker_wired: false,
        #[cfg(target_os = "macos")]
        activation_applied: false,
        #[cfg(target_os = "macos")]
        previous_frontmost_pid,
    };

    tracing::info!(
        version = env!("CARGO_PKG_VERSION"),
        daemon_preexisting,
        "zenpie tray process starting"
    );

    let options: Options = build_tray_base_options(&prefs);
    if let Err(err) = cpui::run_in_background(options, app) {
        tracing::error!("zenpie tray event loop exited with error: {err}");
        eprintln!("zenpie: 系统托盘启动失败：{err}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}
