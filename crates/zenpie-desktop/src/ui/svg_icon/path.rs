//! W3C SVG 1.1 `<path d="...">` 解析器（纯 Rust 零外部依赖）。
//!
//! 严格遵循规范：
//! - 支持全部命令：`M/m`、`L/l`、`H/h`、`V/v`、`C/c`、`S/s`、`Q/q`、`T/t`、`A/a`、`Z/z`；
//! - 支持紧凑数字分隔（`.863.863`、`1-2`、`1e-4`）以及椭圆弧单字符 flag（`00-3.61`、`011.5`）；
//! - 将椭圆弧按 SVG F.6.5/F.6.6 规范转为精确三次贝塞尔曲线，便于任意仿射变换后直接提交给 `cpui::Path`。

use std::f64::consts::{FRAC_PI_2, PI, TAU};

/// 归一化后的绝对坐标矢量路径段（均在 SVG 局部坐标系下）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum PathSeg {
    MoveTo(f32, f32),
    LineTo(f32, f32),
    QuadTo(f32, f32, f32, f32),
    CubicTo(f32, f32, f32, f32, f32, f32),
    Close,
}

/// 单个 `<path>` 或基础图形解析后的矢量命令序列。
#[derive(Debug, Clone, Default)]
pub(super) struct PathData {
    pub(super) segs: Vec<PathSeg>,
}

impl PathData {
    pub(super) fn is_empty(&self) -> bool {
        self.segs.is_empty()
    }

    pub(super) fn move_to(&mut self, x: f32, y: f32) {
        self.segs.push(PathSeg::MoveTo(x, y));
    }

    pub(super) fn line_to(&mut self, x: f32, y: f32) {
        self.segs.push(PathSeg::LineTo(x, y));
    }

    pub(super) fn quad_to(&mut self, cx: f32, cy: f32, x: f32, y: f32) {
        self.segs.push(PathSeg::QuadTo(cx, cy, x, y));
    }

    pub(super) fn cubic_to(&mut self, c1x: f32, c1y: f32, c2x: f32, c2y: f32, x: f32, y: f32) {
        self.segs.push(PathSeg::CubicTo(c1x, c1y, c2x, c2y, x, y));
    }

    pub(super) fn close(&mut self) {
        self.segs.push(PathSeg::Close);
    }

    /// 用 4 段三次贝塞尔近似椭圆/圆（`kappa = 4 * (sqrt(2) - 1) / 3`），支持任意仿射变换。
    pub(super) fn push_ellipse(&mut self, cx: f32, cy: f32, rx: f32, ry: f32) {
        if rx <= 0.0 || ry <= 0.0 {
            return;
        }
        const KAPPA: f32 = 0.552_284_8;
        let ox = rx * KAPPA;
        let oy = ry * KAPPA;
        self.move_to(cx + rx, cy);
        self.cubic_to(cx + rx, cy + oy, cx + ox, cy + ry, cx, cy + ry);
        self.cubic_to(cx - ox, cy + ry, cx - rx, cy + oy, cx - rx, cy);
        self.cubic_to(cx - rx, cy - oy, cx - ox, cy - ry, cx, cy - ry);
        self.cubic_to(cx + ox, cy - ry, cx + rx, cy - oy, cx + rx, cy);
        self.close();
    }

