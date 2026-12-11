//! 天体仪（Orrery）纯 Rust 数学仿真与几何引擎。
//!
//! 严格按照 `docs/specs/orrery.md` 与 `DESIGN.md` 实现，不依赖任何 GPUI 绘制 API，
//! 供渲染层（`canvas()`）按帧投影并直接消费：
//!
//! - **1:2:4 拉普拉斯共振**（`120s / 240s / 480s`）与开普勒第三定律半径比（`1 : 1.587 : 2.520`）
//! - **纪元刻度对齐检测**（3° 内出现，0° 最亮；I/II 每 240s 对齐，I/III 每 160s 对齐）
//! - **黄金角排布**（`137.507764°`）：II 环粒子带与 II/III 环工具星点，新增对象永不移动已有对象
//! - **仅显示激活对象**：未接管 Agent、未被使用的密钥池/工具不进入场景；停用 Key 仅计入 `可用/总数`
//! - **可点击对象不漂移**：Agent 固定在西侧子午弧，模型密钥池在 I 环 36° 等距处仅作 ≤ ±1.6° 天平动
//! - **ZenPie 点云核心**：直接由品牌 SVG 路径采样，含三维摆动（±0.40 rad/17s、±0.07 rad/29s）与动态导管出入口锚点
//! - **连续请求路由与有向点阵涟漪**：引力井加速、200ms 斜穿核心、减速入轨、等角螺线预测拦截；
//!   10px 网格点阵、设备像素吸附、1/1.5/2px 三档方点、`cos²..cos³` 前向能量与 6% 背后余波、72ms 1.3× 弓形波、引力透镜与 >20s 背景噪声
//! - **双镜头姿态与开场凝聚**：展开（344px, 20°）↔ 操作（86px, 赤道平视 + 176px 实面 + 132px 半色调过渡带），
//!   `ease-drawer`（收起 360ms / 展开 440ms），1.8s 一次性开场，完整 `reduced_motion` 静止/直切支持

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::f64::consts::{GOLDEN_RATIO, PI, TAU};
use std::ops::{Add, Sub};

// ============================================================================
// 数学常量与规格参数
// ============================================================================

/// 黄金比 `φ = (1 + √5) / 2`。
pub const PHI: f64 = GOLDEN_RATIO;

/// 黄金角（度）：`360° × (1 - 1/φ) ≈ 137.507764°`。
pub const GOLDEN_ANGLE_DEG: f64 = 137.507_764_050_037_85;

/// 黄金角（弧度）。
pub const GOLDEN_ANGLE_RAD: f64 = GOLDEN_ANGLE_DEG * PI / 180.0;

/// 路由曲线两端控制柄长度相对跨度的比例：`1 / φ² ≈ 0.382`。
pub const HANDLE_SPAN_RATIO: f64 = 1.0 / (PHI * PHI);

/// I 环（模型）公转周期（秒）。
pub const RING_I_PERIOD_SECS: f64 = 120.0;

/// II 环（MCP 与联网工具）公转周期（秒）。
pub const RING_II_PERIOD_SECS: f64 = 240.0;

/// III 环（Skills 与 CLI）公转周期（秒）。
pub const RING_III_PERIOD_SECS: f64 = 480.0;

/// I 环半径基准比（开普勒第三定律 `T^(2/3)`）。
pub const RING_I_RADIUS_RATIO: f64 = 1.0;

/// II 环半径比：`2^(2/3) ≈ 1.5874`。
pub const RING_II_RADIUS_RATIO: f64 = 1.587_401_051_968_199_4;

/// III 环半径比：`4^(2/3) ≈ 2.5198`。
pub const RING_III_RADIUS_RATIO: f64 = 2.519_842_099_789_746_4;

/// 纪元刻度经度差在此阈值（度）以内时出现对齐线。
pub const ALIGNMENT_THRESHOLD_DEG: f64 = 3.0;

/// I 环初始纪元经度偏移（度，与 HTML 原型 `74°` 一致，使首次合相落在正前方开阔天区）。
pub const RING_I_EPOCH_OFFSET_DEG: f64 = 74.0;

/// 首次 I–II 环纪元对齐时刻（秒，此后按 240s 周期对齐）。
pub const RING_I_II_FIRST_ALIGNMENT_SECS: f64 = 12.0;

/// 首次 I–III 环纪元对齐时刻（秒，此后按 160s 周期对齐）。
pub const RING_I_III_FIRST_ALIGNMENT_SECS: f64 = 34.0;

/// I 环模型密钥池等距排布间隔（度，`cos 36° = φ/2`）。
pub const POOL_SPACING_DEG: f64 = 36.0;

/// I 环模型密钥池天平动最大幅度（度）。
pub const POOL_LIBRATION_MAX_DEG: f64 = 1.6;

/// API Key 卫星公转周期范围（秒）。
pub const KEY_SATELLITE_MIN_PERIOD_SECS: f64 = 11.0;
pub const KEY_SATELLITE_MAX_PERIOD_SECS: f64 = 19.0;

/// ZenPie 点云绕竖轴摆动幅度（rad）与周期（秒）。
pub const CORE_SWAY_Y_MAX_RAD: f64 = 0.40;
pub const CORE_SWAY_Y_PERIOD_SECS: f64 = 17.0;

/// ZenPie 点云绕横轴摆动幅度（rad）与周期（秒）。
pub const CORE_SWAY_X_MAX_RAD: f64 = 0.07;
pub const CORE_SWAY_X_PERIOD_SECS: f64 = 29.0;

/// 展开态 Hero 高度（px）。
pub const HERO_HEIGHT_EXPANDED_PX: f64 = 344.0;

/// 操作态 Hero 高度（px）。
pub const HERO_HEIGHT_OPERATIONAL_PX: f64 = 86.0;

/// 展开态镜头俯视角（度）。
pub const TILT_EXPANDED_DEG: f64 = 20.0;

/// 操作态镜头俯视角（接近赤道平视，度）。
pub const TILT_OPERATIONAL_DEG: f64 = 2.0;

/// 收起动画时长（秒，360ms）。
pub const COLLAPSE_DURATION_SECS: f64 = 0.360;

/// 展开动画时长（秒，440ms）。
pub const EXPAND_DURATION_SECS: f64 = 0.440;

/// 操作态左侧实材质仪表底板固定宽度（px）。
pub const OPERATIONAL_SLAB_WIDTH_PX: f64 = 176.0;

/// 操作态实与虚半色调过渡带固定宽度（px）。
pub const HALFTONE_SEAM_WIDTH_PX: f64 = 132.0;

/// 对象激活或停用的淡入/淡出与等距重排时长（秒，约 300ms）。
pub const ACTIVATION_TRANSITION_SECS: f64 = 0.300;

/// 请求斜穿 ZenPie 标志的时长（秒，200ms）。
pub const CORE_TRAVERSAL_SECS: f64 = 0.200;

/// 只到模型的路由总时长：展开态 2100ms，操作态 1500ms。
pub const ROUTE_MODEL_EXPANDED_SECS: f64 = 2.100;
pub const ROUTE_MODEL_OPERATIONAL_SECS: f64 = 1.500;

/// 到外环工具的路由总时长：3400ms。
pub const ROUTE_TOOL_SECS: f64 = 3.400;

/// 工具星芒绽放时长（140ms）与衰减时长（3s）。
pub const STARBURST_BLOOM_SECS: f64 = 0.140;
pub const STARBURST_DECAY_SECS: f64 = 3.000;

/// 开场凝聚总时长（1.8s）与点云凝聚完成时刻（1.7s）。
pub const STARTUP_CORE_CONDENSE_SECS: f64 = 1.700;
pub const STARTUP_TOTAL_SECS: f64 = 1.800;

/// 飞行中弓形波发射周期（72ms）与波速相对光点速度倍率（1.3×）。
pub const BOW_WAVE_INTERVAL_SECS: f64 = 0.072;
pub const BOW_WAVE_SPEED_MULTIPLIER: f64 = 1.3;

/// 有向涟漪背后保留能量比例（6%）与前向余弦指数（cos²..cos³ 区间内取 2.5）。
pub const RIPPLE_BACKWARD_ENERGY: f64 = 0.06;
pub const RIPPLE_FORWARD_EXPONENT: f64 = 2.5;

/// 点阵测量网格间距（px）。
pub const DOT_GRID_SPACING_PX: f64 = 10.0;

/// 背景噪声最短起伏周期（秒，严格大于 20s）。
pub const BACKGROUND_NOISE_MIN_PERIOD_SECS: f64 = 23.0;

/// II 环粒子带粒子数量（黄金角排布，360 颗）。
pub const RING_II_PARTICLE_COUNT: usize = 360;

/// 三环轨道倾角（度）：I 环 0°、II 环 +10°、III 环 -6°。
pub const RING_I_INCLINATION_DEG: f64 = 0.0;
pub const RING_II_INCLINATION_DEG: f64 = 10.0;
pub const RING_III_INCLINATION_DEG: f64 = -6.0;

/// 三环工具起始经度基角（度，1:1 对齐 `zenpie-orrery.html:1728-1731`）：
/// I 环 0°、II 环 -46°、III 环 +112°。
pub const RING_I_BASE_DEG: f64 = 0.0;
pub const RING_II_BASE_DEG: f64 = -46.0;
pub const RING_III_BASE_DEG: f64 = 112.0;

/// ZenPie 核心展开态基准半径缩放（px）及操作态缩放比例（0.44×）。
pub const CORE_SCALE_EXPANDED_PX: f64 = 24.5;
pub const CORE_OPERATIONAL_SCALE_RATIO: f64 = 0.44;

// ============================================================================
// 组件局部色板（来自 docs/specs/orrery.md §3，不进入全局 token）
// ============================================================================

/// 线性 RGBA 颜色值（各分量 `0.0..=1.0`）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RgbaColor {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

impl RgbaColor {
    #[must_use]
    pub const fn new(r: f32, g: f32, b: f32, a: f32) -> Self {
        Self { r, g, b, a }
    }

    #[must_use]
    pub const fn from_rgb_u8(r: u8, g: u8, b: u8, a: f32) -> Self {
        Self {
            r: r as f32 / 255.0,
            g: g as f32 / 255.0,
            b: b as f32 / 255.0,
            a,
        }
    }
}

/// 天体仪独有色板（浅色/深色两套，仅限天体仪渲染使用）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OrreryPalette {
    pub grid_dot: RgbaColor,
    pub ring_back: RgbaColor,
    pub ring_mid: RgbaColor,
    pub ring_front: RgbaColor,
    pub ring_spec: RgbaColor,
    pub star: RgbaColor,
    pub backdrop_center: RgbaColor,
    pub backdrop_mid: RgbaColor,
    pub backdrop_mid_stop: f32,
    pub backdrop_edge: RgbaColor,
    pub backdrop_ellipse_width_ratio: f32,
    pub backdrop_ellipse_height_ratio: f32,
    pub backdrop_center_x_ratio: f32,
}

impl OrreryPalette {
    /// 浅色主题天体仪局部色板。
    #[must_use]
    pub const fn light() -> Self {
        Self {
            grid_dot: RgbaColor::new(0.0, 0.0, 0.0, 0.085),
            ring_back: RgbaColor::new(0.0, 0.0, 0.0, 0.055),
            ring_mid: RgbaColor::new(0.0, 0.0, 0.0, 0.13),
            ring_front: RgbaColor::new(0.0, 0.0, 0.0, 0.28),
            ring_spec: RgbaColor::new(0.0, 0.0, 0.0, 0.36),
            star: RgbaColor::from_rgb_u8(0x2F, 0x9E, 0x82, 1.0),
            backdrop_center: RgbaColor::from_rgb_u8(0xFF, 0xFF, 0xFF, 1.0),
            backdrop_mid: RgbaColor::from_rgb_u8(0xF5, 0xF5, 0xF6, 1.0),
            backdrop_mid_stop: 0.54,
            backdrop_edge: RgbaColor::from_rgb_u8(0xEC, 0xEC, 0xEE, 1.0),
            backdrop_ellipse_width_ratio: 0.64,
            backdrop_ellipse_height_ratio: 0.95,
            backdrop_center_x_ratio: 0.54,
        }
    }

    /// 深色主题天体仪局部色板。
    #[must_use]
    pub const fn dark() -> Self {
        Self {
            grid_dot: RgbaColor::new(1.0, 1.0, 1.0, 0.075),
            ring_back: RgbaColor::new(1.0, 1.0, 1.0, 0.06),
            ring_mid: RgbaColor::new(1.0, 1.0, 1.0, 0.14),
            ring_front: RgbaColor::new(1.0, 1.0, 1.0, 0.32),
            ring_spec: RgbaColor::new(1.0, 1.0, 1.0, 0.44),
            star: RgbaColor::from_rgb_u8(0x7C, 0xE3, 0xC6, 1.0),
            backdrop_center: RgbaColor::from_rgb_u8(0x14, 0x14, 0x18, 1.0),
            backdrop_mid: RgbaColor::from_rgb_u8(0x07, 0x07, 0x09, 1.0),
            backdrop_mid_stop: 0.52,
            backdrop_edge: RgbaColor::from_rgb_u8(0x02, 0x02, 0x03, 1.0),
            backdrop_ellipse_width_ratio: 0.64,
            backdrop_ellipse_height_ratio: 0.95,
            backdrop_center_x_ratio: 0.54,
        }
    }

    /// 按归一化画布坐标 `(u, v) ∈ [0, 1]²` 采样精确的径向椭圆大气色 `G(u, v)`。
    ///
    /// 与离屏 2× Retina 底图共享同一椭圆方程，确保 32 帧呼吸光罩在空白背景处满足
    /// `mix(G, G, a) == G`，无任何色带或边界伪影。
    #[must_use]
    pub fn sample_backdrop_rgba_uv(&self, u: f64, v: f64) -> RgbaColor {
        let rx = f64::from(self.backdrop_ellipse_width_ratio).max(1e-4);
        let ry = f64::from(self.backdrop_ellipse_height_ratio).max(1e-4);
        let nx = (u - f64::from(self.backdrop_center_x_ratio)) / rx;
        let ny = (v - 0.50) / ry;
        let r_norm = (nx.hypot(ny) as f32).clamp(0.0, 1.0);
        let mid_stop = self.backdrop_mid_stop.clamp(0.1, 0.9);
        if r_norm <= mid_stop {
            let t = (r_norm / mid_stop).clamp(0.0, 1.0);
            RgbaColor::new(
                self.backdrop_center.r + (self.backdrop_mid.r - self.backdrop_center.r) * t,
                self.backdrop_center.g + (self.backdrop_mid.g - self.backdrop_center.g) * t,
                self.backdrop_center.b + (self.backdrop_mid.b - self.backdrop_center.b) * t,
                1.0,
            )
        } else {
            let t = ((r_norm - mid_stop) / (1.0 - mid_stop)).clamp(0.0, 1.0);
            RgbaColor::new(
                self.backdrop_mid.r + (self.backdrop_edge.r - self.backdrop_mid.r) * t,
                self.backdrop_mid.g + (self.backdrop_edge.g - self.backdrop_mid.g) * t,
                self.backdrop_mid.b + (self.backdrop_edge.b - self.backdrop_mid.b) * t,
                1.0,
            )
        }
    }

    /// 按归一化画布坐标 `(u, v) ∈ [0, 1]²` 采样精确的径向椭圆大气 sRGB 字节值 `[r, g, b]`。
    #[must_use]
    pub fn sample_backdrop_rgb_u8_uv(&self, u: f64, v: f64) -> [u8; 3] {
        let c = self.sample_backdrop_rgba_uv(u, v);
        [
            (c.r * 255.0).round().clamp(0.0, 255.0) as u8,
            (c.g * 255.0).round().clamp(0.0, 255.0) as u8,
            (c.b * 255.0).round().clamp(0.0, 255.0) as u8,
        ]
    }
}

// ============================================================================
// 基础向量与曲线原语
// ============================================================================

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

// ============================================================================
// 三环与拉普拉斯共振
// ============================================================================

/// 天体仪三个同心环。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum RingId {
    /// I 环：模型密钥池（120s，半径比 1.0）。
    RingI,
    /// II 环：MCP 与联网工具（240s，半径比 2^(2/3) ≈ 1.587，黄金角粒子带）。
    RingII,
    /// III 环：Skills 与 CLI（480s，半径比 4^(2/3) ≈ 2.520）。
    RingIII,
}

impl RingId {
    pub const ALL: [RingId; 3] = [RingId::RingI, RingId::RingII, RingId::RingIII];

    /// 公转周期（秒），严格满足 1:2:4 拉普拉斯共振。
    #[must_use]
    pub const fn period_secs(self) -> f64 {
        match self {
            RingId::RingI => RING_I_PERIOD_SECS,
            RingId::RingII => RING_II_PERIOD_SECS,
            RingId::RingIII => RING_III_PERIOD_SECS,
        }
    }

    /// 开普勒第三定律半径比（`R ∝ T^(2/3)`）。
    #[must_use]
    pub const fn radius_ratio(self) -> f64 {
        match self {
            RingId::RingI => RING_I_RADIUS_RATIO,
            RingId::RingII => RING_II_RADIUS_RATIO,
            RingId::RingIII => RING_III_RADIUS_RATIO,
        }
    }

    /// 环的三维轨道倾角（度）：I 环 0°、II 环 +10°、III 环 -6°。
    #[must_use]
    pub const fn inclination_deg(self) -> f64 {
        match self {
            RingId::RingI => RING_I_INCLINATION_DEG,
            RingId::RingII => RING_II_INCLINATION_DEG,
            RingId::RingIII => RING_III_INCLINATION_DEG,
        }
    }

    /// 环的工具起始经度基角（度，1:1 对齐 `zenpie-orrery.html:1728-1731`）：0° / -46° / +112°。
    #[must_use]
    pub const fn base_deg(self) -> f64 {
        match self {
            RingId::RingI => RING_I_BASE_DEG,
            RingId::RingII => RING_II_BASE_DEG,
            RingId::RingIII => RING_III_BASE_DEG,
        }
    }

    /// 工具星点在时刻 `orbit_time_secs` 的真实经度（rad，`[0, 2π)`），
    /// 1:1 匹配 `zenpie-orrery.html:1971` 的 `starTheta(s, T)`：
    /// `base_deg.to_radians() + golden_index * GOLDEN_ANGLE_RAD + angular_velocity * orbit_time_secs`。
    #[must_use]
    pub fn tool_longitude_rad(self, golden_index: usize, orbit_time_secs: f64) -> f64 {
        (self.base_deg().to_radians()
            + (golden_index as f64) * GOLDEN_ANGLE_RAD
            + self.angular_velocity() * orbit_time_secs)
            .rem_euclid(TAU)
    }

    /// 角速度（rad/s）。
    #[must_use]
    pub const fn angular_velocity(self) -> f64 {
        TAU / self.period_secs()
    }

    /// 初始纪元经度偏移（rad，与 HTML 原型 `zenpie-orrery.html:1733-1738` 对齐）。
    ///
    /// 使 I–II 环首次在 `t ≈ 12s` 对齐（周期 240s），I–III 环首次在 `t ≈ 34s` 对齐（周期 160s）。
    #[must_use]
    pub const fn epoch_offset_rad(self) -> f64 {
        let r1_epoch = RING_I_EPOCH_OFFSET_DEG * PI / 180.0;
        let w1 = TAU / RING_I_PERIOD_SECS;
        match self {
            RingId::RingI => r1_epoch,
            RingId::RingII => {
                r1_epoch + (w1 - TAU / RING_II_PERIOD_SECS) * RING_I_II_FIRST_ALIGNMENT_SECS
            }
            RingId::RingIII => {
                r1_epoch + (w1 - TAU / RING_III_PERIOD_SECS) * RING_I_III_FIRST_ALIGNMENT_SECS
            }
        }
    }

    /// 给定轨道仿真时间 `orbit_time_secs` 时的纪元刻度经度（rad，`[0, 2π)`）。
    #[must_use]
    pub fn epoch_longitude_rad(self, orbit_time_secs: f64) -> f64 {
        (self.epoch_offset_rad() + self.angular_velocity() * orbit_time_secs).rem_euclid(TAU)
    }
}

/// 两个环的纪元刻度对齐事件（经度差 ≤ 3° 时出现，0° 时强度 1.0）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AlignmentLine {
    pub inner: RingId,
    pub outer: RingId,
    /// 对齐经度（两环纪元经度的角中点，rad）。
    pub longitude_rad: f64,
    /// 当前经度差绝对值（度，`0.0..=3.0`）。
    pub delta_deg: f64,
    /// 对齐线亮度（`0.0..=1.0`，0° 时为 `1.0`）。
    pub intensity: f64,
    /// 投影后的起点（核心中心）。
    pub start: Vec2,
    /// 投影后的终点（外环对齐经度处）。
    pub end: Vec2,
}

/// 环上的一条刻度线。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RingTick {
    pub longitude_rad: f64,
    pub is_epoch: bool,
    pub is_major: bool,
    pub inner_point: Vec2,
    pub outer_point: Vec2,
    /// 深度因子（`[-1, 1]`，负值在核心后方，正值在核心前方）。
    pub depth: f64,
}

/// II 环粒子带中的单个粒子（按黄金角排布）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RingIIParticle {
    pub index: usize,
    pub longitude_rad: f64,
    pub position: Vec2,
    /// 深度因子（`[-1, 1]`）。
    pub depth: f64,
    pub size: DotSize,
}

/// 单环投影快照。
#[derive(Debug, Clone, PartialEq)]
pub struct RingSnapshot {
    pub id: RingId,
    /// 环的三维真实半径（px）。
    pub radius: f64,
    /// 环的轨道倾角（度：I 环 0°、II 环 +10°、III 环 -6°）。
    pub inclination_deg: f64,
    pub radius_x: f64,
    pub radius_y: f64,
    pub epoch_longitude_rad: f64,
    /// 开场期间沿圆周逐段描出的进度（`0.0..=1.0`）。
    pub draw_progress: f64,
    /// 是否绘制连续环线（I 环、III 环为 true；II 环为粒子带，不画线）。
    pub has_stroke: bool,
    pub ticks: Vec<RingTick>,
    pub particles: Vec<RingIIParticle>,
}

/// 将三维倾角圆轨道上一点按当前镜头参数 `(ez, tk)` 投影到屏幕坐标。
///
/// 返回 `(屏幕坐标, 归一化深度 z/R ∈ [-1, 1], 世界坐标 Vec3)`。
#[must_use]
pub fn ring_point_3d(
    center: Vec2,
    radius: f64,
    inc_deg: f64,
    longitude_rad: f64,
    ez: f64,
    tk: f64,
) -> (Vec2, f64, Vec3) {
    let (st, ct) = longitude_rad.sin_cos();
    let (si, ci) = inc_deg.to_radians().sin_cos();
    let x = radius * ct * ci;
    let yw = radius * ct * si;
    let z = radius * st;
    let screen = Vec2::new(center.x + x, center.y + z * ez - yw * tk);
    (screen, st, Vec3::new(x, yw, z))
}

/// 计算指定时刻的所有纪元对齐线（未投影端点，端点由 `project_frame` 填充）。
#[must_use]
pub fn detect_alignments(orbit_time_secs: f64) -> Vec<AlignmentLine> {
    let pairs = [
        (RingId::RingI, RingId::RingII),
        (RingId::RingI, RingId::RingIII),
        (RingId::RingII, RingId::RingIII),
    ];
    let mut out = Vec::new();
    for (inner, outer) in pairs {
        let lon_a = inner.epoch_longitude_rad(orbit_time_secs);
        let lon_b = outer.epoch_longitude_rad(orbit_time_secs);
        let diff = shortest_angle_diff_rad(lon_a, lon_b);
        let delta_deg = diff.abs().to_degrees();
        if delta_deg <= ALIGNMENT_THRESHOLD_DEG {
            let mid = (lon_b + 0.5 * diff).rem_euclid(TAU);
            let norm = 1.0 - (delta_deg / ALIGNMENT_THRESHOLD_DEG);
            out.push(AlignmentLine {
                inner,
                outer,
                longitude_rad: mid,
                delta_deg,
                intensity: norm * norm,
                start: Vec2::default(),
                end: Vec2::default(),
            });
        }
    }
    out
}

/// 计算第 `index` 个黄金角排布项的基础经度（rad）。
///
/// 该函数仅依赖 `index`，因此在末尾新增工具或粒子时，已有对象的经度严格不变。
#[must_use]
pub fn golden_angle_longitude_rad(index: usize) -> f64 {
    ((index as f64) * GOLDEN_ANGLE_RAD).rem_euclid(TAU)
}

// ============================================================================
// ZenPie 品牌点云核心（直接由 assets/brand/svg/symbol/zenpie-symbol-mono-ink.svg 推导）
// ============================================================================

/// ZenPie 标志上下两块折面。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CorePiece {
    Upper,
    Lower,
}

