#![expect(
    unsafe_code,
    reason = "macOS 托盘弹窗锚点定位需通过 libobjc 查询 NSScreen、NSEvent.mouseLocation 与 NSStatusBarWindow 坐标"
)]

use std::ffi::CStr;

use zenpie_desktop::tray_popup::{
    PopoverAnchorEdge, RectF, TrayAnchor, infer_anchor_edge, normalize_scale_factor,
};

use super::macos_objc::{
    AutoreleasePool, NsPoint, NsRect, class, class_name, msg_bool, msg_f64, msg_id, msg_id_usize,
    msg_point, msg_rect, msg_usize, object_class, sel, shared_application,
};

const MAX_STATUS_BAR_W: f64 = 160.0;
const MAX_STATUS_BAR_H: f64 = 64.0;
const MAX_STATUS_BAR_MATCH_DIST: f64 = 64.0;
const FALLBACK_ICON_SIDE: f32 = 24.0;
const MAX_AUTO_HIDE_BAR_INSET: f32 = 44.0;

#[derive(Debug, Clone, Copy, PartialEq)]
struct MacScreenInfo {
    frame: NsRect,
    visible_frame: NsRect,
    scale_factor: f32,
}

unsafe extern "C" {
    fn pthread_main_np() -> std::ffi::c_int;
}

fn appkit_rect_to_top_left(rect: NsRect, primary_height: f64) -> RectF {
    RectF::new(
        rect.origin.x as f32,
        (primary_height - (rect.origin.y + rect.size.height)) as f32,
        rect.size.width.max(0.0) as f32,
        rect.size.height.max(0.0) as f32,
    )
}

fn point_to_rect_distance_sq(pt: NsPoint, rect: NsRect) -> f64 {
    let dx = (rect.origin.x - pt.x)
        .max(pt.x - (rect.origin.x + rect.size.width))
        .max(0.0);
    let dy = (rect.origin.y - pt.y)
        .max(pt.y - (rect.origin.y + rect.size.height))
        .max(0.0);
    dx * dx + dy * dy
}

fn resolve_macos_anchor(
    screens: &[MacScreenInfo],
    mouse_location: NsPoint,
    status_bar_frames: &[NsRect],
) -> Option<TrayAnchor> {
    let primary = screens.first()?;
    if !primary.frame.is_finite_positive() {
        return None;
    }
    let primary_height = primary.frame.size.height;

    let mouse_valid = mouse_location.x.is_finite() && mouse_location.y.is_finite();

    let matched_status_frame = if mouse_valid {
        status_bar_frames
            .iter()
            .copied()
            .filter(|r| {
                r.is_finite_positive()
                    && r.size.width <= MAX_STATUS_BAR_W
                    && r.size.height <= MAX_STATUS_BAR_H
            })
            .min_by(|a, b| {
                point_to_rect_distance_sq(mouse_location, *a)
                    .total_cmp(&point_to_rect_distance_sq(mouse_location, *b))
            })
            .filter(|r| {
                point_to_rect_distance_sq(mouse_location, *r)
                    <= MAX_STATUS_BAR_MATCH_DIST * MAX_STATUS_BAR_MATCH_DIST
            })
    } else {
        None
    };

    let target_point = if let Some(frame) = matched_status_frame {
        frame.center()
    } else if mouse_valid {
        mouse_location
    } else {
        NsPoint {
            x: primary.frame.origin.x + primary.frame.size.width - 60.0,
            y: primary.frame.origin.y + primary.frame.size.height - 12.0,
        }
    };

    let screen = screens
        .iter()
        .filter(|s| s.frame.is_finite_positive())
        .min_by(|a, b| {
            point_to_rect_distance_sq(target_point, a.frame)
                .total_cmp(&point_to_rect_distance_sq(target_point, b.frame))
        })?;

    let screen_tl = appkit_rect_to_top_left(screen.frame, primary_height);
    let mut work_area = if screen.visible_frame.is_finite_positive() {
        appkit_rect_to_top_left(screen.visible_frame, primary_height)
    } else {
        screen_tl
    };
    if !work_area.is_valid() {
        work_area = screen_tl;
    }

    let anchor_rect = if let Some(frame) = matched_status_frame {
        appkit_rect_to_top_left(frame, primary_height)
    } else {
        let cx = target_point.x as f32;
        let cy = (primary_height - target_point.y) as f32;
        let y = (cy - FALLBACK_ICON_SIDE * 0.5).max(screen_tl.y);
        RectF::new(
            cx - FALLBACK_ICON_SIDE * 0.5,
            y,
            FALLBACK_ICON_SIDE,
            FALLBACK_ICON_SIDE,
        )
    };

    let edge = infer_anchor_edge(anchor_rect, work_area, true);
    if edge == PopoverAnchorEdge::Top && work_area.y <= screen_tl.y + 1.0 {
        let bar_bottom = anchor_rect
            .bottom()
            .clamp(screen_tl.y, screen_tl.y + MAX_AUTO_HIDE_BAR_INSET);
        if bar_bottom > work_area.y {
            let delta = bar_bottom - work_area.y;
            if work_area.height > delta + 180.0 {
                work_area.y = bar_bottom;
                work_area.height -= delta;
            }
        }
    }

    Some(TrayAnchor {
        anchor_rect,
        work_area,
        edge,
        scale_factor: normalize_scale_factor(screen.scale_factor),
        display_id_raw: None,
    })
}

