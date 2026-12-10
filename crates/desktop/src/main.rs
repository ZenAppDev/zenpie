//! ZenPie Desktop 入口。
//!
//! ```text
//! zenpie-desktop [--page <overview|models|agents|capability:mcp-hub|plugins|usage|settings>]
//!                [--theme light|dark] [--drawer] [--size 1400x880] [--exit-after-ms N]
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

use std::cell::{Cell, RefCell};
use std::process::ExitCode;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
#[cfg(any(target_os = "windows", target_os = "macos"))]
use std::time::{Instant, SystemTime};

use desktop::prefs::DesktopPrefs;
use desktop::shell::PageId;
use desktop::tokens::{ThemeMode, size};
use desktop::tray::{CloseAction, CloseDecisionInput, decide_window_close};
#[cfg(any(target_os = "windows", target_os = "macos"))]
use desktop::tray::{
    POPUP_TOGGLE_DEBOUNCE, QuitScope, RectF, TrayAnchor, TrayEvent, TraySnapshot, TrayStore,
    TraySyncHandle, compute_popover_placement, compute_quick_menu_placement, infer_anchor_edge,
    normalize_scale_factor, resolve_anchor, spawn_tray_sync_worker_with_callbacks,
};
#[cfg(any(target_os = "windows", target_os = "macos"))]
use desktop::tray_memory::{
    GPU_DETACH_DELAY, MEMORY_RECLAIM_DELAY, TrayWindowLifecycle, reclaim_tray_idle_memory,
    should_start_tray_headless,
};
#[cfg(any(target_os = "windows", target_os = "macos"))]
use desktop::tray_popover::{
    TrayMenuView, TrayPopoverView, desired_quick_menu_height, fixed_popover_height,
    popover_backdrop,
};
#[cfg(any(target_os = "windows", target_os = "macos"))]
use desktop::ui::window_background_appearance;
use desktop::ui::{ShellView, apply_theme};
use desktop::win_install::{self, SelfInstallOutcome, WindowCommand};
use gpui_kit::component::TitleBar;
use gpui_kit::*;

const USAGE: &str = "\
用法：zenpie-desktop [选项]

选项：
  --page <PAGE>          初始页面（overview|models|agents|capability:mcp-hub|plugins|usage|settings）
  --theme <light|dark>   初始主题
  --drawer               启动时展开侧边抽屉
  --demo                 以演示数据启动，不连接本机 zenpied
  --minimized            启动时隐藏主窗口（后台运行网关，供开机自启使用）
  --size <WxH>           初始窗口尺寸（如 1400x880）
  --exit-after-ms <MS>   渲染指定毫秒后自动干净退出
  -V, --version          打印版本号
  -h, --help             打印帮助信息";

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
    const HANDLE_FLAG_INHERIT: u32 = 0x0000_0001;
    const INVALID_HANDLE_VALUE: *mut c_void = std::ptr::without_provenance_mut(usize::MAX);

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn AttachConsole(dw_process_id: u32) -> i32;
        fn GetStdHandle(n_std_handle: u32) -> *mut c_void;
        fn SetStdHandle(n_std_handle: u32, h_handle: *mut c_void) -> i32;
        fn GetFileType(h_file: *mut c_void) -> u32;
        fn SetHandleInformation(h_object: *mut c_void, dw_mask: u32, dw_flags: u32) -> i32;
    }

    /// 清除标准句柄的 `HANDLE_FLAG_INHERIT`，防止脱离 OTA helper 或重拉起进程继承调用方管道导致挂起。
    pub(super) fn clear_std_handle_inheritance() {
        for kind in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
            let handle = unsafe { GetStdHandle(kind) };
            if !handle.is_null() && handle != INVALID_HANDLE_VALUE {
                unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0) };
            }
        }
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

#[allow(
    unsafe_code,
    reason = "Invokes linked mimalloc mi_collect to reclaim freed allocator arenas when idle in the system tray"
)]
mod process_memory {
    unsafe extern "C" {
        fn mi_collect(force: bool);
    }

    fn collect_allocator() {
        // SAFETY: `mimalloc::MiMalloc` is this binary's `#[global_allocator]` and
        // `libmimalloc-sys` compiles `mi_collect` unconditionally in `static.c`.
        // On Windows, pass `force = false` so warm pages stay mapped and opening the tray
        // popup never stalls on hard page faults.
        unsafe { mi_collect(!cfg!(windows)) };
    }

    fn trim_working_set() {
        // Intentionally a no-op on Windows: calling `SetProcessWorkingSetSize(-1, -1)` right
        // after closing the tray popup evicts resident D3D11/DXGI driver DLLs and DirectWrite
        // font tables, turning subsequent tray clicks into multi-second page-fault stalls.
    }

    pub(super) fn register_hooks() {
        desktop::tray_memory::register_memory_hooks(desktop::tray_memory::MemoryHooks {
            collect_allocator,
            trim_working_set,
        });
    }
}

#[cfg(target_os = "macos")]
#[allow(
    unsafe_code,
    reason = "macOS 13+ 通过 libobjc 与动态加载的 ServiceManagement.framework 调用 SMAppService.mainApp 注册系统「登录时打开」，并在启动期经 NSAppleEventManager 检测 keyAELaunchedAsLogInItem，零新增依赖且兼容 macOS 11+"
)]
mod macos_login_item {
    use std::ffi::{CStr, c_char, c_int, c_void};
    use std::sync::OnceLock;

    use desktop::autostart::{
        MacOsLoginItemHooks, MacOsLoginItemRegisterResult, MacOsLoginItemStatus,
        is_inside_macos_app_bundle,
    };

    const RTLD_LAZY: c_int = 0x1;
    const RTLD_LOCAL: c_int = 0x4;

    // SMAppServiceStatus (ServiceManagement/SMAppService.h)
    const SM_APP_SERVICE_NOT_REGISTERED: isize = 0;
    const SM_APP_SERVICE_ENABLED: isize = 1;
    const SM_APP_SERVICE_REQUIRES_APPROVAL: isize = 2;
    const SM_APP_SERVICE_NOT_FOUND: isize = 3;

    // Service Management error codes (ServiceManagement/SMErrors.h)
    const SM_ERR_INVALID_SIGNATURE: isize = 3;
    const SM_ERR_TOOL_NOT_VALID: isize = 5;
    const SM_ERR_JOB_NOT_FOUND: isize = 6;
    const SM_ERR_LAUNCH_DENIED_BY_USER: isize = 11;
    const SM_ERR_ALREADY_REGISTERED: isize = 12;

    // AppleEvent constants (AE/AppleEvents.h & AE/AERegistry.h)
    const K_AE_OPEN_APPLICATION: u32 = u32::from_be_bytes(*b"oapp");
    const KEY_AE_PROP_DATA: u32 = u32::from_be_bytes(*b"prdt");
    const KEY_AE_LAUNCHED_AS_LOGIN_ITEM: u32 = u32::from_be_bytes(*b"lgit");

    #[link(name = "objc")]
    unsafe extern "C" {
        fn objc_getClass(name: *const c_char) -> *mut c_void;
        fn sel_registerName(name: *const c_char) -> *mut c_void;
        fn objc_msgSend();
        fn objc_autoreleasePoolPush() -> *mut c_void;
        fn objc_autoreleasePoolPop(pool: *mut c_void);
    }

    unsafe extern "C" {
        fn dlopen(path: *const c_char, mode: c_int) -> *mut c_void;
    }

    struct AutoreleasePool(*mut c_void);

    impl AutoreleasePool {
        fn new() -> Self {
            // SAFETY: libobjc is always linked in macOS GUI binaries; push/pop are paired via Drop.
            Self(unsafe { objc_autoreleasePoolPush() })
        }
    }