    /// 圆角矩形（`rx`/`ry` 已钳制在 `[0, w/2]` 与 `[0, h/2]`）。
    pub(super) fn push_rounded_rect(&mut self, x: f32, y: f32, w: f32, h: f32, rx: f32, ry: f32) {
        if w <= 0.0 || h <= 0.0 {
            return;
        }
        let rx = rx.clamp(0.0, w * 0.5);
        let ry = ry.clamp(0.0, h * 0.5);
        if rx <= 1e-4 && ry <= 1e-4 {
            self.move_to(x, y);
            self.line_to(x + w, y);
            self.line_to(x + w, y + h);
            self.line_to(x, y + h);
            self.close();
            return;
        }
        const KAPPA: f32 = 0.552_284_8;
        let kx = rx * KAPPA;
        let ky = ry * KAPPA;
        let r = x + w;
        let b = y + h;
        self.move_to(x + rx, y);
        self.line_to(r - rx, y);
        self.cubic_to(r - rx + kx, y, r, y + ry - ky, r, y + ry);
        self.line_to(r, b - ry);
        self.cubic_to(r, b - ry + ky, r - rx + kx, b, r - rx, b);
        self.line_to(x + rx, b);
        self.cubic_to(x + rx - kx, b, x, b - ry + ky, x, b - ry);
        self.line_to(x, y + ry);
        self.cubic_to(x, y + ry - ky, x + rx - kx, y, x + rx, y);
        self.close();
    }
}

