//! 三环同心轨道、1:2:4 拉普拉斯共振与纪元刻度对齐检测。

use std::f64::consts::{PI, TAU};

use super::constants::{
    ALIGNMENT_THRESHOLD_DEG, GOLDEN_ANGLE_RAD, RING_I_BASE_DEG, RING_I_EPOCH_OFFSET_DEG,
    RING_I_II_FIRST_ALIGNMENT_SECS, RING_I_III_FIRST_ALIGNMENT_SECS, RING_I_INCLINATION_DEG,
    RING_I_PERIOD_SECS, RING_I_RADIUS_RATIO, RING_II_BASE_DEG, RING_II_INCLINATION_DEG,
    RING_II_PERIOD_SECS, RING_II_RADIUS_RATIO, RING_III_BASE_DEG, RING_III_INCLINATION_DEG,
    RING_III_PERIOD_SECS, RING_III_RADIUS_RATIO,
};
use super::frame::DotSize;
use super::primitives::{Vec2, Vec3, shortest_angle_diff_rad};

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
