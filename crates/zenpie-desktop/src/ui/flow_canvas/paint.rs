//! Low-level CPUI `Painter` vector primitives for neon conduits, radial glows, tilted orbits,
//! the 4-facet ZenPie geometric emblem, and aligned canvas text labels.

use std::f32::consts::TAU;

use cpui::{
    Color, ColorStop, FillRule, Font, FontWeight, GradientShape, LineCap, LineJoin, Painter, Path,
    Rect, StrokeStyle,
};

use super::engine::FlowDirection;
use super::{CubicBezier, TiltedEllipse, Vec2};
use crate::tokens::Palette;
use crate::ui::components::c;

/// Bundled color & polarity style for a single neon conduit channel (`Outbound`, `Return`, or `Error`).
#[derive(Clone, Copy)]
pub(super) struct NeonChannelStyle {
    pub(super) bloom: Color,
    pub(super) tube: Color,
    pub(super) core: Color,
    pub(super) dark: bool,
}

/// Curated theme-aware neon-charging optical palette for both dark obsidian and light porcelain canvases.
#[derive(Clone, Copy)]
pub(super) struct NeonPalette {
    pub(super) outbound_bloom: Color,
    pub(super) outbound_tube: Color,
    pub(super) outbound_core: Color,
    pub(super) return_bloom: Color,
    pub(super) return_tube: Color,
    pub(super) return_core: Color,
    pub(super) error_bloom: Color,
    pub(super) error_tube: Color,
    pub(super) error_core: Color,
    dark: bool,
}

impl NeonPalette {
    pub(super) fn for_theme(p: Palette) -> Self {
        let dark = p.is_dark();
        if dark {
            Self {
                outbound_bloom: c(0x00D4FF),
                outbound_tube: c(0x38E8FF),
                outbound_core: c(0xF0FCFF),
                return_bloom: c(0x00E599),
                return_tube: c(0x34F5B5),
                return_core: c(0xEEFFF8),
                error_bloom: c(0xFF4D6D),
                error_tube: c(p.error),
                error_core: c(0xFFE5EA),
                dark,
            }
        } else {
            Self {
                outbound_bloom: c(0x00B4FF),
                outbound_tube: c(0x0284C7),
                outbound_core: c(0xE8FAFF),
                return_bloom: c(0x10E5A0),
                return_tube: c(0x059669),
                return_core: c(0xEBFFF6),
                error_bloom: c(0xFB7185),
                error_tube: c(p.error),
                error_core: c(0xFFF1F2),
                dark,
            }
        }
    }

    pub(super) fn outbound(&self) -> NeonChannelStyle {
        NeonChannelStyle {
            bloom: self.outbound_bloom,
            tube: self.outbound_tube,
            core: self.outbound_core,
            dark: self.dark,
        }
    }

    pub(super) fn returning(&self) -> NeonChannelStyle {
        NeonChannelStyle {
            bloom: self.return_bloom,
            tube: self.return_tube,
            core: self.return_core,
            dark: self.dark,
        }
    }

    pub(super) fn error(&self) -> NeonChannelStyle {
        NeonChannelStyle {
            bloom: self.error_bloom,
            tube: self.error_tube,
            core: self.error_core,
            dark: self.dark,
        }
    }
}

/// Horizontal alignment relative to the label anchor point on the canvas.
#[derive(Clone, Copy)]
pub(super) enum CanvasAlign {
    Left,
    Center,
    Right,
}

/// Typography and alignment descriptor for [`paint_canvas_label`].
#[derive(Clone, Copy)]
pub(super) struct CanvasLabelStyle {
    pub(super) mono: bool,
    pub(super) size_px: f32,
    pub(super) weight: FontWeight,
    pub(super) color: Color,
    pub(super) align: CanvasAlign,
    pub(super) tabular: bool,
}

impl CanvasLabelStyle {
    fn font(self) -> Font {
        let mut f = if self.mono {
            Font::mono(self.size_px)
        } else {
            Font::ui(self.size_px)
        };
        f.weight = self.weight;
        f.tabular_nums = self.tabular;
        f
    }
}

