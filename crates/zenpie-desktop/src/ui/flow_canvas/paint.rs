//! Low-level GPUI vector painting primitives for neon conduits, discs, ZenPie emblem, and text labels.

use std::f32::consts::TAU;

use gpui_kit::*;

use super::engine::FlowDirection;
use super::{CubicBezier, Vec2};
use crate::tokens::Palette;
use crate::ui::components::c;

/// Bundled color & polarity style for a single neon conduit channel (`Outbound`, `Return`, or `Error`).
#[derive(Clone, Copy)]
pub(super) struct NeonChannelStyle {
    pub(super) bloom: Hsla,
    pub(super) tube: Hsla,
    pub(super) core: Hsla,
    pub(super) dark: bool,
}

/// Curated theme-aware neon-charging optical palette for both dark obsidian and light porcelain canvases.
#[derive(Clone, Copy)]
pub(super) struct NeonPalette {
    pub(super) outbound_bloom: Hsla,
    pub(super) outbound_tube: Hsla,
    pub(super) outbound_core: Hsla,
    pub(super) return_bloom: Hsla,
    pub(super) return_tube: Hsla,
    pub(super) return_core: Hsla,
    pub(super) error_bloom: Hsla,
    pub(super) error_tube: Hsla,
    pub(super) error_core: Hsla,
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

/// Typography and alignment descriptor for [`paint_canvas_label`].
pub(super) struct CanvasLabelStyle {
    pub(super) font_family: SharedString,
    pub(super) size_px: f32,
    pub(super) weight: FontWeight,
    pub(super) color: Hsla,
    pub(super) align: TextAlign,
    pub(super) tabular: bool,
}

/// Stroke a single smooth round-capped polyline onto `window`.
pub(super) fn paint_polyline_stroke(
    window: &mut Window,
    origin: Point<Pixels>,
    pts: &[Vec2],
    width: f32,
    color: Hsla,
) {
    if pts.len() < 2 || width <= 0.1 || color.a <= 0.003 {
        return;
    }
    let mut pb = PathBuilder::stroke(px(width)).with_style(PathStyle::Stroke(StrokeOptions {
        line_width: width,
        line_cap: LineCap::Round,
        line_join: LineJoin::Round,
        ..Default::default()
    }));
    pb.move_to(pts[0].to_gpui(origin));
    for pt in &pts[1..] {
        pb.line_to(pt.to_gpui(origin));
    }
    if let Ok(path) = pb.build() {
        window.paint_path(path, color);
    }
}

/// Paint a 3-layer neon-charging glass conduit along `range = (t_start, t_end)` of `curve`.
pub(super) fn paint_neon_charged_rail(
    window: &mut Window,
    origin: Point<Pixels>,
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
        window,
        origin,
        &pts,
        if dark { 11.5 } else { 9.5 },
        style
            .bloom
            .alpha((if dark { 0.20 } else { 0.14 }) * intensity),
    );
    paint_polyline_stroke(
        window,
        origin,
        &pts,
        if dark { 4.4 } else { 3.8 },
        style
            .tube
            .alpha((if dark { 0.56 } else { 0.44 }) * intensity),
    );
    paint_polyline_stroke(
        window,
        origin,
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
    window: &mut Window,
    origin: Point<Pixels>,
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
        let p0 = samples[i].to_gpui(origin);
        let p1 = samples[i + 1].to_gpui(origin);

        let bloom_w = (3.4 + 9.2 * eased) * if dark { 1.0 } else { 0.88 };
        let bloom_a = (if dark { 0.34 } else { 0.24 }) * (0.06 + 0.94 * eased);
        let mut pb =
            PathBuilder::stroke(px(bloom_w)).with_style(PathStyle::Stroke(StrokeOptions {
                line_width: bloom_w,
                line_cap: LineCap::Round,
                line_join: LineJoin::Round,
                ..Default::default()
            }));
        pb.move_to(p0);
        pb.line_to(p1);
        if let Ok(path) = pb.build() {
            window.paint_path(path, style.bloom.alpha(bloom_a));
        }

        let tube_w = 1.4 + 3.2 * eased;
        let tube_a = (if dark { 0.90 } else { 0.86 }) * (0.10 + 0.90 * eased);
        let mut pb2 =
            PathBuilder::stroke(px(tube_w)).with_style(PathStyle::Stroke(StrokeOptions {
                line_width: tube_w,
                line_cap: LineCap::Round,
                line_join: LineJoin::Round,
                ..Default::default()
            }));
        pb2.move_to(p0);
        pb2.line_to(p1);
        if let Ok(path) = pb2.build() {
            window.paint_path(path, style.tube.alpha(tube_a));
        }

        if frac > 0.30 {
            let lead = ((frac - 0.30) / 0.70).clamp(0.0, 1.0);
            let core_w = 0.85 + 1.55 * lead;
            let core_a = (if dark { 0.96 } else { 0.82 }) * lead;
            let mut pb3 =
                PathBuilder::stroke(px(core_w)).with_style(PathStyle::Stroke(StrokeOptions {
                    line_width: core_w,
                    line_cap: LineCap::Round,
                    line_join: LineJoin::Round,
                    ..Default::default()
                }));
            pb3.move_to(p0);
            pb3.line_to(p1);
            if let Ok(path) = pb3.build() {
                window.paint_path(path, style.core.alpha(core_a));
            }
        }
    }

