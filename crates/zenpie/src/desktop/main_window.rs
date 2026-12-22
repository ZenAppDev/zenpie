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
use zenpie_desktop::ui::ShellView;
use zenpie_desktop::win_install::{self, SelfInstallOutcome};

use super::launcher::build_main_window_options;
use super::process_link;
use super::single_instance::{
    GuiCommand, GuiIpcRequest, InstanceGuard, SingleInstanceRelease, acquire_gui_instance,
    align_running_tray_version, signal_tray_quiesce,
};
#[cfg(windows)]
use super::win_shell;
use super::win_window;

#[derive(Debug, Default, PartialEq)]
pub(crate) struct GuiArgs {
    pub(crate) page: Option<PageId>,
    pub(crate) theme: Option<ThemeMode>,
    pub(crate) drawer: bool,
    pub(crate) size: Option<(f32, f32)>,
    pub(crate) exit_after: Option<Duration>,
    pub(crate) demo: bool,
    pub(crate) agent: Option<String>,
    pub(crate) trace: Option<String>,
}

impl GuiArgs {
    pub(crate) fn from_cli(cli: &crate::Cli) -> Result<Self, String> {
        let page = match cli.page.as_deref() {
            Some(v) => Some(PageId::parse(v).ok_or_else(|| format!("未知页面 `{v}`"))?),
            None => None,
        };
        let theme = match cli.theme.as_deref() {
            Some("light") => Some(ThemeMode::Light),
            Some("dark") => Some(ThemeMode::Dark),
            Some(other) => return Err(format!("未知主题 `{other}`")),
            None => None,
        };
        let size = match cli.size.as_deref() {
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
            drawer: cli.drawer,
            size,
            exit_after: cli.exit_after_ms.map(Duration::from_millis),
            demo: cli.demo,
            agent: cli.agent.clone(),
            trace: cli.trace.clone(),
        })
    }

    fn initial_open_request(&self) -> GuiIpcRequest {
        let page = self.page.as_ref().map(PageId::as_key);
        if page.is_some() || self.agent.is_some() || self.trace.is_some() {
            GuiIpcRequest::open(page, self.agent.clone(), self.trace.clone())
        } else {
            GuiIpcRequest::focus()
        }
    }
}

struct DesktopApp {
    dirs: Option<zenpie_x::dirs::Dirs>,
    demo: bool,
    explicit_theme: bool,
    initial_theme: ThemeMode,
    initial_page: PageId,
    initial_drawer: bool,
    initial_agent: Option<String>,
    initial_trace: Option<String>,
    shell: Option<ShellView>,
    gui_cmd_rx: UnboundedReceiver<GuiCommand>,
    exit_after_done: Arc<AtomicBool>,
    single_instance_release: SingleInstanceRelease,
    waker_slot: Arc<RwLock<Option<Waker>>>,
    waker_wired: bool,
    #[cfg(windows)]
    icons_applied: bool,
}

impl DesktopApp {
    fn create_initial_shell(&mut self, prefs: &DesktopPrefs) -> ShellView {
        let mut view = ShellView::new(
            self.initial_page.clone(),
            self.initial_theme,
            self.initial_drawer,
        );
        if !self.demo && !self.explicit_theme {
            view = view.with_preview_appearance(
                prefs.theme_preset,
                prefs.appearance_mode,
                prefs.accent,
                prefs.reduce_motion,
            );
        }
        if self.demo {
            view = view.with_preview_live();
        } else {
            view.connect_local();
        }
        if let Some(agent) = self.initial_agent.take() {
            view.navigate_to_agent(agent);
        }
        if let Some(trace) = self.initial_trace.take() {
            view.navigate_to_trace(trace);
        }
        if let Ok(guard) = self.waker_slot.read()
            && let Some(waker) = guard.as_ref()
        {
            view.attach_waker(waker.clone());
        }
        view
    }

