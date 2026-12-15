//! Tray anchor geometry, HiDPI physical/logical coordinate conversion, and work-area clamping.

use std::sync::RwLock;

/// Fixed width of the Google Material 3 frosted mini popover window (logical pixels).
pub const POPOVER_WIDTH: f32 = 440.0;
/// Minimum height of the mini popover window (logical pixels).
pub const POPOVER_MIN_HEIGHT: f32 = 240.0;
/// Fixed balanced height of the mini popover window at `1.0x` text scale (logical pixels).
///
/// Locked across all tabs and snapshot updates so clicking tabs or receiving async quota data
/// never resizes or shifts the popup window's screen position.
pub const POPOVER_FIXED_HEIGHT: f32 = 392.0;
/// Default balanced height of the mini popover window (logical pixels).
pub const POPOVER_DEFAULT_HEIGHT: f32 = POPOVER_FIXED_HEIGHT;
/// Maximum height of the mini popover window (logical pixels).
pub const POPOVER_MAX_HEIGHT: f32 = 500.0;
/// Fixed width of the CPUI-rendered Material 3 frosted right-click quick menu (logical pixels).
pub const QUICK_MENU_WIDTH: f32 = 248.0;
/// Minimum height of the frosted right-click quick menu (logical pixels).
pub const QUICK_MENU_MIN_HEIGHT: f32 = 220.0;
/// Maximum height of the frosted right-click quick menu (logical pixels).
pub const QUICK_MENU_MAX_HEIGHT: f32 = 340.0;
/// Gap between the tray icon / taskbar edge and the popup border (`6px`).
pub const POPOVER_EDGE_GAP: f32 = 6.0;
/// Safe breathing margin from screen edges so popups never clip off-screen.
pub const POPOVER_SCREEN_MARGIN: f32 = 8.0;

/// Axis-aligned rectangle in logical pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RectF {
    /// Left X coordinate.
    pub x: f32,
    /// Top Y coordinate.
    pub y: f32,
    /// Width in logical pixels.
    pub width: f32,
    /// Height in logical pixels.
    pub height: f32,
}

impl RectF {
    /// Construct a new logical rectangle.
    pub const fn new(x: f32, y: f32, width: f32, height: f32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    /// Right edge (`x + width`).
    pub fn right(self) -> f32 {
        self.x + self.width.max(0.0)
    }

    /// Bottom edge (`y + height`).
    pub fn bottom(self) -> f32 {
        self.y + self.height.max(0.0)
    }

    /// Vertical center.
    pub fn center_y(self) -> f32 {
        self.y + self.height.max(0.0) * 0.5
    }

    /// Returns `true` when width and height are both positive and finite.
    pub fn is_valid(self) -> bool {
        self.x.is_finite()
            && self.y.is_finite()
            && self.width.is_finite()
            && self.height.is_finite()
            && self.width > 0.0
            && self.height > 0.0
    }
}

/// Screen edge adjacent to the system tray (determines edge-aware button placement).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PopoverAnchorEdge {
    /// Top menu bar (macOS) or top-docked taskbar: `打开主窗口` sits in the top header.
    Top,
    /// Bottom taskbar (Windows default): `打开主窗口` sits in the bottom footer next to `退出`.
    Bottom,
}

/// Edge-aware placement for the `打开主窗口` action inside the mini popover.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OpenButtonPlacement {
    /// Place `打开主窗口` in the compact top header (macOS top menu bar).
    Header,
    /// Place `打开主窗口` in the bottom footer next to `退出` (Windows bottom taskbar).
    Footer,
}

/// Map tray anchor edge to edge-aware `打开主窗口` placement so the cursor stays near the tray.
pub const fn open_button_placement(edge: PopoverAnchorEdge) -> OpenButtonPlacement {
    match edge {
        PopoverAnchorEdge::Top => OpenButtonPlacement::Header,
        PopoverAnchorEdge::Bottom => OpenButtonPlacement::Footer,
    }
}