    let sign = match direction {
        FlowDirection::Forward => -1.0_f32,
        FlowDirection::Reverse => 1.0_f32,
    };
    for (idx, lag) in [0.11_f32, 0.22, 0.33].into_iter().enumerate() {
        let bt = head_t + sign * lag;
        if bt > 0.015 && bt < 0.985 {
            let fade = 1.0 - (idx as f32) * 0.26;
            let bpt = curve.point_at(bt);
            paint_disc(
                window,
                origin,
                bpt,
                4.8 * fade,
                style.bloom.alpha((if dark { 0.34 } else { 0.24 }) * fade),
                0.0,
                transparent_black(),
            );
            paint_disc(
                window,
                origin,
                bpt,
                1.85 * fade,
                style.core.alpha(0.92 * fade),
                0.0,
                transparent_black(),
            );
        }
    }

    let head = curve.point_at(head_t);
    paint_disc(
        window,
        origin,
        head,
        if dark { 14.0 } else { 12.0 },
        style.bloom.alpha(if dark { 0.22 } else { 0.18 }),
        0.0,
        transparent_black(),
    );
    paint_disc(
        window,
        origin,
        head,
        7.2,
        style.tube.alpha(if dark { 0.56 } else { 0.44 }),
        0.0,
        transparent_black(),
    );
    paint_circle_stroke(
        window,
        origin,
        head,
        5.0,
        1.0,
        style.core.alpha(if dark { 0.60 } else { 0.50 }),
        None,
    );
    paint_disc(
        window,
        origin,
        head,
        3.1,
        if dark { style.core } else { style.tube },
        0.0,
        transparent_black(),
    );
    if !dark {
        paint_disc(
            window,
            origin,
            head,
            1.65,
            style.core,
            0.0,
            transparent_black(),
        );
    }
}

/// Stroke a single cubic Bezier curve onto `window`.
pub(super) fn paint_bezier_stroke(
    window: &mut Window,
    origin: Point<Pixels>,
    curve: CubicBezier,
    width: f32,
    color: Hsla,
    dash: Option<&[Pixels]>,
) {
    let mut pb = PathBuilder::stroke(px(width)).with_style(PathStyle::Stroke(StrokeOptions {
        line_width: width,
        line_cap: LineCap::Round,
        line_join: LineJoin::Round,
        ..Default::default()
    }));
    if let Some(arr) = dash {
        pb = pb.dash_array(arr);
    }
    pb.move_to(curve.p0.to_gpui(origin));
    pb.cubic_bezier_to(
        curve.p3.to_gpui(origin),
        curve.p1.to_gpui(origin),
        curve.p2.to_gpui(origin),
    );
    if let Ok(path) = pb.build() {
        window.paint_path(path, color);
    }
}