/// ZenPie 点云中的单个局部采样点（启动时生成一次，逐帧仅做三维旋转与投影）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CorePointSample {
    /// 归一化局部三维坐标（约 `[-1, 1]`）。
    pub local: Vec3,
    /// 开场凝聚起始时刻在点阵上的散落偏移（局部归一化单位）。
    pub scatter_offset: Vec2,
    /// 逐点错峰延迟（`0.0..=0.55`）。
    pub condense_delay: f64,
    /// 是否属于暗折面（2 块暗折面 0.46 alpha / -15 z，2 块实折面 0.96 alpha / +15 z）。
    pub dim: bool,
    /// 3×3 超采样覆盖率（`0.2..=1.0`）。
    pub coverage: f64,
    /// 确定性种子（用于开场点阵散落位置）。
    pub seed: f64,
    pub piece: CorePiece,
}

/// 投影到屏幕空间的 ZenPie 核心点。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CorePointProjected {
    pub position: Vec2,
    pub depth: f64,
    /// 基础透明度（含暗/实折面对比、斜向高光带、开场凝聚与三维前后深度微调）。
    pub alpha: f64,
    /// 请求斜穿标志时点亮的光强（`0.0..=1.0`）。
    pub illumination: f64,
    /// 斜穿请求对应的状态色语义。
    pub tint: NodeStatus,
    /// 是否属于暗折面。
    pub dim: bool,
    /// 实际绘制方点边长（px，按覆盖率与缩放微调）。
    pub render_size_px: f64,
    pub size: DotSize,
}

/// 品牌符号 256×256 画布归一化基准（来自 `zenpie-symbol-mono-ink.svg`）。
const MARK_CENTER_X: f64 = 128.0;
const MARK_CENTER_Y: f64 = 128.2;
const MARK_HALF_EXTENT: f64 = 107.1;

/// 实折面相对暗折面的 Z 轴浮起偏移（SVG 单位 ±15，归一化后 ±0.140）。
const LOGO_LZ_NORMALIZED: f64 = 15.0 / MARK_HALF_EXTENT;

/// 入口导管（标志左下方竖向实心带外沿：`x = 29, y ∈ [152, 183]`）。
const ENTRY_EDGE_SVG_X: f64 = 29.0;
const ENTRY_EDGE_SVG_Y_TOP: f64 = 152.0;
const ENTRY_EDGE_SVG_Y_BOTTOM: f64 = 183.0;

/// 出口导管（标志右上方竖向实心带外沿：`x = 227, y ∈ [86, 144]`）。
const EXIT_EDGE_SVG_X: f64 = 227.0;
const EXIT_EDGE_SVG_Y_TOP: f64 = 86.0;
const EXIT_EDGE_SVG_Y_BOTTOM: f64 = 144.0;

/// ZenPie 点云核心模型。
#[derive(Debug, Clone)]
pub struct ZenPiePointCloud {
    samples: Vec<CorePointSample>,
}

impl Default for ZenPiePointCloud {
    fn default() -> Self {
        Self::generate()
    }
}

impl ZenPiePointCloud {
    /// 由 ZenPie 品牌 4 条折面 SVG 路径（2 暗面 + 2 实面）按 `step = 6.6` 与 3×3 超采样一次性生成点云。
    #[must_use]
    pub fn generate() -> Self {
        let facets: [(Vec<Vec2>, bool, CorePiece); 4] = [
            (sample_upper_dim_polygon(), true, CorePiece::Upper),
            (sample_upper_solid_polygon(), false, CorePiece::Upper),
            (sample_lower_dim_polygon(), true, CorePiece::Lower),
            (sample_lower_solid_polygon(), false, CorePiece::Lower),
        ];

        let mut samples = Vec::with_capacity(560);
        let step = 6.6_f64;
        let sub_offsets = [-0.33_f64, 0.0, 0.33];
        let mut idx = 0usize;

        let mut y = 14.0;
        while y <= 242.0 {
            let mut x = 26.0;
            while x <= 230.0 {
                let mut hits = 0u32;
                let mut hit_facet: Option<(bool, CorePiece)> = None;

                for &sy in &sub_offsets {
                    for &sx in &sub_offsets {
                        let probe = Vec2::new(x + sx * step, y + sy * step);
                        for (poly, is_dim, piece) in &facets {
                            if point_in_polygon(probe, poly) {
                                hits += 1;
                                if hit_facet.is_none() {
                                    hit_facet = Some((*is_dim, *piece));
                                }
                                break;
                            }
                        }
                    }
                }

                let coverage = f64::from(hits) / 9.0;
                if coverage >= 0.2
                    && let Some((dim, piece)) = hit_facet
                {
                    let nx = (x - MARK_CENTER_X) / MARK_HALF_EXTENT;
                    let ny = (y - MARK_CENTER_Y) / MARK_HALF_EXTENT;
                    let nz = if dim {
                        -LOGO_LZ_NORMALIZED
                    } else {
                        LOGO_LZ_NORMALIZED
                    };
                    let seed = deterministic_unit(
                        ((x * 100.0).round() as u64).wrapping_mul(31)
                            ^ ((y * 100.0).round() as u64).wrapping_mul(77),
                        19,
                    );
                    let scatter_angle = golden_angle_longitude_rad(idx);
                    let scatter_r = 1.6 + 2.4 * deterministic_unit(idx as u64, 17);
                    let scatter_offset = Vec2::new(
                        scatter_r * scatter_angle.cos(),
                        scatter_r * scatter_angle.sin(),
                    );
                    let condense_delay = 0.08 + 0.42 * seed;

                    samples.push(CorePointSample {
                        local: Vec3::new(nx, ny, nz),
                        scatter_offset,
                        condense_delay,
                        dim,
                        coverage,
                        seed,
                        piece,
                    });
                    idx += 1;
                }
                x += step;
            }
            y += step;
        }

        Self { samples }
    }

    /// 静态点云采样点集合。
    #[must_use]
    pub fn samples(&self) -> &[CorePointSample] {
        &self.samples
    }

    /// 标志在时刻 `t` 的三维摆动欧拉角 `(rot_y_vertical, rot_x_horizontal)`（rad）。
    #[must_use]
    pub fn sway_angles(time_secs: f64, reduced_motion: bool) -> (f64, f64) {
        if reduced_motion {
            return (0.0, 0.0);
        }
        let rot_y = CORE_SWAY_Y_MAX_RAD * (TAU * time_secs / CORE_SWAY_Y_PERIOD_SECS).sin();
        let rot_x = CORE_SWAY_X_MAX_RAD * (TAU * time_secs / CORE_SWAY_X_PERIOD_SECS).sin();
        (rot_y, rot_x)
    }

    /// 入口边缘（左下方竖向实心带外沿）第 `slot / count` 个等距局部三维锚点。
    #[must_use]
    pub fn entry_anchor_local(slot: f64, count: usize) -> Vec3 {
        let frac = distributed_edge_fraction(slot, count);
        let svg_y = ENTRY_EDGE_SVG_Y_TOP + (ENTRY_EDGE_SVG_Y_BOTTOM - ENTRY_EDGE_SVG_Y_TOP) * frac;
        let nx = (ENTRY_EDGE_SVG_X - MARK_CENTER_X) / MARK_HALF_EXTENT;
        let ny = (svg_y - MARK_CENTER_Y) / MARK_HALF_EXTENT;
        Vec3::new(nx, ny, LOGO_LZ_NORMALIZED)
    }

    /// 出口边缘（右上方竖向实心带外沿）第 `slot / count` 个等距局部三维锚点。
    #[must_use]
    pub fn exit_anchor_local(slot: f64, count: usize) -> Vec3 {
        let frac = distributed_edge_fraction(slot, count);
        let svg_y = EXIT_EDGE_SVG_Y_TOP + (EXIT_EDGE_SVG_Y_BOTTOM - EXIT_EDGE_SVG_Y_TOP) * frac;
        let nx = (EXIT_EDGE_SVG_X - MARK_CENTER_X) / MARK_HALF_EXTENT;
        let ny = (svg_y - MARK_CENTER_Y) / MARK_HALF_EXTENT;
        Vec3::new(nx, ny, LOGO_LZ_NORMALIZED)
    }

    /// 将局部三维点绕 Y（竖轴）与 X（横轴）旋转并投影到屏幕坐标。
    #[must_use]
    pub fn project_local(
        local: Vec3,
        center: Vec2,
        scale_px: f64,
        rot_y: f64,
        rot_x: f64,
    ) -> (Vec2, f64) {
        let (sy, cy) = rot_y.sin_cos();
        let (sx, cx) = rot_x.sin_cos();

        // 先绕竖轴 Y 旋转，再绕横轴 X 旋转（正交 3D 投影，保持折面棱角锐利）。
        let x1 = local.x * cy + local.z * sy;
        let z1 = -local.x * sy + local.z * cy;
        let y2 = local.y * cx - z1 * sx;
        let z2 = local.y * sx + z1 * cx;

        let screen = Vec2::new(center.x + x1 * scale_px, center.y + y2 * scale_px);
        (screen, z2)
    }
}

fn distributed_edge_fraction(slot: f64, count: usize) -> f64 {
    if count <= 1 {
        0.5
    } else {
        (slot / ((count - 1) as f64)).clamp(0.0, 1.0)
    }
}

fn push_cubic_segment(out: &mut Vec<Vec2>, p0: Vec2, p1: Vec2, p2: Vec2, p3: Vec2, steps: usize) {
    let curve = CubicBezier2D { p0, p1, p2, p3 };
    for i in 1..=steps {
        let t = (i as f64) / (steps as f64);
        out.push(curve.eval(t));
    }
}

/// 路径 1（上暗折面，dim = true，z = -15）。
fn sample_upper_dim_polygon() -> Vec<Vec2> {
    let mut pts = Vec::with_capacity(48);
    pts.push(Vec2::new(174.8, 115.58));
    let p1 = Vec2::new(38.83, 68.23);
    pts.push(p1);
    push_cubic_segment(
        &mut pts,
        p1,
        Vec2::new(35.91, 67.21),
        Vec2::new(35.65, 63.18),
        Vec2::new(38.42, 61.79),
        6,
    );
    let p2 = Vec2::new(114.0, 23.99);
    pts.push(p2);
    push_cubic_segment(
        &mut pts,
        p2,
        Vec2::new(120.94, 20.52),
        Vec2::new(129.09, 20.47),
        Vec2::new(136.07, 23.85),
        8,
    );
    let p3 = Vec2::new(212.81, 61.0);
    pts.push(p3);
    push_cubic_segment(
        &mut pts,
        p3,
        Vec2::new(217.28, 63.16),
        Vec2::new(220.57, 66.23),
        Vec2::new(222.6, 70.06),
        6,
    );
    pts
}

/// 路径 2（上实折面，dim = false，z = +15）。
fn sample_upper_solid_polygon() -> Vec<Vec2> {
    let mut pts = Vec::with_capacity(48);
    let p0 = Vec2::new(222.6, 70.06);
    pts.push(p0);
    push_cubic_segment(
        &mut pts,
        p0,
        Vec2::new(224.19, 73.07),
        Vec2::new(225.0, 76.55),
        Vec2::new(225.0, 80.44),
        6,
    );
    let p1 = Vec2::new(225.0, 149.25);
    pts.push(p1);
    push_cubic_segment(
        &mut pts,
        p1,
        Vec2::new(225.0, 161.93),
        Vec2::new(216.43, 168.36),
        Vec2::new(207.33, 165.08),
        8,
    );
    let p2 = Vec2::new(152.09, 145.19);
    pts.push(p2);
    push_cubic_segment(
        &mut pts,
        p2,
        Vec2::new(149.29, 144.19),
        Vec2::new(148.54, 140.58),
        Vec2::new(150.69, 138.53),
        6,
    );
    pts.push(Vec2::new(174.8, 115.58));
    pts
}

/// 路径 3（下暗折面，dim = true，z = -15）。
fn sample_lower_dim_polygon() -> Vec<Vec2> {
    let mut pts = Vec::with_capacity(48);
    pts.push(Vec2::new(85.23, 158.41));
    let p1 = Vec2::new(186.28, 195.99);
    pts.push(p1);
    push_cubic_segment(
        &mut pts,
        p1,
        Vec2::new(189.49, 197.18),
        Vec2::new(189.81, 201.59),
        Vec2::new(186.82, 203.24),
        6,
    );
    let p2 = Vec2::new(134.87, 231.92);
    pts.push(p2);
    push_cubic_segment(
        &mut pts,
        p2,
        Vec2::new(127.2, 236.15),
        Vec2::new(118.0, 236.55),
        Vec2::new(109.99, 233.0),
        8,
    );
    let p3 = Vec2::new(40.58, 202.24);
    pts.push(p3);
    push_cubic_segment(
        &mut pts,
        p3,
        Vec2::new(37.46, 200.86),
        Vec2::new(35.03, 198.81),
        Vec2::new(33.4, 196.25),
        6,
    );
    pts
}

/// 路径 4（下实折面，dim = false，z = +15）。
fn sample_lower_solid_polygon() -> Vec<Vec2> {
    let mut pts = Vec::with_capacity(48);
    let p0 = Vec2::new(33.4, 196.25);
    pts.push(p0);
    push_cubic_segment(
        &mut pts,
        p0,
        Vec2::new(31.83, 193.77),
        Vec2::new(31.0, 190.82),
        Vec2::new(31.0, 187.52),
        6,
    );
    let p1 = Vec2::new(31.0, 147.27);
    pts.push(p1);
    push_cubic_segment(
        &mut pts,
        p1,
        Vec2::new(31.0, 142.43),
        Vec2::new(33.51, 138.62),
        Vec2::new(37.95, 136.71),
        6,
    );
    let p2 = Vec2::new(91.74, 113.54);
    pts.push(p2);
    push_cubic_segment(
        &mut pts,
        p2,
        Vec2::new(94.3, 112.44),
        Vec2::new(96.4, 112.24),
        Vec2::new(98.31, 112.71),
        4,
    );
    let p3 = Vec2::new(105.19, 114.43);
    pts.push(p3);
    push_cubic_segment(
        &mut pts,
        p3,
        Vec2::new(109.23, 115.43),
        Vec2::new(111.04, 120.15),
        Vec2::new(108.71, 123.6),
        6,
    );
    pts.push(Vec2::new(85.23, 158.41));
    pts
}

fn point_in_polygon(pt: Vec2, polygon: &[Vec2]) -> bool {
    let n = polygon.len();
    if n < 3 {
        return false;
    }
    let mut inside = false;
    let mut j = n - 1;
    for i in 0..n {
        let pi = polygon[i];
        let pj = polygon[j];
        let intersects = ((pi.y > pt.y) != (pj.y > pt.y))
            && (pt.x < (pj.x - pi.x) * (pt.y - pi.y) / (pj.y - pi.y) + pi.x);
        if intersects {
            inside = !inside;
        }
        j = i;
    }
    inside
}

// ============================================================================
// 场景输入与“仅激活对象”投影契约
// ============================================================================

/// Agent 接管方式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentTakeoverMode {
    /// 不接管：不出现在天体仪上。
    Unmanaged,
    /// 已接管（代理/托管）：出现在西侧子午弧上。
    Managed,
}

impl AgentTakeoverMode {
    #[must_use]
    pub const fn is_managed(self) -> bool {
        matches!(self, AgentTakeoverMode::Managed)
    }
}

/// 对象级状态色语义（来自 DESIGN.md Object-Scoped Status Rule）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum NodeStatus {
    #[default]
    Neutral,
    Live,
    Warn,
    Err,
}

/// 工具类别（决定所在轨道环）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolKind {
    Mcp,
    WebSearch,
    Skill,
    Cli,
}

impl ToolKind {
    /// MCP 与联网工具落在 II 环；Skills 与 CLI 落在 III 环。
    #[must_use]
    pub const fn ring(self) -> RingId {
        match self {
            ToolKind::Mcp | ToolKind::WebSearch => RingId::RingII,
            ToolKind::Skill | ToolKind::Cli => RingId::RingIII,
        }
    }
}

/// 天体仪场景中的 Agent 输入描述。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrreryAgentInput {
    pub id: String,
    pub label: String,
    pub takeover: AgentTakeoverMode,
    pub selected: bool,
    /// 该 Agent 路由使用的模型密钥池 ID 列表。
    pub pool_ids: Vec<String>,
    /// 该 Agent 启用的工具 ID 列表。
    pub enabled_tool_ids: Vec<String>,
}

/// 单个 Agent 在天体仪悬停预览时的遥测元数据（不改动 `OrreryAgentInput` 结构，保持上游兼容）。
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct AgentOrreryMeta {
    /// 该 Agent 当前实时 TPS（不接管或空闲时为 `0.0`）。
    pub tps: f64,
    /// 该 Agent 最近或中位首字延迟（ms），无数据时为 `None`。
    pub ttft_ms: Option<u32>,
}

/// 天体仪场景中的单把 API Key 输入描述。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrreryKeyInput {
    pub id: String,
    /// `false` 表示停用：不渲染为卫星，仅计入密钥池旁 `可用/总数` 的分母。
    pub enabled: bool,
    /// 启用 Key 的状态（可用为 `Neutral`，限流为 `Warn`）。
    pub status: NodeStatus,
}

/// 天体仪场景中的模型密钥池输入描述。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrreryPoolInput {
    pub id: String,
    pub label: String,
    pub status: NodeStatus,
    pub keys: Vec<OrreryKeyInput>,
}

/// 天体仪场景中的工具输入描述。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrreryToolInput {
    pub id: String,
    pub label: String,
    pub kind: ToolKind,
}

/// 完整的天体仪上游业务输入。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OrrerySceneInput {
    pub agents: Vec<OrreryAgentInput>,
    pub pools: Vec<OrreryPoolInput>,
    pub tools: Vec<OrreryToolInput>,
}

/// 纯函数过滤后的“仅激活对象”投影结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveSceneProjection {
    pub agents: Vec<OrreryAgentInput>,
    pub pools: Vec<ActivePoolProjection>,
    pub tools: Vec<OrreryToolInput>,
}

/// 过滤后的激活模型密钥池及其卫星统计。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActivePoolProjection {
    pub id: String,
    pub label: String,
    pub status: NodeStatus,
    /// 启用中的 Key（将渲染为环绕卫星）。
    pub satellite_keys: Vec<OrreryKeyInput>,
    /// 可用 Key 数量（停用 Key 不计入）。
    pub available_keys: usize,
    /// 密钥池内全部 Key 总数（含停用 Key）。
    pub total_keys: usize,
}

/// 严格按 `docs/specs/orrery.md` §2 规则过滤出天体仪上应显示的激活对象：
///
/// 1. 仅接管方式不是 `Unmanaged` 的 Agent 出现；
/// 2. 仅至少被一个已出现 Agent 使用的密钥池出现；
/// 3. 仅至少被一个已出现 Agent 启用的工具出现；
/// 4. 停用 Key 不生成卫星，只计入 `available_keys / total_keys`。
#[must_use]
pub fn project_active_scene(input: &OrrerySceneInput) -> ActiveSceneProjection {
    let active_agents: Vec<OrreryAgentInput> = input
        .agents
        .iter()
        .filter(|a| a.takeover.is_managed())
        .cloned()
        .collect();

    let used_pools: HashSet<&str> = active_agents
        .iter()
        .flat_map(|a| a.pool_ids.iter().map(String::as_str))
        .collect();
    let enabled_tools: HashSet<&str> = active_agents
        .iter()
        .flat_map(|a| a.enabled_tool_ids.iter().map(String::as_str))
        .collect();

    let active_pools = input
        .pools
        .iter()
        .filter(|p| used_pools.contains(p.id.as_str()))
        .map(|p| {
            let satellite_keys: Vec<OrreryKeyInput> =
                p.keys.iter().filter(|k| k.enabled).cloned().collect();
            let available_keys = satellite_keys
                .iter()
                .filter(|k| matches!(k.status, NodeStatus::Neutral | NodeStatus::Live))
                .count();
            let total_keys = p.keys.len();
            ActivePoolProjection {
                id: p.id.clone(),
                label: p.label.clone(),
                status: p.status,
                satellite_keys,
                available_keys,
                total_keys,
            }
        })
        .collect();

    let active_tools = input
        .tools
        .iter()
        .filter(|t| enabled_tools.contains(t.id.as_str()))
        .cloned()
        .collect();

    ActiveSceneProjection {
        agents: active_agents,
        pools: active_pools,
        tools: active_tools,
    }
}

// ============================================================================
// 双镜头姿态、点阵与路由输出类型
// ============================================================================

/// 天体仪镜头姿态。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CameraPose {
    /// 展开态：344px 高，俯视约 20°。
    Expanded,
    /// 操作态：86px 高，接近赤道平视，左侧 176px 实面 + 132px 半色调过渡带。
    Operational,
}

impl CameraPose {
    #[must_use]
    pub const fn target_morph(self) -> f64 {
        match self {
            CameraPose::Expanded => 0.0,
            CameraPose::Operational => 1.0,
        }
    }
}

/// 由姿态参数 `m ∈ [0, 1]` 推导出的 Hero 高度（px）。
#[must_use]
pub fn hero_height_for_morph(m: f64) -> f64 {
    let m = m.clamp(0.0, 1.0);
    HERO_HEIGHT_EXPANDED_PX + (HERO_HEIGHT_OPERATIONAL_PX - HERO_HEIGHT_EXPANDED_PX) * m
}

/// 由姿态参数 `m ∈ [0, 1]` 推导出的镜头俯视角（度）。
#[must_use]
pub fn camera_tilt_deg_for_morph(m: f64) -> f64 {
    let m = m.clamp(0.0, 1.0);
    TILT_EXPANDED_DEG + (TILT_OPERATIONAL_DEG - TILT_EXPANDED_DEG) * m
}

/// 操作态左侧实材质底板与半色调过渡带几何（宽度恒定，不随 TPS/延迟伸缩）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OperationalSlabGeometry {
    /// 左侧实面固定宽度（176px）。
    pub solid_width_px: f64,
    /// 半色调过渡带固定宽度（132px）。
    pub halftone_seam_width_px: f64,
    /// 凝结进度（等于当前姿态参数 `m`：`0.0` 完全展开，`1.0` 完全收起）。
    pub condensation: f64,
}

/// 点阵方点的三档标准尺寸（DESIGN.md：1px / 1.5px / 2px）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DotSize {
    Px1,
    Px1_5,
    Px2,
}

impl DotSize {
    #[must_use]
    pub const fn as_px(self) -> f64 {
        match self {
            DotSize::Px1 => 1.0,
            DotSize::Px1_5 => 1.5,
            DotSize::Px2 => 2.0,
        }
    }
}

/// 点阵空间中的单个方形点（用于 `canvas()` 批量 `paint_quad`）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MatrixDot {
    /// 已吸附到设备像素的宇宙点中心坐标（含引力透镜与涟漪位移）。
    pub position: Vec2,
    /// 未受引力透镜弯曲的 10px 基准网格中心坐标（用于零切缝半色调方格对齐）。
    pub grid_position: Vec2,
    /// 虚材质宇宙点阵三档标准尺寸。
    pub size: DotSize,
    /// 半色调过渡带方格边长（px，10px → 0px，按 `PITCH * u^0.85` 平滑收缩）。
    pub render_size_px: f64,
    /// 亮度倍数（`0.0` 为完全淡出，`1.0` 为基准 `grid-dot`，`> 1.0` 为涟漪增亮）。
    pub brightness: f64,
    /// 半色调过渡带覆墨比例（`0.0` 为纯虚点阵，`1.0` 为左侧 176px 实面）。
    pub halftone_coverage: f64,
    /// 对象级状态染色（有向涟漪经过时携带，`Neutral` 表示中性色）。
    pub tint: NodeStatus,
}

/// 静态点阵布局缓存键（按量化视口尺寸、姿态与主题索引）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct BaseDotGridKey {
    pub width_px: i32,
    pub height_px: i32,
    pub morph_hundredths: i32,
    pub is_dark: bool,
    pub operational: bool,
    pub scale_hundredths: i32,
}

/// 预计算的静态点阵单元：缓存引力透镜坐标、核心清空因子、固定颗粒与半色调过渡带，
/// 使静止巡航帧免于每帧执行数千次 `sin/cos/hypot/smoothstep`。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CachedBaseDot {
    pub grid_x: f32,
    pub grid_y: f32,
    pub lensed_x: f32,
    pub lensed_y: f32,
    pub col: u16,
    pub row: u16,
    pub grain: f32,
    pub core_alpha: f32,
    pub halftone_coverage: f32,
    pub halftone_side_px: f32,
    pub base_alpha: f32,
    pub base_size_px: f32,
}

/// 缓存的基础点阵布局与 O(1) 网格空间索引（稳态零重建、零 4Hz 跳变漂移）。
#[derive(Debug, Clone, Default)]
pub struct CachedBaseDotGrid {
    pub key: Option<BaseDotGridKey>,
    pub cols: usize,
    pub rows: usize,
    pub ox: f64,
    pub oy: f64,
    pub plate_x: f64,
    pub morph_m: f64,
    pub is_dark: bool,
    pub dots: Vec<CachedBaseDot>,
    /// `(row * cols + col) -> dots` 下标，`u32::MAX` 表示该格被裁剪跳过，供涟漪局部包围盒 O(1) 索引。
    dot_index: Vec<u32>,
}

