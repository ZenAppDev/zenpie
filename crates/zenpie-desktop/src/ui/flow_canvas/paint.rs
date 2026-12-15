//! Low-level CPUI `Painter` vector primitives for ZenPie's modern signal topology canvas:
//! restrained semantic channel palette, crisp rounded pill cards, 10-second retention progress bars,
//! sleek signal conduits, architectural hub arc, official 4-facet ZenPie emblem, and width-safe text.

use std::borrow::Cow;
use std::f32::consts::TAU;

use cpui::{
    Color, ColorStop, FillRule, Font, FontWeight, GradientShape, LineCap, LineJoin, Painter, Path,
    Rect, StrokeStyle,
};

use super::engine::FlowDirection;
use super::{CubicBezier, Vec2};
use crate::tokens::Palette;
use crate::ui::components::c;

/// Bundled color & polarity style for a single signal channel (`Outbound`, `Return`, or `Error`).
#[derive(Clone, Copy)]
pub(super) struct SignalChannelStyle {
    pub(super) halo: Color,
    pub(super) line: Color,
    pub(super) core: Color,
    pub(super) dark: bool,
}

/// Curated Material 3 / Graphite harmonious signal palette for both dark and light themes.
#[derive(Clone, Copy)]
pub(super) struct SignalPalette {
    pub(super) outbound_halo: Color,
    pub(super) outbound_line: Color,
    pub(super) outbound_core: Color,
    pub(super) thinking_halo: Color,
    pub(super) thinking_line: Color,
    pub(super) thinking_core: Color,
    pub(super) tool_halo: Color,
    pub(super) tool_line: Color,
    pub(super) tool_core: Color,
    pub(super) return_halo: Color,
    pub(super) return_line: Color,
    pub(super) return_core: Color,
    pub(super) error_halo: Color,
    pub(super) error_line: Color,
    dark: bool,
}

impl SignalPalette {
    pub(super) fn for_theme(p: Palette) -> Self {
        let dark = p.is_dark();
        if dark {
            Self {
                outbound_halo: c(0x3B82F6),
                outbound_line: c(0x60A5FA),
                outbound_core: c(0xEFF6FF),
                thinking_halo: c(0x8B5CF6),
                thinking_line: c(0xA78BFA),
                thinking_core: c(0xF5F3FF),
                tool_halo: c(0xF59E0B),
                tool_line: c(0xFBBF24),
                tool_core: c(0xFFFBEB),
                return_halo: c(0x10B981),
                return_line: c(0x34D399),
                return_core: c(0xECFDF5),
                error_halo: c(0xF43F5E),
                error_line: c(p.error),
                dark,
            }
        } else {
            Self {
                outbound_halo: c(0x3B82F6),
                outbound_line: c(0x2563EB),
                outbound_core: c(0xFFFFFF),
                thinking_halo: c(0x7C3AED),
                thinking_line: c(0x6D28D9),
                thinking_core: c(0xFFFFFF),
                tool_halo: c(0xD97706),
                tool_line: c(0xB45309),
                tool_core: c(0xFFFFFF),
                return_halo: c(0x10B981),
                return_line: c(0x059669),
                return_core: c(0xFFFFFF),
                error_halo: c(0xFB7185),
                error_line: c(p.error),
                dark,
            }
        }
    }

    pub(super) fn outbound(&self) -> SignalChannelStyle {
        SignalChannelStyle {
            halo: self.outbound_halo,
            line: self.outbound_line,
            core: self.outbound_core,
            dark: self.dark,
        }
    }

    pub(super) fn thinking(&self) -> SignalChannelStyle {
        SignalChannelStyle {
            halo: self.thinking_halo,
            line: self.thinking_line,
            core: self.thinking_core,
            dark: self.dark,
        }
    }

    pub(super) fn tool_calling(&self) -> SignalChannelStyle {
        SignalChannelStyle {
            halo: self.tool_halo,
            line: self.tool_line,
            core: self.tool_core,
            dark: self.dark,
        }
    }