    impl Drop for AutoreleasePool {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: matches `objc_autoreleasePoolPush` on the same thread.
                unsafe { objc_autoreleasePoolPop(self.0) };
            }
        }
    }

    #[inline]
    unsafe fn sel(name: &CStr) -> *mut c_void {
        // SAFETY: `name` is a valid NUL-terminated C string.
        unsafe { sel_registerName(name.as_ptr()) }
    }

    #[inline]
    unsafe fn msg_send_id(receiver: *mut c_void, selector: *mut c_void) -> *mut c_void {
        // SAFETY: casting `objc_msgSend` to the exact non-variadic ABI signature is required on ARM64.
        let f: unsafe extern "C" fn(*mut c_void, *mut c_void) -> *mut c_void =
            unsafe { std::mem::transmute(objc_msgSend as *const ()) };
        unsafe { f(receiver, selector) }
    }

    #[inline]
    unsafe fn msg_send_isize(receiver: *mut c_void, selector: *mut c_void) -> isize {
        let f: unsafe extern "C" fn(*mut c_void, *mut c_void) -> isize =
            unsafe { std::mem::transmute(objc_msgSend as *const ()) };
        unsafe { f(receiver, selector) }
    }

    #[inline]
    unsafe fn msg_send_u32(receiver: *mut c_void, selector: *mut c_void) -> u32 {
        let f: unsafe extern "C" fn(*mut c_void, *mut c_void) -> u32 =
            unsafe { std::mem::transmute(objc_msgSend as *const ()) };
        unsafe { f(receiver, selector) }
    }

    #[inline]
    unsafe fn msg_send_id_u32(
        receiver: *mut c_void,
        selector: *mut c_void,
        arg: u32,
    ) -> *mut c_void {
        let f: unsafe extern "C" fn(*mut c_void, *mut c_void, u32) -> *mut c_void =
            unsafe { std::mem::transmute(objc_msgSend as *const ()) };
        unsafe { f(receiver, selector, arg) }
    }

    #[inline]
    unsafe fn msg_send_bool_err(
        receiver: *mut c_void,
        selector: *mut c_void,
        err_out: *mut *mut c_void,
    ) -> bool {
        let f: unsafe extern "C" fn(*mut c_void, *mut c_void, *mut *mut c_void) -> i8 =
            unsafe { std::mem::transmute(objc_msgSend as *const ()) };
        unsafe { f(receiver, selector, err_out) != 0 }
    }

    #[inline]
    unsafe fn msg_send_void(receiver: *mut c_void, selector: *mut c_void) {
        let f: unsafe extern "C" fn(*mut c_void, *mut c_void) =
            unsafe { std::mem::transmute(objc_msgSend as *const ()) };
        unsafe { f(receiver, selector) };
    }

    #[inline]
    unsafe fn msg_send_cstr(receiver: *mut c_void, selector: *mut c_void) -> *const c_char {
        let f: unsafe extern "C" fn(*mut c_void, *mut c_void) -> *const c_char =
            unsafe { std::mem::transmute(objc_msgSend as *const ()) };
        unsafe { f(receiver, selector) }
    }

    fn ensure_service_management_loaded() -> bool {
        static LOADED: OnceLock<bool> = OnceLock::new();
        *LOADED.get_or_init(|| {
            // SAFETY: static path string; RTLD_LAZY | RTLD_LOCAL loads the system framework once.
            let handle = unsafe {
                dlopen(
                    c"/System/Library/Frameworks/ServiceManagement.framework/ServiceManagement"
                        .as_ptr(),
                    RTLD_LAZY | RTLD_LOCAL,
                )
            };
            !handle.is_null()
        })
    }

    fn running_inside_app_bundle() -> bool {
        std::env::current_exe()
            .map(|exe| is_inside_macos_app_bundle(&exe))
            .unwrap_or(false)
    }

    unsafe fn sm_app_service_class() -> Option<*mut c_void> {
        if !running_inside_app_bundle() || !ensure_service_management_loaded() {
            return None;
        }
        // SAFETY: ServiceManagement.framework has been loaded; on macOS < 13 this returns null.
        let cls = unsafe { objc_getClass(c"SMAppService".as_ptr()) };
        (!cls.is_null()).then_some(cls)
    }

    unsafe fn main_app_service() -> Option<*mut c_void> {
        let cls = unsafe { sm_app_service_class()? };
        let svc = unsafe { msg_send_id(cls, sel(c"mainAppService")) };
        (!svc.is_null()).then_some(svc)
    }

    fn map_status(raw: isize) -> MacOsLoginItemStatus {
        match raw {
            SM_APP_SERVICE_NOT_REGISTERED => MacOsLoginItemStatus::NotRegistered,
            SM_APP_SERVICE_ENABLED => MacOsLoginItemStatus::Enabled,
            SM_APP_SERVICE_REQUIRES_APPROVAL => MacOsLoginItemStatus::RequiresApproval,
            SM_APP_SERVICE_NOT_FOUND => MacOsLoginItemStatus::NotFound,
            _ => MacOsLoginItemStatus::Unavailable,
        }
    }

    unsafe fn read_ns_error(err: *mut c_void) -> (isize, String) {
        if err.is_null() {
            return (0, "未知系统错误".into());
        }
        let code = unsafe { msg_send_isize(err, sel(c"code")) };
        let desc_ns = unsafe { msg_send_id(err, sel(c"localizedDescription")) };
        let msg = if desc_ns.is_null() {
            format!("SMAppService error code {code}")
        } else {
            let ptr = unsafe { msg_send_cstr(desc_ns, sel(c"UTF8String")) };
            if ptr.is_null() {
                format!("SMAppService error code {code}")
            } else {
                // SAFETY: `-[NSString UTF8String]` returns a NUL-terminated UTF-8 string valid for the autorelease pool's lifetime.
                unsafe { CStr::from_ptr(ptr) }
                    .to_string_lossy()
                    .into_owned()
            }
        };
        (code, msg)
    }

    fn status() -> MacOsLoginItemStatus {
        let _pool = AutoreleasePool::new();
        // SAFETY: guarded by autorelease pool and null checks.
        unsafe {
            let Some(svc) = main_app_service() else {
                return MacOsLoginItemStatus::Unavailable;
            };
            map_status(msg_send_isize(svc, sel(c"status")))
        }
    }

    fn register() -> MacOsLoginItemRegisterResult {
        let _pool = AutoreleasePool::new();
        if !running_inside_app_bundle() {
            return MacOsLoginItemRegisterResult::FallbackToLaunchAgent(
                "not running inside a .app bundle".into(),
            );
        }
        // SAFETY: guarded by autorelease pool and null checks.
        unsafe {
            let Some(svc) = main_app_service() else {
                return MacOsLoginItemRegisterResult::FallbackToLaunchAgent(
                    "SMAppService unavailable on this macOS version".into(),
                );
            };
            let current = map_status(msg_send_isize(svc, sel(c"status")));
            if current == MacOsLoginItemStatus::Enabled {
                return MacOsLoginItemRegisterResult::Enabled;
            }
            let mut err: *mut c_void = std::ptr::null_mut();
            let ok = msg_send_bool_err(svc, sel(c"registerAndReturnError:"), &mut err);
            let after = map_status(msg_send_isize(svc, sel(c"status")));
            if ok || after == MacOsLoginItemStatus::Enabled {
                return MacOsLoginItemRegisterResult::Enabled;
            }
            let (code, desc) = read_ns_error(err);
            if after == MacOsLoginItemStatus::RequiresApproval
                || code == SM_ERR_LAUNCH_DENIED_BY_USER
            {
                return MacOsLoginItemRegisterResult::RequiresApproval;
            }
            if code == SM_ERR_ALREADY_REGISTERED {
                return MacOsLoginItemRegisterResult::Enabled;
            }
            if code == SM_ERR_INVALID_SIGNATURE || code == SM_ERR_TOOL_NOT_VALID {
                return MacOsLoginItemRegisterResult::FallbackToLaunchAgent(format!(
                    "{desc} (code={code})"
                ));
            }
            MacOsLoginItemRegisterResult::Failed(format!("注册 macOS 登录项失败：{desc}"))
        }
    }

    fn unregister() -> Result<(), String> {
        let _pool = AutoreleasePool::new();
        // SAFETY: guarded by autorelease pool and null checks.
        unsafe {
            let Some(svc) = main_app_service() else {
                return Ok(());
            };
            let current = map_status(msg_send_isize(svc, sel(c"status")));
            if matches!(
                current,
                MacOsLoginItemStatus::NotRegistered
                    | MacOsLoginItemStatus::NotFound
                    | MacOsLoginItemStatus::Unavailable
            ) {
                return Ok(());
            }
            let mut err: *mut c_void = std::ptr::null_mut();
            let ok = msg_send_bool_err(svc, sel(c"unregisterAndReturnError:"), &mut err);
            let after = map_status(msg_send_isize(svc, sel(c"status")));
            if ok
                || matches!(
                    after,
                    MacOsLoginItemStatus::NotRegistered | MacOsLoginItemStatus::NotFound
                )
            {
                return Ok(());
            }
            let (code, desc) = read_ns_error(err);
            if code == SM_ERR_JOB_NOT_FOUND {
                return Ok(());
            }
            Err(format!("取消 macOS 登录项失败：{desc}"))
        }
    }

    fn open_system_settings() {
        let _pool = AutoreleasePool::new();
        // SAFETY: guarded by autorelease pool and null checks.
        unsafe {
            if let Some(cls) = sm_app_service_class() {
                msg_send_void(cls, sel(c"openSystemSettingsLoginItems"));
                return;
            }
        }
        let _ = std::process::Command::new("open")
            .arg("x-apple.systempreferences:com.apple.LoginItems-Settings.extension")
            .spawn();
    }

    /// 检测当前进程是否经 macOS「登录时打开」（`SMAppService.mainApp` / Login Item）自动拉起。
    ///
    /// 须在 `app.run` 回调（即 Cocoa `applicationDidFinishLaunching:` 期间）调用，此时
    /// `NSAppleEventManager.sharedAppleEventManager.currentAppleEvent` 持有启动事件 `oapp`。
    pub(super) fn launched_as_login_item() -> bool {
        let _pool = AutoreleasePool::new();
        // SAFETY: NSAppleEventManager is part of Foundation (always loaded by GPUI on macOS).
        unsafe {
            let cls = objc_getClass(c"NSAppleEventManager".as_ptr());
            if cls.is_null() {
                return false;
            }
            let mgr = msg_send_id(cls, sel(c"sharedAppleEventManager"));
            if mgr.is_null() {
                return false;
            }
            let event = msg_send_id(mgr, sel(c"currentAppleEvent"));
            if event.is_null() {
                return false;
            }
            if msg_send_u32(event, sel(c"eventID")) != K_AE_OPEN_APPLICATION {
                return false;
            }
            let prop = msg_send_id_u32(event, sel(c"paramDescriptorForKeyword:"), KEY_AE_PROP_DATA);
            if prop.is_null() {
                return false;
            }
            msg_send_u32(prop, sel(c"enumCodeValue")) == KEY_AE_LAUNCHED_AS_LOGIN_ITEM
        }
    }

    pub(super) fn register_hooks() {
        desktop::autostart::register_macos_login_item_hooks(MacOsLoginItemHooks {
            status,
            register,
            unregister,
            open_system_settings,
        });
    }

    #[cfg(test)]
    pub(super) fn status_for_test() -> MacOsLoginItemStatus {
        status()
    }

    #[cfg(test)]
    pub(super) fn register_for_test() -> MacOsLoginItemRegisterResult {
        register()
    }
}

#[cfg(windows)]
#[allow(
    unsafe_code,
    reason = "Windows 任务栏与窗口图标通过 user32 CreateIconFromResourceEx + WM_SETICON 从内嵌品牌 .ico 直接应用，零 C/rc.exe 依赖"
)]
mod win_icon {
    use std::ffi::c_void;
    use std::sync::OnceLock;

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

    static CACHED_ICONS: OnceLock<(isize, isize)> = OnceLock::new();

