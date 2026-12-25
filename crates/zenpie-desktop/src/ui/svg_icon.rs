pub mod path;

use self::path::{PathData, PathSeg, parse_path_d, parse_points_list};
use super::components::c;
use cpui::{
    Color, ColorStop, FillRule, GradientShape, LineCap, LineJoin, Path, Rect, StrokeStyle, Ui,
};
use cpui_icons::IconName;
use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::{Arc, OnceLock, RwLock};
pub use zenpie_x::crypto::hex_nibble;
use zenpie_x::icon::validate_icon_svg;

pub const SVG_CACHE_CAPACITY: usize = 256;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Affine2D {
    pub a: f32,
    pub b: f32,
    pub c: f32,
    pub d: f32,
    pub e: f32,
    pub f: f32,
}

impl std::ops::Mul for Affine2D {
    type Output = Self;
    fn mul(self, r: Self) -> Self {
        Self {
            a: self.a * r.a + self.c * r.b,
            b: self.b * r.a + self.d * r.b,
            c: self.a * r.c + self.c * r.d,
            d: self.b * r.c + self.d * r.d,
            e: self.a * r.e + self.c * r.f + self.e,
            f: self.b * r.e + self.d * r.f + self.f,
        }
    }
}

impl Affine2D {
    pub const IDENTITY: Self = Self {
        a: 1.0,
        b: 0.0,
        c: 0.0,
        d: 1.0,
        e: 0.0,
        f: 0.0,
    };
    pub fn translate(tx: f32, ty: f32) -> Self {
        Self {
            e: tx,
            f: ty,
            ..Self::IDENTITY
        }
    }
    pub fn scale(sx: f32, sy: f32) -> Self {
        Self {
            a: sx,
            d: sy,
            ..Self::IDENTITY
        }
    }
    pub fn rotate_deg(deg: f32) -> Self {
        let (s, c) = deg.to_radians().sin_cos();
        Self {
            a: c,
            b: s,
            c: -s,
            d: c,
            e: 0.0,
            f: 0.0,
        }
    }
    pub fn skew_x_deg(deg: f32) -> Self {
        Self {
            c: deg.to_radians().tan(),
            ..Self::IDENTITY
        }
    }
    pub fn skew_y_deg(deg: f32) -> Self {
        Self {
            b: deg.to_radians().tan(),
            ..Self::IDENTITY
        }
    }
    pub fn map_point(self, x: f32, y: f32) -> (f32, f32) {
        (
            self.a * x + self.c * y + self.e,
            self.b * x + self.d * y + self.f,
        )
    }
    pub fn avg_scale(self) -> f32 {
        (0.5 * (self.a * self.a + self.b * self.b + self.c * self.c + self.d * self.d))
            .max(0.0)
            .sqrt()
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SvgPaint {
    None,
    CurrentColor,
    Fixed(Color),
    Gradient(usize),
}

#[derive(Debug, Clone, PartialEq)]
pub struct SvgGradient {
    pub shape: GradientShape,
    pub stops: Vec<ColorStop>,
}

#[derive(Debug, Clone, Copy)]
pub struct SvgStyle {
    pub fill: SvgPaint,
    pub fill_opacity: f32,
    pub fill_rule: FillRule,
    pub stroke: SvgPaint,
    pub stroke_opacity: f32,
    pub stroke_width: f32,
    pub stroke_linecap: LineCap,
    pub stroke_linejoin: LineJoin,
    pub opacity: f32,
    pub transform: Affine2D,
}

impl Default for SvgStyle {
    fn default() -> Self {
        Self {
            fill: SvgPaint::CurrentColor,
            fill_opacity: 1.0,
            fill_rule: FillRule::NonZero,
            stroke: SvgPaint::None,
            stroke_opacity: 1.0,
            stroke_width: 1.0,
            stroke_linecap: LineCap::Butt,
            stroke_linejoin: LineJoin::Miter,
            opacity: 1.0,
            transform: Affine2D::IDENTITY,
        }
    }
}

#[derive(Debug, Clone)]
pub struct SvgShape {
    pub path: PathData,
    pub style: SvgStyle,
}

#[derive(Debug, Clone)]
pub struct ParsedSvgIcon {
    pub view_box: (f32, f32, f32, f32),
    pub shapes: Vec<SvgShape>,
    pub gradients: Vec<SvgGradient>,
}

impl ParsedSvgIcon {
    pub fn paint_into(
        &self,
        painter: &mut cpui::Painter<'_>,
        target_size: f32,
        current_color: Color,
    ) {
        let (pw, ph) = painter.size();
        let (w, h) = if pw > 0.0 && ph > 0.0 {
            (pw, ph)
        } else {
            (target_size, target_size)
        };
        self.paint_in_rect(painter, 0.0, 0.0, w, h, current_color);
    }

    pub fn paint_in_rect(
        &self,
        painter: &mut cpui::Painter<'_>,
        ox: f32,
        oy: f32,
        w: f32,
        h: f32,
        current_color: Color,
    ) {
        let (vx, vy, vw, vh) = self.view_box;
        if w <= 0.0 || h <= 0.0 || vw <= 0.0 || vh <= 0.0 {
            return;
        }
        let s = (w / vw).min(h / vh);
        let view_xf = Affine2D {
            a: s,
            b: 0.0,
            c: 0.0,
            d: s,
            e: ox + (w - vw * s) * 0.5 - vx * s,
            f: oy + (h - vh * s) * 0.5 - vy * s,
        };
        let mut path = Path::new();
        for shape in &self.shapes {
            let xf = view_xf * shape.style.transform;
            path.clear();
            let (mut min_x, mut min_y) = (f32::INFINITY, f32::INFINITY);
            let (mut max_x, mut max_y) = (f32::NEG_INFINITY, f32::NEG_INFINITY);
            let mut track_pt = |x: f32, y: f32| {
                min_x = min_x.min(x);
                min_y = min_y.min(y);
                max_x = max_x.max(x);
                max_y = max_y.max(y);
            };
            for &seg in &shape.path.segs {
                match seg {
                    PathSeg::MoveTo(x, y) => {
                        let (x, y) = xf.map_point(x, y);
                        track_pt(x, y);
                        path.move_to(x, y);
                    }
                    PathSeg::LineTo(x, y) => {
                        let (x, y) = xf.map_point(x, y);
                        track_pt(x, y);
                        path.line_to(x, y);
                    }
                    PathSeg::QuadTo(cx, cy, x, y) => {
                        let (cx, cy) = xf.map_point(cx, cy);
                        let (x, y) = xf.map_point(x, y);
                        track_pt(cx, cy);
                        track_pt(x, y);
                        path.quad_to(cx, cy, x, y);
                    }
                    PathSeg::CubicTo(a, b, c, d, x, y) => {
                        let (a, b) = xf.map_point(a, b);
                        let (c, d) = xf.map_point(c, d);
                        let (x, y) = xf.map_point(x, y);
                        track_pt(a, b);
                        track_pt(c, d);
                        track_pt(x, y);
                        path.cubic_to(a, b, c, d, x, y);
                    }
                    PathSeg::Close => {
                        path.close();
                    }
                }
            }
            if path.is_empty() {
                continue;
            }
            let alpha = shape.style.opacity.clamp(0.0, 1.0);
            let fill_alpha = alpha * shape.style.fill_opacity.clamp(0.0, 1.0);
            if fill_alpha > 0.001 {
                match shape.style.fill {
                    SvgPaint::Gradient(idx) => {
                        if let Some(grad) = self.gradients.get(idx)
                            && !grad.stops.is_empty()
                        {
                            let area = if min_x.is_finite() {
                                Rect::new(
                                    min_x,
                                    min_y,
                                    (max_x - min_x).max(1.0),
                                    (max_y - min_y).max(1.0),
                                )
                            } else {
                                Rect::new(ox, oy, w, h)
                            };
                            let grad_shape = transform_gradient_shape(grad.shape, xf);
                            if fill_alpha >= 0.999 {
                                painter.fill_path_gradient(
                                    &path,
                                    shape.style.fill_rule,
                                    grad_shape,
                                    &grad.stops,
                                    area,
                                );
                            } else {
                                let stops: Vec<ColorStop> = grad
                                    .stops
                                    .iter()
                                    .map(|st| {
                                        ColorStop::new(
                                            st.color.alpha(st.color.a * fill_alpha),
                                            st.at,
                                        )
                                    })
                                    .collect();
                                painter.fill_path_gradient(
                                    &path,
                                    shape.style.fill_rule,
                                    grad_shape,
                                    &stops,
                                    area,
                                );
                            }
                        }
                    }
                    paint => {
                        if let Some(col) = resolve_paint(paint, current_color, fill_alpha) {
                            painter.fill_path(&path, shape.style.fill_rule, col);
                        }
                    }
                }
            }
            if shape.style.stroke_width > 0.0 {
                let stroke_paint = match shape.style.stroke {
                    SvgPaint::Gradient(idx) => self
                        .gradients
                        .get(idx)
                        .and_then(|g| g.stops.first())
                        .map_or(SvgPaint::None, |s| SvgPaint::Fixed(s.color)),
                    other => other,
                };
                if let Some(col) = resolve_paint(
                    stroke_paint,
                    current_color,
                    alpha * shape.style.stroke_opacity.clamp(0.0, 1.0),
                ) {
                    let style =
                        StrokeStyle::new((shape.style.stroke_width * xf.avg_scale()).max(0.5))
                            .cap(shape.style.stroke_linecap)
                            .join(shape.style.stroke_linejoin);
                    painter.stroke_path(&path, style, col);
                }
            }
        }
    }
}

fn transform_gradient_shape(shape: GradientShape, xf: Affine2D) -> GradientShape {
    match shape {
        GradientShape::Linear(angle)
            if xf.b.abs() > 1e-4 || xf.c.abs() > 1e-4 || xf.a < 0.0 || xf.d < 0.0 =>
        {
            let (sin, cos) = angle.to_radians().sin_cos();
            let (ux, uy) = (sin, -cos);
            let (tx, ty) = (xf.a * ux + xf.c * uy, xf.b * ux + xf.d * uy);
            if tx.abs() <= 1e-6 && ty.abs() <= 1e-6 {
                shape
            } else {
                GradientShape::Linear(tx.atan2(-ty).to_degrees().rem_euclid(360.0))
            }
        }
        other => other,
    }
}

pub fn resolve_paint(paint: SvgPaint, current_color: Color, opacity: f32) -> Option<Color> {
    if opacity <= 0.001 {
        return None;
    }
    let col = match paint {
        SvgPaint::None | SvgPaint::Gradient(_) => return None,
        SvgPaint::CurrentColor => current_color,
        SvgPaint::Fixed(c) => c,
    };
    Some(if opacity >= 0.999 {
        col
    } else {
        col.alpha(col.a * opacity)
    })
}

pub fn parse_svg_icon(svg: &str) -> Option<Arc<ParsedSvgIcon>> {
    if svg.is_empty() {
        return None;
    }
    type Cache = RwLock<HashMap<(usize, u64), Option<Arc<ParsedSvgIcon>>>>;
    static CACHE: OnceLock<Cache> = OnceLock::new();
    let cache = CACHE.get_or_init(|| RwLock::new(HashMap::new()));
    let mut h = DefaultHasher::new();
    svg.hash(&mut h);
    let key = (svg.len(), h.finish());
    if let Ok(g) = cache.read()
        && let Some(v) = g.get(&key)
    {
        return v.clone();
    }
    let parsed = validate_icon_svg(svg)
        .ok()
        .and_then(|_| parse_svg_document(svg).map(Arc::new));
    if let Ok(mut g) = cache.write() {
        if g.len() >= SVG_CACHE_CAPACITY {
            let drop_keys: Vec<_> = g.keys().take(g.len() / 2).copied().collect();
            for k in drop_keys {
                g.remove(&k);
            }
        }
        g.insert(key, parsed.clone());
    }
    parsed
}

pub fn render_parsed_plugin_icon(
    ui: &mut Ui<'_>,
    parsed: Option<Arc<ParsedSvgIcon>>,
    fallback: IconName,
    icon_size: f32,
    color: u32,
) {
    let fg = c(color);
    if let Some(icon) = parsed {
        ui.canvas(icon_size, icon_size)
            .pointer_events_none()
            .paint(move |p| icon.paint_into(p, icon_size, fg));
    } else {
        ui.icon(fallback).size(icon_size).text_color(fg);
    }
}

pub fn render_svg_icon(ui: &mut Ui<'_>, svg: &str, icon_size: f32, color: u32) -> bool {
    let Some(parsed) = parse_svg_icon(svg) else {
        return false;
    };
    let fg = c(color);
    ui.canvas(icon_size, icon_size)
        .pointer_events_none()
        .paint(move |p| parsed.paint_into(p, icon_size, fg));
    true
}

pub fn render_plugin_icon(
    ui: &mut Ui<'_>,
    svg: Option<&str>,
    fallback: IconName,
    icon_size: f32,
    color: u32,
) {
    if let Some(raw) = svg
        && render_svg_icon(ui, raw, icon_size, color)
    {
        return;
    }
    ui.icon(fallback).size(icon_size).text_color(c(color));
}

pub fn plugin_icon_badge(
    ui: &mut Ui<'_>,
    p: &crate::tokens::Palette,
    svg: Option<&str>,
    fallback: IconName,
    icon_size: f32,
) {
    render_plugin_icon(ui, svg, fallback, icon_size, p.text_primary);
}

#[derive(Debug)]
pub enum XmlToken<'a> {
    Start {
        name: &'a str,
        attrs: Vec<(&'a str, &'a str)>,
        self_closing: bool,
    },
    End {
        name: &'a str,
    },
}

pub fn strip_ns(name: &str) -> &str {
    name.rsplit_once(':').map_or(name, |(_, local)| local)
}

pub fn tokenize_xml(input: &str) -> Vec<XmlToken<'_>> {
    let bytes = input.as_bytes();
    let len = bytes.len();
    let mut i = 0;
    let mut tokens = Vec::new();
    let skip_ws = |idx: &mut usize| {
        while *idx < len && bytes[*idx].is_ascii_whitespace() {
            *idx += 1;
        }
    };

