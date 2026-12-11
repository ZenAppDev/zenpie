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
//! 双进程生命周期遵循 `PRODUCT.md` 与 `ADR-0016`：
//! - 关闭窗口（`⌘W` / 窗口关闭按钮）：在可用原生托盘环境（macOS 菜单栏 / Windows 通知区）下释放重型
//!   GPUI 窗口并下发 `Command::CloseForTray`，保持轻量级 `zenpied` 后台运行，点击托盘或 Dock 随时重开；
//!   无可用托盘（如 Linux 无托盘环境、画廊或 `--exit-after-ms` 模式）时直接走完整退出流程，绝不隐藏到无法找回。
//! - 显式退出（`⌘Q` / 应用菜单 / Dock 菜单 / 托盘「退出 ZenPie」 / `StoreEvent::QuitRequested`）：
//!   优雅停止本机 `zenpied`、清理托盘图标并退出桌面进程，确保零后台残留进程。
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

use std::cell::RefCell;
use std::process::ExitCode;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use desktop::demo::DemoMode;
use desktop::orrery::CameraPose;
use desktop::tokens::{ThemeMode, size};
use desktop::ui::{
    AppShell, AppShellOptions, DesktopStore, GalleryView, NavTab, bind_capabilities_keys,
    bind_models_keys, bind_plugins_keys, bind_shell_keys, bind_workbench_keys, parse_orrery_pose,
};
use gpui_kit::component::TitleBar;
use gpui_kit::component::tooltip::TooltipDefaults;
use gpui_kit::*;
use tokio::sync::mpsc::UnboundedSender;

const USAGE: &str = "\
用法：zenpie-desktop [选项]

选项：
  --theme <light|dark>                    初始主题
  --demo                                  以离线演示模式启动，不连接本机 zenpied
  --gallery                               启动 M1 基础组件与 Token 验收画廊
  --worst-case                            启用极端测试数据
  --page <workbench|models|capabilities|plugins>  初始打开页签
  --orrery <expanded|operational>         天体仪 Hero 初始镜头姿态（344px 展开 / 86px 操作）
  --size <WxH>                            初始窗口尺寸（如 1400x880）
  --minimized                             启动时驻留系统托盘，不立即弹出主窗口（若无可用托盘则正常打开）
  --exit-after-ms <MS>                    渲染指定毫秒后自动干净退出
  -V, --version                           打印版本号
  -h, --help                              打印帮助信息";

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
enum TrayAction {
    ShowMainWindow,
    HideMainWindow,
    ToggleMainWindow,
    Quit,
}

static MAIN_WINDOW_VISIBLE: AtomicBool = AtomicBool::new(false);
static WINDOW_HOOK_TX: OnceLock<Mutex<Option<UnboundedSender<TrayAction>>>> = OnceLock::new();

fn dispatch_window_hook(cmd: desktop::win_install::WindowCommand) -> bool {
    let action = match cmd {
        desktop::win_install::WindowCommand::Focus | desktop::win_install::WindowCommand::Show => {
            TrayAction::ShowMainWindow
        }
        desktop::win_install::WindowCommand::Hide => TrayAction::HideMainWindow,
        desktop::win_install::WindowCommand::ToggleVisible => TrayAction::ToggleMainWindow,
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
    desktop::win_install::register_window_hooks(desktop::win_install::WindowHooks {
        dispatch: dispatch_window_hook,
        is_visible: is_window_hook_visible,
    });
}

/// 窗口关闭时的生命周期去向。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WindowCloseOutcome {
    /// 托盘可用：释放重型窗口并保持后台 `zenpied` 运行，等待托盘/Dock 唤醒重开。
    CloseToTray,
    /// 无可用托盘或处于画廊/冒烟退出模式：直接完整退出，避免窗口隐藏后无法找回。
    FullQuit,
}

/// 桌面端关闭窗口 / 托盘驻留 / 退出停网关决策策略（纯函数，可跨平台单测）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct LifecyclePolicy {
    tray_available: bool,
    is_demo: bool,
    is_gallery: bool,
    has_exit_after: bool,
}

impl LifecyclePolicy {
    /// 是否应尝试安装原生系统托盘图标（画廊模式与 `--exit-after-ms` 冒烟模式绝不挂托盘）。
    const fn should_init_tray(is_gallery: bool, has_exit_after: bool) -> bool {
        !is_gallery && !has_exit_after
    }

    /// 决定关闭主窗口时的行为：托盘驻留或完整退出。
    const fn on_window_close(self) -> WindowCloseOutcome {
        if self.tray_available && !self.is_gallery && !self.has_exit_after {
            WindowCloseOutcome::CloseToTray
        } else {
            WindowCloseOutcome::FullQuit
        }
    }

    /// 显式退出时是否应同步排空并停止本机托管的 `zenpied` 进程。
    const fn should_stop_local_daemon_on_quit(self) -> bool {
        !self.is_demo && !self.is_gallery && !self.has_exit_after
    }
}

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
    pub(super) const ICON_VERSION: u32 = 0x0003_0000;
    pub(super) const APP_ICO: &[u8] =
        include_bytes!("../../../assets/brand/icons/zenpie-graphite-light.ico");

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
    pub(super) fn pick_ico_frame(ico: &[u8], target: u32) -> Option<(&[u8], i32)> {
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

#[cfg(windows)]
#[allow(
    unsafe_code,
    reason = "Windows 快捷方式与已知目录需调用纯 Rust COM（IShellLinkW/IPersistFile）与 SHGetKnownFolderPath，零 powershell 弹窗且零 C 依赖"
)]
mod win_shell {
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;
    use std::path::PathBuf;

