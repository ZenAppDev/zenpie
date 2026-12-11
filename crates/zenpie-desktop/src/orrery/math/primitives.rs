//! 基础向量、曲线原语、缓动与标量数学辅助函数。

use std::f64::consts::{PI, TAU};
use std::ops::{Add, Sub};

use super::constants::{
    BACKGROUND_NOISE_MIN_PERIOD_SECS, CORE_OPERATIONAL_SCALE_RATIO, CORE_SCALE_EXPANDED_PX,
    HALFTONE_SEAM_WIDTH_PX, HANDLE_SPAN_RATIO, OPERATIONAL_SLAB_WIDTH_PX, RING_III_RADIUS_RATIO,
    STARBURST_BLOOM_SECS, STARBURST_DECAY_SECS,
};

/// 二维平面坐标/向量。
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Vec2 {
    pub x: f64,
    pub y: f64,
}

impl Vec2 {
    #[must_use]
    pub const fn new(x: f64, y: f64) -> Self {
        Self { x, y }
    }

    #[must_use]
    pub fn scale(self, k: f64) -> Self {
        Self::new(self.x * k, self.y * k)
    }

    #[must_use]
    pub fn dot(self, other: Self) -> f64 {
        self.x * other.x + self.y * other.y
    }

    #[must_use]
    pub fn length(self) -> f64 {
        self.x.hypot(self.y)
    }

    #[must_use]
    pub fn distance(self, other: Self) -> f64 {
        (self - other).length()
    }

    #[must_use]
    pub fn normalized_or(self, fallback: Self) -> Self {
        let len = self.length();
        if len > 1e-9 && len.is_finite() {
            Self::new(self.x / len, self.y / len)
        } else {
            fallback
        }
    }

    #[must_use]
    pub fn lerp(self, other: Self, t: f64) -> Self {
        Self::new(
            self.x + (other.x - self.x) * t,
            self.y + (other.y - self.y) * t,
        )
    }
}

impl Add for Vec2 {
    type Output = Self;

    fn add(self, rhs: Self) -> Self::Output {
        Self::new(self.x + rhs.x, self.y + rhs.y)
    }
}

impl Sub for Vec2 {
    type Output = Self;

    fn sub(self, rhs: Self) -> Self::Output {
        Self::new(self.x - rhs.x, self.y - rhs.y)
    }
}

/// 三维局部坐标（用于 ZenPie 点云三维摆动）。
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Vec3 {
    pub x: f64,
    pub y: f64,
    pub z: f64,
}

impl Vec3 {
    #[must_use]
    pub const fn new(x: f64, y: f64, z: f64) -> Self {
        Self { x, y, z }
    }
}

/// 三次贝塞尔曲线段。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CubicBezier2D {
    pub p0: Vec2,
    pub p1: Vec2,
    pub p2: Vec2,
    pub p3: Vec2,
}

impl CubicBezier2D {
    /// 构建水平出入口的导管连接曲线，控制柄长度严格取跨度的 `1/φ² ≈ 0.382`。
    #[must_use]
    pub fn horizontal_conduit(start: Vec2, end: Vec2) -> Self {
        let span = (end.x - start.x).abs().max(24.0);
        let handle = span * HANDLE_SPAN_RATIO;
        let sign = if end.x >= start.x { 1.0 } else { -1.0 };
        Self {
            p0: start,
            p1: Vec2::new(start.x + sign * handle, start.y),
            p2: Vec2::new(end.x - sign * handle, end.y),
            p3: end,
        }
    }

    /// 计算 `t ∈ [0, 1]` 处的曲线点。
    #[must_use]
    pub fn eval(&self, t: f64) -> Vec2 {
        let t = t.clamp(0.0, 1.0);
        let u = 1.0 - t;
        let uu = u * u;
        let tt = t * t;
        let c0 = uu * u;
        let c1 = 3.0 * uu * t;
        let c2 = 3.0 * u * tt;
        let c3 = tt * t;
        Vec2::new(
            c0 * self.p0.x + c1 * self.p1.x + c2 * self.p2.x + c3 * self.p3.x,
            c0 * self.p0.y + c1 * self.p1.y + c2 * self.p2.y + c3 * self.p3.y,
        )
    }

