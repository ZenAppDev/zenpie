//! 三维倾角三环、6 桶合批精密刻度、环 II 粒子带、西侧子午弧、纪元对齐线与导管曲线绘制。

use std::f64::consts::TAU;

use gpui_kit::{Hsla, PathBuilder, Pixels, Point, Window, fill, px};

use crate::orrery::{
    CubicBezier2D, HitTarget, NodeStatus, ProjectedAgent, RingId, RingSnapshot, Vec2, ring_point_3d,
};
use crate::tokens::ThemeMode;

use super::PaintCtx;
use super::format::{light_weight_boost, smoothstep_f64, square_bounds_centered, to_window_pt};

/// 环弧几何分段数量（180 段平滑三维椭圆弧 + 连续景深透明度）。
const RING_ARC_SEGMENTS: usize = 180;

/// 单半球环弧透明度分级桶数（8 档平滑渐变，大幅降低 GPU 路径提交次数）。
const RING_DEPTH_BUCKETS: usize = 8;

/// 环刻度合批桶数（单半球最多 6 档，双半球合计 ≤ 12 次 `paint_path`，替代 ~121 次逐条提交）。
const TICK_DEPTH_BUCKETS: usize = 6;

/// 按前后深度（`front_half == false` 为核心后方，`true` 为核心前方）绘制三维倾角三环、6 桶合批精密刻度与精简粒子带。
///
/// 返回本半球绘制的粒子 quad 数量（供稳态原语预算校验）。
pub(super) fn paint_rings_half(ctx: &PaintCtx<'_>, front_half: bool, window: &mut Window) -> usize {
    let origin = ctx.bounds.origin;
    let frame = ctx.frame;
    let colors = &ctx.tokens.colors;
    let fade_ops = (1.0 - 0.68 * frame.morph_m) as f32;
    let light_k = light_weight_boost(ctx.mode);
    let tick_ops = (1.0 - frame.morph_m).clamp(0.0, 1.0) as f32;
    let mut emitted_quads = 0usize;

    // 6 档刻度合批桶（单半球最多 6 次 paint_path，双半球合计 ≤ 12 次，替代 ~121 次逐条提交）：
    // 0..=2: minor (0.7px) 低/中/高景深；3..=4: major (1.0px) 低/高景深；5: epoch (1.2px)
    const TICK_STROKE_WIDTHS: [f32; TICK_DEPTH_BUCKETS] = [0.7, 0.7, 0.7, 1.0, 1.0, 1.2];
    let mut tick_buckets: [(PathBuilder, usize, f32, f32); TICK_DEPTH_BUCKETS] =
        std::array::from_fn(|ix| (PathBuilder::stroke(px(TICK_STROKE_WIDTHS[ix])), 0, 0.0, 0.0));

    for ring in &frame.rings {
        if ring.draw_progress <= 1e-3 {
            continue;
        }
        if ring.has_stroke {
            paint_stroked_ring_half(ctx, ring, front_half, fade_ops, light_k, window);
        } else {
            emitted_quads += paint_ring_ii_particles_half(ctx, ring, front_half, light_k, window);
        }

        // 精密表盘刻度与纪元刻度（操作态随 1 - m 平滑淡出）
        if tick_ops <= 0.01 {
            continue;
        }
        let max_angle = ring.draw_progress * TAU;
        let epoch_conj_boost: f32 = frame
            .alignments
            .iter()
            .filter(|a| a.inner == ring.id || a.outer == ring.id)
            .map(|a| a.intensity as f32)
            .fold(0.0_f32, f32::max);

        for tick in &ring.ticks {
            if (tick.depth >= 0.0) != front_half {
                continue;
            }
            if ring.has_stroke {
                let rel_angle = (tick.longitude_rad - ring.epoch_longitude_rad).rem_euclid(TAU);
                if rel_angle > max_angle + 1e-4 {
                    continue;
                }
            }
            let facing = tick.depth.max(0.0) as f32;
            let alpha = if !ring.has_stroke {
                // II 环纪元短标
                let base = if tick.depth >= 0.0 { 0.36 } else { 0.14 };
                (base * light_k + epoch_conj_boost * 0.5) * tick_ops
            } else {
                let depth_base = if tick.depth >= 0.0 {
                    0.16 + 0.34 * facing
                } else {
                    0.07
                };
                let tier = if tick.is_epoch {
                    1.7
                } else if tick.is_major {
                    1.25
                } else {
                    0.8
                };
                let conj_add = if tick.is_epoch {
                    epoch_conj_boost * 0.5
                } else {
                    0.0
                };
                (depth_base * tier * fade_ops * light_k + conj_add) * tick_ops
            };
            let alpha = alpha.clamp(0.0, 0.95);
            if alpha < 0.01 {
                continue;
            }

            let bucket_ix = if tick.is_epoch {
                5
            } else if tick.is_major {
                if front_half && facing >= 0.50 { 4 } else { 3 }
            } else if !front_half || facing < 0.35 {
                0
            } else if facing < 0.70 {
                1
            } else {
                2
            };

            let (builder, count, alpha_sum, alpha_max) = &mut tick_buckets[bucket_ix];
            builder.move_to(to_window_pt(origin, tick.inner_point));
            builder.line_to(to_window_pt(origin, tick.outer_point));
            *count += 1;
            *alpha_sum += alpha;
            *alpha_max = alpha_max.max(alpha);
        }
    }

    for (ix, (builder, count, alpha_sum, alpha_max)) in tick_buckets.into_iter().enumerate() {
        if count == 0 {
            continue;
        }
        let bucket_alpha = if ix == 5 {
            alpha_max
        } else {
            alpha_sum / (count as f32)
        };
        if bucket_alpha >= 0.01
            && let Ok(path) = builder.build()
        {
            window.paint_path(path, colors.ink.alpha(bucket_alpha.clamp(0.0, 0.95)));
        }
    }
    emitted_quads
}

