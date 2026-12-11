//! 游标刻度尺（Vernier Scale）指针物理模型。
//!
//! 按 `DESIGN.md` 中“游标刻度尺”规格实现动圈式电表的二阶阻尼振子方程：
//! `x'' = ω² (target - x) - 2 ζ ω x'`
//!
//! 默认参数：`ω = 12.0 rad/s`、`ζ = 0.6`，对应：
//! - 理论过冲：`exp(-π ζ / sqrt(1 - ζ²)) ≈ 9.48%`（约 9.5%）
//! - 2% 整定时间：`≈ 0.55s`
//! - 途中目标变更保留当前位置与速度（零跳变）
//! - `reduced_motion = true` 时立即吸附目标值

/// 默认自然角频率 `ω`（rad/s）。
pub const VERNIER_DEFAULT_OMEGA: f64 = 12.0;

/// 默认阻尼比 `ζ`（欠阻尼，理论过冲约 9.48%）。
pub const VERNIER_DEFAULT_ZETA: f64 = 0.6;

/// 数值积分最大子步长（秒），保证任意帧间隔下稳定且精度接近解析解。
pub const VERNIER_MAX_SUBSTEP_SECS: f64 = 1.0 / 240.0;

/// 单次 `step` 允许推进的最大时间上限（秒），防止窗口挂起后长时间循环。
const MAX_STEP_DELTA_SECS: f64 = 2.0;

/// 2% 整定带阈值（相对本次阶跃幅度的相空间包络半径）。
const SETTLE_RELATIVE_TOLERANCE: f64 = 0.02;

/// 绝对整定容差，防止极小目标变化永远无法收敛。
const SETTLE_ABSOLUTE_TOLERANCE: f64 = 1e-3;

/// 游标刻度尺物理几何常量（来自 `DESIGN.md`）。
pub mod vernier_metrics {
    /// 刻度竖线宽度（px）。
    pub const TICK_WIDTH_PX: f32 = 1.5;
    /// 刻度间距（px）。
    pub const TICK_GAP_PX: f32 = 2.5;
    /// 主刻度高度（px）。
    pub const MAJOR_TICK_HEIGHT_PX: f32 = 7.0;
    /// 普通刻度高度（px）。
    pub const MINOR_TICK_HEIGHT_PX: f32 = 4.0;
    /// 指针尖端高度（px）。
    pub const TIP_HEIGHT_PX: f32 = 8.0;
    /// 配额告警阈值（低于 45% 时尖端使用 `warn`）。
    pub const QUOTA_WARN_THRESHOLD: f64 = 0.45;
}

/// 二阶阻尼振子（动圈式电表指针）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VernierSpring {
    position: f64,
    velocity: f64,
    target: f64,
    omega: f64,
    zeta: f64,
    /// 本次运动的参考跨度，用于计算 2% 整定包络。
    reference_span: f64,
    settled: bool,
}

impl VernierSpring {
    /// 使用默认规格参数（`ω = 12.0`、`ζ = 0.6`）创建处于静止状态的指针。
    #[must_use]
    pub fn new(initial: f64) -> Self {
        Self::with_params(initial, VERNIER_DEFAULT_OMEGA, VERNIER_DEFAULT_ZETA)
    }

    /// 使用自定义 `ω` 与 `ζ` 创建处于静止状态的指针。
    ///
    /// 非正或非有限参数会自动回退到规格默认值，避免在边界上发散。
    #[must_use]
    pub fn with_params(initial: f64, omega: f64, zeta: f64) -> Self {
        let initial = sanitize_finite(initial, 0.0);
        let omega = if omega.is_finite() && omega > 0.0 {
            omega
        } else {
            VERNIER_DEFAULT_OMEGA
        };
        let zeta = if zeta.is_finite() && zeta > 0.0 {
            zeta
        } else {
            VERNIER_DEFAULT_ZETA
        };
        Self {
            position: initial,
            velocity: 0.0,
            target: initial,
            omega,
            zeta,
            reference_span: 0.0,
            settled: true,
        }
    }