    /// 计算 `t ∈ [0, 1]` 处的一阶导数（切线向量）。
    #[must_use]
    pub fn tangent(&self, t: f64) -> Vec2 {
        let t = t.clamp(0.0, 1.0);
        let u = 1.0 - t;
        let d0 = (self.p1 - self.p0).scale(3.0 * u * u);
        let d1 = (self.p2 - self.p1).scale(6.0 * u * t);
        let d2 = (self.p3 - self.p2).scale(3.0 * t * t);
        d0 + d1 + d2
    }
}

/// 求解标准 CSS `cubic-bezier(x1, y1, x2, y2)` 缓动曲线值。
#[must_use]
pub fn cubic_bezier_ease(x1: f64, y1: f64, x2: f64, y2: f64, x: f64) -> f64 {
    if !x.is_finite() || x <= 0.0 {
        return 0.0;
    }
    if x >= 1.0 {
        return 1.0;
    }

    let cx = 3.0 * x1;
    let bx = 3.0 * (x2 - x1) - cx;
    let ax = 1.0 - cx - bx;

    let cy = 3.0 * y1;
    let by = 3.0 * (y2 - y1) - cy;
    let ay = 1.0 - cy - by;

    let sample_x = |u: f64| ((ax * u + bx) * u + cx) * u;
    let sample_dx = |u: f64| (3.0 * ax * u + 2.0 * bx) * u + cx;
    let sample_y = |u: f64| ((ay * u + by) * u + cy) * u;

    // 牛顿迭代求解 x(u) = x，遇到平坦斜率时退回二分保证收敛。
    let mut lo = 0.0_f64;
    let mut hi = 1.0_f64;
    let mut u = x;
    for _ in 0..10 {
        let err = sample_x(u) - x;
        if err.abs() < 1e-7 {
            return sample_y(u);
        }
        if err < 0.0 {
            lo = u;
        } else {
            hi = u;
        }
        let dx = sample_dx(u);
        if dx.abs() > 1e-6 {
            let candidate = u - err / dx;
            if candidate > lo && candidate < hi {
                u = candidate;
                continue;
            }
        }
        u = 0.5 * (lo + hi);
    }
    for _ in 0..20 {
        let err = sample_x(u) - x;
        if err.abs() < 1e-7 {
            break;
        }
        if err < 0.0 {
            lo = u;
        } else {
            hi = u;
        }
        u = 0.5 * (lo + hi);
    }
    sample_y(u)
}

/// 全局 `ease-drawer` 曲线：`cubic-bezier(0.32, 0.72, 0, 1)`（Hero 姿态切换与抽屉）。
#[must_use]
pub fn ease_drawer(t: f64) -> f64 {
    cubic_bezier_ease(0.32, 0.72, 0.0, 1.0, t)
}

/// 全局 `ease-out` 曲线：`cubic-bezier(0.23, 1, 0.32, 1)`（进场与状态反馈）。
#[must_use]
pub fn ease_out(t: f64) -> f64 {
    cubic_bezier_ease(0.23, 1.0, 0.32, 1.0, t)
}

/// 吸附坐标到设备整数像素网格。
#[must_use]
pub fn snap_to_device_pixel(coord: f64, scale_factor: f64) -> f64 {
    let sf = if scale_factor.is_finite() && scale_factor > 0.0 {
        scale_factor
    } else {
        1.0
    };
    (coord * sf).round() / sf
}

/// 计算两个经度角之间的最短有符号角差（范围 `[-π, π]`）。
#[must_use]
pub fn shortest_angle_diff_rad(a: f64, b: f64) -> f64 {
    let mut diff = (a - b).rem_euclid(TAU);
    if diff > PI {
        diff -= TAU;
    }
    diff
}

