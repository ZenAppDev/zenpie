use super::engine::FlowDirection;
use super::{CubicBezier, Vec2};
use crate::ui::components::c;
use cpui::{
    Color, ColorStop, FillRule, Font, FontWeight, GradientShape, LineCap, LineJoin, Painter, Path,
    Rect, StrokeStyle,
};
use desktop_model::tokens::Palette;
use std::borrow::Cow;
use std::f32::consts::TAU;

#[derive(Clone, Copy)]
pub struct SignalChannelStyle {
    pub halo: Color,
    pub line: Color,
    pub core: Color,
    pub dark: bool,
}

#[derive(Clone, Copy)]
pub struct SignalPalette {
    pub outbound_halo: Color,
    pub outbound_line: Color,
    pub outbound_core: Color,
    pub thinking_halo: Color,
    pub thinking_line: Color,
    pub thinking_core: Color,
    pub tool_halo: Color,
    pub tool_line: Color,
    pub tool_core: Color,
    pub return_halo: Color,
    pub return_line: Color,
    pub return_core: Color,
    pub error_halo: Color,
    pub error_line: Color,
    pub dark: bool,
}

impl SignalPalette {
    pub fn for_theme(p: Palette) -> Self {
        let dark = p.is_dark();
        let (ob, th, tl, rt, eh) = if dark {
            (
                (0x3B82F6, 0x60A5FA, 0xEFF6FF),
                (0x8B5CF6, 0xA78BFA, 0xF5F3FF),
                (0xF59E0B, 0xFBBF24, 0xFFFBEB),
                (0x10B981, 0x34D399, 0xECFDF5),
                0xF43F5E,
            )
        } else {
            (
                (0x3B82F6, 0x2563EB, 0xFFFFFF),
                (0x7C3AED, 0x6D28D9, 0xFFFFFF),
                (0xD97706, 0xB45309, 0xFFFFFF),
                (0x10B981, 0x059669, 0xFFFFFF),
                0xFB7185,
            )
        };
        Self {
            outbound_halo: c(ob.0),
            outbound_line: c(ob.1),
            outbound_core: c(ob.2),
            thinking_halo: c(th.0),
            thinking_line: c(th.1),
            thinking_core: c(th.2),
            tool_halo: c(tl.0),
            tool_line: c(tl.1),
            tool_core: c(tl.2),
            return_halo: c(rt.0),
            return_line: c(rt.1),
            return_core: c(rt.2),
            error_halo: c(eh),
            error_line: c(p.error),
            dark,
        }
    }

    pub const fn outbound(&self) -> SignalChannelStyle {
        SignalChannelStyle {
            halo: self.outbound_halo,
            line: self.outbound_line,
            core: self.outbound_core,
            dark: self.dark,
        }
    }
    pub const fn thinking(&self) -> SignalChannelStyle {
        SignalChannelStyle {
            halo: self.thinking_halo,
            line: self.thinking_line,
            core: self.thinking_core,
            dark: self.dark,
        }
    }
    pub const fn tool_calling(&self) -> SignalChannelStyle {
        SignalChannelStyle {
            halo: self.tool_halo,
            line: self.tool_line,
            core: self.tool_core,
            dark: self.dark,
        }
    }
    pub const fn returning(&self) -> SignalChannelStyle {
        SignalChannelStyle {
            halo: self.return_halo,
            line: self.return_line,
            core: self.return_core,
            dark: self.dark,
        }
    }
}

#[derive(Clone, Copy)]
pub enum CanvasAlign {
    Left,
    Center,
    Right,
}

#[derive(Clone, Copy)]
pub struct CanvasLabelStyle {
    pub mono: bool,
    pub size_px: f32,
    pub weight: FontWeight,
    pub color: Color,
    pub align: CanvasAlign,
    pub tabular: bool,
}