fn query_live_screens() -> Vec<MacScreenInfo> {
    let mut out = Vec::new();
    unsafe {
        let cls = class(c"NSScreen");
        if cls.is_null() {
            return out;
        }
        let screens = msg_id(cls, sel(c"screens"));
        if screens.is_null() {
            return out;
        }
        let count = msg_usize(screens, sel(c"count"));
        let sel_at = sel(c"objectAtIndex:");
        let sel_frame = sel(c"frame");
        let sel_visible = sel(c"visibleFrame");
        let sel_scale = sel(c"backingScaleFactor");
        for idx in 0..count {
            let screen = msg_id_usize(screens, sel_at, idx);
            if screen.is_null() {
                continue;
            }
            let frame = msg_rect(screen, sel_frame);
            let visible_frame = msg_rect(screen, sel_visible);
            let scale_factor = msg_f64(screen, sel_scale) as f32;
            out.push(MacScreenInfo {
                frame,
                visible_frame,
                scale_factor,
            });
        }
    }
    out
}

fn query_mouse_location() -> NsPoint {
    unsafe {
        let cls = class(c"NSEvent");
        if cls.is_null() {
            return NsPoint {
                x: f64::NAN,
                y: f64::NAN,
            };
        }
        msg_point(cls, sel(c"mouseLocation"))
    }
}

fn query_status_bar_window_frames() -> Vec<NsRect> {
    let mut out = Vec::new();
    unsafe {
        let app = shared_application();
        if app.is_null() {
            return out;
        }
        let windows = msg_id(app, sel(c"windows"));
        if windows.is_null() {
            return out;
        }
        let count = msg_usize(windows, sel(c"count"));
        let sel_at = sel(c"objectAtIndex:");
        let sel_visible = sel(c"isVisible");
        let sel_frame = sel(c"frame");
        for idx in 0..count {
            let win = msg_id_usize(windows, sel_at, idx);
            if win.is_null() || !msg_bool(win, sel_visible) {
                continue;
            }
            let cls = object_class(win);
            if cls.is_null() {
                continue;
            }
            let raw_name = class_name(cls);
            if raw_name.is_null() {
                continue;
            }
            let name = CStr::from_ptr(raw_name).to_string_lossy();
            if name.contains("StatusBar") {
                out.push(msg_rect(win, sel_frame));
            }
        }
    }
    out
}

pub(super) fn probe_anchor(_raw_physical_rect: Option<(f64, f64, f64, f64)>) -> Option<TrayAnchor> {
    if unsafe { pthread_main_np() } != 1 {
        return None;
    }
    let _pool = AutoreleasePool::new();
    let screens = query_live_screens();
    if screens.is_empty() {
        return None;
    }
    let mouse_location = query_mouse_location();
    let status_bar_frames = query_status_bar_window_frames();
    resolve_macos_anchor(&screens, mouse_location, &status_bar_frames)
}

pub(super) fn register_probe() {
    zenpie_desktop::tray_popup::register_anchor_probe(probe_anchor);
}
