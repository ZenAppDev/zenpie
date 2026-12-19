use self::path::{PathData, PathSeg, parse_path_d, parse_points_list};
use super::components::c;
use cpui::{Color, FillRule, LineCap, LineJoin, Path, StrokeStyle, Ui};
use cpui_icons::IconName;
use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::{Arc, OnceLock, RwLock};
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

    fn mul(self, rhs: Self) -> Self {
        Self {
            a: self.a * rhs.a + self.c * rhs.b,
            b: self.b * rhs.a + self.d * rhs.b,
            c: self.a * rhs.c + self.c * rhs.d,
            d: self.b * rhs.c + self.d * rhs.d,
            e: self.a * rhs.e + self.c * rhs.f + self.e,
            f: self.b * rhs.e + self.d * rhs.f + self.f,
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
        let (sin, cos) = deg.to_radians().sin_cos();
        Self {
            a: cos,
            b: sin,
            c: -sin,
            d: cos,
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
        let sq = 0.5 * (self.a * self.a + self.b * self.b + self.c * self.c + self.d * self.d);
        sq.max(0.0).sqrt()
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
        if w <= 0.0 || h <= 0.0 {
            return;
        }
        let (vx, vy, vw, vh) = self.view_box;
        if vw <= 0.0 || vh <= 0.0 {
            return;
        }
        let scale = (w / vw).min(h / vh);
        let tx = (w - vw * scale) * 0.5 - vx * scale;
        let ty = (h - vh * scale) * 0.5 - vy * scale;
        let view_xf = Affine2D {
            a: scale,
            b: 0.0,
            c: 0.0,
            d: scale,
            e: tx,
            f: ty,
        };

        let mut cpui_path = Path::new();
        for shape in &self.shapes {
            let xf = view_xf * shape.style.transform;
            cpui_path.clear();
            for &seg in &shape.path.segs {
                match seg {
                    PathSeg::MoveTo(x, y) => {
                        let (mx, my) = xf.map_point(x, y);
                        cpui_path.move_to(mx, my);
                    }
                    PathSeg::LineTo(x, y) => {
                        let (lx, ly) = xf.map_point(x, y);
                        cpui_path.line_to(lx, ly);
                    }
                    PathSeg::QuadTo(cx, cy, x, y) => {
                        let (qcx, qcy) = xf.map_point(cx, cy);
                        let (qx, qy) = xf.map_point(x, y);
                        cpui_path.quad_to(qcx, qcy, qx, qy);
                    }
                    PathSeg::CubicTo(c1x, c1y, c2x, c2y, x, y) => {
                        let (a1x, a1y) = xf.map_point(c1x, c1y);
                        let (a2x, a2y) = xf.map_point(c2x, c2y);
                        let (ax, ay) = xf.map_point(x, y);
                        cpui_path.cubic_to(a1x, a1y, a2x, a2y, ax, ay);
                    }
                    PathSeg::Close => {
                        cpui_path.close();
                    }
                }
            }
            if cpui_path.is_empty() {
                continue;
            }
            let base_alpha = shape.style.opacity.clamp(0.0, 1.0);
            if let Some(fill_col) = resolve_paint(
                shape.style.fill,
                current_color,
                base_alpha * shape.style.fill_opacity.clamp(0.0, 1.0),
            ) {
                painter.fill_path(&cpui_path, shape.style.fill_rule, fill_col);
            }
            if shape.style.stroke_width > 0.0
                && let Some(stroke_col) = resolve_paint(
                    shape.style.stroke,
                    current_color,
                    base_alpha * shape.style.stroke_opacity.clamp(0.0, 1.0),
                )
            {
                let width = (shape.style.stroke_width * xf.avg_scale()).max(0.5);
                let style = StrokeStyle::new(width)
                    .cap(shape.style.stroke_linecap)
                    .join(shape.style.stroke_linejoin);
                painter.stroke_path(&cpui_path, style, stroke_col);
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
    if opacity >= 0.999 {
        Some(col)
    } else {
        Some(col.alpha(opacity))
    }
}

pub fn parse_svg_icon(svg: &str) -> Option<Arc<ParsedSvgIcon>> {
    if svg.is_empty() {
        return None;
    }
    type SvgCache = RwLock<HashMap<(usize, u64), Option<Arc<ParsedSvgIcon>>>>;
    static CACHE: OnceLock<SvgCache> = OnceLock::new();
    let cache = CACHE.get_or_init(|| RwLock::new(HashMap::new()));
    let mut hasher = DefaultHasher::new();
    svg.hash(&mut hasher);
    let key = (svg.len(), hasher.finish());

    if let Ok(guard) = cache.read()
        && let Some(entry) = guard.get(&key)
    {
        return entry.clone();
    }

    let parsed = if validate_icon_svg(svg).is_ok() {
        parse_svg_document(svg).map(Arc::new)
    } else {
        None
    };
    if let Ok(mut guard) = cache.write() {
        if guard.len() >= SVG_CACHE_CAPACITY {
            guard.clear();
        }
        guard.insert(key, parsed.clone());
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
            .paint(move |painter| {
                icon.paint_into(painter, icon_size, fg);
            });
        return;
    }
    ui.icon(fallback).size(icon_size).text_color(fg);
}

pub fn render_svg_icon(ui: &mut Ui<'_>, svg: &str, icon_size: f32, color: u32) -> bool {
    let Some(parsed) = parse_svg_icon(svg) else {
        return false;
    };
    let fg = c(color);
    ui.canvas(icon_size, icon_size)
        .pointer_events_none()
        .paint(move |painter| {
            parsed.paint_into(painter, icon_size, fg);
        });
    true
}

pub fn plugin_brand_color(plugin_id: &str) -> Option<u32> {
    let trimmed = plugin_id.trim();
    let id = trimmed.strip_prefix("agent-").unwrap_or(trimmed);
    Some(match id {
        "claude" => 0xD97757,
        "provider-codex" => 0x10A37F,
        "codex" => 0x10A37F,
        "provider-deepseek" => 0x4D6BFE,
        "dsh" => 0x4D6BFE,
        "agy" => 0x4285F4,
        "omp" => 0xEC4899,
        "opencode" => 0x8B5CF6,
        "pi" => 0xF97316,
        "zed" => 0x084CCF,
        "provider-302ai" => 0x8E44AD,
        "provider-aihubmix" => 0x3B82F6,
        "provider-anthropic" => 0xD97757,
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
        "provider-ollama" => 0x6B7280,
        "provider-openai" => 0x10A37F,
        "provider-opendesign" => 0x6366F1,
        "provider-openrouter" => 0x7C3AED,
        "provider-qwen" => 0x6336E7,
        "provider-siliconflow" => 0x6E29F6,
        "provider-stepfun" => 0x2563EB,
        "provider-tencent" => 0x006EFF,
        "provider-together" => 0x0F6FFF,
        "provider-vercel" => 0x475569,
        "provider-volcengine" => 0x006EFF,
        "provider-voyage" => 0x0070F3,
        "provider-xai" => 0x6B7280,
        "provider-zenmux" => 0x6366F1,
        "mcp-hub" => 0x6D28D9,
        "protocol-bridge" => 0x0EA5E9,
        "router-core" => 0x8B5CF6,
        "skills-hub" => 0xF59E0B,
        "middleware-redact" => 0xDC2626,
        "observer-budget" => 0x10B981,
        "observer-otel" => 0x425CC7,
        "observer-usage" => 0x06B6D4,
        "tools-git-sync" => 0x6B7280,
        "tools-media-gen" => 0xEC4899,
        "tools-model-catalog" => 0x0EA5E9,
        "tools-web-search" => 0x3B82F6,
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
    box_size: f32,
    icon_size: f32,
) {
    let tint = plugin_icon_tint(plugin_id, p, svg);
    ui.row()
        .size(box_size, box_size)
        .rounded((box_size * 0.25).clamp(6.0, 10.0))
        .bg(c(p.surface_container_high))
        .border(1.0, c(p.hairline))
        .center()
        .children(|ui| {
            render_plugin_icon(ui, svg, fallback, icon_size, tint);
        });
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

pub fn tokenize_xml(input: &str) -> Vec<XmlToken<'_>> {
    let bytes = input.as_bytes();
    let len = bytes.len();
    let mut i = 0;
    let mut tokens = Vec::new();

    while i < len {
        let Some(rel_lt) = input[i..].find('<') else {
            break;
        };
        i += rel_lt;
        if input[i..].starts_with("<!--") {
            if let Some(end) = input[i + 4..].find("-->") {
                i = i + 4 + end + 3;
                continue;
            }
            break;
        }
        if input[i..].starts_with("<?") {
            if let Some(end) = input[i + 2..].find("?>") {
                i = i + 2 + end + 2;
                continue;
            }
            break;
        }
        if input[i..].starts_with("<![CDATA[") {
            if let Some(end) = input[i + 9..].find("]]>") {
                i = i + 9 + end + 3;
                continue;
            }
            break;
        }
        if input[i..].starts_with("<!") {
            if let Some(end) = input[i + 2..].find('>') {
                i = i + 2 + end + 1;
                continue;
            }
            break;
        }

        i += 1;
        while i < len && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= len {
            break;
        }

        if bytes[i] == b'/' {
            i += 1;
            let name_start = i;
            while i < len && !bytes[i].is_ascii_whitespace() && bytes[i] != b'>' {
                i += 1;
            }
            let name = strip_ns(&input[name_start..i]);
            if let Some(gt) = input[i..].find('>') {
                i += gt + 1;
            } else {
                i = len;
            }
            if !name.is_empty() {
                tokens.push(XmlToken::End { name });
            }
            continue;
        }

        let name_start = i;
        while i < len && !bytes[i].is_ascii_whitespace() && bytes[i] != b'>' && bytes[i] != b'/' {
            i += 1;
        }
        let name = strip_ns(&input[name_start..i]);
        let mut attrs = Vec::new();
        let mut self_closing = false;

        loop {
            while i < len && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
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
            let attr_start = i;
            while i < len
                && !bytes[i].is_ascii_whitespace()
                && bytes[i] != b'='
                && bytes[i] != b'>'
                && bytes[i] != b'/'
            {
                i += 1;
            }
            let attr_name = &input[attr_start..i];
            while i < len && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if i < len && bytes[i] == b'=' {
                i += 1;
                while i < len && bytes[i].is_ascii_whitespace() {
                    i += 1;
                }
                if i < len && (bytes[i] == b'"' || bytes[i] == b'\'') {
                    let quote = bytes[i];
                    i += 1;
                    let val_start = i;
                    while i < len && bytes[i] != quote {
                        i += 1;
                    }
                    let val = &input[val_start..i];
                    if i < len && bytes[i] == quote {
                        i += 1;
                    }
                    if !attr_name.is_empty() {
                        attrs.push((attr_name, val));
                    }
                } else {
                    let val_start = i;
                    while i < len && !bytes[i].is_ascii_whitespace() && bytes[i] != b'>' {
                        i += 1;
                    }
                    if !attr_name.is_empty() {
                        attrs.push((attr_name, &input[val_start..i]));
                    }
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

pub fn strip_ns(name: &str) -> &str {
    name.rsplit_once(':').map_or(name, |(_, local)| local)
}

pub fn parse_svg_document(svg: &str) -> Option<ParsedSvgIcon> {
    let tokens = tokenize_xml(svg);
    let mut style_stack: Vec<(&str, SvgStyle)> = Vec::new();
    let mut skip_depth: usize = 0;
    let mut view_box: Option<(f32, f32, f32, f32)> = None;
    let mut svg_width: Option<f32> = None;
    let mut svg_height: Option<f32> = None;
    let mut shapes = Vec::new();

    for tok in tokens {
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
                if matches!(
                    name.to_ascii_lowercase().as_str(),
                    "title" | "desc" | "metadata" | "defs" | "clippath" | "mask" | "style"
                ) {
                    if !self_closing {
                        skip_depth = 1;
                    }
                    continue;
                }

                let parent_style = style_stack.last().map(|(_, s)| *s).unwrap_or_default();
                let mut cur_style = parent_style;

                apply_style_attrs(&mut cur_style, &attrs);

                let tag = name.to_ascii_lowercase();
                match tag.as_str() {
                    "svg" => {
                        if view_box.is_none() {
                            if let Some(vb) = find_attr(&attrs, "viewBox")
                                .or_else(|| find_attr(&attrs, "viewbox"))
                            {
                                view_box = parse_view_box(vb);
                            }
                            svg_width = find_attr(&attrs, "width").and_then(parse_length);
                            svg_height = find_attr(&attrs, "height").and_then(parse_length);
                        }
                    }
                    "path" => {
                        if let Some(d) = find_attr(&attrs, "d") {
                            let path = parse_path_d(d);
                            if !path.is_empty() {
                                shapes.push(SvgShape {
                                    path,
                                    style: cur_style,
                                });
                            }
                        }
                    }
                    "rect" => {
                        let x = find_attr(&attrs, "x").and_then(parse_length).unwrap_or(0.0);
                        let y = find_attr(&attrs, "y").and_then(parse_length).unwrap_or(0.0);
                        let w = find_attr(&attrs, "width")
                            .and_then(parse_length)
                            .unwrap_or(0.0);
                        let h = find_attr(&attrs, "height")
                            .and_then(parse_length)
                            .unwrap_or(0.0);
                        let rx_raw = find_attr(&attrs, "rx").and_then(parse_length);
                        let ry_raw = find_attr(&attrs, "ry").and_then(parse_length);
                        let (rx, ry) = match (rx_raw, ry_raw) {
                            (Some(a), Some(b)) => (a, b),
                            (Some(a), None) => (a, a),
                            (None, Some(b)) => (b, b),
                            (None, None) => (0.0, 0.0),
                        };
                        let mut path = PathData::default();
                        path.push_rounded_rect(x, y, w, h, rx, ry);
                        if !path.is_empty() {
                            shapes.push(SvgShape {
                                path,
                                style: cur_style,
                            });
                        }
                    }
                    "circle" => {
                        let cx = find_attr(&attrs, "cx")
                            .and_then(parse_length)
                            .unwrap_or(0.0);
                        let cy = find_attr(&attrs, "cy")
                            .and_then(parse_length)
                            .unwrap_or(0.0);
                        let r = find_attr(&attrs, "r").and_then(parse_length).unwrap_or(0.0);
                        let mut path = PathData::default();
                        path.push_ellipse(cx, cy, r, r);
                        if !path.is_empty() {
                            shapes.push(SvgShape {
                                path,
                                style: cur_style,
                            });
                        }
                    }
                    "ellipse" => {
                        let cx = find_attr(&attrs, "cx")
                            .and_then(parse_length)
                            .unwrap_or(0.0);
                        let cy = find_attr(&attrs, "cy")
                            .and_then(parse_length)
                            .unwrap_or(0.0);
                        let rx = find_attr(&attrs, "rx")
                            .and_then(parse_length)
                            .unwrap_or(0.0);
                        let ry = find_attr(&attrs, "ry")
                            .and_then(parse_length)
                            .unwrap_or(0.0);
                        let mut path = PathData::default();
                        path.push_ellipse(cx, cy, rx, ry);
                        if !path.is_empty() {
                            shapes.push(SvgShape {
                                path,
                                style: cur_style,
                            });
                        }
                    }
                    "line" => {
                        let x1 = find_attr(&attrs, "x1")
                            .and_then(parse_length)
                            .unwrap_or(0.0);
                        let y1 = find_attr(&attrs, "y1")
                            .and_then(parse_length)
                            .unwrap_or(0.0);
                        let x2 = find_attr(&attrs, "x2")
                            .and_then(parse_length)
                            .unwrap_or(0.0);
                        let y2 = find_attr(&attrs, "y2")
                            .and_then(parse_length)
                            .unwrap_or(0.0);
                        let mut path = PathData::default();
                        path.move_to(x1, y1);
                        path.line_to(x2, y2);
                        shapes.push(SvgShape {
                            path,
                            style: cur_style,
                        });
                    }
                    "polyline" => {
                        if let Some(pts) = find_attr(&attrs, "points") {
                            let path = parse_points_list(pts, false);
                            if !path.is_empty() {
                                shapes.push(SvgShape {
                                    path,
                                    style: cur_style,
                                });
                            }
                        }
                    }
                    "polygon" => {
                        if let Some(pts) = find_attr(&attrs, "points") {
                            let path = parse_points_list(pts, true);
                            if !path.is_empty() {
                                shapes.push(SvgShape {
                                    path,
                                    style: cur_style,
                                });
                            }
                        }
                    }
                    _ => {}
                }

                if !self_closing {
                    style_stack.push((name, cur_style));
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

    let resolved_vb = view_box.unwrap_or_else(|| {
        let w = svg_width.filter(|v| *v > 0.0).unwrap_or(24.0);
        let h = svg_height.filter(|v| *v > 0.0).unwrap_or(24.0);
        (0.0, 0.0, w, h)
    });
    if resolved_vb.2 <= 0.0 || resolved_vb.3 <= 0.0 {
        return None;
    }

    Some(ParsedSvgIcon {
        view_box: resolved_vb,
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
    if key.eq_ignore_ascii_case("fill") {
        if let Some(paint) = parse_paint(val) {
            style.fill = paint;
        }
    } else if key.eq_ignore_ascii_case("fill-opacity") {
        if let Some(v) = parse_opacity(val) {
            style.fill_opacity = v;
        }
    } else if key.eq_ignore_ascii_case("fill-rule") {
        if val.eq_ignore_ascii_case("evenodd") {
            style.fill_rule = FillRule::EvenOdd;
        } else if val.eq_ignore_ascii_case("nonzero") {
            style.fill_rule = FillRule::NonZero;
        }
    } else if key.eq_ignore_ascii_case("stroke") {
        if let Some(paint) = parse_paint(val) {
            style.stroke = paint;
        }
    } else if key.eq_ignore_ascii_case("stroke-opacity") {
        if let Some(v) = parse_opacity(val) {
            style.stroke_opacity = v;
        }
    } else if key.eq_ignore_ascii_case("stroke-width") {
        if let Some(v) = parse_length(val) {
            style.stroke_width = v.max(0.0);
        }
    } else if key.eq_ignore_ascii_case("stroke-linecap") {
        if val.eq_ignore_ascii_case("round") {
            style.stroke_linecap = LineCap::Round;
        } else if val.eq_ignore_ascii_case("square") {
            style.stroke_linecap = LineCap::Square;
        } else if val.eq_ignore_ascii_case("butt") {
            style.stroke_linecap = LineCap::Butt;
        }
    } else if key.eq_ignore_ascii_case("stroke-linejoin") {
        if val.eq_ignore_ascii_case("round") {
            style.stroke_linejoin = LineJoin::Round;
        } else if val.eq_ignore_ascii_case("bevel") {
            style.stroke_linejoin = LineJoin::Bevel;
        } else if val.eq_ignore_ascii_case("miter") {
            style.stroke_linejoin = LineJoin::Miter;
        }
    } else if key.eq_ignore_ascii_case("opacity") {
        if let Some(v) = parse_opacity(val) {
            style.opacity = (style.opacity * v).clamp(0.0, 1.0);
        }
    } else if key.eq_ignore_ascii_case("transform") {
        let local = parse_transform_list(val);
        style.transform = style.transform * local;
    }
}

pub fn parse_opacity(val: &str) -> Option<f32> {
    let trimmed = val.trim();
    if let Some(pct) = trimmed.strip_suffix('%') {
        let v: f32 = pct.trim().parse().ok()?;
        return v.is_finite().then_some((v / 100.0).clamp(0.0, 1.0));
    }
    let v: f32 = trimmed.parse().ok()?;
    v.is_finite().then_some(v.clamp(0.0, 1.0))
}

pub fn parse_length(val: &str) -> Option<f32> {
    let trimmed = val.trim();
    let stripped = trimmed
        .strip_suffix("px")
        .or_else(|| trimmed.strip_suffix("pt"))
        .unwrap_or(trimmed)
        .trim();
    let v: f32 = stripped.parse().ok()?;
    v.is_finite().then_some(v)
}

pub fn parse_view_box(val: &str) -> Option<(f32, f32, f32, f32)> {
    let nums: Vec<f32> = val
        .split(|c: char| c.is_ascii_whitespace() || c == ',')
        .filter(|s| !s.is_empty())
        .filter_map(|s| s.parse::<f32>().ok())
        .filter(|v| v.is_finite())
        .collect();
    if nums.len() == 4 && nums[2] > 0.0 && nums[3] > 0.0 {
        Some((nums[0], nums[1], nums[2], nums[3]))
    } else {
        None
    }
}

pub fn parse_paint(val: &str) -> Option<SvgPaint> {
    let trimmed = val.trim();
    if trimmed.eq_ignore_ascii_case("none") || trimmed.eq_ignore_ascii_case("transparent") {
        return Some(SvgPaint::None);
    }
    if trimmed.eq_ignore_ascii_case("currentcolor") {
        return Some(SvgPaint::CurrentColor);
    }
    if let Some(hex) = trimmed.strip_prefix('#') {
        return parse_hex_color(hex).map(SvgPaint::Fixed);
    }
    if let Some(inner) = trimmed
        .strip_prefix("rgb(")
        .or_else(|| trimmed.strip_prefix("RGB("))
        .and_then(|s| s.strip_suffix(')'))
    {
        let parts: Vec<f32> = inner
            .split(|c: char| c == ',' || c.is_ascii_whitespace())
            .filter(|s| !s.is_empty())
            .filter_map(|s| s.parse().ok())
            .collect();
        if parts.len() == 3 {
            let r = parts[0].clamp(0.0, 255.0) as u8;
            let g = parts[1].clamp(0.0, 255.0) as u8;
            let b = parts[2].clamp(0.0, 255.0) as u8;
            return Some(SvgPaint::Fixed(rgb_color(r, g, b, 255)));
        }
    }
    match trimmed.to_ascii_lowercase().as_str() {
        "black" => Some(SvgPaint::Fixed(Color::hex(0x000000))),
        "white" => Some(SvgPaint::Fixed(Color::hex(0xFFFFFF))),
        _ => None,
    }
}

pub fn rgb_color(r: u8, g: u8, b: u8, a: u8) -> Color {
    let hex = ((r as u32) << 16) | ((g as u32) << 8) | (b as u32);
    let base = Color::hex(hex);
    if a == 255 {
        base
    } else {
        base.alpha(a as f32 / 255.0)
    }
}

pub fn parse_hex_color(hex: &str) -> Option<Color> {
    let b = hex.as_bytes();
    match b.len() {
        3 => {
            let r = hex_nibble(b[0])? * 17;
            let g = hex_nibble(b[1])? * 17;
            let bl = hex_nibble(b[2])? * 17;
            Some(rgb_color(r, g, bl, 255))
        }
        4 => {
            let r = hex_nibble(b[0])? * 17;
            let g = hex_nibble(b[1])? * 17;
            let bl = hex_nibble(b[2])? * 17;
            let a = hex_nibble(b[3])? * 17;
            Some(rgb_color(r, g, bl, a))
        }
        6 => {
            let v = u32::from_str_radix(hex, 16).ok()?;
            Some(Color::hex(v))
        }
        8 => {
            let v = u32::from_str_radix(hex, 16).ok()?;
            let r = ((v >> 24) & 0xff) as u8;
            let g = ((v >> 16) & 0xff) as u8;
            let bl = ((v >> 8) & 0xff) as u8;
            let a = (v & 0xff) as u8;
            Some(rgb_color(r, g, bl, a))
        }
        _ => None,
    }
}

pub fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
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
        let Some(close) = after.find(')') else {
            break;
        };
        let args_str = &after[..close];
        rest = &after[close + 1..];
        let args: Vec<f32> = args_str
            .split(|c: char| c.is_ascii_whitespace() || c == ',')
            .filter(|s| !s.is_empty())
            .filter_map(|s| s.parse::<f32>().ok())
            .filter(|v| v.is_finite())
            .collect();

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

pub mod path;
#[cfg(test)]
pub mod tests;
