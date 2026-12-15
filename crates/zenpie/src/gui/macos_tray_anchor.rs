//! macOS tray popup anchor probing via `libobjc` (zero extra crate dependencies):
//! queries `NSScreen.screens`, `NSEvent.mouseLocation`, and the clicked `NSStatusBarWindow` frame,
//! converting AppKit bottom-left coordinates into `winit`/CPUI top-left logical coordinates.

#![expect(
    unsafe_code,
    reason = "macOS 托盘弹窗锚点定位需通过 libobjc 查询 NSScreen、NSEvent.mouseLocation 与 NSStatusBarWindow 坐标"
)]

use std::ffi::{CStr, c_char, c_void};

use zenpie_desktop::tray::{
    PopoverAnchorEdge, RectF, TrayAnchor, infer_anchor_edge, normalize_scale_factor,
};

const MAX_STATUS_BAR_W: f64 = 160.0;
const MAX_STATUS_BAR_H: f64 = 64.0;
const MAX_STATUS_BAR_MATCH_DIST: f64 = 64.0;
const FALLBACK_ICON_SIDE: f32 = 24.0;
const MAX_AUTO_HIDE_BAR_INSET: f32 = 44.0;

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq)]
struct NsPoint {
    x: f64,
    y: f64,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq)]
struct NsSize {
    width: f64,
    height: f64,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq)]
struct NsRect {
    origin: NsPoint,
    size: NsSize,
}

impl NsRect {
    #[cfg(test)]
    const fn new(x: f64, y: f64, width: f64, height: f64) -> Self {
        Self {
            origin: NsPoint { x, y },
            size: NsSize { width, height },
        }
    }

    fn is_finite_positive(self) -> bool {
        self.origin.x.is_finite()
            && self.origin.y.is_finite()
            && self.size.width.is_finite()
            && self.size.height.is_finite()
            && self.size.width > 0.0
            && self.size.height > 0.0
    }

    fn center(self) -> NsPoint {
        NsPoint {
            x: self.origin.x + self.size.width * 0.5,
            y: self.origin.y + self.size.height * 0.5,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct MacScreenInfo {
    frame: NsRect,
    visible_frame: NsRect,
    scale_factor: f32,
}

#[link(name = "objc")]
unsafe extern "C" {
    fn objc_getClass(name: *const c_char) -> *mut c_void;
    fn sel_registerName(name: *const c_char) -> *mut c_void;
    fn object_getClass(obj: *mut c_void) -> *mut c_void;
    fn class_getName(cls: *const c_void) -> *const c_char;
    fn objc_msgSend();
    #[cfg(target_arch = "x86_64")]
    fn objc_msgSend_stret();
    fn objc_autoreleasePoolPush() -> *mut c_void;
    fn objc_autoreleasePoolPop(pool: *mut c_void);
}

unsafe extern "C" {
    fn pthread_main_np() -> std::ffi::c_int;
}

struct AutoreleasePool(*mut c_void);

impl AutoreleasePool {
    fn new() -> Self {
        Self(unsafe { objc_autoreleasePoolPush() })
    }
}

impl Drop for AutoreleasePool {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { objc_autoreleasePoolPop(self.0) };
        }
    }
}

#[inline]
unsafe fn sel(name: &CStr) -> *mut c_void {
    unsafe { sel_registerName(name.as_ptr()) }
}

#[inline]
unsafe fn msg_id(receiver: *mut c_void, selector: *mut c_void) -> *mut c_void {
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void) -> *mut c_void =
        unsafe { std::mem::transmute(objc_msgSend as *const ()) };
    unsafe { f(receiver, selector) }
}

#[inline]
unsafe fn msg_id_usize(receiver: *mut c_void, selector: *mut c_void, arg: usize) -> *mut c_void {
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void, usize) -> *mut c_void =
        unsafe { std::mem::transmute(objc_msgSend as *const ()) };
    unsafe { f(receiver, selector, arg) }
}

#[inline]
unsafe fn msg_usize(receiver: *mut c_void, selector: *mut c_void) -> usize {
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void) -> usize =
        unsafe { std::mem::transmute(objc_msgSend as *const ()) };
    unsafe { f(receiver, selector) }
}

#[inline]
unsafe fn msg_bool(receiver: *mut c_void, selector: *mut c_void) -> bool {
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void) -> i8 =
        unsafe { std::mem::transmute(objc_msgSend as *const ()) };
    unsafe { f(receiver, selector) != 0 }
}

#[inline]
unsafe fn msg_f64(receiver: *mut c_void, selector: *mut c_void) -> f64 {
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void) -> f64 =
        unsafe { std::mem::transmute(objc_msgSend as *const ()) };
    unsafe { f(receiver, selector) }
}

#[inline]
unsafe fn msg_point(receiver: *mut c_void, selector: *mut c_void) -> NsPoint {
    // Both aarch64 and x86_64 macOS return two-f64 structs (`NSPoint`, 16 bytes) in FP registers.
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void) -> NsPoint =
        unsafe { std::mem::transmute(objc_msgSend as *const ()) };
    unsafe { f(receiver, selector) }
}