/// Stroke a single smooth round-capped polyline onto `painter`.
pub(super) fn paint_polyline_stroke(
    painter: &mut Painter<'_>,
    pts: &[Vec2],
    width: f32,
    color: Color,
) {
    if pts.len() < 2 || width <= 0.1 || color.a <= 0.003 {
        return;
    }
    let mut path = Path::new();
    path.move_to(pts[0].x, pts[0].y);
    for pt in &pts[1..] {
        path.line_to(pt.x, pt.y);
    }
    let style = StrokeStyle::new(width)
        .cap(LineCap::Round)
        .join(LineJoin::Round);
    painter.stroke_path(&path, style, color);
}

/// Paint a 3-layer neon-charging glass conduit along `range = (t_start, t_end)` of `curve`.
pub(super) fn paint_neon_charged_rail(
    painter: &mut Painter<'_>,
    curve: CubicBezier,
    range: (f32, f32),
    intensity: f32,
    style: NeonChannelStyle,
) {
    let a = range.0.clamp(0.0, 1.0);
    let b = range.1.clamp(0.0, 1.0);
    if (b - a).abs() < 0.008 || intensity <= 0.01 {
        return;
    }
    let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
    let steps = (((hi - lo) * 28.0).ceil() as usize).clamp(8, 28);
    let pts = curve.sample_range(lo, hi, steps);
    let dark = style.dark;

    paint_polyline_stroke(
        painter,
        &pts,
        if dark { 11.5 } else { 9.5 },
        style
            .bloom
            .alpha((if dark { 0.20 } else { 0.14 }) * intensity),
    );
    paint_polyline_stroke(
        painter,
        &pts,
        if dark { 4.4 } else { 3.8 },
        style
            .tube
            .alpha((if dark { 0.56 } else { 0.44 }) * intensity),
    );
    paint_polyline_stroke(
        painter,
        &pts,
        1.65,
        if dark {
            style.core.alpha(0.90 * intensity)
        } else {
            style.tube.alpha(0.95 * intensity)
        },
    );
}

/// Paint a directional neon-charging plasma surge with tapered bloom trail, beads, and plasma head.
pub(super) fn paint_neon_charging_beam(
    painter: &mut Painter<'_>,
    curve: CubicBezier,
    head_t: f32,
    direction: FlowDirection,
    style: NeonChannelStyle,
) {
    let dark = style.dark;
    let head_t = head_t.clamp(0.0, 1.0);
    let tail_span = 0.42_f32;
    let tail_t = match direction {
        FlowDirection::Forward => (head_t - tail_span).max(0.0),
        FlowDirection::Reverse => (head_t + tail_span).min(1.0),
    };

    let steps = 14usize;
    let mut samples = Vec::with_capacity(steps + 1);
    for i in 0..=steps {
        let frac = i as f32 / steps as f32;
        let t = tail_t + (head_t - tail_t) * frac;
        samples.push(curve.point_at(t));
    }

    let total_segs = samples.len().saturating_sub(1).max(1);
    for i in 0..total_segs {
        let frac = (i + 1) as f32 / total_segs as f32;
        let eased = frac * frac;
        let p0 = (samples[i].x, samples[i].y);
        let p1 = (samples[i + 1].x, samples[i + 1].y);

        let bloom_w = (3.4 + 9.2 * eased) * if dark { 1.0 } else { 0.88 };
        let bloom_a = (if dark { 0.34 } else { 0.24 }) * (0.06 + 0.94 * eased);
        painter.line(p0, p1, bloom_w, style.bloom.alpha(bloom_a));

        let tube_w = 1.4 + 3.2 * eased;
        let tube_a = (if dark { 0.90 } else { 0.86 }) * (0.10 + 0.90 * eased);
        painter.line(p0, p1, tube_w, style.tube.alpha(tube_a));

        if frac > 0.30 {
            let lead = ((frac - 0.30) / 0.70).clamp(0.0, 1.0);
            let core_w = 0.85 + 1.55 * lead;
            let core_a = (if dark { 0.96 } else { 0.82 }) * lead;
            painter.line(p0, p1, core_w, style.core.alpha(core_a));
        }
    }

    let sign = match direction {
        FlowDirection::Forward => -1.0_f32,
        FlowDirection::Reverse => 1.0_f32,
    };
    let clear = Color::hex(0).alpha(0.0);
    for (idx, lag) in [0.11_f32, 0.22, 0.33].into_iter().enumerate() {
        let bt = head_t + sign * lag;
        if bt > 0.015 && bt < 0.985 {
            let fade = 1.0 - (idx as f32) * 0.26;
            let bpt = curve.point_at(bt);
            paint_disc(
                painter,
                bpt,
                4.8 * fade,
                style.bloom.alpha((if dark { 0.34 } else { 0.24 }) * fade),
                0.0,
                clear,
            );
            paint_disc(
                painter,
                bpt,
                1.85 * fade,
                style.core.alpha(0.92 * fade),
                0.0,
                clear,
            );
        }
    }

    let head = curve.point_at(head_t);
    paint_radial_glow(
        painter,
        head,
        if dark { 14.0 } else { 12.0 },
        style.bloom.alpha(if dark { 0.30 } else { 0.24 }),
    );
    paint_disc(
        painter,
        head,
        7.2,
        style.tube.alpha(if dark { 0.56 } else { 0.44 }),
        0.0,
        clear,
    );
    paint_circle_stroke(
        painter,
        head,
        5.0,
        1.0,
        style.core.alpha(if dark { 0.60 } else { 0.50 }),
        None,
    );
    paint_disc(
        painter,
        head,
        3.1,
        if dark { style.core } else { style.tube },
        0.0,
        clear,
    );
    if !dark {
        paint_disc(painter, head, 1.65, style.core, 0.0, clear);
    }
}