/// Paint a crisp stroked circle using a closed smooth polygon approximation.
pub(super) fn paint_circle_stroke(
    window: &mut Window,
    origin: Point<Pixels>,
    center: Vec2,
    radius: f32,
    width: f32,
    color: Hsla,
    dash: Option<&[Pixels]>,
) {
    if radius <= 0.5 || color.a <= 0.002 {
        return;
    }
    let segments = ((radius * 1.1) as usize).clamp(24, 96);
    let mut pb = PathBuilder::stroke(px(width));
    if let Some(arr) = dash {
        pb = pb.dash_array(arr);
    }
    for i in 0..=segments {
        let a = (i as f32 / segments as f32) * TAU;
        let pt =
            Vec2::new(center.x + radius * a.cos(), center.y + radius * a.sin()).to_gpui(origin);
        if i == 0 {
            pb.move_to(pt);
        } else {
            pb.line_to(pt);
        }
    }
    pb.close();
    if let Ok(path) = pb.build() {
        window.paint_path(path, color);
    }
}

/// Paint a crisp filled disc (optionally with an outline ring) via `paint_quad`.
pub(super) fn paint_disc(
    window: &mut Window,
    origin: Point<Pixels>,
    center: Vec2,
    radius: f32,
    fill_color: Hsla,
    border_width: f32,
    border_color: Hsla,
) {
    if radius <= 0.25 {
        return;
    }
    let d = radius * 2.0;
    let b = Bounds::new(
        point(
            origin.x + px(center.x - radius),
            origin.y + px(center.y - radius),
        ),
        gpui_kit::size(px(d), px(d)),
    );
    window.paint_quad(quad(
        b,
        Corners::all(px(radius)),
        fill_color,
        Edges::all(px(border_width)),
        border_color,
        BorderStyle::Solid,
    ));
}