#[inline]
unsafe fn msg_rect(receiver: *mut c_void, selector: *mut c_void) -> NsRect {
    #[cfg(target_arch = "x86_64")]
    {
        let mut out = NsRect {
            origin: NsPoint { x: 0.0, y: 0.0 },
            size: NsSize {
                width: 0.0,
                height: 0.0,
            },
        };
        let f: unsafe extern "C" fn(*mut NsRect, *mut c_void, *mut c_void) =
            unsafe { std::mem::transmute(objc_msgSend_stret as *const ()) };
        unsafe { f(&raw mut out, receiver, selector) };
        out
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        let f: unsafe extern "C" fn(*mut c_void, *mut c_void) -> NsRect =
            unsafe { std::mem::transmute(objc_msgSend as *const ()) };
        unsafe { f(receiver, selector) }
    }
}

/// Convert an AppKit global logical rect (origin at bottom-left of primary screen, Y up)
/// into `winit`/CPUI top-left logical coordinates (origin at top-left of primary screen, Y down).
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
    // When macOS "Automatically hide and show the menu bar" is enabled, `visibleFrame` starts at
    // the very top of the display; still keep the popover below the revealed status bar item.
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
        let cls = objc_getClass(c"NSScreen".as_ptr());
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
        let cls = objc_getClass(c"NSEvent".as_ptr());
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
        let app_cls = objc_getClass(c"NSApplication".as_ptr());
        if app_cls.is_null() {
            return out;
        }
        let app = msg_id(app_cls, sel(c"sharedApplication"));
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
            let cls = object_getClass(win);
            if cls.is_null() {
                continue;
            }
            let raw_name = class_getName(cls);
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

/// Probe live macOS display metrics + clicked status bar icon rect into a logical [`TrayAnchor`].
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

/// Register the macOS tray anchor probe hook during GUI startup.
pub(super) fn register_probe() {
    zenpie_desktop::tray::register_anchor_probe(probe_anchor);
}

#[cfg(test)]
mod tests {
    use zenpie_desktop::tray::{
        POPOVER_EDGE_GAP, POPOVER_FIXED_HEIGHT, POPOVER_SCREEN_MARGIN, POPOVER_WIDTH,
        compute_popover_placement,
    };

    use super::*;

    fn flip_to_appkit_origin(bounds: RectF, primary_height: f64) -> (f64, f64) {
        let cocoa_x = f64::from(bounds.x);
        let cocoa_y = primary_height - f64::from(bounds.height) - f64::from(bounds.y);
        (cocoa_x, cocoa_y)
    }

    #[test]
    fn wide_display_anchors_popover_directly_below_right_edge_tray_icon() {
        // 1920x1080 scaled display (where the old hardcoded 1440px fallback left a ~470pt gap).
        let screens = [MacScreenInfo {
            frame: NsRect::new(0.0, 0.0, 1920.0, 1080.0),
            visible_frame: NsRect::new(0.0, 60.0, 1920.0, 995.0),
            scale_factor: 2.0,
        }];
        let status_win = NsRect::new(1880.0, 1055.0, 28.0, 25.0);
        let mouse = NsPoint {
            x: 1894.0,
            y: 1068.0,
        };

        let anchor =
            resolve_macos_anchor(&screens, mouse, &[status_win]).expect("macos anchor resolved");
        assert_eq!(anchor.edge, PopoverAnchorEdge::Top);
        assert_eq!(anchor.work_area, RectF::new(0.0, 25.0, 1920.0, 995.0));
        assert_eq!(anchor.anchor_rect, RectF::new(1880.0, 0.0, 28.0, 25.0));

        let placed = compute_popover_placement(&anchor, POPOVER_FIXED_HEIGHT);
        // Right edge hugs the screen margin right underneath the icon (no ~470pt gap!).
        assert_eq!(placed.bounds.right(), 1920.0 - POPOVER_SCREEN_MARGIN);
        assert_eq!(placed.bounds.y, 25.0 + POPOVER_EDGE_GAP);
        assert!(placed.bounds.x <= anchor.anchor_rect.x);
        assert!(placed.bounds.right() >= anchor.anchor_rect.right() - 4.0);

        let (cocoa_x, cocoa_y) = flip_to_appkit_origin(placed.bounds, 1080.0);
        let cocoa_top = cocoa_y + f64::from(placed.bounds.height);
        assert!((cocoa_x - f64::from(1920.0 - POPOVER_SCREEN_MARGIN - POPOVER_WIDTH)).abs() < 0.01);
        assert!((cocoa_top - (1055.0 - f64::from(POPOVER_EDGE_GAP))).abs() < 0.01);
    }