/// Resolved tray icon anchor and containing monitor work area in logical pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TrayAnchor {
    /// Tray icon (or cursor fallback) bounding rect in logical display coordinates.
    pub anchor_rect: RectF,
    /// Usable monitor work area excluding taskbar/dock/menubar, in logical coordinates.
    pub work_area: RectF,
    /// Which edge the tray occupies relative to the monitor.
    pub edge: PopoverAnchorEdge,
    /// Monitor DPI scale factor (`1.0` at 96 DPI, `1.5` at 144 DPI, etc.).
    pub scale_factor: f32,
    /// Optional platform display handle (`HMONITOR` cast on Windows) for exact display pinning.
    pub display_id_raw: Option<u64>,
}

/// Final clamped popover window geometry and anchor edge.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PopoverPlacement {
    /// Clamped logical bounds (`440px` wide × `240..500px` height when space permits).
    pub bounds: RectF,
    /// Resolved edge used for edge-aware header/footer layout.
    pub edge: PopoverAnchorEdge,
}

/// Sanitize a display DPI scale factor into a safe positive finite range (defaulting to `1.0`).
pub fn normalize_scale_factor(scale: f32) -> f32 {
    if scale.is_finite() && (0.5..=8.0).contains(&scale) {
        scale
    } else {
        1.0
    }
}

/// Convert a physical-pixel rectangle `(x, y, width, height)` to logical pixels at `scale`.
pub fn physical_rect_to_logical(rect: (f64, f64, f64, f64), scale: f32) -> RectF {
    let s = normalize_scale_factor(scale);
    RectF::new(
        rect.0 as f32 / s,
        rect.1 as f32 / s,
        (rect.2.max(0.0) as f32) / s,
        (rect.3.max(0.0) as f32) / s,
    )
}

/// Convert a logical-pixel [`RectF`] to integer physical screen coordinates `(x, y, width, height)`.
pub fn logical_rect_to_physical(rect: RectF, scale: f32) -> (i32, i32, i32, i32) {
    let s = normalize_scale_factor(scale);
    let x = (rect.x * s).round() as i32;
    let y = (rect.y * s).round() as i32;
    let w = (rect.width.max(1.0) * s).round().max(1.0) as i32;
    let h = (rect.height.max(1.0) * s).round().max(1.0) as i32;
    (x, y, w, h)
}

/// Returns `true` when physical screen point `pt` lies inside physical rect `(x, y, width, height)`.
pub fn point_in_physical_rect(pt: (i32, i32), rect: (i32, i32, i32, i32)) -> bool {
    if rect.2 <= 0 || rect.3 <= 0 {
        return false;
    }
    let right = rect.0.saturating_add(rect.2);
    let bottom = rect.1.saturating_add(rect.3);
    pt.0 >= rect.0 && pt.0 < right && pt.1 >= rect.1 && pt.1 < bottom
}

/// Reconcile a platform tray icon physical rect with the physical click cursor position.
///
/// Prefers `icon_rect` when it has positive dimensions and lies within a generous tolerance of
/// `cursor` (catching stale `(0, 0)` or wrong-monitor rects returned by Windows when the overflow
/// flyout closes mid-click), otherwise falls back to a `24×24` logical rect centered on `cursor`.
pub fn reconcile_tray_icon_rect(
    icon_rect: Option<(f64, f64, f64, f64)>,
    cursor: Option<(f64, f64)>,
    scale: f32,
) -> Option<(f64, f64, f64, f64)> {
    let s = f64::from(normalize_scale_factor(scale));
    let valid_icon = icon_rect.filter(|&(x, y, w, h)| {
        x.is_finite() && y.is_finite() && w.is_finite() && h.is_finite() && w > 0.0 && h > 0.0
    });
    let valid_cursor = cursor.filter(|&(cx, cy)| cx.is_finite() && cy.is_finite());

    if let Some((rx, ry, rw, rh)) = valid_icon {
        if let Some((cx, cy)) = valid_cursor {
            let max_dist = 96.0 * s;
            let dx = if cx < rx {
                rx - cx
            } else if cx > rx + rw {
                cx - (rx + rw)
            } else {
                0.0
            };
            let dy = if cy < ry {
                ry - cy
            } else if cy > ry + rh {
                cy - (ry + rh)
            } else {
                0.0
            };
            if dx <= max_dist && dy <= max_dist {
                return Some((rx, ry, rw, rh));
            }
        } else {
            return Some((rx, ry, rw, rh));
        }
    }

    valid_cursor.map(|(cx, cy)| {
        let icon_side = 24.0 * s;
        (
            cx - icon_side * 0.5,
            cy - icon_side * 0.5,
            icon_side,
            icon_side,
        )
    })
}