/// Stroke a single cubic Bezier curve onto `painter` with optional dash pattern.
pub(super) fn paint_bezier_stroke(
    painter: &mut Painter<'_>,
    curve: CubicBezier,
    width: f32,
    color: Color,
    dash: Option<&[f32]>,
) {
    if width <= 0.1 || color.a <= 0.002 {
        return;
    }
    let mut path = Path::new();
    path.move_to(curve.p0.x, curve.p0.y).cubic_to(
        curve.p1.x, curve.p1.y, curve.p2.x, curve.p2.y, curve.p3.x, curve.p3.y,
    );
    let mut style = StrokeStyle::new(width)
        .cap(LineCap::Round)
        .join(LineJoin::Round);
    if let Some(arr) = dash {
        style = style.dash(arr, 0.0);
    }
    painter.stroke_path(&path, style, color);
}

/// Style bundle for stroking a tilted elliptical orbit or partial arc.
pub(super) struct EllipseArcStyle<'a> {
    pub(super) angle_range: (f32, f32),
    pub(super) segments: usize,
    pub(super) width: f32,
    pub(super) color: Color,
    pub(super) dash: Option<&'a [f32]>,
    pub(super) closed: bool,
}

/// Stroke a tilted elliptical guide orbit or partial arc with optional dash pattern.
pub(super) fn paint_ellipse_arc(
    painter: &mut Painter<'_>,
    ellipse: &TiltedEllipse,
    arc: &EllipseArcStyle<'_>,
) {
    if arc.width <= 0.1 || arc.color.a <= 0.002 {
        return;
    }
    let segs = arc.segments.max(12);
    let (start_a, end_a) = arc.angle_range;
    let mut path = Path::new();
    let p0 = ellipse.point_at(start_a);
    path.move_to(p0.x, p0.y);
    for i in 1..=segs {
        let frac = i as f32 / segs as f32;
        let angle = start_a + (end_a - start_a) * frac;
        let pt = ellipse.point_at(angle);
        path.line_to(pt.x, pt.y);
    }
    if arc.closed {
        path.close();
    }
    let mut style = StrokeStyle::new(arc.width)
        .cap(LineCap::Round)
        .join(LineJoin::Round);
    if let Some(arr) = arc.dash {
        style = style.dash(arr, 0.0);
    }
    painter.stroke_path(&path, style, arc.color);
}

/// Paint a crisp stroked circle (solid via `painter.circle` or dashed via closed `Path`).
pub(super) fn paint_circle_stroke(
    painter: &mut Painter<'_>,
    center: Vec2,
    radius: f32,
    width: f32,
    color: Color,
    dash: Option<&[f32]>,
) {
    if radius <= 0.5 || width <= 0.1 || color.a <= 0.002 {
        return;
    }
    let Some(arr) = dash else {
        painter.circle((center.x, center.y), radius, width, color);
        return;
    };
    let segments = ((radius * 1.1) as usize).clamp(24, 96);
    let mut path = Path::new();
    for i in 0..=segments {
        let a = (i as f32 / segments as f32) * TAU;
        let x = center.x + radius * a.cos();
        let y = center.y + radius * a.sin();
        if i == 0 {
            path.move_to(x, y);
        } else {
            path.line_to(x, y);
        }
    }
    path.close();
    let style = StrokeStyle::new(width).cap(LineCap::Round).dash(arr, 0.0);
    painter.stroke_path(&path, style, color);
}

