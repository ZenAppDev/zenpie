pub mod path;

use self::path::{PathData, PathSeg, parse_path_d, parse_points_list};
use super::components::c;
use cpui::{Color, FillRule, LineCap, LineJoin, Path, StrokeStyle, Ui};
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
            for &seg in &shape.path.segs {
                match seg {
                    PathSeg::MoveTo(x, y) => {
                        let (x, y) = xf.map_point(x, y);
                        path.move_to(x, y);
                    }
                    PathSeg::LineTo(x, y) => {
                        let (x, y) = xf.map_point(x, y);
                        path.line_to(x, y);
                    }
                    PathSeg::QuadTo(cx, cy, x, y) => {
                        let (cx, cy) = xf.map_point(cx, cy);
                        let (x, y) = xf.map_point(x, y);
                        path.quad_to(cx, cy, x, y);
                    }
                    PathSeg::CubicTo(a, b, c, d, x, y) => {
                        let (a, b) = xf.map_point(a, b);
                        let (c, d) = xf.map_point(c, d);
                        let (x, y) = xf.map_point(x, y);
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
            if let Some(col) = resolve_paint(
                shape.style.fill,
                current_color,
                alpha * shape.style.fill_opacity.clamp(0.0, 1.0),
            ) {
                painter.fill_path(&path, shape.style.fill_rule, col);
            }
            if shape.style.stroke_width > 0.0
                && let Some(col) = resolve_paint(
                    shape.style.stroke,
                    current_color,
                    alpha * shape.style.stroke_opacity.clamp(0.0, 1.0),
                )
            {
                let style = StrokeStyle::new((shape.style.stroke_width * xf.avg_scale()).max(0.5))
                    .cap(shape.style.stroke_linecap)
                    .join(shape.style.stroke_linejoin);
                painter.stroke_path(&path, style, col);
            }
        }
    }
}

