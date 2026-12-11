//! Phase 0 CPUI vector primitives for the `Agent <-> ZenPie <-> Model` flow canvas.
//!
//! Phase 1 (`cpui-overview-usage`) will restore full neon glow/beam styling from
//! `git show main:crates/zenpie-desktop/src/ui/flow_canvas/paint.rs`.

use cpui::{Color, LineCap, Painter, Path, Rect, StrokeStyle};

use super::{CubicBezier, TiltedEllipse, Vec2};

/// Paint a filled disc centered at `center`.
pub(super) fn paint_disc(painter: &mut Painter<'_>, center: Vec2, radius: f32, color: Color) {
    let d = radius * 2.0;
    painter.rounded(
        Rect::new(center.x - radius, center.y - radius, d, d),
        radius,
        color,
    );
}

/// Paint a stroked cubic Bezier curve.
pub(super) fn paint_bezier_stroke(
    painter: &mut Painter<'_>,
    curve: &CubicBezier,
    width: f32,
    color: Color,
) {
    let mut path = Path::new();
    path.move_to(curve.p0.x, curve.p0.y).cubic_to(
        curve.p1.x, curve.p1.y, curve.p2.x, curve.p2.y, curve.p3.x, curve.p3.y,
    );
    let style = StrokeStyle::new(width).cap(LineCap::Round);
    painter.stroke_path(&path, style, color);
}

/// Paint a tilted elliptical guide orbit.
pub(super) fn paint_ellipse(
    painter: &mut Painter<'_>,
    ellipse: &TiltedEllipse,
    segments: usize,
    width: f32,
    color: Color,
) {
    let segs = segments.max(12);
    let mut path = Path::new();
    let start = ellipse.point_at(0.0);
    path.move_to(start.x, start.y);
    for i in 1..=segs {
        let angle = (i as f32 / segs as f32) * std::f32::consts::TAU;
        let pt = ellipse.point_at(angle);
        path.line_to(pt.x, pt.y);
    }
    path.close();
    painter.stroke_path(&path, StrokeStyle::new(width), color);
}