    fn focus_main_window(
        &mut self,
        page: Option<PageId>,
        agent: Option<String>,
        trace: Option<String>,
        app: &mut AppControl<'_>,
    ) {
        #[cfg(target_os = "macos")]
        {
            super::macos_activation::set_regular();
            super::macos_activation::activate_app();
        }
        if app.windows().contains(&Window::MAIN) {
            if let Some(shell) = self.shell.as_mut() {
                if let Some(page) = page {
                    shell.navigate_to(page);
                }
                if let Some(agent) = agent {
                    shell.navigate_to_agent(agent);
                }
                if let Some(trace) = trace {
                    shell.navigate_to_trace(trace);
                }
            }
            app.focus_window(Window::MAIN);
            #[cfg(windows)]
            win_window::bring_main_to_foreground();
        }
    }

    fn persist_shell(&mut self) {
        if let Some(mut shell) = self.shell.take()
            && !self.demo
            && let Some(dirs) = self.dirs.as_ref()
        {
            shell.save_session_on_close(&dirs.config);
        }
    }

    fn quit_app(&mut self, app: &mut AppControl<'_>) {
        self.persist_shell();
        self.single_instance_release.release();
        app.quit();
    }
}

impl App for DesktopApp {
    fn ui(&mut self, ui: &mut Ui<'_>) {
        if ui.window() != Window::MAIN {
            return;
        }
        #[cfg(windows)]
        if !self.icons_applied {
            self.icons_applied = true;
            win_window::capture_main_hwnd();
            win_shell::apply_process_window_icons();
        }
        if let Some(shell) = self.shell.as_mut() {
            shell.render_ui(ui);
        }
    }

    fn close_requested(&mut self, window: Window) -> bool {
        if window == Window::MAIN {
            self.persist_shell();
            self.single_instance_release.release();
        }
        true
    }

    fn update(&mut self, app: &mut AppControl<'_>) {
        if !self.waker_wired {
            self.waker_wired = true;
            let waker = app.waker();
            if let Ok(mut guard) = self.waker_slot.write() {
                *guard = Some(waker.clone());
            }
            if let Some(shell) = self.shell.as_mut() {
                shell.attach_waker(waker);
            }
        }

        if app.reopened() {
            self.focus_main_window(None, None, None, app);
        }

        let mut commands = Vec::new();
        while let Ok(cmd) = self.gui_cmd_rx.try_recv() {
            commands.push(cmd);
        }
        for cmd in commands {
            match cmd {
                GuiCommand::Focus => self.focus_main_window(None, None, None, app),
                GuiCommand::Open { page, agent, trace } => {
                    self.focus_main_window(page, agent, trace, app)
                }
                GuiCommand::Quit | GuiCommand::QuiesceForUpdate => {
                    self.quit_app(app);
                    return;
                }
                GuiCommand::OtaChanged => {}
            }
        }

        if self.exit_after_done.load(Ordering::SeqCst) {
            self.quit_app(app);
            return;
        }

        if let Some(shell) = self.shell.as_mut() {
            shell.poll_updates();
            if shell.take_quit_request() {
                let ota_applying = zenpie_desktop::updater::is_ota_apply_in_progress();
                if ota_applying
                    && let Some(dirs) = self.dirs.as_ref()
                    && !signal_tray_quiesce(&dirs.runtime)
                {
                    process_link::signal_tray_quit(&dirs.runtime);
                }
                self.quit_app(app);
                return;
            }
        }

        if app.windows().is_empty() {
            self.quit_app(app);
        }
    }
}