/// Paint a soft radial glow disc fading smoothly to transparent at the edge.
pub(super) fn paint_radial_glow(
    painter: &mut Painter<'_>,
    center: Vec2,
    radius: f32,
    color: Color,
) {
    if radius <= 0.5 || color.a <= 0.002 {
        return;
    }
    let d = radius * 2.0;
    let rect = Rect::new(center.x - radius, center.y - radius, d, d);
    let stops = [
        ColorStop::new(color, 0.0),
        ColorStop::new(color.alpha(color.a * 0.45), 0.5),
        ColorStop::new(color.alpha(0.0), 1.0),
    ];
    painter.fill_gradient(rect, radius, GradientShape::Radial, &stops);
}

/// Paint a crisp filled disc (optionally with an outline ring).
pub(super) fn paint_disc(
    painter: &mut Painter<'_>,
    center: Vec2,
    radius: f32,
    fill_color: Color,
    border_width: f32,
    border_color: Color,
) {
    if radius <= 0.25 {
        return;
    }
    let d = radius * 2.0;
    if fill_color.a > 0.002 {
        painter.rounded(
            Rect::new(center.x - radius, center.y - radius, d, d),
            radius,
            fill_color,
        );
    }
    if border_width > 0.1 && border_color.a > 0.002 {
        painter.circle(
            (center.x, center.y),
            (radius - border_width * 0.5).max(0.5),
            border_width,
            border_color,
        );
    }
}

