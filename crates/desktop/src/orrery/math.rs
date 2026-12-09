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

/// II 环粒子带粒子数量。
pub const RING_II_PARTICLE_COUNT: usize = 72;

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

    /// 角速度（rad/s）。
    #[must_use]
    pub const fn angular_velocity(self) -> f64 {
        TAU / self.period_secs()
    }

    /// 给定轨道仿真时间 `orbit_time_secs` 时的纪元刻度经度（rad，`[0, 2π)`）。
    #[must_use]
    pub fn epoch_longitude_rad(self, orbit_time_secs: f64) -> f64 {
        (self.angular_velocity() * orbit_time_secs).rem_euclid(TAU)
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
    /// 逐点错峰延迟（`0.0..=0.45`）。
    pub condense_delay: f64,
    pub piece: CorePiece,
}

/// 投影到屏幕空间的 ZenPie 核心点。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CorePointProjected {
    pub position: Vec2,
    pub depth: f64,
    /// 基础透明度（含开场凝聚与三维前后深度微调）。
    pub alpha: f64,
    /// 请求斜穿标志时点亮的光强（`0.0..=1.0`）。
    pub illumination: f64,
    pub size: DotSize,
}

/// 品牌符号 256×256 画布归一化基准（来自 `zenpie-symbol-mono-ink.svg`）。
const MARK_CENTER_X: f64 = 128.0;
const MARK_CENTER_Y: f64 = 128.4;
const MARK_HALF_EXTENT: f64 = 107.1;

/// 入口导管（标志左下方竖向实心带外沿：`x = 31, y ∈ [147.27, 187.52]`）。
const ENTRY_EDGE_SVG_X: f64 = 31.0;
const ENTRY_EDGE_SVG_Y_TOP: f64 = 147.27;
const ENTRY_EDGE_SVG_Y_BOTTOM: f64 = 187.52;