/// Paint the official 4-piece ZenPie geometric emblem (ADR-0008, `assets/brand/svg/symbol/`).
pub(super) fn paint_zenpie_symbol(
    window: &mut Window,
    origin: Point<Pixels>,
    center: Vec2,
    height_px: f32,
    dark: bool,
) {
    const VB_W: f32 = 226.0;
    const VB_H: f32 = 246.05;
    let scale = height_px / VB_H;
    let ox = center.x - (VB_W * 0.5) * scale;
    let oy = center.y - (VB_H * 0.5) * scale;

    let pt = |raw_x: f32, raw_y: f32| -> Point<Pixels> {
        let vx = (raw_x - 15.0) * scale + ox;
        let vy = (raw_y - 5.35) * scale + oy;
        point(origin.x + px(vx), origin.y + px(vy))
    };

    let (light_facet, dark_facet) = if dark {
        (c(0xDCE2EE), c(0x8B93A4))
    } else {
        (c(0x636975), c(0x272C36))
    };

    // Facet 1: Top ribbon
    {
        let mut pb = PathBuilder::fill();
        pb.move_to(pt(169.67, 113.79));
        pb.line_to(pt(34.36, 66.67));
        pb.cubic_bezier_to(pt(34.18, 63.91), pt(33.1, 66.23), pt(32.99, 64.5));
        pb.line_to(pt(114.0, 23.99));
        pb.cubic_bezier_to(pt(136.07, 23.85), pt(120.94, 20.52), pt(129.09, 20.47));
        pb.line_to(pt(214.84, 61.98));
        pb.cubic_bezier_to(pt(220.17, 65.7), pt(216.93, 62.99), pt(218.71, 64.24));
        pb.close();
        if let Ok(path) = pb.build() {
            window.paint_path(path, light_facet);
        }
    }

    // Facet 2: Right wing
    {
        let mut pb = PathBuilder::fill();
        pb.move_to(pt(220.17, 65.7));
        pb.cubic_bezier_to(pt(225.0, 78.18), pt(223.35, 68.9), pt(225.0, 73.12));
        pb.line_to(pt(225.0, 156.67));
        pb.cubic_bezier_to(pt(211.75, 169.19), pt(225.0, 166.8), pt(218.57, 171.65));
        pb.line_to(pt(142.05, 144.1));
        pb.cubic_bezier_to(pt(141.35, 140.77), pt(140.65, 143.59), pt(140.27, 141.79));
        pb.line_to(pt(169.67, 113.79));
        pb.close();
        if let Ok(path) = pb.build() {
            window.paint_path(path, dark_facet);
        }
    }

    // Facet 3: Bottom ribbon
    {
        let mut pb = PathBuilder::fill();
        pb.move_to(pt(89.75, 160.09));
        pb.line_to(pt(190.37, 197.51));
        pb.cubic_bezier_to(pt(190.64, 201.13), pt(191.97, 198.1), pt(192.13, 200.31));
        pb.line_to(pt(134.87, 231.92));
        pb.cubic_bezier_to(pt(109.99, 233.0), pt(127.2, 236.15), pt(118.0, 236.55));
        pb.line_to(pt(40.58, 202.24));
        pb.cubic_bezier_to(pt(33.5, 196.39), pt(37.51, 200.89), pt(35.12, 198.89));
        pb.close();
        if let Ok(path) = pb.build() {
            window.paint_path(path, light_facet);
        }
    }

    // Facet 4: Left wing
    {
        let mut pb = PathBuilder::fill();
        pb.move_to(pt(33.5, 196.39));
        pb.cubic_bezier_to(pt(31.0, 187.52), pt(31.86, 193.89), pt(31.0, 190.88));
        pb.line_to(pt(31.0, 147.27));
        pb.cubic_bezier_to(pt(37.95, 136.71), pt(31.0, 142.43), pt(33.51, 138.62));
        pb.line_to(pt(97.65, 111.0));
        pb.cubic_bezier_to(pt(103.5, 110.26), pt(99.93, 110.01), pt(101.8, 109.84));
        pb.line_to(pt(113.57, 112.77));
        pb.cubic_bezier_to(pt(116.51, 120.42), pt(116.94, 113.61), pt(118.45, 117.54));
        pb.line_to(pt(89.75, 160.09));
        pb.close();
        if let Ok(path) = pb.build() {
            window.paint_path(path, dark_facet);
        }
    }
}

/// Paint a crisp single-line canvas text label aligned left, center, or right relative to `anchor`.
pub(super) fn paint_canvas_label(
    window: &mut Window,
    cx: &mut App,
    origin: Point<Pixels>,
    anchor: Vec2,
    text_str: impl Into<SharedString>,
    style: CanvasLabelStyle,
) -> Pixels {
    let text: SharedString = text_str.into();
    if text.is_empty() || style.color.a <= 0.005 {
        return px(0.0);
    }
    let font = Font {
        family: style.font_family,
        features: if style.tabular {
            FontFeatures(std::sync::Arc::new(vec![("tnum".to_string(), 1)]))
        } else {
            FontFeatures::default()
        },
        fallbacks: None,
        weight: style.weight,
        style: FontStyle::Normal,
    };
    let run = TextRun {
        len: text.len(),
        font,
        color: style.color,
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let line_height = px(style.size_px * 1.25);
    let shaped = window
        .text_system()
        .shape_line(text, px(style.size_px), &[run], None);
    let width = shaped.width;
    let x_offset = match style.align {
        TextAlign::Left => px(0.0),
        TextAlign::Center => -width * 0.5,
        TextAlign::Right => -width,
    };
    let pos = point(
        origin.x + px(anchor.x) + x_offset,
        origin.y + px(anchor.y) - line_height * 0.5,
    );
    let _ = shaped.paint(pos, line_height, TextAlign::Left, None, window, cx);
    width
}
