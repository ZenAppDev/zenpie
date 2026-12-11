//! Cross-platform main-window wake channel (`WindowHooks`), CPUI `Waker` bridge, and
//! Windows native HWND + DWM Mica/Acrylic/DarkMode backdrop control.

#[cfg(not(windows))]
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

use cpui::Waker;
use cpui::raw_window_handle::RawWindowHandle;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use zenpie_desktop::tokens::WindowBackdrop;
use zenpie_desktop::win_install::{WindowCommand, WindowHooks};

static WINDOW_CMD_TX: OnceLock<UnboundedSender<WindowCommand>> = OnceLock::new();
static APP_WAKER: Mutex<Option<Waker>> = Mutex::new(None);
#[cfg(not(windows))]
static NON_WIN_VISIBLE: AtomicBool = AtomicBool::new(true);

fn wake_app() {
    if let Ok(guard) = APP_WAKER.lock()
        && let Some(waker) = guard.as_ref()
    {
        waker.wake();
    }
}

/// Attach CPUI's [`Waker`] so single-instance IPC and tray commands wake `App::update` with zero polling.
pub(super) fn attach_waker(waker: Waker) {
    if let Ok(mut guard) = APP_WAKER.lock() {
        *guard = Some(waker);
    }
}

#[cfg(windows)]
#[expect(
    unsafe_code,
    reason = "Windows 主窗口恢复/置顶/隐藏、单实例前台授权与 DWM Mica/Acrylic 玻璃背板需调用 user32/dwmapi Win32 API"
)]
mod platform {
    use std::ffi::c_void;
    use std::mem::size_of;
    use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};

    use cpui::raw_window_handle::RawWindowHandle;
    use windows::Win32::Foundation::{HWND, LPARAM};
    use windows::Win32::Graphics::Dwm::{
        DWMWA_SYSTEMBACKDROP_TYPE, DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE,
        DwmSetWindowAttribute,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        ASFW_ANY, AllowSetForegroundWindow, BringWindowToTop, EnumWindows, GWL_EXSTYLE,
        GetClassNameW, GetWindowLongW, GetWindowThreadProcessId, IsIconic, IsWindow,
        IsWindowVisible, SW_HIDE, SW_RESTORE, SW_SHOW, SetForegroundWindow, ShowWindow,
        WS_EX_TOOLWINDOW,
    };
    use windows::core::BOOL;
    use zenpie_desktop::tokens::WindowBackdrop;
    use zenpie_desktop::win_install::WindowCommand;

    const DWMSBT_DISABLE: u32 = 1;
    const DWMSBT_MAINWINDOW: u32 = 2;
    const DWMSBT_TRANSIENTWINDOW: u32 = 3;
    const DWMSBT_TABBEDWINDOW: u32 = 4;
    const DWMWCP_DONOTROUND: u32 = 1;
    const DWMWCP_ROUND: u32 = 2;

    #[repr(C)]
    struct DwmMargins {
        left: i32,
        right: i32,
        top: i32,
        bottom: i32,
    }

    #[link(name = "dwmapi")]
    unsafe extern "system" {
        fn DwmExtendFrameIntoClientArea(hwnd: *mut c_void, margins: *const DwmMargins) -> i32;
    }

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
        if class_name == "Window Class" {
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

    pub(super) fn apply_backdrop(handle: RawWindowHandle, backdrop: WindowBackdrop, is_dark: bool) {
        let RawWindowHandle::Win32(win32) = handle else {
            return;
        };
        let raw = win32.hwnd.get();
        let hwnd = HWND(raw as *mut c_void);
        let ex_style = unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) } as u32;
        let is_tool_window = (ex_style & WS_EX_TOOLWINDOW.0) != 0;
        if !is_tool_window {
            MAIN_HWND.store(raw, Ordering::SeqCst);
        }

        let dark_val = BOOL(i32::from(is_dark));
        let _ = unsafe {
            DwmSetWindowAttribute(
                hwnd,
                DWMWA_USE_IMMERSIVE_DARK_MODE,
                (&raw const dark_val).cast::<c_void>(),
                size_of::<BOOL>() as u32,
            )
        };

        let corner_pref = if is_tool_window || matches!(backdrop, WindowBackdrop::Transparent) {
            DWMWCP_DONOTROUND
        } else {
            DWMWCP_ROUND
        };
        let _ = unsafe {
            DwmSetWindowAttribute(
                hwnd,
                DWMWA_WINDOW_CORNER_PREFERENCE,
                (&raw const corner_pref).cast::<c_void>(),
                size_of::<u32>() as u32,
            )
        };

        let dwm_backdrop = match backdrop {
            WindowBackdrop::Opaque | WindowBackdrop::Transparent => DWMSBT_DISABLE,
            WindowBackdrop::Mica => DWMSBT_MAINWINDOW,
            WindowBackdrop::MicaAlt => DWMSBT_TABBEDWINDOW,
            WindowBackdrop::Blurred => DWMSBT_TRANSIENTWINDOW,
        };
        if matches!(
            backdrop,
            WindowBackdrop::Mica | WindowBackdrop::MicaAlt | WindowBackdrop::Blurred
        ) {
            let full = DwmMargins {
                left: -1,
                right: -1,
                top: -1,
                bottom: -1,
            };
            let _ = unsafe { DwmExtendFrameIntoClientArea(hwnd.0, &full) };
        } else if matches!(backdrop, WindowBackdrop::Opaque) {
            let zero = DwmMargins {
                left: 0,
                right: 0,
                top: 0,
                bottom: 0,
            };
            let _ = unsafe { DwmExtendFrameIntoClientArea(hwnd.0, &zero) };
        }
        let _ = unsafe {
            DwmSetWindowAttribute(
                hwnd,
                DWMWA_SYSTEMBACKDROP_TYPE,
                (&raw const dwm_backdrop).cast::<c_void>(),
                size_of::<u32>() as u32,
            )
        };
    }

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
                let shown = unsafe { IsWindowVisible(hwnd).as_bool() && !IsIconic(hwnd).as_bool() };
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

