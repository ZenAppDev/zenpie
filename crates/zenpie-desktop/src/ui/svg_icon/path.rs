use std::f64::consts::{FRAC_PI_2, PI, TAU};

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PathSeg {
    MoveTo(f32, f32),
    LineTo(f32, f32),
    QuadTo(f32, f32, f32, f32),
    CubicTo(f32, f32, f32, f32, f32, f32),
    Close,
}

#[derive(Debug, Clone, Default)]
pub struct PathData {
    pub segs: Vec<PathSeg>,
}

impl PathData {
    pub fn is_empty(&self) -> bool {
        self.segs.is_empty()
    }
    pub fn move_to(&mut self, x: f32, y: f32) {
        self.segs.push(PathSeg::MoveTo(x, y));
    }
    pub fn line_to(&mut self, x: f32, y: f32) {
        self.segs.push(PathSeg::LineTo(x, y));
    }
    pub fn quad_to(&mut self, cx: f32, cy: f32, x: f32, y: f32) {
        self.segs.push(PathSeg::QuadTo(cx, cy, x, y));
    }
    pub fn cubic_to(&mut self, c1x: f32, c1y: f32, c2x: f32, c2y: f32, x: f32, y: f32) {
        self.segs.push(PathSeg::CubicTo(c1x, c1y, c2x, c2y, x, y));
    }
    pub fn close(&mut self) {
        self.segs.push(PathSeg::Close);
    }

    pub fn push_ellipse(&mut self, cx: f32, cy: f32, rx: f32, ry: f32) {
        if rx <= 0.0 || ry <= 0.0 {
            return;
        }
        let (ox, oy) = (rx * 0.552_284_8, ry * 0.552_284_8);
        self.move_to(cx + rx, cy);
        self.cubic_to(cx + rx, cy + oy, cx + ox, cy + ry, cx, cy + ry);
        self.cubic_to(cx - ox, cy + ry, cx - rx, cy + oy, cx - rx, cy);
        self.cubic_to(cx - rx, cy - oy, cx - ox, cy - ry, cx, cy - ry);
        self.cubic_to(cx + ox, cy - ry, cx + rx, cy - oy, cx + rx, cy);
        self.close();
    }

    pub fn push_rounded_rect(&mut self, x: f32, y: f32, w: f32, h: f32, rx: f32, ry: f32) {
        if w <= 0.0 || h <= 0.0 {
            return;
        }
        let (rx, ry) = (rx.clamp(0.0, w * 0.5), ry.clamp(0.0, h * 0.5));
        let (r, b) = (x + w, y + h);
        if rx <= 1e-4 && ry <= 1e-4 {
            self.move_to(x, y);
            self.line_to(r, y);
            self.line_to(r, b);
            self.line_to(x, b);
            self.close();
            return;
        }
        let (kx, ky) = (rx * 0.552_284_8, ry * 0.552_284_8);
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

pub struct Cursor<'a> {
    pub bytes: &'a [u8],
    pub pos: usize,
}

impl<'a> Cursor<'a> {
    pub fn new(input: &'a str) -> Self {
        Self {
            bytes: input.as_bytes(),
            pos: 0,
        }
    }
    pub fn skip_ws_comma(&mut self) {
        while self.pos < self.bytes.len()
            && (self.bytes[self.pos].is_ascii_whitespace() || self.bytes[self.pos] == b',')
        {
            self.pos += 1;
        }
    }
    pub fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }
    pub fn peek_is_command(&self) -> bool {
        self.peek().is_some_and(|b| b.is_ascii_alphabetic())
    }
    pub fn read_command(&mut self) -> Option<u8> {
        self.skip_ws_comma();
        let b = self.peek().filter(|b| b.is_ascii_alphabetic())?;
        self.pos += 1;
        Some(b)
    }
    fn consume_digits(&mut self) -> bool {
        let start = self.pos;
        while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_digit() {
            self.pos += 1;
        }
        self.pos > start
    }
    pub fn read_number(&mut self) -> Option<f32> {
        self.skip_ws_comma();
        let start = self.pos;
        if self.pos >= self.bytes.len() {
            return None;
        }
        if matches!(self.bytes[self.pos], b'+' | b'-') {
            self.pos += 1;
        }
        let mut has_digits = self.consume_digits();
        if self.pos < self.bytes.len() && self.bytes[self.pos] == b'.' {
            self.pos += 1;
            has_digits |= self.consume_digits();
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
            if !self.consume_digits() {
                self.pos = exp_start;
            }
        }
        let val: f32 = std::str::from_utf8(&self.bytes[start..self.pos])
            .ok()?
            .parse()
            .ok()?;
        val.is_finite().then_some(val)
    }
    pub fn read_flag(&mut self) -> Option<bool> {
        self.skip_ws_comma();
        let flag = match self.peek()? {
            b'0' => false,
            b'1' => true,
            _ => return None,
        };
        self.pos += 1;
        Some(flag)
    }
}