    /// 理论阶跃过冲比例 `exp(-π ζ / sqrt(1 - ζ²))`。
    ///
    /// 临界阻尼或过阻尼（`ζ >= 1.0`）时返回 `0.0`。
    #[must_use]
    pub fn theoretical_overshoot_ratio(&self) -> f64 {
        if self.zeta >= 1.0 {
            return 0.0;
        }
        let denom = (1.0 - self.zeta * self.zeta).sqrt();
        (-std::f64::consts::PI * self.zeta / denom).exp()
    }

    /// 设定新目标读数。
    ///
    /// - 正常模式下保留当前 `position` 与 `velocity` 继续追赶（途中变更零跳变）。
    /// - `reduced_motion == true` 时立即吸附到新目标且速度归零。
    pub fn set_target(&mut self, target: f64, reduced_motion: bool) {
        let target = sanitize_finite(target, self.target);
        if !reduced_motion && !self.settled && (target - self.target).abs() <= f64::EPSILON {
            return;
        }
        self.target = target;
        if reduced_motion {
            self.position = target;
            self.velocity = 0.0;
            self.reference_span = 0.0;
            self.settled = true;
            return;
        }

        let delta = (target - self.position).abs();
        let vel_equiv = self.velocity.abs() / self.omega;
        let span = delta.max(vel_equiv);
        if span <= SETTLE_ABSOLUTE_TOLERANCE {
            self.position = target;
            self.velocity = 0.0;
            self.reference_span = 0.0;
            self.settled = true;
        } else {
            self.reference_span = span;
            self.settled = false;
        }
    }

    /// 立即吸附到指定值（用于初始化或整数跳变计数）。
    pub fn snap_to(&mut self, value: f64) {
        let value = sanitize_finite(value, self.target);
        self.position = value;
        self.velocity = 0.0;
        self.target = value;
        self.reference_span = 0.0;
        self.settled = true;
    }

    /// 推进物理积分 `dt_secs` 秒。
    ///
    /// 采用固定上限子步长（`<= 1/240s`）的四阶龙格-库塔（RK4）积分，
    /// 无论渲染帧率波动多大都保持高精度与数值稳定。
    pub fn step(&mut self, dt_secs: f64, reduced_motion: bool) {
        if reduced_motion {
            self.position = self.target;
            self.velocity = 0.0;
            self.reference_span = 0.0;
            self.settled = true;
            return;
        }
        if self.settled || !dt_secs.is_finite() || dt_secs <= 0.0 {
            return;
        }

        let total_dt = dt_secs.min(MAX_STEP_DELTA_SECS);
        let steps = (total_dt / VERNIER_MAX_SUBSTEP_SECS).ceil().max(1.0) as u32;
        let h = total_dt / f64::from(steps);

        for _ in 0..steps {
            self.rk4_substep(h);
            if self.check_settled() {
                self.position = self.target;
                self.velocity = 0.0;
                self.reference_span = 0.0;
                self.settled = true;
                break;
            }
        }
    }

    /// 当前指针位置（运动期间跟随过冲与衰减，静止后严格等于 `target`）。
    #[must_use]
    pub fn position(&self) -> f64 {
        self.position
    }

    /// 当前指针速度（单位/秒）。
    #[must_use]
    pub fn velocity(&self) -> f64 {
        self.velocity
    }

    /// 当前目标读数。
    #[must_use]
    pub fn target(&self) -> f64 {
        self.target
    }

    /// 当前自然角频率 `ω`。
    #[must_use]
    pub fn omega(&self) -> f64 {
        self.omega
    }

    /// 当前阻尼比 `ζ`。
    #[must_use]
    pub fn zeta(&self) -> f64 {
        self.zeta
    }

    /// 是否已经稳定静止在目标值上。
    #[must_use]
    pub fn is_settled(&self) -> bool {
        self.settled
    }

