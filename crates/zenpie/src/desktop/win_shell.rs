#![expect(
    unsafe_code,
    reason = "Windows taskbar and window icons call Win32 CreateIconFromResourceEx and WM_SETICON directly"
)]

use std::ops::ControlFlow;
use std::sync::OnceLock;

use windows::Win32::Foundation::{LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateIconFromResourceEx, ICON_BIG, ICON_SMALL, LR_DEFAULTCOLOR, SendMessageW, WM_SETICON,
};

const ICON_VERSION: u32 = 0x0003_0000;
const APP_ICO: &[u8] = include_bytes!("../../../../assets/brand/icons/zenpie-graphite-light.ico");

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

static CACHED_ICONS: OnceLock<(isize, isize)> = OnceLock::new();

pub(super) fn apply_process_window_icons() {
    let &(big, small) = CACHED_ICONS.get_or_init(|| {
        let create = |target: u32| -> isize {
            let Some((slice, dim)) = pick_ico_frame(APP_ICO, target) else {
                return 0;
            };
            unsafe {
                CreateIconFromResourceEx(slice, true, ICON_VERSION, dim, dim, LR_DEFAULTCOLOR)
            }
            .map(|h| h.0 as isize)
            .unwrap_or(0)
        };
        (create(256), create(32))
    });
    if big == 0 && small == 0 {
        return;
    }
    super::win_ffi::for_each_process_window(|hwnd| {
        if big != 0 {
            unsafe {
                SendMessageW(
                    hwnd,
                    WM_SETICON,
                    Some(WPARAM(ICON_BIG as usize)),
                    Some(LPARAM(big)),
                )
            };
        }
        if small != 0 {
            unsafe {
                SendMessageW(
                    hwnd,
                    WM_SETICON,
                    Some(WPARAM(ICON_SMALL as usize)),
                    Some(LPARAM(small)),
                )
            };
        }
        ControlFlow::Continue(())
    });
}
