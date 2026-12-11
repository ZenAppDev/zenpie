#![expect(
    unsafe_code,
    reason = "Windows 任务栏与窗口图标通过 user32 CreateIconFromResourceEx + WM_SETICON 从内嵌品牌 .ico 直接应用，零 C/rc.exe 依赖"
)]

use std::ffi::c_void;

const WM_SETICON: u32 = 0x0080;
const ICON_SMALL: usize = 0;
const ICON_BIG: usize = 1;
pub(crate) const ICON_VERSION: u32 = 0x0003_0000;
pub(crate) const APP_ICO: &[u8] =
    include_bytes!("../../../../assets/brand/icons/zenpie-graphite-light.ico");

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
pub(crate) fn pick_ico_frame(ico: &[u8], target: u32) -> Option<(&[u8], i32)> {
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
        let len = u32::from_le_bytes([ico[base + 8], ico[base + 9], ico[base + 10], ico[base + 11]])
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
pub(crate) fn apply_process_window_icons() {
    let create = |target: u32| -> isize {
        let Some((slice, dim)) = pick_ico_frame(APP_ICO, target) else {
            return 0;
        };
        let Ok(len) = u32::try_from(slice.len()) else {
            return 0;
        };
        let h =
            unsafe { CreateIconFromResourceEx(slice.as_ptr(), len, 1, ICON_VERSION, dim, dim, 0) };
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
