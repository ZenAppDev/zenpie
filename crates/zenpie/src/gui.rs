//! ZenPie 桌面应用运行时入口（由 `zenpie --gui` 或平台桌面启动器调用）。
//!
//! 严格遵循 `PRODUCT.md` 与 `ADR-0016` 单工作台 + 原生菜单托盘生命周期：
//! - 关闭窗口（`⌘W` / 窗口关闭按钮）：在可用原生托盘环境（macOS 菜单栏 / Windows 通知区）下释放重型
//!   GPUI 窗口并下发 `Command::CloseForTray`，保持轻量级 `zenpie serve` 后台运行，点击托盘或 Dock 随时重开；
//!   无可用托盘（如 Linux 无托盘环境、画廊或 `--exit-after-ms` 模式）时直接走完整退出流程，绝不隐藏到无法找回。
//! - 显式退出（`⌘Q` / 应用菜单 / Dock 菜单 / 托盘「退出 ZenPie」 / `StoreEvent::QuitRequested`）：
//!   优雅停止本机托管的 `zenpie serve`、清理托盘图标并退出桌面进程，确保零后台残留进程。

#[cfg(target_os = "macos")]
mod mac_tray;
#[cfg(target_os = "macos")]
mod mac_window_capture;
mod story_runner;
#[cfg(test)]
mod tests;
#[cfg(windows)]
mod win_icon;
#[cfg(windows)]
mod win_shell;
#[cfg(windows)]
mod win_tray;

use std::cell::RefCell;
use std::path::PathBuf;
use std::process::ExitCode;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use gpui_kit::component::TitleBar;
use gpui_kit::component::tooltip::TooltipDefaults;
use gpui_kit::*;
use tokio::sync::mpsc::UnboundedSender;
use zenpie_desktop::demo::DemoMode;
use zenpie_desktop::orrery::CameraPose;
use zenpie_desktop::tokens::{ThemeMode, size};
use zenpie_desktop::ui::{
    AppShell, AppShellOptions, DesktopStore, GalleryView, NavTab, bind_capabilities_keys,
    bind_models_keys, bind_plugins_keys, bind_runtime_console_keys, bind_shell_keys,
    bind_workbench_keys, parse_orrery_pose,
};
use zenpie_desktop::win_install::{self, SelfInstallOutcome, WindowCommand, WindowHooks};

actions!(
    zenpie_desktop,
    [
        ShowMainWindow,
        OpenWorkbench,
        OpenModels,
        OpenCapabilities,
        OpenPlugins,
        CloseWindow,
        QuitZenPie,
    ]
);

/// 原生托盘与单实例唤醒通道传递的高层动作。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TrayAction {
    ShowMainWindow,
    HideMainWindow,
    ToggleMainWindow,
    Quit,
}

static MAIN_WINDOW_VISIBLE: AtomicBool = AtomicBool::new(false);
static WINDOW_HOOK_TX: OnceLock<Mutex<Option<UnboundedSender<TrayAction>>>> = OnceLock::new();

fn dispatch_window_hook(cmd: WindowCommand) -> bool {
    let action = match cmd {
        WindowCommand::Focus | WindowCommand::Show => TrayAction::ShowMainWindow,
        WindowCommand::Hide => TrayAction::HideMainWindow,
        WindowCommand::ToggleVisible => TrayAction::ToggleMainWindow,
    };
    WINDOW_HOOK_TX
        .get()
        .and_then(|lock| lock.lock().ok())
        .and_then(|guard| guard.as_ref().map(|tx| tx.send(action).is_ok()))
        .unwrap_or(false)
}

fn is_window_hook_visible() -> bool {
    MAIN_WINDOW_VISIBLE.load(Ordering::SeqCst)
}

fn install_window_hooks(tx: UnboundedSender<TrayAction>) {
    let slot = WINDOW_HOOK_TX.get_or_init(|| Mutex::new(None));
    if let Ok(mut guard) = slot.lock() {
        *guard = Some(tx);
    }
    win_install::register_window_hooks(WindowHooks {
        dispatch: dispatch_window_hook,
        is_visible: is_window_hook_visible,
    });
}