impl CanvasLabelStyle {
    pub fn font(self) -> Font {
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

pub fn stroke_round_path(painter: &mut Painter<'_>, path: &Path, width: f32, color: Color) {
    if width > 0.1 && color.a > 0.003 {
        painter.stroke_path(
            path,
            StrokeStyle::new(width)
                .cap(LineCap::Round)
                .join(LineJoin::Round),
            color,
        );
    }
}

pub fn paint_signal_rail(
    painter: &mut Painter<'_>,
    curve: CubicBezier,
    range: (f32, f32),
    intensity: f32,
    is_retained: bool,
    style: SignalChannelStyle,
) {
    let (a, b) = (range.0.clamp(0.0, 1.0), range.1.clamp(0.0, 1.0));
    if (b - a).abs() < 0.008 || intensity <= 0.01 {
        return;
    }
    let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
    let mut path = Path::new();
    if lo == 0.0 && hi == 1.0 {
        path.move_to(curve.p0.x, curve.p0.y).cubic_to(
            curve.p1.x, curve.p1.y, curve.p2.x, curve.p2.y, curve.p3.x, curve.p3.y,
        );
    } else {
        let steps = (((hi - lo) * 28.0).ceil() as usize).clamp(8, 28);
        for i in 0..=steps {
            let pt = curve.point_at(lo + (hi - lo) * (i as f32 / steps as f32));
            if i == 0 {
                path.move_to(pt.x, pt.y);
            } else {
                path.line_to(pt.x, pt.y);
            }
        }
    }
    let d = style.dark;
    if is_retained {
        stroke_round_path(
            painter,
            &path,
            if d { 5.2 } else { 4.4 },
            style.halo.alpha((if d { 0.14 } else { 0.10 }) * intensity),
        );
        stroke_round_path(
            painter,
            &path,
            1.75,
            style.line.alpha((if d { 0.72 } else { 0.68 }) * intensity),
        );
    } else {
        stroke_round_path(
            painter,
            &path,
            if d { 7.5 } else { 6.2 },
            style.halo.alpha((if d { 0.22 } else { 0.14 }) * intensity),
        );
        stroke_round_path(
            painter,
            &path,
            2.2,
            style.line.alpha((if d { 0.88 } else { 0.84 }) * intensity),
        );
        stroke_round_path(
            painter,
            &path,
            0.95,
            style.core.alpha((if d { 0.78 } else { 0.50 }) * intensity),
        );
    }
}

pub fn paint_signal_pulse(
    painter: &mut Painter<'_>,
    curve: CubicBezier,
    head_t: f32,
    direction: FlowDirection,
    style: SignalChannelStyle,
) {
    let dark = style.dark;
    let head_t = head_t.clamp(0.0, 1.0);
    let tail_t = match direction {
        FlowDirection::Forward => (head_t - 0.34).max(0.0),
        FlowDirection::Reverse => (head_t + 0.34).min(1.0),
    };
    const STEPS: usize = 12;
    let samples: [Vec2; STEPS + 1] = std::array::from_fn(|i| {
        curve.point_at(tail_t + (head_t - tail_t) * (i as f32 / STEPS as f32))
    });
    for i in 0..STEPS {
        let frac = (i + 1) as f32 / STEPS as f32;
        let eased = frac * frac;
        let (p0, p1) = (
            (samples[i].x, samples[i].y),
            (samples[i + 1].x, samples[i + 1].y),
        );
        painter.line(
            p0,
            p1,
            (2.4 + 5.6 * eased) * if dark { 1.0 } else { 0.86 },
            style
                .halo
                .alpha((if dark { 0.28 } else { 0.18 }) * (0.08 + 0.92 * eased)),
        );
        painter.line(
            p0,
            p1,
            1.2 + 2.0 * eased,
            style
                .line
                .alpha((if dark { 0.92 } else { 0.88 }) * (0.12 + 0.88 * eased)),
        );
    }
    let head = curve.point_at(head_t);
    let clear = Color::hex(0).alpha(0.0);
    paint_radial_glow(
        painter,
        head,
        if dark { 11.0 } else { 9.5 },
        style.halo.alpha(if dark { 0.34 } else { 0.24 }),
    );
    paint_disc(painter, head, 4.2, style.line, 0.0, clear);
    paint_disc(
        painter,
        head,
        2.0,
        style.core.alpha(if dark { 0.95 } else { 0.90 }),
        0.0,
        clear,
    );
}

pub fn paint_bezier_stroke(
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

fn build_arc_path(
    center: Vec2,
    radius: f32,
    start_rad: f32,
    sweep_rad: f32,
    segs: usize,
    close: bool,
) -> Path {
    let mut path = Path::new();
    for i in 0..=segs {
        let a = start_rad + sweep_rad * (i as f32 / segs as f32);
        let (x, y) = (center.x + radius * a.cos(), center.y + radius * a.sin());
        if i == 0 {
            path.move_to(x, y);
        } else {
            path.line_to(x, y);
        }
    }
    if close {
        path.close();
    }
    path
}

pub fn paint_arc_stroke(
    painter: &mut Painter<'_>,
    center: Vec2,
    radius: f32,
    start_rad: f32,
    sweep_rad: f32,
    width: f32,
    color: Color,
) {
    if radius <= 0.5 || width <= 0.1 || sweep_rad.abs() <= 0.01 || color.a <= 0.003 {
        return;
    }
    let segs = ((radius * sweep_rad.abs() * 0.6) as usize).clamp(16, 64);
    let path = build_arc_path(center, radius, start_rad, sweep_rad, segs, false);
    stroke_round_path(painter, &path, width, color);
}

pub fn paint_circle_stroke(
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
    let segs = ((radius * 1.1) as usize).clamp(24, 96);
    let path = build_arc_path(center, radius, 0.0, TAU, segs, true);
    painter.stroke_path(
        &path,
        StrokeStyle::new(width).cap(LineCap::Round).dash(arr, 0.0),
        color,
    );
}

pub fn paint_rounded_pill(
    painter: &mut Painter<'_>,
    bounds: (f32, f32, f32, f32),
    radius: f32,
    fill_color: Color,
    border_width: f32,
    border_color: Color,
    dash: Option<&[f32]>,
) {
    let (l, t, r, b) = bounds;
    let (w, h) = ((r - l).max(0.0), (b - t).max(0.0));
    if w <= 1.0 || h <= 1.0 {
        return;
    }
    let rad = radius.min(w * 0.5).min(h * 0.5);
    if fill_color.a > 0.002 {
        painter.rounded(Rect::new(l, t, w, h), rad, fill_color);
    }
    if border_width > 0.1 && border_color.a > 0.002 {
        let inset = border_width * 0.5;
        let (xl, yt, xr, yb, ir) = (
            l + inset,
            t + inset,
            r - inset,
            b - inset,
            (rad - inset).max(0.5),
        );
        let k = ir * 0.552_284_8;
        let mut path = Path::new();
        path.move_to(xl + ir, yt);
        path.line_to(xr - ir, yt);
        path.cubic_to(xr - ir + k, yt, xr, yt + ir - k, xr, yt + ir);
        path.line_to(xr, yb - ir);
        path.cubic_to(xr, yb - ir + k, xr - ir + k, yb, xr - ir, yb);
        path.line_to(xl + ir, yb);
        path.cubic_to(xl + ir - k, yb, xl, yb - ir + k, xl, yb - ir);
        path.line_to(xl, yt + ir);
        path.cubic_to(xl, yt + ir - k, xl + ir - k, yt, xl + ir, yt);
        path.close();
        let mut style = StrokeStyle::new(border_width)
            .cap(LineCap::Round)
            .join(LineJoin::Round);
        if let Some(arr) = dash {
            style = style.dash(arr, 0.0);
        }
        painter.stroke_path(&path, style, border_color);
    }
}

pub fn paint_radial_glow(painter: &mut Painter<'_>, center: Vec2, radius: f32, color: Color) {
    if radius <= 0.5 || color.a <= 0.002 {
        return;
    }
    let d = radius * 2.0;
    let stops = [
        ColorStop::new(color, 0.0),
        ColorStop::new(color.alpha(color.a * 0.42), 0.5),
        ColorStop::new(color.alpha(0.0), 1.0),
    ];
    painter.fill_gradient(
        Rect::new(center.x - radius, center.y - radius, d, d),
        radius,
        GradientShape::Radial,
        &stops,
    );
}

pub fn paint_disc(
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
    if fill_color.a > 0.002 {
        painter.rounded(
            Rect::new(
                center.x - radius,
                center.y - radius,
                radius * 2.0,
                radius * 2.0,
            ),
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

enum SymOp {
    M(f32, f32),
    L(f32, f32),
    C(f32, f32, f32, f32, f32, f32),
}

pub fn paint_zenpie_symbol(painter: &mut Painter<'_>, center: Vec2, height_px: f32, dark: bool) {
    use SymOp::{C, L, M};
    let scale = height_px / 246.05;
    let ox = center.x - 113.0 * scale;
    let oy = center.y - 123.025 * scale;
    let pt = |x: f32, y: f32| ((x - 15.0) * scale + ox, (y - 5.35) * scale + oy);
    let (light_facet, dark_facet) = if dark {
        (c(0xE2E8F0), c(0x94A3B8))
    } else {
        (c(0x64748B), c(0x1E293B))
    };
    let facets: &[(&[SymOp], Color)] = &[
        (
            &[
                M(169.67, 113.79),
                L(34.36, 66.67),
                C(33.1, 66.23, 32.99, 64.5, 34.18, 63.91),
                L(114.0, 23.99),
                C(120.94, 20.52, 129.09, 20.47, 136.07, 23.85),
                L(214.84, 61.98),
                C(216.93, 62.99, 218.71, 64.24, 220.17, 65.7),
            ],
            light_facet,
        ),
        (
            &[
                M(220.17, 65.7),
                C(223.35, 68.9, 225.0, 73.12, 225.0, 78.18),
                L(225.0, 156.67),
                C(225.0, 166.8, 218.57, 171.65, 211.75, 169.19),
                L(142.05, 144.1),
                C(140.65, 143.59, 140.27, 141.79, 141.35, 140.77),
                L(169.67, 113.79),
            ],
            dark_facet,
        ),
        (
            &[
                M(89.75, 160.09),
                L(190.37, 197.51),
                C(191.97, 198.1, 192.13, 200.31, 190.64, 201.13),
                L(134.87, 231.92),
                C(127.2, 236.15, 118.0, 236.55, 109.99, 233.0),
                L(40.58, 202.24),
                C(37.51, 200.89, 35.12, 198.89, 33.5, 196.39),
            ],
            light_facet,
        ),
        (
            &[
                M(33.5, 196.39),
                C(31.86, 193.89, 31.0, 190.88, 31.0, 187.52),
                L(31.0, 147.27),
                C(31.0, 142.43, 33.51, 138.62, 37.95, 136.71),
                L(97.65, 111.0),
                C(99.93, 110.01, 101.8, 109.84, 103.5, 110.26),
                L(113.57, 112.77),
                C(116.94, 113.61, 118.45, 117.54, 116.51, 120.42),
                L(89.75, 160.09),
            ],
            dark_facet,
        ),
    ];
    for &(ops, color) in facets {
        let mut path = Path::new();
        for op in ops {
            match *op {
                M(x, y) => {
                    let (px, py) = pt(x, y);
                    path.move_to(px, py);
                }
                L(x, y) => {
                    let (px, py) = pt(x, y);
                    path.line_to(px, py);
                }
                C(x1, y1, x2, y2, x, y) => {
                    let (a, b, e) = (pt(x1, y1), pt(x2, y2), pt(x, y));
                    path.cubic_to(a.0, a.1, b.0, b.1, e.0, e.1);
                }
            }
        }
        path.close();
        painter.fill_path(&path, FillRule::NonZero, color);
    }
}

pub fn truncate_to_width<'a>(
    painter: &Painter<'_>,
    font: Font,
    text: &'a str,
    max_width_px: f32,
) -> Cow<'a, str> {
    if text.is_empty() || max_width_px <= 4.0 {
        return Cow::Borrowed("");
    }
    if painter.measure(font, text) <= max_width_px {
        return Cow::Borrowed(text);
    }
    let ell_w = painter.measure(font, "…");
    if ell_w >= max_width_px {
        return Cow::Borrowed("");
    }
    let ends: Vec<usize> = text
        .char_indices()
        .skip(1)
        .map(|(i, _)| i)
        .chain(std::iter::once(text.len()))
        .collect();
    let (mut lo, mut hi) = (0usize, ends.len());
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        if painter.measure(font, &text[..ends[mid - 1]]) + ell_w <= max_width_px {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    if lo == 0 {
        return Cow::Borrowed("");
    }
    let mut out = String::with_capacity(ends[lo - 1] + 3);
    out.push_str(&text[..ends[lo - 1]]);
    out.push('…');
    Cow::Owned(out)
}

pub fn paint_canvas_label(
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
    painter.text(
        font,
        (x, anchor.y - style.size_px * 0.62),
        text,
        style.color,
    );
    width
}

pub fn paint_clamped_label(
    painter: &mut Painter<'_>,
    anchor: Vec2,
    text: &str,
    max_width_px: f32,
    style: CanvasLabelStyle,
) -> f32 {
    if text.is_empty() || style.color.a <= 0.005 || max_width_px <= 4.0 {
        return 0.0;
    }
    let clipped = truncate_to_width(painter, style.font(), text, max_width_px);
    if clipped.is_empty() {
        0.0
    } else {
        paint_canvas_label(painter, anchor, &clipped, style)
    }
}
