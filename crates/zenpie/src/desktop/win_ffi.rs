#![expect(
    unsafe_code,
    reason = "Windows 窗口枚举与类名查询通过共享 Win32 封装复用，避免跨模块重复声明 extern 与 EnumWindows 回调"
)]

use std::ops::ControlFlow;

use windows::Win32::Foundation::{HWND, LPARAM};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetClassNameW, GetWindowThreadProcessId,
};
use windows::core::BOOL;

pub(super) fn window_class_name(hwnd: HWND) -> Option<String> {
    let mut class_buf = [0u16; 64];
    let len = unsafe { GetClassNameW(hwnd, &mut class_buf) };
    if len <= 0 {
        return None;
    }
    Some(String::from_utf16_lossy(&class_buf[..len as usize]))
}

pub(super) fn for_each_process_window(mut visit: impl FnMut(HWND) -> ControlFlow<()>) {
    struct State<'a> {
        pid: u32,
        visit: &'a mut dyn FnMut(HWND) -> ControlFlow<()>,
    }

    unsafe extern "system" fn callback(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let state = unsafe { &mut *(lparam.0 as *mut State<'_>) };
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
        if pid != state.pid {
            return BOOL(1);
        }
        match (state.visit)(hwnd) {
            ControlFlow::Continue(()) => BOOL(1),
            ControlFlow::Break(()) => BOOL(0),
        }
    }

    let mut state = State {
        pid: std::process::id(),
        visit: &mut visit,
    };
    let _ = unsafe { EnumWindows(Some(callback), LPARAM((&raw mut state) as isize)) };
}