pub fn parse_path_d(d: &str) -> PathData {
    let mut out = PathData::default();
    let mut cur = Cursor::new(d);
    let (mut cx, mut cy, mut sx, mut sy) = (0.0_f32, 0.0_f32, 0.0_f32, 0.0_f32);
    let (mut last_cubic, mut last_quad) = (None::<(f32, f32)>, None::<(f32, f32)>);
    let mut cmd = None;
    let abs = |rel: bool, base: f32, v: f32| if rel { base + v } else { v };
    let reflect = |ctrl: Option<(f32, f32)>, x: f32, y: f32| {
        ctrl.map_or((x, y), |(px, py)| (2.0 * x - px, 2.0 * y - py))
    };

    while {
        cur.skip_ws_comma();
        cur.peek().is_some()
    } {
        if cur.peek_is_command() {
            cmd = cur.read_command();
        }
        let Some(c) = cmd else { break };
        let rel = c.is_ascii_lowercase();
        match c.to_ascii_uppercase() {
            b'M' | b'L' => {
                let (Some(x), Some(y)) = (cur.read_number(), cur.read_number()) else {
                    break;
                };
                let (nx, ny) = (abs(rel, cx, x), abs(rel, cy, y));
                if c.eq_ignore_ascii_case(&b'M') {
                    out.move_to(nx, ny);
                    (sx, sy) = (nx, ny);
                    cmd = Some(if rel { b'l' } else { b'L' });
                } else {
                    out.line_to(nx, ny);
                }
                (cx, cy, last_cubic, last_quad) = (nx, ny, None, None);
            }
            b'H' => {
                let Some(x) = cur.read_number() else { break };
                cx = abs(rel, cx, x);
                out.line_to(cx, cy);
                (last_cubic, last_quad) = (None, None);
            }
            b'V' => {
                let Some(y) = cur.read_number() else { break };
                cy = abs(rel, cy, y);
                out.line_to(cx, cy);
                (last_cubic, last_quad) = (None, None);
            }
            b'C' => {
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
                let (a1x, a1y, a2x, a2y, ax, ay) = (
                    abs(rel, cx, x1),
                    abs(rel, cy, y1),
                    abs(rel, cx, x2),
                    abs(rel, cy, y2),
                    abs(rel, cx, x),
                    abs(rel, cy, y),
                );
                out.cubic_to(a1x, a1y, a2x, a2y, ax, ay);
                (last_cubic, last_quad, cx, cy) = (Some((a2x, a2y)), None, ax, ay);
            }
            b'S' => {
                let (Some(x2), Some(y2), Some(x), Some(y)) = (
                    cur.read_number(),
                    cur.read_number(),
                    cur.read_number(),
                    cur.read_number(),
                ) else {
                    break;
                };
                let (a1x, a1y) = reflect(last_cubic, cx, cy);
                let (a2x, a2y, ax, ay) = (
                    abs(rel, cx, x2),
                    abs(rel, cy, y2),
                    abs(rel, cx, x),
                    abs(rel, cy, y),
                );
                out.cubic_to(a1x, a1y, a2x, a2y, ax, ay);
                (last_cubic, last_quad, cx, cy) = (Some((a2x, a2y)), None, ax, ay);
            }
            b'Q' => {
                let (Some(x1), Some(y1), Some(x), Some(y)) = (
                    cur.read_number(),
                    cur.read_number(),
                    cur.read_number(),
                    cur.read_number(),
                ) else {
                    break;
                };
                let (a1x, a1y, ax, ay) = (
                    abs(rel, cx, x1),
                    abs(rel, cy, y1),
                    abs(rel, cx, x),
                    abs(rel, cy, y),
                );
                out.quad_to(a1x, a1y, ax, ay);
                (last_quad, last_cubic, cx, cy) = (Some((a1x, a1y)), None, ax, ay);
            }
            b'T' => {
                let (Some(x), Some(y)) = (cur.read_number(), cur.read_number()) else {
                    break;
                };
                let (a1x, a1y) = reflect(last_quad, cx, cy);
                let (ax, ay) = (abs(rel, cx, x), abs(rel, cy, y));
                out.quad_to(a1x, a1y, ax, ay);
                (last_quad, last_cubic, cx, cy) = (Some((a1x, a1y)), None, ax, ay);
            }
            b'A' => {
                let (Some(rx), Some(ry), Some(rot), Some(la), Some(sw), Some(x), Some(y)) = (
                    cur.read_number(),
                    cur.read_number(),
                    cur.read_number(),
                    cur.read_flag(),
                    cur.read_flag(),
                    cur.read_number(),
                    cur.read_number(),
                ) else {
                    break;
                };
                let (ax, ay) = (abs(rel, cx, x), abs(rel, cy, y));
                arc_to_cubics(
                    &mut out, cx as f64, cy as f64, rx as f64, ry as f64, rot as f64, la, sw,
                    ax as f64, ay as f64,
                );
                (cx, cy, last_cubic, last_quad) = (ax, ay, None, None);
            }
            b'Z' => {
                out.close();
                (cx, cy, last_cubic, last_quad, cmd) = (sx, sy, None, None, None);
            }
            _ => break,
        }
    }
    out
}