/// Infer whether the tray anchor sits on the top or bottom half of the display work area.
pub fn infer_anchor_edge(
    anchor_rect: RectF,
    work_area: RectF,
    default_top: bool,
) -> PopoverAnchorEdge {
    let default_edge = if default_top {
        PopoverAnchorEdge::Top
    } else {
        PopoverAnchorEdge::Bottom
    };
    if !work_area.is_valid() {
        return default_edge;
    }
    let cy = if anchor_rect.is_valid() {
        anchor_rect.center_y()
    } else if anchor_rect.y.is_finite() {
        anchor_rect.y
    } else {
        return default_edge;
    };
    if cy <= work_area.y + work_area.height * 0.5 {
        PopoverAnchorEdge::Top
    } else {
        PopoverAnchorEdge::Bottom
    }
}

/// Compute clamped logical popup bounds anchored `6px` away from the tray icon / cursor rect:
/// horizontally centered beneath top-bar icons (macOS) and left-aligned above bottom-taskbar
/// icons (Windows), clamped safely inside `anchor.work_area`.
///
/// Guarantees the popup stays strictly inside `anchor.work_area` across single-display,
/// negative-coordinate secondary displays, HiDPI displays, top menubar, bottom taskbar, and
/// narrow screens.
pub fn compute_anchored_popup_placement(
    anchor: &TrayAnchor,
    desired_width: f32,
    desired_height: f32,
    min_height: f32,
    max_height: f32,
) -> PopoverPlacement {
    let work = if anchor.work_area.is_valid() {
        anchor.work_area
    } else {
        RectF::new(0.0, 0.0, 1440.0, 900.0)
    };

    let min_w = desired_width.min(220.0);
    let avail_w = (work.width - POPOVER_SCREEN_MARGIN * 2.0).max(min_w);
    let width = desired_width.min(avail_w).min(work.width.max(1.0));

    let clamped_desired_h = desired_height.clamp(min_height, max_height);
    let max_fit_h = (work.height - POPOVER_EDGE_GAP - POPOVER_SCREEN_MARGIN).max(180.0);
    let height = clamped_desired_h.min(max_fit_h).min(work.height.max(1.0));

    let raw_x = if anchor.anchor_rect.x.is_finite() {
        match anchor.edge {
            PopoverAnchorEdge::Top => {
                let anchor_w = if anchor.anchor_rect.width.is_finite() {
                    anchor.anchor_rect.width.max(0.0)
                } else {
                    0.0
                };
                anchor.anchor_rect.x + anchor_w * 0.5 - width * 0.5
            }
            PopoverAnchorEdge::Bottom => anchor.anchor_rect.x,
        }
    } else {
        work.right() - width - POPOVER_SCREEN_MARGIN
    };

    let min_x = work.x + POPOVER_SCREEN_MARGIN;
    let max_x = work.right() - POPOVER_SCREEN_MARGIN - width;
    let x = if max_x >= min_x {
        raw_x.clamp(min_x, max_x)
    } else {
        work.x + ((work.width - width) * 0.5).max(0.0)
    };

    let y = match anchor.edge {
        PopoverAnchorEdge::Bottom => {
            // Dock consistently 6px above the monitor work-area bottom (taskbar edge), ignoring
            // transient Windows 11 overflow-flyout icon Y heights that vanish after click and
            // would otherwise float the popup mid-screen.
            let max_y = work.bottom() - POPOVER_EDGE_GAP - height;
            let min_y = work.y + POPOVER_SCREEN_MARGIN;
            if max_y >= min_y {
                max_y
            } else {
                work.y.max(work.bottom() - height)
            }
        }
        PopoverAnchorEdge::Top => {
            let min_y = work.y + POPOVER_EDGE_GAP;
            let max_y = work.bottom() - POPOVER_SCREEN_MARGIN - height;
            if max_y >= min_y { min_y } else { work.y }
        }
    };

    PopoverPlacement {
        bounds: RectF::new(x, y, width, height),
        edge: anchor.edge,
    }
}