fn paint_stroked_ring_half(
    ctx: &PaintCtx<'_>,
    ring: &RingSnapshot,
    front_half: bool,
    fade_ops: f32,
    light_k: f32,
    window: &mut Window,
) {
    let origin = ctx.bounds.origin;
    let frame = ctx.frame;
    let ink = ctx.tokens.colors.ink;
    let total_steps = ((RING_ARC_SEGMENTS as f64) * ring.draw_progress)
        .ceil()
        .max(1.0) as usize;
    let d_theta = (ring.draw_progress * TAU) / (total_steps as f64);
    let is_ring_i = ring.id == RingId::RingI;
    let stroke_w = if is_ring_i { px(1.1) } else { px(0.85) };

    // 18 档平滑深度桶：兼具 180 段真 3D 倾角光滑度、连续景深渐变（无 3 档硬跳变）与高效 GPU 合批
    let mut buckets: Vec<(PathBuilder, bool, f32)> = (0..RING_DEPTH_BUCKETS)
        .map(|b| {
            let frac = (b as f32 + 0.5) / (RING_DEPTH_BUCKETS as f32);
            let alpha = if front_half {
                let al = if is_ring_i {
                    0.20 + 0.34 * frac
                } else {
                    0.12 + 0.22 * frac
                };
                al * fade_ops * light_k
            } else {
                // frac = 0 对应 z = -1（最远），frac = 1 对应 z = 0（侧面）
                let z = frac - 1.0;
                let al = (if is_ring_i { 0.10 } else { 0.06 }) * (1.0 + z * 0.5);
                al * fade_ops * light_k
            };
            (PathBuilder::stroke(stroke_w), false, alpha.clamp(0.0, 0.92))
        })
        .collect();

    let (mut prev_pt, mut prev_depth, _) = ring_point_3d(
        frame.center,
        ring.radius,
        ring.inclination_deg,
        ring.epoch_longitude_rad,
        frame.ez,
        frame.tk,
    );

    for i in 1..=total_steps {
        let a1 = ring.epoch_longitude_rad + (i as f64) * d_theta;
        let (next_pt, next_depth, _) = ring_point_3d(
            frame.center,
            ring.radius,
            ring.inclination_deg,
            a1,
            frame.ez,
            frame.tk,
        );
        let mid_depth = 0.5 * (prev_depth + next_depth);
        if (mid_depth >= 0.0) == front_half {
            let norm = if front_half {
                mid_depth.clamp(0.0, 1.0)
            } else {
                (mid_depth + 1.0).clamp(0.0, 1.0)
            };
            let bucket_ix =
                ((norm * (RING_DEPTH_BUCKETS as f64)).floor() as usize).min(RING_DEPTH_BUCKETS - 1);
            let (builder, used, _) = &mut buckets[bucket_ix];
            builder.move_to(to_window_pt(origin, prev_pt));
            builder.line_to(to_window_pt(origin, next_pt));
            *used = true;
        }
        prev_pt = next_pt;
        prev_depth = next_depth;
    }

    for (builder, used, alpha) in buckets {
        if used
            && alpha >= 0.006
            && let Ok(path) = builder.build()
        {
            window.paint_path(path, ink.alpha(alpha));
        }
    }
}