/// 星芒强度包络：140ms 绽放，随后 3s 平滑衰减。
#[must_use]
pub fn starburst_envelope(age_secs: f64) -> f64 {
    if age_secs < 0.0 {
        return 0.0;
    }
    if age_secs <= STARBURST_BLOOM_SECS {
        ease_out((age_secs / STARBURST_BLOOM_SECS).clamp(0.0, 1.0))
    } else {
        let decay_t = ((age_secs - STARBURST_BLOOM_SECS) / STARBURST_DECAY_SECS).clamp(0.0, 1.0);
        let inv = 1.0 - decay_t;
        inv * inv
    }
}

/// 缓慢背景点阵噪声（全部基波周期严格 > 20s：23s / 31s / 41s），返回 `[0.0, 1.0]`。
#[must_use]
pub fn background_noise_value(x: f64, y: f64, orbit_time_secs: f64) -> f64 {
    let w1 =
        (x * 0.011 + y * 0.007 + TAU * orbit_time_secs / BACKGROUND_NOISE_MIN_PERIOD_SECS).sin();
    let w2 = (x * 0.006 - y * 0.013 + TAU * orbit_time_secs / 31.0).cos();
    let w3 = ((x + y) * 0.0045 - TAU * orbit_time_secs / 41.0).sin();
    0.5 + 0.5 * (0.45 * w1 + 0.35 * w2 + 0.20 * w3)
}

#[inline]
pub(super) fn lerp_f64(a: f64, b: f64, t: f64) -> f64 {
    a + (b - a) * t
}

#[inline]
pub(super) fn smoothstep(edge0: f64, edge1: f64, x: f64) -> f64 {
    let denom = edge1 - edge0;
    if denom.abs() < 1e-12 {
        return if x >= edge1 { 1.0 } else { 0.0 };
    }
    let t = ((x - edge0) / denom).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

#[inline]
pub(super) fn core_k_for_morph(m: f64) -> f64 {
    let m = m.clamp(0.0, 1.0);
    1.0 + (CORE_OPERATIONAL_SCALE_RATIO - 1.0) * m
}

#[inline]
pub(super) fn ez_for_morph(m: f64) -> f64 {
    let m = m.clamp(0.0, 1.0);
    0.34 + (0.05 - 0.34) * m
}

#[inline]
pub(super) fn tk_for_morph(m: f64) -> f64 {
    let m = m.clamp(0.0, 1.0);
    0.92 + (0.12 - 0.92) * m
}

#[inline]
pub(super) fn plate_x_for_morph(m: f64) -> f64 {
    let m = m.clamp(0.0, 1.0);
    -HALFTONE_SEAM_WIDTH_PX + (OPERATIONAL_SLAB_WIDTH_PX + HALFTONE_SEAM_WIDTH_PX) * m
}

#[inline]
pub(super) fn orrery_center(viewport_width: f64, hero_height: f64, _m: f64) -> Vec2 {
    let cx = (viewport_width * 0.545).round();
    let cy = hero_height * 0.5;
    Vec2::new(cx, cy)
}

#[inline]
pub(super) fn ring_base_radius_px(viewport_width: f64, _m: f64) -> f64 {
    let a3 = (viewport_width * 0.33).clamp(240.0, 420.0);
    a3 / RING_III_RADIUS_RATIO
}

#[inline]
pub(super) fn core_scale_for_morph(m: f64) -> f64 {
    CORE_SCALE_EXPANDED_PX * core_k_for_morph(m)
}

#[inline]
pub(super) fn fnv1a_hash(text: &str) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for byte in text.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

#[inline]
pub(super) fn deterministic_unit(seed: u64, salt: u64) -> f64 {
    let mut x = seed.wrapping_add(salt.wrapping_mul(0x9e37_79b9_7f4a_7c15));
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^= x >> 31;
    ((x >> 11) as f64) / ((1_u64 << 53) as f64)
}
