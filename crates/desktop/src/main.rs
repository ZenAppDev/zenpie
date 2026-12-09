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

use std::process::ExitCode;
use std::time::Duration;

use desktop::shell::PageId;
use desktop::tokens::{ThemeMode, size};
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
        use std::sync::atomic::{AtomicIsize, Ordering};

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

        /// Returns `(handled_natively, optional_gpui_followup)` so `ToggleVisible` never double-toggles.
        pub(super) fn apply_native_command(cmd: WindowCommand) -> (bool, Option<WindowCommand>) {
            let Some(hwnd) = resolve_main_hwnd() else {
                return (false, Some(cmd));
            };
            match cmd {
                WindowCommand::Focus => {
                    restore_and_foreground(hwnd);
                    (true, Some(WindowCommand::Focus))
                }
                WindowCommand::Show => {
                    restore_and_foreground(hwnd);
                    (true, Some(WindowCommand::Show))
                }
                WindowCommand::Hide => {
                    unsafe {
                        let _ = ShowWindow(hwnd, SW_HIDE);
                    }
                    (true, None)
                }
                WindowCommand::ToggleVisible => {
                    let shown =
                        unsafe { IsWindowVisible(hwnd).as_bool() && !IsIconic(hwnd).as_bool() };
                    if shown {
                        unsafe {
                            let _ = ShowWindow(hwnd, SW_HIDE);
                        }
                        (true, None)
                    } else {
                        restore_and_foreground(hwnd);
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
        let _ = starts_minimized;
        let (tx, rx) = unbounded_channel();
        let _ = WINDOW_CMD_TX.set(tx);
        desktop::win_install::register_window_hooks(WindowHooks {
            dispatch,
            is_visible,
        });
        rx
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

    // 注册 Windows COM 快捷方式与已知目录后端（供自安装与 Settings UI 共用）
    #[cfg(windows)]
    win_shell::register_backends();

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
    let initial_page = args
        .page
        .clone()
        .unwrap_or_else(|| saved_prefs.resolve_page(&[]));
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
    }
    tracing::info!(
        version = env!("CARGO_PKG_VERSION"),
        minimized = args.minimized,
        demo = args.demo,
        "zenpie-desktop starting"
    );
    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(move |cx| {
            gpui_kit::init(cx);
            apply_theme(initial_theme, None, cx);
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
                show: !args.minimized,
                focus: !args.minimized,
                titlebar: Some(TitlebarOptions {
                    title: Some("ZenPie".into()),
                    appears_transparent: true,
                    traffic_light_position: Some(point(px(12.), px(15.))),
                }),
                ..TitleBar::window_options()
            };
            let (page, theme, drawer) = (initial_page.clone(), initial_theme, args.drawer);
            let demo = args.demo;
            let notice = applied_notice.clone();
            let main_window_handle: std::rc::Rc<std::cell::Cell<Option<AnyWindowHandle>>> =
                std::rc::Rc::new(std::cell::Cell::new(None));
            let main_handle_open = main_window_handle.clone();
            gpui_kit::open_window(options, cx, move |window, cx| {
                main_handle_open.set(Some(window.window_handle()));
                #[cfg(windows)]
                {
                    win_window::capture_main_hwnd();
                    win_icon::apply_process_window_icons();
                }
                cx.new(|cx| {
                    let mut view = ShellView::new(page, theme, drawer).with_focus(cx);
                    if let Some(ver) = notice {
                        view.set_ota_hint(Some(format!("已更新到 v{ver}")));
                    }
                    if !demo {
                        view.connect_local(cx);
                    }
                    view.observe_window(window, cx);
                    view
                })
            })
            .detach_and_log_err(cx);
            cx.spawn(async move |cx| {
                while let Some(cmd) = window_cmd_rx.recv().await {
                    let handle_ref = main_window_handle.clone();
                    cx.update(|cx| {
                        let target = handle_ref.get().or_else(|| cx.windows().into_iter().next());
                        match cmd {
                            WindowCommand::Focus | WindowCommand::Show => {
                                #[cfg(target_os = "macos")]
                                cx.activate(true);
                                if let Some(h) = target
                                    && h.update(cx, |_, window, _| window.activate_window())
                                        .is_err()
                                    && let Some(fallback) = cx.windows().into_iter().next()
                                {
                                    handle_ref.set(Some(fallback));
                                    let _ = fallback.update(cx, |_, window, _| {
                                        window.activate_window();
                                    });
                                }
                            }
                            WindowCommand::Hide => {
                                #[cfg(target_os = "macos")]
                                cx.hide();
                            }
                            WindowCommand::ToggleVisible => {
                                #[cfg(target_os = "macos")]
                                cx.activate(true);
                                if let Some(h) = target {
                                    let _ = h.update(cx, |_, window, _| window.activate_window());
                                }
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
