use cpui::raw_window_handle::RawWindowHandle;
use zenpie_desktop::tokens::WindowBackdrop;

#[cfg(windows)]
#[expect(
    unsafe_code,
    reason = "Windows 主窗口前置激活与 DWM Mica/Acrylic 玻璃背板需调用 user32/dwmapi Win32 API"
)]
mod platform {
    use std::ffi::c_void;
    use std::mem::size_of;

    use cpui::raw_window_handle::RawWindowHandle;
    use windows::Win32::Foundation::{HWND, LPARAM};
    use windows::Win32::Graphics::Dwm::{
        DWMWA_SYSTEMBACKDROP_TYPE, DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE,
        DwmSetWindowAttribute,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        BringWindowToTop, EnumWindows, GWL_EXSTYLE, GetClassNameW, GetWindowLongW,
        GetWindowThreadProcessId, IsIconic, IsWindow, IsWindowVisible, SW_RESTORE, SW_SHOW,
        SetForegroundWindow, ShowWindow, WS_EX_TOOLWINDOW,
    };
    use windows::core::BOOL;
    use zenpie_desktop::tokens::WindowBackdrop;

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

    static MAIN_HWND: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);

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
            MAIN_HWND.store(raw, std::sync::atomic::Ordering::SeqCst);
            Some(HWND(raw as *mut c_void))
        } else {
            None
        }
    }

    fn resolve_main_hwnd() -> Option<HWND> {
        let cached = MAIN_HWND.load(std::sync::atomic::Ordering::SeqCst);
        if cached != 0 {
            let hwnd = HWND(cached as *mut c_void);
            if unsafe { IsWindow(Some(hwnd)).as_bool() } {
                return Some(hwnd);
            }
        }
        discover_main_hwnd()
    }

    pub(super) fn capture_main_hwnd() {
        let _ = discover_main_hwnd();
    }

    pub(super) fn bring_main_to_foreground() {
        if let Some(hwnd) = resolve_main_hwnd() {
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
            MAIN_HWND.store(raw, std::sync::atomic::Ordering::SeqCst);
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
        } else if matches!(
            backdrop,
            WindowBackdrop::Opaque | WindowBackdrop::Transparent
        ) {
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
}

fn backdrop_hook(handle: RawWindowHandle, backdrop: WindowBackdrop, is_dark: bool) {
    #[cfg(windows)]
    platform::apply_backdrop(handle, backdrop, is_dark);
    #[cfg(target_os = "macos")]
    super::macos_backdrop::apply_backdrop(handle, backdrop, is_dark);
    #[cfg(not(any(windows, target_os = "macos")))]
    let _ = (handle, backdrop, is_dark);
}

pub(super) fn register_backdrop_hook() {
    zenpie_desktop::ui::register_backdrop_hook(backdrop_hook);
}

#[cfg(windows)]
pub(super) fn capture_main_hwnd() {
    platform::capture_main_hwnd();
}

#[cfg(windows)]
pub(super) fn bring_main_to_foreground() {
    platform::bring_main_to_foreground();
}
