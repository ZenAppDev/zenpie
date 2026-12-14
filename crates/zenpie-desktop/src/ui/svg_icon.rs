//! 纯 Rust 零依赖插件 SVG 图标解析与 CPUI 矢量渲染器。
//!
//! 直接使用 `cpui::Painter`（底层 `zeno` 抗锯齿矢量光栅化）绘制，零 C 编译依赖：
//! - 任意 HiDPI 缩放锐利无锯齿；
//! - 实时响应主题与交互态 `currentColor` 着色；
//! - 严格校验安全边界（`<= 32 KiB`、无脚本、无事件处理器、无外链），解析失败时无缝回退至内置 `IconName`。

mod path;
#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::{Arc, OnceLock, RwLock};

use cpui::{Color, FillRule, LineCap, LineJoin, Path, StrokeStyle, Ui};
use cpui_icons::IconName;

use self::path::{PathData, PathSeg, parse_path_d, parse_points_list};
use super::components::c;
use crate::plugins::icons::validate_plugin_icon_svg;

const SVG_CACHE_CAPACITY: usize = 256;

/// 2D 仿射变换矩阵 `[a c e; b d f; 0 0 1]`。
#[derive(Debug, Clone, Copy, PartialEq)]
struct Affine2D {
    a: f32,
    b: f32,
    c: f32,
    d: f32,
    e: f32,
    f: f32,
}

impl Affine2D {
    const IDENTITY: Self = Self {
        a: 1.0,
        b: 0.0,
        c: 0.0,
        d: 1.0,
        e: 0.0,
        f: 0.0,
    };

    fn translate(tx: f32, ty: f32) -> Self {
        Self {
            e: tx,
            f: ty,
            ..Self::IDENTITY
        }
    }

    fn scale(sx: f32, sy: f32) -> Self {
        Self {
            a: sx,
            d: sy,
            ..Self::IDENTITY
        }
    }