    use desktop::win_install::{InstallBackends, ShortcutSpec};
    use windows::Win32::Foundation::RPC_E_CHANGED_MODE;
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
        CoTaskMemFree, CoUninitialize, IPersistFile,
    };
    use windows::Win32::UI::Shell::{
        FOLDERID_Desktop, FOLDERID_Programs, IShellLinkW, KF_FLAG_DEFAULT, SHGetKnownFolderPath,
        ShellLink,
    };
    use windows::core::{GUID, HSTRING, Interface};

    struct ComGuard {
        should_uninit: bool,
    }

    impl ComGuard {
        fn init() -> Result<Self, String> {
            let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
            if hr.is_ok() {
                Ok(Self {
                    should_uninit: true,
                })
            } else if hr == RPC_E_CHANGED_MODE {
                Ok(Self {
                    should_uninit: false,
                })
            } else {
                Err(format!("CoInitializeEx failed: {hr:?}"))
            }
        }
    }

    impl Drop for ComGuard {
        fn drop(&mut self) {
            if self.should_uninit {
                unsafe { CoUninitialize() };
            }
        }
    }

    fn create_shortcut(spec: &ShortcutSpec) -> Result<(), String> {
        if let Some(parent) = spec.link_path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("failed to create {}: {e}", parent.display()))?;
        }
        let _com = ComGuard::init()?;
        let link: IShellLinkW = unsafe { CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER) }
            .map_err(|e| format!("CoCreateInstance(ShellLink) failed: {e}"))?;

        let target = HSTRING::from(spec.target_path.as_os_str());
        let working_dir = HSTRING::from(spec.working_dir.as_os_str());
        let icon_path = HSTRING::from(spec.icon_path.as_os_str());
        let link_path = HSTRING::from(spec.link_path.as_os_str());

        unsafe {
            link.SetPath(&target)
                .map_err(|e| format!("IShellLinkW::SetPath failed: {e}"))?;
            link.SetWorkingDirectory(&working_dir)
                .map_err(|e| format!("IShellLinkW::SetWorkingDirectory failed: {e}"))?;
            link.SetIconLocation(&icon_path, spec.icon_index)
                .map_err(|e| format!("IShellLinkW::SetIconLocation failed: {e}"))?;
            if !spec.description.is_empty() {
                let desc = HSTRING::from(spec.description.as_str());
                link.SetDescription(&desc)
                    .map_err(|e| format!("IShellLinkW::SetDescription failed: {e}"))?;
            }
            if !spec.arguments.is_empty() {
                let args = HSTRING::from(spec.arguments.as_str());
                link.SetArguments(&args)
                    .map_err(|e| format!("IShellLinkW::SetArguments failed: {e}"))?;
            }
        }

        let persist: IPersistFile = link
            .cast()
            .map_err(|e| format!("QueryInterface(IPersistFile) failed: {e}"))?;
        unsafe { persist.Save(&link_path, true) }
            .map_err(|e| format!("IPersistFile::Save failed: {e}"))?;
        Ok(())
    }

    fn known_folder(id: &GUID) -> Option<PathBuf> {
        let pwstr = unsafe { SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None) }.ok()?;
        let wide = unsafe { pwstr.as_wide() };
        let path = if wide.is_empty() {
            None
        } else {
            Some(PathBuf::from(OsString::from_wide(wide)))
        };
        unsafe { CoTaskMemFree(Some(pwstr.0 as *const _)) };
        path
    }

    fn known_desktop_dir() -> Option<PathBuf> {
        known_folder(&FOLDERID_Desktop)
    }

    fn known_programs_dir() -> Option<PathBuf> {
        known_folder(&FOLDERID_Programs)
    }

    pub(super) fn register_backends() {
        desktop::win_install::register_install_backends(InstallBackends {
            write_shortcut: create_shortcut,
            desktop_dir: known_desktop_dir,
            programs_dir: known_programs_dir,
        });
    }
}

#[cfg(target_os = "macos")]
#[allow(
    unsafe_code,
    reason = "macOS 菜单栏系统托盘经零新增依赖的 Objective-C Runtime 与 CoreGraphics FFI 调用 AppKit NSStatusBar，并安全通过通道回传动作至 GPUI 主循环"
)]
mod mac_tray {
    use std::ffi::{CString, c_char, c_void};
    use std::ptr::null_mut;
    use std::sync::{Mutex, Once, OnceLock};

    use tokio::sync::mpsc::UnboundedSender;

    use super::TrayAction;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct NSSize {
        width: f64,
        height: f64,
    }

    const NS_VARIABLE_STATUS_ITEM_LENGTH: f64 = -1.0;
    const K_CG_IMAGE_ALPHA_PREMULTIPLIED_LAST: u32 = 1;

    static TRAY_SENDER: OnceLock<Mutex<Option<UnboundedSender<TrayAction>>>> = OnceLock::new();
    static REGISTER_TARGET_CLASS: Once = Once::new();

    #[link(name = "objc", kind = "dylib")]
    unsafe extern "C" {
        fn objc_getClass(name: *const c_char) -> *mut c_void;
        fn sel_registerName(name: *const c_char) -> *mut c_void;
        fn objc_allocateClassPair(
            superclass: *mut c_void,
            name: *const c_char,
            extra_bytes: usize,
        ) -> *mut c_void;
        fn objc_registerClassPair(cls: *mut c_void);
        fn class_addMethod(
            cls: *mut c_void,
            name: *mut c_void,
            imp: *const c_void,
            types: *const c_char,
        ) -> i8;
        fn objc_msgSend();
    }

    #[link(name = "AppKit", kind = "framework")]
    unsafe extern "C" {}

