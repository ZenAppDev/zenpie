//! Cross-platform main-window wake channel (`WindowHooks`) and Windows main HWND control.

use std::sync::OnceLock;
#[cfg(not(windows))]
use std::sync::atomic::{AtomicBool, Ordering};

use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use zenpie_desktop::win_install::{WindowCommand, WindowHooks};

static WINDOW_CMD_TX: OnceLock<UnboundedSender<WindowCommand>> = OnceLock::new();
#[cfg(not(windows))]
static NON_WIN_VISIBLE: AtomicBool = AtomicBool::new(true);

#[cfg(windows)]
#[expect(
    unsafe_code,
    reason = "Windows 主窗口恢复/置顶/隐藏与单实例前台授权需调用 user32 ShowWindow/SetForegroundWindow/AllowSetForegroundWindow"
)]
mod platform {
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};

    use windows::Win32::Foundation::{HWND, LPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{
        ASFW_ANY, AllowSetForegroundWindow, BringWindowToTop, EnumWindows, GWL_EXSTYLE,
        GetClassNameW, GetWindowLongW, GetWindowThreadProcessId, IsIconic, IsWindow,
        IsWindowVisible, SW_HIDE, SW_RESTORE, SW_SHOW, SetForegroundWindow, ShowWindow,
        WS_EX_TOOLWINDOW,
    };
    use windows::core::BOOL;
    use zenpie_desktop::win_install::WindowCommand;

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

/// Update the initial visibility state when macOS detects a Login Item launch inside
/// `applicationDidFinishLaunching:` (after `init_window_control`).
#[cfg(target_os = "macos")]
pub(super) fn mark_started_minimized() {
    NON_WIN_VISIBLE.store(false, Ordering::SeqCst);
}