    /// 用于数字读数显示的值：运动期间四舍五入跟随指针，静止后返回精确目标值。
    #[must_use]
    pub fn display_value(&self) -> f64 {
        if self.settled {
            self.target
        } else {
            self.position
        }
    }

    /// 将当前指针位置映射到 `[min, max]` 的归一化比例（允许轻微过冲，可选是否截断）。
    #[must_use]
    pub fn normalized_ratio(&self, min: f64, max: f64, clamp: bool) -> f64 {
        let span = max - min;
        if !span.is_finite() || span.abs() <= f64::EPSILON {
            return 0.0;
        }
        let ratio = (self.position - min) / span;
        if clamp { ratio.clamp(0.0, 1.0) } else { ratio }
    }

    #[inline]
    fn acceleration(&self, pos: f64, vel: f64) -> f64 {
        let w2 = self.omega * self.omega;
        w2 * (self.target - pos) - 2.0 * self.zeta * self.omega * vel
    }

    #[inline]
    fn rk4_substep(&mut self, h: f64) {
        let x0 = self.position;
        let v0 = self.velocity;

        let k1_x = v0;
        let k1_v = self.acceleration(x0, v0);

        let x1 = x0 + 0.5 * h * k1_x;
        let v1 = v0 + 0.5 * h * k1_v;
        let k2_x = v1;
        let k2_v = self.acceleration(x1, v1);

        let x2 = x0 + 0.5 * h * k2_x;
        let v2 = v0 + 0.5 * h * k2_v;
        let k3_x = v2;
        let k3_v = self.acceleration(x2, v2);

        let x3 = x0 + h * k3_x;
        let v3 = v0 + h * k3_v;
        let k4_x = v3;
        let k4_v = self.acceleration(x3, v3);

        self.position = x0 + (h / 6.0) * (k1_x + 2.0 * k2_x + 2.0 * k3_x + k4_x);
        self.velocity = v0 + (h / 6.0) * (k1_v + 2.0 * k2_v + 2.0 * k3_v + k4_v);
    }

    #[inline]
    fn check_settled(&self) -> bool {
        let pos_err = self.position - self.target;
        let vel_scaled = self.velocity / self.omega;
        let envelope_radius = pos_err.hypot(vel_scaled);
        let threshold =
            (self.reference_span * SETTLE_RELATIVE_TOLERANCE).max(SETTLE_ABSOLUTE_TOLERANCE);
        envelope_radius <= threshold
    }
}