    #[test]
    fn centers_popover_under_mid_menubar_status_item_and_falls_back_to_mouse() {
        let screens = [MacScreenInfo {
            frame: NsRect::new(0.0, 0.0, 2560.0, 1440.0),
            visible_frame: NsRect::new(0.0, 0.0, 2560.0, 1415.0),
            scale_factor: 2.0,
        }];
        let status_win = NsRect::new(1700.0, 1415.0, 30.0, 25.0);
        let mouse = NsPoint {
            x: 1710.0,
            y: 1428.0,
        };

        let anchor = resolve_macos_anchor(&screens, mouse, &[status_win]).expect("status match");
        let placed = compute_popover_placement(&anchor, POPOVER_FIXED_HEIGHT);
        assert!(((placed.bounds.x + placed.bounds.width * 0.5) - 1715.0).abs() < 0.01);
        assert_eq!(placed.bounds.y, 25.0 + POPOVER_EDGE_GAP);

        // When no status bar window is nearby (e.g. third-party menubar manager), falls back cleanly to cursor.
        let far_win = NsRect::new(100.0, 1415.0, 30.0, 25.0);
        let fallback = resolve_macos_anchor(&screens, mouse, &[far_win]).expect("cursor fallback");
        let fallback_placed = compute_popover_placement(&fallback, POPOVER_FIXED_HEIGHT);
        assert!(
            ((fallback_placed.bounds.x + fallback_placed.bounds.width * 0.5) - 1710.0).abs() < 0.01
        );
    }

    #[test]
    fn multi_monitor_right_and_upper_screens_roundtrip_to_appkit_menubar() {
        let primary = MacScreenInfo {
            frame: NsRect::new(0.0, 0.0, 1728.0, 1117.0),
            visible_frame: NsRect::new(0.0, 70.0, 1728.0, 1010.0),
            scale_factor: 2.0,
        };
        // Secondary 2560x1440 monitor to the right, top-aligned with primary (AppKit y = -323..1117).
        let right_display = MacScreenInfo {
            frame: NsRect::new(1728.0, -323.0, 2560.0, 1440.0),
            visible_frame: NsRect::new(1728.0, -323.0, 2560.0, 1415.0),
            scale_factor: 2.0,
        };
        // Upper 1920x1080 monitor stacked above primary (AppKit y = 1117..2197).
        let upper_display = MacScreenInfo {
            frame: NsRect::new(0.0, 1117.0, 1920.0, 1080.0),
            visible_frame: NsRect::new(0.0, 1117.0, 1920.0, 1055.0),
            scale_factor: 1.0,
        };
        let screens = [primary, right_display, upper_display];

        // Click near right edge of right_display menubar.
        let right_anchor = resolve_macos_anchor(
            &screens,
            NsPoint {
                x: 4250.0,
                y: 1105.0,
            },
            &[],
        )
        .expect("right display anchor");
        let right_placed = compute_popover_placement(&right_anchor, POPOVER_FIXED_HEIGHT);
        let (rx, ry) = flip_to_appkit_origin(right_placed.bounds, 1117.0);
        let r_top = ry + f64::from(right_placed.bounds.height);
        assert!(
            (rx + f64::from(POPOVER_WIDTH) - (4288.0 - f64::from(POPOVER_SCREEN_MARGIN))).abs()
                < 0.01
        );
        assert!((r_top - (1092.0 - f64::from(POPOVER_EDGE_GAP))).abs() < 0.01);

        // Click near right edge of upper_display menubar.
        let upper_anchor = resolve_macos_anchor(
            &screens,
            NsPoint {
                x: 1880.0,
                y: 2185.0,
            },
            &[],
        )
        .expect("upper display anchor");
        let upper_placed = compute_popover_placement(&upper_anchor, POPOVER_FIXED_HEIGHT);
        let (ux, uy) = flip_to_appkit_origin(upper_placed.bounds, 1117.0);
        let u_top = uy + f64::from(upper_placed.bounds.height);
        assert!(
            (ux + f64::from(POPOVER_WIDTH) - (1920.0 - f64::from(POPOVER_SCREEN_MARGIN))).abs()
                < 0.01
        );
        assert!((u_top - (2172.0 - f64::from(POPOVER_EDGE_GAP))).abs() < 0.01);
    }

    #[test]
    fn auto_hide_menubar_keeps_popover_below_revealed_status_item() {
        let screens = [MacScreenInfo {
            frame: NsRect::new(0.0, 0.0, 1728.0, 1117.0),
            visible_frame: NsRect::new(0.0, 70.0, 1728.0, 1047.0),
            scale_factor: 2.0,
        }];
        let status_win = NsRect::new(1680.0, 1080.0, 28.0, 37.0);
        let mouse = NsPoint {
            x: 1694.0,
            y: 1098.0,
        };

        let anchor = resolve_macos_anchor(&screens, mouse, &[status_win]).expect("auto-hide");
        let placed = compute_popover_placement(&anchor, POPOVER_FIXED_HEIGHT);
        assert_eq!(placed.bounds.y, 37.0 + POPOVER_EDGE_GAP);
    }
}