fn backdrop_hook(handle: RawWindowHandle, backdrop: WindowBackdrop, is_dark: bool) {
    #[cfg(windows)]
    platform::apply_backdrop(handle, backdrop, is_dark);
    #[cfg(target_os = "macos")]
    super::macos_backdrop::apply_backdrop(handle, backdrop, is_dark);
    #[cfg(not(any(windows, target_os = "macos")))]
    let _ = (handle, backdrop, is_dark);
}

/// Register the platform native Mica/Acrylic/DarkMode backdrop hook into `zenpie-desktop`.
pub(super) fn register_backdrop_hook() {
    zenpie_desktop::ui::register_backdrop_hook(backdrop_hook);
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
        if queued {
            wake_app();
        }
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
        let sent = WINDOW_CMD_TX
            .get()
            .is_some_and(|tx| tx.send(effective).is_ok());
        if sent {
            wake_app();
        }
        sent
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
/// single-instance IPC and system tray reuse.
pub(super) fn init_window_control(starts_minimized: bool) -> UnboundedReceiver<WindowCommand> {
    #[cfg(not(windows))]
    NON_WIN_VISIBLE.store(!starts_minimized, Ordering::SeqCst);
    #[cfg(windows)]
    platform::set_initial_visible(!starts_minimized);
    let (tx, rx) = unbounded_channel();
    let _ = WINDOW_CMD_TX.set(tx);
    zenpie_desktop::win_install::register_window_hooks(WindowHooks {
        dispatch,
        is_visible,
    });
    rx
}

/// Update the initial visibility state when macOS detects a Login Item launch.
#[cfg(target_os = "macos")]
pub(super) fn mark_started_minimized() {
    NON_WIN_VISIBLE.store(false, Ordering::SeqCst);
}