/// 出口导管（标志右上方竖向实心带外沿：`x = 225, y ∈ [78.18, 156.67]`）。
const EXIT_EDGE_SVG_X: f64 = 225.0;
const EXIT_EDGE_SVG_Y_TOP: f64 = 78.18;
const EXIT_EDGE_SVG_Y_BOTTOM: f64 = 156.67;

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
    /// 由 ZenPie 品牌 SVG 双折面路径一次性采样生成点云。
    #[must_use]
    pub fn generate() -> Self {
        let upper_poly = sample_upper_mark_polygon();
        let lower_poly = sample_lower_mark_polygon();

        let mut samples = Vec::new();
        let step = 11.5_f64;
        let mut idx = 0usize;

        let mut y = 24.0;
        while y <= 234.0 {
            let mut x = 32.0;
            while x <= 224.0 {
                let pt = Vec2::new(x, y);
                let piece = if point_in_polygon(pt, &upper_poly) {
                    Some(CorePiece::Upper)
                } else if point_in_polygon(pt, &lower_poly) {
                    Some(CorePiece::Lower)
                } else {
                    None
                };

                if let Some(piece) = piece {
                    let nx = (x - MARK_CENTER_X) / MARK_HALF_EXTENT;
                    let ny = (y - MARK_CENTER_Y) / MARK_HALF_EXTENT;
                    // 轻微折纸立体厚度，使三维摆动呈现克制的景深。
                    let nz = match piece {
                        CorePiece::Upper => 0.14 - 0.10 * nx + 0.06 * ny,
                        CorePiece::Lower => -0.14 + 0.10 * nx - 0.06 * ny,
                    };
                    let scatter_angle = golden_angle_longitude_rad(idx);
                    let scatter_r = 1.6 + 1.8 * deterministic_unit(idx as u64, 17);
                    let scatter_offset = Vec2::new(
                        scatter_r * scatter_angle.cos(),
                        scatter_r * scatter_angle.sin(),
                    );
                    let condense_delay = 0.42 * deterministic_unit(idx as u64, 53);

                    samples.push(CorePointSample {
                        local: Vec3::new(nx, ny, nz),
                        scatter_offset,
                        condense_delay,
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
        let nz = -0.14 + 0.10 * nx - 0.06 * ny;
        Vec3::new(nx, ny, nz)
    }

    /// 出口边缘（右上方竖向实心带外沿）第 `slot / count` 个等距局部三维锚点。
    #[must_use]
    pub fn exit_anchor_local(slot: f64, count: usize) -> Vec3 {
        let frac = distributed_edge_fraction(slot, count);
        let svg_y = EXIT_EDGE_SVG_Y_TOP + (EXIT_EDGE_SVG_Y_BOTTOM - EXIT_EDGE_SVG_Y_TOP) * frac;
        let nx = (EXIT_EDGE_SVG_X - MARK_CENTER_X) / MARK_HALF_EXTENT;
        let ny = (svg_y - MARK_CENTER_Y) / MARK_HALF_EXTENT;
        let nz = 0.14 - 0.10 * nx + 0.06 * ny;
        Vec3::new(nx, ny, nz)
    }

    /// 将局部三维点绕 Y（竖轴）与 X（横轴）旋转并透视投影到屏幕坐标。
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

        // 先绕竖轴 Y 旋转，再绕横轴 X 旋转。
        let x1 = local.x * cy + local.z * sy;
        let z1 = -local.x * sy + local.z * cy;
        let y2 = local.y * cx - z1 * sx;
        let z2 = local.y * sx + z1 * cx;

        let perspective = 1.0 / (1.0 - z2 * 0.16);
        let screen = Vec2::new(
            center.x + x1 * scale_px * perspective,
            center.y + y2 * scale_px * perspective,
        );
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

/// 采样品牌 SVG 上折面轮廓多边形（256×256 画布）。
fn sample_upper_mark_polygon() -> Vec<Vec2> {
    let mut pts = Vec::with_capacity(64);
    let p0 = Vec2::new(34.18, 63.91);
    pts.push(p0);
    let p1 = Vec2::new(114.0, 23.99);
    pts.push(p1);
    push_cubic_segment(
        &mut pts,
        p1,
        Vec2::new(120.94, 20.52),
        Vec2::new(129.09, 20.47),
        Vec2::new(136.07, 23.85),
        8,
    );
    let p2 = Vec2::new(214.84, 61.98);
    pts.push(p2);
    push_cubic_segment(
        &mut pts,
        p2,
        Vec2::new(221.49, 65.2),
        Vec2::new(225.0, 70.8),
        Vec2::new(225.0, 78.18),
        6,
    );
    let p3 = Vec2::new(225.0, 156.67);
    pts.push(p3);
    push_cubic_segment(
        &mut pts,
        p3,
        Vec2::new(225.0, 166.8),
        Vec2::new(218.57, 171.65),
        Vec2::new(211.75, 169.19),
        6,
    );
    let p4 = Vec2::new(142.05, 144.1);
    pts.push(p4);
    push_cubic_segment(
        &mut pts,
        p4,
        Vec2::new(140.65, 143.59),
        Vec2::new(140.27, 141.79),
        Vec2::new(141.35, 140.77),
        4,
    );
    pts.push(Vec2::new(169.67, 113.79));
    let p5 = Vec2::new(34.36, 66.67);
    pts.push(p5);
    push_cubic_segment(
        &mut pts,
        p5,
        Vec2::new(33.1, 66.23),
        Vec2::new(32.99, 64.5),
        p0,
        4,
    );
    pts
}

/// 采样品牌 SVG 下折面轮廓多边形（256×256 画布）。
fn sample_lower_mark_polygon() -> Vec<Vec2> {
    let mut pts = Vec::with_capacity(64);
    let p0 = Vec2::new(37.95, 136.71);
    pts.push(p0);
    let p1 = Vec2::new(97.65, 111.0);
    pts.push(p1);
    push_cubic_segment(
        &mut pts,
        p1,
        Vec2::new(99.93, 110.01),
        Vec2::new(101.8, 109.84),
        Vec2::new(103.5, 110.26),
        4,
    );
    let p2 = Vec2::new(113.57, 112.77);
    pts.push(p2);
    push_cubic_segment(
        &mut pts,
        p2,
        Vec2::new(116.94, 113.61),
        Vec2::new(118.45, 117.54),
        Vec2::new(116.51, 120.42),
        5,
    );
    pts.push(Vec2::new(89.75, 160.09));
    let p3 = Vec2::new(190.37, 197.51);
    pts.push(p3);
    push_cubic_segment(
        &mut pts,
        p3,
        Vec2::new(191.97, 198.1),
        Vec2::new(192.13, 200.31),
        Vec2::new(190.64, 201.13),
        4,
    );
    let p4 = Vec2::new(134.87, 231.92);
    pts.push(p4);
    push_cubic_segment(
        &mut pts,
        p4,
        Vec2::new(127.2, 236.15),
        Vec2::new(118.0, 236.55),
        Vec2::new(109.99, 233.0),
        8,
    );
    let p5 = Vec2::new(40.58, 202.24);
    pts.push(p5);
    push_cubic_segment(
        &mut pts,
        p5,
        Vec2::new(34.44, 199.53),
        Vec2::new(31.0, 194.23),
        Vec2::new(31.0, 187.52),
        6,
    );
    let p6 = Vec2::new(31.0, 147.27);
    pts.push(p6);
    push_cubic_segment(
        &mut pts,
        p6,
        Vec2::new(31.0, 142.43),
        Vec2::new(33.51, 138.62),
        p0,
        5,
    );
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
    /// 已吸附到设备像素的中心坐标。
    pub position: Vec2,
    /// 虚材质宇宙点阵三档标准尺寸。
    pub size: DotSize,
    /// 实际绘制边长（px）；普通宇宙点等于 `size.as_px()`，半色调过渡带内平滑放大至 10px 相接成实面。
    pub render_size_px: f64,
    /// 亮度倍数（`0.0` 为完全淡出，`1.0` 为基准 `grid-dot`，`> 1.0` 为涟漪增亮）。
    pub brightness: f64,
    /// 半色调过渡带覆墨比例（`0.0` 为纯虚点阵，`1.0` 为左侧 176px 实面）。
    pub halftone_coverage: f64,
    /// 对象级状态染色（有向涟漪经过时携带，`Neutral` 表示中性色）。
    pub tint: NodeStatus,
}

/// 投影后的 Agent 节点（西侧子午弧固定位，永不漂移）。
#[derive(Debug, Clone, PartialEq)]
pub struct ProjectedAgent {
    pub id: String,
    pub label: String,
    pub selected: bool,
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
    pub orbit_period_secs: f64,
    pub phase_rad: f64,
}

/// 投影后的模型密钥池节点（I 环 36° 等距 + ≤ ±1.6° 天平动）。
#[derive(Debug, Clone, PartialEq)]
pub struct ProjectedPool {
    pub id: String,
    pub label: String,
    pub status: NodeStatus,
    pub base_longitude_rad: f64,
    pub libration_deg: f64,
    pub position: Vec2,
    /// 从球心指向 ZenPie 核心的单位向量（用于绘制受光面朝向核心的明暗相位）。
    pub light_dir_to_core: Vec2,
    /// 对应 ZenPie 标志出口边缘的动态锚点。
    pub conduit_exit: Vec2,
    /// 从核心出口水平引出至模型密钥池的路由导管曲线。
    pub conduit_curve: CubicBezier2D,
    pub available_keys: usize,
    pub total_keys: usize,
    pub satellites: Vec<ProjectedKeySatellite>,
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
    /// 当前瞬时运动方向单位向量。
    pub velocity_dir: Vec2,
    /// 光点拖尾采样点（新 → 旧）。
    pub trail: Vec<Vec2>,
    /// 若指向工具，记录发射时锁定的目标星点到达时刻预测位置。
    pub predicted_tool_intercept: Option<Vec2>,
}

/// 命中区域标识（按 `docs/specs/orrery.md` §10.4：每帧记录命中区域，不依赖绘制对象）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HitTarget {
    Agent(String),
    Pool(String),
    Tool(String),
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
    pub center: Vec2,
    pub ring_base_radius: f64,
    pub core_scale_px: f64,
    pub startup_progress: f64,
    pub startup_complete: bool,
    pub labels_opacity: f64,
    pub operational_slab: OperationalSlabGeometry,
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

    /// 计算波在位置 `point` 处的 `(位移向量, 亮度增量)` 贡献。
    #[must_use]
    pub fn sample_at(&self, point: Vec2) -> (Vec2, f64) {
        if self.age_secs < 0.0 || self.age_secs >= self.lifetime_secs {
            return (Vec2::default(), 0.0);
        }
        let rel = point - self.origin;
        let dist = rel.length();
        if dist < 1e-4 {
            return (Vec2::default(), 0.0);
        }
        let radial_dir = Vec2::new(rel.x / dist, rel.y / dist);
        let cos_theta = radial_dir.dot(self.direction);
        let dir_gain = Self::directional_gain(cos_theta);

        let life_t = (self.age_secs / self.lifetime_secs).clamp(0.0, 1.0);
        let decay = (1.0 - life_t) * (1.0 - life_t);

        let front_r = self.speed_px_per_sec * self.age_secs;
        let sigma = self.width_px.max(4.0);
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

#[derive(Debug, Clone)]
struct ActiveRouteState {
    request: RouteRequest,
    elapsed: f64,
    total_duration: f64,
    inbound_duration: f64,
    core_duration: f64,
    outbound_duration: f64,
    spiral_duration: f64,
    /// 目标工具到达时刻的预测经度（rad），在路由出发时锁定。
    predicted_tool_longitude_rad: Option<f64>,
    predicted_tool_ring: Option<RingId>,
    emitted_departure_wave: bool,
    emitted_core_exit_wave: bool,
    emitted_arrival_wave: bool,
    bow_wave_accum: f64,
    last_head_pos: Option<Vec2>,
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
    pools: BTreeMap<String, TrackedPool>,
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
            pools: BTreeMap::new(),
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

    /// 切换镜头姿态：收起 360ms、展开 440ms，曲线 `ease-drawer`；`reduced_motion` 下直切。
    pub fn set_pose(&mut self, target: CameraPose) {
        self.pose = target;
        let target_m = target.target_morph();
        if self.reduced_motion || (self.morph_m - target_m).abs() < 1e-6 {
            self.morph_m = target_m;
            self.pose_transition = None;
            return;
        }
        let duration = match target {
            CameraPose::Operational => COLLAPSE_DURATION_SECS,
            CameraPose::Expanded => EXPAND_DURATION_SECS,
        };
        self.pose_transition = Some(PoseTransition {
            from_m: self.morph_m,
            to_m: target_m,
            elapsed: 0.0,
            duration,
        });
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

        // 5. 推进在途路由并生成有向涟漪与弓形波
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
        let tilt_sin = tilt_deg.to_radians().sin();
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

        // 1. 三个同心环、刻度与 II 环黄金角粒子带
        let rings = self.project_rings(center, ring_base_radius, tilt_sin, scale_factor);

        // 2. 纪元对齐线
        let mut alignments = detect_alignments(self.orbit_time_secs);
        for line in &mut alignments {
            let outer_rx = ring_base_radius * line.outer.radius_ratio();
            let outer_ry = outer_rx * tilt_sin;
            line.start = center;
            line.end = project_ring_point(center, outer_rx, outer_ry, line.longitude_rad);
        }

        // 3. Agents（固定在西侧子午弧 / 操作态左侧列位，永不漂移）
        let (agents, agent_map) = self.project_agents(
            width,
            hero_height,
            center,
            ring_base_radius,
            m,
            core_scale_px,
            rot_y,
            rot_x,
        );

        // 4. 模型密钥池与 API Key 卫星
        let (pools, pool_map) = self.project_pools(
            width,
            hero_height,
            center,
            ring_base_radius,
            tilt_sin,
            m,
            core_scale_px,
            rot_y,
            rot_x,
        );

        // 5. 工具星点（II/III 环黄金角排布）
        let (tools, tool_map) = self.project_tools(center, ring_base_radius, tilt_sin);

        // 6. 在途连续路由 + 核心斜穿照明段
        let mut core_highlights = Vec::new();
        let routes = self.project_routes(
            center,
            ring_base_radius,
            tilt_sin,
            &agent_map,
            &pool_map,
            &tool_map,
            &mut core_highlights,
        );

        // 7. ZenPie 点云核心（含 1.7s 开场凝聚与 200ms 斜穿依次点亮）
        let core_points = self.project_core_points(
            center,
            core_scale_px,
            rot_y,
            rot_x,
            scale_factor,
            &core_highlights,
        );

        // 8. 命中区域（不依赖绘制对象）
        let mut hit_regions = Vec::with_capacity(agents.len() + pools.len() + tools.len());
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

        OrreryFrame {
            viewport_width: width,
            hero_height,
            morph_m: m,
            tilt_deg,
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

    /// 采样 10px 测量点阵（含 >20s 背景噪声、核心引力透镜、有向涟漪与操作态半色调过渡带）。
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
        let height = hero_height_for_morph(m);
        let center = orrery_center(width, height, m);
        let core_scale = core_scale_for_morph(m);

        let cols = (width / DOT_GRID_SPACING_PX).ceil() as usize + 1;
        let rows = (height / DOT_GRID_SPACING_PX).ceil() as usize + 1;
        out.reserve(cols * rows);

        let noise_t = self.orbit_time_secs;
        let lens_inner_r = core_scale * 0.92;
        let lens_fade_r = core_scale * 1.48;
        let lens_influence_r = core_scale * 3.1;

        for row in 0..rows {
            let base_y = (row as f64) * DOT_GRID_SPACING_PX + 0.5 * DOT_GRID_SPACING_PX;
            if base_y > height {
                break;
            }
            for col in 0..cols {
                let base_x = (col as f64) * DOT_GRID_SPACING_PX + 0.5 * DOT_GRID_SPACING_PX;
                if base_x > width {
                    break;
                }
                let base_pos = Vec2::new(base_x, base_y);

                // 1. 缓慢背景噪声（三条周期分别为 23s / 31s / 41s，全部 > 20s）
                let bg_wave = background_noise_value(base_x, base_y, noise_t);

                // 2. ZenPie 核心引力透镜向外弯曲 + 紧贴核心一圈淡出
                let from_core = base_pos - center;
                let core_dist = from_core.length();
                let mut disp = Vec2::default();
                let mut core_alpha = 1.0;
                if core_dist > 1e-4 && core_dist < lens_influence_r {
                    let radial = Vec2::new(from_core.x / core_dist, from_core.y / core_dist);
                    let falloff = (-(core_dist / (core_scale * 1.9)).powi(2)).exp();
                    let lens_push = (core_scale * 0.42) * falloff / (1.0 + core_dist / core_scale);
                    disp = disp + radial.scale(lens_push);

                    if core_dist < lens_fade_r {
                        let fade_t = ((core_dist - lens_inner_r) / (lens_fade_r - lens_inner_r))
                            .clamp(0.0, 1.0);
                        core_alpha = fade_t * fade_t;
                    }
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
                let intensity = (0.72 + 0.28 * bg_wave + ripple_boost * 1.45) * core_alpha;
                let size = if intensity > 1.38 {
                    DotSize::Px2
                } else if intensity > 0.96 {
                    DotSize::Px1_5
                } else {
                    DotSize::Px1
                };

                // 5. 操作态左侧 176px 实面 + 132px 半色调过渡带（随 m 从点阵中凝结）
                let halftone_coverage = if m > 1e-4 {
                    let seam_end = OPERATIONAL_SLAB_WIDTH_PX + HALFTONE_SEAM_WIDTH_PX;
                    if base_x <= OPERATIONAL_SLAB_WIDTH_PX {
                        m
                    } else if base_x < seam_end {
                        let u = 1.0 - (base_x - OPERATIONAL_SLAB_WIDTH_PX) / HALFTONE_SEAM_WIDTH_PX;
                        // 逐格放大直到相接成实面（光滑 S 曲线，无分隔线/无模糊）
                        let shaped = u * u * (3.0 - 2.0 * u);
                        shaped * m
                    } else {
                        0.0
                    }
                } else {
                    0.0
                };

                let render_size_px = if halftone_coverage > 0.01 {
                    let target_px = size.as_px()
                        + (DOT_GRID_SPACING_PX - size.as_px()) * halftone_coverage.sqrt();
                    snap_to_device_pixel(target_px, scale_factor).max(size.as_px())
                } else {
                    size.as_px()
                };

                out.push(MatrixDot {
                    position: final_pos,
                    size,
                    render_size_px,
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
        let has_tool = request
            .tool_id
            .as_ref()
            .is_some_and(|tid| self.tools.contains_key(tid));

        let (total_duration, inbound_duration, core_duration, outbound_duration, spiral_duration) =
            if has_tool {
                (ROUTE_TOOL_SECS, 0.75, CORE_TRAVERSAL_SECS, 0.85, 1.60)
            } else {
                let model_total = ROUTE_MODEL_EXPANDED_SECS
                    + (ROUTE_MODEL_OPERATIONAL_SECS - ROUTE_MODEL_EXPANDED_SECS) * self.morph_m;
                let rest = (model_total - CORE_TRAVERSAL_SECS).max(0.4);
                (
                    model_total,
                    rest * 0.45,
                    CORE_TRAVERSAL_SECS,
                    rest * 0.55,
                    0.0,
                )
            };

        // 若目标含工具星点，锁定到达时刻的预测经度（而不是出发时的经度）。
        let (predicted_tool_longitude_rad, predicted_tool_ring) =
            if let Some(tid) = request.tool_id.as_ref() {
                if let Some(tool) = self.tools.get(tid) {
                    let arrival_orbit_time = self.orbit_time_secs + total_duration;
                    let base_lon = golden_angle_longitude_rad(tool.golden_index);
                    let pred_lon = (base_lon + tool.ring.angular_velocity() * arrival_orbit_time)
                        .rem_euclid(TAU);
                    (Some(pred_lon), Some(tool.ring))
                } else {
                    (None, None)
                }
            } else {
                (None, None)
            };

        self.active_routes.push(ActiveRouteState {
            request,
            elapsed: 0.0,
            total_duration,
            inbound_duration,
            core_duration,
            outbound_duration,
            spiral_duration,
            predicted_tool_longitude_rad,
            predicted_tool_ring,
            emitted_departure_wave: false,
            emitted_core_exit_wave: false,
            emitted_arrival_wave: false,
            bow_wave_accum: 0.0,
            last_head_pos: None,
        });
    }

    fn step_routes_and_ripples(&mut self, dt: f64) {
        // 先老化现有涟漪并移除过期项
        for ripple in &mut self.ripples {
            ripple.age_secs += dt;
        }
        self.ripples.retain(|r| r.age_secs < r.lifetime_secs);

        if self.active_routes.is_empty() {
            return;
        }

        // 先计算一次当前节点几何，确保弓形波和冲量波方向严格对应实时轨迹。
        let width = self.last_viewport_width;
        let m = self.morph_m;
        let height = hero_height_for_morph(m);
        let tilt_sin = camera_tilt_deg_for_morph(m).to_radians().sin();
        let center = orrery_center(width, height, m);
        let ring_base_radius = ring_base_radius_px(width, m);
        let core_scale = core_scale_for_morph(m);
        let (rot_y, rot_x) =
            ZenPiePointCloud::sway_angles(self.orbit_time_secs, self.reduced_motion);

        let (_, agent_map) = self.project_agents(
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
            tilt_sin,
            m,
            core_scale,
            rot_y,
            rot_x,
        );
        let (_, tool_map) = self.project_tools(center, ring_base_radius, tilt_sin);

        let mut new_ripples = Vec::new();
        let mut starburst_tools = Vec::new();

        for route in &mut self.active_routes {
            route.elapsed += dt;
            let Some(agent) = agent_map.get(&route.request.agent_id) else {
                continue;
            };
            let Some(pool) = pool_map.get(&route.request.pool_id) else {
                continue;
            };

            let eval = evaluate_route_kinematics(
                route,
                route.elapsed.min(route.total_duration),
                center,
                ring_base_radius,
                tilt_sin,
                agent,
                pool,
                &tool_map,
            );

            // 出发弧形波
            if !route.emitted_departure_wave {
                route.emitted_departure_wave = true;
                new_ripples.push(DirectionalRipple {
                    origin: agent.position,
                    direction: eval.velocity_dir,
                    age_secs: 0.0,
                    lifetime_secs: 0.85,
                    speed_px_per_sec: 165.0,
                    amplitude: 0.90,
                    width_px: 18.0,
                    has_back_rebound: false,
                    status: route.request.status,
                });
            }

            // 核心出口波
            if !route.emitted_core_exit_wave
                && route.elapsed >= route.inbound_duration + route.core_duration
            {
                route.emitted_core_exit_wave = true;
                new_ripples.push(DirectionalRipple {
                    origin: pool.conduit_exit,
                    direction: eval.velocity_dir,
                    age_secs: 0.0,
                    lifetime_secs: 0.90,
                    speed_px_per_sec: 210.0,
                    amplitude: 1.0,
                    width_px: 20.0,
                    has_back_rebound: false,
                    status: route.request.status,
                });
            }

            // 飞行途中每 72ms 发射弓形波（波速 = 光点瞬时速度 × 1.3，始终跑在光点前面）
            let photon_speed = if let Some(prev) = route.last_head_pos {
                prev.distance(eval.position) / dt.max(1e-4)
            } else {
                120.0
            };
            route.last_head_pos = Some(eval.position);

            if eval.phase != RoutePhase::CoreTraversal && route.elapsed < route.total_duration {
                route.bow_wave_accum += dt;
                while route.bow_wave_accum >= BOW_WAVE_INTERVAL_SECS {
                    route.bow_wave_accum -= BOW_WAVE_INTERVAL_SECS;
                    let bow_speed = (photon_speed * BOW_WAVE_SPEED_MULTIPLIER).max(90.0);
                    new_ripples.push(DirectionalRipple {
                        origin: eval.position,
                        direction: eval.velocity_dir,
                        age_secs: 0.0,
                        lifetime_secs: 0.42,
                        speed_px_per_sec: bow_speed,
                        amplitude: 0.42,
                        width_px: 13.0,
                        has_back_rebound: false,
                        status: route.request.status,
                    });
                }
            }

            // 抵达波（沿到达方向继续前进 + 小幅回落）与工具星芒触发
            if !route.emitted_arrival_wave && route.elapsed >= route.total_duration {
                route.emitted_arrival_wave = true;
                new_ripples.push(DirectionalRipple {
                    origin: eval.position,
                    direction: eval.velocity_dir,
                    age_secs: 0.0,
                    lifetime_secs: 1.05,
                    speed_px_per_sec: 155.0,
                    amplitude: 0.95,
                    width_px: 22.0,
                    has_back_rebound: true,
                    status: route.request.status,
                });
                if let Some(tid) = route.request.tool_id.as_ref() {
                    let post_impact_age = (route.elapsed - route.total_duration).max(1e-4);
                    starburst_tools.push((tid.clone(), post_impact_age));
                }
            }
        }

        self.ripples.extend(new_ripples);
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
        tilt_sin: f64,
        scale_factor: f64,
    ) -> [RingSnapshot; 3] {
        let mut snapshots = Vec::with_capacity(3);
        for (idx, ring) in RingId::ALL.into_iter().enumerate() {
            let rx = ring_base_radius * ring.radius_ratio();
            let ry = rx * tilt_sin;
            let epoch_lon = ring.epoch_longitude_rad(self.orbit_time_secs);

            let draw_progress = if self.reduced_motion {
                1.0
            } else {
                let start = 0.12 + (idx as f64) * 0.14;
                let span = 1.15;
                ease_out(((self.startup_elapsed_secs - start) / span).clamp(0.0, 1.0))
            };

            let has_stroke = ring != RingId::RingII;
            let mut ticks = Vec::new();
            let mut particles = Vec::new();

            if has_stroke {
                let tick_count = match ring {
                    RingId::RingI => 24,
                    RingId::RingIII => 48,
                    RingId::RingII => 0,
                };
                for i in 0..tick_count {
                    let lon = (epoch_lon + TAU * (i as f64) / (tick_count as f64)).rem_euclid(TAU);
                    let is_epoch = i == 0;
                    let tick_len = if is_epoch { 7.5 } else { 3.5 };
                    let p_inner = project_ring_point(
                        center,
                        (rx - tick_len * 0.5).max(1.0),
                        (ry - tick_len * 0.5 * tilt_sin).max(0.5),
                        lon,
                    );
                    let p_outer = project_ring_point(
                        center,
                        rx + tick_len * 0.5,
                        ry + tick_len * 0.5 * tilt_sin,
                        lon,
                    );
                    ticks.push(RingTick {
                        longitude_rad: lon,
                        is_epoch,
                        inner_point: p_inner,
                        outer_point: p_outer,
                        depth: lon.sin(),
                    });
                }
            } else {
                // II 环不画线：72 颗按黄金角排布的粒子带，加上纪元刻度标记。
                let epoch_p_in =
                    project_ring_point(center, rx - 4.0, ry - 4.0 * tilt_sin, epoch_lon);
                let epoch_p_out =
                    project_ring_point(center, rx + 4.0, ry + 4.0 * tilt_sin, epoch_lon);
                ticks.push(RingTick {
                    longitude_rad: epoch_lon,
                    is_epoch: true,
                    inner_point: epoch_p_in,
                    outer_point: epoch_p_out,
                    depth: epoch_lon.sin(),
                });

                for i in 0..RING_II_PARTICLE_COUNT {
                    let base_lon = golden_angle_longitude_rad(i);
                    let lon = (base_lon + epoch_lon).rem_euclid(TAU);
                    let radial_jitter = (deterministic_unit(i as u64, 97) - 0.5) * 14.0;
                    let prx = rx + radial_jitter;
                    let pry = prx * tilt_sin;
                    let raw = project_ring_point(center, prx, pry, lon);
                    let pos = Vec2::new(
                        snap_to_device_pixel(raw.x, scale_factor),
                        snap_to_device_pixel(raw.y, scale_factor),
                    );
                    let size = match i % 3 {
                        0 => DotSize::Px1_5,
                        _ => DotSize::Px1,
                    };
                    particles.push(RingIIParticle {
                        index: i,
                        longitude_rad: lon,
                        position: pos,
                        depth: lon.sin(),
                        size,
                    });
                }
            }

            snapshots.push(RingSnapshot {
                id: ring,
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
    ) -> (Vec<ProjectedAgent>, HashMap<String, ProjectedAgent>) {
        let mut ordered: Vec<&TrackedAgent> = self.agents.values().collect();
        ordered.sort_by_key(|a| (a.order_rank, a.id.as_str()));

        let active_count = ordered.iter().filter(|a| !a.fading_out).count().max(1);
        let mut list = Vec::with_capacity(ordered.len());
        let mut map = HashMap::with_capacity(ordered.len());

        // 展开态西侧子午弧半径；操作态位于半色调过渡带右侧与核心之间的整洁竖列。
        let west_arc_radius = (ring_base_radius * 1.42).min(center.x - 96.0).max(88.0);
        let operational_x = (OPERATIONAL_SLAB_WIDTH_PX + HALFTONE_SEAM_WIDTH_PX + 38.0)
            .min(center.x - 72.0)
            .min(width * 0.46);

        for agent in ordered {
            let centered_slot = agent.slot_pos - 0.5 * ((active_count - 1) as f64);

            // 展开态西侧子午弧（对称展开，最大 ±42°）
            let arc_step_deg = if active_count <= 5 {
                16.0
            } else {
                80.0 / ((active_count - 1) as f64)
            };
            let arc_rad = (centered_slot * arc_step_deg).to_radians();
            let expanded_pos = Vec2::new(
                center.x - west_arc_radius * arc_rad.cos(),
                center.y + west_arc_radius * 0.72 * arc_rad.sin(),
            );

            // 操作态左侧列位（垂直均匀排开在 86px 高度内）
            let op_span = (hero_height - 28.0).max(20.0);
            let op_step = if active_count <= 1 {
                0.0
            } else {
                (op_span / ((active_count - 1) as f64)).min(16.0)
            };
            let operational_pos = Vec2::new(operational_x, center.y + centered_slot * op_step);

            let position = expanded_pos.lerp(operational_pos, m);

            let entry_local = ZenPiePointCloud::entry_anchor_local(agent.slot_pos, active_count);
            let (conduit_entry, _) =
                ZenPiePointCloud::project_local(entry_local, center, core_scale_px, rot_y, rot_x);
            let conduit_curve = CubicBezier2D::horizontal_conduit(position, conduit_entry);

            let projected = ProjectedAgent {
                id: agent.id.clone(),
                label: agent.label.clone(),
                selected: agent.selected,
                position,
                conduit_entry,
                conduit_curve,
                opacity: agent.opacity,
            };
            map.insert(projected.id.clone(), projected.clone());
            list.push(projected);
        }

        (list, map)
    }

    #[allow(clippy::too_many_arguments)]
    fn project_pools(
        &self,
        width: f64,
        hero_height: f64,
        center: Vec2,
        ring_base_radius: f64,
        tilt_sin: f64,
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

        let r1_x = ring_base_radius * RingId::RingI.radius_ratio();
        let r1_y = r1_x * tilt_sin;
        let operational_x = (center.x + 124.0).min(width - 96.0);

        for pool in ordered {
            let centered_slot = pool.slot_pos - 0.5 * ((active_count - 1) as f64);
            // I 环东侧以 36° 等距排布
            let base_lon_deg = centered_slot * POOL_SPACING_DEG;
            // 仅作 ≤ ±1.6° 的微幅天平动，绝不漂移
            let libration_deg = if self.reduced_motion {
                0.0
            } else {
                POOL_LIBRATION_MAX_DEG
                    * (TAU * self.orbit_time_secs / 19.0 + pool.libration_phase).sin()
            };
            let lon_rad = (base_lon_deg + libration_deg).to_radians();
            let expanded_pos = project_ring_point(center, r1_x, r1_y, lon_rad);

            let op_span = (hero_height - 28.0).max(20.0);
            let op_step = if active_count <= 1 {
                0.0
            } else {
                (op_span / ((active_count - 1) as f64)).min(18.0)
            };
            let operational_pos = Vec2::new(operational_x, center.y + centered_slot * op_step);
            let position = expanded_pos.lerp(operational_pos, m);

            let light_dir_to_core = (center - position).normalized_or(Vec2::new(-1.0, 0.0));

            let exit_local = ZenPiePointCloud::exit_anchor_local(pool.slot_pos, active_count);
            let (conduit_exit, _) =
                ZenPiePointCloud::project_local(exit_local, center, core_scale_px, rot_y, rot_x);
            let conduit_curve = CubicBezier2D::horizontal_conduit(conduit_exit, position);

            // 仅启用中的 API Key 显示为绕池卫星（周期 11..=19s）
            let sat_count = pool.satellite_keys.len();
            let mut satellites = Vec::with_capacity(sat_count);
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
                let sat_orbit_r = 12.5 + 2.5 * ((k_idx % 2) as f64);
                let sat_pos = Vec2::new(
                    position.x + sat_orbit_r * phase.cos(),
                    position.y + sat_orbit_r * 0.58 * phase.sin(),
                );
                satellites.push(ProjectedKeySatellite {
                    id: key.id.clone(),
                    status: key.status,
                    position: sat_pos,
                    orbit_period_secs: period,
                    phase_rad: phase,
                });
            }

            let projected = ProjectedPool {
                id: pool.id.clone(),
                label: pool.label.clone(),
                status: pool.status,
                base_longitude_rad: base_lon_deg.to_radians(),
                libration_deg,
                position,
                light_dir_to_core,
                conduit_exit,
                conduit_curve,
                available_keys: pool.available_keys,
                total_keys: pool.total_keys,
                satellites,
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
        tilt_sin: f64,
    ) -> (Vec<ProjectedTool>, HashMap<String, ProjectedTool>) {
        let mut ordered: Vec<&TrackedTool> = self.tools.values().collect();
        ordered.sort_by_key(|t| (t.ring, t.golden_index));

        let mut list = Vec::with_capacity(ordered.len());
        let mut map = HashMap::with_capacity(ordered.len());

        for tool in ordered {
            let base_lon = golden_angle_longitude_rad(tool.golden_index);
            let lon =
                (base_lon + tool.ring.epoch_longitude_rad(self.orbit_time_secs)).rem_euclid(TAU);
            let rx = ring_base_radius * tool.ring.radius_ratio();
            let ry = rx * tilt_sin;
            let position = project_ring_point(center, rx, ry, lon);
            let starburst_intensity = tool.starburst_age.map_or(0.0, starburst_envelope);

            let projected = ProjectedTool {
                id: tool.id.clone(),
                label: tool.label.clone(),
                kind: tool.kind,
                ring: tool.ring,
                golden_index: tool.golden_index,
                longitude_rad: lon,
                position,
                depth: lon.sin(),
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
        center: Vec2,
        ring_base_radius: f64,
        tilt_sin: f64,
        agent_map: &HashMap<String, ProjectedAgent>,
        pool_map: &HashMap<String, ProjectedPool>,
        tool_map: &HashMap<String, ProjectedTool>,
        core_highlights: &mut Vec<CoreTraversalHighlight>,
    ) -> Vec<ProjectedRoute> {
        let mut out = Vec::with_capacity(self.active_routes.len());
        for route in &self.active_routes {
            let Some(agent) = agent_map.get(&route.request.agent_id) else {
                continue;
            };
            let Some(pool) = pool_map.get(&route.request.pool_id) else {
                continue;
            };

            let eval = evaluate_route_kinematics(
                route,
                route.elapsed,
                center,
                ring_base_radius,
                tilt_sin,
                agent,
                pool,
                tool_map,
            );

            if eval.phase == RoutePhase::CoreTraversal {
                let seg_t = ((route.elapsed - route.inbound_duration) / route.core_duration)
                    .clamp(0.0, 1.0);
                core_highlights.push(CoreTraversalHighlight {
                    entry: agent.conduit_entry,
                    exit: pool.conduit_exit,
                    progress: seg_t,
                });
            }

            // 8 个历史采样构成柔和光点拖尾
            let mut trail = Vec::with_capacity(8);
            for k in 0..8 {
                let sample_t = (route.elapsed - (k as f64) * 0.025).max(0.0);
                let sample = evaluate_route_kinematics(
                    route,
                    sample_t,
                    center,
                    ring_base_radius,
                    tilt_sin,
                    agent,
                    pool,
                    tool_map,
                );
                trail.push(sample.position);
            }

            let predicted_tool_intercept = route
                .predicted_tool_longitude_rad
                .zip(route.predicted_tool_ring)
                .map(|(lon, ring)| {
                    let rx = ring_base_radius * ring.radius_ratio();
                    project_ring_point(center, rx, rx * tilt_sin, lon)
                });

            out.push(ProjectedRoute {
                id: route.request.id,
                agent_id: route.request.agent_id.clone(),
                pool_id: route.request.pool_id.clone(),
                tool_id: route.request.tool_id.clone(),
                status: route.request.status,
                phase: eval.phase,
                progress: (route.elapsed / route.total_duration).clamp(0.0, 1.0),
                head_position: eval.position,
                velocity_dir: eval.velocity_dir,
                trail,
                predicted_tool_intercept,
            });
        }
        out
    }

    fn project_core_points(
        &self,
        center: Vec2,
        core_scale_px: f64,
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
            let (raw_pos, depth) =
                ZenPiePointCloud::project_local(scattered, center, core_scale_px, rot_y, rot_x);
            let pos = Vec2::new(
                snap_to_device_pixel(raw_pos.x, scale_factor),
                snap_to_device_pixel(raw_pos.y, scale_factor),
            );

            // 检查是否被正在斜穿标志的请求波前点亮
            let mut illumination = 0.0_f64;
            for h in highlights {
                let seg = h.exit - h.entry;
                let seg_len_sq = seg.dot(seg).max(1.0);
                let along = (pos - h.entry).dot(seg) / seg_len_sq;
                if (-0.1..=1.1).contains(&along) {
                    let closest = h.entry + seg.scale(along.clamp(0.0, 1.0));
                    let perp_dist = pos.distance(closest);
                    let front_dist = (along - h.progress).abs();
                    if perp_dist < 14.0 && front_dist < 0.28 {
                        let glow = (1.0 - perp_dist / 14.0) * (1.0 - front_dist / 0.28);
                        illumination = illumination.max(glow);
                    }
                }
            }

            let depth_alpha = (0.72 + 0.28 * depth).clamp(0.35, 1.0);
            let alpha = (0.18 + 0.82 * local_t) * depth_alpha;
            let size = if illumination > 0.35 {
                DotSize::Px2
            } else if depth > 0.02 {
                DotSize::Px1_5
            } else {
                DotSize::Px1
            };

            out.push(CorePointProjected {
                position: pos,
                depth,
                alpha,
                illumination,
                size,
            });
        }
        out
    }
}

// ============================================================================
// 路由轨迹数学与辅助函数
// ============================================================================

#[derive(Debug, Clone, Copy)]
struct RouteKinematics {
    phase: RoutePhase,
    position: Vec2,
    velocity_dir: Vec2,
}

#[allow(clippy::too_many_arguments)]
fn evaluate_route_kinematics(
    route: &ActiveRouteState,
    t: f64,
    center: Vec2,
    ring_base_radius: f64,
    tilt_sin: f64,
    agent: &ProjectedAgent,
    pool: &ProjectedPool,
    tool_map: &HashMap<String, ProjectedTool>,
) -> RouteKinematics {
    let t = t.clamp(0.0, route.total_duration);
    let t1 = route.inbound_duration;
    let t2 = t1 + route.core_duration;
    let t3 = t2 + route.outbound_duration;

    if t < t1 {
        // 阶段 1：落入引力井，慢 → 快（s(u) = u^1.85）
        let u = (t / t1).clamp(0.0, 1.0);
        let s = u.powf(1.85);
        let pos = agent.conduit_curve.eval(s);
        let dir = agent
            .conduit_curve
            .tangent(s)
            .normalized_or(Vec2::new(1.0, 0.0));
        RouteKinematics {
            phase: RoutePhase::InboundGravityWell,
            position: pos,
            velocity_dir: dir,
        }
    } else if t < t2 {
        // 阶段 2：200ms 斜穿 ZenPie 标志
        let u = ((t - t1) / route.core_duration).clamp(0.0, 1.0);
        let pos = agent.conduit_entry.lerp(pool.conduit_exit, u);
        let dir = (pool.conduit_exit - agent.conduit_entry).normalized_or(Vec2::new(1.0, -0.5));
        RouteKinematics {
            phase: RoutePhase::CoreTraversal,
            position: pos,
            velocity_dir: dir,
        }
    } else if t < t3 || route.spiral_duration <= 1e-6 {
        // 阶段 3：从出口射出并减速入轨至模型行星
        let u = ((t - t2) / route.outbound_duration).clamp(0.0, 1.0);
        let s = if route.spiral_duration > 1e-6 {
            // 去外环工具的请求掠过行星时保持顺滑速度
            1.0 - (1.0 - u).powf(1.45)
        } else {
            // 只到模型的请求明显减速入轨
            1.0 - (1.0 - u).powf(1.85)
        };
        let pos = pool.conduit_curve.eval(s);
        let dir = pool
            .conduit_curve
            .tangent(s)
            .normalized_or(Vec2::new(1.0, 0.0));
        RouteKinematics {
            phase: RoutePhase::OutboundToModel,
            position: pos,
            velocity_dir: dir,
        }
    } else {
        // 阶段 4：等角螺线转移轨道，瞄准目标星点到达时刻的预测位置
        let u = ((t - t3) / route.spiral_duration).clamp(0.0, 1.0);
        let start_r = ring_base_radius * RingId::RingI.radius_ratio();
        let start_theta = pool.base_longitude_rad + pool.libration_deg.to_radians();

        let (end_r, end_theta) = match (
            route.predicted_tool_ring,
            route.predicted_tool_longitude_rad,
        ) {
            (Some(ring), Some(lon)) => (ring_base_radius * ring.radius_ratio(), lon),
            _ => {
                if let Some(tool) = route
                    .request
                    .tool_id
                    .as_ref()
                    .and_then(|tid| tool_map.get(tid))
                {
                    (
                        ring_base_radius * tool.ring.radius_ratio(),
                        tool.longitude_rad,
                    )
                } else {
                    (
                        ring_base_radius * RingId::RingII.radius_ratio(),
                        start_theta + 1.5,
                    )
                }
            }
        };

        let (pos, dir) = evaluate_logarithmic_spiral(
            center,
            start_r,
            start_theta,
            end_r,
            end_theta,
            tilt_sin,
            u,
        );
        RouteKinematics {
            phase: RoutePhase::SpiralToTool,
            position: pos,
            velocity_dir: dir,
        }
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

    // 沿顺行方向扫过至少 ~20°，保证螺线自然展开。
    let mut delta_theta = (theta1 - theta0).rem_euclid(TAU);
    if delta_theta < 0.35 {
        delta_theta += TAU;
    }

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
fn project_ring_point(center: Vec2, rx: f64, ry: f64, longitude_rad: f64) -> Vec2 {
    Vec2::new(
        center.x + rx * longitude_rad.cos(),
        center.y + ry * longitude_rad.sin(),
    )
}

#[inline]
fn orrery_center(viewport_width: f64, hero_height: f64, m: f64) -> Vec2 {
    let expanded_x = viewport_width * 0.54;
    let operational_left = OPERATIONAL_SLAB_WIDTH_PX + HALFTONE_SEAM_WIDTH_PX;
    let operational_x = (operational_left + viewport_width) * 0.5;
    let cx = expanded_x + (operational_x - expanded_x) * m;
    let cy = hero_height * (0.52 - 0.02 * m);
    Vec2::new(cx, cy)
}

#[inline]
fn ring_base_radius_px(viewport_width: f64, m: f64) -> f64 {
    let expanded_r1 = (viewport_width * 0.145).clamp(95.0, 170.0);
    let operational_span =
        (viewport_width - OPERATIONAL_SLAB_WIDTH_PX - HALFTONE_SEAM_WIDTH_PX).max(240.0);
    let operational_r1 = (operational_span * 0.175).clamp(72.0, 145.0);
    expanded_r1 + (operational_r1 - expanded_r1) * m
}

#[inline]
fn core_scale_for_morph(m: f64) -> f64 {
    let expanded = 34.0;
    let operational = 22.0;
    expanded + (operational - expanded) * m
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
        // t = 0: 三对全部精确对齐（delta = 0°, intensity = 1.0）
        let at_zero = detect_alignments(0.0);
        assert_eq!(at_zero.len(), 3);
        for line in &at_zero {
            assert!(line.delta_deg < 1e-9);
            assert!((line.intensity - 1.0).abs() < 1e-9);
        }

        // t = 160s: I 环与 III 环对齐（每 160s 一次），I 与 II 未对齐
        let at_160 = detect_alignments(160.0);
        assert!(
            at_160.iter().any(|l| l.inner == RingId::RingI
                && l.outer == RingId::RingIII
                && l.delta_deg < 1e-6),
            "Ring I & III must align at 160s, got {at_160:?}"
        );
        assert!(
            !at_160
                .iter()
                .any(|l| l.inner == RingId::RingI && l.outer == RingId::RingII),
            "Ring I & II must not align at 160s"
        );

        // t = 240s: I 环与 II 环对齐（每 240s 一次），I 与 III 未对齐
        let at_240 = detect_alignments(240.0);
        assert!(
            at_240.iter().any(|l| l.inner == RingId::RingI
                && l.outer == RingId::RingII
                && l.delta_deg < 1e-6),
            "Ring I & II must align at 240s, got {at_240:?}"
        );
        assert!(
            !at_240
                .iter()
                .any(|l| l.inner == RingId::RingI && l.outer == RingId::RingIII),
            "Ring I & III must not align at 240s"
        );

        // 3° 窗口边界验证：I 与 II 相对角速度为 360°/240s = 1.5°/s
        // t = 240 + 1.0s => delta = 1.5°（可见，亮度 0.25）
        let at_241 = detect_alignments(241.0);
        let near = at_241
            .iter()
            .find(|l| l.inner == RingId::RingI && l.outer == RingId::RingII)
            .expect("Ring I & II must be aligned within 1.5 deg");
        assert!((near.delta_deg - 1.5).abs() < 1e-6);
        assert!(near.intensity > 0.0 && near.intensity < 1.0);

        // t = 240 + 2.5s => delta = 3.75° > 3°（消失）
        let at_242_5 = detect_alignments(242.5);
        assert!(
            !at_242_5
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
}