    /// 为当前进程的所有顶层窗口应用 ZenPie 品牌大小图标（任务栏、Alt-Tab 与窗口标题栏）。
    /// 复用已创建的 `HICON` 句柄，避免托盘反复重建主窗口时泄漏 USER 图标对象。
    pub(super) fn apply_process_window_icons() {
        let &(big, small) = CACHED_ICONS.get_or_init(|| {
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
            (create(256), create(32))
        });
        let state = IconHandles {
            pid: unsafe { GetCurrentProcessId() },
            big,
            small,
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
                // Current thread is already initialized in MTA; COM calls still work without uninit.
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

    pub(super) fn create_shortcut(spec: &ShortcutSpec) -> Result<(), String> {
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

    #[cfg(test)]
    pub(super) fn read_shortcut(path: &std::path::Path) -> Result<ShortcutSpec, String> {
        use windows::Win32::Storage::FileSystem::WIN32_FIND_DATAW;
        use windows::Win32::System::Com::STGM_READ;

        let _com = ComGuard::init()?;
        let link: IShellLinkW = unsafe { CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER) }
            .map_err(|e| format!("CoCreateInstance(ShellLink) failed: {e}"))?;
        let persist: IPersistFile = link
            .cast()
            .map_err(|e| format!("QueryInterface(IPersistFile) failed: {e}"))?;
        let link_h = HSTRING::from(path.as_os_str());
        unsafe { persist.Load(&link_h, STGM_READ) }
            .map_err(|e| format!("IPersistFile::Load failed: {e}"))?;

        let trim_wide = |buf: &[u16]| -> OsString {
            let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
            OsString::from_wide(&buf[..end])
        };

        let mut target_buf = [0u16; 1024];
        let mut find_data = WIN32_FIND_DATAW::default();
        let mut work_buf = [0u16; 1024];
        let mut icon_buf = [0u16; 1024];
        let mut desc_buf = [0u16; 1024];
        let mut args_buf = [0u16; 1024];
        let mut icon_index = 0i32;

        unsafe {
            link.GetPath(&mut target_buf, &mut find_data, 0)
                .map_err(|e| format!("IShellLinkW::GetPath failed: {e}"))?;
            link.GetWorkingDirectory(&mut work_buf)
                .map_err(|e| format!("IShellLinkW::GetWorkingDirectory failed: {e}"))?;
            link.GetIconLocation(&mut icon_buf, &mut icon_index)
                .map_err(|e| format!("IShellLinkW::GetIconLocation failed: {e}"))?;
            link.GetDescription(&mut desc_buf)
                .map_err(|e| format!("IShellLinkW::GetDescription failed: {e}"))?;
            link.GetArguments(&mut args_buf)
                .map_err(|e| format!("IShellLinkW::GetArguments failed: {e}"))?;
        }

        Ok(ShortcutSpec {
            link_path: path.to_path_buf(),
            target_path: PathBuf::from(trim_wide(&target_buf)),
            working_dir: PathBuf::from(trim_wide(&work_buf)),
            icon_path: PathBuf::from(trim_wide(&icon_buf)),
            icon_index,
            description: trim_wide(&desc_buf).to_string_lossy().into_owned(),
            arguments: trim_wide(&args_buf).to_string_lossy().into_owned(),
        })
    }
}

#[cfg(windows)]
#[allow(
    unsafe_code,
    reason = "Windows 托盘弹窗锚点定位、无边框 WS_POPUP 样式、前景激活与失焦/外部点击采样需调用 user32/gdi/shcore Win32 API"
)]
mod win_tray_anchor {
    use std::ffi::c_void;

    use desktop::tray::{
        PopupFocusSample, PopupPlatformHooks, TrayAnchor, infer_anchor_edge,
        is_gpui_popup_ex_style, is_gpui_window_class, physical_rect_to_logical,
        popup_client_screen_rect, reconcile_tray_icon_rect, strip_popup_frame_style,
        strip_popup_noactivate_ex_style,
    };
    use windows::Win32::Foundation::{HWND, LPARAM, POINT, RECT};
    use windows::Win32::Graphics::Gdi::{
        ClientToScreen, GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint,
    };
    use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
    use windows::Win32::UI::WindowsAndMessaging::{
        AllowSetForegroundWindow, BringWindowToTop, EnumWindows, GWL_EXSTYLE, GWL_STYLE,
        GetClassNameW, GetClientRect, GetCursorPos, GetForegroundWindow, GetWindowLongW,
        GetWindowRect, GetWindowThreadProcessId, HWND_TOPMOST, IsWindow, IsWindowVisible, SW_HIDE,
        SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW,
        SetForegroundWindow, SetWindowLongW, SetWindowPos, ShowWindow,
    };
    use windows::core::BOOL;

    const VK_LBUTTON: i32 = 0x01;
    const VK_RBUTTON: i32 = 0x02;
    const VK_MBUTTON: i32 = 0x04;

    #[link(name = "user32")]
    unsafe extern "system" {
        fn GetAsyncKeyState(v_key: i32) -> i16;
        fn SetActiveWindow(hwnd: *mut c_void) -> *mut c_void;
        fn SetFocus(hwnd: *mut c_void) -> *mut c_void;
    }

    /// Grant our own process permission to call `SetForegroundWindow` right when a tray icon click
    /// arrives in `tray_proc`, while Windows' shell click privilege is active.
    pub(super) fn allow_foreground_for_self() {
        let _ = unsafe { AllowSetForegroundWindow(std::process::id()) };
    }