impl CachedBaseDotGrid {
    /// 构建量化缓存键。
    #[must_use]
    pub fn make_key(
        viewport_width: f64,
        morph_m: f64,
        is_dark: bool,
        scale_factor: f64,
    ) -> BaseDotGridKey {
        let operational = morph_m > 0.99;
        let height = if operational {
            HERO_HEIGHT_OPERATIONAL_PX
        } else {
            hero_height_for_morph(morph_m)
        };
        BaseDotGridKey {
            width_px: (viewport_width / 2.0).round() as i32 * 2,
            height_px: height.round() as i32,
            morph_hundredths: if operational {
                100
            } else {
                (morph_m.clamp(0.0, 1.0) * 100.0).round() as i32
            },
            is_dark,
            operational,
            scale_hundredths: (scale_factor * 100.0).round() as i32,
        }
    }

    /// O(1) 查询 `(col, row)` 网格单元对应的预计算点（供活跃涟漪局部包围盒直接遍历，免扫描全表）。
    #[inline]
    #[must_use]
    pub fn dot_at(&self, col: usize, row: usize) -> Option<&CachedBaseDot> {
        if col >= self.cols || row >= self.rows {
            return None;
        }
        let idx = *self.dot_index.get(row * self.cols + col)?;
        if idx == u32::MAX {
            None
        } else {
            self.dots.get(idx as usize)
        }
    }

    /// 确保点阵基础布局与当前视口/姿态/主题同步；稳态命中缓存时彻底零计算、零 4Hz 步进漂移。
    ///
    /// 返回 `true` 表示本次触发了完整几何重建（用于离屏底图重建与缓存命中校验）。
    pub fn ensure_synced(
        &mut self,
        viewport_width: f64,
        morph_m: f64,
        _orbit_time_secs: f64,
        is_dark: bool,
        scale_factor: f64,
    ) -> bool {
        let width = if viewport_width.is_finite() && viewport_width > 0.0 {
            viewport_width
        } else {
            1200.0
        };
        let key = Self::make_key(width, morph_m, is_dark, scale_factor);
        if self.key == Some(key) {
            return false;
        }

        let m = if key.operational {
            1.0
        } else {
            morph_m.clamp(0.0, 1.0)
        };
        let height = if key.operational {
            HERO_HEIGHT_OPERATIONAL_PX
        } else {
            hero_height_for_morph(m)
        };
        let center = orrery_center(width, height, m);
        let k = core_k_for_morph(m);
        let plate_x = plate_x_for_morph(m);

        let cols = (width / DOT_GRID_SPACING_PX).ceil() as usize + 1;
        let rows = (height / DOT_GRID_SPACING_PX).ceil() as usize + 1;
        let ox = ((width - ((cols - 1) as f64) * DOT_GRID_SPACING_PX) * 0.5).round();
        let oy = 5.0;

        let lens_l2 = (27.0 * k).powi(2);
        let lens_influence_r = 280.0 * k + 60.0;
        let clear_in = 30.0 * k;
        let clear_out = 54.0 * k;
        let max_y = if key.operational {
            HERO_HEIGHT_OPERATIONAL_PX
        } else {
            height + DOT_GRID_SPACING_PX * 0.5
        };

        // 展开态适度提升点阵对比度，对齐 hero-light.png / hero-dark.png（操作态保持轻柔克制）
        let base_dot_a = if is_dark { 0.075_f32 } else { 0.085_f32 };
        let expanded_boost = 1.0 + 0.24 * (1.0 - m as f32);
        let scale_a = base_dot_a * expanded_boost;

        let mut col_sin = Vec::with_capacity(cols);
        let mut col_cos = Vec::with_capacity(cols);
        for col in 0..cols {
            let gx = ox + (col as f64) * DOT_GRID_SPACING_PX;
            let (s, c) = (gx * 0.019).sin_cos();
            col_sin.push(s as f32);
            col_cos.push(c as f32);
        }
        let mut row_sin = Vec::with_capacity(rows);
        let mut row_cos = Vec::with_capacity(rows);
        for row in 0..rows {
            let gy = oy + (row as f64) * DOT_GRID_SPACING_PX;
            let (s, c) = (gy * 0.026).sin_cos();
            row_sin.push(s as f32);
            row_cos.push(c as f32);
        }

        self.dots.clear();
        self.dots.reserve(cols * rows);
        self.dot_index.clear();
        self.dot_index.resize(cols * rows, u32::MAX);
        self.key = Some(key);
        self.cols = cols;
        self.rows = rows;
        self.ox = ox;
        self.oy = oy;
        self.plate_x = plate_x;
        self.morph_m = m;
        self.is_dark = is_dark;

        for row in 0..rows {
            let base_y = oy + (row as f64) * DOT_GRID_SPACING_PX;
            if base_y > max_y {
                break;
            }
            let r_sin = row_sin[row];
            let r_cos = row_cos[row];
            let row_offset = row * cols;

            for col in 0..cols {
                let base_x = ox + (col as f64) * DOT_GRID_SPACING_PX;
                if base_x > width + DOT_GRID_SPACING_PX * 0.5 {
                    break;
                }

                let halftone_coverage = if plate_x > -HALFTONE_SEAM_WIDTH_PX + 1e-4 {
                    smoothstep(plate_x + HALFTONE_SEAM_WIDTH_PX, plate_x, base_x)
                } else {
                    0.0
                };

                // 完全被左侧实面覆盖的格子直接跳过，零绘制原语
                if halftone_coverage > 0.999 && base_x + DOT_GRID_SPACING_PX * 0.5 <= plate_x {
                    continue;
                }

                let halftone_side_px = if halftone_coverage > 0.001 {
                    ((DOT_GRID_SPACING_PX * halftone_coverage.powf(0.85) * 2.0).round() * 0.5)
                        .clamp(0.0, DOT_GRID_SPACING_PX)
                } else {
                    0.0
                };

                let dx_core = base_x - center.x;
                let dy_core = base_y - center.y;
                let core_dist_sq = dx_core * dx_core + dy_core * dy_core;
                let mut lensed_x = base_x;
                let mut lensed_y = base_y;
                let core_alpha = if core_dist_sq < lens_influence_r * lens_influence_r {
                    let core_dist = core_dist_sq.sqrt();
                    if core_dist > 1e-4 {
                        let fall = (1.0 - core_dist / lens_influence_r).powi(2);
                        let push = (lens_l2 / core_dist.max(16.0)) * fall;
                        lensed_x += (dx_core / core_dist) * push;
                        lensed_y += (dy_core / core_dist) * push;
                        smoothstep(clear_in, clear_out, core_dist)
                    } else {
                        0.0
                    }
                } else {
                    1.0
                };

                // 核心内部彻底淡出且不在半色调过渡带内的点无需进入缓存
                if core_alpha <= 0.005 && halftone_coverage <= 0.001 {
                    continue;
                }

                let grain = deterministic_unit(
                    (col as u64).wrapping_mul(997) ^ (row as u64).wrapping_mul(31),
                    42,
                ) as f32;

                let n1 = col_sin[col] * r_cos;
                let n2 = col_cos[col] * r_sin;
                let bg_wave = 0.5 + 0.5 * (0.58 * n1 + 0.42 * n2);
                let cmb = bg_wave * 0.75 + grain * 0.25;
                let core_a = core_alpha as f32;
                let ht_cov = halftone_coverage as f32;
                let intensity = (0.58 + 0.62 * cmb) * core_a;
                let fade_out = (1.0 - ht_cov).clamp(0.0, 1.0);
                let base_alpha = (scale_a * intensity * fade_out).clamp(0.0, 0.78);
                let base_size_px = if intensity > 1.48 {
                    2.0
                } else if cmb > 0.72 {
                    1.5
                } else {
                    1.0
                };

                let dot_idx = self.dots.len() as u32;
                self.dot_index[row_offset + col] = dot_idx;
                self.dots.push(CachedBaseDot {
                    grid_x: base_x as f32,
                    grid_y: base_y as f32,
                    lensed_x: snap_to_device_pixel(lensed_x, scale_factor) as f32,
                    lensed_y: snap_to_device_pixel(lensed_y, scale_factor) as f32,
                    col: col as u16,
                    row: row as u16,
                    grain,
                    core_alpha: core_a,
                    halftone_coverage: ht_cov,
                    halftone_side_px: halftone_side_px as f32,
                    base_alpha,
                    base_size_px,
                });
            }
        }

        true
    }
}

/// 投影后的 Agent 节点（西侧子午弧固定位，永不漂移）。
#[derive(Debug, Clone, PartialEq)]
pub struct ProjectedAgent {
    pub id: String,
    pub label: String,
    pub selected: bool,
    /// 对象级状态色（冲突为 `Err`、待同步为 `Warn`、正常为 `Neutral`）。
    pub status: NodeStatus,
    pub position: Vec2,
    /// 对应 ZenPie 标志入口边缘的动态锚点。
    pub conduit_entry: Vec2,
    /// 从 Agent 水平接入核心入口的路由导管曲线。
    pub conduit_curve: CubicBezier2D,
    pub opacity: f64,
}

/// 投影后的 API Key 卫星（仅启用 Key）。
#[derive(Debug, Clone, PartialEq)]
pub struct ProjectedKeySatellite {
    pub id: String,
    pub status: NodeStatus,
    pub position: Vec2,
    /// 轨道深度因子（`sin(phase)`，`>= 0` 在行星前方，`< 0` 在行星后方）。
    pub depth: f64,
    pub orbit_period_secs: f64,
    pub phase_rad: f64,
}

/// 投影后的模型密钥池节点（I 环 36° 等距 + ≤ ±1.6° 天平动）。
#[derive(Debug, Clone, PartialEq)]
pub struct ProjectedPool {
    pub id: String,
    pub label: String,
    pub status: NodeStatus,
    /// 是否为当前选中 Agent 正在使用的活跃密钥池（决定导管与行星视觉层级）。
    pub is_active: bool,
    pub base_longitude_rad: f64,
    pub libration_deg: f64,
    pub position: Vec2,
    /// 行星在三维轨道上的世界坐标（用于真实 3D 视角到核心的 `cosPhase` 晨昏线计算）。
    pub world_pos: Vec3,
    /// 从球心指向 ZenPie 核心的单位向量（用于绘制受光面朝向核心的明暗相位）。
    pub light_dir_to_core: Vec2,
    /// 对应 ZenPie 标志出口边缘的动态锚点。
    pub conduit_exit: Vec2,
    /// 从核心出口水平引出至模型密钥池的路由导管曲线。
    pub conduit_curve: CubicBezier2D,
    pub available_keys: usize,
    pub total_keys: usize,
    pub satellites: Vec<ProjectedKeySatellite>,
    /// 路由抵达时的瞬间微闪强度（`0.0..=1.0`，900ms 指数衰减）。
    pub glint: f64,
    pub opacity: f64,
}

/// 投影后的工具星点（II / III 环黄金角排布，随环公转）。
#[derive(Debug, Clone, PartialEq)]
pub struct ProjectedTool {
    pub id: String,
    pub label: String,
    pub kind: ToolKind,
    pub ring: RingId,
    pub golden_index: usize,
    pub longitude_rad: f64,
    pub position: Vec2,
    pub depth: f64,
    /// 工具被调用时的星芒强度（`0.0..=1.0`，140ms 绽放，3s 衰减）。
    pub starburst_intensity: f64,
    pub opacity: f64,
}

/// 请求路由所处的连续阶段（无分段停顿）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RoutePhase {
    /// 从 Agent 落入核心引力井（慢 → 快）。
    InboundGravityWell,
    /// 200ms 斜穿 ZenPie 标志导管。
    CoreTraversal,
    /// 从出口射出并减速入轨至模型行星。
    OutboundToModel,
    /// 掠过模型行星，沿等角螺线飞向预测目标工具星点。
    SpiralToTool,
}

/// 发起一条真实路由事件的输入描述符。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouteRequest {
    pub id: u64,
    pub agent_id: String,
    pub pool_id: String,
    pub tool_id: Option<String>,
    /// 状态色仅染在这条路由及其目标密钥池上。
    pub status: NodeStatus,
}

/// 投影后的在途请求光点与轨迹快照。
#[derive(Debug, Clone, PartialEq)]
pub struct ProjectedRoute {
    pub id: u64,
    pub agent_id: String,
    pub pool_id: String,
    pub tool_id: Option<String>,
    pub status: NodeStatus,
    pub phase: RoutePhase,
    /// 全程归一化进度（`0.0..=1.0`）。
    pub progress: f64,
    /// 当前光点屏幕坐标。
    pub head_position: Vec2,
    /// 光点当前是否正穿过 ZenPie 核心内部（此时隐藏外露光点，由核心点云依次点亮）。
    pub head_inside_core: bool,
    /// 光点当前是否位于三维轨道前半球（用于外环螺线后半球衰减）。
    pub head_front: bool,
    /// 当前瞬时运动方向单位向量。
    pub velocity_dir: Vec2,
    /// 光点 22 段 420ms 彗尾采样点（新 → 旧）。
    pub trail: Vec<Vec2>,
    /// 对应每个彗尾采样点的可见度系数（核心内部为 `0.0`，外环后半球为 `0.5`，其余 `1.0`）。
    pub trail_vis: Vec<f64>,
    /// 若指向工具，记录发射时锁定的目标星点到达时刻预测位置。
    pub predicted_tool_intercept: Option<Vec2>,
    /// 飞向工具星点时的三维等角转移螺线折线点 `(pos, is_front)`。
    pub spiral_path: Vec<(Vec2, bool)>,
    /// 转移螺线虚线的淡入/淡出透明度（`0.0..=1.0`）。
    pub spiral_opacity: f64,
}

/// 命中区域标识（按 `docs/specs/orrery.md` §10.4：每帧记录命中区域，不依赖绘制对象）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HitTarget {
    Agent(String),
    Pool(String),
    Tool(String),
    /// ZenPie 核心点云区域（点击可切换展开态 ↔ 操作态）。
    Core,
}

/// 单个圆形命中区域。
#[derive(Debug, Clone, PartialEq)]
pub struct HitRegion {
    pub target: HitTarget,
    pub center: Vec2,
    pub radius_px: f64,
}

/// 完整的单帧天体仪投影快照（供 M3 GPUI `canvas()` 直接绘制）。
#[derive(Debug, Clone, PartialEq)]
pub struct OrreryFrame {
    pub viewport_width: f64,
    pub hero_height: f64,
    pub morph_m: f64,
    pub tilt_deg: f64,
    /// 核心缩放比 `k = lerp(1.0, 0.44, m)`。
    pub core_k: f64,
    /// 镜头仰角正弦 `ez = lerp(0.34, 0.05, m)`。
    pub ez: f64,
    /// 轨道倾角投影系数 `tk = lerp(0.92, 0.12, m)`。
    pub tk: f64,
    /// 操作态左侧实面右边界滑入坐标 `lerp(-132, 176, m)`（零切缝半色调基准）。
    pub plate_x: f64,
    /// 核心绕竖轴摆动角（rad，供斜向高光带使用）。
    pub core_sway_y: f64,
    pub center: Vec2,
    pub ring_base_radius: f64,
    pub core_scale_px: f64,
    pub startup_progress: f64,
    pub startup_complete: bool,
    pub labels_opacity: f64,
    pub operational_slab: OperationalSlabGeometry,
    /// 锚定西侧 Agent 列表的微弱子午弧折线（展开态呈弧线，操作态收拢为竖线并淡出）。
    pub west_meridian: Vec<Vec2>,
    pub rings: [RingSnapshot; 3],
    pub alignments: Vec<AlignmentLine>,
    pub core_points: Vec<CorePointProjected>,
    pub agents: Vec<ProjectedAgent>,
    pub pools: Vec<ProjectedPool>,
    pub tools: Vec<ProjectedTool>,
    pub routes: Vec<ProjectedRoute>,
    pub hit_regions: Vec<HitRegion>,
}

impl OrreryFrame {
    /// 用本帧记录的命中区域执行点击检测（Agent / 密钥池 / 工具星点）。
    #[must_use]
    pub fn hit_test(&self, point: Vec2) -> Option<HitTarget> {
        let mut best: Option<(f64, &HitTarget)> = None;
        for region in &self.hit_regions {
            let d = region.center.distance(point);
            if d <= region.radius_px {
                match best {
                    None => best = Some((d, &region.target)),
                    Some((best_d, _)) if d < best_d => best = Some((d, &region.target)),
                    _ => {}
                }
            }
        }
        best.map(|(_, target)| target.clone())
    }
}

// ============================================================================
// 有向点阵涟漪波与内部状态跟踪
// ============================================================================

/// 单个有向涟漪波（只调制 10px 点阵的位移与亮度，从不画圆环线）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DirectionalRipple {
    pub origin: Vec2,
    /// 传播主方向单位向量。
    pub direction: Vec2,
    /// 已经过时间（秒）。
    pub age_secs: f64,
    /// 总寿命（秒）。
    pub lifetime_secs: f64,
    /// 波前推进速度（px/s）。
    pub speed_px_per_sec: f64,
    /// 峰值振幅。
    pub amplitude: f64,
    /// 波包半宽（px）。
    pub width_px: f64,
    /// 抵达目标时附带一圈很小的回落波。
    pub has_back_rebound: bool,
    pub status: NodeStatus,
}

impl DirectionalRipple {
    /// 计算相对主方向夹角余弦 `cos_theta ∈ [-1, 1]` 处的方向能量增益。
    ///
    /// 按 `docs/specs/orrery.md` §5.1：前向按 `cos^2.5`（位于 `cos²..cos³` 区间）集中，背后仅保留 6%。
    #[must_use]
    pub fn directional_gain(cos_theta: f64) -> f64 {
        let c = cos_theta.clamp(-1.0, 1.0);
        if c > 0.0 {
            RIPPLE_BACKWARD_ENERGY
                + (1.0 - RIPPLE_BACKWARD_ENERGY) * c.powf(RIPPLE_FORWARD_EXPONENT)
        } else {
            RIPPLE_BACKWARD_ENERGY
        }
    }

    /// 该涟漪在当前年龄下影响半径上限（px），超出此半径能量 `< 1e-4` 可直接跳过。
    #[must_use]
    pub fn max_influence_radius(&self) -> f64 {
        let front_r = self.speed_px_per_sec * self.age_secs.max(0.0);
        let sigma = self.width_px.max(4.0);
        front_r + sigma * 4.5
    }

    /// 计算波在位置 `point` 处的 `(位移向量, 亮度增量)` 贡献。
    #[must_use]
    pub fn sample_at(&self, point: Vec2) -> (Vec2, f64) {
        if self.age_secs < 0.0 || self.age_secs >= self.lifetime_secs {
            return (Vec2::default(), 0.0);
        }
        let rel = point - self.origin;
        let front_r = self.speed_px_per_sec * self.age_secs;
        let sigma = self.width_px.max(4.0);
        let max_r = front_r + sigma * 4.5;
        if rel.x.abs() > max_r || rel.y.abs() > max_r {
            return (Vec2::default(), 0.0);
        }
        let dist_sq = rel.x * rel.x + rel.y * rel.y;
        if dist_sq < 1e-8 || dist_sq > max_r * max_r {
            return (Vec2::default(), 0.0);
        }
        let dist = dist_sq.sqrt();
        if !self.has_back_rebound && dist < front_r - sigma * 4.5 {
            return (Vec2::default(), 0.0);
        }
        let radial_dir = Vec2::new(rel.x / dist, rel.y / dist);
        let cos_theta = radial_dir.dot(self.direction);
        let dir_gain = Self::directional_gain(cos_theta);

        let life_t = (self.age_secs / self.lifetime_secs).clamp(0.0, 1.0);
        let decay = (1.0 - life_t) * (1.0 - life_t);

        let delta_r = dist - front_r;
        let front_env = (-0.5 * (delta_r / sigma).powi(2)).exp();

        let mut wave_energy = self.amplitude * decay * front_env * dir_gain;

        // 抵达目标后的小幅对称回落波。
        if self.has_back_rebound {
            let rebound_r = front_r * 0.48;
            let rebound_env = (-0.5 * ((dist - rebound_r) / (sigma * 0.85)).powi(2)).exp();
            wave_energy += self.amplitude * 0.16 * decay * rebound_env;
        }

        let disp = radial_dir.scale(wave_energy * 3.2);
        (disp, wave_energy)
    }
}

#[derive(Debug, Clone)]
struct TrackedAgent {
    id: String,
    label: String,
    selected: bool,
    pool_ids: Vec<String>,
    opacity: f64,
    fading_out: bool,
    slot_pos: f64,
    target_slot_pos: f64,
    order_rank: usize,
}

#[derive(Debug, Clone)]
struct TrackedPool {
    id: String,
    label: String,
    status: NodeStatus,
    satellite_keys: Vec<OrreryKeyInput>,
    available_keys: usize,
    total_keys: usize,
    opacity: f64,
    fading_out: bool,
    slot_pos: f64,
    target_slot_pos: f64,
    order_rank: usize,
    libration_phase: f64,
}

#[derive(Debug, Clone)]
struct TrackedTool {
    id: String,
    label: String,
    kind: ToolKind,
    ring: RingId,
    /// 一旦分配永不改变，保证新增工具时已有工具绝不移动。
    golden_index: usize,
    opacity: f64,
    fading_out: bool,
    /// 若正在绽放星芒，记录自触发起的经过秒数。
    starburst_age: Option<f64>,
}

/// 连续引力井弧长轨迹上的单个采样点（1:1 对齐 `zenpie-orrery.html:2044-2088`）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RouteSample {
    pub x: f64,
    pub y: f64,
    /// 从起点累积的弧长（px）。
    pub s: f64,
    /// 经引力井速度场积分并叠加 200ms 核心停留后的到达时刻（秒）。
    pub tau: f64,
    /// 单位切线方向 X 分量。
    pub hx: f64,
    /// 单位切线方向 Y 分量。
    pub hy: f64,
    /// 该采样点处的瞬时速率（px/s）。
    pub v: f64,
    /// 是否正穿越 ZenPie 标志内部（200ms 固定停留段）。
    pub inside: bool,
    /// 是否处于三维轨道前半球（用于外环螺线后半球衰减）。
    pub front: bool,
    /// 轨迹段标识：`1` = Agent→Core，`0` = Core 内部，`2` = Core→Pool，`3` = Pool→Tool 等角螺线。
    pub leg: u8,
}

#[derive(Debug, Clone)]
struct TimedRoutePath {
    samples: Vec<RouteSample>,
    #[cfg_attr(not(test), allow(dead_code))]
    in_idx: usize,
    out_idx: usize,
    pool_idx: usize,
    tau_in: f64,
    tau_out: f64,
    tau_pool: f64,
}

#[derive(Debug, Clone)]
struct ActiveRouteState {
    request: RouteRequest,
    elapsed: f64,
    total_duration: f64,
    has_tool_leg: bool,
    /// 目标工具到达时刻的预测经度（rad），在路由出发时锁定。
    predicted_tool_longitude_rad: Option<f64>,
    predicted_tool_ring: Option<RingId>,
    /// 缓存的连续弧长轨迹采样（稳态每帧 O(log N) 二分查询，视口/姿态变化时自动无缝重采样）。
    path: Option<TimedRoutePath>,
    cached_width_px: i32,
    cached_morph_milli: i32,
    cached_agent_pos: Vec2,
    cached_pool_pos: Vec2,
    emitted_departure_wave: bool,
    emitted_core_exit_wave: bool,
    emitted_pool_hit: bool,
    emitted_arrival_wave: bool,
    next_bow_emit_secs: f64,
}

#[derive(Debug, Clone, Copy)]
struct PoseTransition {
    from_m: f64,
    to_m: f64,
    elapsed: f64,
    duration: f64,
}

#[derive(Debug, Clone, Copy)]
struct CoreTraversalHighlight {
    entry: Vec2,
    exit: Vec2,
    progress: f64,
    status: NodeStatus,
}

// ============================================================================
// 天体仪主仿真状态机
// ============================================================================

/// 天体仪完整仿真引擎。
#[derive(Debug, Clone)]
pub struct OrrerySimulation {
    reduced_motion: bool,
    /// 连续墙钟仿真时间（用于路由、淡入淡出、姿态过渡、开场）。
    sim_time_secs: f64,
    /// 轨道与背景噪声推进时间（`reduced_motion = true` 时冻结不动）。
    orbit_time_secs: f64,
    /// 开场凝聚已推进时间（`0.0..=STARTUP_TOTAL_SECS`，每次启动仅播放一次）。
    startup_elapsed_secs: f64,
    /// 当前镜头姿态目标与参数 `m ∈ [0, 1]`（0 展开，1 操作）。
    pose: CameraPose,
    morph_m: f64,
    pose_transition: Option<PoseTransition>,
    /// 仅采样一次的 ZenPie 品牌点云。
    core_cloud: ZenPiePointCloud,
    /// 是否已完成首次场景同步。
    has_synced_scene: bool,
    agents: BTreeMap<String, TrackedAgent>,
    /// 当前悬停聚焦的 Agent ID（优先高亮该 Agent 及其连接密钥池导管）。
    hovered_agent_id: Option<String>,
    /// Agent 对象级状态覆盖（供上层同步冲突/待同步状态而不改动 `OrreryAgentInput` 结构体）。
    agent_statuses: HashMap<String, NodeStatus>,
    pools: BTreeMap<String, TrackedPool>,
    /// 模型密钥池路由抵达时的瞬间微闪年龄（秒，0.9s 后移除）。
    pool_glints: HashMap<String, f64>,
    tools: BTreeMap<String, TrackedTool>,
    /// 各环已分配的最大黄金角序号（单调递增，确保新工具不移动旧工具）。
    next_golden_index_ring_ii: usize,
    next_golden_index_ring_iii: usize,
    /// 开场结束前暂存的待发射路由队列。
    pending_routes: VecDeque<RouteRequest>,
    /// 当前在途路由列表。
    active_routes: Vec<ActiveRouteState>,
    /// 当前在点阵中传播的有向涟漪波。
    ripples: Vec<DirectionalRipple>,
    /// 最近一次投影用的视口宽度（供 `step` 中发射物理速度一致的弓形波）。
    last_viewport_width: f64,
}