/// Paint the official 4-piece ZenPie geometric emblem (ADR-0008, `assets/brand/svg/symbol/`).
pub(super) fn paint_zenpie_symbol(
    painter: &mut Painter<'_>,
    center: Vec2,
    height_px: f32,
    dark: bool,
) {
    const VB_W: f32 = 226.0;
    const VB_H: f32 = 246.05;
    let scale = height_px / VB_H;
    let ox = center.x - (VB_W * 0.5) * scale;
    let oy = center.y - (VB_H * 0.5) * scale;

    let pt = |raw_x: f32, raw_y: f32| -> (f32, f32) {
        ((raw_x - 15.0) * scale + ox, (raw_y - 5.35) * scale + oy)
    };

    let (light_facet, dark_facet) = if dark {
        (c(0xDCE2EE), c(0x8B93A4))
    } else {
        (c(0x636975), c(0x272C36))
    };

    // Facet 1: Top ribbon
    {
        let mut path = Path::new();
        let (x, y) = pt(169.67, 113.79);
        path.move_to(x, y);
        let (x, y) = pt(34.36, 66.67);
        path.line_to(x, y);
        let (c1, c2, to) = (pt(33.1, 66.23), pt(32.99, 64.5), pt(34.18, 63.91));
        path.cubic_to(c1.0, c1.1, c2.0, c2.1, to.0, to.1);
        let (x, y) = pt(114.0, 23.99);
        path.line_to(x, y);
        let (c1, c2, to) = (pt(120.94, 20.52), pt(129.09, 20.47), pt(136.07, 23.85));
        path.cubic_to(c1.0, c1.1, c2.0, c2.1, to.0, to.1);
        let (x, y) = pt(214.84, 61.98);
        path.line_to(x, y);
        let (c1, c2, to) = (pt(216.93, 62.99), pt(218.71, 64.24), pt(220.17, 65.7));
        path.cubic_to(c1.0, c1.1, c2.0, c2.1, to.0, to.1);
        path.close();
        painter.fill_path(&path, FillRule::NonZero, light_facet);
    }

    // Facet 2: Right wing
    {
        let mut path = Path::new();
        let (x, y) = pt(220.17, 65.7);
        path.move_to(x, y);
        let (c1, c2, to) = (pt(223.35, 68.9), pt(225.0, 73.12), pt(225.0, 78.18));
        path.cubic_to(c1.0, c1.1, c2.0, c2.1, to.0, to.1);
        let (x, y) = pt(225.0, 156.67);
        path.line_to(x, y);
        let (c1, c2, to) = (pt(225.0, 166.8), pt(218.57, 171.65), pt(211.75, 169.19));
        path.cubic_to(c1.0, c1.1, c2.0, c2.1, to.0, to.1);
        let (x, y) = pt(142.05, 144.1);
        path.line_to(x, y);
        let (c1, c2, to) = (pt(140.65, 143.59), pt(140.27, 141.79), pt(141.35, 140.77));
        path.cubic_to(c1.0, c1.1, c2.0, c2.1, to.0, to.1);
        let (x, y) = pt(169.67, 113.79);
        path.line_to(x, y);
        path.close();
        painter.fill_path(&path, FillRule::NonZero, dark_facet);
    }

    // Facet 3: Bottom ribbon
    {
        let mut path = Path::new();
        let (x, y) = pt(89.75, 160.09);
        path.move_to(x, y);
        let (x, y) = pt(190.37, 197.51);
        path.line_to(x, y);
        let (c1, c2, to) = (pt(191.97, 198.1), pt(192.13, 200.31), pt(190.64, 201.13));
        path.cubic_to(c1.0, c1.1, c2.0, c2.1, to.0, to.1);
        let (x, y) = pt(134.87, 231.92);
        path.line_to(x, y);
        let (c1, c2, to) = (pt(127.2, 236.15), pt(118.0, 236.55), pt(109.99, 233.0));
        path.cubic_to(c1.0, c1.1, c2.0, c2.1, to.0, to.1);
        let (x, y) = pt(40.58, 202.24);
        path.line_to(x, y);
        let (c1, c2, to) = (pt(37.51, 200.89), pt(35.12, 198.89), pt(33.5, 196.39));
        path.cubic_to(c1.0, c1.1, c2.0, c2.1, to.0, to.1);
        path.close();
        painter.fill_path(&path, FillRule::NonZero, light_facet);
    }

    // Facet 4: Left wing
    {
        let mut path = Path::new();
        let (x, y) = pt(33.5, 196.39);
        path.move_to(x, y);
        let (c1, c2, to) = (pt(31.86, 193.89), pt(31.0, 190.88), pt(31.0, 187.52));
        path.cubic_to(c1.0, c1.1, c2.0, c2.1, to.0, to.1);
        let (x, y) = pt(31.0, 147.27);
        path.line_to(x, y);
        let (c1, c2, to) = (pt(31.0, 142.43), pt(33.51, 138.62), pt(37.95, 136.71));
        path.cubic_to(c1.0, c1.1, c2.0, c2.1, to.0, to.1);
        let (x, y) = pt(97.65, 111.0);
        path.line_to(x, y);
        let (c1, c2, to) = (pt(99.93, 110.01), pt(101.8, 109.84), pt(103.5, 110.26));
        path.cubic_to(c1.0, c1.1, c2.0, c2.1, to.0, to.1);
        let (x, y) = pt(113.57, 112.77);
        path.line_to(x, y);
        let (c1, c2, to) = (pt(116.94, 113.61), pt(118.45, 117.54), pt(116.51, 120.42));
        path.cubic_to(c1.0, c1.1, c2.0, c2.1, to.0, to.1);
        let (x, y) = pt(89.75, 160.09);
        path.line_to(x, y);
        path.close();
        painter.fill_path(&path, FillRule::NonZero, dark_facet);
    }
}

/// Paint a crisp single-line canvas text label aligned left, center, or right relative to `anchor`.
pub(super) fn paint_canvas_label(
    painter: &mut Painter<'_>,
    anchor: Vec2,
    text: &str,
    style: CanvasLabelStyle,
) -> f32 {
    if text.is_empty() || style.color.a <= 0.005 {
        return 0.0;
    }
    let font = style.font();
    let width = painter.measure(font, text);
    let x = match style.align {
        CanvasAlign::Left => anchor.x,
        CanvasAlign::Center => anchor.x - width * 0.5,
        CanvasAlign::Right => anchor.x - width,
    };
    let y = anchor.y - style.size_px * 0.62;
    painter.text(font, (x, y), text, style.color);
    width
}