    /// Strip `WS_CAPTION`/`WS_EX_NOACTIVATE` once on `hwnd`, snap it to `target_rect` if given
    /// (without re-firing `SWP_FRAMECHANGED` once borderless), and optionally activate it.
    fn apply_popup_window_placement(
        hwnd: HWND,
        target_rect: Option<(i32, i32, i32, i32)>,
        activate: bool,
    ) -> isize {
        let cur_style = unsafe { GetWindowLongW(hwnd, GWL_STYLE) } as u32;
        let next_style = strip_popup_frame_style(cur_style);
        let style_changed = next_style != cur_style;

        let ex_style = unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) } as u32;
        let next_ex_style = strip_popup_noactivate_ex_style(ex_style);
        let ex_style_changed = next_ex_style != ex_style;
        let frame_changed = style_changed || ex_style_changed;

        let mut client = RECT::default();
        let has_client = unsafe { GetClientRect(hwnd, &mut client) }.is_ok();
        let mut origin = POINT {
            x: client.left,
            y: client.top,
        };
        let mapped = has_client && unsafe { ClientToScreen(hwnd, &mut origin) }.as_bool();

        if style_changed {
            unsafe {
                let _ = SetWindowLongW(hwnd, GWL_STYLE, next_style as i32);
            }
        }
        if ex_style_changed {
            unsafe {
                let _ = SetWindowLongW(hwnd, GWL_EXSTYLE, next_ex_style as i32);
            }
        }

        if let Some((x, y, w, h)) = target_rect {
            let (insert_after, mut flags) = if activate {
                (Some(HWND_TOPMOST), SWP_SHOWWINDOW)
            } else {
                (None, SWP_NOACTIVATE | SWP_NOZORDER)
            };
            if frame_changed {
                flags |= SWP_FRAMECHANGED;
            }
            let _ = unsafe { SetWindowPos(hwnd, insert_after, x, y, w.max(1), h.max(1), flags) };
        } else if frame_changed {
            let flags = if activate {
                SWP_FRAMECHANGED | SWP_SHOWWINDOW
            } else {
                SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED
            };
            if mapped
                && let Some((x, y, w, h)) = popup_client_screen_rect(
                    (origin.x, origin.y),
                    (client.right - client.left, client.bottom - client.top),
                )
            {
                let _ = unsafe { SetWindowPos(hwnd, Some(HWND_TOPMOST), x, y, w, h, flags) };
            } else {
                let _ = unsafe {
                    SetWindowPos(hwnd, None, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | flags)
                };
            }
        } else if activate {
            let _ = unsafe {
                SetWindowPos(
                    hwnd,
                    Some(HWND_TOPMOST),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
                )
            };
        }

        if activate {
            allow_foreground_for_self();
            unsafe {
                let _ = BringWindowToTop(hwnd);
                let _ = SetForegroundWindow(hwnd);
                let _ = SetActiveWindow(hwnd.0);
                let _ = SetFocus(hwnd.0);
            }
        }

        hwnd.0 as isize
    }

    /// Strip the implicit `WS_CAPTION` non-client frame and any `WS_EX_NOACTIVATE` bit from
    /// `known_hwnd` (or the visible GPUI `WindowKind::PopUp` HWND on initial discovery when
    /// `known_hwnd == 0`), snap it to `target_physical_rect` if provided, and optionally show and
    /// bring it into the OS foreground.
    fn configure_and_place_popup(
        known_hwnd: isize,
        target_physical_rect: Option<(i32, i32, i32, i32)>,
        activate: bool,
    ) -> isize {
        if known_hwnd != 0 {
            let hwnd = HWND(known_hwnd as *mut c_void);
            if unsafe { IsWindow(Some(hwnd)).as_bool() } {
                return apply_popup_window_placement(hwnd, target_physical_rect, activate);
            }
        }

        struct EnumState {
            pid: u32,
            target_rect: Option<(i32, i32, i32, i32)>,
            activate: bool,
            found_hwnd: isize,
        }

        unsafe extern "system" fn enum_cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
            let state = unsafe { &mut *(lparam.0 as *mut EnumState) };
            let mut pid = 0u32;
            unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
            if pid != state.pid {
                return BOOL(1);
            }
            if !unsafe { IsWindowVisible(hwnd).as_bool() } {
                return BOOL(1);
            }
            let ex_style = unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) } as u32;
            if !is_gpui_popup_ex_style(ex_style) {
                return BOOL(1);
            }
            let mut class_buf = [0u16; 64];
            let len = unsafe { GetClassNameW(hwnd, &mut class_buf) };
            if len <= 0 {
                return BOOL(1);
            }
            let class_name = String::from_utf16_lossy(&class_buf[..len as usize]);
            if !is_gpui_window_class(&class_name) {
                return BOOL(1);
            }

            state.found_hwnd =
                apply_popup_window_placement(hwnd, state.target_rect, state.activate);
            BOOL(0)
        }

        let mut state = EnumState {
            pid: std::process::id(),
            target_rect: target_physical_rect,
            activate,
            found_hwnd: 0,
        };
        let _ = unsafe { EnumWindows(Some(enum_cb), LPARAM((&raw mut state) as isize)) };
        state.found_hwnd
    }

    fn configure_popup_windows_legacy() {
        let _ = configure_and_place_popup(0, None, false);
    }

    fn hide_popup_hwnd(popup_hwnd: isize) {
        if popup_hwnd == 0 {
            return;
        }
        let hwnd = HWND(popup_hwnd as *mut c_void);
        if unsafe { IsWindow(Some(hwnd)).as_bool() } {
            let _ = unsafe { ShowWindow(hwnd, SW_HIDE) };
        }
    }

    /// Synchronously hide all currently visible GPUI popup HWNDs belonging to this process so
    /// switching between left-click popover and right-click quick menu never overlaps or lets
    /// `EnumWindows` match the retiring HWND before GPUI's async `DestroyWindow` completes.
    pub(super) fn hide_visible_popups() {
        unsafe extern "system" fn hide_cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
            let target_pid = lparam.0 as u32;
            let mut pid = 0u32;
            unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
            if pid != target_pid || !unsafe { IsWindowVisible(hwnd).as_bool() } {
                return BOOL(1);
            }
            let ex_style = unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) } as u32;
            if !is_gpui_popup_ex_style(ex_style) {
                return BOOL(1);
            }
            let mut class_buf = [0u16; 64];
            let len = unsafe { GetClassNameW(hwnd, &mut class_buf) };
            if len > 0
                && is_gpui_window_class(&String::from_utf16_lossy(&class_buf[..len as usize]))
            {
                let _ = unsafe { ShowWindow(hwnd, SW_HIDE) };
            }
            BOOL(1)
        }
        let _ = unsafe { EnumWindows(Some(hide_cb), LPARAM(std::process::id() as isize)) };
    }

    fn sample_popup_focus(popup_hwnd: isize) -> PopupFocusSample {
        let foreground_hwnd = unsafe { GetForegroundWindow() }.0 as isize;
        let hwnd = HWND(popup_hwnd as *mut c_void);
        let popup_rect = if popup_hwnd != 0 && unsafe { IsWindow(Some(hwnd)).as_bool() } {
            let mut rect = RECT::default();
            if unsafe { GetWindowRect(hwnd, &mut rect) }.is_ok() {
                let w = rect.right - rect.left;
                let h = rect.bottom - rect.top;
                if w > 0 && h > 0 {
                    Some((rect.left, rect.top, w, h))
                } else {
                    None
                }
            } else {
                None
            }
        } else {
            None
        };
        let mut cursor = POINT::default();
        let cursor_pos = if unsafe { GetCursorPos(&mut cursor) }.is_ok() {
            Some((cursor.x, cursor.y))
        } else {
            None
        };
        let any_mouse_down = [VK_LBUTTON, VK_RBUTTON, VK_MBUTTON]
            .into_iter()
            .any(|vk| (unsafe { GetAsyncKeyState(vk) } as u16 & 0x8000) != 0);

        PopupFocusSample {
            foreground_hwnd,
            popup_hwnd,
            popup_rect,
            cursor_pos,
            any_mouse_down,
        }
    }

    fn monitor_scale_for_point(
        pt: POINT,
    ) -> Option<(windows::Win32::Graphics::Gdi::HMONITOR, MONITORINFO, f32)> {
        let hmon = unsafe { MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST) };
        if hmon.is_invalid() {
            return None;
        }
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !unsafe { GetMonitorInfoW(hmon, &mut info) }.as_bool() {
            return None;
        }
        let mut dpi_x = 96u32;
        let mut dpi_y = 96u32;
        let scale = if unsafe { GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) }
            .is_ok()
            && dpi_x >= 96
        {
            dpi_x as f32 / 96.0
        } else {
            1.0
        };
        Some((hmon, info, scale))
    }

    /// Query the real per-monitor DPI scale factor at a physical screen point via `GetDpiForMonitor`.
    pub(super) fn scale_for_physical_point(x: f64, y: f64) -> f32 {
        if !x.is_finite() || !y.is_finite() {
            return 1.0;
        }
        let pt = POINT {
            x: x.round() as i32,
            y: y.round() as i32,
        };
        monitor_scale_for_point(pt).map_or(1.0, |(_, _, scale)| scale)
    }

    pub(super) fn probe_anchor(
        raw_physical_rect: Option<(f64, f64, f64, f64)>,
    ) -> Option<TrayAnchor> {
        let mut cursor = POINT::default();
        let cursor_opt = if unsafe { GetCursorPos(&mut cursor) }.is_ok() {
            Some((f64::from(cursor.x), f64::from(cursor.y)))
        } else {
            None
        };

        let seed_pt = match (cursor_opt, raw_physical_rect) {
            (Some((cx, cy)), _) => POINT {
                x: cx.round() as i32,
                y: cy.round() as i32,
            },
            (None, Some((rx, ry, rw, rh))) if rx.is_finite() && ry.is_finite() => POINT {
                x: (rx + rw.max(0.0) * 0.5).round() as i32,
                y: (ry + rh.max(0.0) * 0.5).round() as i32,
            },
            _ => return None,
        };

        let (_, _, seed_scale) = monitor_scale_for_point(seed_pt)?;
        let reconciled = reconcile_tray_icon_rect(raw_physical_rect, cursor_opt, seed_scale)?;
        let final_pt = POINT {
            x: (reconciled.0 + reconciled.2 * 0.5).round() as i32,
            y: (reconciled.1 + reconciled.3 * 0.5).round() as i32,
        };
        let (hmon, info, scale) = monitor_scale_for_point(final_pt)?;

        let work = info.rcWork;
        let work_area = physical_rect_to_logical(
            (
                f64::from(work.left),
                f64::from(work.top),
                f64::from(work.right - work.left),
                f64::from(work.bottom - work.top),
            ),
            scale,
        );
        let anchor_rect = physical_rect_to_logical(reconciled, scale);
        let edge = infer_anchor_edge(anchor_rect, work_area, false);
        Some(TrayAnchor {
            anchor_rect,
            work_area,
            edge,
            scale_factor: scale,
            display_id_raw: Some(hmon.0 as usize as u64),
        })
    }

    pub(super) fn register_probe() {
        desktop::tray::register_anchor_probe(probe_anchor);
        desktop::tray::register_popup_window_configurator(configure_popup_windows_legacy);
        desktop::tray::register_popup_platform_hooks(PopupPlatformHooks {
            configure_and_place: configure_and_place_popup,
            hide_hwnd: hide_popup_hwnd,
            sample_focus: sample_popup_focus,
        });
    }
}

#[cfg(any(target_os = "windows", target_os = "macos"))]
mod native_tray {
    use std::sync::Mutex;
    use std::time::Instant;

    use desktop::tray::{TraySnapshot, tray_tooltip};
    use gpui_kit::{App, Image, ImageFormat};
    use tokio::sync::mpsc::UnboundedSender;
    use tray_icon::{
        Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent,
    };

    static LAST_TRAY_CLICK: Mutex<Option<Instant>> = Mutex::new(None);

    fn note_tray_click() {
        if let Ok(mut last_click) = LAST_TRAY_CLICK.lock() {
            *last_click = Some(Instant::now());
        }
    }

    pub(super) fn should_show_main_on_reopen() -> bool {
        let last_click_elapsed = LAST_TRAY_CLICK
            .lock()
            .ok()
            .and_then(|last_click| last_click.as_ref().map(Instant::elapsed));
        desktop::tray::should_show_main_on_reopen(last_click_elapsed)
    }

    #[cfg(windows)]
    const TRAY_ICON_PNG: &[u8] =
        include_bytes!("../../../assets/brand/png/icon/graphite/zenpie-icon-graphite-light-32.png");
    #[cfg(target_os = "macos")]
    const TRAY_ICON_SVG: &[u8] =
        include_bytes!("../../../assets/brand/svg/symbol/zenpie-symbol-mono-ink.svg");

    #[derive(Debug, Clone)]
    pub(super) enum RawTraySignal {
        LeftDown,
        RightDown,
        LeftClick(Option<(f64, f64, f64, f64)>),
        RightClick(Option<(f64, f64, f64, f64)>),
        DoubleClick,
        SnapshotUpdated,
        #[cfg(windows)]
        PopupHidden(super::TrayPopupKind),
    }

    pub(super) struct NativeTray {
        tray_icon: TrayIcon,
    }

    fn bgra_to_rgba(bgra: &[u8]) -> Vec<u8> {
        let mut rgba = Vec::with_capacity(bgra.len());
        let (chunks, _) = bgra.as_chunks::<4>();
        for &[b, g, r, a] in chunks {
            rgba.extend_from_slice(&[r, g, b, a]);
        }
        rgba
    }

    fn decode_icon(cx: &App) -> Option<Icon> {
        #[cfg(windows)]
        {
            let img = Image::from_bytes(ImageFormat::Png, TRAY_ICON_PNG.to_vec());
            if let Ok(rendered) = img.to_image_data(cx.svg_renderer())
                && let Some(bytes) = rendered.as_bytes(0)
            {
                let sz = rendered.size(0);
                let w = u32::try_from(sz.width.0).ok()?;
                let h = u32::try_from(sz.height.0).ok()?;
                let rgba = bgra_to_rgba(bytes);
                if let Ok(icon) = Icon::from_rgba(rgba, w, h) {
                    return Some(icon);
                }
            }
            Icon::from_resource(1, Some((32, 32))).ok()
        }
        #[cfg(target_os = "macos")]
        {
            let img = Image::from_bytes(ImageFormat::Svg, TRAY_ICON_SVG.to_vec());
            let rendered = img.to_image_data(cx.svg_renderer()).ok()?;
            let bytes = rendered.as_bytes(0)?;
            let sz = rendered.size(0);
            let w = u32::try_from(sz.width.0).ok()?;
            let h = u32::try_from(sz.height.0).ok()?;
            let rgba = bgra_to_rgba(bytes);
            // Target 18pt tall inside macOS's 22pt menu bar while keeping full Retina pixel density.
            let scale = (f64::from(w.max(h)) / 18.0).max(1.0);
            Icon::from_rgba_with_scale(rgba, w, h, scale).ok()
        }
    }