impl OrrerySimulation {
    /// 创建处于启动开场态（展开姿态）的新天体仪仿真器。
    ///
    /// 若 `reduced_motion == true`，直接进入开场完成状态，公转与背景噪声静止。
    #[must_use]
    pub fn new(reduced_motion: bool) -> Self {
        Self {
            reduced_motion,
            sim_time_secs: 0.0,
            orbit_time_secs: 0.0,
            startup_elapsed_secs: if reduced_motion {
                STARTUP_TOTAL_SECS
            } else {
                0.0
            },
            pose: CameraPose::Expanded,
            morph_m: 0.0,
            pose_transition: None,
            core_cloud: ZenPiePointCloud::generate(),
            has_synced_scene: false,
            agents: BTreeMap::new(),
            hovered_agent_id: None,
            agent_statuses: HashMap::new(),
            pools: BTreeMap::new(),
            pool_glints: HashMap::new(),
            tools: BTreeMap::new(),
            next_golden_index_ring_ii: 0,
            next_golden_index_ring_iii: 0,
            pending_routes: VecDeque::new(),
            active_routes: Vec::new(),
            ripples: Vec::new(),
            last_viewport_width: 1200.0,
        }
    }

    /// 读取或切换系统“减少动态效果”标志。
    #[must_use]
    pub fn reduced_motion(&self) -> bool {
        self.reduced_motion
    }

    /// 更新“减少动态效果”模式：开启后开场与姿态立即完成，公转与背景噪声冻结。
    pub fn set_reduced_motion(&mut self, reduced_motion: bool) {
        self.reduced_motion = reduced_motion;
        if reduced_motion {
            self.startup_elapsed_secs = STARTUP_TOTAL_SECS;
            self.morph_m = self.pose.target_morph();
            self.pose_transition = None;
            for agent in self.agents.values_mut() {
                if agent.fading_out {
                    agent.opacity = 0.0;
                } else {
                    agent.opacity = 1.0;
                    agent.slot_pos = agent.target_slot_pos;
                }
            }
            self.agents.retain(|_, a| !a.fading_out);
            for pool in self.pools.values_mut() {
                if pool.fading_out {
                    pool.opacity = 0.0;
                } else {
                    pool.opacity = 1.0;
                    pool.slot_pos = pool.target_slot_pos;
                }
            }
            self.pools.retain(|_, p| !p.fading_out);
            for tool in self.tools.values_mut() {
                if tool.fading_out {
                    tool.opacity = 0.0;
                } else {
                    tool.opacity = 1.0;
                }
            }
            self.tools.retain(|_, t| !t.fading_out);
        }
    }

    /// 跳过开场动画（主要用于单测或还原已完成状态）。
    pub fn complete_startup(&mut self) {
        self.startup_elapsed_secs = STARTUP_TOTAL_SECS;
    }

    /// 当前是否处于开场完成状态（第一条请求只在开场完成后出发）。
    #[must_use]
    pub fn startup_complete(&self) -> bool {
        self.startup_elapsed_secs >= STARTUP_TOTAL_SECS - 1e-9
    }

    /// 开场进度（`0.0..=1.0`）。
    #[must_use]
    pub fn startup_progress(&self) -> f64 {
        (self.startup_elapsed_secs / STARTUP_TOTAL_SECS).clamp(0.0, 1.0)
    }

    /// 当前目标镜头姿态。
    #[must_use]
    pub fn pose(&self) -> CameraPose {
        self.pose
    }

    /// 当前姿态参数 `m ∈ [0, 1]`（0 为展开，1 为操作）。
    #[must_use]
    pub fn morph_m(&self) -> f64 {
        self.morph_m
    }

    /// 当前由 `m` 推导的 Hero 高度（px）。
    #[must_use]
    pub fn hero_height(&self) -> f64 {
        hero_height_for_morph(self.morph_m)
    }

    /// 当前轨道公转时间（秒）。
    #[must_use]
    pub fn orbit_time_secs(&self) -> f64 {
        self.orbit_time_secs
    }

    /// 当前在途路由数量。
    #[must_use]
    pub fn active_route_count(&self) -> usize {
        self.active_routes.len()
    }

    /// 当前活跃涟漪波列表（供测试或调试检查）。
    #[must_use]
    pub fn ripples(&self) -> &[DirectionalRipple] {
        &self.ripples
    }

    /// 是否正在执行双镜头姿态过渡。
    #[must_use]
    pub fn is_pose_transitioning(&self) -> bool {
        self.pose_transition.is_some()
    }

    /// 是否存在尚未释放的排队路由。
    #[must_use]
    pub fn has_pending_routes(&self) -> bool {
        !self.pending_routes.is_empty()
    }

    /// 是否存在正在绽放或衰减的工具星芒。
    #[must_use]
    pub fn has_active_starburst(&self) -> bool {
        self.tools.values().any(|t| t.starburst_age.is_some())
    }

    /// 是否存在正在衰减的密钥池抵达微闪。
    #[must_use]
    pub fn has_active_glints(&self) -> bool {
        !self.pool_glints.is_empty()
    }

    /// 是否存在节点淡入/淡出或槽位平滑重排动画。
    #[must_use]
    pub fn has_node_transitions(&self) -> bool {
        self.agents.values().any(|a| {
            a.fading_out || a.opacity < 1.0 - 1e-4 || (a.target_slot_pos - a.slot_pos).abs() > 1e-4
        }) || self.pools.values().any(|p| {
            p.fading_out || p.opacity < 1.0 - 1e-4 || (p.target_slot_pos - p.slot_pos).abs() > 1e-4
        }) || self
            .tools
            .values()
            .any(|t| t.fading_out || t.opacity < 1.0 - 1e-4)
    }

    /// 当前是否需要高频 60–120Hz 动画帧（开场、姿态变换、路由、星芒、微闪、涟漪或节点过渡）。
    #[must_use]
    pub fn has_high_rate_activity(&self) -> bool {
        !self.startup_complete()
            || self.is_pose_transitioning()
            || !self.active_routes.is_empty()
            || !self.pending_routes.is_empty()
            || !self.ripples.is_empty()
            || self.has_active_starburst()
            || self.has_active_glints()
            || self.has_node_transitions()
    }

    /// 只读访问 Agent 对象级状态映射。
    #[must_use]
    pub fn agent_statuses(&self) -> &HashMap<String, NodeStatus> {
        &self.agent_statuses
    }

    /// 读取当前悬停聚焦的 Agent ID。
    #[must_use]
    pub fn hovered_agent(&self) -> Option<&str> {
        self.hovered_agent_id.as_deref()
    }

    /// 设置或清除当前悬停聚焦的 Agent ID；返回是否发生变化。
    pub fn set_hovered_agent(&mut self, agent_id: Option<String>) -> bool {
        if self.hovered_agent_id == agent_id {
            return false;
        }
        self.hovered_agent_id = agent_id;
        true
    }

    /// 切换镜头姿态：收起 360ms、展开 440ms，曲线 `ease-drawer`；途中反向时按剩余距离比例缩放时长；`reduced_motion` 下直切。
    pub fn set_pose(&mut self, target: CameraPose) {
        self.pose = target;
        if target == CameraPose::Operational {
            // 匹配 `zenpie-orrery.html:1613`：操作态（86px）抑制外环工具转移段
            self.active_routes.retain(|r| !r.has_tool_leg);
        }
        let target_m = target.target_morph();
        let remaining_fraction = (target_m - self.morph_m).abs();
        if self.reduced_motion || remaining_fraction < 1e-6 {
            self.morph_m = target_m;
            self.pose_transition = None;
            return;
        }
        let base_duration = match target {
            CameraPose::Operational => COLLAPSE_DURATION_SECS,
            CameraPose::Expanded => EXPAND_DURATION_SECS,
        };
        let duration = if remaining_fraction < 0.999 {
            (base_duration * remaining_fraction).max(0.120)
        } else {
            base_duration
        };
        self.pose_transition = Some(PoseTransition {
            from_m: self.morph_m,
            to_m: target_m,
            elapsed: 0.0,
            duration,
        });
    }

    /// 设定指定 Agent 的对象级状态色（如冲突 `Err`、待同步 `Warn`、正常 `Neutral`）。
    pub fn set_agent_status(&mut self, agent_id: &str, status: NodeStatus) {
        if status == NodeStatus::Neutral {
            self.agent_statuses.remove(agent_id);
        } else {
            self.agent_statuses.insert(agent_id.to_owned(), status);
        }
    }

    /// 批量替换 Agent 对象级状态映射。
    pub fn set_agent_statuses(&mut self, statuses: HashMap<String, NodeStatus>) {
        self.agent_statuses = statuses;
    }

    /// 同步上游业务状态到天体仪（严格执行“仅激活对象”投影与 ~300ms 淡入淡出重排）。
    pub fn sync_scene(&mut self, input: &OrrerySceneInput) {
        let filtered = project_active_scene(input);
        let instant = !self.has_synced_scene || self.reduced_motion;

        // 1. 同步 Agents
        let active_agent_ids: BTreeSet<&str> =
            filtered.agents.iter().map(|a| a.id.as_str()).collect();
        for (id, tracked) in &mut self.agents {
            if !active_agent_ids.contains(id.as_str()) {
                tracked.fading_out = true;
                if instant {
                    tracked.opacity = 0.0;
                }
            }
        }
        for (rank, agent) in filtered.agents.iter().enumerate() {
            let slot = rank as f64;
            if let Some(existing) = self.agents.get_mut(&agent.id) {
                existing.label.clone_from(&agent.label);
                existing.selected = agent.selected;
                existing.pool_ids.clone_from(&agent.pool_ids);
                existing.fading_out = false;
                existing.target_slot_pos = slot;
                existing.order_rank = rank;
                if instant {
                    existing.opacity = 1.0;
                    existing.slot_pos = slot;
                }
            } else {
                self.agents.insert(
                    agent.id.clone(),
                    TrackedAgent {
                        id: agent.id.clone(),
                        label: agent.label.clone(),
                        selected: agent.selected,
                        pool_ids: agent.pool_ids.clone(),
                        opacity: if instant { 1.0 } else { 0.0 },
                        fading_out: false,
                        slot_pos: slot,
                        target_slot_pos: slot,
                        order_rank: rank,
                    },
                );
            }
        }
        if instant {
            self.agents.retain(|_, a| !a.fading_out);
        }

        // 2. 同步模型密钥池
        let active_pool_ids: BTreeSet<&str> =
            filtered.pools.iter().map(|p| p.id.as_str()).collect();
        for (id, tracked) in &mut self.pools {
            if !active_pool_ids.contains(id.as_str()) {
                tracked.fading_out = true;
                if instant {
                    tracked.opacity = 0.0;
                }
            }
        }
        for (rank, pool) in filtered.pools.iter().enumerate() {
            let slot = rank as f64;
            if let Some(existing) = self.pools.get_mut(&pool.id) {
                existing.label.clone_from(&pool.label);
                existing.status = pool.status;
                existing.satellite_keys.clone_from(&pool.satellite_keys);
                existing.available_keys = pool.available_keys;
                existing.total_keys = pool.total_keys;
                existing.fading_out = false;
                existing.target_slot_pos = slot;
                existing.order_rank = rank;
                if instant {
                    existing.opacity = 1.0;
                    existing.slot_pos = slot;
                }
            } else {
                let libration_phase = TAU * deterministic_unit(fnv1a_hash(&pool.id), 31);
                self.pools.insert(
                    pool.id.clone(),
                    TrackedPool {
                        id: pool.id.clone(),
                        label: pool.label.clone(),
                        status: pool.status,
                        satellite_keys: pool.satellite_keys.clone(),
                        available_keys: pool.available_keys,
                        total_keys: pool.total_keys,
                        opacity: if instant { 1.0 } else { 0.0 },
                        fading_out: false,
                        slot_pos: slot,
                        target_slot_pos: slot,
                        order_rank: rank,
                        libration_phase,
                    },
                );
            }
        }
        if instant {
            self.pools.retain(|_, p| !p.fading_out);
        }

        // 3. 同步工具星点（黄金角序号单调分配，永不移动已有对象）
        let active_tool_ids: BTreeSet<&str> =
            filtered.tools.iter().map(|t| t.id.as_str()).collect();
        for (id, tracked) in &mut self.tools {
            if !active_tool_ids.contains(id.as_str()) {
                tracked.fading_out = true;
                if instant {
                    tracked.opacity = 0.0;
                }
            }
        }
        for tool in &filtered.tools {
            let ring = tool.kind.ring();
            if let Some(existing) = self.tools.get_mut(&tool.id) {
                existing.label.clone_from(&tool.label);
                existing.kind = tool.kind;
                existing.fading_out = false;
                if instant {
                    existing.opacity = 1.0;
                }
            } else {
                let golden_index = match ring {
                    RingId::RingII => {
                        let idx = self.next_golden_index_ring_ii;
                        self.next_golden_index_ring_ii += 1;
                        idx
                    }
                    RingId::RingIII | RingId::RingI => {
                        let idx = self.next_golden_index_ring_iii;
                        self.next_golden_index_ring_iii += 1;
                        idx
                    }
                };
                self.tools.insert(
                    tool.id.clone(),
                    TrackedTool {
                        id: tool.id.clone(),
                        label: tool.label.clone(),
                        kind: tool.kind,
                        ring,
                        golden_index,
                        opacity: if instant { 1.0 } else { 0.0 },
                        fading_out: false,
                        starburst_age: None,
                    },
                );
            }
        }
        if instant {
            self.tools.retain(|_, t| !t.fading_out);
        }

        self.has_synced_scene = true;
    }

    /// 发射一条由真实网关请求驱动的连续路由。
    ///
    /// - 开场尚未结束时进入队列，待 `1.8s` 开场结束后立即出发；
    /// - `reduced_motion == true` 时不自动产生路由动画（返回 `false`）。
    pub fn launch_route(&mut self, request: RouteRequest) -> bool {
        if self.reduced_motion {
            return false;
        }
        if !self.agents.contains_key(&request.agent_id)
            || !self.pools.contains_key(&request.pool_id)
        {
            return false;
        }
        if !self.startup_complete() {
            self.pending_routes.push_back(request);
            return true;
        }
        self.spawn_route_now(request);
        true
    }

    /// 推进一帧仿真 `dt_secs` 秒（大步长自动按 `<= 25ms` 子步推进，保证弓形波与轨迹精度）。
    pub fn step(&mut self, dt_secs: f64, viewport_width: f64) {
        if viewport_width.is_finite() && viewport_width > 0.0 {
            self.last_viewport_width = viewport_width;
        }
        if !dt_secs.is_finite() || dt_secs <= 0.0 {
            return;
        }
        const MAX_SUBSTEP_SECS: f64 = 0.025;
        let total_dt = dt_secs.min(10.0);
        let substeps = (total_dt / MAX_SUBSTEP_SECS).ceil().max(1.0) as u32;
        let sub_dt = total_dt / f64::from(substeps);
        for _ in 0..substeps {
            self.step_substep(sub_dt);
        }
    }

    fn step_substep(&mut self, dt: f64) {
        self.sim_time_secs += dt;

        // 1. 轨道公转与背景噪声时钟（reduced_motion 下完全静止）
        if !self.reduced_motion {
            self.orbit_time_secs += dt;
            if self.startup_elapsed_secs < STARTUP_TOTAL_SECS {
                self.startup_elapsed_secs =
                    (self.startup_elapsed_secs + dt).min(STARTUP_TOTAL_SECS);
            }
        } else {
            self.startup_elapsed_secs = STARTUP_TOTAL_SECS;
        }

        // 2. 双镜头姿态过渡（ease-drawer）
        if let Some(mut tr) = self.pose_transition {
            if self.reduced_motion {
                self.morph_m = tr.to_m;
                self.pose_transition = None;
            } else {
                tr.elapsed += dt;
                let t = (tr.elapsed / tr.duration).clamp(0.0, 1.0);
                let eased = ease_drawer(t);
                self.morph_m = tr.from_m + (tr.to_m - tr.from_m) * eased;
                if t >= 1.0 {
                    self.morph_m = tr.to_m;
                    self.pose_transition = None;
                } else {
                    self.pose_transition = Some(tr);
                }
            }
        }

        // 3. 激活/停用对象约 300ms 淡入淡出与等距重排
        let fade_rate = dt / ACTIVATION_TRANSITION_SECS;
        let move_alpha = 1.0 - (-dt * 12.0).exp();

        for agent in self.agents.values_mut() {
            if agent.fading_out {
                agent.opacity = (agent.opacity - fade_rate).max(0.0);
            } else {
                agent.opacity = (agent.opacity + fade_rate).min(1.0);
                agent.slot_pos += (agent.target_slot_pos - agent.slot_pos) * move_alpha;
                if (agent.target_slot_pos - agent.slot_pos).abs() < 1e-4 {
                    agent.slot_pos = agent.target_slot_pos;
                }
            }
        }
        self.agents
            .retain(|_, a| !(a.fading_out && a.opacity <= 1e-5));

        for pool in self.pools.values_mut() {
            if pool.fading_out {
                pool.opacity = (pool.opacity - fade_rate).max(0.0);
            } else {
                pool.opacity = (pool.opacity + fade_rate).min(1.0);
                pool.slot_pos += (pool.target_slot_pos - pool.slot_pos) * move_alpha;
                if (pool.target_slot_pos - pool.slot_pos).abs() < 1e-4 {
                    pool.slot_pos = pool.target_slot_pos;
                }
            }
        }
        self.pools
            .retain(|_, p| !(p.fading_out && p.opacity <= 1e-5));

        for tool in self.tools.values_mut() {
            if tool.fading_out {
                tool.opacity = (tool.opacity - fade_rate).max(0.0);
            } else {
                tool.opacity = (tool.opacity + fade_rate).min(1.0);
            }
            if let Some(age) = tool.starburst_age {
                let next_age = age + dt;
                if next_age >= STARBURST_BLOOM_SECS + STARBURST_DECAY_SECS {
                    tool.starburst_age = None;
                } else {
                    tool.starburst_age = Some(next_age);
                }
            }
        }
        self.tools
            .retain(|_, t| !(t.fading_out && t.opacity <= 1e-5));

        // 4. 开场结束后释放排队路由
        if self.startup_complete() && !self.reduced_motion {
            while let Some(req) = self.pending_routes.pop_front() {
                if self.agents.contains_key(&req.agent_id) && self.pools.contains_key(&req.pool_id)
                {
                    self.spawn_route_now(req);
                }
            }
        }

        // 5. 推进在途路由、密钥池微闪与有向涟漪/弓形波
        self.pool_glints.retain(|_, age| {
            *age += dt;
            *age < 0.9
        });
        self.step_routes_and_ripples(dt);
    }

    /// 计算当前帧的完整几何与交互投影快照。
    #[must_use]
    pub fn project_frame(&self, viewport_width: f64, scale_factor: f64) -> OrreryFrame {
        let width = if viewport_width.is_finite() && viewport_width > 0.0 {
            viewport_width
        } else {
            self.last_viewport_width
        };
        let m = self.morph_m;
        let hero_height = hero_height_for_morph(m);
        let tilt_deg = camera_tilt_deg_for_morph(m);
        let core_k = core_k_for_morph(m);
        let ez = ez_for_morph(m);
        let tk = tk_for_morph(m);
        let plate_x = plate_x_for_morph(m);
        let center = orrery_center(width, hero_height, m);
        let ring_base_radius = ring_base_radius_px(width, m);
        let core_scale_px = core_scale_for_morph(m);

        let (rot_y, rot_x) =
            ZenPiePointCloud::sway_angles(self.orbit_time_secs, self.reduced_motion);
        let startup_progress = self.startup_progress();
        let startup_complete = self.startup_complete();
        let labels_opacity = if self.reduced_motion {
            1.0
        } else {
            ease_out(((self.startup_elapsed_secs - 1.35) / 0.45).clamp(0.0, 1.0))
        };

        // 1. 三个三维倾角同心环、精密刻度与 II 环 360 颗黄金角粒子带
        let rings = self.project_rings(center, ring_base_radius, ez, tk, scale_factor);

        // 2. 纪元对齐线（沿三维倾角环投影）
        let mut alignments = detect_alignments(self.orbit_time_secs);
        for line in &mut alignments {
            let outer_r = ring_base_radius * line.outer.radius_ratio();
            let (end_pt, _, _) = ring_point_3d(
                center,
                outer_r + 12.0,
                line.outer.inclination_deg(),
                line.longitude_rad,
                ez,
                tk,
            );
            line.start = center;
            line.end = end_pt;
        }

        // 3. Agents（固定在西侧子午弧 / 操作态左侧列位，永不漂移）与西侧子午弧线
        let (agents, agent_map, west_meridian) = self.project_agents(
            width,
            hero_height,
            center,
            ring_base_radius,
            m,
            core_scale_px,
            rot_y,
            rot_x,
        );

        // 4. 模型密钥池与 API Key 卫星（带 3D 世界坐标与活跃池标记）
        let (pools, pool_map) = self.project_pools(
            width,
            hero_height,
            center,
            ring_base_radius,
            ez,
            tk,
            m,
            core_scale_px,
            rot_y,
            rot_x,
        );

        // 5. 工具星点（II/III 环黄金角排布，三维倾角投影）
        let (tools, _tool_map) = self.project_tools(center, ring_base_radius, ez, tk);

        // 6. 在途连续路由（22 段 420ms 拖尾 + 连续弧长引力井轨迹）+ 核心斜穿照明段
        let mut core_highlights = Vec::new();
        let routes = self.project_routes(
            width,
            m,
            center,
            core_k,
            ring_base_radius,
            ez,
            tk,
            &agent_map,
            &pool_map,
            &mut core_highlights,
        );

        // 7. ZenPie 4-Path 折面点云核心（含 1.7s 开场凝聚、斜向高光带与 200ms 斜穿依次点亮）
        let core_points = self.project_core_points(
            center,
            core_scale_px,
            core_k,
            rot_y,
            rot_x,
            scale_factor,
            &core_highlights,
        );

        // 8. 命中区域（不依赖绘制对象，含核心点击切换姿态）
        let mut hit_regions = Vec::with_capacity(agents.len() + pools.len() + tools.len() + 1);
        for a in &agents {
            if a.opacity > 0.15 {
                hit_regions.push(HitRegion {
                    target: HitTarget::Agent(a.id.clone()),
                    center: a.position,
                    radius_px: 18.0,
                });
            }
        }
        for p in &pools {
            if p.opacity > 0.15 {
                hit_regions.push(HitRegion {
                    target: HitTarget::Pool(p.id.clone()),
                    center: p.position,
                    radius_px: 20.0,
                });
            }
        }
        for t in &tools {
            if t.opacity > 0.15 {
                hit_regions.push(HitRegion {
                    target: HitTarget::Tool(t.id.clone()),
                    center: t.position,
                    radius_px: 12.0,
                });
            }
        }
        hit_regions.push(HitRegion {
            target: HitTarget::Core,
            center,
            radius_px: (30.0 * core_k).max(14.0),
        });

        OrreryFrame {
            viewport_width: width,
            hero_height,
            morph_m: m,
            tilt_deg,
            core_k,
            ez,
            tk,
            plate_x,
            core_sway_y: rot_y,
            center,
            ring_base_radius,
            core_scale_px,
            startup_progress,
            startup_complete,
            labels_opacity,
            operational_slab: OperationalSlabGeometry {
                solid_width_px: OPERATIONAL_SLAB_WIDTH_PX,
                halftone_seam_width_px: HALFTONE_SEAM_WIDTH_PX,
                condensation: m,
            },
            west_meridian,
            rings,
            alignments,
            core_points,
            agents,
            pools,
            tools,
            routes,
            hit_regions,
        }
    }

    /// 采样 10px 测量点阵（含 >20s 背景噪声 + 固定 CMB 颗粒、宽 340px 引力透镜、有向涟漪与零切缝半色调过渡带）。
    #[must_use]
    pub fn sample_dot_matrix(&self, viewport_width: f64, scale_factor: f64) -> Vec<MatrixDot> {
        let mut out = Vec::new();
        self.sample_dot_matrix_into(viewport_width, scale_factor, &mut out);
        out
    }