    #[link(name = "Foundation", kind = "framework")]
    unsafe extern "C" {}

    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGColorSpaceCreateDeviceRGB() -> *mut c_void;
        fn CGColorSpaceRelease(space: *mut c_void);
        fn CGBitmapContextCreate(
            data: *mut c_void,
            width: usize,
            height: usize,
            bits_per_component: usize,
            bytes_per_row: usize,
            space: *mut c_void,
            bitmap_info: u32,
        ) -> *mut c_void;
        fn CGContextSetRGBFillColor(ctx: *mut c_void, r: f64, g: f64, b: f64, a: f64);
        fn CGContextBeginPath(ctx: *mut c_void);
        fn CGContextMoveToPoint(ctx: *mut c_void, x: f64, y: f64);
        fn CGContextAddLineToPoint(ctx: *mut c_void, x: f64, y: f64);
        fn CGContextAddCurveToPoint(
            ctx: *mut c_void,
            cp1x: f64,
            cp1y: f64,
            cp2x: f64,
            cp2y: f64,
            x: f64,
            y: f64,
        );
        fn CGContextClosePath(ctx: *mut c_void);
        fn CGContextFillPath(ctx: *mut c_void);
        fn CGBitmapContextCreateImage(ctx: *mut c_void) -> *mut c_void;
        fn CGContextRelease(ctx: *mut c_void);
        fn CGImageRelease(image: *mut c_void);
    }

    fn send_action(action: TrayAction) {
        if let Some(lock) = TRAY_SENDER.get()
            && let Ok(guard) = lock.lock()
            && let Some(tx) = guard.as_ref()
        {
            let _ = tx.send(action);
        }
    }

    unsafe extern "C" fn on_show_window(
        _this: *mut c_void,
        _cmd: *mut c_void,
        _sender: *mut c_void,
    ) {
        send_action(TrayAction::ShowMainWindow);
    }

    unsafe extern "C" fn on_quit(_this: *mut c_void, _cmd: *mut c_void, _sender: *mut c_void) {
        send_action(TrayAction::Quit);
    }

    unsafe fn cls(name: &str) -> *mut c_void {
        let Ok(cstr) = CString::new(name) else {
            return null_mut();
        };
        unsafe { objc_getClass(cstr.as_ptr()) }
    }

    unsafe fn sel(name: &str) -> *mut c_void {
        let Ok(cstr) = CString::new(name) else {
            return null_mut();
        };
        unsafe { sel_registerName(cstr.as_ptr()) }
    }

    unsafe fn msg0_ptr(obj: *mut c_void, selector: *mut c_void) -> *mut c_void {
        let f: unsafe extern "C" fn(*mut c_void, *mut c_void) -> *mut c_void =
            unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
        unsafe { f(obj, selector) }
    }

    unsafe fn msg0_void(obj: *mut c_void, selector: *mut c_void) {
        let f: unsafe extern "C" fn(*mut c_void, *mut c_void) =
            unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
        unsafe { f(obj, selector) };
    }

    unsafe fn msg1_ptr(obj: *mut c_void, selector: *mut c_void, a1: *mut c_void) -> *mut c_void {
        let f: unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void) -> *mut c_void =
            unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
        unsafe { f(obj, selector, a1) }
    }

    unsafe fn msg1_void(obj: *mut c_void, selector: *mut c_void, a1: *mut c_void) {
        let f: unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void) =
            unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
        unsafe { f(obj, selector, a1) };
    }

    unsafe fn msg1_f64_ptr(obj: *mut c_void, selector: *mut c_void, a1: f64) -> *mut c_void {
        let f: unsafe extern "C" fn(*mut c_void, *mut c_void, f64) -> *mut c_void =
            unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
        unsafe { f(obj, selector, a1) }
    }

    unsafe fn msg1_bool_void(obj: *mut c_void, selector: *mut c_void, a1: i8) {
        let f: unsafe extern "C" fn(*mut c_void, *mut c_void, i8) =
            unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
        unsafe { f(obj, selector, a1) };
    }

    unsafe fn ns_string(text: &str) -> *mut c_void {
        let ns_str_cls = unsafe { cls("NSString") };
        if ns_str_cls.is_null() {
            return null_mut();
        }
        let Ok(cstr) = CString::new(text) else {
            return null_mut();
        };
        let f: unsafe extern "C" fn(*mut c_void, *mut c_void, *const c_char) -> *mut c_void =
            unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
        unsafe { f(ns_str_cls, sel("stringWithUTF8String:"), cstr.as_ptr()) }
    }

    unsafe fn make_menu_item(
        title: &str,
        action_sel: *mut c_void,
        target: *mut c_void,
    ) -> *mut c_void {
        let item_cls = unsafe { cls("NSMenuItem") };
        if item_cls.is_null() {
            return null_mut();
        }
        let alloc = unsafe { msg0_ptr(item_cls, sel("alloc")) };
        if alloc.is_null() {
            return null_mut();
        }
        let ns_title = unsafe { ns_string(title) };
        let empty = unsafe { ns_string("") };
        let init_fn: unsafe extern "C" fn(
            *mut c_void,
            *mut c_void,
            *mut c_void,
            *mut c_void,
            *mut c_void,
        ) -> *mut c_void = unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
        let item = unsafe {
            init_fn(
                alloc,
                sel("initWithTitle:action:keyEquivalent:"),
                ns_title,
                action_sel,
                empty,
            )
        };
        if !item.is_null() {
            unsafe { msg1_void(item, sel("setTarget:"), target) };
        }
        item
    }

    /// 以 CoreGraphics 绘制 36×36（@2x 18pt）单色透明模板 `NSImage`，严格复刻官方 `zenpie-symbol-mono-ink.svg` 双路径。
    unsafe fn create_template_brand_image() -> *mut c_void {
        let color_space = unsafe { CGColorSpaceCreateDeviceRGB() };
        if color_space.is_null() {
            return null_mut();
        }
        let dim = 36usize;
        let ctx = unsafe {
            CGBitmapContextCreate(
                null_mut(),
                dim,
                dim,
                8,
                dim * 4,
                color_space,
                K_CG_IMAGE_ALPHA_PREMULTIPLIED_LAST,
            )
        };
        unsafe { CGColorSpaceRelease(color_space) };
        if ctx.is_null() {
            return null_mut();
        }

        let canvas = dim as f64;
        let scale = 30.0_f64 / 246.05_f64;
        let tx = (canvas - 226.0 * scale) * 0.5;
        let ty = (canvas - 246.05 * scale) * 0.5;
        let pt = |x: f64, y: f64| -> (f64, f64) {
            let sx = x - 15.0;
            let sy = y - 5.35;
            (tx + sx * scale, canvas - (ty + sy * scale))
        };

        unsafe {
            CGContextSetRGBFillColor(ctx, 0.0, 0.0, 0.0, 1.0);

            // 上半几何面片
            CGContextBeginPath(ctx);
            let (x, y) = pt(34.18, 63.91);
            CGContextMoveToPoint(ctx, x, y);
            let (x, y) = pt(114.0, 23.99);
            CGContextAddLineToPoint(ctx, x, y);
            let (c1x, c1y) = pt(120.94, 20.52);
            let (c2x, c2y) = pt(129.09, 20.47);
            let (x, y) = pt(136.07, 23.85);
            CGContextAddCurveToPoint(ctx, c1x, c1y, c2x, c2y, x, y);
            let (x, y) = pt(214.84, 61.98);
            CGContextAddLineToPoint(ctx, x, y);
            let (c1x, c1y) = pt(221.49, 65.2);
            let (c2x, c2y) = pt(225.0, 70.8);
            let (x, y) = pt(225.0, 78.18);
            CGContextAddCurveToPoint(ctx, c1x, c1y, c2x, c2y, x, y);
            let (x, y) = pt(225.0, 156.67);
            CGContextAddLineToPoint(ctx, x, y);
            let (c1x, c1y) = pt(225.0, 166.8);
            let (c2x, c2y) = pt(218.57, 171.65);
            let (x, y) = pt(211.75, 169.19);
            CGContextAddCurveToPoint(ctx, c1x, c1y, c2x, c2y, x, y);
            let (x, y) = pt(142.05, 144.1);
            CGContextAddLineToPoint(ctx, x, y);
            let (c1x, c1y) = pt(140.65, 143.59);
            let (c2x, c2y) = pt(140.27, 141.79);
            let (x, y) = pt(141.35, 140.77);
            CGContextAddCurveToPoint(ctx, c1x, c1y, c2x, c2y, x, y);
            let (x, y) = pt(169.67, 113.79);
            CGContextAddLineToPoint(ctx, x, y);
            let (x, y) = pt(34.36, 66.67);
            CGContextAddLineToPoint(ctx, x, y);
            let (c1x, c1y) = pt(33.1, 66.23);
            let (c2x, c2y) = pt(32.99, 64.5);
            let (x, y) = pt(34.18, 63.91);
            CGContextAddCurveToPoint(ctx, c1x, c1y, c2x, c2y, x, y);
            CGContextClosePath(ctx);
            CGContextFillPath(ctx);

            // 下半几何面片
            CGContextBeginPath(ctx);
            let (x, y) = pt(37.95, 136.71);
            CGContextMoveToPoint(ctx, x, y);
            let (x, y) = pt(97.65, 111.0);
            CGContextAddLineToPoint(ctx, x, y);
            let (c1x, c1y) = pt(99.93, 110.01);
            let (c2x, c2y) = pt(101.8, 109.84);
            let (x, y) = pt(103.5, 110.26);
            CGContextAddCurveToPoint(ctx, c1x, c1y, c2x, c2y, x, y);
            let (x, y) = pt(113.57, 112.77);
            CGContextAddLineToPoint(ctx, x, y);
            let (c1x, c1y) = pt(116.94, 113.61);
            let (c2x, c2y) = pt(118.45, 117.54);
            let (x, y) = pt(116.51, 120.42);
            CGContextAddCurveToPoint(ctx, c1x, c1y, c2x, c2y, x, y);
            let (x, y) = pt(89.75, 160.09);
            CGContextAddLineToPoint(ctx, x, y);
            let (x, y) = pt(190.37, 197.51);
            CGContextAddLineToPoint(ctx, x, y);
            let (c1x, c1y) = pt(191.97, 198.1);
            let (c2x, c2y) = pt(192.13, 200.31);
            let (x, y) = pt(190.64, 201.13);
            CGContextAddCurveToPoint(ctx, c1x, c1y, c2x, c2y, x, y);
            let (x, y) = pt(134.87, 231.92);
            CGContextAddLineToPoint(ctx, x, y);
            let (c1x, c1y) = pt(127.2, 236.15);
            let (c2x, c2y) = pt(118.0, 236.55);
            let (x, y) = pt(109.99, 233.0);
            CGContextAddCurveToPoint(ctx, c1x, c1y, c2x, c2y, x, y);
            let (x, y) = pt(40.58, 202.24);
            CGContextAddLineToPoint(ctx, x, y);
            let (c1x, c1y) = pt(34.44, 199.53);
            let (c2x, c2y) = pt(31.0, 194.23);
            let (x, y) = pt(31.0, 187.52);
            CGContextAddCurveToPoint(ctx, c1x, c1y, c2x, c2y, x, y);
            let (x, y) = pt(31.0, 147.27);
            CGContextAddLineToPoint(ctx, x, y);
            let (c1x, c1y) = pt(31.0, 142.43);
            let (c2x, c2y) = pt(33.51, 138.62);
            let (x, y) = pt(37.95, 136.71);
            CGContextAddCurveToPoint(ctx, c1x, c1y, c2x, c2y, x, y);
            CGContextClosePath(ctx);
            CGContextFillPath(ctx);
        }

        let cg_image = unsafe { CGBitmapContextCreateImage(ctx) };
        unsafe { CGContextRelease(ctx) };
        if cg_image.is_null() {
            return null_mut();
        }

        let ns_image_cls = unsafe { cls("NSImage") };
        if ns_image_cls.is_null() {
            unsafe { CGImageRelease(cg_image) };
            return null_mut();
        }
        let alloc = unsafe { msg0_ptr(ns_image_cls, sel("alloc")) };
        if alloc.is_null() {
            unsafe { CGImageRelease(cg_image) };
            return null_mut();
        }
        let init_fn: unsafe extern "C" fn(
            *mut c_void,
            *mut c_void,
            *mut c_void,
            NSSize,
        ) -> *mut c_void = unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
        let ns_image = unsafe {
            init_fn(
                alloc,
                sel("initWithCGImage:size:"),
                cg_image,
                NSSize {
                    width: 18.0,
                    height: 18.0,
                },
            )
        };
        unsafe { CGImageRelease(cg_image) };
        if !ns_image.is_null() {
            unsafe { msg1_bool_void(ns_image, sel("setTemplate:"), 1) };
        }
        ns_image
    }

    unsafe fn ensure_target_class() -> *mut c_void {
        REGISTER_TARGET_CLASS.call_once(|| {
            let ns_object = unsafe { cls("NSObject") };
            if ns_object.is_null() {
                return;
            }
            let Ok(class_name) = CString::new("ZenPieMacTrayTarget") else {
                return;
            };
            let target_cls = unsafe { objc_allocateClassPair(ns_object, class_name.as_ptr(), 0) };
            if target_cls.is_null() {
                return;
            }
            if let Ok(sig) = CString::new("v@:@") {
                unsafe {
                    class_addMethod(
                        target_cls,
                        sel("onShowWindow:"),
                        on_show_window as *const c_void,
                        sig.as_ptr(),
                    );
                    class_addMethod(
                        target_cls,
                        sel("onQuit:"),
                        on_quit as *const c_void,
                        sig.as_ptr(),
                    );
                }
            }
            unsafe { objc_registerClassPair(target_cls) };
        });
        unsafe { cls("ZenPieMacTrayTarget") }
    }

    pub(super) struct MacTray {
        status_item: *mut c_void,
        menu: *mut c_void,
        target: *mut c_void,
    }

    impl MacTray {
        /// 在 macOS 菜单栏安装单色模板状态图标及右键/左键下拉菜单。无头或不可用时安全返回 `None`。
        pub(super) fn install(tx: UnboundedSender<TrayAction>) -> Option<Self> {
            let sender_slot = TRAY_SENDER.get_or_init(|| Mutex::new(None));
            if let Ok(mut guard) = sender_slot.lock() {
                *guard = Some(tx);
            }

            unsafe {
                let pool_cls = cls("NSAutoreleasePool");
                let pool = if !pool_cls.is_null() {
                    let a = msg0_ptr(pool_cls, sel("alloc"));
                    if !a.is_null() {
                        msg0_ptr(a, sel("init"))
                    } else {
                        null_mut()
                    }
                } else {
                    null_mut()
                };

                let result = (|| -> Option<Self> {
                    let bar_cls = cls("NSStatusBar");
                    if bar_cls.is_null() {
                        return None;
                    }
                    let bar = msg0_ptr(bar_cls, sel("systemStatusBar"));
                    if bar.is_null() {
                        return None;
                    }
                    let item = msg1_f64_ptr(
                        bar,
                        sel("statusItemWithLength:"),
                        NS_VARIABLE_STATUS_ITEM_LENGTH,
                    );
                    if item.is_null() {
                        return None;
                    }
                    let button = msg0_ptr(item, sel("button"));
                    if button.is_null() {
                        msg1_void(bar, sel("removeStatusItem:"), item);
                        return None;
                    }

                    let target_cls = ensure_target_class();
                    if target_cls.is_null() {
                        msg1_void(bar, sel("removeStatusItem:"), item);
                        return None;
                    }
                    let target_alloc = msg0_ptr(target_cls, sel("alloc"));
                    let target = if target_alloc.is_null() {
                        null_mut()
                    } else {
                        msg0_ptr(target_alloc, sel("init"))
                    };
                    if target.is_null() {
                        msg1_void(bar, sel("removeStatusItem:"), item);
                        return None;
                    }

                    let menu_cls = cls("NSMenu");
                    let menu_alloc = if menu_cls.is_null() {
                        null_mut()
                    } else {
                        msg0_ptr(menu_cls, sel("alloc"))
                    };
                    let menu = if menu_alloc.is_null() {
                        null_mut()
                    } else {
                        msg1_ptr(menu_alloc, sel("initWithTitle:"), ns_string("ZenPie"))
                    };
                    if menu.is_null() {
                        msg0_void(target, sel("release"));
                        msg1_void(bar, sel("removeStatusItem:"), item);
                        return None;
                    }

                    let show_item =
                        make_menu_item("显示 ZenPie 主窗口", sel("onShowWindow:"), target);
                    if !show_item.is_null() {
                        msg1_void(menu, sel("addItem:"), show_item);
                        msg0_void(show_item, sel("release"));
                    }
                    let item_cls = cls("NSMenuItem");
                    if !item_cls.is_null() {
                        let sep = msg0_ptr(item_cls, sel("separatorItem"));
                        if !sep.is_null() {
                            msg1_void(menu, sel("addItem:"), sep);
                        }
                    }
                    let quit_item = make_menu_item("退出 ZenPie", sel("onQuit:"), target);
                    if !quit_item.is_null() {
                        msg1_void(menu, sel("addItem:"), quit_item);
                        msg0_void(quit_item, sel("release"));
                    }

                    let img = create_template_brand_image();
                    if !img.is_null() {
                        msg1_void(button, sel("setImage:"), img);
                        msg0_void(img, sel("release"));
                    } else {
                        msg1_void(button, sel("setTitle:"), ns_string("ZenPie"));
                    }
                    msg1_void(button, sel("setToolTip:"), ns_string("ZenPie"));
                    msg1_void(item, sel("setMenu:"), menu);
                    let _ = msg0_ptr(item, sel("retain"));

                    Some(Self {
                        status_item: item,
                        menu,
                        target,
                    })
                })();

                if !pool.is_null() {
                    msg0_void(pool, sel("drain"));
                }
                result
            }
        }

        pub(super) fn shutdown(&mut self) {
            if let Some(lock) = TRAY_SENDER.get()
                && let Ok(mut guard) = lock.lock()
            {
                *guard = None;
            }
            if !self.status_item.is_null() {
                unsafe {
                    let bar_cls = cls("NSStatusBar");
                    if !bar_cls.is_null() {
                        let bar = msg0_ptr(bar_cls, sel("systemStatusBar"));
                        if !bar.is_null() {
                            msg1_void(bar, sel("removeStatusItem:"), self.status_item);
                        }
                    }
                    msg0_void(self.status_item, sel("release"));
                }
                self.status_item = null_mut();
            }
            if !self.menu.is_null() {
                unsafe { msg0_void(self.menu, sel("release")) };
                self.menu = null_mut();
            }
            if !self.target.is_null() {
                unsafe { msg0_void(self.target, sel("release")) };
                self.target = null_mut();
            }
        }
    }

    impl Drop for MacTray {
        fn drop(&mut self) {
            self.shutdown();
        }
    }
}