fn paint_ring_ii_particles_half(
    ctx: &PaintCtx<'_>,
    ring: &RingSnapshot,
    front_half: bool,
    light_k: f32,
    window: &mut Window,
) -> usize {
    let origin = ctx.bounds.origin;
    let frame = ctx.frame;
    let ink = ctx.tokens.colors.ink;
    let max_x = f64::from(ctx.bounds.size.width) + 2.0;
    let max_y = f64::from(ctx.bounds.size.height) + 2.0;
    let min_x = frame.plate_x.max(-2.0);
    let belt_fade = ((1.0 - 0.7 * frame.morph_m) * ring.draw_progress) as f32;
    if belt_fade <= 0.01 {
        return 0;
    }
    let mut emitted = 0usize;
    for particle in &ring.particles {
        if (particle.depth >= 0.0) != front_half {
            continue;
        }
        if particle.position.x < min_x
            || particle.position.x > max_x
            || particle.position.y < -2.0
            || particle.position.y > max_y
        {
            continue;
        }
        let facing = particle.depth as f32;
        let al = if particle.depth >= 0.0 {
            0.15 + 0.28 * facing
        } else {
            // 后半球按二次景深平滑衰减并跳过不可见微粒（alpha < 0.03），保持前景粒子带锐利且稳态总 quad 远低于 900
            let back = (1.0 + facing).clamp(0.0, 1.0);
            0.045 * back * back
        };
        let alpha = (al * belt_fade * light_k).clamp(0.0, 0.85);
        if alpha < 0.03 {
            continue;
        }
        let rect = square_bounds_centered(origin, particle.position, particle.size.as_px());
        window.paint_quad(fill(rect, ink.alpha(alpha)));
        emitted += 1;
    }
    emitted
}

/// 绘制西侧子午弧（锚定西侧 Agent 节点，操作态随 1 - m 平滑淡出）。
pub(super) fn paint_west_meridian(ctx: &PaintCtx<'_>, window: &mut Window) {
    let frame = ctx.frame;
    if frame.west_meridian.len() < 2 {
        return;
    }
    let startup_fade = smoothstep_f64(0.12, 0.68, frame.startup_progress);
    let alpha =
        (0.13 * startup_fade * (1.0 - frame.morph_m) * f64::from(light_weight_boost(ctx.mode)))
            as f32;
    if alpha < 0.005 {
        return;
    }
    let mut builder = PathBuilder::stroke(px(0.8));
    for (idx, pt) in frame.west_meridian.iter().enumerate() {
        let p = to_window_pt(ctx.bounds.origin, *pt);
        if idx == 0 {
            builder.move_to(p);
        } else {
            builder.line_to(p);
        }
    }
    if let Ok(path) = builder.build() {
        window.paint_path(path, ctx.tokens.colors.ink.alpha(alpha.clamp(0.0, 0.45)));
    }
}

