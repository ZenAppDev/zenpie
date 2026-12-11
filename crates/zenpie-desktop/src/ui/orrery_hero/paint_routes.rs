//! ZenPie 4-Path 折面点云核心与在途连续请求路由（虚线转移螺线 + 12 档纤细彗尾 + 微星闪烁十字核）。

use gpui_kit::{App, FontWeight, Hsla, PathBuilder, TextAlign, Window, fill, px};

use crate::orrery::{RoutePhase, Vec2, snap_to_device_pixel};

use super::PaintCtx;
use super::format::{rgba_to_hsla, square_bounds_centered, status_color, to_window_pt};
use super::paint_rings::stroke_dashed_polyline;
use super::text::{CanvasTextStyle, ShapedTextCache, TextDraw, paint_text_with_halo};

/// 路由彗尾 12 档渐细合批桶数（描边 `1.80px -> 0.50px` + 平滑二次透明度衰减）。
pub(crate) const COMET_TAIL_BUCKETS: usize = 12;

/// 计算 12 档路由彗尾各桶的纤细描边宽度（尾部 `0.50px` 平滑递增至头部 `1.80px`，对齐 HTML 原型轻盈质感）。
#[inline]
pub(crate) fn comet_tail_bucket_width(bucket_ix: usize) -> f32 {
    let ix = bucket_ix.min(COMET_TAIL_BUCKETS - 1);
    let frac = (ix as f32) / ((COMET_TAIL_BUCKETS - 1) as f32);
    0.50 + (1.80 - 0.50) * frac.powf(1.15)
}

/// Layer 5: 绘制 ZenPie 4-Path 折面点云核心与 `:3625` 端口读数（无底座、无徽章、无外环）。
///
/// 返回绘制的核心点云 quad 数量（供稳态原语预算校验）。
pub(super) fn paint_core_point_cloud(
    ctx: &PaintCtx<'_>,
    text_cache: &mut ShapedTextCache,
    window: &mut Window,
    cx: &mut App,
) -> usize {
    let origin = ctx.bounds.origin;
    let frame = ctx.frame;
    let colors = &ctx.tokens.colors;
    let mut emitted = 0usize;
    for pt in &frame.core_points {
        if pt.alpha <= 0.03 {
            continue;
        }
        let color = if pt.illumination > 0.02 {
            let t = (pt.illumination * 1.2).clamp(0.0, 1.0) as f32;
            let accent = status_color(pt.tint, colors, rgba_to_hsla(ctx.palette.star));
            colors
                .ink
                .blend(accent.alpha(t))
                .alpha((pt.alpha as f32).clamp(0.0, 1.0))
        } else {
            colors.ink.alpha((pt.alpha as f32).clamp(0.0, 1.0))
        };
        let side = pt.render_size_px.max(0.65);
        let rect = square_bounds_centered(origin, pt.position, side);
        window.paint_quad(fill(rect, color));
        emitted += 1;
    }

    // `:3625` 端口读数：展开态位于核心下方居中，操作态位于核心右侧，均带 textHalo 擦除背衬
    if frame.labels_opacity > 0.02 {
        let la = frame.labels_opacity as f32;
        let port_expanded_a = ((1.0 - frame.morph_m) as f32 * 0.90 * la).clamp(0.0, 1.0);
        if port_expanded_a > 0.02 {
            let draw = TextDraw {
                pos: Vec2::new(frame.center.x, frame.center.y + 42.0 * frame.core_k - 7.0),
                text: ":3625",
                align: TextAlign::Center,
                style: CanvasTextStyle {
                    family: ctx.fonts.mono.clone(),
                    family_tag: 1,
                    font_size_px: ctx.tokens.typography.label.size_px,
                    weight: FontWeight::MEDIUM,
                    color: colors.ink_3.alpha(port_expanded_a),
                    max_width: 0.0,
                    scale_factor: ctx.scale_factor,
                },
            };
            paint_text_with_halo(ctx, text_cache, &draw, port_expanded_a, window, cx);
        }
        let port_ops_a = (frame.morph_m as f32 * la).clamp(0.0, 1.0);
        if port_ops_a > 0.02 {
            let draw = TextDraw {
                pos: Vec2::new(frame.center.x + 28.0, frame.center.y - 7.0),
                text: ":3625",
                align: TextAlign::Left,
                style: CanvasTextStyle {
                    family: ctx.fonts.mono.clone(),
                    family_tag: 1,
                    font_size_px: ctx.tokens.typography.label.size_px,
                    weight: FontWeight::MEDIUM,
                    color: colors.ink_2.alpha(port_ops_a),
                    max_width: 0.0,
                    scale_factor: ctx.scale_factor,
                },
            };
            paint_text_with_halo(ctx, text_cache, &draw, port_ops_a, window, cx);
        }
    }
    emitted
}