pub(crate) fn run_gui(home: Option<PathBuf>, args: GuiArgs) -> ExitCode {
    if let Some(ref h) = home {
        super::apply_explicit_home_env(h);
    }
    crate::apply_standard_unix_path_env();

    #[cfg(windows)]
    if std::env::var_os("CARGO").is_some() {
        crate::win_console::attach_parent_console();
    }

    super::register_memory_hooks();
    win_window::register_backdrop_hook();

    #[cfg(windows)]
    win_shell::register_backends();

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
            super::single_instance::signal_existing_gui,
        ) {
            SelfInstallOutcome::InstalledAndRelaunched { .. } => {
                return ExitCode::SUCCESS;
            }
            SelfInstallOutcome::FocusedExisting { .. } => {
                if let Some(dirs) = resolved_dirs.as_ref() {
                    process_link::ensure_tray_running(&dirs.runtime, home.as_deref());
                }
                return ExitCode::SUCCESS;
            }
            SelfInstallOutcome::FallbackInPlace(reason) => {
                tracing::warn!("Windows 自动安装未完成，已直接从当前目录启动：{reason}");
                eprintln!("zenpie: Windows 自动安装未完成，已直接从当前目录启动：{reason}");
            }
            SelfInstallOutcome::Skipped(_) => {}
        }
    }

    let saved_prefs = if !args.demo
        && let Some(dirs) = resolved_dirs.as_ref()
    {
        DesktopPrefs::load(&dirs.config).0
    } else {
        DesktopPrefs::default()
    };
    let initial_theme = args.theme.unwrap_or_else(|| saved_prefs.theme_mode());
    let initial_page = args
        .page
        .clone()
        .or_else(|| PageId::parse(&saved_prefs.last_page))
        .unwrap_or(PageId::Overview);
    let explicit_size = args.size.is_some();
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

    let waker_slot: Arc<RwLock<Option<Waker>>> = Arc::new(RwLock::new(None));
    let (gui_cmd_tx, gui_cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let mut _single_instance: Option<InstanceGuard> = None;
    if !args.demo
        && args.exit_after.is_none()
        && let Some(dirs) = resolved_dirs.as_ref()
    {
        let _ = dirs.ensure();
        let _ =
            zenpie_x::ota::PendingHealth::confirm_healthy(&dirs.data, env!("CARGO_PKG_VERSION"));
        if !zenpie_desktop::updater::DesktopUpdater::auto_disabled()
            && let Ok(exe) = std::env::current_exe()
        {
            match zenpie_desktop::updater::DesktopUpdater::startup_reconcile(
                &dirs.data,
                env!("CARGO_PKG_VERSION"),
                &exe,
            ) {
                zenpie_x::ota::PendingUpdate::Armed(_) => return ExitCode::SUCCESS,
                zenpie_x::ota::PendingUpdate::Applied(ver) => {
                    tracing::info!(version = %ver, "桌面主界面已完成版本更新");
                }
                zenpie_x::ota::PendingUpdate::None => {}
            }
        }
        align_running_tray_version(&dirs.runtime);
        process_link::ensure_tray_running(&dirs.runtime, home.as_deref());
        match acquire_gui_instance(
            &dirs.runtime,
            &gui_cmd_tx,
            &args.initial_open_request(),
            &waker_slot,
        ) {
            Ok(Some(guard)) => _single_instance = Some(guard),
            Ok(None) => return ExitCode::SUCCESS,
            Err(e) => {
                tracing::warn!("GUI 单实例检查未生效（将继续启动）：{e}");
            }
        }
    }

    let single_instance_release = _single_instance
        .as_ref()
        .map(InstanceGuard::release_handle)
        .unwrap_or_default();

    tracing::info!(
        version = env!("CARGO_PKG_VERSION"),
        demo = args.demo,
        page = %initial_page.as_key(),
        "zenpie main window process starting"
    );

    let exit_after_done = Arc::new(AtomicBool::new(false));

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

    #[cfg(target_os = "macos")]
    super::macos_activation::set_regular();

    let options = build_main_window_options(&saved_prefs, &initial_window, explicit_size, true);

    let mut desktop_app = DesktopApp {
        dirs: resolved_dirs,
        demo: args.demo,
        explicit_theme: args.theme.is_some(),
        initial_theme,
        initial_page,
        initial_drawer: args.drawer,
        initial_agent: args.agent.clone(),
        initial_trace: args.trace.clone(),
        shell: None,
        gui_cmd_rx,
        exit_after_done,
        single_instance_release,
        waker_slot,
        waker_wired: false,
        #[cfg(windows)]
        icons_applied: false,
    };
    let shell = desktop_app.create_initial_shell(&saved_prefs);
    desktop_app.shell = Some(shell);

    if let Err(err) = cpui::run(options, desktop_app) {
        tracing::error!("zenpie cpui gui exited with error: {err}");
        eprintln!("zenpie: 桌面界面启动失败：{err}");
        return ExitCode::FAILURE;
    }

    ExitCode::SUCCESS
}