/// 窗口关闭时的生命周期去向。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WindowCloseOutcome {
    /// 托盘可用：释放重型窗口并保持后台 `zenpie serve` 运行，等待托盘/Dock 唤醒重开。
    CloseToTray,
    /// 无可用托盘或处于画廊/冒烟退出模式：直接完整退出，避免窗口隐藏后无法找回。
    FullQuit,
}

/// 桌面端关闭窗口 / 托盘驻留 / 退出停网关决策策略（纯函数，可跨平台单测）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct LifecyclePolicy {
    pub(crate) tray_available: bool,
    pub(crate) is_demo: bool,
    pub(crate) is_gallery: bool,
    pub(crate) has_exit_after: bool,
}

impl LifecyclePolicy {
    /// 是否应尝试安装原生系统托盘图标（画廊模式与 `--exit-after-ms` 冒烟模式绝不挂托盘）。
    pub(crate) const fn should_init_tray(is_gallery: bool, has_exit_after: bool) -> bool {
        !is_gallery && !has_exit_after
    }

    /// 决定关闭主窗口时的行为：托盘驻留或完整退出。
    pub(crate) const fn on_window_close(self) -> WindowCloseOutcome {
        if self.tray_available && !self.is_gallery && !self.has_exit_after {
            WindowCloseOutcome::CloseToTray
        } else {
            WindowCloseOutcome::FullQuit
        }
    }

    /// 显式退出时是否应同步排空并停止本机托管的 `zenpie serve` 进程。
    pub(crate) const fn should_stop_local_daemon_on_quit(self) -> bool {
        !self.is_demo && !self.is_gallery && !self.has_exit_after
    }
}

/// 跨平台原生系统托盘封装（Linux 或不可用环境自动降级为 `is_available() == false`）。
struct NativeTray {
    #[cfg(target_os = "macos")]
    inner: Option<mac_tray::MacTray>,
    #[cfg(windows)]
    inner: Option<win_tray::WinTray>,
    #[cfg(not(any(target_os = "macos", windows)))]
    inner: Option<()>,
}

impl NativeTray {
    fn disabled() -> Self {
        Self { inner: None }
    }

    fn install(tx: UnboundedSender<TrayAction>) -> Self {
        #[cfg(target_os = "macos")]
        {
            Self {
                inner: mac_tray::MacTray::install(tx),
            }
        }
        #[cfg(windows)]
        {
            Self {
                inner: win_tray::WinTray::install(tx),
            }
        }
        #[cfg(not(any(target_os = "macos", windows)))]
        {
            let _ = tx;
            Self { inner: None }
        }
    }

    fn is_available(&self) -> bool {
        self.inner.is_some()
    }

    fn shutdown(&mut self) {
        #[cfg(any(target_os = "macos", windows))]
        if let Some(mut inner) = self.inner.take() {
            inner.shutdown();
        }
        #[cfg(not(any(target_os = "macos", windows)))]
        {
            self.inner = None;
        }
    }
}

/// 桌面端 `--gui` 启动参数。
#[derive(Debug, Default, PartialEq)]
pub(crate) struct GuiArgs {
    pub(crate) page: Option<NavTab>,
    pub(crate) theme: Option<ThemeMode>,
    pub(crate) orrery: Option<CameraPose>,
    pub(crate) size: Option<(f32, f32)>,
    pub(crate) exit_after: Option<Duration>,
    pub(crate) demo: bool,
    pub(crate) gallery: bool,
    pub(crate) worst_case: bool,
    pub(crate) minimized: bool,
    pub(crate) snapshot_dir: Option<PathBuf>,
    pub(crate) story_spec: Option<String>,
    pub(crate) watch_tokens: Option<PathBuf>,
}

fn parse_gui_page(raw: &str) -> Option<NavTab> {
    if let Some(tab) = NavTab::from_cli_str(raw) {
        return Some(tab);
    }
    // 兼容上游冒烟脚本中的页面别名
    match raw.trim().to_ascii_lowercase().as_str() {
        "overview" | "agents" | "usage" | "settings" => Some(NavTab::Workbench),
        s if s.starts_with("capability:") => Some(NavTab::Capabilities),
        _ => None,
    }
}