#[inline]
fn sanitize_finite(value: f64, fallback: f64) -> f64 {
    if value.is_finite() { value } else { fallback }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overshoot_is_within_9_to_10_percent_and_matches_analytical() {
        let mut spring = VernierSpring::new(0.0);
        let theoretical = spring.theoretical_overshoot_ratio();
        assert!(
            (theoretical - 0.09478).abs() < 1e-4,
            "expected ~9.48% theoretical overshoot, got {theoretical}"
        );

        spring.set_target(100.0, false);
        let mut peak = 0.0_f64;
        for _ in 0..240 {
            spring.step(1.0 / 240.0, false);
            if spring.position() > peak {
                peak = spring.position();
            }
        }
        let overshoot_pct = (peak - 100.0) / 100.0;
        assert!(
            (0.090..=0.100).contains(&overshoot_pct),
            "overshoot {overshoot_pct:.4} outside 9.0%-10.0% band (peak={peak:.4})"
        );
        assert!(
            (overshoot_pct - theoretical).abs() < 5e-4,
            "simulated overshoot {overshoot_pct:.5} diverged from theoretical {theoretical:.5}"
        );
    }

    #[test]
    fn spec_example_142_to_98_dips_to_94_and_settles_within_0_60s() {
        let mut spring = VernierSpring::new(142.0);
        spring.set_target(98.0, false);

        let mut min_val = 142.0_f64;
        let mut settle_time = None;
        let dt = 1.0 / 120.0;
        for step_idx in 1..=120 {
            spring.step(dt, false);
            min_val = min_val.min(spring.position());
            if settle_time.is_none() && spring.is_settled() {
                settle_time = Some(f64::from(step_idx) * dt);
            }
        }

        // 规格示例：“从 142 切到 98 时，指针先到 94，再停在 98，约 0.55 秒内静止。”
        assert!(
            (min_val.round() - 94.0).abs() < f64::EPSILON,
            "expected dip around 94, got {min_val:.3}"
        );
        let t = settle_time.expect("spring must settle within 1.0s");
        assert!(
            (0.45..=0.60).contains(&t),
            "expected settle time ~0.55s (<= 0.60s), got {t:.4}s"
        );
        assert_eq!(spring.position(), 98.0);
        assert_eq!(spring.velocity(), 0.0);
        assert_eq!(spring.display_value(), 98.0);
    }

    #[test]
    fn settled_within_0_60s_for_coarse_and_fine_frame_deltas() {
        for &frame_dt in &[1.0_f64 / 30.0, 1.0 / 60.0, 1.0 / 120.0, 0.1] {
            let mut spring = VernierSpring::new(0.0);
            spring.set_target(100.0, false);
            let mut elapsed = 0.0;
            while elapsed < 0.60 - 1e-9 {
                let step = frame_dt.min(0.60 - elapsed);
                spring.step(step, false);
                elapsed += step;
            }
            assert!(
                spring.is_settled(),
                "spring should be settled by 0.60s for dt={frame_dt}, pos={}, vel={}",
                spring.position(),
                spring.velocity()
            );
            assert_eq!(spring.position(), 100.0);
        }
    }

    #[test]
    fn mid_flight_retarget_preserves_position_and_velocity_continuity() {
        let mut spring = VernierSpring::new(0.0);
        spring.set_target(100.0, false);

        // 推进 0.12s，此时指针正在高速上升。
        for _ in 0..12 {
            spring.step(0.01, false);
        }
        let pos_before = spring.position();
        let vel_before = spring.velocity();
        assert!(pos_before > 10.0 && pos_before < 90.0);
        assert!(vel_before > 50.0);

        // 途中反向切目标：位置与速度必须严格连续，零跳变。
        spring.set_target(25.0, false);
        assert_eq!(spring.position(), pos_before);
        assert_eq!(spring.velocity(), vel_before);
        assert!(!spring.is_settled());

        // 推进极小步长验证微分连续性（位置变化 ≈ v * dt）。
        let tiny_dt = 1.0 / 1000.0;
        spring.step(tiny_dt, false);
        let pos_after = spring.position();
        let vel_after = spring.velocity();
        let expected_dx = vel_before * tiny_dt;
        assert!(
            ((pos_after - pos_before) - expected_dx).abs() < 0.05,
            "position jumped across retarget: before={pos_before}, after={pos_after}, expected_dx={expected_dx}"
        );
        // 目标在下方，加速度为负，速度应平滑下降而非瞬间翻转。
        assert!(vel_after < vel_before && vel_after > 0.0);

        // 最终收敛到新目标 25.0。
        for _ in 0..100 {
            spring.step(0.01, false);
        }
        assert!(spring.is_settled());
        assert_eq!(spring.position(), 25.0);
    }

    #[test]
    fn reduced_motion_snaps_immediately() {
        let mut spring = VernierSpring::new(10.0);
        spring.set_target(180.0, true);
        assert!(spring.is_settled());
        assert_eq!(spring.position(), 180.0);
        assert_eq!(spring.velocity(), 0.0);

        // 正常运动中途开启 reduced_motion，下一次 step 立即吸附。
        spring.set_target(40.0, false);
        spring.step(0.05, false);
        assert!(!spring.is_settled());
        spring.step(0.016, true);
        assert!(spring.is_settled());
        assert_eq!(spring.position(), 40.0);
        assert_eq!(spring.velocity(), 0.0);
    }
}