    /// 将 10px 测量点阵写入复用缓冲区，避免渲染热路径重复堆分配。
    pub fn sample_dot_matrix_into(
        &self,
        viewport_width: f64,
        scale_factor: f64,
        out: &mut Vec<MatrixDot>,
    ) {
        out.clear();
        let width = if viewport_width.is_finite() && viewport_width > 0.0 {
            viewport_width
        } else {
            self.last_viewport_width
        };
        let m = self.morph_m;
        let operational = m > 0.99;
        let height = if operational {
            HERO_HEIGHT_OPERATIONAL_PX
        } else {
            hero_height_for_morph(m)
        };
        let center = orrery_center(width, height, m);
        let k = core_k_for_morph(m);
        let plate_x = plate_x_for_morph(m);

        let cols = (width / DOT_GRID_SPACING_PX).ceil() as usize + 1;
        let rows = (height / DOT_GRID_SPACING_PX).ceil() as usize + 1;
        out.reserve(cols * rows);

        let ox = ((width - ((cols - 1) as f64) * DOT_GRID_SPACING_PX) * 0.5).round();
        let oy = 5.0;

        let noise_t = self.orbit_time_secs;
        let lens_l2 = (27.0 * k).powi(2);
        let lens_influence_r = 280.0 * k + 60.0;
        let clear_in = 30.0 * k;
        let clear_out = 54.0 * k;
        let max_y = if operational {
            HERO_HEIGHT_OPERATIONAL_PX
        } else {
            height + DOT_GRID_SPACING_PX * 0.5
        };

        for row in 0..rows {
            let base_y = oy + (row as f64) * DOT_GRID_SPACING_PX;
            if base_y > max_y {
                break;
            }
            for col in 0..cols {
                let base_x = ox + (col as f64) * DOT_GRID_SPACING_PX;
                if base_x > width + DOT_GRID_SPACING_PX * 0.5 {
                    break;
                }
                let base_pos = Vec2::new(base_x, base_y);

                // 0. 零切缝半色调过渡带：plate_x 从 -132 滑入 176，方格边长 PITCH * u^0.85 从 10px -> 0px
                let halftone_coverage = if plate_x > -HALFTONE_SEAM_WIDTH_PX + 1e-4 {
                    smoothstep(plate_x + HALFTONE_SEAM_WIDTH_PX, plate_x, base_x)
                } else {
                    0.0
                };

                let render_size_px = if halftone_coverage > 0.001 {
                    ((DOT_GRID_SPACING_PX * halftone_coverage.powf(0.85) * 2.0).round() * 0.5)
                        .clamp(0.0, DOT_GRID_SPACING_PX)
                } else {
                    0.0
                };

                // 完全位于实面底板左侧的格子无需再计算背景噪声与涟漪
                if halftone_coverage > 0.999 && base_x + DOT_GRID_SPACING_PX * 0.5 <= plate_x {
                    out.push(MatrixDot {
                        position: base_pos,
                        grid_position: base_pos,
                        size: DotSize::Px1,
                        render_size_px: DOT_GRID_SPACING_PX,
                        brightness: 0.0,
                        halftone_coverage: 1.0,
                        tint: NodeStatus::Neutral,
                    });
                    continue;
                }

                // 1. 缓慢背景噪声（周期 > 20s）+ 固定 CMB 颗粒
                let bg_wave = background_noise_value(base_x, base_y, noise_t);
                let grain = deterministic_unit(
                    (col as u64).wrapping_mul(997) ^ (row as u64).wrapping_mul(31),
                    42,
                );
                let cmb = bg_wave * 0.75 + grain * 0.25;

                // 2. ZenPie 核心宽域引力透镜（~340px 展开态）向外弯曲 + 紧贴核心一圈淡出
                let from_core = base_pos - center;
                let core_dist = from_core.length();
                let mut disp = Vec2::default();
                let mut core_alpha = 1.0;
                if core_dist > 1e-4 && core_dist < lens_influence_r {
                    let radial = Vec2::new(from_core.x / core_dist, from_core.y / core_dist);
                    let fall = (1.0 - core_dist / lens_influence_r).powi(2);
                    let push = (lens_l2 / core_dist.max(16.0)) * fall;
                    disp = disp + radial.scale(push);
                    core_alpha = smoothstep(clear_in, clear_out, core_dist);
                } else if core_dist <= 1e-4 {
                    core_alpha = 0.0;
                }

                // 3. 有向点阵涟漪叠加（位移 + 亮度 + 对象级状态色）
                let mut ripple_boost = 0.0;
                let mut best_ripple_energy = 0.0;
                let mut tint = NodeStatus::Neutral;
                for ripple in &self.ripples {
                    let (r_disp, r_energy) = ripple.sample_at(base_pos);
                    if r_energy > 1e-4 {
                        disp = disp + r_disp;
                        ripple_boost += r_energy;
                        if ripple.status != NodeStatus::Neutral && r_energy > best_ripple_energy {
                            best_ripple_energy = r_energy;
                            tint = ripple.status;
                        }
                    }
                }

                let final_pos = Vec2::new(
                    snap_to_device_pixel(base_pos.x + disp.x, scale_factor),
                    snap_to_device_pixel(base_pos.y + disp.y, scale_factor),
                );

                // 4. 点尺寸严格取三档（1px / 1.5px / 2px）
                let intensity = (0.58 + 0.62 * cmb + ripple_boost * 1.55) * core_alpha;
                let size = if ripple_boost > 0.40 || intensity > 1.48 {
                    DotSize::Px2
                } else if cmb > 0.72 || ripple_boost > 0.16 {
                    DotSize::Px1_5
                } else {
                    DotSize::Px1
                };

                out.push(MatrixDot {
                    position: final_pos,
                    grid_position: base_pos,
                    size,
                    render_size_px: if halftone_coverage > 0.001 {
                        render_size_px
                    } else {
                        size.as_px()
                    },
                    brightness: intensity.max(0.0),
                    halftone_coverage,
                    tint,
                });
            }
        }
    }

    // ------------------------------------------------------------------------
    // 内部辅助实现
    // ------------------------------------------------------------------------

    fn spawn_route_now(&mut self, request: RouteRequest) {
        // 匹配 `zenpie-orrery.html:2037`：仅展开态（morph_m < 0.5）启用外环工具转移段
        let has_tool_leg = self.morph_m < 0.5
            && request
                .tool_id
                .as_ref()
                .is_some_and(|tid| self.tools.contains_key(tid));

        let total_duration = if has_tool_leg {
            ROUTE_TOOL_SECS
        } else if self.morph_m > 0.5 {
            ROUTE_MODEL_OPERATIONAL_SECS
        } else {
            ROUTE_MODEL_EXPANDED_SECS
                + (ROUTE_MODEL_OPERATIONAL_SECS - ROUTE_MODEL_EXPANDED_SECS) * self.morph_m
        };

        // 若目标含工具星点，按 `starTheta(star, T + dur)` 锁定到达时刻的预测经度。
        let (predicted_tool_longitude_rad, predicted_tool_ring) = if has_tool_leg {
            if let Some(tid) = request.tool_id.as_ref()
                && let Some(tool) = self.tools.get(tid)
            {
                let arrival_orbit_time = self.orbit_time_secs + total_duration;
                let pred_lon = tool
                    .ring
                    .tool_longitude_rad(tool.golden_index, arrival_orbit_time);
                (Some(pred_lon), Some(tool.ring))
            } else {
                (None, None)
            }
        } else {
            (None, None)
        };

        // 立即用当前几何构建并积分连续弧长轨迹，保证首帧投影即可精准定位与发出出发涟漪
        let width = self.last_viewport_width;
        let m = self.morph_m;
        let height = hero_height_for_morph(m);
        let core_k = core_k_for_morph(m);
        let ez = ez_for_morph(m);
        let tk = tk_for_morph(m);
        let center = orrery_center(width, height, m);
        let ring_base_radius = ring_base_radius_px(width, m);
        let core_scale = core_scale_for_morph(m);
        let (rot_y, rot_x) =
            ZenPiePointCloud::sway_angles(self.orbit_time_secs, self.reduced_motion);

        let (_, agent_map, _) = self.project_agents(
            width,
            height,
            center,
            ring_base_radius,
            m,
            core_scale,
            rot_y,
            rot_x,
        );
        let (_, pool_map) = self.project_pools(
            width,
            height,
            center,
            ring_base_radius,
            ez,
            tk,
            m,
            core_scale,
            rot_y,
            rot_x,
        );

        let mut cached_agent_pos = Vec2::default();
        let mut cached_pool_pos = Vec2::default();
        let path = if let (Some(agent), Some(pool)) = (
            agent_map.get(&request.agent_id),
            pool_map.get(&request.pool_id),
        ) {
            cached_agent_pos = agent.position;
            cached_pool_pos = pool.position;
            let tool_target = if has_tool_leg {
                predicted_tool_ring.zip(predicted_tool_longitude_rad)
            } else {
                None
            };
            Some(build_and_time_route_path(
                center,
                core_k,
                ring_base_radius,
                ez,
                tk,
                m,
                agent,
                pool,
                tool_target,
                total_duration,
            ))
        } else {
            None
        };

        self.active_routes.push(ActiveRouteState {
            request,
            elapsed: 0.0,
            total_duration,
            has_tool_leg,
            predicted_tool_longitude_rad,
            predicted_tool_ring,
            path,
            cached_width_px: width.round() as i32,
            cached_morph_milli: (m * 1000.0).round() as i32,
            cached_agent_pos,
            cached_pool_pos,
            emitted_departure_wave: false,
            emitted_core_exit_wave: false,
            emitted_pool_hit: false,
            emitted_arrival_wave: false,
            next_bow_emit_secs: 0.0,
        });
    }

    fn step_routes_and_ripples(&mut self, dt: f64) {
        // 先老化现有涟漪并移除过期项
        for ripple in &mut self.ripples {
            ripple.age_secs += dt;
        }
        self.ripples.retain(|r| r.age_secs < r.lifetime_secs);

        // 操作态（morph_m >= 0.5）抑制外环工具转移段，防止收起过程悬空
        if self.morph_m >= 0.5 {
            self.active_routes.retain(|r| !r.has_tool_leg);
        }

        if self.active_routes.is_empty() {
            return;
        }

        // 先计算一次当前节点几何，确保弓形波和冲量波方向严格对应实时连续弧长轨迹。
        let width = self.last_viewport_width;
        let m = self.morph_m;
        let height = hero_height_for_morph(m);
        let core_k = core_k_for_morph(m);
        let ez = ez_for_morph(m);
        let tk = tk_for_morph(m);
        let center = orrery_center(width, height, m);
        let ring_base_radius = ring_base_radius_px(width, m);
        let core_scale = core_scale_for_morph(m);
        let (rot_y, rot_x) =
            ZenPiePointCloud::sway_angles(self.orbit_time_secs, self.reduced_motion);

        let (_, agent_map, _) = self.project_agents(
            width,
            height,
            center,
            ring_base_radius,
            m,
            core_scale,
            rot_y,
            rot_x,
        );
        let (_, pool_map) = self.project_pools(
            width,
            height,
            center,
            ring_base_radius,
            ez,
            tk,
            m,
            core_scale,
            rot_y,
            rot_x,
        );

        let width_px = width.round() as i32;
        let morph_milli = (m * 1000.0).round() as i32;
        let quiet = if m > 0.5 { 0.45 } else { 1.0 };

        let mut new_ripples = Vec::new();
        let mut starburst_tools = Vec::new();
        let mut arrived_pools = Vec::new();

        for route in &mut self.active_routes {
            route.elapsed += dt;
            let Some(agent) = agent_map.get(&route.request.agent_id) else {
                continue;
            };
            let Some(pool) = pool_map.get(&route.request.pool_id) else {
                continue;
            };

            // 视口宽度、姿态 morph_m 或端点因 300ms 重排发生位移时，无缝重采样连续轨迹（绝不脱锚）
            let needs_rebuild = route.path.is_none()
                || route.cached_width_px != width_px
                || route.cached_morph_milli != morph_milli
                || route.cached_agent_pos.distance(agent.position) > 1.0
                || route.cached_pool_pos.distance(pool.position) > 1.0;
            if needs_rebuild {
                let tool_target = if route.has_tool_leg && m < 0.5 {
                    route
                        .predicted_tool_ring
                        .zip(route.predicted_tool_longitude_rad)
                } else {
                    None
                };
                route.path = Some(build_and_time_route_path(
                    center,
                    core_k,
                    ring_base_radius,
                    ez,
                    tk,
                    m,
                    agent,
                    pool,
                    tool_target,
                    route.total_duration,
                ));
                route.cached_width_px = width_px;
                route.cached_morph_milli = morph_milli;
                route.cached_agent_pos = agent.position;
                route.cached_pool_pos = pool.position;
            }

            let Some(path) = route.path.as_ref() else {
                continue;
            };

            // 1. 出发有向弧形波（`dir: [hx, hy], lobe: 2`）
            if !route.emitted_departure_wave {
                route.emitted_departure_wave = true;
                let p0 = path.samples[0];
                new_ripples.push(DirectionalRipple {
                    origin: Vec2::new(p0.x, p0.y),
                    direction: Vec2::new(p0.hx, p0.hy).normalized_or(Vec2::new(1.0, 0.0)),
                    age_secs: 0.0,
                    lifetime_secs: 0.85,
                    speed_px_per_sec: 150.0,
                    amplitude: 0.95 * quiet,
                    width_px: 16.0,
                    has_back_rebound: false,
                    status: route.request.status,
                });
            }

            // 2. 飞行途中每 72ms 发射 1.3× 弓形波（始终跑在光点前面）
            while route.elapsed >= route.next_bow_emit_secs
                && route.next_bow_emit_secs < route.total_duration
            {
                let emit_t = route.next_bow_emit_secs;
                let q = sample_route_at(&path.samples, route.total_duration, emit_t);
                if q.phase != RoutePhase::CoreTraversal && emit_t > 0.040 {
                    let bow_speed =
                        (q.speed_px_per_sec * BOW_WAVE_SPEED_MULTIPLIER).clamp(150.0, 560.0);
                    let amp = 0.50 * quiet * (0.55 + q.speed_px_per_sec / 450.0).min(1.0);
                    new_ripples.push(DirectionalRipple {
                        origin: q.position,
                        direction: q.velocity_dir,
                        age_secs: (route.elapsed - emit_t).max(0.0),
                        lifetime_secs: 0.42,
                        speed_px_per_sec: bow_speed,
                        amplitude: amp,
                        width_px: 11.0,
                        has_back_rebound: false,
                        status: route.request.status,
                    });
                }
                route.next_bow_emit_secs += BOW_WAVE_INTERVAL_SECS;
            }

            // 3. 核心出口波（`tau_out`）
            if !route.emitted_core_exit_wave && route.elapsed >= path.tau_out {
                route.emitted_core_exit_wave = true;
                let p = path.samples[path.out_idx];
                new_ripples.push(DirectionalRipple {
                    origin: Vec2::new(p.x, p.y),
                    direction: Vec2::new(p.hx, p.hy).normalized_or(Vec2::new(1.0, 0.0)),
                    age_secs: 0.0,
                    lifetime_secs: 0.90,
                    speed_px_per_sec: 175.0,
                    amplitude: 0.85 * quiet,
                    width_px: 16.0,
                    has_back_rebound: false,
                    status: route.request.status,
                });
            }

            // 4. 触达/掠过密钥池（`tau_pool`）：记录行星微闪 + 惯性动量波与小回落环
            if !route.emitted_pool_hit && route.elapsed >= path.tau_pool {
                route.emitted_pool_hit = true;
                arrived_pools.push(route.request.pool_id.clone());
                let p = path.samples[path.pool_idx];
                new_ripples.push(DirectionalRipple {
                    origin: Vec2::new(p.x, p.y),
                    direction: Vec2::new(p.hx, p.hy).normalized_or(Vec2::new(1.0, 0.0)),
                    age_secs: 0.0,
                    lifetime_secs: if route.has_tool_leg { 0.70 } else { 1.05 },
                    speed_px_per_sec: 140.0,
                    amplitude: (if route.has_tool_leg { 0.45 } else { 0.85 }) * quiet,
                    width_px: 14.0,
                    has_back_rebound: !route.has_tool_leg,
                    status: route.request.status,
                });
            }

            // 5. 抵达外环工具星点（`total_duration`）：激发抵达波与 140ms+3s 衍射星芒
            if !route.emitted_arrival_wave && route.elapsed >= route.total_duration {
                route.emitted_arrival_wave = true;
                if route.has_tool_leg {
                    let p = *path.samples.last().expect("route path non-empty");
                    new_ripples.push(DirectionalRipple {
                        origin: Vec2::new(p.x, p.y),
                        direction: Vec2::new(p.hx, p.hy).normalized_or(Vec2::new(1.0, 0.0)),
                        age_secs: 0.0,
                        lifetime_secs: 1.05,
                        speed_px_per_sec: 140.0,
                        amplitude: 0.80 * quiet,
                        width_px: 16.0,
                        has_back_rebound: true,
                        status: route.request.status,
                    });
                    if let Some(tid) = route.request.tool_id.as_ref() {
                        let post_impact_age = (route.elapsed - route.total_duration).max(1e-4);
                        starburst_tools.push((tid.clone(), post_impact_age));
                    }
                }
            }
        }

        self.ripples.extend(new_ripples);
        if self.ripples.len() > 56 {
            let excess = self.ripples.len() - 56;
            self.ripples.drain(0..excess);
        }
        for pool_id in arrived_pools {
            self.pool_glints.insert(pool_id, 0.0);
        }
        for (tid, age) in starburst_tools {
            if let Some(tool) = self.tools.get_mut(&tid) {
                tool.starburst_age = Some(age);
            }
        }
        self.active_routes.retain(|r| r.elapsed < r.total_duration);
    }

    fn project_rings(
        &self,
        center: Vec2,
        ring_base_radius: f64,
        ez: f64,
        tk: f64,
        scale_factor: f64,
    ) -> [RingSnapshot; 3] {
        let mut snapshots = Vec::with_capacity(3);
        for (idx, ring) in RingId::ALL.into_iter().enumerate() {
            let radius = ring_base_radius * ring.radius_ratio();
            let inc_deg = ring.inclination_deg();
            let rx = radius * inc_deg.to_radians().cos();
            let ry = radius * ez;
            let epoch_lon = ring.epoch_longitude_rad(self.orbit_time_secs);

            let draw_progress = if self.reduced_motion {
                1.0
            } else {
                let start = 0.05 + (idx as f64) * 0.12;
                let span = 1.35;
                ease_out(((self.startup_elapsed_secs - start) / span).clamp(0.0, 1.0))
            };

            let has_stroke = ring != RingId::RingII;
            let mut ticks = Vec::new();
            let mut particles = Vec::new();

            if has_stroke {
                // I 环 48 刻度（7.5°，每 45° 一主刻度）；III 环 72 刻度（5°，每 30° 一主刻度）
                let (tick_count, major_every, scale) = match ring {
                    RingId::RingI => (48usize, 6usize, 1.0_f64),
                    RingId::RingIII => (72usize, 6usize, 0.85_f64),
                    RingId::RingII => (0, 1, 1.0),
                };
                ticks.reserve(tick_count);
                for i in 0..tick_count {
                    let lon = (epoch_lon + TAU * (i as f64) / (tick_count as f64)).rem_euclid(TAU);
                    let is_epoch = i == 0;
                    let is_major = is_epoch || (i % major_every == 0);
                    let half_len = if is_epoch {
                        6.5 * scale
                    } else if is_major {
                        4.2 * scale
                    } else {
                        2.4 * scale
                    };
                    let (p_inner, depth, _) =
                        ring_point_3d(center, (radius - half_len).max(1.0), inc_deg, lon, ez, tk);
                    let (p_outer, _, _) =
                        ring_point_3d(center, radius + half_len, inc_deg, lon, ez, tk);
                    ticks.push(RingTick {
                        longitude_rad: lon,
                        is_epoch,
                        is_major,
                        inner_point: p_inner,
                        outer_point: p_outer,
                        depth,
                    });
                }
            } else {
                // II 环不画线：纪元短标 + 360 颗按黄金角排布的粒子带（+10° 倾角）
                let (epoch_p_in, depth, _) =
                    ring_point_3d(center, (radius - 6.0).max(1.0), inc_deg, epoch_lon, ez, tk);
                let (epoch_p_out, _, _) =
                    ring_point_3d(center, radius + 6.0, inc_deg, epoch_lon, ez, tk);
                ticks.push(RingTick {
                    longitude_rad: epoch_lon,
                    is_epoch: true,
                    is_major: true,
                    inner_point: epoch_p_in,
                    outer_point: epoch_p_out,
                    depth,
                });

                particles.reserve(RING_II_PARTICLE_COUNT);
                for i in 0..RING_II_PARTICLE_COUNT {
                    let base_lon = golden_angle_longitude_rad(i);
                    let lon = (base_lon + epoch_lon).rem_euclid(TAU);
                    let f = ((i as f64) * PHI).fract();
                    let radial_jitter = (f - 0.5) * 7.0;
                    let (raw, p_depth, _) =
                        ring_point_3d(center, radius + radial_jitter, inc_deg, lon, ez, tk);
                    let pos = Vec2::new(
                        snap_to_device_pixel(raw.x, scale_factor),
                        snap_to_device_pixel(raw.y, scale_factor),
                    );
                    let size = if i % 11 == 0 {
                        DotSize::Px1_5
                    } else {
                        DotSize::Px1
                    };
                    particles.push(RingIIParticle {
                        index: i,
                        longitude_rad: lon,
                        position: pos,
                        depth: p_depth,
                        size,
                    });
                }
            }

            snapshots.push(RingSnapshot {
                id: ring,
                radius,
                inclination_deg: inc_deg,
                radius_x: rx,
                radius_y: ry,
                epoch_longitude_rad: epoch_lon,
                draw_progress,
                has_stroke,
                ticks,
                particles,
            });
        }

        let mut iter = snapshots.into_iter();
        let r1 = iter.next().expect("RingId::ALL has 3 elements (RingI)");
        let r2 = iter.next().expect("RingId::ALL has 3 elements (RingII)");
        let r3 = iter.next().expect("RingId::ALL has 3 elements (RingIII)");
        [r1, r2, r3]
    }

    #[allow(clippy::too_many_arguments)]
    fn project_agents(
        &self,
        width: f64,
        hero_height: f64,
        center: Vec2,
        ring_base_radius: f64,
        m: f64,
        core_scale_px: f64,
        rot_y: f64,
        rot_x: f64,
    ) -> (
        Vec<ProjectedAgent>,
        HashMap<String, ProjectedAgent>,
        Vec<Vec2>,
    ) {
        let mut ordered: Vec<&TrackedAgent> = self.agents.values().collect();
        ordered.sort_by_key(|a| (a.order_rank, a.id.as_str()));

        let active_count = ordered.iter().filter(|a| !a.fading_out).count().max(1);
        let mut list = Vec::with_capacity(ordered.len());
        let mut map = HashMap::with_capacity(ordered.len());

        // 展开态西侧子午弧几何；操作态紧贴半色调过渡带右侧的整洁竖列（并保证上下 >= 8px 安全边距）。
        let rx_w = (width * 0.270)
            .min(346.0)
            .min(center.x - 108.0)
            .max(ring_base_radius * 1.35)
            .max(96.0);
        let ry_w = 128.0_f64;
        let operational_x = (OPERATIONAL_SLAB_WIDTH_PX + HALFTONE_SEAM_WIDTH_PX + 32.0)
            .min(center.x - 76.0)
            .max(OPERATIONAL_SLAB_WIDTH_PX + 108.0);

        // 操作态行中心 y 严格约束在 [14px, hero_height - 14px] 内，保证 11px 文字距顶/底边框 >= 8px
        let op_half_span = (hero_height * 0.5 - 14.0).max(10.0);
        let op_step = if active_count <= 1 {
            0.0
        } else {
            ((op_half_span * 2.0) / ((active_count - 1) as f64)).min(13.5)
        };

        for agent in ordered {
            let centered_slot = agent.slot_pos - 0.5 * ((active_count - 1) as f64);

            // 展开态西侧子午弧（对称展开，14°/槽，上限 ±40°）
            let arc_step_deg = if active_count <= 5 {
                14.0
            } else {
                80.0 / ((active_count - 1) as f64)
            };
            let arc_rad = (180.0 - centered_slot * arc_step_deg).to_radians();
            let expanded_pos = Vec2::new(
                center.x + rx_w * arc_rad.cos(),
                center.y + ry_w * arc_rad.sin(),
            );

            let op_y =
                (center.y + centered_slot * op_step).clamp(14.0, (hero_height - 14.0).max(14.0));
            let operational_pos = Vec2::new(operational_x, op_y);

            let position = expanded_pos.lerp(operational_pos, m);

            let entry_local = ZenPiePointCloud::entry_anchor_local(agent.slot_pos, active_count);
            let (conduit_entry, _) =
                ZenPiePointCloud::project_local(entry_local, center, core_scale_px, rot_y, rot_x);
            let conduit_curve = CubicBezier2D::horizontal_conduit(position, conduit_entry);
            let status = self
                .agent_statuses
                .get(&agent.id)
                .copied()
                .unwrap_or(NodeStatus::Neutral);

            let projected = ProjectedAgent {
                id: agent.id.clone(),
                label: agent.label.clone(),
                selected: agent.selected,
                status,
                position,
                conduit_entry,
                conduit_curve,
                opacity: agent.opacity,
            };
            map.insert(projected.id.clone(), projected.clone());
            list.push(projected);
        }

        // 西侧子午弧线（138°..=222°，每 3° 采样，随 m 线性收拢为竖线段）
        let mut west_meridian = Vec::with_capacity(29);
        let mut deg = 138.0_f64;
        while deg <= 222.0 + 1e-6 {
            let rad = deg.to_radians();
            let e = Vec2::new(center.x + rx_w * rad.cos(), center.y + ry_w * rad.sin());
            let c = Vec2::new(operational_x, center.y + ((deg - 180.0) / 42.0) * 30.0);
            west_meridian.push(e.lerp(c, m));
            deg += 3.0;
        }

        (list, map, west_meridian)
    }