/// Compute clamped logical bounds for the `440px` frosted mini popover (`240..=500px` tall).
pub fn compute_popover_placement(anchor: &TrayAnchor, desired_height: f32) -> PopoverPlacement {
    compute_anchored_popup_placement(
        anchor,
        POPOVER_WIDTH,
        desired_height,
        POPOVER_MIN_HEIGHT,
        POPOVER_MAX_HEIGHT,
    )
}

/// Compute clamped logical bounds for the `248px` CPUI-rendered frosted right-click quick menu.
pub fn compute_quick_menu_placement(anchor: &TrayAnchor, desired_height: f32) -> PopoverPlacement {
    compute_anchored_popup_placement(
        anchor,
        QUICK_MENU_WIDTH,
        desired_height,
        QUICK_MENU_MIN_HEIGHT,
        QUICK_MENU_MAX_HEIGHT,
    )
}

/// Platform anchor probe hook registered by `main.rs` (Win32 `GetCursorPos` + `MonitorFromPoint`
/// + `GetMonitorInfoW` + `GetDpiForMonitor` on Windows; display clamping on macOS).
pub type AnchorProbe = fn(Option<(f64, f64, f64, f64)>) -> Option<TrayAnchor>;

static ANCHOR_PROBE: RwLock<Option<AnchorProbe>> = RwLock::new(None);

/// Register the platform tray anchor resolver (called once at startup in `main.rs`).
pub fn register_anchor_probe(probe: AnchorProbe) {
    if let Ok(mut guard) = ANCHOR_PROBE.write() {
        *guard = Some(probe);
    }
}

/// Resolve a tray click/icon rect `(x, y, w, h)` in physical coordinates into a logical [`TrayAnchor`].
pub fn resolve_anchor(raw_physical_rect: Option<(f64, f64, f64, f64)>) -> Option<TrayAnchor> {
    ANCHOR_PROBE
        .read()
        .ok()
        .and_then(|g| *g)
        .and_then(|probe| probe(raw_physical_rect))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn top_menubar_popover_centers_under_status_icon_and_clamps_on_wide_display() {
        let wide_work = RectF::new(0.0, 25.0, 2560.0, 1345.0);
        let mid_right_icon = RectF::new(1600.0, 0.0, 28.0, 25.0);
        let centered_anchor = TrayAnchor {
            anchor_rect: mid_right_icon,
            work_area: wide_work,
            edge: PopoverAnchorEdge::Top,
            scale_factor: 2.0,
            display_id_raw: None,
        };
        let centered = compute_popover_placement(&centered_anchor, POPOVER_FIXED_HEIGHT);
        let icon_center_x = mid_right_icon.x + mid_right_icon.width * 0.5;
        let pop_center_x = centered.bounds.x + centered.bounds.width * 0.5;
        assert!((pop_center_x - icon_center_x).abs() < 0.01);
        assert_eq!(centered.bounds.y, wide_work.y + POPOVER_EDGE_GAP);
    }
}