    while let Some(rel) = input[i..].find('<') {
        i += rel;
        let skip_block = [
            ("<!--", "-->"),
            ("<?", "?>"),
            ("<![CDATA[", "]]>"),
            ("<!", ">"),
        ]
        .into_iter()
        .find(|(open, _)| input[i..].starts_with(open));
        if let Some((open, close)) = skip_block {
            match input[i + open.len()..].find(close) {
                Some(end) => {
                    i += open.len() + end + close.len();
                    continue;
                }
                None => break,
            }
        }
        i += 1;
        skip_ws(&mut i);
        if i >= len {
            break;
        }
        if bytes[i] == b'/' {
            i += 1;
            let start = i;
            while i < len && !bytes[i].is_ascii_whitespace() && bytes[i] != b'>' {
                i += 1;
            }
            let name = strip_ns(&input[start..i]);
            i = input[i..].find('>').map_or(len, |gt| i + gt + 1);
            if !name.is_empty() {
                tokens.push(XmlToken::End { name });
            }
            continue;
        }
        let start = i;
        while i < len && !bytes[i].is_ascii_whitespace() && !matches!(bytes[i], b'>' | b'/') {
            i += 1;
        }
        let name = strip_ns(&input[start..i]);
        let (mut attrs, mut self_closing) = (Vec::new(), false);
        loop {
            skip_ws(&mut i);
            if i >= len {
                break;
            }
            if bytes[i] == b'>' {
                i += 1;
                break;
            }
            if bytes[i] == b'/' && i + 1 < len && bytes[i + 1] == b'>' {
                self_closing = true;
                i += 2;
                break;
            }
            let a_start = i;
            while i < len
                && !bytes[i].is_ascii_whitespace()
                && !matches!(bytes[i], b'=' | b'>' | b'/')
            {
                i += 1;
            }
            let attr_name = &input[a_start..i];
            skip_ws(&mut i);
            if i < len && bytes[i] == b'=' {
                i += 1;
                skip_ws(&mut i);
                let val = if i < len && matches!(bytes[i], b'"' | b'\'') {
                    let q = bytes[i];
                    i += 1;
                    let vs = i;
                    while i < len && bytes[i] != q {
                        i += 1;
                    }
                    let v = &input[vs..i];
                    if i < len && bytes[i] == q {
                        i += 1;
                    }
                    v
                } else {
                    let vs = i;
                    while i < len && !bytes[i].is_ascii_whitespace() && bytes[i] != b'>' {
                        i += 1;
                    }
                    &input[vs..i]
                };
                if !attr_name.is_empty() {
                    attrs.push((attr_name, val));
                }
            } else if attr_name.is_empty() {
                i += 1;
            }
        }
        if !name.is_empty() {
            tokens.push(XmlToken::Start {
                name,
                attrs,
                self_closing,
            });
        }
    }
    tokens
}