/// 纪元刻度经度差 ≤ 3° 时沿该经线绘制 4 档合批柔隐核心对齐线（展开态可见，最多 4 次 `paint_path`）。
pub(super) fn paint_alignments(ctx: &PaintCtx<'_>, window: &mut Window) {
    let frame = ctx.frame;
    if frame.alignments.is_empty() || frame.labels_opacity <= 0.01 || frame.morph_m >= 0.5 {
        return;
    }
    const ALIGN_ALPHA_BUCKETS: usize = 4;
    let origin = ctx.bounds.origin;
    let light_k = light_weight_boost(ctx.mode);
    let morph_fade = (1.0 - 2.0 * frame.morph_m).clamp(0.0, 1.0) as f32;
    let segments = 24usize;

    let mut buckets: [(PathBuilder, usize, f32); ALIGN_ALPHA_BUCKETS] =
        std::array::from_fn(|_| (PathBuilder::stroke(px(0.8)), 0, 0.0));

    for alignment in &frame.alignments {
        let a_inner = frame.ring_base_radius * alignment.inner.radius_ratio();
        let a_outer = frame.ring_base_radius * alignment.outer.radius_ratio();
        let a_end = a_outer + 12.0;
        let inc_inner = alignment.inner.inclination_deg();
        let inc_outer = alignment.outer.inclination_deg();

        let mut prev: Option<Vec2> = None;
        for n in 0..=segments {
            let frac = (n as f64) / (segments as f64);
            let a = 34.0 + (a_end - 34.0) * frac;
            let inc = if a <= a_inner {
                inc_inner
            } else {
                let u = ((a - a_inner) / (a_outer - a_inner).max(1.0)).clamp(0.0, 1.0);
                inc_inner + (inc_outer - inc_inner) * u
            };
            let (pt, _, _) = ring_point_3d(
                frame.center,
                a,
                inc,
                alignment.longitude_rad,
                frame.ez,
                frame.tk,
            );
            if let Some(p0) = prev {
                let fade_ends = ((n as f32) / 4.0)
                    .min(((segments - n) as f32) / 4.0)
                    .min(1.0);
                let alpha = (0.32
                    * alignment.intensity as f32
                    * fade_ends
                    * morph_fade
                    * frame.labels_opacity as f32
                    * light_k)
                    .clamp(0.0, 0.85);
                if alpha >= 0.008 {
                    let b_ix = ((fade_ends * (ALIGN_ALPHA_BUCKETS as f32)).floor() as usize)
                        .min(ALIGN_ALPHA_BUCKETS - 1);
                    let (builder, count, alpha_sum) = &mut buckets[b_ix];
                    builder.move_to(to_window_pt(origin, p0));
                    builder.line_to(to_window_pt(origin, pt));
                    *count += 1;
                    *alpha_sum += alpha;
                }
            }
            prev = Some(pt);
        }
    }

    for (builder, count, alpha_sum) in buckets {
        if count == 0 {
            continue;
        }
        let avg_alpha = (alpha_sum / (count as f32)).clamp(0.0, 0.85);
        if avg_alpha >= 0.008
            && let Ok(path) = builder.build()
        {
            window.paint_path(path, ctx.tokens.colors.ink.alpha(avg_alpha));
        }
    }
}