struct Cursor<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    fn new(input: &'a str) -> Self {
        Self {
            bytes: input.as_bytes(),
            pos: 0,
        }
    }

    fn skip_ws_comma(&mut self) {
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if b.is_ascii_whitespace() || b == b',' {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn peek_is_command(&self) -> bool {
        self.peek().is_some_and(|b| b.is_ascii_alphabetic())
    }

    fn read_command(&mut self) -> Option<u8> {
        self.skip_ws_comma();
        let b = self.peek()?;
        if b.is_ascii_alphabetic() {
            self.pos += 1;
            Some(b)
        } else {
            None
        }
    }

    /// 按 SVG Path 词法读取一个浮点数（允许 `.5`、`-3`、`1e-5` 及无空格紧邻后续数字）。
    fn read_number(&mut self) -> Option<f32> {
        self.skip_ws_comma();
        let start = self.pos;
        if self.pos >= self.bytes.len() {
            return None;
        }
        if matches!(self.bytes[self.pos], b'+' | b'-') {
            self.pos += 1;
        }
        let mut has_digits = false;
        while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_digit() {
            has_digits = true;
            self.pos += 1;
        }
        if self.pos < self.bytes.len() && self.bytes[self.pos] == b'.' {
            self.pos += 1;
            while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_digit() {
                has_digits = true;
                self.pos += 1;
            }
        }
        if !has_digits {
            self.pos = start;
            return None;
        }
        if self.pos < self.bytes.len() && matches!(self.bytes[self.pos], b'e' | b'E') {
            let exp_start = self.pos;
            self.pos += 1;
            if self.pos < self.bytes.len() && matches!(self.bytes[self.pos], b'+' | b'-') {
                self.pos += 1;
            }
            let mut exp_digits = false;
            while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_digit() {
                exp_digits = true;
                self.pos += 1;
            }
            if !exp_digits {
                self.pos = exp_start;
            }
        }
        let slice = std::str::from_utf8(&self.bytes[start..self.pos]).ok()?;
        let val: f32 = slice.parse().ok()?;
        val.is_finite().then_some(val)
    }

    /// 专门读取 SVG `A`/`a` 命令中的 1 位布尔标志（`0` 或 `1`），支持紧跟下一数字（如 `00-3.61`）。
    fn read_flag(&mut self) -> Option<bool> {
        self.skip_ws_comma();
        match self.peek()? {
            b'0' => {
                self.pos += 1;
                Some(false)
            }
            b'1' => {
                self.pos += 1;
                Some(true)
            }
            _ => None,
        }
    }
}

/// 解析 `<path d="...">` 为绝对坐标矢量命令序列。
pub(super) fn parse_path_d(d: &str) -> PathData {
    let mut out = PathData::default();
    let mut cur = Cursor::new(d);
    let mut cx = 0.0_f32;
    let mut cy = 0.0_f32;
    let mut sx = 0.0_f32;
    let mut sy = 0.0_f32;
    let mut last_cubic_ctrl: Option<(f32, f32)> = None;
    let mut last_quad_ctrl: Option<(f32, f32)> = None;
    let mut cmd: Option<u8> = None;

    while {
        cur.skip_ws_comma();
        cur.peek().is_some()
    } {
        if cur.peek_is_command() {
            cmd = cur.read_command();
        }
        let Some(c) = cmd else {
            break;
        };
        match c {
            b'M' | b'm' => {
                let rel = c == b'm';
                let (Some(x), Some(y)) = (cur.read_number(), cur.read_number()) else {
                    break;
                };
                let (nx, ny) = if rel { (cx + x, cy + y) } else { (x, y) };
                out.move_to(nx, ny);
                cx = nx;
                cy = ny;
                sx = nx;
                sy = ny;
                last_cubic_ctrl = None;
                last_quad_ctrl = None;
                // SVG 规范：M/m 后隐式跟随的坐标对按 L/l 处理。
                cmd = Some(if rel { b'l' } else { b'L' });
            }
            b'L' | b'l' => {
                let rel = c == b'l';
                let (Some(x), Some(y)) = (cur.read_number(), cur.read_number()) else {
                    break;
                };
                let (nx, ny) = if rel { (cx + x, cy + y) } else { (x, y) };
                out.line_to(nx, ny);
                cx = nx;
                cy = ny;
                last_cubic_ctrl = None;
                last_quad_ctrl = None;
            }
            b'H' | b'h' => {
                let rel = c == b'h';
                let Some(x) = cur.read_number() else {
                    break;
                };
                let nx = if rel { cx + x } else { x };
                out.line_to(nx, cy);
                cx = nx;
                last_cubic_ctrl = None;
                last_quad_ctrl = None;
            }
            b'V' | b'v' => {
                let rel = c == b'v';
                let Some(y) = cur.read_number() else {
                    break;
                };
                let ny = if rel { cy + y } else { y };
                out.line_to(cx, ny);
                cy = ny;
                last_cubic_ctrl = None;
                last_quad_ctrl = None;
            }
            b'C' | b'c' => {
                let rel = c == b'c';
                let (Some(x1), Some(y1), Some(x2), Some(y2), Some(x), Some(y)) = (
                    cur.read_number(),
                    cur.read_number(),
                    cur.read_number(),
                    cur.read_number(),
                    cur.read_number(),
                    cur.read_number(),
                ) else {
                    break;
                };
                let (ax1, ay1, ax2, ay2, ax, ay) = if rel {
                    (cx + x1, cy + y1, cx + x2, cy + y2, cx + x, cy + y)
                } else {
                    (x1, y1, x2, y2, x, y)
                };
                out.cubic_to(ax1, ay1, ax2, ay2, ax, ay);
                last_cubic_ctrl = Some((ax2, ay2));
                last_quad_ctrl = None;
                cx = ax;
                cy = ay;
            }
            b'S' | b's' => {
                let rel = c == b's';
                let (Some(x2), Some(y2), Some(x), Some(y)) = (
                    cur.read_number(),
                    cur.read_number(),
                    cur.read_number(),
                    cur.read_number(),
                ) else {
                    break;
                };
                let (ax1, ay1) = match last_cubic_ctrl {
                    Some((px, py)) => (2.0 * cx - px, 2.0 * cy - py),
                    None => (cx, cy),
                };
                let (ax2, ay2, ax, ay) = if rel {
                    (cx + x2, cy + y2, cx + x, cy + y)
                } else {
                    (x2, y2, x, y)
                };
                out.cubic_to(ax1, ay1, ax2, ay2, ax, ay);
                last_cubic_ctrl = Some((ax2, ay2));
                last_quad_ctrl = None;
                cx = ax;
                cy = ay;
            }
            b'Q' | b'q' => {
                let rel = c == b'q';
                let (Some(x1), Some(y1), Some(x), Some(y)) = (
                    cur.read_number(),
                    cur.read_number(),
                    cur.read_number(),
                    cur.read_number(),
                ) else {
                    break;
                };
                let (ax1, ay1, ax, ay) = if rel {
                    (cx + x1, cy + y1, cx + x, cy + y)
                } else {
                    (x1, y1, x, y)
                };
                out.quad_to(ax1, ay1, ax, ay);
                last_quad_ctrl = Some((ax1, ay1));
                last_cubic_ctrl = None;
                cx = ax;
                cy = ay;
            }
            b'T' | b't' => {
                let rel = c == b't';
                let (Some(x), Some(y)) = (cur.read_number(), cur.read_number()) else {
                    break;
                };
                let (ax1, ay1) = match last_quad_ctrl {
                    Some((px, py)) => (2.0 * cx - px, 2.0 * cy - py),
                    None => (cx, cy),
                };
                let (ax, ay) = if rel { (cx + x, cy + y) } else { (x, y) };
                out.quad_to(ax1, ay1, ax, ay);
                last_quad_ctrl = Some((ax1, ay1));
                last_cubic_ctrl = None;
                cx = ax;
                cy = ay;
            }
            b'A' | b'a' => {
                let rel = c == b'a';
                let (
                    Some(rx),
                    Some(ry),
                    Some(rot_deg),
                    Some(large_arc),
                    Some(sweep),
                    Some(x),
                    Some(y),
                ) = (
                    cur.read_number(),
                    cur.read_number(),
                    cur.read_number(),
                    cur.read_flag(),
                    cur.read_flag(),
                    cur.read_number(),
                    cur.read_number(),
                )
                else {
                    break;
                };
                let (ax, ay) = if rel { (cx + x, cy + y) } else { (x, y) };
                arc_to_cubics(
                    &mut out,
                    cx as f64,
                    cy as f64,
                    rx as f64,
                    ry as f64,
                    rot_deg as f64,
                    large_arc,
                    sweep,
                    ax as f64,
                    ay as f64,
                );
                cx = ax;
                cy = ay;
                last_cubic_ctrl = None;
                last_quad_ctrl = None;
            }
            b'Z' | b'z' => {
                out.close();
                cx = sx;
                cy = sy;
                last_cubic_ctrl = None;
                last_quad_ctrl = None;
                cmd = None;
            }
            _ => break,
        }
    }
    out
}

/// 解析 `<polyline points="...">` / `<polygon points="...">` 坐标序列。
pub(super) fn parse_points_list(points: &str, close: bool) -> PathData {
    let mut out = PathData::default();
    let mut cur = Cursor::new(points);
    let mut first = true;
    while let (Some(x), Some(y)) = (cur.read_number(), cur.read_number()) {
        if first {
            out.move_to(x, y);
            first = false;
        } else {
            out.line_to(x, y);
        }
    }
    if !first && close {
        out.close();
    }
    out
}

/// W3C SVG 1.1 Implementation Notes F.6.5 / F.6.6：端点参数化椭圆弧转 1~4 段三次贝塞尔曲线。
#[expect(
    clippy::too_many_arguments,
    reason = "matches the 7 W3C SVG elliptical arc parameters plus start coordinates"
)]
fn arc_to_cubics(
    out: &mut PathData,
    x1: f64,
    y1: f64,
    mut rx: f64,
    mut ry: f64,
    x_axis_rot_deg: f64,
    large_arc: bool,
    sweep: bool,
    x2: f64,
    y2: f64,
) {
    if (x1 - x2).abs() < 1e-9 && (y1 - y2).abs() < 1e-9 {
        return;
    }
    rx = rx.abs();
    ry = ry.abs();
    if rx < 1e-9 || ry < 1e-9 {
        out.line_to(x2 as f32, y2 as f32);
        return;
    }

    let phi = x_axis_rot_deg.to_radians();
    let (sin_phi, cos_phi) = phi.sin_cos();

    // F.6.5.1
    let dx2 = (x1 - x2) * 0.5;
    let dy2 = (y1 - y2) * 0.5;
    let x1p = cos_phi * dx2 + sin_phi * dy2;
    let y1p = -sin_phi * dx2 + cos_phi * dy2;

    // F.6.6.3 修正过小半径
    let mut rx_sq = rx * rx;
    let mut ry_sq = ry * ry;
    let x1p_sq = x1p * x1p;
    let y1p_sq = y1p * y1p;
    let lambda = x1p_sq / rx_sq + y1p_sq / ry_sq;
    if lambda > 1.0 {
        let scale = lambda.sqrt();
        rx *= scale;
        ry *= scale;
        rx_sq = rx * rx;
        ry_sq = ry * ry;
    }

    // F.6.5.2 计算圆心
    let num = (rx_sq * ry_sq - rx_sq * y1p_sq - ry_sq * x1p_sq).max(0.0);
    let den = rx_sq * y1p_sq + ry_sq * x1p_sq;
    let coef_mag = if den > 1e-18 { (num / den).sqrt() } else { 0.0 };
    let coef = if large_arc == sweep {
        -coef_mag
    } else {
        coef_mag
    };
    let cxp = coef * (rx * y1p / ry);
    let cyp = coef * (-ry * x1p / rx);

    // F.6.5.3
    let cx = cos_phi * cxp - sin_phi * cyp + (x1 + x2) * 0.5;
    let cy = sin_phi * cxp + cos_phi * cyp + (y1 + y2) * 0.5;

    // F.6.5.5 / F.6.5.6 起始角与扫掠角
    let ux = (x1p - cxp) / rx;
    let uy = (y1p - cyp) / ry;
    let vx = (-x1p - cxp) / rx;
    let vy = (-y1p - cyp) / ry;

    let theta1 = vec_angle(1.0, 0.0, ux, uy);
    let mut dtheta = vec_angle(ux, uy, vx, vy);
    if !sweep && dtheta > 0.0 {
        dtheta -= TAU;
    } else if sweep && dtheta < 0.0 {
        dtheta += TAU;
    }

    let segs = (dtheta.abs() / FRAC_PI_2).ceil().max(1.0) as usize;
    let delta = dtheta / segs as f64;
    let alpha = (4.0 / 3.0) * (delta * 0.25).tan();

    let map_pt = |px: f64, py: f64| -> (f32, f32) {
        let sx = rx * px;
        let sy = ry * py;
        let gx = cos_phi * sx - sin_phi * sy + cx;
        let gy = sin_phi * sx + cos_phi * sy + cy;
        (gx as f32, gy as f32)
    };

    for i in 0..segs {
        let t1 = theta1 + delta * i as f64;
        let t2 = t1 + delta;
        let (sin1, cos1) = t1.sin_cos();
        let (sin2, cos2) = t2.sin_cos();

        let (c1x, c1y) = map_pt(cos1 - alpha * sin1, sin1 + alpha * cos1);
        let (c2x, c2y) = map_pt(cos2 + alpha * sin2, sin2 - alpha * cos2);
        let (ex, ey) = if i + 1 == segs {
            (x2 as f32, y2 as f32)
        } else {
            map_pt(cos2, sin2)
        };
        out.cubic_to(c1x, c1y, c2x, c2y, ex, ey);
    }
}

fn vec_angle(ux: f64, uy: f64, vx: f64, vy: f64) -> f64 {
    let dot = ux * vx + uy * vy;
    let len = ((ux * ux + uy * uy) * (vx * vx + vy * vy)).sqrt();
    if len <= 1e-18 {
        return 0.0;
    }
    let ratio = (dot / len).clamp(-1.0, 1.0);
    let mut angle = ratio.acos();
    if ux * vy - uy * vx < 0.0 {
        angle = -angle;
    }
    angle.clamp(-PI, PI)
}
