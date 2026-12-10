//! ZenPie Desktop 入口。
//!
//! ```text
//! zenpie-desktop [--theme light|dark] [--size 1400x880] [--exit-after-ms N]
//! zenpie-desktop --version
//! zenpie-desktop --help
//! ```
//!
//! `--exit-after-ms` 供三平台窗口冒烟与截图脚本使用：渲染若干帧后自动干净退出。
//!
//! Windows 上以 `WINDOWS_GUI` 子系统构建（开发期与发布期一致），避免双击、自启或 OTA 重拉起时弹出
//! 黑色控制台窗口；仅在 `cfg(test)` 下保留控制台子系统以保证 `cargo test` 输出正常。
//! 从终端调用 `--version` / `--help` / 参数错误或 `cargo run` 时，经 `AttachConsole(ATTACH_PARENT_PROCESS)`
//! 挂接父终端并保留已重定向的标准句柄（04-cicd-ota.md §5.5.4）。

#![cfg_attr(all(target_os = "windows", not(test)), windows_subsystem = "windows")]

#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

#[cfg(all(windows, target_env = "msvc"))]
extern crate vc_ltl as _;

use std::process::ExitCode;
use std::time::Duration;

use desktop::demo::DemoMode;
use desktop::orrery::CameraPose;
use desktop::tokens::{ThemeMode, size};
use desktop::ui::{
    AppShell, AppShellOptions, DesktopStore, GalleryView, NavTab, bind_capabilities_keys,
    bind_models_keys, bind_shell_keys, bind_workbench_keys, parse_orrery_pose,
};
use gpui_kit::component::TitleBar;
use gpui_kit::component::tooltip::TooltipDefaults;
use gpui_kit::*;

const USAGE: &str = "\
用法：zenpie-desktop [选项]

选项：
  --theme <light|dark>                    初始主题
  --demo                                  以离线演示模式启动，不连接本机 zenpied
  --gallery                               启动 M1 基础组件与 Token 验收画廊
  --worst-case                            启用极端测试数据
  --page <workbench|models|capabilities>  初始打开页签
  --orrery <expanded|operational>         天体仪 Hero 初始镜头姿态（344px 展开 / 86px 操作）
  --size <WxH>                            初始窗口尺寸（如 1400x880）
  --exit-after-ms <MS>                    渲染指定毫秒后自动干净退出
  -V, --version                           打印版本号
  -h, --help                              打印帮助信息";

#[cfg(windows)]
#[allow(
    unsafe_code,
    reason = "Windows GUI 子系统下需调用 kernel32 AttachConsole/GetStdHandle/SetStdHandle/GetFileType 挂接父终端（04-cicd-ota.md §5.5.4）"
)]
mod win_console {
    use std::ffi::c_void;

    const ATTACH_PARENT_PROCESS: u32 = u32::MAX;
    const STD_INPUT_HANDLE: u32 = (-10i32) as u32;
    const STD_OUTPUT_HANDLE: u32 = (-11i32) as u32;
    const STD_ERROR_HANDLE: u32 = (-12i32) as u32;
    const FILE_TYPE_UNKNOWN: u32 = 0x0000;
    const INVALID_HANDLE_VALUE: *mut c_void = std::ptr::without_provenance_mut(usize::MAX);

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn AttachConsole(dw_process_id: u32) -> i32;
        fn GetStdHandle(n_std_handle: u32) -> *mut c_void;
        fn SetStdHandle(n_std_handle: u32, h_handle: *mut c_void) -> i32;
        fn GetFileType(h_file: *mut c_void) -> u32;
    }

    fn valid_std_handle(kind: u32) -> Option<*mut c_void> {
        let handle = unsafe { GetStdHandle(kind) };
        if handle.is_null() || handle == INVALID_HANDLE_VALUE {
            return None;
        }
        if unsafe { GetFileType(handle) } == FILE_TYPE_UNKNOWN {
            return None;
        }
        Some(handle)
    }

    /// 尝试挂接父进程控制台以便 CLI 参数输出可见，同时完整保留已被管道或文件重定向的标准句柄。
    /// 双击或无终端拉起时静默返回，绝不创建新的黑色控制台窗口。
    pub(super) fn attach_parent_console() {
        let saved_in = valid_std_handle(STD_INPUT_HANDLE);
        let saved_out = valid_std_handle(STD_OUTPUT_HANDLE);
        let saved_err = valid_std_handle(STD_ERROR_HANDLE);

        // stdout 与 stderr 均已重定向（例如 Command::output() 或 shell 管道/文件重定向）时无需挂接控制台
        if saved_out.is_some() && saved_err.is_some() {
            return;
        }

        if unsafe { AttachConsole(ATTACH_PARENT_PROCESS) } != 0 {
            if let Some(h) = saved_in {
                unsafe { SetStdHandle(STD_INPUT_HANDLE, h) };
            }
            if let Some(h) = saved_out {
                unsafe { SetStdHandle(STD_OUTPUT_HANDLE, h) };
            }
            if let Some(h) = saved_err {
                unsafe { SetStdHandle(STD_ERROR_HANDLE, h) };
            }
        }
    }
}