impl GuiArgs {
    #[expect(
        clippy::too_many_arguments,
        reason = "逐项接收 clap 解析出的 --gui 启动选项，避免引入多余中间结构"
    )]
    pub(crate) fn from_cli(
        page: Option<&str>,
        theme: Option<&str>,
        orrery: Option<&str>,
        _drawer: bool,
        size_raw: Option<&str>,
        exit_after_ms: Option<u64>,
        demo: bool,
        gallery: bool,
        worst_case: bool,
        minimized: bool,
        snapshot_dir: Option<PathBuf>,
        story: Option<&str>,
        watch_tokens: Option<PathBuf>,
    ) -> Result<Self, String> {
        let page = match page {
            Some(v) => Some(parse_gui_page(v).ok_or_else(|| {
                format!("未知页面 `{v}`，可选 workbench|models|capabilities|plugins")
            })?),
            None => None,
        };
        let theme = match theme {
            Some("light") => Some(ThemeMode::Light),
            Some("dark") => Some(ThemeMode::Dark),
            Some(other) => return Err(format!("未知主题 `{other}`")),
            None => None,
        };
        let orrery = match orrery {
            Some(v) => Some(
                parse_orrery_pose(v)
                    .ok_or_else(|| format!("未知天体仪姿态 `{v}`，可选 expanded|operational"))?,
            ),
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
        let story_spec = match story {
            Some(s) => {
                let _ = story_runner::parse_story_spec(s)?;
                Some(s.to_string())
            }
            None => None,
        };
        Ok(Self {
            page,
            theme,
            orrery,
            size,
            exit_after: exit_after_ms.map(Duration::from_millis),
            demo,
            gallery,
            worst_case,
            minimized,
            snapshot_dir,
            story_spec,
            watch_tokens,
        })
    }
}