    fn rotate_deg(deg: f32) -> Self {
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

    fn skew_x_deg(deg: f32) -> Self {
        Self {
            c: deg.to_radians().tan(),
            ..Self::IDENTITY
        }
    }

    fn skew_y_deg(deg: f32) -> Self {
        Self {
            b: deg.to_radians().tan(),
            ..Self::IDENTITY
        }
    }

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

    fn map_point(self, x: f32, y: f32) -> (f32, f32) {
        (
            self.a * x + self.c * y + self.e,
            self.b * x + self.d * y + self.f,
        )
    }

    /// 估算线性缩放因子（用于等比换算描边宽度）。
    fn avg_scale(self) -> f32 {
        let sq = 0.5 * (self.a * self.a + self.b * self.b + self.c * self.c + self.d * self.d);
        sq.max(0.0).sqrt()
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum SvgPaint {
    None,
    CurrentColor,
    Fixed(Color),
}

#[derive(Debug, Clone, Copy)]
struct SvgStyle {
    fill: SvgPaint,
    fill_opacity: f32,
    fill_rule: FillRule,
    stroke: SvgPaint,
    stroke_opacity: f32,
    stroke_width: f32,
    stroke_linecap: LineCap,
    stroke_linejoin: LineJoin,
    opacity: f32,
    transform: Affine2D,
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
struct SvgShape {
    path: PathData,
    style: SvgStyle,
}

/// 解析完成的 SVG 矢量图标（跨帧共享缓存，零重复解析）。
#[derive(Debug, Clone)]
pub(in crate::ui) struct ParsedSvgIcon {
    view_box: (f32, f32, f32, f32),
    shapes: Vec<SvgShape>,
}

impl ParsedSvgIcon {
    fn paint_into(&self, painter: &mut cpui::Painter<'_>, target_size: f32, current_color: Color) {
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
            let xf = view_xf.mul(shape.style.transform);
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

fn resolve_paint(paint: SvgPaint, current_color: Color, opacity: f32) -> Option<Color> {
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

/// 解析并缓存插件 SVG 图标；不合法、为空或未通过安全校验返回 `None`。
///
/// 先按 `(len, hash)` 查 `RwLock` 缓存，仅在缓存未命中时才执行 `validate_plugin_icon_svg` 与 XML 解析。
pub(in crate::ui) fn parse_svg_icon(svg: &str) -> Option<Arc<ParsedSvgIcon>> {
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

    let parsed = if validate_plugin_icon_svg(svg) {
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

/// 使用已缓存的 `Arc<ParsedSvgIcon>` 渲染插件图标，避免克隆原始 SVG 字符串。
pub(in crate::ui) fn render_parsed_plugin_icon(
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

/// 直接在 CPUI 画布中渲染安全校验后的 SVG 矢量图标；失败返回 `false`。
pub(in crate::ui) fn render_svg_icon(
    ui: &mut Ui<'_>,
    svg: &str,
    icon_size: f32,
    color: u32,
) -> bool {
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

/// 渲染插件图标：优先绘制插件自带的 `icon.svg`，缺失或解析失败时无缝回退至内置 `IconName`。
pub(in crate::ui) fn render_plugin_icon(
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

/// 带圆角容器背景的插件图标徽章（用于品牌/工具详情标题栏）。
pub(in crate::ui) fn plugin_icon_badge(
    ui: &mut Ui<'_>,
    p: &crate::tokens::Palette,
    svg: Option<&str>,
    fallback: IconName,
    box_size: f32,
    icon_size: f32,
) {
    ui.row()
        .size(box_size, box_size)
        .rounded((box_size * 0.25).clamp(6.0, 10.0))
        .bg(c(p.surface_container_high))
        .border(1.0, c(p.hairline))
        .center()
        .children(|ui| {
            render_plugin_icon(ui, svg, fallback, icon_size, p.text_primary);
        });
}

// ------------------------------------------------------------------ XML / SVG Parser

#[derive(Debug)]
enum XmlToken<'a> {
    Start {
        name: &'a str,
        attrs: Vec<(&'a str, &'a str)>,
        self_closing: bool,
    },
    End {
        name: &'a str,
    },
}

fn tokenize_xml(input: &str) -> Vec<XmlToken<'_>> {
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

        i += 1; // skip '<'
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
                // 避免异常字符死循环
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

fn strip_ns(name: &str) -> &str {
    name.rsplit_once(':').map_or(name, |(_, local)| local)
}

fn parse_svg_document(svg: &str) -> Option<ParsedSvgIcon> {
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
                // opacity 遵循 SVG 组合成语意（组透明乘子元素透明）。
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

fn find_attr<'a>(attrs: &[(&'a str, &'a str)], key: &str) -> Option<&'a str> {
    attrs
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(key))
        .map(|(_, v)| *v)
}

fn apply_style_attrs(style: &mut SvgStyle, attrs: &[(&str, &str)]) {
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

fn apply_single_style(style: &mut SvgStyle, key: &str, val: &str) {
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
        style.transform = style.transform.mul(local);
    }
}

fn parse_opacity(val: &str) -> Option<f32> {
    let trimmed = val.trim();
    if let Some(pct) = trimmed.strip_suffix('%') {
        let v: f32 = pct.trim().parse().ok()?;
        return v.is_finite().then_some((v / 100.0).clamp(0.0, 1.0));
    }
    let v: f32 = trimmed.parse().ok()?;
    v.is_finite().then_some(v.clamp(0.0, 1.0))
}

fn parse_length(val: &str) -> Option<f32> {
    let trimmed = val.trim();
    let stripped = trimmed
        .strip_suffix("px")
        .or_else(|| trimmed.strip_suffix("pt"))
        .unwrap_or(trimmed)
        .trim();
    let v: f32 = stripped.parse().ok()?;
    v.is_finite().then_some(v)
}

fn parse_view_box(val: &str) -> Option<(f32, f32, f32, f32)> {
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

fn parse_paint(val: &str) -> Option<SvgPaint> {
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

fn rgb_color(r: u8, g: u8, b: u8, a: u8) -> Color {
    let hex = ((r as u32) << 16) | ((g as u32) << 8) | (b as u32);
    let base = Color::hex(hex);
    if a == 255 {
        base
    } else {
        base.alpha(a as f32 / 255.0)
    }
}

fn parse_hex_color(hex: &str) -> Option<Color> {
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

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn parse_transform_list(input: &str) -> Affine2D {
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
            ("rotate", [deg, cx, cy, ..]) => Affine2D::translate(*cx, *cy)
                .mul(Affine2D::rotate_deg(*deg))
                .mul(Affine2D::translate(-*cx, -*cy)),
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
        result = result.mul(step);
    }
    result
}