#[cfg(windows)]
#[allow(
    unsafe_code,
    reason = "Windows 任务栏与窗口图标通过 user32 CreateIconFromResourceEx + WM_SETICON 从内嵌品牌 .ico 直接应用，零 C/rc.exe 依赖"
)]
mod win_icon {
    use std::ffi::c_void;

    const WM_SETICON: u32 = 0x0080;
    const ICON_SMALL: usize = 0;
    const ICON_BIG: usize = 1;
    const ICON_VERSION: u32 = 0x0003_0000;
    const APP_ICO: &[u8] = include_bytes!("../../../assets/brand/icons/zenpie-graphite-light.ico");

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentProcessId() -> u32;
    }

    #[link(name = "user32")]
    unsafe extern "system" {
        fn CreateIconFromResourceEx(
            presbits: *const u8,
            dw_res_size: u32,
            f_icon: i32,
            dw_ver: u32,
            cx_desired: i32,
            cy_desired: i32,
            flags: u32,
        ) -> *mut c_void;
        fn EnumWindows(
            lp_enum_func: unsafe extern "system" fn(*mut c_void, isize) -> i32,
            lparam: isize,
        ) -> i32;
        fn GetWindowThreadProcessId(hwnd: *mut c_void, lpdw_process_id: *mut u32) -> u32;
        fn SendMessageW(hwnd: *mut c_void, msg: u32, wparam: usize, lparam: isize) -> isize;
    }

    /// 从标准 `.ico` 二进制中挑选最接近目标边长的帧数据切片（兼容 PNG 与 DIB 帧）。
    fn pick_ico_frame(ico: &[u8], target: u32) -> Option<(&[u8], i32)> {
        if ico.len() < 6 {
            return None;
        }
        let kind = u16::from_le_bytes([ico[2], ico[3]]);
        let count = usize::from(u16::from_le_bytes([ico[4], ico[5]]));
        if kind != 1 || count == 0 || ico.len() < 6 + count * 16 {
            return None;
        }
        let mut best: Option<(u32, &[u8], i32)> = None;
        for i in 0..count {
            let base = 6 + i * 16;
            let raw_w = u32::from(ico[base]);
            let dim = if raw_w == 0 { 256 } else { raw_w };
            let len =
                u32::from_le_bytes([ico[base + 8], ico[base + 9], ico[base + 10], ico[base + 11]])
                    as usize;
            let off = u32::from_le_bytes([
                ico[base + 12],
                ico[base + 13],
                ico[base + 14],
                ico[base + 15],
            ]) as usize;
            let Some(slice) = ico.get(off..off.saturating_add(len)) else {
                continue;
            };
            let dist = dim.abs_diff(target);
            if best.is_none_or(|(best_dist, _, _)| dist < best_dist) {
                best = Some((dist, slice, dim as i32));
            }
        }
        best.map(|(_, slice, dim)| (slice, dim))
    }

    struct IconHandles {
        pid: u32,
        big: isize,
        small: isize,
    }

    unsafe extern "system" fn enum_cb(hwnd: *mut c_void, lparam: isize) -> i32 {
        let state = unsafe { &*(lparam as *const IconHandles) };
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
        if pid == state.pid {
            if state.big != 0 {
                unsafe { SendMessageW(hwnd, WM_SETICON, ICON_BIG, state.big) };
            }
            if state.small != 0 {
                unsafe { SendMessageW(hwnd, WM_SETICON, ICON_SMALL, state.small) };
            }
        }
        1
    }

    /// 为当前进程的所有顶层窗口应用 ZenPie 品牌大小图标（任务栏、Alt-Tab 与窗口标题栏）。
    pub(super) fn apply_process_window_icons() {
        let create = |target: u32| -> isize {
            let Some((slice, dim)) = pick_ico_frame(APP_ICO, target) else {
                return 0;
            };
            let Ok(len) = u32::try_from(slice.len()) else {
                return 0;
            };
            let h = unsafe {
                CreateIconFromResourceEx(slice.as_ptr(), len, 1, ICON_VERSION, dim, dim, 0)
            };
            h as isize
        };
        let state = IconHandles {
            pid: unsafe { GetCurrentProcessId() },
            big: create(256),
            small: create(32),
        };
        if state.big != 0 || state.small != 0 {
            unsafe { EnumWindows(enum_cb, (&raw const state) as isize) };
        }
    }
}