pub fn resolve_paint(paint: SvgPaint, current_color: Color, opacity: f32) -> Option<Color> {
    if opacity <= 0.001 {
        return None;
    }
    let col = match paint {
        SvgPaint::None => return None,
        SvgPaint::CurrentColor => current_color,
        SvgPaint::Fixed(c) => c,
    };
    Some(if opacity >= 0.999 {
        col
    } else {
        col.alpha(opacity)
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

pub fn plugin_brand_color(plugin_id: &str) -> Option<u32> {
    let t = plugin_id.trim();
    let id = t.strip_prefix("agent-").unwrap_or(t);
    Some(match id {
        "claude" | "provider-anthropic" => 0xD97757,
        "provider-codex" | "codex" | "provider-openai" => 0x10A37F,
        "provider-deepseek" | "dsh" => 0x4D6BFE,
        "agy" => 0x4285F4,
        "omp" | "tools-media-gen" => 0xEC4899,
        "opencode" | "router-core" => 0x8B5CF6,
        "pi" => 0xF97316,
        "zed" => 0x084CCF,
        "aider" => 0x10B981,
        "cline" => 0x6366F1,
        "copilot-cli" => 0x6E40C9,
        "crush" => 0xEC4899,
        "cursor" => 0x334155,
        "gemini-cli" => 0x3186FF,
        "goose" => 0x0EA5E9,
        "kimi-cli" => 0x4F6BFF,
        "kiro-crew" => 0x9046FF,
        "qwen-cli" => 0x6336E7,
        "roo" => 0x7C3AED,
        "trae" => 0x14B8A6,
        "provider-302ai" => 0x8E44AD,
        "provider-aihubmix" | "tools-web-search" => 0x3B82F6,
        "provider-azure" => 0x0078D4,
        "provider-baidu" => 0x2932E1,
        "provider-copilot" => 0x6E40C9,
        "provider-custom" => 0x64748B,
        "provider-fireworks" => 0x6B46C1,
        "provider-gemini" => 0x3186FF,
        "provider-glm" => 0x3859FF,
        "provider-groq" => 0xF55036,
        "provider-kimi" => 0x4F6BFF,
        "provider-kiro" => 0x9046FF,
        "provider-mimo" => 0xFF6900,
        "provider-minimax" => 0xE2167E,
        "provider-mistral" => 0xFF8205,
        "provider-modelscope" => 0x624AFF,
        "provider-nebius" => 0x00D1B2,
        "provider-nvidia" => 0x76B900,
        "provider-ollama" | "provider-xai" | "tools-git-sync" => 0x6B7280,
        "provider-opendesign" | "provider-zenmux" => 0x6366F1,
        "provider-openrouter" => 0x7C3AED,
        "provider-qwen" => 0x6336E7,
        "provider-siliconflow" => 0x6E29F6,
        "provider-stepfun" => 0x2563EB,
        "provider-tencent" | "provider-volcengine" => 0x006EFF,
        "provider-together" => 0x0F6FFF,
        "provider-vercel" => 0x475569,
        "provider-voyage" => 0x0070F3,
        "mcp-hub" => 0x6D28D9,
        "protocol-bridge" | "tools-model-catalog" => 0x0EA5E9,
        "skills-hub" => 0xF59E0B,
        "middleware-redact" => 0xDC2626,
        "observer-budget" => 0x10B981,
        "observer-otel" => 0x425CC7,
        "observer-usage" => 0x06B6D4,
        _ => return None,
    })
}

pub fn plugin_icon_tint(
    plugin_id: &str,
    palette: &crate::tokens::Palette,
    svg: Option<&str>,
) -> u32 {
    if svg.is_some() {
        plugin_brand_color(plugin_id).unwrap_or(palette.accent_text())
    } else {
        palette.text_primary
    }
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
    plugin_id: &str,
    svg: Option<&str>,
    fallback: IconName,
    icon_size: f32,
) {
    let tint = plugin_icon_tint(plugin_id, p, svg);
    render_plugin_icon(ui, svg, fallback, icon_size, tint);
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

pub fn parse_svg_document(svg: &str) -> Option<ParsedSvgIcon> {
    let mut style_stack: Vec<(&str, SvgStyle)> = Vec::new();
    let mut skip_depth = 0usize;
    let (mut view_box, mut svg_w, mut svg_h) = (None, None, None);
    let mut shapes = Vec::new();
    let num_attr =
        |attrs: &[(&str, &str)], k: &str| find_attr(attrs, k).and_then(parse_length).unwrap_or(0.0);

    for tok in tokenize_xml(svg) {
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
                    "title" | "desc" | "metadata" | "defs" | "clippath" | "mask" | "style"
                ) {
                    if !self_closing {
                        skip_depth = 1;
                    }
                    continue;
                }
                let mut cur = style_stack
                    .last()
                    .map_or_else(SvgStyle::default, |(_, s)| *s);
                apply_style_attrs(&mut cur, &attrs);
                let mut push_path = |path: PathData| {
                    if !path.is_empty() {
                        shapes.push(SvgShape { path, style: cur });
                    }
                };
                match tag.as_str() {
                    "svg" if view_box.is_none() => {
                        view_box = find_attr(&attrs, "viewBox")
                            .or_else(|| find_attr(&attrs, "viewbox"))
                            .and_then(parse_view_box);
                        svg_w = find_attr(&attrs, "width").and_then(parse_length);
                        svg_h = find_attr(&attrs, "height").and_then(parse_length);
                    }
                    "path" => {
                        if let Some(d) = find_attr(&attrs, "d") {
                            push_path(parse_path_d(d));
                        }
                    }
                    "rect" => {
                        let (rx_r, ry_r) = (
                            find_attr(&attrs, "rx").and_then(parse_length),
                            find_attr(&attrs, "ry").and_then(parse_length),
                        );
                        let (rx, ry) = (rx_r.or(ry_r).unwrap_or(0.0), ry_r.or(rx_r).unwrap_or(0.0));
                        let mut p = PathData::default();
                        p.push_rounded_rect(
                            num_attr(&attrs, "x"),
                            num_attr(&attrs, "y"),
                            num_attr(&attrs, "width"),
                            num_attr(&attrs, "height"),
                            rx,
                            ry,
                        );
                        push_path(p);
                    }
                    "circle" => {
                        let r = num_attr(&attrs, "r");
                        let mut p = PathData::default();
                        p.push_ellipse(num_attr(&attrs, "cx"), num_attr(&attrs, "cy"), r, r);
                        push_path(p);
                    }
                    "ellipse" => {
                        let mut p = PathData::default();
                        p.push_ellipse(
                            num_attr(&attrs, "cx"),
                            num_attr(&attrs, "cy"),
                            num_attr(&attrs, "rx"),
                            num_attr(&attrs, "ry"),
                        );
                        push_path(p);
                    }
                    "line" => {
                        let mut p = PathData::default();
                        p.move_to(num_attr(&attrs, "x1"), num_attr(&attrs, "y1"));
                        p.line_to(num_attr(&attrs, "x2"), num_attr(&attrs, "y2"));
                        push_path(p);
                    }
                    "polyline" | "polygon" => {
                        if let Some(pts) = find_attr(&attrs, "points") {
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
    if shapes.is_empty() {
        return None;
    }
    let vb = view_box.unwrap_or((
        0.0,
        0.0,
        svg_w.filter(|&v| v > 0.0).unwrap_or(24.0),
        svg_h.filter(|&v| v > 0.0).unwrap_or(24.0),
    ));
    (vb.2 > 0.0 && vb.3 > 0.0).then_some(ParsedSvgIcon {
        view_box: vb,
        shapes,
    })
}

pub fn find_attr<'a>(attrs: &[(&'a str, &'a str)], key: &str) -> Option<&'a str> {
    attrs
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(key))
        .map(|(_, v)| *v)
}

pub fn apply_style_attrs(style: &mut SvgStyle, attrs: &[(&str, &str)]) {
    for &(k, v) in attrs {
        if k.eq_ignore_ascii_case("style") {
            for decl in v.split(';') {
                if let Some((pk, pv)) = decl.split_once(':') {
                    apply_single_style(style, pk.trim(), pv.trim());
                }
            }
        } else {
            apply_single_style(style, k, v.trim());
        }
    }
}

pub fn apply_single_style(style: &mut SvgStyle, key: &str, val: &str) {
    if val.is_empty() || val.eq_ignore_ascii_case("inherit") {
        return;
    }
    let k = key.to_ascii_lowercase();
    let v = val.to_ascii_lowercase();
    match k.as_str() {
        "fill" => {
            if let Some(p) = parse_paint(val) {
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
            if let Some(p) = parse_paint(val) {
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