    fn extract_raw_rect(
        rect: tray_icon::Rect,
        position: tray_icon::dpi::PhysicalPosition<f64>,
    ) -> Option<(f64, f64, f64, f64)> {
        let icon = (rect.size.width > 0 && rect.size.height > 0).then_some((
            rect.position.x,
            rect.position.y,
            f64::from(rect.size.width),
            f64::from(rect.size.height),
        ));
        #[cfg(windows)]
        let scale = super::win_tray_anchor::scale_for_physical_point(position.x, position.y);
        #[cfg(not(windows))]
        let scale = 2.0;
        desktop::tray::reconcile_tray_icon_rect(icon, Some((position.x, position.y)), scale)
    }

    impl NativeTray {
        pub(super) fn create(
            initial: &TraySnapshot,
            tx: UnboundedSender<RawTraySignal>,
            cx: &App,
        ) -> Result<Self, String> {
            // Do not attach a native OS `muda` menu: both left-click (`440px` mini popover)
            // and right-click (`248px` quick menu) render as Google Material 3 frosted GPUI popups.
            TrayIconEvent::set_event_handler(Some(move |event: TrayIconEvent| {
                if matches!(&event, TrayIconEvent::Click { .. }) {
                    note_tray_click();
                    #[cfg(windows)]
                    super::win_tray_anchor::allow_foreground_for_self();
                }
                match event {
                    TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Down,
                        ..
                    } => {
                        let _ = tx.send(RawTraySignal::LeftDown);
                    }
                    TrayIconEvent::Click {
                        button: MouseButton::Right,
                        button_state: MouseButtonState::Down,
                        ..
                    } => {
                        let _ = tx.send(RawTraySignal::RightDown);
                    }
                    TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        rect,
                        position,
                        ..
                    } => {
                        let _ = tx.send(RawTraySignal::LeftClick(extract_raw_rect(rect, position)));
                    }
                    TrayIconEvent::Click {
                        button: MouseButton::Right,
                        button_state: MouseButtonState::Up,
                        rect,
                        position,
                        ..
                    } => {
                        let _ =
                            tx.send(RawTraySignal::RightClick(extract_raw_rect(rect, position)));
                    }
                    TrayIconEvent::DoubleClick {
                        button: MouseButton::Left,
                        ..
                    } => {
                        let _ = tx.send(RawTraySignal::DoubleClick);
                    }
                    _ => {}
                }
            }));

            let mut builder = TrayIconBuilder::new()
                .with_id("zenpie.desktop.tray")
                .with_menu_on_left_click(false)
                .with_menu_on_right_click(false)
                .with_tooltip(tray_tooltip(&initial.summary));

            if let Some(icon) = decode_icon(cx) {
                #[cfg(target_os = "macos")]
                {
                    builder = builder
                        .with_icon_templated(icon)
                        .with_autosave_name("dev.zenpie.desktop.tray");
                }
                #[cfg(windows)]
                {
                    builder = builder.with_icon(icon);
                }
            }

            let tray_icon = builder
                .build()
                .map_err(|e| format!("初始化系统托盘图标失败：{e}"))?;

            Ok(Self { tray_icon })
        }

        pub(super) fn sync_from_snapshot(&self, snap: &TraySnapshot) {
            let _ = self
                .tray_icon
                .set_tooltip(Some(tray_tooltip(&snap.summary)));
        }
    }
}

mod win_window {
    use std::sync::OnceLock;
    #[cfg(not(windows))]
    use std::sync::atomic::{AtomicBool, Ordering};

    use desktop::win_install::{WindowCommand, WindowHooks};
    use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

    static WINDOW_CMD_TX: OnceLock<UnboundedSender<WindowCommand>> = OnceLock::new();
    #[cfg(not(windows))]
    static NON_WIN_VISIBLE: AtomicBool = AtomicBool::new(true);

    #[cfg(windows)]
    #[allow(
        unsafe_code,
        reason = "Windows 主窗口恢复/置顶/隐藏与单实例前台授权需调用 user32 ShowWindow/SetForegroundWindow/AllowSetForegroundWindow"
    )]
    mod platform {
        use std::ffi::c_void;
        use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};

        use desktop::win_install::WindowCommand;
        use windows::Win32::Foundation::{HWND, LPARAM};
        use windows::Win32::UI::WindowsAndMessaging::{
            ASFW_ANY, AllowSetForegroundWindow, BringWindowToTop, EnumWindows, GWL_EXSTYLE,
            GetClassNameW, GetWindowLongW, GetWindowThreadProcessId, IsIconic, IsWindow,
            IsWindowVisible, SW_HIDE, SW_RESTORE, SW_SHOW, SetForegroundWindow, ShowWindow,
            WS_EX_TOOLWINDOW,
        };
        use windows::core::BOOL;

        static MAIN_HWND: AtomicIsize = AtomicIsize::new(0);
        static FIRST_SHOWN: AtomicBool = AtomicBool::new(true);
        static TRAY_DESTROYS_MAIN: AtomicBool = AtomicBool::new(false);

        pub(super) fn set_initial_visible(visible: bool) {
            FIRST_SHOWN.store(visible, Ordering::SeqCst);
        }

        pub(super) fn set_tray_destroys_main(enabled: bool) {
            TRAY_DESTROYS_MAIN.store(enabled, Ordering::SeqCst);
        }

        pub(super) fn clear_main_hwnd() {
            MAIN_HWND.store(0, Ordering::SeqCst);
        }

        struct SearchState {
            pid: u32,
            preferred: isize,
            fallback: isize,
        }

        unsafe extern "system" fn find_main_cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
            let state = unsafe { &mut *(lparam.0 as *mut SearchState) };
            let mut pid = 0u32;
            unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
            if pid != state.pid {
                return BOOL(1);
            }
            let ex_style = unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) } as u32;
            if (ex_style & WS_EX_TOOLWINDOW.0) != 0 {
                return BOOL(1);
            }
            let mut class_buf = [0u16; 64];
            let len = unsafe { GetClassNameW(hwnd, &mut class_buf) };
            let class_name = if len > 0 {
                String::from_utf16_lossy(&class_buf[..len as usize])
            } else {
                String::new()
            };
            let raw = hwnd.0 as isize;
            if class_name == "Zed::Window" {
                state.preferred = raw;
                return BOOL(0);
            }
            if state.fallback == 0 {
                state.fallback = raw;
            }
            BOOL(1)
        }

        fn valid_hwnd(raw: isize) -> Option<HWND> {
            if raw == 0 {
                return None;
            }
            let hwnd = HWND(raw as *mut c_void);
            if unsafe { IsWindow(Some(hwnd)).as_bool() } {
                Some(hwnd)
            } else {
                None
            }
        }

        fn discover_main_hwnd() -> Option<HWND> {
            let mut state = SearchState {
                pid: std::process::id(),
                preferred: 0,
                fallback: 0,
            };
            let _ = unsafe { EnumWindows(Some(find_main_cb), LPARAM((&raw mut state) as isize)) };
            let raw = if state.preferred != 0 {
                state.preferred
            } else {
                state.fallback
            };
            if raw != 0 {
                MAIN_HWND.store(raw, Ordering::SeqCst);
                valid_hwnd(raw)
            } else {
                None
            }
        }

        pub(super) fn capture_main_hwnd() {
            let _ = discover_main_hwnd();
        }

        fn resolve_main_hwnd() -> Option<HWND> {
            valid_hwnd(MAIN_HWND.load(Ordering::SeqCst)).or_else(discover_main_hwnd)
        }

        pub(super) fn allow_set_foreground_any() {
            let _ = unsafe { AllowSetForegroundWindow(ASFW_ANY) };
        }

        fn restore_and_foreground(hwnd: HWND) {
            unsafe {
                if IsIconic(hwnd).as_bool() {
                    let _ = ShowWindow(hwnd, SW_RESTORE);
                } else if !IsWindowVisible(hwnd).as_bool() {
                    let _ = ShowWindow(hwnd, SW_SHOW);
                }
                let _ = BringWindowToTop(hwnd);
                let _ = SetForegroundWindow(hwnd);
            }
        }

        pub(super) fn bring_main_to_foreground() {
            if let Some(hwnd) = resolve_main_hwnd() {
                restore_and_foreground(hwnd);
            }
        }

        /// Returns `(handled_natively, optional_gpui_followup)` so `ToggleVisible` never double-toggles
        /// and destroyed tray-idle main windows are cleanly recreated on the GPUI main thread.
        pub(super) fn apply_native_command(cmd: WindowCommand) -> (bool, Option<WindowCommand>) {
            let Some(hwnd) = resolve_main_hwnd() else {
                let followup = match cmd {
                    WindowCommand::ToggleVisible => WindowCommand::Focus,
                    other => other,
                };
                return (false, Some(followup));
            };
            match cmd {
                WindowCommand::Focus => {
                    if FIRST_SHOWN.swap(true, Ordering::SeqCst) {
                        restore_and_foreground(hwnd);
                    }
                    (true, Some(WindowCommand::Focus))
                }
                WindowCommand::Show => {
                    if FIRST_SHOWN.swap(true, Ordering::SeqCst) {
                        restore_and_foreground(hwnd);
                    }
                    (true, Some(WindowCommand::Show))
                }
                WindowCommand::Hide => {
                    FIRST_SHOWN.store(true, Ordering::SeqCst);
                    unsafe {
                        let _ = ShowWindow(hwnd, SW_HIDE);
                    }
                    let followup = TRAY_DESTROYS_MAIN
                        .load(Ordering::SeqCst)
                        .then_some(WindowCommand::Hide);
                    (true, followup)
                }
                WindowCommand::ToggleVisible => {
                    let shown =
                        unsafe { IsWindowVisible(hwnd).as_bool() && !IsIconic(hwnd).as_bool() };
                    if shown {
                        FIRST_SHOWN.store(true, Ordering::SeqCst);
                        unsafe {
                            let _ = ShowWindow(hwnd, SW_HIDE);
                        }
                        let followup = TRAY_DESTROYS_MAIN
                            .load(Ordering::SeqCst)
                            .then_some(WindowCommand::Hide);
                        (true, followup)
                    } else {
                        if FIRST_SHOWN.swap(true, Ordering::SeqCst) {
                            restore_and_foreground(hwnd);
                        }
                        (true, Some(WindowCommand::Focus))
                    }
                }
            }
        }

        pub(super) fn is_visible() -> bool {
            resolve_main_hwnd().is_some_and(|hwnd| unsafe { IsWindowVisible(hwnd).as_bool() })
        }
    }

    #[cfg(windows)]
    pub(super) fn capture_main_hwnd() {
        platform::capture_main_hwnd();
    }

    #[cfg(windows)]
    pub(super) fn clear_main_hwnd() {
        platform::clear_main_hwnd();
    }

    #[cfg(windows)]
    pub(super) fn bring_main_to_foreground() {
        platform::bring_main_to_foreground();
    }

    #[cfg(windows)]
    pub(super) fn set_tray_destroys_main(enabled: bool) {
        platform::set_tray_destroys_main(enabled);
    }

    #[cfg(not(windows))]
    pub(super) fn set_non_win_visible(visible: bool) {
        NON_WIN_VISIBLE.store(visible, Ordering::SeqCst);
    }

    #[cfg(windows)]
    pub(super) fn allow_set_foreground_any() {
        platform::allow_set_foreground_any();
    }

    fn dispatch(cmd: WindowCommand) -> bool {
        #[cfg(windows)]
        {
            let (handled_natively, followup) = platform::apply_native_command(cmd);
            let queued = followup
                .and_then(|next| WINDOW_CMD_TX.get().map(|tx| tx.send(next).is_ok()))
                .unwrap_or(false);
            handled_natively || queued
        }
        #[cfg(not(windows))]
        {
            let effective = match cmd {
                WindowCommand::Hide => {
                    NON_WIN_VISIBLE.store(false, Ordering::SeqCst);
                    WindowCommand::Hide
                }
                WindowCommand::Show | WindowCommand::Focus => {
                    NON_WIN_VISIBLE.store(true, Ordering::SeqCst);
                    cmd
                }
                WindowCommand::ToggleVisible => {
                    if NON_WIN_VISIBLE.load(Ordering::SeqCst) {
                        NON_WIN_VISIBLE.store(false, Ordering::SeqCst);
                        WindowCommand::Hide
                    } else {
                        NON_WIN_VISIBLE.store(true, Ordering::SeqCst);
                        WindowCommand::Focus
                    }
                }
            };
            WINDOW_CMD_TX
                .get()
                .is_some_and(|tx| tx.send(effective).is_ok())
        }
    }

    fn is_visible() -> bool {
        #[cfg(windows)]
        {
            platform::is_visible()
        }
        #[cfg(not(windows))]
        {
            NON_WIN_VISIBLE.load(Ordering::SeqCst)
        }
    }

    /// Initialize the process-wide window wake channel and register [`WindowHooks`] for
    /// single-instance IPC and Wave 2 tray reuse.
    pub(super) fn init_window_control(starts_minimized: bool) -> UnboundedReceiver<WindowCommand> {
        #[cfg(not(windows))]
        NON_WIN_VISIBLE.store(!starts_minimized, Ordering::SeqCst);
        #[cfg(windows)]
        platform::set_initial_visible(!starts_minimized);
        let (tx, rx) = unbounded_channel();
        let _ = WINDOW_CMD_TX.set(tx);
        desktop::win_install::register_window_hooks(WindowHooks {
            dispatch,
            is_visible,
        });
        rx
    }

    /// Update the initial visibility state when macOS detects a Login Item launch inside
    /// `applicationDidFinishLaunching:` (after `init_window_control`).
    #[cfg(target_os = "macos")]
    pub(super) fn mark_started_minimized() {
        NON_WIN_VISIBLE.store(false, Ordering::SeqCst);
    }
}