pub fn parse_points_list(points: &str, close: bool) -> PathData {
    let mut out = PathData::default();
    let mut cur = Cursor::new(points);
    let mut first = true;
    while let (Some(x), Some(y)) = (cur.read_number(), cur.read_number()) {
        if std::mem::take(&mut first) {
            out.move_to(x, y);
        } else {
            out.line_to(x, y);
        }
    }
    if !first && close {
        out.close();
    }
    out
}

#[expect(
    clippy::too_many_arguments,
    reason = "matches the 7 W3C SVG elliptical arc parameters plus start coordinates"
)]
pub fn arc_to_cubics(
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
    (rx, ry) = (rx.abs(), ry.abs());
    if rx < 1e-9 || ry < 1e-9 {
        out.line_to(x2 as f32, y2 as f32);
        return;
    }
    let (sin_phi, cos_phi) = x_axis_rot_deg.to_radians().sin_cos();
    let (dx2, dy2) = ((x1 - x2) * 0.5, (y1 - y2) * 0.5);
    let (x1p, y1p) = (
        cos_phi * dx2 + sin_phi * dy2,
        -sin_phi * dx2 + cos_phi * dy2,
    );
    let (mut rx_sq, mut ry_sq) = (rx * rx, ry * ry);
    let (x1p_sq, y1p_sq) = (x1p * x1p, y1p * y1p);
    let lambda = x1p_sq / rx_sq + y1p_sq / ry_sq;
    if lambda > 1.0 {
        let s = lambda.sqrt();
        rx *= s;
        ry *= s;
        rx_sq = rx * rx;
        ry_sq = ry * ry;
    }
    let num = (rx_sq * ry_sq - rx_sq * y1p_sq - ry_sq * x1p_sq).max(0.0);
    let den = rx_sq * y1p_sq + ry_sq * x1p_sq;
    let coef_mag = if den > 1e-18 { (num / den).sqrt() } else { 0.0 };
    let coef = if large_arc == sweep {
        -coef_mag
    } else {
        coef_mag
    };
    let (cxp, cyp) = (coef * (rx * y1p / ry), coef * (-ry * x1p / rx));
    let (cx, cy) = (
        cos_phi * cxp - sin_phi * cyp + (x1 + x2) * 0.5,
        sin_phi * cxp + cos_phi * cyp + (y1 + y2) * 0.5,
    );
    let (ux, uy, vx, vy) = (
        (x1p - cxp) / rx,
        (y1p - cyp) / ry,
        (-x1p - cxp) / rx,
        (-y1p - cyp) / ry,
    );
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
        let (sx, sy) = (rx * px, ry * py);
        (
            (cos_phi * sx - sin_phi * sy + cx) as f32,
            (sin_phi * sx + cos_phi * sy + cy) as f32,
        )
    };
    for i in 0..segs {
        let (t1, t2) = (theta1 + delta * i as f64, theta1 + delta * (i + 1) as f64);
        let ((s1, c1), (s2, c2)) = (t1.sin_cos(), t2.sin_cos());
        let (c1x, c1y) = map_pt(c1 - alpha * s1, s1 + alpha * c1);
        let (c2x, c2y) = map_pt(c2 + alpha * s2, s2 - alpha * c2);
        let (ex, ey) = if i + 1 == segs {
            (x2 as f32, y2 as f32)
        } else {
            map_pt(c2, s2)
        };
        out.cubic_to(c1x, c1y, c2x, c2y, ex, ey);
    }
}

pub fn vec_angle(ux: f64, uy: f64, vx: f64, vy: f64) -> f64 {
    let len = ((ux * ux + uy * uy) * (vx * vx + vy * vy)).sqrt();
    if len <= 1e-18 {
        return 0.0;
    }
    let angle = ((ux * vx + uy * vy) / len).clamp(-1.0, 1.0).acos();
    (if ux * vy - uy * vx < 0.0 {
        -angle
    } else {
        angle
    })
    .clamp(-PI, PI)
}
