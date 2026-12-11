//! 有向点阵涟漪波与连续引力井弧长路由轨迹数学（1:1 匹配 `zenpie-orrery.html:1990-2156`）。

use std::f64::consts::PI;

use super::constants::{CORE_TRAVERSAL_SECS, RIPPLE_BACKWARD_ENERGY, RIPPLE_FORWARD_EXPONENT};
use super::frame::{ProjectedAgent, ProjectedPool, RoutePhase};
use super::primitives::{Vec2, lerp_f64, shortest_angle_diff_rad, smoothstep};
use super::rings::{RingId, ring_point_3d};
use super::scene::NodeStatus;
use super::simulation::FrameGeometry;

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
pub(super) struct TimedRoutePath {
    pub(super) samples: Vec<RouteSample>,
    #[cfg(test)]
    pub(super) in_idx: usize,
    pub(super) out_idx: usize,
    pub(super) pool_idx: usize,
    pub(super) tau_in: f64,
    pub(super) tau_out: f64,
    pub(super) tau_pool: f64,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct RouteKinematics {
    pub(super) phase: RoutePhase,
    pub(super) position: Vec2,
    pub(super) velocity_dir: Vec2,
    pub(super) speed_px_per_sec: f64,
    pub(super) front: bool,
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
pub(super) fn build_and_time_route_path(
    geom: &FrameGeometry,
    agent: &ProjectedAgent,
    pool: &ProjectedPool,
    tool_target: Option<(RingId, f64)>,
    dur_secs: f64,
) -> TimedRoutePath {
    const LEG1_SEGMENTS: usize = 70;
    const CORE_SEGMENTS: usize = 14;
    const LEG2_SEGMENTS: usize = 70;
    const SPIRAL_SEGMENTS: usize = 110;

    let has_tool = tool_target.is_some() && geom.morph_m < 0.5;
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
        && geom.morph_m < 0.5
    {
        let r0 = (geom.ring_base_radius * RingId::RingI.radius_ratio()).max(1.0);
        let r1 = (geom.ring_base_radius * end_ring.radius_ratio()).max(1.0);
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
            let (p, depth, _) = ring_point_3d(geom.center, a, inc, th, geom.ez, geom.tk);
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
    let well_r = 95.0 * geom.core_k + 20.0;

    for i in 1..pts.len() {
        let p = pts[i];
        if p.inside {
            raw.push(tau);
            n_in += 1;
            continue;
        }
        let ds = p.s - pts[i - 1].s;
        let d_core = (p.x - geom.center.x).hypot(p.y - geom.center.y);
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
        #[cfg(test)]
        in_idx,
        out_idx,
        pool_idx,
        tau_in,
        tau_out,
        tau_pool,
    }
}

/// O(log N) 二分查找连续轨迹上时刻 `e`（秒）的位置、方向、速率与前后半球标志（1:1 匹配 `voyagePos`）。
pub(super) fn sample_route_at(pts: &[RouteSample], dur_secs: f64, e: f64) -> RouteKinematics {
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
