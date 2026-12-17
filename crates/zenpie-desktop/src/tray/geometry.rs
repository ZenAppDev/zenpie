use std::sync::RwLock;

pub const POPOVER_WIDTH: f32 = 440.0;
pub const POPOVER_MIN_HEIGHT: f32 = 240.0;
pub const POPOVER_FIXED_HEIGHT: f32 = 392.0;
pub const POPOVER_DEFAULT_HEIGHT: f32 = POPOVER_FIXED_HEIGHT;
pub const POPOVER_MAX_HEIGHT: f32 = 500.0;
pub const QUICK_MENU_WIDTH: f32 = 248.0;
pub const QUICK_MENU_MIN_HEIGHT: f32 = 220.0;
pub const QUICK_MENU_MAX_HEIGHT: f32 = 340.0;
pub const POPOVER_EDGE_GAP: f32 = 6.0;
pub const POPOVER_SCREEN_MARGIN: f32 = 8.0;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RectF {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl RectF {
    pub const fn new(x: f32, y: f32, width: f32, height: f32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    pub fn right(self) -> f32 {
        self.x + self.width.max(0.0)
    }

    pub fn bottom(self) -> f32 {
        self.y + self.height.max(0.0)
    }

    pub fn center_y(self) -> f32 {
        self.y + self.height.max(0.0) * 0.5
    }

    pub fn is_valid(self) -> bool {
        self.x.is_finite()
            && self.y.is_finite()
            && self.width.is_finite()
            && self.height.is_finite()
            && self.width > 0.0
            && self.height > 0.0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PopoverAnchorEdge {
    Top,
    Bottom,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OpenButtonPlacement {
    Header,
    Footer,
}

pub const fn open_button_placement(edge: PopoverAnchorEdge) -> OpenButtonPlacement {
    match edge {
        PopoverAnchorEdge::Top => OpenButtonPlacement::Header,
        PopoverAnchorEdge::Bottom => OpenButtonPlacement::Footer,
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TrayAnchor {
    pub anchor_rect: RectF,
    pub work_area: RectF,
    pub edge: PopoverAnchorEdge,
    pub scale_factor: f32,
    pub display_id_raw: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PopoverPlacement {
    pub bounds: RectF,
    pub edge: PopoverAnchorEdge,
}

pub fn normalize_scale_factor(scale: f32) -> f32 {
    if scale.is_finite() && (0.5..=8.0).contains(&scale) {
        scale
    } else {
        1.0
    }
}

pub fn physical_rect_to_logical(rect: (f64, f64, f64, f64), scale: f32) -> RectF {
    let s = normalize_scale_factor(scale);
    RectF::new(
        rect.0 as f32 / s,
        rect.1 as f32 / s,
        (rect.2.max(0.0) as f32) / s,
        (rect.3.max(0.0) as f32) / s,
    )
}

pub fn logical_rect_to_physical(rect: RectF, scale: f32) -> (i32, i32, i32, i32) {
    let s = normalize_scale_factor(scale);
    let x = (rect.x * s).round() as i32;
    let y = (rect.y * s).round() as i32;
    let w = (rect.width.max(1.0) * s).round().max(1.0) as i32;
    let h = (rect.height.max(1.0) * s).round().max(1.0) as i32;
    (x, y, w, h)
}

pub fn point_in_physical_rect(pt: (i32, i32), rect: (i32, i32, i32, i32)) -> bool {
    if rect.2 <= 0 || rect.3 <= 0 {
        return false;
    }
    let right = rect.0.saturating_add(rect.2);
    let bottom = rect.1.saturating_add(rect.3);
    pt.0 >= rect.0 && pt.0 < right && pt.1 >= rect.1 && pt.1 < bottom
}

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

pub fn compute_popover_placement(anchor: &TrayAnchor, desired_height: f32) -> PopoverPlacement {
    compute_anchored_popup_placement(
        anchor,
        POPOVER_WIDTH,
        desired_height,
        POPOVER_MIN_HEIGHT,
        POPOVER_MAX_HEIGHT,
    )
}

pub fn compute_quick_menu_placement(anchor: &TrayAnchor, desired_height: f32) -> PopoverPlacement {
    compute_anchored_popup_placement(
        anchor,
        QUICK_MENU_WIDTH,
        desired_height,
        QUICK_MENU_MIN_HEIGHT,
        QUICK_MENU_MAX_HEIGHT,
    )
}

pub type AnchorProbe = fn(Option<(f64, f64, f64, f64)>) -> Option<TrayAnchor>;

static ANCHOR_PROBE: RwLock<Option<AnchorProbe>> = RwLock::new(None);

pub fn register_anchor_probe(probe: AnchorProbe) {
    if let Ok(mut guard) = ANCHOR_PROBE.write() {
        *guard = Some(probe);
    }
}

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