#[derive(Debug, PartialEq)]
struct Args {
    theme: Option<ThemeMode>,
    size: Option<(f32, f32)>,
    exit_after: Option<Duration>,
    demo: bool,
    gallery: bool,
    worst_case: bool,
    page: Option<NavTab>,
    orrery: Option<CameraPose>,
}

#[derive(Debug, PartialEq)]
enum CliAction {
    PrintVersion,
    PrintHelp,
    Run(Args),
}

fn parse_args<I, S>(it: I) -> Result<CliAction, String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut args = Args {
        theme: None,
        size: None,
        exit_after: None,
        demo: false,
        gallery: false,
        worst_case: false,
        page: None,
        orrery: None,
    };
    let mut it = it.into_iter();
    while let Some(raw) = it.next() {
        let a = raw.as_ref();
        let mut value = || {
            it.next()
                .map(|v| v.as_ref().to_string())
                .ok_or_else(|| format!("{a} 需要参数"))
        };
        match a {
            "--version" | "-V" => return Ok(CliAction::PrintVersion),
            "--help" | "-h" => return Ok(CliAction::PrintHelp),
            "--theme" => {
                args.theme = Some(match value()?.as_str() {
                    "light" => ThemeMode::Light,
                    "dark" => ThemeMode::Dark,
                    other => return Err(format!("未知主题 `{other}`")),
                });
            }
            "--demo" => args.demo = true,
            "--gallery" => args.gallery = true,
            "--worst-case" => args.worst_case = true,
            "--page" => {
                let raw_page = value()?;
                args.page = Some(NavTab::from_cli_str(&raw_page).ok_or_else(|| {
                    format!("未知页面 `{raw_page}`，可选 workbench|models|capabilities")
                })?);
            }
            "--orrery" => {
                let raw_pose = value()?;
                args.orrery = Some(parse_orrery_pose(&raw_pose).ok_or_else(|| {
                    format!("未知天体仪姿态 `{raw_pose}`，可选 expanded|operational")
                })?);
            }
            "--size" => {
                let v = value()?;
                let (w, h) = v
                    .split_once('x')
                    .ok_or_else(|| format!("尺寸 `{v}` 应形如 1240x800"))?;
                let parse = |s: &str| s.parse::<f32>().map_err(|_| format!("尺寸 `{v}` 不合法"));
                args.size = Some((
                    parse(w)?.max(size::MIN_WINDOW.0),
                    parse(h)?.max(size::MIN_WINDOW.1),
                ));
            }
            "--exit-after-ms" => {
                let v = value()?;
                let ms = v.parse::<u64>().map_err(|_| format!("`{v}` 不是毫秒数"))?;
                args.exit_after = Some(Duration::from_millis(ms));
            }
            other => return Err(format!("未知参数 `{other}`")),
        }
    }
    Ok(CliAction::Run(args))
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