struct DesktopSingleInstance {
    shutdown: Option<tokio::sync::oneshot::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Drop for DesktopSingleInstance {
    fn drop(&mut self) {
        if let Some(tx) = self.shutdown.take() {
            let _ = tx.send(());
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// 通知已运行的桌面单实例激活主窗口（供 Windows 自安装早检调用）。
fn signal_existing_instance(runtime: &std::path::Path) -> bool {
    let ep = zenpie_x::ipc::Endpoint::for_named(runtime, "zenpie-desktop");
    let Ok(rt) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    else {
        return false;
    };
    rt.block_on(async move {
        zenpie_x::ipc::call(&ep, br#"{"cmd":"focus"}"#)
            .await
            .is_ok()
    })
}

/// 抢占桌面端单实例端点（04-cicd-ota.md §5.5.4 第 3 步）。
/// 返回 `Ok(Some(guard))` 表示当前进程成为唯一实例；`Ok(None)` 表示已有实例在运行（已通知后可直接退出）。
fn acquire_desktop_instance(
    runtime: &std::path::Path,
    focus_tx: UnboundedSender<TrayAction>,
) -> std::io::Result<Option<DesktopSingleInstance>> {
    let ep = zenpie_x::ipc::Endpoint::for_named(runtime, "zenpie-desktop");
    let (ready_tx, ready_rx) = std::sync::mpsc::channel::<std::io::Result<bool>>();
    let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
    let ep_thread = ep.clone();
    let thread = std::thread::Builder::new()
        .name("zenpie-desktop-ipc".into())
        .spawn(move || {
            let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            else {
                let _ = ready_tx.send(Err(std::io::Error::other("创建单实例运行时失败")));
                return;
            };
            rt.block_on(async move {
                match zenpie_x::ipc::IpcServer::bind(&ep_thread).await {
                    Ok(server) => {
                        let _ = ready_tx.send(Ok(true));
                        let _ = server
                            .serve(
                                move |_req| {
                                    let _ = focus_tx.send(TrayAction::ShowMainWindow);
                                    async { br#"{"ok":"focused"}"#.to_vec() }
                                },
                                async {
                                    let _ = stop_rx.await;
                                },
                            )
                            .await;
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => {
                        let _ = zenpie_x::ipc::call(&ep_thread, br#"{"cmd":"focus"}"#).await;
                        let _ = ready_tx.send(Ok(false));
                    }
                    Err(e) => {
                        let _ = ready_tx.send(Err(e));
                    }
                }
            });
        })?;
    match ready_rx.recv() {
        Ok(Ok(true)) => Ok(Some(DesktopSingleInstance {
            shutdown: Some(stop_tx),
            thread: Some(thread),
        })),
        Ok(Ok(false)) => {
            let _ = thread.join();
            Ok(None)
        }
        Ok(Err(e)) => {
            let _ = thread.join();
            Err(e)
        }
        Err(_) => {
            let _ = thread.join();
            Err(std::io::Error::other("单实例监听线程提前退出"))
        }
    }
}

struct PendingSnapshotJob {
    dir: PathBuf,
    spec: String,
    steps: Vec<story_runner::StoryStep>,
}

/// 运行期主窗口与托盘共享状态（单线程 GPUI 主循环持有）。
struct RuntimeState {
    policy: LifecyclePolicy,
    tray: NativeTray,
    active_window: Option<AnyWindowHandle>,
    active_shell: Option<Entity<AppShell>>,
    active_store: Option<Entity<DesktopStore>>,
    opening_window: bool,
    explicit_quit: bool,
    daemon_stopped: bool,
    window_prefs: zenpie_desktop::prefs::WindowPrefs,
    explicit_size: bool,
    shell_options: AppShellOptions,
    is_demo_launch: bool,
    worst_case: bool,
    last_tab: NavTab,
    pending_snapshot: Option<PendingSnapshotJob>,
}

fn build_window_options(
    window_prefs: &zenpie_desktop::prefs::WindowPrefs,
    explicit_size: bool,
    cx: &App,
) -> WindowOptions {
    let mut win_prefs = window_prefs.clone();
    if !explicit_size {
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
    let window_bounds = if win_prefs.maximized && !explicit_size {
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
        titlebar: Some(TitlebarOptions {
            title: Some("ZenPie".into()),
            appears_transparent: true,
            traffic_light_position: Some(point(px(12.), px(15.))),
        }),
        ..TitleBar::window_options()
    }
}

fn install_native_menus(cx: &mut App) {
    #[cfg(target_os = "macos")]
    cx.bind_keys([
        KeyBinding::new("cmd-q", QuitZenPie, None),
        KeyBinding::new("cmd-w", CloseWindow, None),
    ]);
    #[cfg(not(target_os = "macos"))]
    cx.bind_keys([
        KeyBinding::new("ctrl-q", QuitZenPie, None),
        KeyBinding::new("ctrl-w", CloseWindow, None),
    ]);

    cx.set_menus(vec![Menu::new("ZenPie").items(vec![
        MenuItem::action("显示 ZenPie 主窗口", ShowMainWindow),
        MenuItem::separator(),
        MenuItem::action("工作台", OpenWorkbench),
        MenuItem::action("模型", OpenModels),
        MenuItem::action("能力", OpenCapabilities),
        MenuItem::action("插件", OpenPlugins),
        MenuItem::separator(),
        MenuItem::action("关闭窗口", CloseWindow),
        MenuItem::action("退出 ZenPie", QuitZenPie),
    ])]);

    cx.set_dock_menu(vec![
        MenuItem::action("显示 ZenPie 主窗口", ShowMainWindow),
        MenuItem::separator(),
        MenuItem::action("工作台", OpenWorkbench),
        MenuItem::action("模型", OpenModels),
        MenuItem::action("能力", OpenCapabilities),
        MenuItem::action("插件", OpenPlugins),
        MenuItem::separator(),
        MenuItem::action("退出 ZenPie", QuitZenPie),
    ]);
}

/// 关闭主窗口进入托盘驻留前，捕获当前窗口几何并同步写回 `desktop.json` 与内存快照，
/// 确保从托盘重开或下次冷启动时恢复精确尺寸与屏幕位置。
fn capture_and_persist_window_prefs(window: &Window, state: &Rc<RefCell<RuntimeState>>) {
    let (bounds, maximized) = match window.window_bounds() {
        WindowBounds::Windowed(b) => (b, false),
        WindowBounds::Maximized(b) | WindowBounds::Fullscreen(b) => (b, true),
    };
    let win_prefs = zenpie_desktop::prefs::WindowPrefs {
        x: Some(f32::from(bounds.origin.x)),
        y: Some(f32::from(bounds.origin.y)),
        width: f32::from(bounds.size.width).max(size::MIN_WINDOW.0),
        height: f32::from(bounds.size.height).max(size::MIN_WINDOW.1),
        maximized,
    };
    let skip_disk = {
        let mut st = state.borrow_mut();
        st.window_prefs = win_prefs.clone();
        st.explicit_size = false;
        st.is_demo_launch || st.policy.is_gallery
    };
    if !skip_disk && let Ok(dirs) = zenpie_x::dirs::Dirs::resolve(None) {
        let (mut prefs, _) = zenpie_desktop::prefs::DesktopPrefs::load(&dirs.config);
        prefs.window = win_prefs;
        let _ = prefs.save(&dirs.config);
    }
}

fn request_full_quit(state: &Rc<RefCell<RuntimeState>>, cx: &mut App) {
    MAIN_WINDOW_VISIBLE.store(false, Ordering::SeqCst);
    {
        let mut st = state.borrow_mut();
        st.explicit_quit = true;
        st.tray.shutdown();
    }
    cx.quit();
}

/// 激活已有主窗口，或从托盘常驻态重新创建一扇全新工作台窗口。
fn show_or_reopen_workbench(
    state: &Rc<RefCell<RuntimeState>>,
    target_tab: Option<NavTab>,
    cx: &mut App,
) {
    if state.borrow().policy.is_gallery {
        cx.activate(true);
        return;
    }

    let (existing_win, existing_shell, opening) = {
        let st = state.borrow();
        (st.active_window, st.active_shell.clone(), st.opening_window)
    };
    if let Some(handle) = existing_win {
        let updated = handle.update(cx, |_, window, cx| {
            if let Some(tab) = target_tab
                && let Some(shell) = existing_shell.as_ref()
            {
                shell.update(cx, |s, cx| s.set_active_tab(tab, cx));
            }
            window.activate_window();
        });
        if updated.is_ok() {
            if let Some(tab) = target_tab {
                state.borrow_mut().last_tab = tab;
            }
            cx.activate(true);
            return;
        }
        let mut st = state.borrow_mut();
        st.active_window = None;
        st.active_shell = None;
        st.active_store = None;
    }
    if opening {
        if let Some(tab) = target_tab {
            state.borrow_mut().last_tab = tab;
        }
        return;
    }

    let (options, initial_tab, shell_options, is_demo_launch, worst_case) = {
        let mut st = state.borrow_mut();
        st.opening_window = true;
        let tab = target_tab.unwrap_or(st.last_tab);
        st.last_tab = tab;
        let opts = build_window_options(&st.window_prefs, st.explicit_size, cx);
        let shell_opts = st.shell_options.with_initial_tab(tab);
        (opts, tab, shell_opts, st.is_demo_launch, st.worst_case)
    };

    let state_for_build = Rc::clone(state);
    let state_for_task = Rc::clone(state);
    let open_task = gpui_kit::open_window(options, cx, move |window, cx| {
        #[cfg(windows)]
        win_icon::apply_process_window_icons();

        let store = if is_demo_launch {
            let mode = if worst_case {
                DemoMode::WorstCase
            } else {
                DemoMode::Normal
            };
            cx.new(|cx| DesktopStore::new_demo(mode, initial_tab, cx))
        } else {
            cx.new(|cx| DesktopStore::connect_live(initial_tab, cx))
        };

        let store_for_close = store.clone();
        let state_for_close = Rc::clone(&state_for_build);
        window.on_window_should_close(cx, move |window, cx| {
            let (explicit_quit, outcome) = {
                let st = state_for_close.borrow();
                (st.explicit_quit, st.policy.on_window_close())
            };
            if explicit_quit {
                MAIN_WINDOW_VISIBLE.store(false, Ordering::SeqCst);
                return true;
            }
            match outcome {
                WindowCloseOutcome::CloseToTray => {
                    capture_and_persist_window_prefs(window, &state_for_close);
                    let tab = store_for_close.read(cx).model().active_tab;
                    store_for_close.update(cx, |s, _| s.close_for_tray());
                    MAIN_WINDOW_VISIBLE.store(false, Ordering::SeqCst);
                    let mut st = state_for_close.borrow_mut();
                    st.last_tab = tab;
                    st.active_window = None;
                    st.active_shell = None;
                    st.active_store = None;
                    true
                }
                WindowCloseOutcome::FullQuit => {
                    capture_and_persist_window_prefs(window, &state_for_close);
                    request_full_quit(&state_for_close, cx);
                    true
                }
            }
        });

        let shell = cx.new(|cx| AppShell::with_store(store.clone(), shell_options, window, cx));
        MAIN_WINDOW_VISIBLE.store(true, Ordering::SeqCst);
        let mut st = state_for_build.borrow_mut();
        st.active_window = Some(window.window_handle());
        st.active_shell = Some(shell.clone());
        st.active_store = Some(store);
        shell
    });

    cx.spawn(async move |cx| {
        let res = open_task.await;
        cx.update(|cx| {
            let mut st = state_for_task.borrow_mut();
            st.opening_window = false;
            if let Ok((handle, shell)) = res {
                st.active_window = Some(handle);
                st.active_shell = Some(shell.clone());
                let pending_snapshot = st.pending_snapshot.take();
                drop(st);
                if let Some(job) = pending_snapshot {
                    cx.activate(true);
                    let st_done = Rc::clone(&state_for_task);
                    story_runner::spawn_story_runner(
                        handle,
                        shell,
                        job.dir,
                        job.spec,
                        job.steps,
                        Rc::new(move |cx| request_full_quit(&st_done, cx)),
                        cx,
                    );
                } else {
                    cx.activate(true);
                }
            }
        });
    })
    .detach();
}

fn close_active_window_for_policy(state: &Rc<RefCell<RuntimeState>>, cx: &mut App) {
    let outcome = state.borrow().policy.on_window_close();
    match outcome {
        WindowCloseOutcome::CloseToTray => {
            let (win, store) = {
                let mut st = state.borrow_mut();
                st.active_shell = None;
                (st.active_window.take(), st.active_store.take())
            };
            if let Some(store) = store {
                let tab = store.read(cx).model().active_tab;
                state.borrow_mut().last_tab = tab;
                store.update(cx, |s, _| s.close_for_tray());
            }
            MAIN_WINDOW_VISIBLE.store(false, Ordering::SeqCst);
            if let Some(handle) = win {
                let state_for_save = Rc::clone(state);
                let _ = handle.update(cx, |_, window, _| {
                    capture_and_persist_window_prefs(window, &state_for_save);
                    window.remove_window();
                });
            }
        }
        WindowCloseOutcome::FullQuit => {
            request_full_quit(state, cx);
        }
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

    #[cfg(windows)]
    win_shell::register_backends();

    let resolved_dirs = match home.as_deref() {
        Some(h) => Some(zenpie_x::dirs::Dirs::under(h)),
        None => zenpie_x::dirs::Dirs::resolve(None).ok(),
    };

    let _log_guard = resolved_dirs.as_ref().map(|dirs| {
        zenpie_x::logging::init_file_logging(&dirs.logs, "zenpie-gui", cfg!(debug_assertions))
    });

    let is_demo_launch = args.demo || args.worst_case || args.snapshot_dir.is_some();
    let is_ephemeral_run = args.exit_after.is_some() || args.snapshot_dir.is_some();

    // Windows 自安装（位于 --zenpie-apply-update 之后、单实例锁之前）
    if !args.gallery
        && let Some(dirs) = resolved_dirs.as_ref()
    {
        let mut forward_args: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
        if !forward_args.iter().any(|a| a == win_install::GUI_ARG) {
            forward_args.insert(0, std::ffi::OsString::from(win_install::GUI_ARG));
        }
        match win_install::maybe_self_install(
            dirs,
            is_demo_launch,
            is_ephemeral_run,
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

    win_install::set_started_minimized(args.minimized);

    let (tray_tx, mut tray_rx) = tokio::sync::mpsc::unbounded_channel::<TrayAction>();
    install_window_hooks(tray_tx.clone());

    // Phase 0：先秒读 config/desktop.json 恢复上次主题、窗口尺寸与页面（11 规范 §3.1 / §4.1）
    let saved_prefs = if !is_demo_launch
        && !args.gallery
        && let Some(dirs) = resolved_dirs.as_ref()
    {
        zenpie_desktop::prefs::DesktopPrefs::load(&dirs.config).0
    } else {
        zenpie_desktop::prefs::DesktopPrefs::default()
    };
    let initial_theme = args.theme.unwrap_or_else(|| saved_prefs.theme_mode());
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

    // 04-cicd-ota.md §5.5.4 第 3 步：非 demo / 非 gallery / 非冒烟模式下先抢占单实例锁，再做清理与启动对账
    let mut _single_instance: Option<DesktopSingleInstance> = None;
    if !is_demo_launch
        && !args.gallery
        && !is_ephemeral_run
        && let Some(dirs) = resolved_dirs.as_ref()
    {
        let _ = dirs.ensure();
        match acquire_desktop_instance(&dirs.runtime, tray_tx.clone()) {
            Ok(Some(guard)) => _single_instance = Some(guard),
            Ok(None) => {
                #[cfg(windows)]
                crate::win_console::attach_parent_console();
                eprintln!("zenpie: 已有桌面实例正在运行");
                return ExitCode::SUCCESS;
            }
            Err(e) => {
                eprintln!("zenpie: 单实例锁初始化失败（降级继续）：{e}");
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
                zenpie_x::ota::PendingUpdate::Applied(_) | zenpie_x::ota::PendingUpdate::None => {}
            }
        }
    }

    let app = gpui_kit::application().with_assets(zenpie_desktop::icons::DesktopAssets);
    let reopen_tx = tray_tx.clone();
    app.on_reopen(move |_cx| {
        let _ = reopen_tx.send(TrayAction::ShowMainWindow);
    });

    app.run(move |cx| {
        gpui_kit::init(cx);
        TooltipDefaults::new()
            .with_show_delay(Duration::from_millis(500))
            .with_grace_period(Duration::from_millis(300))
            .with_move_transition(false)
            .install(cx);
        zenpie_desktop::theme::register_fonts(cx);
        zenpie_desktop::theme::apply_theme(initial_theme, cx);
        if let Some(watch_path) = args.watch_tokens.clone() {
            zenpie_desktop::token_hot_reload::install_token_watcher(watch_path, cx);
        }
        bind_shell_keys(cx);
        bind_workbench_keys(cx);
        bind_models_keys(cx);
        bind_capabilities_keys(cx);
        bind_plugins_keys(cx);
        bind_runtime_console_keys(cx);
        install_native_menus(cx);

        let tray = if LifecyclePolicy::should_init_tray(args.gallery, is_ephemeral_run) {
            NativeTray::install(tray_tx.clone())
        } else {
            NativeTray::disabled()
        };
        let policy = LifecyclePolicy {
            tray_available: tray.is_available(),
            is_demo: is_demo_launch,
            is_gallery: args.gallery,
            has_exit_after: is_ephemeral_run,
        };

        let pending_snapshot = args.snapshot_dir.clone().and_then(|dir| {
            let spec = args
                .story_spec
                .clone()
                .unwrap_or_else(|| story_runner::DEFAULT_STORY_SPEC.to_string());
            let steps = story_runner::parse_story_spec(&spec).ok()?;
            Some(PendingSnapshotJob { dir, spec, steps })
        });

        let initial_tab = args.page.unwrap_or(NavTab::Workbench);
        let shell_options = AppShellOptions::new()
            .with_initial_tab(initial_tab)
            .demo_mode(is_demo_launch)
            .worst_case(args.worst_case)
            .with_orrery_pose(args.orrery.unwrap_or(CameraPose::Expanded));

        let runtime_state = Rc::new(RefCell::new(RuntimeState {
            policy,
            tray,
            active_window: None,
            active_shell: None,
            active_store: None,
            opening_window: false,
            explicit_quit: false,
            daemon_stopped: false,
            window_prefs: initial_window.clone(),
            explicit_size,
            shell_options,
            is_demo_launch,
            worst_case: args.worst_case,
            last_tab: initial_tab,
            pending_snapshot,
        }));

        // 全局应用菜单 / Dock 菜单 / 快捷键动作
        let st_show = Rc::clone(&runtime_state);
        cx.on_action(move |_: &ShowMainWindow, cx| {
            show_or_reopen_workbench(&st_show, None, cx);
        });
        let st_wb = Rc::clone(&runtime_state);
        cx.on_action(move |_: &OpenWorkbench, cx| {
            show_or_reopen_workbench(&st_wb, Some(NavTab::Workbench), cx);
        });
        let st_models = Rc::clone(&runtime_state);
        cx.on_action(move |_: &OpenModels, cx| {
            show_or_reopen_workbench(&st_models, Some(NavTab::Models), cx);
        });
        let st_caps = Rc::clone(&runtime_state);
        cx.on_action(move |_: &OpenCapabilities, cx| {
            show_or_reopen_workbench(&st_caps, Some(NavTab::Capabilities), cx);
        });
        let st_plugins = Rc::clone(&runtime_state);
        cx.on_action(move |_: &OpenPlugins, cx| {
            show_or_reopen_workbench(&st_plugins, Some(NavTab::Plugins), cx);
        });
        let st_close = Rc::clone(&runtime_state);
        cx.on_action(move |_: &CloseWindow, cx| {
            close_active_window_for_policy(&st_close, cx);
        });
        let st_quit = Rc::clone(&runtime_state);
        cx.on_action(move |_: &QuitZenPie, cx| {
            request_full_quit(&st_quit, cx);
        });

        // 统一完整退出清理钩子：清理托盘图标并优雅排空停止本机托管 `zenpie serve`
        let st_on_quit = Rc::clone(&runtime_state);
        cx.on_app_quit(move |cx| {
            let should_stop = {
                let mut st = st_on_quit.borrow_mut();
                st.explicit_quit = true;
                st.tray.shutdown();
                if let Some(store) = st.active_store.take() {
                    store.update(cx, |s, _| s.shutdown_daemon_now());
                }
                if st.policy.should_stop_local_daemon_on_quit() && !st.daemon_stopped {
                    st.daemon_stopped = true;
                    true
                } else {
                    false
                }
            };
            let bg = cx.background_executor().clone();
            async move {
                if should_stop && let Ok(dirs) = zenpie_x::dirs::Dirs::resolve(None) {
                    bg.spawn(async move {
                        let _ = zenpie_desktop::daemonctl::stop_local_daemon_blocking(
                            &dirs.runtime,
                            None,
                            Duration::from_secs(4),
                        );
                    })
                    .await;
                }
            }
        })
        .detach();

        // 消费托盘图标、Dock on_reopen、WindowHooks 与单实例 IPC 唤醒动作（纯事件驱动，零轮询开销）
        let st_tray_loop = Rc::clone(&runtime_state);
        cx.spawn(async move |cx| {
            while let Some(action) = tray_rx.recv().await {
                let st_inner = Rc::clone(&st_tray_loop);
                cx.update(|cx| match action {
                    TrayAction::ShowMainWindow => show_or_reopen_workbench(&st_inner, None, cx),
                    TrayAction::HideMainWindow => close_active_window_for_policy(&st_inner, cx),
                    TrayAction::ToggleMainWindow => {
                        if MAIN_WINDOW_VISIBLE.load(Ordering::SeqCst) {
                            close_active_window_for_policy(&st_inner, cx);
                        } else {
                            show_or_reopen_workbench(&st_inner, None, cx);
                        }
                    }
                    TrayAction::Quit => request_full_quit(&st_inner, cx),
                });
            }
        })
        .detach();

        if args.gallery {
            let options = build_window_options(&initial_window, explicit_size, cx);
            let st_gallery = Rc::clone(&runtime_state);
            gpui_kit::open_window(options, cx, move |window, cx| {
                #[cfg(windows)]
                win_icon::apply_process_window_icons();
                let st_close = Rc::clone(&st_gallery);
                window.on_window_should_close(cx, move |_, cx| {
                    request_full_quit(&st_close, cx);
                    true
                });
                cx.new(|cx| GalleryView::new(window, cx))
            })
            .detach_and_log_err(cx);
        } else if args.minimized && policy.tray_available && args.exit_after.is_none() {
            // `--minimized` 且托盘可用：静默驻留系统托盘，不弹出初始窗口；实时模式下在后台拉起 `zenpie serve`
            if !is_demo_launch && let Ok(exe) = std::env::current_exe() {
                cx.background_executor()
                    .spawn(async move {
                        let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                            .enable_all()
                            .build()
                        else {
                            return;
                        };
                        rt.block_on(async move {
                            let _ = zenpie_desktop::daemonctl::DaemonCtl::start(
                                &zenpie_desktop::daemonctl::DaemonOptions::new(exe),
                            )
                            .await;
                        });
                    })
                    .detach();
            }
        } else {
            show_or_reopen_workbench(&runtime_state, Some(initial_tab), cx);
        }

        if let Some(after) = args.exit_after {
            let st_timer = Rc::clone(&runtime_state);
            cx.spawn(async move |cx| {
                cx.background_executor().timer(after).await;
                cx.update(|cx| request_full_quit(&st_timer, cx));
            })
            .detach();
        }
    });
    ExitCode::SUCCESS
}