/// 导管视觉层级：悬停（优先）或选中 Agent → Core → 活跃 Pool 脊梁线（1.3px, 0.86 alpha `ink`）；其余隐退；冲突虚线 `err`。
pub(super) fn paint_conduits(ctx: &PaintCtx<'_>, hovered: Option<&HitTarget>, window: &mut Window) {
    let frame = ctx.frame;
    if frame.labels_opacity <= 0.01 {
        return;
    }
    let origin = ctx.bounds.origin;
    let colors = &ctx.tokens.colors;
    let intro = frame.labels_opacity as f32;
    let idle_alpha = match ctx.mode {
        ThemeMode::Dark => 0.13_f32,
        ThemeMode::Light => 0.15_f32,
    };

    let hovered_agent_id = match hovered {
        Some(HitTarget::Agent(id))
            if frame.agents.iter().any(|a| a.id == *id && a.opacity > 0.01) =>
        {
            Some(id.as_str())
        }
        _ => None,
    };
    let is_agent_focused = |agent: &ProjectedAgent| match hovered_agent_id {
        Some(hid) => agent.id == hid,
        None => agent.selected,
    };

    // 先画非聚焦 Agent 导管，再画聚焦 Agent 导管压顶，保证主脊梁清晰无遮挡
    for pass_focused in [false, true] {
        for agent in &frame.agents {
            let focused = is_agent_focused(agent);
            if focused != pass_focused || agent.opacity <= 0.01 {
                continue;
            }
            let vis = (agent.opacity as f32 * intro).clamp(0.0, 1.0);
            let (col, alpha, width, dash) = if focused {
                match agent.status {
                    NodeStatus::Err => (colors.err, 0.90, 1.3, Some((4.0, 3.0))),
                    NodeStatus::Warn => (colors.warn, 0.90, 1.3, None),
                    _ => (colors.ink, 0.86, 1.3, None),
                }
            } else {
                match agent.status {
                    NodeStatus::Err => (colors.err, 0.42, 0.9, Some((2.0, 3.0))),
                    NodeStatus::Warn => (colors.warn, 0.38, 0.9, None),
                    _ => (colors.ink, idle_alpha, 0.8, None),
                }
            };
            stroke_conduit_bezier(
                origin,
                agent.conduit_curve,
                px(width),
                col.alpha((alpha * vis).clamp(0.0, 0.95)),
                dash,
                window,
            );
        }
    }

    // 先画非活跃密钥池导管，再画活跃密钥池导管压顶
    for pass_active in [false, true] {
        for pool in &frame.pools {
            if pool.is_active != pass_active || pool.opacity <= 0.01 {
                continue;
            }
            let vis = (pool.opacity as f32 * intro).clamp(0.0, 1.0);
            let (col, alpha, width, dash) = if pool.is_active {
                match pool.status {
                    NodeStatus::Err => (colors.err, 0.90, 1.3, Some((4.0, 3.0))),
                    NodeStatus::Warn => (colors.warn, 0.90, 1.3, None),
                    _ => (colors.ink, 0.86, 1.3, None),
                }
            } else {
                match pool.status {
                    NodeStatus::Err => (colors.err, 0.42, 0.9, Some((2.0, 3.0))),
                    NodeStatus::Warn => (colors.warn, 0.38, 0.9, None),
                    _ => (colors.ink, idle_alpha, 0.8, None),
                }
            };
            stroke_conduit_bezier(
                origin,
                pool.conduit_curve,
                px(width),
                col.alpha((alpha * vis).clamp(0.0, 0.95)),
                dash,
                window,
            );
        }
    }
}

fn stroke_conduit_bezier(
    origin: Point<Pixels>,
    curve: CubicBezier2D,
    width: Pixels,
    color: Hsla,
    dash: Option<(f64, f64)>,
    window: &mut Window,
) {
    if let Some(dash_pattern) = dash {
        let samples = 48usize;
        let mut pts = Vec::with_capacity(samples + 1);
        for i in 0..=samples {
            pts.push(curve.eval((i as f64) / (samples as f64)));
        }
        stroke_dashed_polyline(origin, &pts, width, color, dash_pattern, window);
        return;
    }
    let mut builder = PathBuilder::stroke(width);
    builder.move_to(to_window_pt(origin, curve.p0));
    builder.cubic_bezier_to(
        to_window_pt(origin, curve.p3),
        to_window_pt(origin, curve.p1),
        to_window_pt(origin, curve.p2),
    );
    if let Ok(path) = builder.build() {
        window.paint_path(path, color);
    }
}

pub(super) fn stroke_dashed_polyline(
    origin: Point<Pixels>,
    pts: &[Vec2],
    width: Pixels,
    color: Hsla,
    dash: (f64, f64),
    window: &mut Window,
) {
    let (dash_len, gap_len) = dash;
    if pts.len() < 2 || dash_len <= 0.1 {
        return;
    }
    let period = dash_len + gap_len.max(0.1);
    let mut builder = PathBuilder::stroke(width);
    let mut has_segments = false;
    let mut accum = 0.0_f64;

    for pair in pts.windows(2) {
        let a = pair[0];
        let b = pair[1];
        let seg_len = a.distance(b);
        if seg_len < 1e-4 {
            continue;
        }
        let mut s = 0.0_f64;
        while s < seg_len {
            let phase = (accum + s) % period;
            let in_dash = phase < dash_len;
            let step = if in_dash {
                (dash_len - phase).min(seg_len - s)
            } else {
                (period - phase).min(seg_len - s)
            };
            if in_dash && step > 0.05 {
                let p0 = a.lerp(b, s / seg_len);
                let p1 = a.lerp(b, (s + step) / seg_len);
                builder.move_to(to_window_pt(origin, p0));
                builder.line_to(to_window_pt(origin, p1));
                has_segments = true;
            }
            s += step.max(0.05);
        }
        accum += seg_len;
    }

    if has_segments && let Ok(path) = builder.build() {
        window.paint_path(path, color);
    }
}