    #[allow(clippy::too_many_arguments)]
    fn project_pools(
        &self,
        width: f64,
        hero_height: f64,
        center: Vec2,
        ring_base_radius: f64,
        ez: f64,
        tk: f64,
        m: f64,
        core_scale_px: f64,
        rot_y: f64,
        rot_x: f64,
    ) -> (Vec<ProjectedPool>, HashMap<String, ProjectedPool>) {
        let mut ordered: Vec<&TrackedPool> = self.pools.values().collect();
        ordered.sort_by_key(|p| (p.order_rank, p.id.as_str()));

        let active_count = ordered.iter().filter(|p| !p.fading_out).count().max(1);
        let mut list = Vec::with_capacity(ordered.len());
        let mut map = HashMap::with_capacity(ordered.len());

        // 找出当前悬停（优先）或选中 Agent 正在使用的主密钥池（用于强调 Agent → Core → Pool 脊梁线）
        let primary_active_pool: Option<&str> = self
            .hovered_agent_id
            .as_deref()
            .and_then(|id| self.agents.get(id).filter(|a| !a.fading_out))
            .or_else(|| self.agents.values().find(|a| a.selected && !a.fading_out))
            .or_else(|| self.agents.values().find(|a| !a.fading_out))
            .and_then(|a| a.pool_ids.first().map(String::as_str));

        let r1 = ring_base_radius * RingId::RingI.radius_ratio();
        let inc1 = RingId::RingI.inclination_deg();
        // 操作态密钥池铺展到 W - 186px，使导出导管横跨整条 86px 操作栏
        let operational_x = (width - 186.0).max(center.x + 110.0).min(width - 96.0);

        let op_half_span = (hero_height * 0.5 - 14.0).max(10.0);
        let op_step = if active_count <= 1 {
            0.0
        } else {
            ((op_half_span * 2.0) / ((active_count - 1) as f64)).min(17.5)
        };

        for (pool_idx, pool) in ordered.into_iter().enumerate() {
            let centered_slot = pool.slot_pos - 0.5 * ((active_count - 1) as f64);
            // I 环东侧以 36° 等距排布
            let base_lon_deg = centered_slot * POOL_SPACING_DEG;
            // 仅作 ≤ ±1.6° 的微幅天平动，绝不漂移
            let libration_deg = if self.reduced_motion {
                0.0
            } else {
                let lib_period = 37.0 + (pool_idx as f64) * 7.0;
                POOL_LIBRATION_MAX_DEG
                    * (TAU * self.orbit_time_secs / lib_period + pool.libration_phase).sin()
            };
            let lon_rad = (base_lon_deg + libration_deg).to_radians();
            let (expanded_pos, _, world_pos) = ring_point_3d(center, r1, inc1, lon_rad, ez, tk);

            let op_y =
                (center.y + centered_slot * op_step).clamp(14.0, (hero_height - 14.0).max(14.0));
            let operational_pos = Vec2::new(operational_x, op_y);
            let position = expanded_pos.lerp(operational_pos, m);

            let light_dir_to_core = (center - position).normalized_or(Vec2::new(-1.0, 0.0));
            let is_active = primary_active_pool == Some(pool.id.as_str());
            let glint = self
                .pool_glints
                .get(&pool.id)
                .map_or(0.0, |age| (-age * 4.0).exp());

            let exit_local = ZenPiePointCloud::exit_anchor_local(pool.slot_pos, active_count);
            let (conduit_exit, _) =
                ZenPiePointCloud::project_local(exit_local, center, core_scale_px, rot_y, rot_x);
            let conduit_curve = CubicBezier2D::horizontal_conduit(conduit_exit, position);

            // 仅启用中的 API Key 显示为绕池卫星（周期 11..=19s，含前后深度用于行星遮挡排序）
            let sat_count = pool.satellite_keys.len();
            let mut satellites = Vec::with_capacity(sat_count);
            let rm = if is_active { 11.0 } else { 9.5 };
            for (k_idx, key) in pool.satellite_keys.iter().enumerate() {
                let hash = fnv1a_hash(&key.id);
                let period = KEY_SATELLITE_MIN_PERIOD_SECS
                    + (KEY_SATELLITE_MAX_PERIOD_SECS - KEY_SATELLITE_MIN_PERIOD_SECS)
                        * deterministic_unit(hash, 7);
                let initial_phase = if sat_count > 0 {
                    TAU * (k_idx as f64) / (sat_count as f64)
                } else {
                    0.0
                };
                let phase = (initial_phase + TAU * self.orbit_time_secs / period).rem_euclid(TAU);
                let (sp, cp) = phase.sin_cos();
                let sat_pos = Vec2::new(
                    position.x + rm * cp,
                    position.y + rm * sp * ez * 0.9 - rm * cp * 0.12,
                );
                satellites.push(ProjectedKeySatellite {
                    id: key.id.clone(),
                    status: key.status,
                    position: sat_pos,
                    depth: sp,
                    orbit_period_secs: period,
                    phase_rad: phase,
                });
            }

            let projected = ProjectedPool {
                id: pool.id.clone(),
                label: pool.label.clone(),
                status: pool.status,
                is_active,
                base_longitude_rad: base_lon_deg.to_radians(),
                libration_deg,
                position,
                world_pos,
                light_dir_to_core,
                conduit_exit,
                conduit_curve,
                available_keys: pool.available_keys,
                total_keys: pool.total_keys,
                satellites,
                glint,
                opacity: pool.opacity,
            };
            map.insert(projected.id.clone(), projected.clone());
            list.push(projected);
        }

        (list, map)
    }

    fn project_tools(
        &self,
        center: Vec2,
        ring_base_radius: f64,
        ez: f64,
        tk: f64,
    ) -> (Vec<ProjectedTool>, HashMap<String, ProjectedTool>) {
        let mut ordered: Vec<&TrackedTool> = self.tools.values().collect();
        ordered.sort_by_key(|t| (t.ring, t.golden_index));

        let mut list = Vec::with_capacity(ordered.len());
        let mut map = HashMap::with_capacity(ordered.len());

        for tool in ordered {
            // 1:1 对齐 HTML 原型 `starTheta`：`base_deg + golden_index * GOLDEN_ANGLE + w * T`
            let lon = tool
                .ring
                .tool_longitude_rad(tool.golden_index, self.orbit_time_secs);
            let r = ring_base_radius * tool.ring.radius_ratio();
            let (position, depth, _) =
                ring_point_3d(center, r, tool.ring.inclination_deg(), lon, ez, tk);
            let starburst_intensity = tool.starburst_age.map_or(0.0, starburst_envelope);

            let projected = ProjectedTool {
                id: tool.id.clone(),
                label: tool.label.clone(),
                kind: tool.kind,
                ring: tool.ring,
                golden_index: tool.golden_index,
                longitude_rad: lon,
                position,
                depth,
                starburst_intensity,
                opacity: tool.opacity,
            };
            map.insert(projected.id.clone(), projected.clone());
            list.push(projected);
        }

        (list, map)
    }

    #[allow(clippy::too_many_arguments)]
    fn project_routes(
        &self,
        viewport_width: f64,
        morph_m: f64,
        center: Vec2,
        core_k: f64,
        ring_base_radius: f64,
        ez: f64,
        tk: f64,
        agent_map: &HashMap<String, ProjectedAgent>,
        pool_map: &HashMap<String, ProjectedPool>,
        core_highlights: &mut Vec<CoreTraversalHighlight>,
    ) -> Vec<ProjectedRoute> {
        const TRAIL_SEGMENTS: usize = 22;
        const TRAIL_STEP_SECS: f64 = 0.019; // 22 * 19ms ≈ 418ms 彗尾

        let width_px = viewport_width.round() as i32;
        let morph_milli = (morph_m * 1000.0).round() as i32;
        let mut out = Vec::with_capacity(self.active_routes.len());
        for route in &self.active_routes {
            let Some(agent) = agent_map.get(&route.request.agent_id) else {
                continue;
            };
            let Some(pool) = pool_map.get(&route.request.pool_id) else {
                continue;
            };

            // 视口尺寸/姿态未变时零拷贝复用缓存路径；resize/morph 首帧即无缝重投影，绝不脱锚
            let temp_path;
            let cache_valid = route.path.is_some()
                && route.cached_width_px == width_px
                && route.cached_morph_milli == morph_milli
                && route.cached_agent_pos.distance(agent.position) <= 1.0
                && route.cached_pool_pos.distance(pool.position) <= 1.0;
            let path = if cache_valid {
                route.path.as_ref().expect("checked cache_valid")
            } else {
                let tool_target = if route.has_tool_leg && morph_m < 0.5 {
                    route
                        .predicted_tool_ring
                        .zip(route.predicted_tool_longitude_rad)
                } else {
                    None
                };
                temp_path = build_and_time_route_path(
                    center,
                    core_k,
                    ring_base_radius,
                    ez,
                    tk,
                    morph_m,
                    agent,
                    pool,
                    tool_target,
                    route.total_duration,
                );
                &temp_path
            };

            let eval = sample_route_at(&path.samples, route.total_duration, route.elapsed);

            let t_in = path.tau_in;
            let t_out = path.tau_out;
            let dwell_span = (t_out - t_in).max(1e-4);
            if route.elapsed >= t_in - 0.02 && route.elapsed <= t_out + 0.14 {
                let seg_t = ((route.elapsed - t_in) / dwell_span).clamp(0.0, 1.0);
                core_highlights.push(CoreTraversalHighlight {
                    entry: agent.conduit_entry,
                    exit: pool.conduit_exit,
                    progress: seg_t,
                    status: route.request.status,
                });
            }

            // 22 段 420ms 彗尾采样（新 → 旧），O(log N) 二分查询，核心内部隐藏，外环后半球衰减 0.5
            let mut trail = Vec::with_capacity(TRAIL_SEGMENTS + 1);
            let mut trail_vis = Vec::with_capacity(TRAIL_SEGMENTS + 1);
            for k in 0..=TRAIL_SEGMENTS {
                let sample_t = (route.elapsed - (k as f64) * TRAIL_STEP_SECS).max(0.0);
                let sample = sample_route_at(&path.samples, route.total_duration, sample_t);
                let vis = if sample.phase == RoutePhase::CoreTraversal {
                    0.0
                } else if sample.phase == RoutePhase::SpiralToTool && !sample.front {
                    0.5
                } else {
                    1.0
                };
                trail.push(sample.position);
                trail_vis.push(vis);
            }

            let predicted_tool_intercept = route
                .predicted_tool_longitude_rad
                .zip(route.predicted_tool_ring)
                .map(|(lon, ring)| {
                    let r = ring_base_radius * ring.radius_ratio();
                    ring_point_3d(center, r, ring.inclination_deg(), lon, ez, tk).0
                });

            // 若指向外环工具且临近/处于转移阶段，直接复用已采样的 110 点三维等角转移螺线（零重复三角计算）
            let t_pool = path.tau_pool;
            let has_spiral_samples = path.samples.len() > path.pool_idx + 1;
            let (spiral_path, spiral_opacity) =
                if route.has_tool_leg && has_spiral_samples && route.elapsed > t_pool - 0.30 {
                    let fade_in = smoothstep(t_pool - 0.30, t_pool + 0.10, route.elapsed);
                    let fade_out = if route.elapsed > route.total_duration {
                        (1.0 - (route.elapsed - route.total_duration) / 0.40).clamp(0.0, 1.0)
                    } else {
                        1.0
                    };
                    let opacity = fade_in.min(fade_out);
                    let path_pts: Vec<(Vec2, bool)> = path.samples[path.pool_idx..]
                        .iter()
                        .map(|s| (Vec2::new(s.x, s.y), s.front))
                        .collect();
                    (path_pts, opacity)
                } else {
                    (Vec::new(), 0.0)
                };

            out.push(ProjectedRoute {
                id: route.request.id,
                agent_id: route.request.agent_id.clone(),
                pool_id: route.request.pool_id.clone(),
                tool_id: route.request.tool_id.clone(),
                status: route.request.status,
                phase: eval.phase,
                progress: (route.elapsed / route.total_duration).clamp(0.0, 1.0),
                head_position: eval.position,
                head_inside_core: eval.phase == RoutePhase::CoreTraversal,
                head_front: eval.front,
                velocity_dir: eval.velocity_dir,
                trail,
                trail_vis,
                predicted_tool_intercept,
                spiral_path,
                spiral_opacity,
            });
        }
        out
    }

    #[allow(clippy::too_many_arguments)]
    fn project_core_points(
        &self,
        center: Vec2,
        core_scale_px: f64,
        core_k: f64,
        rot_y: f64,
        rot_x: f64,
        scale_factor: f64,
        highlights: &[CoreTraversalHighlight],
    ) -> Vec<CorePointProjected> {
        let mut out = Vec::with_capacity(self.core_cloud.samples().len());
        let condense_norm = if self.reduced_motion {
            1.0
        } else {
            (self.startup_elapsed_secs / STARTUP_CORE_CONDENSE_SECS).clamp(0.0, 1.0)
        };
        let band0 = rot_y * 1.4;
        let dot_base = (1.25 * core_k + 0.12).max(0.70);
        let core_center = Vec2::new(center.x, center.y - 2.0 * core_k);

        for sample in self.core_cloud.samples() {
            let local_t = if self.reduced_motion {
                1.0
            } else {
                let span = (1.0 - sample.condense_delay).max(0.15);
                ease_out(((condense_norm - sample.condense_delay) / span).clamp(0.0, 1.0))
            };

            let scattered = Vec3::new(
                sample.local.x + sample.scatter_offset.x * (1.0 - local_t),
                sample.local.y + sample.scatter_offset.y * (1.0 - local_t),
                sample.local.z * local_t,
            );
            let (raw_pos, depth) = ZenPiePointCloud::project_local(
                scattered,
                core_center,
                core_scale_px,
                rot_y,
                rot_x,
            );
            let pos = Vec2::new(
                snap_to_device_pixel(raw_pos.x, scale_factor),
                snap_to_device_pixel(raw_pos.y, scale_factor),
            );

            // 检查是否被正在斜穿标志的请求波前点亮
            let mut illumination = 0.0_f64;
            let mut tint = NodeStatus::Live;
            let sigma2 = 2.0 * 25.0 * core_k * core_k;
            for h in highlights {
                let seg = h.exit - h.entry;
                for j in 0..4 {
                    let p_t = (h.progress - (j as f64) * 0.18).clamp(0.0, 1.0);
                    let probe = h.entry + seg.scale(p_t);
                    let dx = pos.x - probe.x;
                    let dy = pos.y - probe.y;
                    let w = 1.0 - (j as f64) * 0.22;
                    let e = (-(dx * dx + dy * dy) / sigma2.max(4.0)).exp() * w;
                    if e > illumination {
                        illumination = e;
                        tint = h.status;
                    }
                }
            }

            // 2 暗折面 @ 0.46 alpha vs 2 实折面 @ 0.96 alpha + 随三维摆动滑动的对角高光带
            let base_facet = if sample.dim { 0.46 } else { 0.96 };
            let mut alpha = base_facet * (0.55 + 0.45 * sample.coverage);
            let band = ((pos.x - core_center.x) + (pos.y - core_center.y) * 0.6)
                / (40.0 * core_k.max(0.2))
                - band0;
            let sheen = 0.28 * (-(band * band) / 0.05).exp() * (if sample.dim { 0.6 } else { 1.0 });
            alpha += sheen;
            if illumination > 0.02 {
                alpha += 0.6 * illumination;
            }
            let intro_alpha = smoothstep(0.0, 0.25, local_t);
            alpha *= (0.88 + 0.12 * depth.clamp(-1.0, 1.0)) * intro_alpha;

            let render_size_px = dot_base * (0.7 + 0.3 * sample.coverage);
            let size = if illumination > 0.35 {
                DotSize::Px2
            } else if render_size_px >= 1.25 {
                DotSize::Px1_5
            } else {
                DotSize::Px1
            };

            out.push(CorePointProjected {
                position: pos,
                depth,
                alpha: alpha.clamp(0.0, 1.0),
                illumination,
                tint,
                dim: sample.dim,
                render_size_px,
                size,
            });
        }
        out
    }
}

// ============================================================================
// 路由轨迹数学与连续引力井弧长速度场（1:1 匹配 `zenpie-orrery.html:1990-2156`）
// ============================================================================

#[derive(Debug, Clone, Copy)]
struct RouteKinematics {
    phase: RoutePhase,
    position: Vec2,
    velocity_dir: Vec2,
    speed_px_per_sec: f64,
    front: bool,
}

#[inline]
fn lerp_f64(a: f64, b: f64, t: f64) -> f64 {
    a + (b - a) * t
}

/// 计算等角转移螺线的有符号角跨度（rad），1:1 匹配 `zenpie-orrery.html:2113-2114`：
/// 先取最短角差 `[-π, π]`，当 `|dth| < 0.35` 时沿同向微推 `±0.5` rad（绝不加 `±2π` 甩圈）。
#[must_use]
pub fn spiral_delta_theta_rad(theta0: f64, theta1: f64) -> f64 {
    let mut dth = shortest_angle_diff_rad(theta1, theta0);
    if dth.abs() < 0.35 {
        dth += if dth >= 0.0 { 0.5 } else { -0.5 };
    }
    dth
}

/// 构建一条连续采样路由路径并按 HTML 原型 `timeVoyage` 积分引力井弧长速度场：
/// - Leg 1 (`Agent -> Core inlet`)：70 段水平三次贝塞尔采样（`HANDLE = 1/φ²`）
/// - Leg 0 (`inlet -> outlet`)：13 个核心内部线性采样点，固定 `200ms` 停留依次点亮核心点云
/// - Leg 2 (`Core outlet -> Pool`)：70 段水平三次贝塞尔采样
/// - Leg 3（可选，仅 `tool_target.is_some()` 且 `morph_m < 0.5`）：110 段三维倾角等角螺线采样
#[allow(clippy::too_many_arguments)]
fn build_and_time_route_path(
    center: Vec2,
    core_k: f64,
    ring_base_radius: f64,
    ez: f64,
    tk: f64,
    morph_m: f64,
    agent: &ProjectedAgent,
    pool: &ProjectedPool,
    tool_target: Option<(RingId, f64)>,
    dur_secs: f64,
) -> TimedRoutePath {
    const LEG1_SEGMENTS: usize = 70;
    const CORE_SEGMENTS: usize = 14;
    const LEG2_SEGMENTS: usize = 70;
    const SPIRAL_SEGMENTS: usize = 110;

    let has_tool = tool_target.is_some() && morph_m < 0.5;
    let capacity = (LEG1_SEGMENTS + 1)
        + (CORE_SEGMENTS - 1)
        + (LEG2_SEGMENTS + 1)
        + if has_tool { SPIRAL_SEGMENTS } else { 0 };
    let mut pts = Vec::with_capacity(capacity);

    let blank = |x: f64, y: f64, inside: bool, front: bool, leg: u8| RouteSample {
        x,
        y,
        s: 0.0,
        tau: 0.0,
        hx: 1.0,
        hy: 0.0,
        v: 0.0,
        inside,
        front,
        leg,
    };

    // Leg 1: Agent -> Core inlet (70 segments = 71 samples)
    for i in 0..=LEG1_SEGMENTS {
        let t = (i as f64) / (LEG1_SEGMENTS as f64);
        let p = agent.conduit_curve.eval(t);
        pts.push(blank(p.x, p.y, false, true, 1));
    }
    let in_idx = pts.len() - 1;

    // Leg 0: inlet -> outlet inside ZenPie mark (13 interior linear samples)
    for i in 1..CORE_SEGMENTS {
        let t = (i as f64) / (CORE_SEGMENTS as f64);
        let p = agent.conduit_entry.lerp(pool.conduit_exit, t);
        pts.push(blank(p.x, p.y, true, true, 0));
    }

    // Leg 2: Core outlet -> Pool (70 segments = 71 samples)
    let out_idx = pts.len();
    for i in 0..=LEG2_SEGMENTS {
        let t = (i as f64) / (LEG2_SEGMENTS as f64);
        let p = pool.conduit_curve.eval(t);
        pts.push(blank(p.x, p.y, false, true, 2));
    }
    let pool_idx = pts.len() - 1;

    // Leg 3: Pool -> predicted tool star (110 3D inclined equiangular spiral samples)
    if let Some((end_ring, end_theta)) = tool_target
        && morph_m < 0.5
    {
        let r0 = (ring_base_radius * RingId::RingI.radius_ratio()).max(1.0);
        let r1 = (ring_base_radius * end_ring.radius_ratio()).max(1.0);
        let inc0 = RingId::RingI.inclination_deg();
        let inc1 = end_ring.inclination_deg();
        let pool_theta = pool.base_longitude_rad + pool.libration_deg.to_radians();
        let raw_dth = shortest_angle_diff_rad(end_theta, pool_theta);
        let nudged_dth = spiral_delta_theta_rad(pool_theta, end_theta);
        // 短角跨度（|raw_dth| < 0.35）时按 ±0.5 rad 做切向弧形微推（绝不加 ±TAU 甩圈），
        // 同时经 sin(πu) 包络自然收敛回预测目标星点经度，确保精准拦截移动星点。
        let bow_rad = nudged_dth - raw_dth;

        for i in 1..=SPIRAL_SEGMENTS {
            let u = (i as f64) / (SPIRAL_SEGMENTS as f64);
            let th = pool_theta + raw_dth * u + bow_rad * 0.5 * (PI * u).sin();
            let a = r0 * (r1 / r0).powf(u);
            let inc = lerp_f64(inc0, inc1, u);
            let (p, depth, _) = ring_point_3d(center, a, inc, th, ez, tk);
            pts.push(blank(p.x, p.y, false, depth >= 0.0, 3));
        }
    }

    // 1. 累积弧长 s
    let mut s = 0.0_f64;
    pts[0].s = 0.0;
    for i in 1..pts.len() {
        s += (pts[i].x - pts[i - 1].x).hypot(pts[i].y - pts[i - 1].y);
        pts[i].s = s;
    }
    let total_s = if s > 1e-6 { s } else { 1.0 };
    let s_pool = pts[pool_idx].s;

    // 2. 积分连续引力井速度场 tau += ds / w（1:1 匹配 `zenpie-orrery.html:2054-2068`）
    let mut raw = Vec::with_capacity(pts.len());
    raw.push(0.0);
    let mut tau = 0.0_f64;
    let mut n_in = 0usize;
    let well_r = 95.0 * core_k + 20.0;

    for i in 1..pts.len() {
        let p = pts[i];
        if p.inside {
            raw.push(tau);
            n_in += 1;
            continue;
        }
        let ds = p.s - pts[i - 1].s;
        let d_core = (p.x - center.x).hypot(p.y - center.y);
        // 引力井加速：越靠近核心越快
        let mut w = 0.55 + 1.55 * (-(d_core / well_r).powi(2)).exp();
        let u = p.s / total_s;
        // 起步缓入
        w *= lerp_f64(0.30, 1.0, smoothstep(0.0, 0.10, u));
        // 入轨减速（u ∈ [0.80, 1.0] 平滑降速）
        w *= lerp_f64(0.22, 1.0, smoothstep(1.0, 0.80, u));
        // 飞往外环工具时在密钥池附近短暂停顿掠过
        if has_tool {
            w *= lerp_f64(0.42, 1.0, smoothstep(0.0, 46.0, (p.s - s_pool).abs()));
        }
        tau += ds / w.max(1e-6);
        raw.push(tau);
    }

    // 3. 归一化到 dur_secs 并插入固定 200ms 核心停留（1:1 匹配 `zenpie-orrery.html:2070-2077`）
    let tau_total = tau.max(1e-6);
    let dwell = CORE_TRAVERSAL_SECS;
    let travel = (dur_secs - dwell).max(0.05);
    let mut extra = 0.0_f64;
    for (i, sample) in pts.iter_mut().enumerate() {
        if sample.inside {
            extra += dwell / ((n_in + 1) as f64);
        }
        if i == out_idx {
            extra = dwell;
        }
        sample.tau = (raw[i] / tau_total) * travel + extra;
    }

    // 4. 中心差分计算单位切线 (hx, hy) 与瞬时速率 v（px/s）
    let last = pts.len() - 1;
    for i in 0..pts.len() {
        let b = pts[(i + 1).min(last)];
        let c = pts[i.saturating_sub(1)];
        let dx = b.x - c.x;
        let dy = b.y - c.y;
        let d = dx.hypot(dy).max(1e-6);
        let dt = (b.tau - c.tau).max(1e-6);
        pts[i].hx = dx / d;
        pts[i].hy = dy / d;
        pts[i].v = d / dt;
    }

    let tau_in = pts[in_idx].tau;
    let tau_out = pts[out_idx].tau;
    let tau_pool = pts[pool_idx].tau;

    TimedRoutePath {
        samples: pts,
        in_idx,
        out_idx,
        pool_idx,
        tau_in,
        tau_out,
        tau_pool,
    }
}

