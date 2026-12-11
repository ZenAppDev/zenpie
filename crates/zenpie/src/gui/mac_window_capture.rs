#![expect(
    unsafe_code,
    reason = "macOS 定向窗口截图经零新增依赖的 Objective-C Runtime 读取当前进程可见 NSWindow 的 windowNumber（CGWindowID），供系统 screencapture -x -o -l 只拍 ZenPie 窗口"
)]

use std::ffi::{CString, c_char, c_void};
use std::path::Path;
use std::process::Command;

#[repr(C)]
#[derive(Clone, Copy)]
struct NSPoint {
    x: f64,
    y: f64,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct NSSize {
    width: f64,
    height: f64,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct NSRect {
    origin: NSPoint,
    size: NSSize,
}

#[link(name = "objc", kind = "dylib")]
unsafe extern "C" {
    fn objc_getClass(name: *const c_char) -> *mut c_void;
    fn sel_registerName(name: *const c_char) -> *mut c_void;
    fn objc_msgSend();
}

unsafe fn cls(name: &str) -> *mut c_void {
    let Ok(cstr) = CString::new(name) else {
        return std::ptr::null_mut();
    };
    unsafe { objc_getClass(cstr.as_ptr()) }
}

unsafe fn sel(name: &str) -> *mut c_void {
    let Ok(cstr) = CString::new(name) else {
        return std::ptr::null_mut();
    };
    unsafe { sel_registerName(cstr.as_ptr()) }
}

unsafe fn msg0_ptr(obj: *mut c_void, selector: *mut c_void) -> *mut c_void {
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void) -> *mut c_void =
        unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
    unsafe { f(obj, selector) }
}

unsafe fn msg0_usize(obj: *mut c_void, selector: *mut c_void) -> usize {
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void) -> usize =
        unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
    unsafe { f(obj, selector) }
}

unsafe fn msg0_isize(obj: *mut c_void, selector: *mut c_void) -> isize {
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void) -> isize =
        unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
    unsafe { f(obj, selector) }
}

unsafe fn msg0_bool(obj: *mut c_void, selector: *mut c_void) -> bool {
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void) -> i8 =
        unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
    unsafe { f(obj, selector) != 0 }
}

unsafe fn msg1_usize_ptr(obj: *mut c_void, selector: *mut c_void, idx: usize) -> *mut c_void {
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void, usize) -> *mut c_void =
        unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
    unsafe { f(obj, selector, idx) }
}

unsafe fn msg0_rect(obj: *mut c_void, selector: *mut c_void) -> NSRect {
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void) -> NSRect =
        unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
    unsafe { f(obj, selector) }
}

/// 在当前进程已打开的 AppKit 窗口中查找面积最大的可见主窗口，返回其 `CGWindowID`（即 `[NSWindow windowNumber]`）。
/// 必须在主线程调用。
pub(crate) fn primary_cg_window_id() -> Option<u32> {
    unsafe {
        let ns_app_cls = cls("NSApplication");
        if ns_app_cls.is_null() {
            return None;
        }
        let app = msg0_ptr(ns_app_cls, sel("sharedApplication"));
        if app.is_null() {
            return None;
        }
        let windows = msg0_ptr(app, sel("windows"));
        if windows.is_null() {
            return None;
        }
        let count = msg0_usize(windows, sel("count"));
        let sel_obj_at = sel("objectAtIndex:");
        let sel_is_visible = sel("isVisible");
        let sel_window_num = sel("windowNumber");
        let sel_frame = sel("frame");

        let mut best: Option<(f64, u32)> = None;
        for i in 0..count {
            let win = msg1_usize_ptr(windows, sel_obj_at, i);
            if win.is_null() || !msg0_bool(win, sel_is_visible) {
                continue;
            }
            let win_num = msg0_isize(win, sel_window_num);
            if win_num <= 0 {
                continue;
            }
            let frame = msg0_rect(win, sel_frame);
            let area = frame.size.width.max(0.0) * frame.size.height.max(0.0);
            if area < 10_000.0 {
                continue;
            }
            if best.is_none_or(|(best_area, _)| area > best_area) {
                best = Some((area, win_num as u32));
            }
        }
        best.map(|(_, id)| id)
    }
}

/// 定向截取指定 `CGWindowID` 的单窗口 PNG（不截全屏、不带窗口阴影、不抢前台焦点）。
pub(crate) fn capture_window_png(window_id: u32, out_path: &Path) -> (bool, Option<String>) {
    let status = Command::new("/usr/sbin/screencapture")
        .args(["-x", "-o", "-l"])
        .arg(window_id.to_string())
        .arg(out_path)
        .output();
    match status {
        Ok(out) if out.status.success() && out_path.is_file() => (true, None),
        Ok(out) => {
            let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
            let note = if stderr.is_empty() {
                "macOS 屏幕录制权限未授予当前终端或窗口暂不可捕获，仅输出结构化状态 manifest.json"
                    .into()
            } else {
                format!("screencapture 退出非零（{stderr}），仅输出结构化状态 manifest.json")
            };
            (false, Some(note))
        }
        Err(err) => (
            false,
            Some(format!(
                "无法调用 /usr/sbin/screencapture（{err}），仅输出结构化状态 manifest.json"
            )),
        ),
    }
}
