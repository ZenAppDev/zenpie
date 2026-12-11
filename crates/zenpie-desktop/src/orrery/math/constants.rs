//! 天体仪（Orrery）数学常量、规格参数与组件局部色板。

use std::f64::consts::{GOLDEN_RATIO, PI};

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