/// O(log N) 二分查找连续轨迹上时刻 `e`（秒）的位置、方向、速率与前后半球标志（1:1 匹配 `voyagePos`）。
fn sample_route_at(pts: &[RouteSample], dur_secs: f64, e: f64) -> RouteKinematics {
    if pts.is_empty() {
        return RouteKinematics {
            phase: RoutePhase::InboundGravityWell,
            position: Vec2::default(),
            velocity_dir: Vec2::new(1.0, 0.0),
            speed_px_per_sec: 0.0,
            front: true,
        };
    }
    let to_phase = |inside: bool, leg: u8| {
        if inside || leg == 0 {
            RoutePhase::CoreTraversal
        } else if leg == 1 {
            RoutePhase::InboundGravityWell
        } else if leg == 2 {
            RoutePhase::OutboundToModel
        } else {
            RoutePhase::SpiralToTool
        }
    };

    if e <= 0.0 {
        let p = pts[0];
        return RouteKinematics {
            phase: to_phase(p.inside, p.leg),
            position: Vec2::new(p.x, p.y),
            velocity_dir: Vec2::new(p.hx, p.hy).normalized_or(Vec2::new(1.0, 0.0)),
            speed_px_per_sec: p.v,
            front: p.front,
        };
    }
    let last = pts.len() - 1;
    if e >= dur_secs {
        let p = pts[last];
        return RouteKinematics {
            phase: to_phase(p.inside, p.leg),
            position: Vec2::new(p.x, p.y),
            velocity_dir: Vec2::new(p.hx, p.hy).normalized_or(Vec2::new(1.0, 0.0)),
            speed_px_per_sec: p.v,
            front: p.front,
        };
    }

    let mut lo = 0usize;
    let mut hi = last;
    while hi - lo > 1 {
        let mid = (lo + hi) >> 1;
        if pts[mid].tau <= e {
            lo = mid;
        } else {
            hi = mid;
        }
    }

    let a = pts[lo];
    let b = pts[hi];
    let t = ((e - a.tau) / (b.tau - a.tau).max(1e-6)).clamp(0.0, 1.0);
    let inside = a.inside || b.inside;
    let dir = Vec2::new(lerp_f64(a.hx, b.hx, t), lerp_f64(a.hy, b.hy, t))
        .normalized_or(Vec2::new(1.0, 0.0));
    RouteKinematics {
        phase: to_phase(inside, b.leg),
        position: Vec2::new(lerp_f64(a.x, b.x, t), lerp_f64(a.y, b.y, t)),
        velocity_dir: dir,
        speed_px_per_sec: lerp_f64(a.v, b.v, t),
        front: b.front,
    }
}