fn document_view_box(tokens: &[XmlToken<'_>]) -> (f32, f32, f32, f32) {
    for tok in tokens {
        if let XmlToken::Start { name, attrs, .. } = tok
            && name.eq_ignore_ascii_case("svg")
        {
            let view_box = find_attr(attrs, "viewBox")
                .or_else(|| find_attr(attrs, "viewbox"))
                .and_then(parse_view_box);
            let svg_w = find_attr(attrs, "width").and_then(parse_length);
            let svg_h = find_attr(attrs, "height").and_then(parse_length);
            return view_box.unwrap_or((
                0.0,
                0.0,
                svg_w.filter(|&v| v > 0.0).unwrap_or(24.0),
                svg_h.filter(|&v| v > 0.0).unwrap_or(24.0),
            ));
        }
    }
    (0.0, 0.0, 24.0, 24.0)
}

fn collect_svg_gradients(
    tokens: &[XmlToken<'_>],
    (vw, vh): (f32, f32),
) -> (HashMap<String, Option<usize>>, Vec<SvgGradient>) {
    struct PendingGradient {
        id: String,
        shape: GradientShape,
        stops: Vec<(Option<Color>, f32, f32)>,
        last_offset: f32,
        has_explicit_color: bool,
    }

    let mut ids = HashMap::new();
    let mut gradients = Vec::new();
    let mut current: Option<PendingGradient> = None;

    for tok in tokens {
        match tok {
            XmlToken::Start {
                name,
                attrs,
                self_closing,
            } => {
                let tag = name.to_ascii_lowercase();
                if matches!(tag.as_str(), "lineargradient" | "radialgradient") {
                    if *self_closing {
                        continue;
                    }
                    let id = find_attr(attrs, "id")
                        .map(str::trim)
                        .unwrap_or_default()
                        .to_string();
                    let shape = if tag == "radialgradient" {
                        GradientShape::Radial
                    } else {
                        let user_space = find_attr(attrs, "gradientUnits")
                            .is_some_and(|u| u.trim().eq_ignore_ascii_case("userSpaceOnUse"));
                        let parse_coord = |key: &str, default_val: f32, axis_len: f32| -> f32 {
                            let Some(raw) = find_attr(attrs, key) else {
                                return default_val;
                            };
                            let t = raw.trim();
                            if let Some(pct) = t.strip_suffix('%') {
                                pct.trim()
                                    .parse::<f32>()
                                    .ok()
                                    .filter(|v| v.is_finite())
                                    .map_or(default_val, |v| {
                                        (v / 100.0) * if user_space { axis_len } else { 1.0 }
                                    })
                            } else {
                                parse_length(t).unwrap_or(default_val)
                            }
                        };
                        let x1 = parse_coord("x1", 0.0, vw);
                        let y1 = parse_coord("y1", 0.0, vh);
                        let x2 = parse_coord("x2", if user_space { vw } else { 1.0 }, vw);
                        let y2 = parse_coord("y2", 0.0, vh);
                        let (dx, dy) = (x2 - x1, y2 - y1);
                        let angle = if dx.abs() <= 1e-6 && dy.abs() <= 1e-6 {
                            90.0
                        } else {
                            dx.atan2(-dy).to_degrees().rem_euclid(360.0)
                        };
                        GradientShape::Linear(angle)
                    };
                    current = Some(PendingGradient {
                        id,
                        shape,
                        stops: Vec::new(),
                        last_offset: 0.0,
                        has_explicit_color: false,
                    });
                } else if tag == "stop"
                    && let Some(grad) = current.as_mut()
                {
                    let mut stop_color: Option<Color> = None;
                    let mut stop_opacity: f32 = 1.0;
                    let mut apply_stop_prop = |k: &str, v: &str| {
                        if k.eq_ignore_ascii_case("stop-color") {
                            if let Some(SvgPaint::Fixed(col)) = parse_paint(v) {
                                stop_color = Some(col);
                            }
                        } else if k.eq_ignore_ascii_case("stop-opacity")
                            && let Some(o) = parse_opacity(v)
                        {
                            stop_opacity = o;
                        }
                    };
                    for &(k, v) in attrs {
                        if k.eq_ignore_ascii_case("style") {
                            for decl in v.split(';') {
                                if let Some((pk, pv)) = decl.split_once(':') {
                                    apply_stop_prop(pk.trim(), pv.trim());
                                }
                            }
                        } else {
                            apply_stop_prop(k, v.trim());
                        }
                    }
                    let offset = find_attr(attrs, "offset")
                        .and_then(parse_opacity)
                        .unwrap_or(grad.last_offset)
                        .max(grad.last_offset);
                    grad.last_offset = offset;
                    if stop_color.is_some() {
                        grad.has_explicit_color = true;
                    }
                    grad.stops.push((stop_color, stop_opacity, offset));
                }
            }
            XmlToken::End { name } => {
                if (name.eq_ignore_ascii_case("lineargradient")
                    || name.eq_ignore_ascii_case("radialgradient"))
                    && let Some(grad) = current.take()
                    && !grad.id.is_empty()
                    && !grad.stops.is_empty()
                {
                    if grad.has_explicit_color {
                        let stops = grad
                            .stops
                            .into_iter()
                            .map(|(col, opacity, offset)| {
                                let base = col.unwrap_or_else(|| Color::hex(0x000000));
                                ColorStop::new(base.alpha(base.a * opacity), offset)
                            })
                            .collect();
                        let idx = gradients.len();
                        gradients.push(SvgGradient {
                            shape: grad.shape,
                            stops,
                        });
                        ids.insert(grad.id, Some(idx));
                    } else {
                        // Opacity-only shadow overlays cannot be faithfully positioned without
                        // full userSpaceOnUse start/end projection; skip explicitly as None so
                        // callers never fall back to painting CurrentColor or an inherited fill.
                        ids.insert(grad.id, None);
                    }
                }
            }
        }
    }

    (ids, gradients)
}

pub fn parse_svg_document(svg: &str) -> Option<ParsedSvgIcon> {
    let tokens = tokenize_xml(svg);
    let vb = document_view_box(&tokens);
    let (gradient_ids, gradients) = collect_svg_gradients(&tokens, (vb.2, vb.3));
    let mut style_stack: Vec<(&str, SvgStyle)> = Vec::new();
    let mut skip_depth = 0usize;
    let mut shapes = Vec::new();
    let num_attr =
        |attrs: &[(&str, &str)], k: &str| find_attr(attrs, k).and_then(parse_length).unwrap_or(0.0);

    for tok in &tokens {
        match tok {
            XmlToken::Start {
                name,
                attrs,
                self_closing,
            } => {
                if skip_depth > 0 {
                    if !self_closing {
                        skip_depth += 1;
                    }
                    continue;
                }
                let tag = name.to_ascii_lowercase();
                if matches!(
                    tag.as_str(),
                    "title"
                        | "desc"
                        | "metadata"
                        | "defs"
                        | "clippath"
                        | "mask"
                        | "style"
                        | "lineargradient"
                        | "radialgradient"
                ) {
                    if !self_closing {
                        skip_depth = 1;
                    }
                    continue;
                }
                let mut cur = style_stack
                    .last()
                    .map_or_else(SvgStyle::default, |(_, s)| *s);
                apply_style_attrs_with_gradients(&mut cur, attrs, &gradient_ids);
                let mut push_path = |path: PathData| {
                    if !path.is_empty() {
                        shapes.push(SvgShape { path, style: cur });
                    }
                };
                match tag.as_str() {
                    "path" => {
                        if let Some(d) = find_attr(attrs, "d") {
                            push_path(parse_path_d(d));
                        }
                    }
                    "rect" => {
                        let (rx_r, ry_r) = (
                            find_attr(attrs, "rx").and_then(parse_length),
                            find_attr(attrs, "ry").and_then(parse_length),
                        );
                        let (rx, ry) = (rx_r.or(ry_r).unwrap_or(0.0), ry_r.or(rx_r).unwrap_or(0.0));
                        let mut p = PathData::default();
                        p.push_rounded_rect(
                            num_attr(attrs, "x"),
                            num_attr(attrs, "y"),
                            num_attr(attrs, "width"),
                            num_attr(attrs, "height"),
                            rx,
                            ry,
                        );
                        push_path(p);
                    }
                    "circle" => {
                        let r = num_attr(attrs, "r");
                        let mut p = PathData::default();
                        p.push_ellipse(num_attr(attrs, "cx"), num_attr(attrs, "cy"), r, r);
                        push_path(p);
                    }
                    "ellipse" => {
                        let mut p = PathData::default();
                        p.push_ellipse(
                            num_attr(attrs, "cx"),
                            num_attr(attrs, "cy"),
                            num_attr(attrs, "rx"),
                            num_attr(attrs, "ry"),
                        );
                        push_path(p);
                    }
                    "line" => {
                        let mut p = PathData::default();
                        p.move_to(num_attr(attrs, "x1"), num_attr(attrs, "y1"));
                        p.line_to(num_attr(attrs, "x2"), num_attr(attrs, "y2"));
                        push_path(p);
                    }
                    "polyline" | "polygon" => {
                        if let Some(pts) = find_attr(attrs, "points") {
                            push_path(parse_points_list(pts, tag == "polygon"));
                        }
                    }
                    _ => {}
                }
                if !self_closing {
                    style_stack.push((name, cur));
                }
            }
            XmlToken::End { name } => {
                if skip_depth > 0 {
                    skip_depth -= 1;
                    continue;
                }
                if let Some(pos) = style_stack
                    .iter()
                    .rposition(|(n, _)| n.eq_ignore_ascii_case(name))
                {
                    style_stack.truncate(pos);
                }
            }
        }
    }
    if shapes.is_empty() || vb.2 <= 0.0 || vb.3 <= 0.0 {
        return None;
    }
    Some(ParsedSvgIcon {
        view_box: vb,
        shapes,
        gradients,
    })
}

pub fn find_attr<'a>(attrs: &[(&'a str, &'a str)], key: &str) -> Option<&'a str> {
    attrs
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(key))
        .map(|(_, v)| *v)
}

pub fn apply_style_attrs(style: &mut SvgStyle, attrs: &[(&str, &str)]) {
    let empty = HashMap::new();
    apply_style_attrs_with_gradients(style, attrs, &empty);
}

fn apply_style_attrs_with_gradients(
    style: &mut SvgStyle,
    attrs: &[(&str, &str)],
    gradient_ids: &HashMap<String, Option<usize>>,
) {
    for &(k, v) in attrs {
        if k.eq_ignore_ascii_case("style") {
            for decl in v.split(';') {
                if let Some((pk, pv)) = decl.split_once(':') {
                    apply_single_style_with_gradients(style, pk.trim(), pv.trim(), gradient_ids);
                }
            }
        } else {
            apply_single_style_with_gradients(style, k, v.trim(), gradient_ids);
        }
    }
}

pub fn apply_single_style(style: &mut SvgStyle, key: &str, val: &str) {
    let empty = HashMap::new();
    apply_single_style_with_gradients(style, key, val, &empty);
}

fn apply_single_style_with_gradients(
    style: &mut SvgStyle,
    key: &str,
    val: &str,
    gradient_ids: &HashMap<String, Option<usize>>,
) {
    if val.is_empty() || val.eq_ignore_ascii_case("inherit") {
        return;
    }
    let k = key.to_ascii_lowercase();
    let v = val.to_ascii_lowercase();
    match k.as_str() {
        "fill" => {
            if let Some(p) = parse_paint_with_gradients(val, gradient_ids) {
                style.fill = p;
            }
        }
        "fill-opacity" => {
            if let Some(o) = parse_opacity(val) {
                style.fill_opacity = o;
            }
        }
        "fill-rule" => match v.as_str() {
            "evenodd" => style.fill_rule = FillRule::EvenOdd,
            "nonzero" => style.fill_rule = FillRule::NonZero,
            _ => {}
        },
        "stroke" => {
            if let Some(p) = parse_paint_with_gradients(val, gradient_ids) {
                style.stroke = p;
            }
        }
        "stroke-opacity" => {
            if let Some(o) = parse_opacity(val) {
                style.stroke_opacity = o;
            }
        }
        "stroke-width" => {
            if let Some(w) = parse_length(val) {
                style.stroke_width = w.max(0.0);
            }
        }
        "stroke-linecap" => match v.as_str() {
            "round" => style.stroke_linecap = LineCap::Round,
            "square" => style.stroke_linecap = LineCap::Square,
            "butt" => style.stroke_linecap = LineCap::Butt,
            _ => {}
        },
        "stroke-linejoin" => match v.as_str() {
            "round" => style.stroke_linejoin = LineJoin::Round,
            "bevel" => style.stroke_linejoin = LineJoin::Bevel,
            "miter" => style.stroke_linejoin = LineJoin::Miter,
            _ => {}
        },
        "opacity" => {
            if let Some(o) = parse_opacity(val) {
                style.opacity = (style.opacity * o).clamp(0.0, 1.0);
            }
        }
        "transform" => style.transform = style.transform * parse_transform_list(val),
        _ => {}
    }
}

fn split_nums(s: &str) -> Vec<f32> {
    s.split(|c: char| c.is_ascii_whitespace() || c == ',')
        .filter(|p| !p.is_empty())
        .filter_map(|p| p.parse::<f32>().ok())
        .filter(|v| v.is_finite())
        .collect()
}

pub fn parse_opacity(val: &str) -> Option<f32> {
    let t = val.trim();
    let (raw, div) = t.strip_suffix('%').map_or((t, 1.0), |p| (p.trim(), 100.0));
    let v: f32 = raw.parse().ok()?;
    v.is_finite().then_some((v / div).clamp(0.0, 1.0))
}

pub fn parse_length(val: &str) -> Option<f32> {
    let t = val.trim();
    let v: f32 = t
        .strip_suffix("px")
        .or_else(|| t.strip_suffix("pt"))
        .unwrap_or(t)
        .trim()
        .parse()
        .ok()?;
    v.is_finite().then_some(v)
}

pub fn parse_view_box(val: &str) -> Option<(f32, f32, f32, f32)> {
    let n = split_nums(val);
    (n.len() == 4 && n[2] > 0.0 && n[3] > 0.0).then_some((n[0], n[1], n[2], n[3]))
}

fn parse_url_paint_ref(val: &str) -> Option<(&str, &str)> {
    let t = val.trim();
    let rest = t
        .get(..4)
        .filter(|prefix| prefix.eq_ignore_ascii_case("url("))
        .and_then(|_| t.get(4..))?;
    let close = rest.find(')')?;
    let inner = rest[..close].trim();
    let fallback = rest[close + 1..].trim();
    let unquoted = inner
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .or_else(|| inner.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')))
        .unwrap_or(inner)
        .trim();
    let id = unquoted.strip_prefix('#').filter(|id| !id.is_empty())?;
    Some((id, fallback))
}

fn parse_paint_with_gradients(
    val: &str,
    gradient_ids: &HashMap<String, Option<usize>>,
) -> Option<SvgPaint> {
    if let Some((id, fallback)) = parse_url_paint_ref(val) {
        if let Some(entry) = gradient_ids.get(id) {
            return Some(entry.map_or(SvgPaint::None, SvgPaint::Gradient));
        }
        return (!fallback.is_empty())
            .then(|| parse_paint(fallback))
            .flatten();
    }
    parse_paint(val)
}

pub fn parse_paint(val: &str) -> Option<SvgPaint> {
    let t = val.trim();
    if t.eq_ignore_ascii_case("none") || t.eq_ignore_ascii_case("transparent") {
        return Some(SvgPaint::None);
    }
    if t.eq_ignore_ascii_case("currentcolor") {
        return Some(SvgPaint::CurrentColor);
    }
    if let Some(hex) = t.strip_prefix('#') {
        return parse_hex_color(hex).map(SvgPaint::Fixed);
    }
    if let Some(inner) = t
        .strip_prefix("rgb(")
        .or_else(|| t.strip_prefix("RGB("))
        .and_then(|s| s.strip_suffix(')'))
    {
        let p = split_nums(inner);
        if p.len() == 3 {
            return Some(SvgPaint::Fixed(rgb_color(
                p[0].clamp(0.0, 255.0) as u8,
                p[1].clamp(0.0, 255.0) as u8,
                p[2].clamp(0.0, 255.0) as u8,
                255,
            )));
        }
    }
    match t.to_ascii_lowercase().as_str() {
        "black" => Some(SvgPaint::Fixed(Color::hex(0x000000))),
        "white" => Some(SvgPaint::Fixed(Color::hex(0xFFFFFF))),
        _ => None,
    }
}

pub fn rgb_color(r: u8, g: u8, b: u8, a: u8) -> Color {
    let base = Color::hex(((r as u32) << 16) | ((g as u32) << 8) | (b as u32));
    if a == 255 {
        base
    } else {
        base.alpha(a as f32 / 255.0)
    }
}

pub fn parse_hex_color(hex: &str) -> Option<Color> {
    let b = hex.as_bytes();
    match b.len() {
        3 => Some(rgb_color(
            hex_nibble(b[0])? * 17,
            hex_nibble(b[1])? * 17,
            hex_nibble(b[2])? * 17,
            255,
        )),
        4 => Some(rgb_color(
            hex_nibble(b[0])? * 17,
            hex_nibble(b[1])? * 17,
            hex_nibble(b[2])? * 17,
            hex_nibble(b[3])? * 17,
        )),
        6 => u32::from_str_radix(hex, 16).ok().map(Color::hex),
        8 => u32::from_str_radix(hex, 16).ok().map(|v| {
            rgb_color(
                ((v >> 24) & 0xff) as u8,
                ((v >> 16) & 0xff) as u8,
                ((v >> 8) & 0xff) as u8,
                (v & 0xff) as u8,
            )
        }),
        _ => None,
    }
}

pub fn parse_transform_list(input: &str) -> Affine2D {
    let mut result = Affine2D::IDENTITY;
    let mut rest = input;
    while let Some(open) = rest.find('(') {
        let name = rest[..open]
            .trim()
            .trim_start_matches(',')
            .trim()
            .to_ascii_lowercase();
        let after = &rest[open + 1..];
        let Some(close) = after.find(')') else { break };
        let args = split_nums(&after[..close]);
        rest = &after[close + 1..];
        let step = match (name.as_str(), args.as_slice()) {
            ("translate", [tx]) => Affine2D::translate(*tx, 0.0),
            ("translate", [tx, ty, ..]) => Affine2D::translate(*tx, *ty),
            ("scale", [s]) => Affine2D::scale(*s, *s),
            ("scale", [sx, sy, ..]) => Affine2D::scale(*sx, *sy),
            ("rotate", [deg]) => Affine2D::rotate_deg(*deg),
            ("rotate", [deg, cx, cy, ..]) => {
                Affine2D::translate(*cx, *cy)
                    * Affine2D::rotate_deg(*deg)
                    * Affine2D::translate(-*cx, -*cy)
            }
            ("skewx", [deg, ..]) => Affine2D::skew_x_deg(*deg),
            ("skewy", [deg, ..]) => Affine2D::skew_y_deg(*deg),
            ("matrix", [a, b, c, d, e, f, ..]) => Affine2D {
                a: *a,
                b: *b,
                c: *c,
                d: *d,
                e: *e,
                f: *f,
            },
            _ => continue,
        };
        result = result * step;
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linear_gradient_resolves_defs_before_and_after_shapes() {
        let defs_after = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24">
            <path d="M0 0h24v24H0z" fill="#fff"/>
            <path d="M3 3h18v18H3z" fill="url(#codex-grad)"/>
            <defs>
                <linearGradient gradientUnits="userSpaceOnUse" id="codex-grad" x1="12" x2="12" y1="3" y2="21">
                    <stop stop-color="#B1A7FF"></stop>
                    <stop offset=".5" stop-color="#7A9DFF"></stop>
                    <stop offset="1" stop-color="#3941FF"></stop>
                </linearGradient>
            </defs>
        </svg>"##;
        let parsed = parse_svg_document(defs_after).expect("should parse defs-after SVG");
        assert_eq!(parsed.gradients.len(), 1);
        assert_eq!(parsed.shapes.len(), 2);
        assert_eq!(parsed.shapes[1].style.fill, SvgPaint::Gradient(0));
        match parsed.gradients[0].shape {
            GradientShape::Linear(angle) => assert!((angle - 180.0).abs() < 0.5, "got {angle}"),
            other => panic!("expected linear gradient, got {other:?}"),
        }
        assert_eq!(parsed.gradients[0].stops.len(), 3);

        let defs_before = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24">
            <defs>
                <linearGradient id="minimax-grad" x1="0%" x2="100%" y1="50%" y2="50%">
                    <stop offset="0%" stop-color="#E2167E"/>
                    <stop offset="100%" stop-color="#FE603C"/>
                </linearGradient>
            </defs>
            <path d="M2 2h20v20H2z" fill="url(#minimax-grad)"/>
        </svg>"##;
        let parsed = parse_svg_document(defs_before).expect("should parse defs-before SVG");
        assert_eq!(parsed.shapes[0].style.fill, SvgPaint::Gradient(0));
        match parsed.gradients[0].shape {
            GradientShape::Linear(angle) => assert!((angle - 90.0).abs() < 0.5, "got {angle}"),
            other => panic!("expected linear gradient, got {other:?}"),
        }
    }

    #[test]
    fn shadow_only_gradient_resolves_to_none_even_without_inherited_none() {
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24">
            <path d="M2 2h10v20H2z" fill="#0078D4"/>
            <g fill="#0078D4">
                <path d="M12 2h10v20H12z" fill="url(#azure-shadow)"/>
            </g>
            <path d="M0 0h24v24H0z" fill="url(#azure-shadow)"/>
            <defs>
                <linearGradient id="azure-shadow" x1="14" x2="12" y1="15" y2="16">
                    <stop stop-opacity=".3"/>
                    <stop offset="1" stop-opacity="0"/>
                </linearGradient>
            </defs>
        </svg>"##;
        let parsed = parse_svg_document(svg).expect("should parse shadow-only SVG");
        assert!(parsed.gradients.is_empty());
        assert_eq!(parsed.shapes[1].style.fill, SvgPaint::None);
        assert_eq!(parsed.shapes[2].style.fill, SvgPaint::None);
    }

    #[test]
    fn mixed_default_black_stop_and_url_fallback_paint_resolve_cleanly() {
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24">
            <defs>
                <linearGradient id="mixed" x1="0" x2="1" y1="0" y2="0">
                    <stop stop-opacity="0.5"/>
                    <stop offset="1" stop-color="#0078D4"/>
                </linearGradient>
            </defs>
            <path d="M0 0h12v24H0z" fill="url(#mixed)"/>
            <path d="M12 0h12v24H12z" fill="url(#missing) #D97757"/>
        </svg>"##;
        let parsed = parse_svg_document(svg).expect("should parse mixed/fallback SVG");
        assert_eq!(parsed.gradients.len(), 1);
        assert_eq!(parsed.gradients[0].stops.len(), 2);
        assert_eq!(
            parsed.gradients[0].stops[0].color,
            Color::hex(0x000000).alpha(0.5)
        );
        assert_eq!(parsed.shapes[0].style.fill, SvgPaint::Gradient(0));
        assert_eq!(
            parsed.shapes[1].style.fill,
            SvgPaint::Fixed(Color::hex(0xD97757))
        );
    }

    #[test]
    fn radial_gradient_and_quoted_url_and_style_stop_color() {
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24">
            <defs>
                <radialGradient id="rg">
                    <stop offset="0%" style="stop-color:#FF6900;stop-opacity:0.9"/>
                    <stop offset="100%" style="stop-color:#FFFFFF"/>
                </radialGradient>
            </defs>
            <circle cx="12" cy="12" r="10" fill="url('#rg')"/>
        </svg>"##;
        let parsed = parse_svg_document(svg).expect("should parse radial SVG");
        assert_eq!(parsed.gradients.len(), 1);
        assert_eq!(parsed.gradients[0].shape, GradientShape::Radial);
        assert!((parsed.gradients[0].stops[0].color.a - 0.9).abs() < 1e-3);
        assert_eq!(parsed.shapes[0].style.fill, SvgPaint::Gradient(0));
    }

    #[test]
    fn resolve_paint_multiplies_source_alpha() {
        let semi = Color::hex(0x4D6BFE).alpha(0.5);
        let resolved = resolve_paint(SvgPaint::CurrentColor, semi, 0.5).expect("visible");
        assert!((resolved.a - 0.25).abs() < 1e-4, "got {}", resolved.a);
    }

    #[test]
    fn transform_gradient_shape_rotates_and_flips_linear_angle() {
        let rotated =
            transform_gradient_shape(GradientShape::Linear(180.0), Affine2D::rotate_deg(90.0));
        match rotated {
            GradientShape::Linear(a) => assert!((a - 270.0).abs() < 0.5, "got {a}"),
            other => panic!("unexpected {other:?}"),
        }
        let flipped =
            transform_gradient_shape(GradientShape::Linear(90.0), Affine2D::scale(-1.0, 1.0));
        match flipped {
            GradientShape::Linear(a) => assert!((a - 270.0).abs() < 0.5, "got {a}"),
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn parse_url_paint_ref_handles_non_ascii_without_panicking() {
        // Multi-byte UTF-8 values whose 4th byte lands inside a codepoint.
        for bad in ["红色", "é中", "a红色", "🎨", "ur中(#id)", "中文url(#g)"] {
            assert_eq!(parse_url_paint_ref(bad), None, "input={bad:?}");
        }
        assert_eq!(parse_url_paint_ref("url(#grad)"), Some(("grad", "")));
        assert_eq!(
            parse_url_paint_ref("URL('#渐变') #fff"),
            Some(("渐变", "#fff"))
        );
        assert_eq!(
            parse_url_paint_ref(r##"  uRl("#g1")  black "##),
            Some(("g1", "black"))
        );
    }

    #[test]
    fn parse_svg_icon_handles_non_ascii_fill_stroke_and_gradient_ids() {
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24">
            <defs>
                <linearGradient id="渐变-1" x1="0" x2="1" y1="0" y2="0">
                    <stop offset="0%" stop-color="#FF0000"/>
                    <stop offset="100%" stop-color="#0000FF"/>
                </linearGradient>
            </defs>
            <path d="M0 0h24v24H0z" fill="红色" stroke="é中" stroke-width="2"/>
            <rect x="2" y="2" width="10" height="10" style="fill: 红色; stroke: é中"/>
            <circle cx="12" cy="12" r="8" fill="url(#渐变-1)" stroke="url(#缺失) #123456"/>
        </svg>"##;
        let parsed = parse_svg_icon(svg).expect("non-ASCII attributes must not panic or fail");
        assert_eq!(parsed.shapes.len(), 3);
        // Invalid paint names leave inherited/default paint intact.
        assert_eq!(parsed.shapes[0].style.fill, SvgPaint::CurrentColor);
        assert_eq!(parsed.shapes[0].style.stroke, SvgPaint::None);
        assert_eq!(parsed.shapes[1].style.fill, SvgPaint::CurrentColor);
        assert_eq!(parsed.shapes[1].style.stroke, SvgPaint::None);
        // Valid UTF-8 gradient id and fallback still resolve properly.
        assert_eq!(parsed.shapes[2].style.fill, SvgPaint::Gradient(0));
        assert_eq!(
            parsed.shapes[2].style.stroke,
            SvgPaint::Fixed(Color::hex(0x123456))
        );
    }
}