    pub(super) fn returning(&self) -> SignalChannelStyle {
        SignalChannelStyle {
            halo: self.return_halo,
            line: self.return_line,
            core: self.return_core,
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
    pub(super) fn font(self) -> Font {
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

/// Stroke an already-built `Path` with round caps and joins when visible.
fn stroke_round_path(painter: &mut Painter<'_>, path: &Path, width: f32, color: Color) {
    if width <= 0.1 || color.a <= 0.003 {
        return;
    }
    let style = StrokeStyle::new(width)
        .cap(LineCap::Round)
        .join(LineJoin::Round);
    painter.stroke_path(path, style, color);
}

/// Paint a restrained, high-clarity signal rail along `range = (t_start, t_end)` of `curve`.
///
/// Active transits glow slightly richer than 10-second retained rails so users immediately
/// distinguish live movement from recently completed held flows.
pub(super) fn paint_signal_rail(
    painter: &mut Painter<'_>,
    curve: CubicBezier,
    range: (f32, f32),
    intensity: f32,
    is_retained: bool,
    style: SignalChannelStyle,
) {
    let a = range.0.clamp(0.0, 1.0);
    let b = range.1.clamp(0.0, 1.0);
    if (b - a).abs() < 0.008 || intensity <= 0.01 {
        return;
    }
    let (lo, hi) = if a <= b { (a, b) } else { (b, a) };

    // Build a single Path and reuse it across halo / line / core strokes.
    // Full-span rails use an exact cubic Bezier with zero Vec allocation.
    let mut path = Path::new();
    if lo == 0.0 && hi == 1.0 {
        path.move_to(curve.p0.x, curve.p0.y).cubic_to(
            curve.p1.x, curve.p1.y, curve.p2.x, curve.p2.y, curve.p3.x, curve.p3.y,
        );
    } else {
        let steps = (((hi - lo) * 28.0).ceil() as usize).clamp(8, 28);
        let pts = curve.sample_range(lo, hi, steps);
        if pts.len() < 2 {
            return;
        }
        path.move_to(pts[0].x, pts[0].y);
        for pt in &pts[1..] {
            path.line_to(pt.x, pt.y);
        }
    }
    let dark = style.dark;

    if is_retained {
        stroke_round_path(
            painter,
            &path,
            if dark { 5.2 } else { 4.4 },
            style
                .halo
                .alpha((if dark { 0.14 } else { 0.10 }) * intensity),
        );
        stroke_round_path(
            painter,
            &path,
            1.75,
            style
                .line
                .alpha((if dark { 0.72 } else { 0.68 }) * intensity),
        );
    } else {
        stroke_round_path(
            painter,
            &path,
            if dark { 7.5 } else { 6.2 },
            style
                .halo
                .alpha((if dark { 0.22 } else { 0.14 }) * intensity),
        );
        stroke_round_path(
            painter,
            &path,
            2.2,
            style
                .line
                .alpha((if dark { 0.88 } else { 0.84 }) * intensity),
        );
        stroke_round_path(
            painter,
            &path,
            0.95,
            style
                .core
                .alpha((if dark { 0.78 } else { 0.50 }) * intensity),
        );
    }
}

/// Paint a sleek directional signal pulse (tapered luminous comet + clean head droplet).
pub(super) fn paint_signal_pulse(
    painter: &mut Painter<'_>,
    curve: CubicBezier,
    head_t: f32,
    direction: FlowDirection,
    style: SignalChannelStyle,
) {
    let dark = style.dark;
    let head_t = head_t.clamp(0.0, 1.0);
    let tail_span = 0.34_f32;
    let tail_t = match direction {
        FlowDirection::Forward => (head_t - tail_span).max(0.0),
        FlowDirection::Reverse => (head_t + tail_span).min(1.0),
    };

    const STEPS: usize = 12;
    let mut samples = [Vec2::default(); STEPS + 1];
    for (i, slot) in samples.iter_mut().enumerate() {
        let frac = i as f32 / STEPS as f32;
        let t = tail_t + (head_t - tail_t) * frac;
        *slot = curve.point_at(t);
    }

    for i in 0..STEPS {
        let frac = (i + 1) as f32 / STEPS as f32;
        let eased = frac * frac;
        let p0 = (samples[i].x, samples[i].y);
        let p1 = (samples[i + 1].x, samples[i + 1].y);

        let halo_w = (2.4 + 5.6 * eased) * if dark { 1.0 } else { 0.86 };
        let halo_a = (if dark { 0.28 } else { 0.18 }) * (0.08 + 0.92 * eased);
        painter.line(p0, p1, halo_w, style.halo.alpha(halo_a));

        let line_w = 1.2 + 2.0 * eased;
        let line_a = (if dark { 0.92 } else { 0.88 }) * (0.12 + 0.88 * eased);
        painter.line(p0, p1, line_w, style.line.alpha(line_a));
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

/// Stroke a partial circular arc around `center` (used for the minimalist active hub orbital ring).
pub(super) fn paint_arc_stroke(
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
    let mut path = Path::new();
    for i in 0..=segs {
        let a = start_rad + sweep_rad * (i as f32 / segs as f32);
        let x = center.x + radius * a.cos();
        let y = center.y + radius * a.sin();
        if i == 0 {
            path.move_to(x, y);
        } else {
            path.line_to(x, y);
        }
    }
    let style = StrokeStyle::new(width)
        .cap(LineCap::Round)
        .join(LineJoin::Round);
    painter.stroke_path(&path, style, color);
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

/// Paint a rounded rectangle pill card with fill and optional crisp solid or dashed border.
pub(super) fn paint_rounded_pill(
    painter: &mut Painter<'_>,
    bounds: (f32, f32, f32, f32),
    radius: f32,
    fill_color: Color,
    border_width: f32,
    border_color: Color,
    dash: Option<&[f32]>,
) {
    let (l, t, r, b) = bounds;
    let w = (r - l).max(0.0);
    let h = (b - t).max(0.0);
    if w <= 1.0 || h <= 1.0 {
        return;
    }
    let rad = radius.min(w * 0.5).min(h * 0.5);
    if fill_color.a > 0.002 {
        painter.rounded(Rect::new(l, t, w, h), rad, fill_color);
    }
    if border_width > 0.1 && border_color.a > 0.002 {
        let inset = border_width * 0.5;
        let xl = l + inset;
        let yt = t + inset;
        let xr = r - inset;
        let yb = b - inset;
        let ir = (rad - inset).max(0.5);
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
        ColorStop::new(color.alpha(color.a * 0.42), 0.5),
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
        (c(0xE2E8F0), c(0x94A3B8))
    } else {
        (c(0x64748B), c(0x1E293B))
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

/// Measure and truncate `text` with `…` so it strictly fits within `max_width_px`.
/// Returns `Cow::Borrowed` with zero allocation when `text` already fits.
pub(super) fn truncate_to_width<'a>(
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
    let ellipsis = "…";
    let ell_w = painter.measure(font, ellipsis);
    if ell_w >= max_width_px {
        return Cow::Borrowed("");
    }
    let ends: Vec<usize> = text
        .char_indices()
        .skip(1)
        .map(|(idx, _)| idx)
        .chain(std::iter::once(text.len()))
        .collect();
    let mut lo = 0usize;
    let mut hi = ends.len();
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        let prefix = &text[..ends[mid - 1]];
        if painter.measure(font, prefix) + ell_w <= max_width_px {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    if lo == 0 {
        return Cow::Borrowed("");
    }
    let byte_end = ends[lo - 1];
    let mut out = String::with_capacity(byte_end + ellipsis.len());
    out.push_str(&text[..byte_end]);
    out.push('…');
    Cow::Owned(out)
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

/// Paint a width-clamped single-line canvas label guaranteed not to clip outside `max_width_px`.
pub(super) fn paint_clamped_label(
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
        return 0.0;
    }
    paint_canvas_label(painter, anchor, &clipped, style)
}