#[derive(Debug, PartialEq)]
struct Args {
    page: Option<PageId>,
    theme: Option<ThemeMode>,
    drawer: bool,
    size: Option<(f32, f32)>,
    exit_after: Option<Duration>,
    demo: bool,
    minimized: bool,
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
        page: None,
        theme: None,
        drawer: false,
        size: None,
        exit_after: None,
        demo: false,
        minimized: false,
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
            "--page" => {
                let v = value()?;
                args.page = Some(PageId::parse(&v).ok_or_else(|| format!("未知页面 `{v}`"))?);
            }
            "--theme" => {
                args.theme = Some(match value()?.as_str() {
                    "light" => ThemeMode::Light,
                    "dark" => ThemeMode::Dark,
                    other => return Err(format!("未知主题 `{other}`")),
                });
            }
            "--drawer" => args.drawer = true,
            "--demo" => args.demo = true,
            "--minimized" => args.minimized = true,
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

#[derive(Clone, Default)]
struct SingleInstanceRelease {
    shutdown: Arc<std::sync::Mutex<Option<tokio::sync::oneshot::Sender<()>>>>,
}

impl SingleInstanceRelease {
    /// Release the single-instance IPC endpoint early during graceful quit so a relaunched
    /// `zenpie-desktop` binds cleanly instead of signaling a dying process.
    fn release(&self) {
        if let Ok(mut guard) = self.shutdown.lock()
            && let Some(tx) = guard.take()
        {
            let _ = tx.send(());
        }
    }
}

struct DesktopSingleInstance {
    release: SingleInstanceRelease,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl DesktopSingleInstance {
    fn release_handle(&self) -> SingleInstanceRelease {
        self.release.clone()
    }
}

impl Drop for DesktopSingleInstance {
    fn drop(&mut self) {
        self.release.release();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// Parse single-instance IPC payload (`{"cmd":"focus"|"show"|"hide"|"toggle"}`), defaulting to `Focus`.
fn parse_ipc_window_command(req: &[u8]) -> WindowCommand {
    let Ok(val) = serde_json::from_slice::<serde_json::Value>(req) else {
        return WindowCommand::Focus;
    };
    match val.get("cmd").and_then(serde_json::Value::as_str) {
        Some("hide") => WindowCommand::Hide,
        Some("show") => WindowCommand::Show,
        Some("toggle") => WindowCommand::ToggleVisible,
        _ => WindowCommand::Focus,
    }
}

/// Signal `"focus"` to an already-running desktop instance over single-instance IPC.
fn signal_existing_instance(runtime: &std::path::Path) -> bool {
    #[cfg(windows)]
    win_window::allow_set_foreground_any();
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
                                |req| async move {
                                    let cmd = parse_ipc_window_command(&req);
                                    let _ = win_install::dispatch_window_command(cmd);
                                    match cmd {
                                        WindowCommand::Hide => br#"{"ok":"hidden"}"#.to_vec(),
                                        WindowCommand::Show => br#"{"ok":"shown"}"#.to_vec(),
                                        WindowCommand::ToggleVisible => {
                                            br#"{"ok":"toggled"}"#.to_vec()
                                        }
                                        WindowCommand::Focus => br#"{"ok":"focused"}"#.to_vec(),
                                    }
                                },
                                async {
                                    let _ = stop_rx.await;
                                },
                            )
                            .await;
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => {
                        #[cfg(windows)]
                        win_window::allow_set_foreground_any();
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
            release: SingleInstanceRelease {
                shutdown: Arc::new(std::sync::Mutex::new(Some(stop_tx))),
            },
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

/// Probe whether a local `zenpied` daemon was already running before `zenpie-desktop` started.
fn probe_daemon_preexisting(runtime: &std::path::Path) -> bool {
    let ep = zenpie_x::ipc::Endpoint::for_runtime(runtime);
    let Ok(rt) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    else {
        return true;
    };
    rt.block_on(async move {
        matches!(
            tokio::time::timeout(
                Duration::from_secs(3),
                zenpie_x::ipc::call(&ep, br#"{"cmd":"status"}"#),
            )
            .await,
            Ok(Ok(_))
        )
    })
}

/// Best-effort graceful stop of a locally owned `zenpied` instance during explicit desktop exit.
fn stop_owned_daemon_blocking(runtime: &std::path::Path) {
    let _ = desktop::daemonctl::stop_local_daemon_blocking(
        runtime,
        desktop::daemonctl::DaemonCtl::sibling_binary().as_deref(),
        Duration::from_secs(6),
    );
}

#[cfg(any(target_os = "windows", target_os = "macos"))]
fn resolve_popover_anchor(
    raw_physical: Option<(f64, f64, f64, f64)>,
    scale_hint: f32,
    cx: &App,
) -> TrayAnchor {
    if let Some(anchor) = resolve_anchor(raw_physical) {
        return anchor;
    }
    let scale = normalize_scale_factor(scale_hint);
    let default_top = cfg!(target_os = "macos");
    let logical_raw = raw_physical.and_then(|(x, y, w, h)| {
        if x.is_finite() && y.is_finite() {
            Some(RectF::new(
                x as f32 / scale,
                y as f32 / scale,
                (w.max(0.0) as f32) / scale,
                (h.max(0.0) as f32) / scale,
            ))
        } else {
            None
        }
    });

    let displays = cx.displays();
    let matched = logical_raw
        .and_then(|rect| {
            let cx_pt = rect.center_x();
            let cy_pt = rect.center_y();
            displays.iter().find(|d| {
                let b = d.bounds();
                let bx = f32::from(b.origin.x);
                let by = f32::from(b.origin.y);
                let bw = f32::from(b.size.width);
                let bh = f32::from(b.size.height);
                cx_pt >= bx && cx_pt <= bx + bw && cy_pt >= by && cy_pt <= by + bh
            })
        })
        .cloned()
        .or_else(|| cx.primary_display())
        .or_else(|| displays.into_iter().next());

    let (work_area, display_id_raw) = if let Some(disp) = matched {
        let vb = disp.visible_bounds();
        (
            RectF::new(
                f32::from(vb.origin.x),
                f32::from(vb.origin.y),
                f32::from(vb.size.width),
                f32::from(vb.size.height),
            ),
            Some(u64::from(disp.id())),
        )
    } else {
        (RectF::new(0.0, 0.0, 1440.0, 900.0), None)
    };

    let anchor_rect = logical_raw.unwrap_or_else(|| {
        if default_top {
            RectF::new(work_area.right() - 48.0, work_area.y - 24.0, 28.0, 24.0)
        } else {
            RectF::new(work_area.right() - 48.0, work_area.bottom(), 28.0, 40.0)
        }
    });
    let edge = infer_anchor_edge(anchor_rect, work_area, default_top);
    TrayAnchor {
        anchor_rect,
        work_area,
        edge,
        scale_factor: scale,
        display_id_raw,
    }
}

#[derive(Clone)]
struct MainWindowLauncher {
    dirs: Option<zenpie_x::dirs::Dirs>,
    initial_window: desktop::prefs::WindowPrefs,
    explicit_size: bool,
    initial_theme: ThemeMode,
    initial_page: PageId,
    initial_drawer: bool,
    demo: bool,
    has_exit_after: bool,
    daemon_preexisting: bool,
    first_open: Rc<Cell<bool>>,
    applied_notice: Rc<RefCell<Option<String>>>,
    resume_page: Rc<RefCell<Option<PageId>>>,
    pending_open_page: Rc<RefCell<Option<PageId>>>,
    pending_focus_agent: Rc<RefCell<Option<String>>>,
    main_window_handle: Rc<Cell<Option<AnyWindowHandle>>>,
    main_window_opening: Rc<Cell<bool>>,
    main_scale_hint: Rc<Cell<f32>>,
    explicit_quit: Arc<AtomicBool>,
    single_instance_release: SingleInstanceRelease,
    #[cfg(any(target_os = "windows", target_os = "macos"))]
    main_shell: Rc<RefCell<Option<WeakEntity<ShellView>>>>,
}

impl MainWindowLauncher {
    fn compute_window_options(
        &self,
        win_prefs_src: &desktop::prefs::WindowPrefs,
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

    fn open_or_focus(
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
                win_icon::apply_process_window_icons();
            }
            #[cfg(not(windows))]
            win_window::set_non_win_visible(show);

            // Wire main-window close interception: destroy the main GPUI window on hide-to-tray
            // (freeing D3D11Renderer, swapchain, atlases, ShellView, and session worker) while
            // keeping the app + system tray alive; cleanly exit and shut down owned daemon otherwise.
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
                            desktop::updater::has_pending_update(&d.data, env!("CARGO_PKG_VERSION"))
                        });
                        if (!daemon_preexisting || pending_ota)
                            && let Some(dirs) = close_dirs.clone()
                        {
                            close_single_instance.release();
                            let _ = win_install::hide_main_window();
                            let runtime = dirs.runtime;
                            let daemon_bin = desktop::daemonctl::DaemonCtl::sibling_binary();
                            cx.spawn(async move |cx| {
                                cx.background_executor()
                                    .spawn(async move {
                                        if pending_ota {
                                            desktop::updater::drain_local_daemon_blocking(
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

#[cfg(any(target_os = "windows", target_os = "macos"))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TrayPopupKind {
    /// Left-click `440px` Google Material 3 frosted mini popover.
    MiniPopover,
    /// Right-click `248px` GPUI-rendered Google Material 3 frosted quick menu.
    QuickMenu,
}

#[cfg(windows)]
struct WarmPopup<V> {
    window: AnyWindowHandle,
    view: Entity<V>,
    display_id_raw: Option<u64>,
    scale_factor: f32,
}

#[cfg(any(target_os = "windows", target_os = "macos"))]
struct CachedDesktopPrefs {
    mtime: Option<SystemTime>,
    prefs: DesktopPrefs,
}

#[cfg(any(target_os = "windows", target_os = "macos"))]
#[derive(Clone)]
struct TrayCoordinator {
    store: TrayStore,
    sync: Arc<TraySyncHandle>,
    dirs: zenpie_x::dirs::Dirs,
    event_tx: tokio::sync::mpsc::UnboundedSender<TrayEvent>,
    #[cfg(windows)]
    raw_tx: tokio::sync::mpsc::UnboundedSender<native_tray::RawTraySignal>,
    cached_prefs: Rc<RefCell<Option<CachedDesktopPrefs>>>,
    active_popup: Rc<Cell<Option<(TrayPopupKind, AnyWindowHandle)>>>,
    #[cfg(windows)]
    warm_popover: Rc<RefCell<Option<WarmPopup<TrayPopoverView>>>>,
    #[cfg(windows)]
    warm_quick_menu: Rc<RefCell<Option<WarmPopup<TrayMenuView>>>>,
    #[cfg(windows)]
    warm_dismissed_sync: Arc<std::sync::Mutex<Option<(TrayPopupKind, Instant)>>>,
    popup_dismissed: Rc<Cell<Option<(TrayPopupKind, Instant)>>>,
    suppress_next_up: Rc<Cell<Option<(TrayPopupKind, Instant)>>>,
    popup_dismiss_flag: Arc<AtomicBool>,
    popup_epoch: Rc<Cell<u64>>,
    native_tray: Rc<RefCell<Option<native_tray::NativeTray>>>,
    main_shell: Rc<RefCell<Option<WeakEntity<ShellView>>>>,
    launcher: MainWindowLauncher,
    lifecycle: Rc<RefCell<TrayWindowLifecycle>>,
    explicit_quit: Arc<AtomicBool>,
    single_instance_release: SingleInstanceRelease,
    quit_started: Rc<Cell<bool>>,
}

#[cfg(any(target_os = "windows", target_os = "macos"))]
impl TrayCoordinator {
    /// Load `DesktopPrefs` from memory cache unless `config/desktop.json`'s modification timestamp
    /// changed on disk, avoiding redundant file reads and JSON parses on every tray click.
    fn load_prefs_cached(&self) -> DesktopPrefs {
        let mtime = std::fs::metadata(self.dirs.config.join(desktop::prefs::DESKTOP_PREFS_FILE))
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

    fn ensure_windowed_for_open(&self, opening_main: bool, cx: &mut App) {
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

    fn schedule_idle_cleanup_if_needed(&self, cx: &mut App) {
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

    fn hide_main_window_to_tray(&self, cx: &mut App) {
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
    fn close_popup(&self, cx: &mut App) {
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
    fn destroy_all_popups(&self, cx: &mut App) {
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
    fn on_warm_popup_hidden(&self, kind: TrayPopupKind, cx: &mut App) {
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

    fn on_tray_button_down(&self, kind: TrayPopupKind, cx: &mut App) {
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

    fn toggle_popup(&self, kind: TrayPopupKind, anchor: TrayAnchor, cx: &mut App) {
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

    fn begin_graceful_quit(&self, scope: QuitScope, cx: &mut App) {
        if self.quit_started.replace(true) {
            return;
        }
        self.explicit_quit.store(true, Ordering::SeqCst);
        // Release single-instance IPC immediately so a quick reopen never collides with this
        // exiting process while `zenpied` finishes draining in the background.
        self.single_instance_release.release();
        self.destroy_all_popups(cx);
        // Close the main GPUI window cleanly so `ShellView` drops and tears down its SSE stream
        // before stopping local `zenpied`.
        self.hide_main_window_to_tray(cx);
        let _ = win_install::hide_main_window();
        // Drop native tray immediately so Windows removes the notification icon cleanly.
        let _ = self.native_tray.borrow_mut().take();
        let sync = self.sync.clone();
        let dirs = self.dirs.clone();
        cx.spawn(async move |cx| {
            cx.background_executor()
                .spawn(async move {
                    let pending_ota = scope != QuitScope::UiOnly
                        && desktop::updater::has_pending_update(
                            &dirs.data,
                            env!("CARGO_PKG_VERSION"),
                        );
                    if pending_ota || scope == QuitScope::All {
                        let daemon_bin = desktop::daemonctl::DaemonCtl::sibling_binary();
                        desktop::updater::drain_local_daemon_blocking(
                            &dirs.runtime,
                            daemon_bin.as_deref(),
                            Duration::from_secs(10),
                        );
                        sync.shutdown_for_quit(QuitScope::UiOnly, Duration::from_secs(2));
                    } else {
                        sync.shutdown_for_quit(scope, Duration::from_secs(4));
                    }
                })
                .await;
            cx.update(|cx| cx.quit());
        })
        .detach();
    }

    fn handle_event(&self, ev: TrayEvent, main_scale_hint: f32, cx: &mut App) {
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
                                // `DesktopUpdater::restart_to_apply` already drained local
                                // `zenpied` and armed a single `--relaunch` replacer; detach
                                // the tray worker cleanly and exit immediately so the swap runs.
                                sync.shutdown_for_quit(QuitScope::UiOnly, Duration::from_secs(2));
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

fn main() -> ExitCode {
    // 04-cicd-ota.md §5.5.4 第 1 步：最早期拦截 --zenpie-apply-update，绝不触碰单实例锁或清理函数
    match zenpie_x::ota::replace::parse_apply_args_os(std::env::args_os()) {
        Ok(Some(apply)) => {
            #[cfg(windows)]
            win_console::clear_std_handle_inheritance();
            // On Windows, wait for parent zenpie-desktop stdin pipe EOF first (anti-PID-reuse
            // barrier), then if relaunching, ensure any lingering local zenpied is fully drained
            // before atomic replacement swaps `zenpied.exe`.
            if cfg!(windows) {
                let mut sink = Vec::new();
                let _ = std::io::Read::read_to_end(&mut std::io::stdin(), &mut sink);
            }
            if apply.relaunch {
                desktop::updater::drain_daemon_for_manifest(&apply.manifest);
            }
            return match zenpie_x::ota::replace::run_apply_helper(&apply, false) {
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

    // 注册跨平台托盘空闲内存回收钩子（mimalloc `mi_collect(true)` + Windows working-set trim）
    process_memory::register_hooks();

    // 注册 Windows COM 快捷方式、已知目录与托盘锚点定位后端（供自安装、Settings UI 与托盘小窗共用）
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

    let resolved_dirs = zenpie_x::dirs::Dirs::resolve(None).ok();

    // 初始化按日滚动持久化文件日志（自动桥接 GPUI 的 log::* 与 tracing::*），
    // 守卫 `_log_guard` 持有至进程退出，避免 Windows GUI 子系统静默丢弃诊断输出。
    let _log_guard = resolved_dirs.as_ref().map(|dirs| {
        zenpie_x::logging::init_file_logging(&dirs.logs, "zenpie-desktop", cfg!(debug_assertions))
    });

    // Windows 自安装（必须严格位于 Step 1 `--zenpie-apply-update` 之后、单实例锁之前）：
    // 发布版从 `~/.zenpie/bin/` 之外启动时，自动安装到 `~/.zenpie/bin/`、创建桌面与开始菜单快捷方式并重拉起。
    if let Some(dirs) = resolved_dirs.as_ref() {
        let forward_args: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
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
                tracing::warn!("Windows 自安装降级原地启动：{reason}");
                eprintln!("zenpie-desktop: Windows 自安装降级原地启动：{reason}");
            }
            SelfInstallOutcome::Skipped(_) => {}
        }
    }

    // 注册跨平台主窗口控制钩子（单实例 IPC 唤起与 Wave 2 托盘复用）
    win_install::set_started_minimized(args.minimized);
    let mut window_cmd_rx = win_window::init_window_control(args.minimized);

    // Phase 0：先秒读 config/desktop.json 恢复上次主题、窗口尺寸与页面（11 规范 §3.1 / §4.1）
    let saved_prefs = if !args.demo
        && let Some(dirs) = resolved_dirs.as_ref()
    {
        let _ = dirs.migrate_legacy_if_needed(None);
        desktop::prefs::DesktopPrefs::load(&dirs.config).0
    } else {
        desktop::prefs::DesktopPrefs::default()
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

    // 04-cicd-ota.md §5.5.4 第 3 步：非 demo / 非冒烟模式下先抢占单实例锁，再做清理与启动对账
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
                win_console::attach_parent_console();
                eprintln!("zenpie-desktop: 已有实例正在运行");
                return ExitCode::SUCCESS;
            }
            Err(e) => {
                tracing::warn!("单实例锁初始化失败（降级继续）：{e}");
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
                zenpie_x::ota::PendingUpdate::Applied(ver) => applied_notice = Some(ver),
                zenpie_x::ota::PendingUpdate::None => {}
            }
        }
        // If an older local `zenpied` survived OTA or manual upgrade (e.g. background QuitUiOnly
        // or Windows rename-aside), drain it before tray sync starts so Desktop spawns the new
        // sibling `zenpied` binary cleanly and immediately cleans up unlocked `.zenpie-previous*`.
        if let Some(daemon_bin) = desktop::daemonctl::DaemonCtl::sibling_binary() {
            match desktop::daemonctl::align_running_daemon_version_blocking(
                dirs,
                &daemon_bin,
                env!("CARGO_PKG_VERSION"),
                desktop::daemonctl::DEFAULT_STOP_TIMEOUT,
            ) {
                Ok(desktop::daemonctl::AlignOutcome::DrainedStale {
                    from_version,
                    to_version,
                }) => {
                    tracing::info!(
                        from = %from_version,
                        to = %to_version,
                        "drained stale local zenpied on startup for automatic upgrade"
                    );
                }
                Ok(_) => {}
                Err(e) => {
                    tracing::warn!("启动期对齐本机 zenpied 版本失败（将由会话层重试）：{e}");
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
        "zenpie-desktop starting"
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
        let tray_coordinator: Option<TrayCoordinator> =
            if tray_runtime_enabled && let Some(dirs) = dirs_for_app.clone() {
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
                        // immediately and drains any owned daemon (or any local daemon when an
                        // OTA update is staged to swap binaries on exit).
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
                                        let pending_ota = desktop::updater::has_pending_update(
                                            &dirs.data,
                                            env!("CARGO_PKG_VERSION"),
                                        );
                                        if pending_ota {
                                            let daemon_bin =
                                                desktop::daemonctl::DaemonCtl::sibling_binary();
                                            desktop::updater::drain_local_daemon_blocking(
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

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use desktop::tokens::ThemeMode;
    use desktop::win_install::WindowCommand;

    use super::{Args, CliAction, parse_args, parse_ipc_window_command};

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
            "--drawer",
            "--minimized",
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
                page: None,
                theme: Some(ThemeMode::Dark),
                drawer: true,
                size: Some((1240.0, 800.0)),
                exit_after: Some(Duration::from_millis(500)),
                demo: true,
                minimized: true,
            })
        );
        assert!(parse_args(["--unknown"]).is_err());
    }

    #[test]
    fn process_memory_hooks_collect_and_trim_safely() {
        super::process_memory::register_hooks();
        // Allocate and drop a sizable temporary buffer so mimalloc actually has pages to collect.
        let mut buf = vec![0xA5u8; 4 * 1024 * 1024];
        std::hint::black_box(buf.as_mut_ptr());
        drop(buf);
        desktop::tray_memory::collect_allocator_memory();
        desktop::tray_memory::reclaim_tray_idle_memory();
    }

    #[test]
    fn parses_single_instance_ipc_window_commands() {
        assert_eq!(
            parse_ipc_window_command(br#"{"cmd":"focus"}"#),
            WindowCommand::Focus
        );
        assert_eq!(
            parse_ipc_window_command(br#"{"cmd":"show"}"#),
            WindowCommand::Show
        );
        assert_eq!(
            parse_ipc_window_command(br#"{"cmd":"hide"}"#),
            WindowCommand::Hide
        );
        assert_eq!(
            parse_ipc_window_command(br#"{"cmd":"toggle"}"#),
            WindowCommand::ToggleVisible
        );
        assert_eq!(parse_ipc_window_command(b"invalid"), WindowCommand::Focus);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_login_item_hooks_are_safe_outside_app_bundle() {
        assert!(!super::macos_login_item::launched_as_login_item());
        assert_eq!(
            super::macos_login_item::status_for_test(),
            desktop::autostart::MacOsLoginItemStatus::Unavailable
        );
        assert!(matches!(
            super::macos_login_item::register_for_test(),
            desktop::autostart::MacOsLoginItemRegisterResult::FallbackToLaunchAgent(_)
        ));
    }

    #[test]
    fn single_instance_release_frees_ipc_endpoint_before_drop() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let first = super::acquire_desktop_instance(tmp.path())
            .expect("bind first single-instance server")
            .expect("first instance must acquire lock");
        let release = first.release_handle();
        release.release();

        // Wait briefly for the background IPC thread to drop the bound server/pipe.
        let mut second = None;
        for _ in 0..40 {
            if let Ok(Some(guard)) = super::acquire_desktop_instance(tmp.path()) {
                second = Some(guard);
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        assert!(
            second.is_some(),
            "releasing single-instance handle must free endpoint for immediate relaunch"
        );
        drop(second);
        drop(first);
    }

    #[cfg(windows)]
    #[test]
    fn creates_and_roundtrips_windows_lnk_shortcut_in_temp_dir() {
        use desktop::win_install::{
            SHORTCUT_DESCRIPTION, SHORTCUT_NAME, ensure_windows_shortcuts_with,
            normalize_windows_path,
        };

        let tmp = tempfile::tempdir().expect("tempdir");
        let bin_dir = tmp.path().join(".zenpie").join("bin");
        let target_exe = bin_dir.join("zenpie-desktop.exe");
        let desktop_dir = tmp.path().join("Desktop");
        let programs_dir = tmp.path().join("Programs");
        std::fs::create_dir_all(&bin_dir).expect("mkdir bin");
        std::fs::write(&target_exe, b"MZfake").expect("write fake exe");

        let report = ensure_windows_shortcuts_with(
            &target_exe,
            Some(&desktop_dir),
            Some(&programs_dir),
            super::win_shell::create_shortcut,
        )
        .expect("create real Windows COM shortcuts");

        let desktop_lnk = report.desktop_shortcut.expect("desktop shortcut");
        let start_lnk = report.start_menu_shortcut.expect("start menu shortcut");
        assert_eq!(desktop_lnk, desktop_dir.join(SHORTCUT_NAME));
        assert_eq!(start_lnk, programs_dir.join(SHORTCUT_NAME));

        // Verify real Shell Link Binary File Format header (HeaderSize=0x4C + CLSID_ShellLink)
        // and COM round-trip readback for both Desktop & Start Menu shortcuts.
        const LNK_HEADER_PREFIX: [u8; 20] = [
            0x4C, 0x00, 0x00, 0x00, 0x01, 0x14, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0xC0, 0x00,
            0x00, 0x00, 0x00, 0x00, 0x00, 0x46,
        ];
        for lnk in [&desktop_lnk, &start_lnk] {
            let bytes = std::fs::read(lnk).expect("read .lnk bytes");
            assert!(
                bytes.starts_with(&LNK_HEADER_PREFIX),
                "{} must start with valid MS-SHLLINK magic header",
                lnk.display()
            );
            let loaded = super::win_shell::read_shortcut(lnk).expect("read back .lnk via COM");
            assert_eq!(
                normalize_windows_path(&loaded.target_path),
                normalize_windows_path(&target_exe)
            );
            assert_eq!(
                normalize_windows_path(&loaded.working_dir),
                normalize_windows_path(&bin_dir)
            );
            assert_eq!(
                normalize_windows_path(&loaded.icon_path),
                normalize_windows_path(&target_exe)
            );
            assert_eq!(loaded.icon_index, 0);
            assert_eq!(loaded.description, SHORTCUT_DESCRIPTION);
        }
    }
}
