#![expect(
    unsafe_code,
    reason = "Windows 托盘弹窗锚点定位、无边框 WS_POPUP 样式、前景激活与失焦/外部点击采样需调用 user32/gdi/shcore Win32 API"
)]

use std::ffi::c_void;
use std::ops::ControlFlow;
use std::sync::Mutex;

use windows::Win32::Foundation::{HWND, POINT, RECT};
use windows::Win32::Graphics::Gdi::{
    ClientToScreen, GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint,
};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, BringWindowToTop, GWL_EXSTYLE, GWL_STYLE, GetClientRect,
    GetCursorPos, GetForegroundWindow, GetWindowLongW, GetWindowRect, GetWindowThreadProcessId,
    HWND_TOPMOST, IsWindow, IsWindowVisible, SW_HIDE, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE,
    SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW, SetForegroundWindow, SetWindowLongW, SetWindowPos,
    ShowWindow,
};
use zenpie_desktop::tray_popup::{
    PopupFocusSample, PopupPlatformHooks, TrayAnchor, infer_anchor_edge, is_popup_ex_style,
    is_popup_window_class, physical_rect_to_logical, popup_client_screen_rect,
    reconcile_tray_icon_rect, strip_popup_frame_style, strip_popup_noactivate_ex_style,
};

const VK_LBUTTON: i32 = 0x01;
const VK_RBUTTON: i32 = 0x02;
const VK_MBUTTON: i32 = 0x04;

static TRACKED_POPUP_HWNDS: Mutex<Vec<isize>> = Mutex::new(Vec::new());

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetCurrentThreadId() -> u32;
}

#[link(name = "user32")]
unsafe extern "system" {
    fn AttachThreadInput(id_attach: u32, id_attach_to: u32, f_attach: i32) -> i32;
    fn GetAsyncKeyState(v_key: i32) -> i16;
    fn SetActiveWindow(hwnd: *mut c_void) -> *mut c_void;
    fn SetFocus(hwnd: *mut c_void) -> *mut c_void;
}

fn track_popup_hwnd(hwnd: isize) {
    if hwnd == 0 {
        return;
    }
    if let Ok(mut list) = TRACKED_POPUP_HWNDS.lock() {
        list.retain(|&h| h != 0 && unsafe { IsWindow(Some(HWND(h as *mut c_void))).as_bool() });
        if !list.contains(&hwnd) {
            list.push(hwnd);
        }
    }
}

fn untrack_popup_hwnd(hwnd: isize) {
    if hwnd == 0 {
        return;
    }
    if let Ok(mut list) = TRACKED_POPUP_HWNDS.lock() {
        list.retain(|&h| h != hwnd);
    }
}

pub(super) fn allow_foreground_for_self() {
    let _ = unsafe { AllowSetForegroundWindow(std::process::id()) };
}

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
            let _ =
                unsafe { SetWindowPos(hwnd, None, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | flags) };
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
            let fg = GetForegroundWindow();
            let fg_tid = if !fg.is_invalid() {
                GetWindowThreadProcessId(fg, None)
            } else {
                0
            };
            let cur_tid = GetCurrentThreadId();
            let attached =
                fg_tid != 0 && fg_tid != cur_tid && AttachThreadInput(cur_tid, fg_tid, 1) != 0;
            let _ = BringWindowToTop(hwnd);
            let _ = SetForegroundWindow(hwnd);
            let _ = SetActiveWindow(hwnd.0);
            let _ = SetFocus(hwnd.0);
            if attached {
                let _ = AttachThreadInput(cur_tid, fg_tid, 0);
            }
        }
    }

    let raw = hwnd.0 as isize;
    track_popup_hwnd(raw);
    raw
}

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

    let mut found_hwnd = 0isize;
    super::win_ffi::for_each_process_window(|hwnd| {
        if !unsafe { IsWindowVisible(hwnd).as_bool() } {
            return ControlFlow::Continue(());
        }
        let ex_style = unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) } as u32;
        if !is_popup_ex_style(ex_style) {
            return ControlFlow::Continue(());
        }
        if !super::win_ffi::window_class_name(hwnd).is_some_and(|name| is_popup_window_class(&name))
        {
            return ControlFlow::Continue(());
        }
        found_hwnd = apply_popup_window_placement(hwnd, target_physical_rect, activate);
        ControlFlow::Break(())
    });
    found_hwnd
}

fn hide_popup_hwnd(popup_hwnd: isize) {
    if popup_hwnd == 0 {
        return;
    }
    untrack_popup_hwnd(popup_hwnd);
    let hwnd = HWND(popup_hwnd as *mut c_void);
    if unsafe { IsWindow(Some(hwnd)).as_bool() } {
        let _ = unsafe { ShowWindow(hwnd, SW_HIDE) };
    }
}

pub(super) fn hide_visible_popups() {
    if let Ok(mut list) = TRACKED_POPUP_HWNDS.lock() {
        for raw in list.drain(..) {
            if raw != 0 {
                let hwnd = HWND(raw as *mut c_void);
                if unsafe { IsWindow(Some(hwnd)).as_bool() } {
                    let _ = unsafe { ShowWindow(hwnd, SW_HIDE) };
                }
            }
        }
    }

    super::win_ffi::for_each_process_window(|hwnd| {
        if unsafe { IsWindowVisible(hwnd).as_bool() } {
            let ex_style = unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) } as u32;
            if is_popup_ex_style(ex_style)
                && super::win_ffi::window_class_name(hwnd)
                    .is_some_and(|name| is_popup_window_class(&name))
            {
                let _ = unsafe { ShowWindow(hwnd, SW_HIDE) };
            }
        }
        ControlFlow::Continue(())
    });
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

pub(super) fn probe_anchor(raw_physical_rect: Option<(f64, f64, f64, f64)>) -> Option<TrayAnchor> {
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
    zenpie_desktop::tray_popup::register_anchor_probe(probe_anchor);
    zenpie_desktop::tray_popup::register_popup_platform_hooks(PopupPlatformHooks {
        configure_and_place: configure_and_place_popup,
        hide_hwnd: hide_popup_hwnd,
        sample_focus: sample_popup_focus,
    });
}