/// Layer 10: 绘制在途请求路由（虚线 `[1, 4]` 转移螺线 + 12 档纤细 420ms 彗尾 + 微星闪烁十字核，零径向光斑）。
pub(super) fn paint_routes(ctx: &PaintCtx<'_>, window: &mut Window) {
    let routes = &ctx.frame.routes;
    if routes.is_empty() {
        return;
    }

    let origin = ctx.bounds.origin;
    let colors = &ctx.tokens.colors;
    let is_dark = ctx.mode.is_dark();

    for route in routes {
        let route_color = status_color(route.status, colors, colors.live);

        // 1. 飞向工具星点时绘制虚线 [1, 4] 三维等角转移螺线
        if route.spiral_opacity > 0.01 && route.spiral_path.len() >= 2 {
            let k = route.spiral_opacity as f32;
            let mut front_seg = Vec::new();
            let mut back_seg = Vec::new();
            for pair in route.spiral_path.windows(2) {
                let (a, _) = pair[0];
                let (b, is_front) = pair[1];
                if is_front {
                    if !back_seg.is_empty() {
                        stroke_dashed_polyline(
                            origin,
                            &back_seg,
                            px(1.0),
                            route_color.alpha(0.25 * k),
                            (1.0, 4.0),
                            window,
                        );
                        back_seg.clear();
                    }
                    if front_seg.is_empty() {
                        front_seg.push(a);
                    }
                    front_seg.push(b);
                } else {
                    if !front_seg.is_empty() {
                        stroke_dashed_polyline(
                            origin,
                            &front_seg,
                            px(1.0),
                            route_color.alpha(0.55 * k),
                            (1.0, 4.0),
                            window,
                        );
                        front_seg.clear();
                    }
                    if back_seg.is_empty() {
                        back_seg.push(a);
                    }
                    back_seg.push(b);
                }
            }
            if front_seg.len() >= 2 {
                stroke_dashed_polyline(
                    origin,
                    &front_seg,
                    px(1.0),
                    route_color.alpha(0.55 * k),
                    (1.0, 4.0),
                    window,
                );
            }
            if back_seg.len() >= 2 {
                stroke_dashed_polyline(
                    origin,
                    &back_seg,
                    px(1.0),
                    route_color.alpha(0.25 * k),
                    (1.0, 4.0),
                    window,
                );
            }
        }

        // 2. 22 段 420ms 彗尾（12 档纤细平滑渐细合批：`1.80px -> 0.50px` 描边 + 二次衰减）
        if route.trail.len() >= 2 {
            let mut tail_buckets: [(PathBuilder, usize, f32); COMET_TAIL_BUCKETS] =
                std::array::from_fn(|ix| {
                    (PathBuilder::stroke(px(comet_tail_bucket_width(ix))), 0, 0.0)
                });

            let seg_count = route.trail.len() - 1;
            for ix in 0..seg_count {
                let v0 = route.trail_vis.get(ix).copied().unwrap_or(1.0);
                let v1 = route.trail_vis.get(ix + 1).copied().unwrap_or(1.0);
                let vis = v0.min(v1) as f32;
                if vis <= 0.01 {
                    continue;
                }
                let p0 = route.trail[ix];
                let p1 = route.trail[ix + 1];
                if p0.distance(p1) < 0.15 {
                    continue;
                }
                let r = 1.0 - (ix as f32) / (seg_count as f32);
                let seg_alpha = (r * r * 0.76 * vis).clamp(0.02, 0.80);
                let b_ix = ((r * (COMET_TAIL_BUCKETS as f32)).floor() as usize)
                    .min(COMET_TAIL_BUCKETS - 1);
                let (builder, count, alpha_sum) = &mut tail_buckets[b_ix];
                builder.move_to(to_window_pt(origin, p0));
                builder.line_to(to_window_pt(origin, p1));
                *count += 1;
                *alpha_sum += seg_alpha;
            }

            for (builder, count, alpha_sum) in tail_buckets {
                if count == 0 {
                    continue;
                }
                let avg_alpha = (alpha_sum / (count as f32)).clamp(0.02, 0.80);
                if let Ok(path) = builder.build() {
                    window.paint_path(path, route_color.alpha(avg_alpha));
                }
            }
        }

        // 3. 微星闪烁核（对齐 HTML 原型无径向光斑原则：纤细十字微芒 + 3.5px 柔芯 + 2px 锐利星核；穿越核心内部时隐藏）
        if !route.head_inside_core {
            let is_back_spiral = route.phase == RoutePhase::SpiralToTool && !route.head_front;
            let dim = if is_back_spiral { 0.55_f32 } else { 1.0_f32 };
            let twinkle = if ctx.reduced_motion {
                1.0_f32
            } else {
                0.76 + 0.24 * ((ctx.orbit_time_secs * 11.0 + (route.id as f64) * 1.7).sin() as f32)
            };
            let snapped = Vec2::new(
                snap_to_device_pixel(route.head_position.x, ctx.scale_factor),
                snap_to_device_pixel(route.head_position.y, ctx.scale_factor),
            );

            // 细锐 4 向十字星芒（随 twinkle 轻微呼吸，像移动中的微星而非大号绿灯）
            let arm = 3.2 + 1.6 * f64::from(twinkle);
            let mut sparkle = PathBuilder::stroke(px(0.75));
            sparkle.move_to(to_window_pt(origin, Vec2::new(snapped.x - arm, snapped.y)));
            sparkle.line_to(to_window_pt(origin, Vec2::new(snapped.x + arm, snapped.y)));
            sparkle.move_to(to_window_pt(origin, Vec2::new(snapped.x, snapped.y - arm)));
            sparkle.line_to(to_window_pt(origin, Vec2::new(snapped.x, snapped.y + arm)));
            if let Ok(path) = sparkle.build() {
                window.paint_path(
                    path,
                    route_color.alpha((0.48 * twinkle * dim).clamp(0.0, 0.85)),
                );
            }

            let outer_rect = square_bounds_centered(origin, snapped, 3.5);
            window.paint_quad(fill(
                outer_rect,
                route_color.alpha((0.34 * twinkle * dim).clamp(0.0, 0.70)),
            ));
            let nucleus_col = if is_dark {
                Hsla::white().alpha((0.95 * dim).clamp(0.0, 1.0))
            } else {
                colors.ink.alpha((0.92 * dim).clamp(0.0, 1.0))
            };
            let nucleus_rect = square_bounds_centered(origin, snapped, 2.0);
            window.paint_quad(fill(nucleus_rect, nucleus_col));
        }
    }
}