#[cfg(windows)]
#[allow(
    unsafe_code,
    reason = "Windows 通知区域托盘图标直接调用已启用的 windows::Win32::UI::Shell::Shell_NotifyIconW 与弹出菜单 API，零新增 Cargo 依赖"
)]
mod win_tray {
    use std::ffi::c_void;
    use std::sync::{Mutex, OnceLock, mpsc};
    use std::thread::JoinHandle;

    use tokio::sync::mpsc::UnboundedSender;
    use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM};
    use windows::Win32::UI::Shell::{
        NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW, Shell_NotifyIconW,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        AppendMenuW, CreateIconFromResourceEx, CreatePopupMenu, CreateWindowExW, DefWindowProcW,
        DestroyIcon, DestroyMenu, DestroyWindow, DispatchMessageW, GetCursorPos, GetMessageW,
        HICON, IMAGE_FLAGS, MF_SEPARATOR, MF_STRING, MSG, PostMessageW, PostQuitMessage,
        RegisterClassW, SetForegroundWindow, TPM_BOTTOMALIGN, TPM_LEFTALIGN, TPM_NONOTIFY,
        TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenu, TranslateMessage, WINDOW_EX_STYLE,
        WINDOW_STYLE, WM_APP, WM_CLOSE, WM_CONTEXTMENU, WM_DESTROY, WM_LBUTTONDBLCLK, WM_LBUTTONUP,
        WM_NULL, WM_RBUTTONUP, WNDCLASSW, WS_OVERLAPPED,
    };
    use windows::core::PCWSTR;

    use super::{TrayAction, win_icon};

    const TRAY_CALLBACK_MSG: u32 = WM_APP + 1;
    const TRAY_ICON_UID: u32 = 1;
    const MENU_ID_SHOW: usize = 1001;
    const MENU_ID_QUIT: usize = 1002;

    static WIN_TRAY_SENDER: OnceLock<Mutex<Option<UnboundedSender<TrayAction>>>> = OnceLock::new();

    fn to_wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn send_action(action: TrayAction) {
        if let Some(lock) = WIN_TRAY_SENDER.get()
            && let Ok(guard) = lock.lock()
            && let Some(tx) = guard.as_ref()
        {
            let _ = tx.send(action);
        }
    }

    unsafe fn show_context_menu(hwnd: HWND) {
        let Ok(menu) = (unsafe { CreatePopupMenu() }) else {
            return;
        };
        let show_label = to_wide("显示 ZenPie 主窗口");
        let quit_label = to_wide("退出 ZenPie");
        let _ = unsafe { AppendMenuW(menu, MF_STRING, MENU_ID_SHOW, PCWSTR(show_label.as_ptr())) };
        let _ = unsafe { AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null()) };
        let _ = unsafe { AppendMenuW(menu, MF_STRING, MENU_ID_QUIT, PCWSTR(quit_label.as_ptr())) };

        let mut pt = POINT::default();
        if unsafe { GetCursorPos(&mut pt) }.is_ok() {
            let _ = unsafe { SetForegroundWindow(hwnd) };
            let cmd = unsafe {
                TrackPopupMenu(
                    menu,
                    TPM_LEFTALIGN
                        | TPM_BOTTOMALIGN
                        | TPM_RIGHTBUTTON
                        | TPM_RETURNCMD
                        | TPM_NONOTIFY,
                    pt.x,
                    pt.y,
                    None,
                    hwnd,
                    None,
                )
            };
            let _ = unsafe { PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0)) };
            match cmd.0 as usize {
                MENU_ID_SHOW => send_action(TrayAction::ShowMainWindow),
                MENU_ID_QUIT => send_action(TrayAction::Quit),
                _ => {}
            }
        }
        let _ = unsafe { DestroyMenu(menu) };
    }

    unsafe extern "system" fn tray_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        match msg {
            TRAY_CALLBACK_MSG => {
                let event = (lparam.0 & 0xFFFF) as u32;
                match event {
                    WM_LBUTTONUP | WM_LBUTTONDBLCLK => send_action(TrayAction::ShowMainWindow),
                    WM_RBUTTONUP | WM_CONTEXTMENU => unsafe { show_context_menu(hwnd) },
                    _ => {}
                }
                LRESULT(0)
            }
            WM_CLOSE => {
                let _ = unsafe { DestroyWindow(hwnd) };
                LRESULT(0)
            }
            WM_DESTROY => {
                unsafe { PostQuitMessage(0) };
                LRESULT(0)
            }
            _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
        }
    }

    pub(super) struct WinTray {
        hwnd_raw: usize,
        thread: Option<JoinHandle<()>>,
    }

    impl WinTray {
        /// 在独立 Win32 消息线程上注册 `Shell_NotifyIconW` 托盘图标与右键菜单；失败时返回 `None`。
        pub(super) fn install(tx: UnboundedSender<TrayAction>) -> Option<Self> {
            let sender_slot = WIN_TRAY_SENDER.get_or_init(|| Mutex::new(None));
            if let Ok(mut guard) = sender_slot.lock() {
                *guard = Some(tx);
            }

            let (ready_tx, ready_rx) = mpsc::channel::<Option<usize>>();
            let thread = std::thread::Builder::new()
                .name("zenpie-win-tray".into())
                .spawn(move || {
                    let class_name = to_wide("ZenPieTrayHiddenWindow");
                    let wc = WNDCLASSW {
                        lpfnWndProc: Some(tray_wnd_proc),
                        hInstance: HINSTANCE::default(),
                        lpszClassName: PCWSTR(class_name.as_ptr()),
                        ..Default::default()
                    };
                    let _ = unsafe { RegisterClassW(&wc) };

                    let title = to_wide("ZenPie Tray");
                    let Ok(hwnd) = (unsafe {
                        CreateWindowExW(
                            WINDOW_EX_STYLE(0),
                            PCWSTR(class_name.as_ptr()),
                            PCWSTR(title.as_ptr()),
                            WS_OVERLAPPED,
                            0,
                            0,
                            0,
                            0,
                            None,
                            None,
                            None,
                            None::<*const c_void>,
                        )
                    }) else {
                        let _ = ready_tx.send(None);
                        return;
                    };

                    let hicon: HICON = win_icon::pick_ico_frame(win_icon::APP_ICO, 32)
                        .and_then(|(slice, dim)| unsafe {
                            CreateIconFromResourceEx(
                                slice,
                                true,
                                win_icon::ICON_VERSION,
                                dim,
                                dim,
                                IMAGE_FLAGS(0),
                            )
                            .ok()
                        })
                        .unwrap_or_default();

                    let mut nid = NOTIFYICONDATAW {
                        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
                        hWnd: hwnd,
                        uID: TRAY_ICON_UID,
                        uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
                        uCallbackMessage: TRAY_CALLBACK_MSG,
                        hIcon: hicon,
                        ..Default::default()
                    };
                    let tip: Vec<u16> = "ZenPie".encode_utf16().collect();
                    for (dst, src) in nid.szTip.iter_mut().zip(tip.iter()) {
                        *dst = *src;
                    }

                    if !unsafe { Shell_NotifyIconW(NIM_ADD, &nid) }.as_bool() {
                        if !hicon.is_invalid() {
                            let _ = unsafe { DestroyIcon(hicon) };
                        }
                        let _ = unsafe { DestroyWindow(hwnd) };
                        let _ = ready_tx.send(None);
                        return;
                    }

                    let _ = ready_tx.send(Some(hwnd.0 as usize));

                    let mut msg = MSG::default();
                    while unsafe { GetMessageW(&mut msg, None, 0, 0) }.as_bool() {
                        let _ = unsafe { TranslateMessage(&msg) };
                        let _ = unsafe { DispatchMessageW(&msg) };
                    }

                    let _ = unsafe { Shell_NotifyIconW(NIM_DELETE, &nid) };
                    if !hicon.is_invalid() {
                        let _ = unsafe { DestroyIcon(hicon) };
                    }
                })
                .ok()?;

            match ready_rx.recv() {
                Ok(Some(hwnd_raw)) if hwnd_raw != 0 => Some(Self {
                    hwnd_raw,
                    thread: Some(thread),
                }),
                _ => {
                    let _ = thread.join();
                    None
                }
            }
        }

        pub(super) fn shutdown(&mut self) {
            if let Some(lock) = WIN_TRAY_SENDER.get()
                && let Ok(mut guard) = lock.lock()
            {
                *guard = None;
            }
            if self.hwnd_raw != 0 {
                let hwnd = HWND(self.hwnd_raw as *mut c_void);
                let _ = unsafe { PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0)) };
                self.hwnd_raw = 0;
            }
            if let Some(t) = self.thread.take() {
                let _ = t.join();
            }
        }
    }

    impl Drop for WinTray {
        fn drop(&mut self) {
            self.shutdown();
        }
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

#[derive(Debug, PartialEq)]
struct Args {
    theme: Option<ThemeMode>,
    size: Option<(f32, f32)>,
    exit_after: Option<Duration>,
    demo: bool,
    gallery: bool,
    worst_case: bool,
    minimized: bool,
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
        minimized: false,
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
            "--minimized" => args.minimized = true,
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
    window_prefs: desktop::prefs::WindowPrefs,
    explicit_size: bool,
    shell_options: AppShellOptions,
    is_demo_launch: bool,
    worst_case: bool,
    last_tab: NavTab,
}

fn build_window_options(
    window_prefs: &desktop::prefs::WindowPrefs,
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
    let win_prefs = desktop::prefs::WindowPrefs {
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
        let (mut prefs, _) = desktop::prefs::DesktopPrefs::load(&dirs.config);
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
                st.active_shell = Some(shell);
                drop(st);
                cx.activate(true);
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
    desktop::win_install::set_started_minimized(args.minimized);
    #[cfg(windows)]
    win_shell::register_backends();

    let (tray_tx, mut tray_rx) = tokio::sync::mpsc::unbounded_channel::<TrayAction>();
    install_window_hooks(tray_tx.clone());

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
        match acquire_desktop_instance(&dirs.runtime, tray_tx.clone()) {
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

    let app = gpui_kit::application().with_assets(desktop::icons::DesktopAssets);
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
        desktop::theme::register_fonts(cx);
        desktop::theme::apply_theme(initial_theme, cx);
        bind_shell_keys(cx);
        bind_workbench_keys(cx);
        bind_models_keys(cx);
        bind_capabilities_keys(cx);
        bind_plugins_keys(cx);
        install_native_menus(cx);

        let tray = if LifecyclePolicy::should_init_tray(args.gallery, args.exit_after.is_some()) {
            NativeTray::install(tray_tx.clone())
        } else {
            NativeTray::disabled()
        };
        let policy = LifecyclePolicy {
            tray_available: tray.is_available(),
            is_demo: is_demo_launch,
            is_gallery: args.gallery,
            has_exit_after: args.exit_after.is_some(),
        };

        let initial_tab = args.page.unwrap_or(NavTab::Workbench);
        let shell_options = AppShellOptions::new()
            .with_initial_tab(initial_tab)
            .demo_mode(args.demo)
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

        // 统一完整退出清理钩子（覆盖 ⌘Q、菜单/托盘退出、Linux 无托盘关窗及 StoreEvent::QuitRequested）：
        // 清理托盘图标并优雅排空停止本机托管 zenpied，确保退出后零后台残留进程。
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
                        let _ = desktop::daemonctl::stop_local_daemon_blocking(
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
            // `--minimized` 且托盘可用：静默驻留系统托盘，不弹出初始窗口；实时模式下在后台拉起 zenpied
            if !is_demo_launch && let Ok(exe) = std::env::current_exe() {
                let daemon_path =
                    exe.with_file_name(format!("zenpied{}", std::env::consts::EXE_SUFFIX));
                cx.background_executor()
                    .spawn(async move {
                        let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                            .enable_all()
                            .build()
                        else {
                            return;
                        };
                        rt.block_on(async move {
                            let _ = desktop::daemonctl::DaemonCtl::start(
                                &desktop::daemonctl::DaemonOptions::new(daemon_path),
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

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use desktop::orrery::CameraPose;
    use desktop::tokens::ThemeMode;
    use desktop::ui::NavTab;

    use super::{Args, CliAction, LifecyclePolicy, WindowCloseOutcome, parse_args};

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
            "--minimized",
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
                minimized: true,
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
                minimized: false,
                page: None,
                orrery: Some(CameraPose::Expanded),
            }))
        );
        assert!(parse_args(["--unknown"]).is_err());
        assert!(parse_args(["--page", "invalid"]).is_err());
        assert!(parse_args(["--orrery", "invalid"]).is_err());
    }

    #[test]
    fn lifecycle_policy_distinguishes_tray_close_from_full_quit() {
        // 托盘初始化门禁：仅正常 / demo 模式安装托盘，gallery 与 --exit-after-ms 绝不挂托盘
        assert!(LifecyclePolicy::should_init_tray(false, false));
        assert!(!LifecyclePolicy::should_init_tray(true, false));
        assert!(!LifecyclePolicy::should_init_tray(false, true));
        assert!(!LifecyclePolicy::should_init_tray(true, true));

        // 1. Live 模式 + 托盘可用：关闭窗口仅关闭主窗并保持 zenpied，显式退出则停止本机网关
        let live_with_tray = LifecyclePolicy {
            tray_available: true,
            is_demo: false,
            is_gallery: false,
            has_exit_after: false,
        };
        assert_eq!(
            live_with_tray.on_window_close(),
            WindowCloseOutcome::CloseToTray
        );
        assert!(live_with_tray.should_stop_local_daemon_on_quit());

        // 2. Live 模式 + 无可用托盘（如 Linux 无托盘桌面）：关闭窗口直接走完整退出并停止本机网关（PRODUCT.md:25）
        let linux_no_tray = LifecyclePolicy {
            tray_available: false,
            is_demo: false,
            is_gallery: false,
            has_exit_after: false,
        };
        assert_eq!(
            linux_no_tray.on_window_close(),
            WindowCloseOutcome::FullQuit
        );
        assert!(linux_no_tray.should_stop_local_daemon_on_quit());

        // 3. Demo 模式 + 托盘可用：关闭窗口可测试托盘驻留，但退出绝不误杀用户本机真实 zenpied
        let demo_with_tray = LifecyclePolicy {
            tray_available: true,
            is_demo: true,
            is_gallery: false,
            has_exit_after: false,
        };
        assert_eq!(
            demo_with_tray.on_window_close(),
            WindowCloseOutcome::CloseToTray
        );
        assert!(!demo_with_tray.should_stop_local_daemon_on_quit());

        // 4. --exit-after-ms 冒烟与 --gallery 画廊：强制关闭即退出且不碰真实 zenpied
        let smoke = LifecyclePolicy {
            tray_available: false,
            is_demo: true,
            is_gallery: false,
            has_exit_after: true,
        };
        assert_eq!(smoke.on_window_close(), WindowCloseOutcome::FullQuit);
        assert!(!smoke.should_stop_local_daemon_on_quit());

        let gallery = LifecyclePolicy {
            tray_available: true,
            is_demo: false,
            is_gallery: true,
            has_exit_after: false,
        };
        assert_eq!(gallery.on_window_close(), WindowCloseOutcome::FullQuit);
        assert!(!gallery.should_stop_local_daemon_on_quit());
    }
}