/// 抢占桌面端单实例端点（04-cicd-ota.md §5.5.4 第 3 步）。
/// 返回 `Ok(Some(guard))` 表示当前进程成为唯一实例；`Ok(None)` 表示已有实例在运行（已通知后可直接退出）。
fn acquire_desktop_instance(
    runtime: &std::path::Path,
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
                            .serve(|_req| async { br#"{"ok":"focused"}"#.to_vec() }, async {
                                let _ = stop_rx.await;
                            })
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

fn main() -> ExitCode {
    // 04-cicd-ota.md §5.5.4 第 1 步：最早期拦截 --zenpie-apply-update，绝不触碰单实例锁或清理函数
    match zenpie_x::ota::replace::parse_apply_args(std::env::args()) {
        Ok(Some(apply)) => {
            return match zenpie_x::ota::replace::run_apply_helper(&apply, cfg!(windows)) {
                Ok(()) => ExitCode::SUCCESS,
                Err(e) => {
                    eprintln!("zenpie-desktop: {e}");
                    ExitCode::FAILURE
                }
            };
        }
        Ok(None) => {}
        Err(e) => {
            #[cfg(windows)]
            win_console::attach_parent_console();
            eprintln!("zenpie-desktop: {e}");
            return ExitCode::FAILURE;
        }
    }

    // 04-cicd-ota.md §5.5.4 第 2 步：早退查询参数（Windows GUI 子系统自动挂接父终端）
    let args = match parse_args(std::env::args().skip(1)) {
        Ok(CliAction::PrintVersion) => {
            #[cfg(windows)]
            win_console::attach_parent_console();
            println!("zenpie-desktop {}", env!("CARGO_PKG_VERSION"));
            return ExitCode::SUCCESS;
        }
        Ok(CliAction::PrintHelp) => {
            #[cfg(windows)]
            win_console::attach_parent_console();
            println!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        Ok(CliAction::Run(a)) => a,
        Err(e) => {
            #[cfg(windows)]
            win_console::attach_parent_console();
            eprintln!("zenpie-desktop: {e}");
            return ExitCode::FAILURE;
        }
    };

    // 通过 `cargo run` 启动时挂接开发终端便于观察日志与 panic；直接从终端启动 GUI 应用时保持脱离，
    // 防止关闭终端或按 Ctrl+C 误杀运行中的桌面窗口。
    #[cfg(windows)]
    if std::env::var_os("CARGO").is_some() {
        win_console::attach_parent_console();
    }

    let _ = tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .try_init();

    let is_demo_launch = args.demo || args.worst_case;

    // Phase 0：先秒读 config/desktop.json 恢复上次主题、窗口尺寸与页面（11 规范 §3.1 / §4.1）
    let saved_prefs = if !is_demo_launch
        && !args.gallery
        && let Ok(dirs) = zenpie_x::dirs::Dirs::resolve(None)
    {
        let _ = dirs.migrate_legacy_if_needed(None);
        desktop::prefs::DesktopPrefs::load(&dirs.config).0
    } else {
        desktop::prefs::DesktopPrefs::default()
    };
    let initial_theme = args.theme.unwrap_or_else(|| saved_prefs.theme_mode());
    let initial_window = if let Some((w, h)) = args.size {
        desktop::prefs::WindowPrefs {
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
        && args.exit_after.is_none()
        && let Ok(dirs) = zenpie_x::dirs::Dirs::resolve(None)
    {
        let _ = dirs.ensure();
        match acquire_desktop_instance(&dirs.runtime) {
            Ok(Some(guard)) => _single_instance = Some(guard),
            Ok(None) => {
                #[cfg(windows)]
                win_console::attach_parent_console();
                eprintln!("zenpie-desktop: 已有实例正在运行");
                return ExitCode::SUCCESS;
            }
            Err(e) => {
                eprintln!("zenpie-desktop: 单实例锁初始化失败（降级继续）：{e}");
            }
        }
        // 第 4–5 步：非豁免环境下清理残留并执行启动对账
        if !desktop::updater::DesktopUpdater::auto_disabled()
            && let Ok(exe) = std::env::current_exe()
        {
            match desktop::updater::DesktopUpdater::startup_reconcile(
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
    gpui_kit::application()
        .with_assets(desktop::icons::DesktopAssets)
        .run(move |cx| {
            gpui_kit::init(cx);
            TooltipDefaults::new()
                .with_show_delay(Duration::from_millis(500))
                .with_grace_period(Duration::from_millis(300))
                .with_move_transition(false)
                .install(cx);
            desktop::theme::register_fonts(cx);
            desktop::theme::apply_theme(initial_theme, cx);
            bind_shell_keys(cx);
            bind_workbench_keys(cx);
            bind_models_keys(cx);
            bind_capabilities_keys(cx);
            let mut win_prefs = initial_window.clone();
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
            let options = WindowOptions {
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
            };
            let open_gallery = args.gallery;
            let initial_tab = args.page.unwrap_or(NavTab::Workbench);
            let shell_options = AppShellOptions::new()
                .with_initial_tab(initial_tab)
                .demo_mode(args.demo)
                .worst_case(args.worst_case)
                .with_orrery_pose(args.orrery.unwrap_or(CameraPose::Expanded));
            if open_gallery {
                gpui_kit::open_window(options, cx, move |window, cx| {
                    #[cfg(windows)]
                    win_icon::apply_process_window_icons();
                    cx.new(|cx| GalleryView::new(window, cx))
                })
                .detach_and_log_err(cx);
            } else {
                gpui_kit::open_window(options, cx, move |window, cx| {
                    #[cfg(windows)]
                    win_icon::apply_process_window_icons();
                    let store = if is_demo_launch {
                        let mode = if args.worst_case {
                            DemoMode::WorstCase
                        } else {
                            DemoMode::Normal
                        };
                        cx.new(|cx| DesktopStore::new_demo(mode, initial_tab, cx))
                    } else {
                        cx.new(|cx| DesktopStore::connect_live(initial_tab, cx))
                    };
                    cx.new(|cx| AppShell::with_store(store, shell_options, window, cx))
                })
                .detach_and_log_err(cx);
            }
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

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use desktop::orrery::CameraPose;
    use desktop::tokens::ThemeMode;
    use desktop::ui::NavTab;

    use super::{Args, CliAction, parse_args};

    #[test]
    fn parses_version_and_help_flags() {
        assert_eq!(parse_args(["--version"]), Ok(CliAction::PrintVersion));
        assert_eq!(parse_args(["-V"]), Ok(CliAction::PrintVersion));
        assert_eq!(parse_args(["--help"]), Ok(CliAction::PrintHelp));
        assert_eq!(parse_args(["-h"]), Ok(CliAction::PrintHelp));
    }

    #[test]
    fn parses_run_options_and_rejects_unknown_flags() {
        let action = parse_args([
            "--demo",
            "--gallery",
            "--worst-case",
            "--page",
            "models",
            "--orrery",
            "operational",
            "--theme",
            "dark",
            "--size",
            "1240x800",
            "--exit-after-ms",
            "500",
        ])
        .expect("valid args");
        assert_eq!(
            action,
            CliAction::Run(Args {
                theme: Some(ThemeMode::Dark),
                size: Some((1240.0, 800.0)),
                exit_after: Some(Duration::from_millis(500)),
                demo: true,
                gallery: true,
                worst_case: true,
                page: Some(NavTab::Models),
                orrery: Some(CameraPose::Operational),
            })
        );
        assert_eq!(
            parse_args(["--orrery", "expanded"]),
            Ok(CliAction::Run(Args {
                theme: None,
                size: None,
                exit_after: None,
                demo: false,
                gallery: false,
                worst_case: false,
                page: None,
                orrery: Some(CameraPose::Expanded),
            }))
        );
        assert!(parse_args(["--unknown"]).is_err());
        assert!(parse_args(["--page", "invalid"]).is_err());
        assert!(parse_args(["--orrery", "invalid"]).is_err());
    }
}