/// 在轨道平面上计算从 `(r0, theta0)` 到 `(r1, theta1)` 的等角（对数）螺线，并按镜头俯角投影。
///
/// 方程：`r(u) = r0 * (r1 / r0)^u`，`theta(u) = theta0 + delta_theta * u`，
/// 满足切线与径向夹角恒定（`dr/dtheta = k * r`）。
#[must_use]
pub fn evaluate_logarithmic_spiral(
    center: Vec2,
    r0: f64,
    theta0: f64,
    r1: f64,
    theta1: f64,
    tilt_sin: f64,
    u: f64,
) -> (Vec2, Vec2) {
    let u = u.clamp(0.0, 1.0);
    let r0 = r0.max(1.0);
    let r1 = r1.max(1.0);

    // 匹配 `zenpie-orrery.html:2114`：短角跨度（|dth| < 0.35）仅微推 ±0.5 rad，避免 360° 甩圈。
    let delta_theta = spiral_delta_theta_rad(theta0, theta1);

    let ratio = r1 / r0;
    let ln_ratio = ratio.ln();
    let r = r0 * ratio.powf(u);
    let theta = theta0 + delta_theta * u;

    let (st, ct) = theta.sin_cos();
    let pos = Vec2::new(center.x + r * ct, center.y + r * tilt_sin * st);

    // 解析切线导数 d/du (r(u) cos θ(u), r(u) sin θ(u) * tilt_sin)
    let dr_du = r * ln_ratio;
    let dx_du = dr_du * ct - r * st * delta_theta;
    let dy_du = (dr_du * st + r * ct * delta_theta) * tilt_sin;
    let dir = Vec2::new(dx_du, dy_du).normalized_or(Vec2::new(ct, st * tilt_sin));
    (pos, dir)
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
fn smoothstep(edge0: f64, edge1: f64, x: f64) -> f64 {
    let denom = edge1 - edge0;
    if denom.abs() < 1e-12 {
        return if x >= edge1 { 1.0 } else { 0.0 };
    }
    let t = ((x - edge0) / denom).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

#[inline]
fn core_k_for_morph(m: f64) -> f64 {
    let m = m.clamp(0.0, 1.0);
    1.0 + (CORE_OPERATIONAL_SCALE_RATIO - 1.0) * m
}

#[inline]
fn ez_for_morph(m: f64) -> f64 {
    let m = m.clamp(0.0, 1.0);
    0.34 + (0.05 - 0.34) * m
}

#[inline]
fn tk_for_morph(m: f64) -> f64 {
    let m = m.clamp(0.0, 1.0);
    0.92 + (0.12 - 0.92) * m
}

#[inline]
fn plate_x_for_morph(m: f64) -> f64 {
    let m = m.clamp(0.0, 1.0);
    -HALFTONE_SEAM_WIDTH_PX + (OPERATIONAL_SLAB_WIDTH_PX + HALFTONE_SEAM_WIDTH_PX) * m
}

#[inline]
fn orrery_center(viewport_width: f64, hero_height: f64, _m: f64) -> Vec2 {
    let cx = (viewport_width * 0.545).round();
    let cy = hero_height * 0.5;
    Vec2::new(cx, cy)
}

#[inline]
fn ring_base_radius_px(viewport_width: f64, _m: f64) -> f64 {
    let a3 = (viewport_width * 0.33).clamp(240.0, 420.0);
    a3 / RING_III_RADIUS_RATIO
}

#[inline]
fn core_scale_for_morph(m: f64) -> f64 {
    CORE_SCALE_EXPANDED_PX * core_k_for_morph(m)
}

#[inline]
fn fnv1a_hash(text: &str) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for byte in text.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

#[inline]
fn deterministic_unit(seed: u64, salt: u64) -> f64 {
    let mut x = seed.wrapping_add(salt.wrapping_mul(0x9e37_79b9_7f4a_7c15));
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^= x >> 31;
    ((x >> 11) as f64) / ((1_u64 << 53) as f64)
}

// ============================================================================
// 单元测试
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_scene_input() -> OrrerySceneInput {
        OrrerySceneInput {
            agents: vec![
                OrreryAgentInput {
                    id: "claude".into(),
                    label: "Claude Code".into(),
                    takeover: AgentTakeoverMode::Managed,
                    selected: true,
                    pool_ids: vec!["zenmux".into(), "anthropic".into()],
                    enabled_tool_ids: vec!["mcp-search".into(), "skill-git".into()],
                },
                OrreryAgentInput {
                    id: "codex".into(),
                    label: "Codex".into(),
                    takeover: AgentTakeoverMode::Managed,
                    selected: false,
                    pool_ids: vec!["anthropic".into()],
                    enabled_tool_ids: vec!["cli-rg".into()],
                },
                OrreryAgentInput {
                    id: "zed".into(),
                    label: "Zed".into(),
                    takeover: AgentTakeoverMode::Unmanaged,
                    selected: false,
                    pool_ids: vec!["unused-pool".into()],
                    enabled_tool_ids: vec!["unused-tool".into()],
                },
            ],
            pools: vec![
                OrreryPoolInput {
                    id: "zenmux".into(),
                    label: "ZenMux".into(),
                    status: NodeStatus::Warn,
                    keys: vec![
                        OrreryKeyInput {
                            id: "zm-1".into(),
                            enabled: true,
                            status: NodeStatus::Warn,
                        },
                        OrreryKeyInput {
                            id: "zm-2".into(),
                            enabled: true,
                            status: NodeStatus::Neutral,
                        },
                        OrreryKeyInput {
                            id: "zm-disabled".into(),
                            enabled: false,
                            status: NodeStatus::Neutral,
                        },
                    ],
                },
                OrreryPoolInput {
                    id: "anthropic".into(),
                    label: "Anthropic".into(),
                    status: NodeStatus::Neutral,
                    keys: vec![OrreryKeyInput {
                        id: "ant-1".into(),
                        enabled: true,
                        status: NodeStatus::Neutral,
                    }],
                },
                OrreryPoolInput {
                    id: "unused-pool".into(),
                    label: "Unused".into(),
                    status: NodeStatus::Neutral,
                    keys: vec![OrreryKeyInput {
                        id: "u-1".into(),
                        enabled: true,
                        status: NodeStatus::Neutral,
                    }],
                },
            ],
            tools: vec![
                OrreryToolInput {
                    id: "mcp-search".into(),
                    label: "Web Search".into(),
                    kind: ToolKind::WebSearch,
                },
                OrreryToolInput {
                    id: "skill-git".into(),
                    label: "Git Skill".into(),
                    kind: ToolKind::Skill,
                },
                OrreryToolInput {
                    id: "cli-rg".into(),
                    label: "ripgrep".into(),
                    kind: ToolKind::Cli,
                },
                OrreryToolInput {
                    id: "unused-tool".into(),
                    label: "Unused MCP".into(),
                    kind: ToolKind::Mcp,
                },
            ],
        }
    }

    #[test]
    fn kepler_third_law_ratios_and_laplace_resonance_periods() {
        assert_eq!(RingId::RingI.period_secs(), 120.0);
        assert_eq!(RingId::RingII.period_secs(), 240.0);
        assert_eq!(RingId::RingIII.period_secs(), 480.0);

        // 1:2:4 拉普拉斯共振
        assert_eq!(
            RingId::RingII.period_secs() / RingId::RingI.period_secs(),
            2.0
        );
        assert_eq!(
            RingId::RingIII.period_secs() / RingId::RingI.period_secs(),
            4.0
        );

        // 开普勒第三定律：R ∝ T^(2/3) -> 1 : 1.587 : 2.520
        let r2_expected = 2.0_f64.powf(2.0 / 3.0);
        let r3_expected = 4.0_f64.powf(2.0 / 3.0);
        assert!((RingId::RingI.radius_ratio() - 1.0).abs() < 1e-12);
        assert!((RingId::RingII.radius_ratio() - r2_expected).abs() < 1e-12);
        assert!((RingId::RingIII.radius_ratio() - r3_expected).abs() < 1e-12);
        assert!((RingId::RingII.radius_ratio() - 1.587).abs() < 0.001);
        assert!((RingId::RingIII.radius_ratio() - 2.520).abs() < 0.001);

        // 与黄金比 1 : φ : φ² 相差不到 4%
        let err_r2 = ((RingId::RingII.radius_ratio() - PHI) / PHI).abs();
        let err_r3 = ((RingId::RingIII.radius_ratio() - PHI * PHI) / (PHI * PHI)).abs();
        assert!(err_r2 < 0.04, "r2 diff from phi was {err_r2}");
        assert!(err_r3 < 0.04, "r3 diff from phi^2 was {err_r3}");
    }

    #[test]
    fn laplace_alignment_timing_240s_and_160s_and_3deg_window() {
        // HTML 原型纪元偏移：t = 0 开阔天区无合相，I–II 首次在 t = 12s 对齐（周期 240s），
        // I–III 首次在 t = 34s 对齐（周期 160s）
        assert!(
            detect_alignments(0.0).is_empty(),
            "t = 0 should start with open sky without immediate triple alignment"
        );

        // t = 12s: I 环与 II 环首次精确对齐（delta = 0°, intensity = 1.0），I 与 III 未对齐
        let at_12 = detect_alignments(RING_I_II_FIRST_ALIGNMENT_SECS);
        let r12_first = at_12
            .iter()
            .find(|l| l.inner == RingId::RingI && l.outer == RingId::RingII)
            .expect("Ring I & II must align at t = 12s");
        assert!(r12_first.delta_deg < 1e-6);
        assert!((r12_first.intensity - 1.0).abs() < 1e-6);
        assert!(
            !at_12
                .iter()
                .any(|l| l.inner == RingId::RingI && l.outer == RingId::RingIII),
            "Ring I & III must not align at t = 12s"
        );

        // t = 34s: I 环与 III 环首次精确对齐（delta = 0°, intensity = 1.0），I 与 II 未对齐
        let at_34 = detect_alignments(RING_I_III_FIRST_ALIGNMENT_SECS);
        let r13_first = at_34
            .iter()
            .find(|l| l.inner == RingId::RingI && l.outer == RingId::RingIII)
            .expect("Ring I & III must align at t = 34s");
        assert!(r13_first.delta_deg < 1e-6);
        assert!((r13_first.intensity - 1.0).abs() < 1e-6);
        assert!(
            !at_34
                .iter()
                .any(|l| l.inner == RingId::RingI && l.outer == RingId::RingII),
            "Ring I & II must not align at t = 34s"
        );

        // t = 34 + 160 = 194s: I 环与 III 环按 160s 周期再次精确对齐
        let at_194 = detect_alignments(RING_I_III_FIRST_ALIGNMENT_SECS + 160.0);
        assert!(
            at_194.iter().any(|l| l.inner == RingId::RingI
                && l.outer == RingId::RingIII
                && l.delta_deg < 1e-6),
            "Ring I & III must align again at t = 194s (160s period), got {at_194:?}"
        );
        assert!(
            !at_194
                .iter()
                .any(|l| l.inner == RingId::RingI && l.outer == RingId::RingII),
            "Ring I & II must not align at t = 194s"
        );

        // t = 12 + 240 = 252s: I 环与 II 环按 240s 周期再次精确对齐
        let at_252 = detect_alignments(RING_I_II_FIRST_ALIGNMENT_SECS + 240.0);
        assert!(
            at_252.iter().any(|l| l.inner == RingId::RingI
                && l.outer == RingId::RingII
                && l.delta_deg < 1e-6),
            "Ring I & II must align again at t = 252s (240s period), got {at_252:?}"
        );
        assert!(
            !at_252
                .iter()
                .any(|l| l.inner == RingId::RingI && l.outer == RingId::RingIII),
            "Ring I & III must not align at t = 252s"
        );

        // 3° 窗口边界验证：I 与 II 相对角速度为 360°/240s = 1.5°/s
        // t = 12 + 1.0s => delta = 1.5°（可见，亮度 0.25）
        let at_13 = detect_alignments(RING_I_II_FIRST_ALIGNMENT_SECS + 1.0);
        let near = at_13
            .iter()
            .find(|l| l.inner == RingId::RingI && l.outer == RingId::RingII)
            .expect("Ring I & II must be aligned within 1.5 deg");
        assert!((near.delta_deg - 1.5).abs() < 1e-6);
        assert!(near.intensity > 0.0 && near.intensity < 1.0);

        // t = 12 + 2.5s => delta = 3.75° > 3°（消失）
        let at_14_5 = detect_alignments(RING_I_II_FIRST_ALIGNMENT_SECS + 2.5);
        assert!(
            !at_14_5
                .iter()
                .any(|l| l.inner == RingId::RingI && l.outer == RingId::RingII),
            "alignment must disappear beyond 3 deg"
        );
    }

    #[test]
    fn golden_angle_stability_adding_tool_never_shifts_earlier_tools() {
        let mut sim = OrrerySimulation::new(false);
        sim.complete_startup();
        let mut input = sample_scene_input();
        sim.sync_scene(&input);

        let before = sim.project_frame(1200.0, 2.0);
        let initial_positions: HashMap<String, (usize, f64, Vec2)> = before
            .tools
            .iter()
            .map(|t| (t.id.clone(), (t.golden_index, t.longitude_rad, t.position)))
            .collect();

        // 在同一时刻新增一个 MCP 工具和一个 Skill 工具
        input.tools.push(OrreryToolInput {
            id: "mcp-new".into(),
            label: "New MCP".into(),
            kind: ToolKind::Mcp,
        });
        input.tools.push(OrreryToolInput {
            id: "skill-new".into(),
            label: "New Skill".into(),
            kind: ToolKind::Skill,
        });
        input.agents[0].enabled_tool_ids.push("mcp-new".into());
        input.agents[0].enabled_tool_ids.push("skill-new".into());
        sim.sync_scene(&input);

        let after = sim.project_frame(1200.0, 2.0);
        for (id, (old_idx, old_lon, old_pos)) in &initial_positions {
            let tool = after
                .tools
                .iter()
                .find(|t| &t.id == id)
                .expect("existing tool must remain present");
            assert_eq!(tool.golden_index, *old_idx);
            assert!((tool.longitude_rad - *old_lon).abs() < 1e-12);
            assert!(tool.position.distance(*old_pos) < 1e-12);
        }

        // 新工具与已有同环工具相差正好一个黄金角 137.507764°
        let first_r2 = after
            .tools
            .iter()
            .find(|t| t.id == "mcp-search")
            .expect("mcp-search exists");
        let second_r2 = after
            .tools
            .iter()
            .find(|t| t.id == "mcp-new")
            .expect("mcp-new exists");
        let step_deg = (second_r2.longitude_rad - first_r2.longitude_rad)
            .rem_euclid(TAU)
            .to_degrees();
        assert!(
            (step_deg - GOLDEN_ANGLE_DEG).abs() < 1e-6,
            "expected golden angle step {GOLDEN_ANGLE_DEG}, got {step_deg}"
        );
    }

    #[test]
    fn active_only_filtering_and_disabled_key_exclusion() {
        let input = sample_scene_input();
        let active = project_active_scene(&input);

        // Unmanaged Zed 被过滤
        let agent_ids: Vec<&str> = active.agents.iter().map(|a| a.id.as_str()).collect();
        assert_eq!(agent_ids, vec!["claude", "codex"]);

        // 仅被 unmanaged Zed 使用的 unused-pool 被过滤
        let pool_ids: Vec<&str> = active.pools.iter().map(|p| p.id.as_str()).collect();
        assert_eq!(pool_ids, vec!["zenmux", "anthropic"]);

        // 停用 Key 不进入卫星列表；available_keys 仅统计健康可用 Key（排除停用与 429 限流），
        // 与工作台路由条及模型页口径保持一致（1/3），同时 429 卫星仍留轨以 warn 色标出
        let zenmux = active
            .pools
            .iter()
            .find(|p| p.id == "zenmux")
            .expect("zenmux active");
        assert_eq!(zenmux.available_keys, 1);
        assert_eq!(zenmux.total_keys, 3);
        assert_eq!(zenmux.satellite_keys.len(), 2);
        assert!(zenmux.satellite_keys.iter().all(|k| k.id != "zm-disabled"));

        // 未被已接管 Agent 启用的 unused-tool 被过滤
        let tool_ids: Vec<&str> = active.tools.iter().map(|t| t.id.as_str()).collect();
        assert_eq!(tool_ids, vec!["mcp-search", "skill-git", "cli-rg"]);
    }

    #[test]
    fn smooth_300ms_activation_fade_and_repositioning() {
        let mut sim = OrrerySimulation::new(false);
        sim.complete_startup();
        let mut input = sample_scene_input();
        sim.sync_scene(&input);

        // 停用 codex（切回 Unmanaged），应在 300ms 内平滑淡出，而非瞬间消失
        input.agents[1].takeover = AgentTakeoverMode::Unmanaged;
        sim.sync_scene(&input);

        sim.step(0.15, 1200.0);
        let mid = sim.project_frame(1200.0, 2.0);
        let codex_mid = mid
            .agents
            .iter()
            .find(|a| a.id == "codex")
            .expect("codex should still be fading out at 150ms");
        assert!(
            (0.3..=0.7).contains(&codex_mid.opacity),
            "expected ~0.5 opacity at 150ms, got {}",
            codex_mid.opacity
        );

        sim.step(0.20, 1200.0);
        let done = sim.project_frame(1200.0, 2.0);
        assert!(
            done.agents.iter().all(|a| a.id != "codex"),
            "codex must be pruned after 350ms"
        );
    }

    #[test]
    fn clickable_agents_do_not_drift_and_pools_only_librate_within_1_6_deg() {
        let mut sim = OrrerySimulation::new(false);
        sim.complete_startup();
        sim.sync_scene(&sample_scene_input());

        let f0 = sim.project_frame(1200.0, 2.0);
        let agent_p0 = f0.agents[0].position;

        for _ in 0..200 {
            sim.step(0.1, 1200.0);
            let f = sim.project_frame(1200.0, 2.0);
            // Agent 位置严格不动
            assert!(
                f.agents[0].position.distance(agent_p0) < 1e-9,
                "agent drifted over time!"
            );
            // 模型密钥池天平动严格 <= ±1.6°
            for pool in &f.pools {
                assert!(
                    pool.libration_deg.abs() <= POOL_LIBRATION_MAX_DEG + 1e-9,
                    "pool libration exceeded 1.6 deg: {}",
                    pool.libration_deg
                );
                for sat in &pool.satellites {
                    assert!(
                        (KEY_SATELLITE_MIN_PERIOD_SECS..=KEY_SATELLITE_MAX_PERIOD_SECS)
                            .contains(&sat.orbit_period_secs),
                        "satellite period {} out of 11..=19s",
                        sat.orbit_period_secs
                    );
                }
            }
        }
    }

    #[test]
    fn directional_ripple_anisotropy_forward_vs_6_percent_backward() {
        let forward = DirectionalRipple::directional_gain(1.0);
        let side = DirectionalRipple::directional_gain(0.0);
        let backward = DirectionalRipple::directional_gain(-1.0);
        let angle_45 = DirectionalRipple::directional_gain((PI / 4.0).cos());

        assert!((forward - 1.0).abs() < 1e-9);
        assert!((side - 0.06).abs() < 1e-9);
        assert!((backward - 0.06).abs() < 1e-9);

        // cos² 到 cos³ 区间检查
        let cos2 = (PI / 4.0).cos().powi(2);
        let cos3 = (PI / 4.0).cos().powi(3);
        let expected_low = 0.06 + 0.94 * cos3;
        let expected_high = 0.06 + 0.94 * cos2;
        assert!(
            (expected_low..=expected_high).contains(&angle_45),
            "45-deg gain {angle_45} outside cos^3..cos^2 band [{expected_low}, {expected_high}]"
        );

        // 空间采样验证：波前正前方能量远大于正后方（比值 ≈ 1 / 0.06 ≈ 16.67×）
        let ripple = DirectionalRipple {
            origin: Vec2::new(500.0, 170.0),
            direction: Vec2::new(1.0, 0.0),
            age_secs: 0.25,
            lifetime_secs: 1.0,
            speed_px_per_sec: 200.0, // front_r = 50px
            amplitude: 1.0,
            width_px: 15.0,
            has_back_rebound: false,
            status: NodeStatus::Live,
        };
        let (_, e_front) = ripple.sample_at(Vec2::new(550.0, 170.0));
        let (_, e_back) = ripple.sample_at(Vec2::new(450.0, 170.0));
        assert!(e_front > 0.5);
        assert!(((e_back / e_front) - 0.06).abs() < 1e-6);
    }

    #[test]
    fn route_waits_for_startup_traverses_core_and_intercepts_predicted_tool_position() {
        let mut sim = OrrerySimulation::new(false);
        sim.sync_scene(&sample_scene_input());

        // 开场期间发起路由：暂存排队，在 1.8s 之前不出发
        assert!(sim.launch_route(RouteRequest {
            id: 42,
            agent_id: "claude".into(),
            pool_id: "zenmux".into(),
            tool_id: Some("mcp-search".into()),
            status: NodeStatus::Warn,
        }));
        sim.step(1.0, 1200.0);
        assert!(!sim.startup_complete());
        assert_eq!(sim.active_route_count(), 0);

        // 跨过 1.8s 开场后自动出发
        sim.step(0.85, 1200.0);
        assert!(sim.startup_complete());
        assert_eq!(sim.active_route_count(), 1);

        let mut saw_core_traversal = false;
        let mut saw_spiral = false;
        let mut saw_bow_waves = false;
        let mut predicted_intercept = None;
        let mut final_head = None;

        for _ in 0..360 {
            sim.step(0.01, 1200.0);
            let frame = sim.project_frame(1200.0, 2.0);
            if sim.ripples().len() >= 3 {
                saw_bow_waves = true;
            }
            if let Some(r) = frame.routes.first() {
                if r.phase == RoutePhase::CoreTraversal {
                    saw_core_traversal = true;
                }
                if r.phase == RoutePhase::SpiralToTool {
                    saw_spiral = true;
                }
                predicted_intercept = r.predicted_tool_intercept;
                final_head = Some(r.head_position);
            } else {
                break;
            }
        }

        assert!(saw_core_traversal, "route must traverse ZenPie core");
        assert!(
            saw_spiral,
            "tool route must enter logarithmic spiral transfer"
        );
        assert!(saw_bow_waves, "in-flight route must emit 72ms bow waves");

        // 到达瞬间工具星点真实位置与发射时锁定的预测拦截点一致，且星芒已点亮
        let end_frame = sim.project_frame(1200.0, 2.0);
        let tool = end_frame
            .tools
            .iter()
            .find(|t| t.id == "mcp-search")
            .expect("mcp-search exists");
        let intercept = predicted_intercept.expect("predicted intercept recorded");
        assert!(
            tool.position.distance(intercept) < 3.5,
            "tool position {:?} diverged from predicted intercept {:?}",
            tool.position,
            intercept
        );
        let head = final_head.expect("route head recorded");
        assert!(
            head.distance(intercept) < 6.0,
            "spiral end {:?} missed predicted intercept {:?}",
            head,
            intercept
        );
        assert!(
            tool.starburst_intensity > 0.0,
            "arrival must trigger tool starburst"
        );

        // 140ms 绽放达到峰值，约 3s 衰减回 0
        sim.step(STARBURST_BLOOM_SECS, 1200.0);
        let peak_frame = sim.project_frame(1200.0, 2.0);
        let peak_tool = peak_frame
            .tools
            .iter()
            .find(|t| t.id == "mcp-search")
            .expect("mcp-search exists");
        assert!(
            peak_tool.starburst_intensity > 0.95,
            "starburst should peak near 1.0 at 140ms, got {}",
            peak_tool.starburst_intensity
        );

        sim.step(STARBURST_DECAY_SECS + 0.1, 1200.0);
        let decayed_frame = sim.project_frame(1200.0, 2.0);
        let decayed_tool = decayed_frame
            .tools
            .iter()
            .find(|t| t.id == "mcp-search")
            .expect("mcp-search exists");
        assert_eq!(decayed_tool.starburst_intensity, 0.0);
    }

    #[test]
    fn dual_camera_pose_transitions_and_halftone_slab_dimensions() {
        let mut sim = OrrerySimulation::new(false);
        sim.complete_startup();
        sim.sync_scene(&sample_scene_input());

        assert_eq!(sim.hero_height(), 344.0);
        sim.set_pose(CameraPose::Operational);

        // 180ms（360ms 收起的中点），ease-drawer 进度应明显超过 0.5（快速起步平缓落位）
        sim.step(0.18, 1200.0);
        assert!(sim.morph_m() > 0.65 && sim.morph_m() < 1.0);

        // 完整 360ms 后精确到达操作态（86px）
        sim.step(0.20, 1200.0);
        assert!((sim.morph_m() - 1.0).abs() < 1e-9);
        assert!((sim.hero_height() - 86.0).abs() < 1e-9);

        let frame = sim.project_frame(1200.0, 2.0);
        assert_eq!(frame.operational_slab.solid_width_px, 176.0);
        assert_eq!(frame.operational_slab.halftone_seam_width_px, 132.0);
        assert!((frame.operational_slab.condensation - 1.0).abs() < 1e-9);

        // 点阵半色调过渡带验证：x <= 176 为实面覆盖 1.0，176..308 单调递减，>308 为 0.0
        let dots = sim.sample_dot_matrix(1200.0, 2.0);
        let solid_dot = dots
            .iter()
            .find(|d| d.position.x < 100.0)
            .expect("dot inside solid slab");
        let seam_dot = dots
            .iter()
            .find(|d| d.position.x > 220.0 && d.position.x < 260.0)
            .expect("dot inside halftone seam");
        let cosmos_dot = dots
            .iter()
            .find(|d| d.position.x > 400.0)
            .expect("dot in open cosmos");
        assert!((solid_dot.halftone_coverage - 1.0).abs() < 1e-6);
        assert!(seam_dot.halftone_coverage > 0.1 && seam_dot.halftone_coverage < 0.9);
        assert_eq!(cosmos_dot.halftone_coverage, 0.0);
        assert!(
            matches!(
                cosmos_dot.size,
                DotSize::Px1 | DotSize::Px1_5 | DotSize::Px2
            ),
            "cosmos dot must be 1 / 1.5 / 2 px"
        );

        // 展开需 440ms
        sim.set_pose(CameraPose::Expanded);
        sim.step(0.36, 1200.0);
        assert!(sim.morph_m() > 0.0, "expand takes 440ms, not 360ms");
        sim.step(0.10, 1200.0);
        assert!((sim.morph_m() - 0.0).abs() < 1e-9);
        assert!((sim.hero_height() - 344.0).abs() < 1e-9);
    }

    #[test]
    fn reduced_motion_freezes_orbits_noise_and_snaps_pose_instantly() {
        let mut sim = OrrerySimulation::new(true);
        sim.sync_scene(&sample_scene_input());

        // 直接处于开场完成态
        assert!(sim.startup_complete());

        let f0 = sim.project_frame(1200.0, 2.0);
        let dots0 = sim.sample_dot_matrix(1200.0, 2.0);

        // 推进 15 秒，公转、点云摆动与背景噪声完全静止
        for _ in 0..150 {
            sim.step(0.1, 1200.0);
        }
        assert_eq!(sim.orbit_time_secs(), 0.0);

        let f1 = sim.project_frame(1200.0, 2.0);
        let dots1 = sim.sample_dot_matrix(1200.0, 2.0);
        assert_eq!(
            f0.rings[0].epoch_longitude_rad,
            f1.rings[0].epoch_longitude_rad
        );
        assert_eq!(f0.core_points, f1.core_points);
        assert_eq!(dots0, dots1);

        // 不自动发出路由
        assert!(!sim.launch_route(RouteRequest {
            id: 1,
            agent_id: "claude".into(),
            pool_id: "zenmux".into(),
            tool_id: None,
            status: NodeStatus::Live,
        }));
        assert_eq!(sim.active_route_count(), 0);

        // 姿态切换瞬间完成（0ms）
        sim.set_pose(CameraPose::Operational);
        assert_eq!(sim.morph_m(), 1.0);
        assert_eq!(sim.hero_height(), 86.0);
        sim.set_pose(CameraPose::Expanded);
        assert_eq!(sim.morph_m(), 0.0);
        assert_eq!(sim.hero_height(), 344.0);
    }

    #[test]
    fn zenpie_core_point_cloud_and_hit_testing() {
        let mut sim = OrrerySimulation::new(false);
        sim.complete_startup();
        sim.sync_scene(&sample_scene_input());

        let frame = sim.project_frame(1200.0, 2.0);
        assert!(
            frame.core_points.len() >= 100,
            "expected dense ZenPie point cloud, got {}",
            frame.core_points.len()
        );

        let first_pool = &frame.pools[0];
        let hit = frame.hit_test(first_pool.position);
        assert_eq!(hit, Some(HitTarget::Pool(first_pool.id.clone())));

        let first_agent = &frame.agents[0];
        let hit_agent = frame.hit_test(first_agent.position);
        assert_eq!(hit_agent, Some(HitTarget::Agent(first_agent.id.clone())));
    }

    #[test]
    fn logarithmic_spiral_has_geometric_midpoint_radius_and_gravity_lens_displaces_outward() {
        // 等角（对数）螺线中点半径必须是首尾半径的几何平均 √(r0 * r1)
        let center = Vec2::new(600.0, 172.0);
        let r0 = 120.0;
        let r1 = 300.0;
        let (p_mid, _) = evaluate_logarithmic_spiral(center, r0, 0.0, r1, PI, 1.0, 0.5);
        let r_mid = p_mid.distance(center);
        let expected_geo_mean = (r0 * r1).sqrt();
        assert!(
            (r_mid - expected_geo_mean).abs() < 1e-6,
            "logarithmic spiral midpoint radius {r_mid} != geometric mean {expected_geo_mean}"
        );

        // 引力透镜：紧贴核心中心点淡出，周边点向外偏移
        let sim = OrrerySimulation::new(true);
        let frame = sim.project_frame(1200.0, 2.0);
        let dots = sim.sample_dot_matrix(1200.0, 2.0);

        let center_dot = dots
            .iter()
            .min_by(|a, b| {
                a.position
                    .distance(frame.center)
                    .total_cmp(&b.position.distance(frame.center))
            })
            .expect("dots non-empty");
        assert!(
            center_dot.brightness < 0.05,
            "dots directly at core center must fade out, got {}",
            center_dot.brightness
        );

        // 验证 3D 摆动幅度不超过 ±0.40 rad / ±0.07 rad
        for k in 0..400 {
            let t = f64::from(k) * 0.1;
            let (ry, rx) = ZenPiePointCloud::sway_angles(t, false);
            assert!(ry.abs() <= CORE_SWAY_Y_MAX_RAD + 1e-12);
            assert!(rx.abs() <= CORE_SWAY_X_MAX_RAD + 1e-12);
        }
    }

    #[test]
    fn inbound_gravity_well_accelerates_and_conduit_anchors_track_core_sway() {
        let mut sim = OrrerySimulation::new(false);
        sim.complete_startup();
        sim.sync_scene(&sample_scene_input());

        let f0 = sim.project_frame(1200.0, 2.0);
        let anchor_t0 = f0.agents[0].conduit_entry;

        // 推进 4.25s（17s 周期的 1/4，绕竖轴摆动到最大 +0.40 rad）
        sim.step(4.25, 1200.0);
        let f1 = sim.project_frame(1200.0, 2.0);
        let anchor_t1 = f1.agents[0].conduit_entry;
        assert!(
            anchor_t0.distance(anchor_t1) > 1.0,
            "conduit entry anchor must move with 3D core sway"
        );

        // 验证落入引力井阶段：接近核心的速度明显大于刚离开 Agent 的速度
        assert!(sim.launch_route(RouteRequest {
            id: 99,
            agent_id: "claude".into(),
            pool_id: "anthropic".into(),
            tool_id: None,
            status: NodeStatus::Live,
        }));

        sim.step(0.05, 1200.0);
        let p_a = sim.project_frame(1200.0, 2.0).routes[0].head_position;
        sim.step(0.05, 1200.0);
        let p_b = sim.project_frame(1200.0, 2.0).routes[0].head_position;
        let speed_early = p_a.distance(p_b) / 0.05;

        sim.step(0.60, 1200.0);
        let p_c = sim.project_frame(1200.0, 2.0).routes[0].head_position;
        sim.step(0.05, 1200.0);
        let p_d = sim.project_frame(1200.0, 2.0).routes[0].head_position;
        let speed_near_core = p_c.distance(p_d) / 0.05;

        assert!(
            speed_near_core > speed_early * 1.5,
            "inbound route must accelerate into gravity well (early={speed_early:.1}, near_core={speed_near_core:.1})"
        );
    }

    #[test]
    fn four_path_origami_core_has_dense_facets_and_shrinks_0_44x() {
        let mut sim = OrrerySimulation::new(true);
        sim.sync_scene(&sample_scene_input());

        let expanded = sim.project_frame(1280.0, 2.0);
        let n = expanded.core_points.len();
        assert!(
            (400..=620).contains(&n),
            "expected ~450-550 fine step=6.6 micro-dots, got {n}"
        );
        let dim_count = expanded.core_points.iter().filter(|p| p.dim).count();
        let solid_count = expanded.core_points.iter().filter(|p| !p.dim).count();
        assert!(dim_count > 100 && solid_count > 100);

        let mean_dim_a: f64 = expanded
            .core_points
            .iter()
            .filter(|p| p.dim)
            .map(|p| p.alpha)
            .sum::<f64>()
            / (dim_count as f64);
        let mean_solid_a: f64 = expanded
            .core_points
            .iter()
            .filter(|p| !p.dim)
            .map(|p| p.alpha)
            .sum::<f64>()
            / (solid_count as f64);
        assert!(
            mean_solid_a > mean_dim_a * 1.4,
            "solid facets must read brighter than dim facets (dim={mean_dim_a:.3}, solid={mean_solid_a:.3})"
        );

        sim.set_pose(CameraPose::Operational);
        let operational = sim.project_frame(1280.0, 2.0);
        let scale_ratio = operational.core_scale_px / expanded.core_scale_px;
        assert!(
            (scale_ratio - CORE_OPERATIONAL_SCALE_RATIO).abs() < 1e-6,
            "core must shrink cleanly to 0.44x in operational mode, got {scale_ratio}"
        );
    }

    #[test]
    fn inclined_3d_rings_360_belt_ticks_and_west_meridian() {
        let mut sim = OrrerySimulation::new(true);
        sim.sync_scene(&sample_scene_input());
        let frame = sim.project_frame(1280.0, 2.0);

        assert_eq!(frame.rings[0].inclination_deg, 0.0);
        assert_eq!(frame.rings[1].inclination_deg, 10.0);
        assert_eq!(frame.rings[2].inclination_deg, -6.0);
        assert_eq!(frame.rings[0].ticks.len(), 48);
        assert_eq!(frame.rings[1].particles.len(), 360);
        assert_eq!(frame.rings[2].ticks.len(), 72);
        assert!(
            frame.rings[0]
                .ticks
                .iter()
                .any(|t| t.is_major && !t.is_epoch)
        );
        assert!(frame.rings[0].ticks.iter().any(|t| !t.is_major));
        assert!(frame.west_meridian.len() >= 20);
    }

    #[test]
    fn mid_flight_pose_interruption_scales_remaining_duration() {
        let mut sim = OrrerySimulation::new(false);
        sim.complete_startup();
        sim.sync_scene(&sample_scene_input());

        // Start collapsing 0 -> 1 (360ms), pause mid-flight after 70ms (m ~ 0.35..0.55)
        sim.set_pose(CameraPose::Operational);
        sim.step(0.07, 1200.0);
        let mid_m = sim.morph_m();
        assert!(mid_m > 0.15 && mid_m < 0.85, "mid_m={mid_m}");

        // Reverse back to Expanded: duration scales proportionally to mid_m (< 440ms full expand)
        sim.set_pose(CameraPose::Expanded);
        let scaled_expected = (EXPAND_DURATION_SECS * mid_m).max(0.120);
        sim.step(scaled_expected + 0.02, 1200.0);
        assert!(
            sim.morph_m().abs() < 1e-6,
            "mid-flight reversal should finish within scaled duration {scaled_expected:.3}s, morph_m={}",
            sim.morph_m()
        );
    }

    #[test]
    fn operational_layout_enforces_vertical_padding_and_full_width_pool_span() {
        let mut input = sample_scene_input();
        for idx in 0..3 {
            input.agents.push(OrreryAgentInput {
                id: format!("extra-{idx}"),
                label: format!("Agent {idx}"),
                takeover: AgentTakeoverMode::Managed,
                selected: false,
                pool_ids: vec!["anthropic".into()],
                enabled_tool_ids: vec![],
            });
        }

        let mut sim = OrrerySimulation::new(true);
        sim.sync_scene(&input);
        sim.set_pose(CameraPose::Operational);

        for width in [960.0_f64, 1280.0_f64] {
            let frame = sim.project_frame(width, 2.0);
            assert_eq!(frame.agents.len(), 5);
            for a in &frame.agents {
                assert!(
                    a.position.y >= 14.0 && a.position.y <= frame.hero_height - 14.0,
                    "agent {} y={} violates >=8px vertical padding in 86px hero (width={width})",
                    a.id,
                    a.position.y
                );
            }
            for p in &frame.pools {
                assert!(
                    p.position.y >= 14.0 && p.position.y <= frame.hero_height - 14.0,
                    "pool {} y={} violates vertical padding",
                    p.id,
                    p.position.y
                );
                assert!(
                    (p.position.x - (width - 186.0)).abs() < 1.0,
                    "operational pool {} should sit near W - 186 ({}), got {}",
                    p.id,
                    width - 186.0,
                    p.position.x
                );
            }
        }
    }

    #[test]
    fn route_produces_22_segment_trail_and_3d_transfer_spiral() {
        let mut sim = OrrerySimulation::new(false);
        sim.complete_startup();
        sim.sync_scene(&sample_scene_input());
        assert!(sim.launch_route(RouteRequest {
            id: 77,
            agent_id: "claude".into(),
            pool_id: "zenmux".into(),
            tool_id: Some("mcp-search".into()),
            status: NodeStatus::Live,
        }));

        // 连续弧长速度场下推进至 Leg 3（SpiralToTool）阶段（含密钥池掠过减速后的螺线转移段）
        sim.step(2.7, 1280.0);
        let frame = sim.project_frame(1280.0, 2.0);
        let route = frame.routes.first().expect("route active in spiral phase");
        assert_eq!(route.phase, RoutePhase::SpiralToTool);
        assert_eq!(
            route.trail.len(),
            23,
            "22 segments require 23 trail samples"
        );
        assert_eq!(route.trail_vis.len(), 23);
        assert!(route.spiral_path.len() >= 60);
        assert!(route.spiral_opacity > 0.8);
    }

    #[test]
    fn cached_base_dot_grid_hits_cache_and_skips_operational_below_86px() {
        let mut cache = CachedBaseDotGrid::default();
        assert!(cache.ensure_synced(1280.0, 0.0, 0.0, false, 2.0));
        let expanded_count = cache.dots.len();
        assert!(expanded_count > 1000);
        // 相同参数静止帧直接命中缓存，不重建几何
        assert!(!cache.ensure_synced(1280.0, 0.0, 0.05, false, 2.0));
        assert_eq!(cache.dots.len(), expanded_count);

        // 操作态（morph > 0.99）跳过 86px 以下与左侧实面区域，点数显著下降
        assert!(cache.ensure_synced(1280.0, 1.0, 0.1, false, 2.0));
        assert!(cache.dots.len() < expanded_count / 3);
        assert!(
            cache
                .dots
                .iter()
                .all(|d| f64::from(d.grid_y) <= HERO_HEIGHT_OPERATIONAL_PX),
            "operational dot cache must never evaluate dots below 86px"
        );
        assert!(
            cache.dots.iter().all(
                |d| f64::from(d.grid_x) + DOT_GRID_SPACING_PX * 0.5 > OPERATIONAL_SLAB_WIDTH_PX
            ),
            "operational dot cache must skip dots covered by the 176px solid slab"
        );
    }

    #[test]
    fn hovered_agent_highlights_its_connected_pool_and_high_rate_activity_tracks_lifecycle() {
        let mut sim = OrrerySimulation::new(false);
        sim.sync_scene(&sample_scene_input());
        // 开场未完成时属于高频动画
        assert!(sim.has_high_rate_activity());

        sim.complete_startup();
        // 开场完成且无路由/涟漪/姿态过渡 -> 可切入低频巡航
        assert!(!sim.has_high_rate_activity());

        // 选中 claude（主池 zenmux），悬停 codex（主池 anthropic）应立即高亮 anthropic
        let f_default = sim.project_frame(1200.0, 2.0);
        assert!(
            f_default
                .pools
                .iter()
                .find(|p| p.id == "zenmux")
                .expect("zenmux")
                .is_active
        );
        assert!(sim.set_hovered_agent(Some("codex".into())));
        let f_hovered = sim.project_frame(1200.0, 2.0);
        assert!(
            f_hovered
                .pools
                .iter()
                .find(|p| p.id == "anthropic")
                .expect("anthropic")
                .is_active
        );
        assert!(
            !f_hovered
                .pools
                .iter()
                .find(|p| p.id == "zenmux")
                .expect("zenmux")
                .is_active
        );
        // 确认悬停恢复后测试持续有效
        assert!(sim.set_hovered_agent(None));
    }

    #[test]
    fn short_angle_spiral_nudges_by_half_radian_never_tau() {
        // 1:1 匹配 zenpie-orrery.html:2114：|dth| < 0.35 时仅微推 ±0.5 rad，绝不加 ±TAU 甩圈
        let pos_small = spiral_delta_theta_rad(0.0, 0.12);
        assert!(
            (pos_small - 0.62).abs() < 1e-12,
            "expected +0.62 rad, got {pos_small}"
        );
        let zero_delta = spiral_delta_theta_rad(1.0, 1.0);
        assert!(
            (zero_delta - 0.5).abs() < 1e-12,
            "expected +0.5 rad for zero delta, got {zero_delta}"
        );
        let neg_small = spiral_delta_theta_rad(0.0, -0.20);
        assert!(
            (neg_small - (-0.70)).abs() < 1e-12,
            "expected -0.70 rad, got {neg_small}"
        );

        // |dth| >= 0.35 时原样保留最短角差
        let normal_pos = spiral_delta_theta_rad(0.0, 1.2);
        assert!((normal_pos - 1.2).abs() < 1e-12);
        let normal_neg = spiral_delta_theta_rad(0.0, -1.5);
        assert!((normal_neg - (-1.5)).abs() < 1e-12);

        // 2D 公开辅助函数同样禁止 360° 过旋转
        let center = Vec2::new(600.0, 172.0);
        let (p_end, _) = evaluate_logarithmic_spiral(center, 100.0, 0.0, 200.0, 0.12, 1.0, 1.0);
        let end_angle = (p_end.y - center.y).atan2(p_end.x - center.x);
        assert!(
            (end_angle - 0.62).abs() < 1e-9,
            "short-angle spiral must end at 0.62 rad (never +TAU), got {end_angle}"
        );
    }

    #[test]
    fn star_theta_base_angles_and_continuous_gravity_well_speed_profile() {
        // 1. 核对三环工具起始经度基角与 starTheta 公式
        assert_eq!(RingId::RingI.base_deg(), 0.0);
        assert_eq!(RingId::RingII.base_deg(), -46.0);
        assert_eq!(RingId::RingIII.base_deg(), 112.0);

        let t = 15.0;
        let expected_r2 = (-46.0_f64.to_radians()
            + 2.0 * GOLDEN_ANGLE_RAD
            + RingId::RingII.angular_velocity() * t)
            .rem_euclid(TAU);
        assert!((RingId::RingII.tool_longitude_rad(2, t) - expected_r2).abs() < 1e-12);

        let expected_r3 = (112.0_f64.to_radians()
            + 1.0 * GOLDEN_ANGLE_RAD
            + RingId::RingIII.angular_velocity() * t)
            .rem_euclid(TAU);
        assert!((RingId::RingIII.tool_longitude_rad(1, t) - expected_r3).abs() < 1e-12);

        // 2. 核对连续引力井弧长速度场（核心附近最快、核心内部固定 200ms 停留、u ∈ [0.80, 1.0] 入轨减速、命中移动星点）
        let mut sim = OrrerySimulation::new(false);
        sim.complete_startup();
        sim.sync_scene(&sample_scene_input());
        // 使用 anthropic (+18°) -> skill-git (Ring III, +112°): |dth| ≈ 1.64 rad >= 0.35，精确直击移动星点
        assert!(sim.launch_route(RouteRequest {
            id: 501,
            agent_id: "claude".into(),
            pool_id: "anthropic".into(),
            tool_id: Some("skill-git".into()),
            status: NodeStatus::Live,
        }));

        let route = sim.active_routes.first().expect("active route");
        let path = route.path.as_ref().expect("pre-built continuous path");
        assert_eq!(path.samples.len(), 71 + 13 + 71 + 110);

        // 核心停留严格约 200ms
        let core_dwell = path.tau_out - path.tau_in;
        assert!(
            (core_dwell - CORE_TRAVERSAL_SECS).abs() < 0.025,
            "core dwell should be ~200ms, got {core_dwell:.4}s"
        );

        // 起步缓入（u ≈ 0.03）明显慢于引力井核心入口前（in_idx - 2）
        let v_launch = path.samples[2].v;
        let v_near_core = path.samples[path.in_idx - 2].v;
        assert!(
            v_near_core > v_launch * 2.0,
            "gravity well must accelerate strongly near core (launch={v_launch:.1}, core={v_near_core:.1})"
        );

        // 轨道切入减速（u ∈ [0.80, 1.0]）：末端速度显著低于螺线中段速度
        let total_s = path.samples.last().expect("last").s;
        let mid_spiral = path
            .samples
            .iter()
            .find(|s| s.leg == 3 && s.s / total_s >= 0.72)
            .expect("mid spiral sample");
        let end_spiral = path
            .samples
            .iter()
            .rev()
            .nth(1)
            .expect("near-end spiral sample");
        assert!(
            end_spiral.v < mid_spiral.v * 0.55,
            "orbit insertion at u in [0.80, 1.0] must decelerate smoothly (mid={:.1}, end={:.1})",
            mid_spiral.v,
            end_spiral.v
        );

        // 视口宽度中途变化时无缝重投影，终点依然贴合最新几何
        sim.step(1.2, 1200.0);
        let resized_frame = sim.project_frame(960.0, 2.0);
        let r_resized = resized_frame.routes.first().expect("route still active");
        assert!(r_resized.head_position.x.is_finite() && r_resized.head_position.y.is_finite());

        // 3. 操作态（morph_m = 1.0）抑制外环工具转移段，仅保留模型段
        let mut ops_sim = OrrerySimulation::new(false);
        ops_sim.complete_startup();
        ops_sim.sync_scene(&sample_scene_input());
        ops_sim.set_pose(CameraPose::Operational);
        ops_sim.step(0.40, 1200.0);
        assert!(ops_sim.launch_route(RouteRequest {
            id: 502,
            agent_id: "claude".into(),
            pool_id: "anthropic".into(),
            tool_id: Some("skill-git".into()),
            status: NodeStatus::Live,
        }));
        let ops_route = ops_sim.active_routes.first().expect("ops route");
        assert!(
            !ops_route.has_tool_leg,
            "operational 86px mode must suppress outer tool transfer leg"
        );
        let ops_path = ops_route.path.as_ref().expect("ops path");
        assert!(
            ops_path.samples.iter().all(|s| s.leg != 3),
            "operational route must contain zero leg-3 spiral samples"
        );
    }
}
