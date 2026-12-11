//! 天体仪节点层渲染：II / III 环工具星点、I 环相位宝石密钥池（含微卫星）与西侧子午弧 Agent 像素节点。

use std::f64::consts::{FRAC_1_SQRT_2, PI};

use gpui_kit::{
    App, BorderStyle, FontWeight, Hsla, PathBuilder, Pixels, Point, TextAlign, Window, fill,
    outline, point, px,
};

use crate::orrery::{
    HitTarget, NodeStatus, OPERATIONAL_SLAB_WIDTH_PX, ProjectedKeySatellite, ProjectedTool, RingId,
    Vec2, snap_to_device_pixel,
};

use super::format::{
    build_filled_ellipse, light_weight_boost, rgba_to_hsla, sample_backdrop_color,
    square_bounds_centered, to_window_pt,
};
use super::text::{
    CanvasTextStyle, ShapedTextCache, TextDraw, measure_cached_text_width, paint_text_with_halo,
};
use super::{OrreryCallRecord, PaintCtx};

type LabelRect = (f64, f64, f64, f64);

struct ToolLabelPlacement {
    on_right: bool,
    text_x: f64,
    max_w: f64,
    bounds_rect: LabelRect,
}

/// 3D 相位宝石球体绘制参数束。
struct PhaseSphereSpec {
    center: Point<Pixels>,
    radius: f64,
    light_dir: Vec2,
    cos_phase: f64,
    color: Hsla,
    lit_alpha: f32,
}

/// 轻量轴对齐矩形碰撞检测，避免外环活跃工具标签与相邻节点或 HUD 重叠。
#[inline]
fn rects_overlap(a: LabelRect, b: LabelRect) -> bool {
    a.0 < b.2 && a.2 > b.0 && a.1 < b.3 && a.3 > b.1
}

/// 选出展开态上最多一个“静默高亮/最近活跃”的外环工具，返回 `(tool_id, is_recent_call)`。
fn pick_featured_tool_id<'a>(
    tools: &'a [ProjectedTool],
    recent_calls: &[OrreryCallRecord],
) -> Option<(&'a str, bool)> {
    // 1. 优先匹配最近调用日志中的真实工具调用（例如 `context7`，与 hero-light.png 对齐）
    for rec in recent_calls {
        if !rec.is_tool {
            continue;
        }
        let target = rec.pool_label.as_ref();
        if let Some(tool) = tools.iter().find(|t| {
            t.opacity > 0.25
                && (t.id.eq_ignore_ascii_case(target) || t.label.eq_ignore_ascii_case(target))
        }) {
            return Some((tool.id.as_str(), true));
        }
    }

    // 2. 否则挑选一个最醒目的 Ring III 外环工具（优先前半球，回退到 Ring II）
    tools
        .iter()
        .filter(|t| t.opacity > 0.25 && t.ring == RingId::RingIII)
        .max_by(|a, b| a.depth.total_cmp(&b.depth))
        .or_else(|| {
            tools
                .iter()
                .filter(|t| t.opacity > 0.25)
                .max_by(|a, b| a.depth.total_cmp(&b.depth))
        })
        .map(|t| (t.id.as_str(), false))
}

/// Layer 7: 绘制 II / III 环黄金角工具星点、细锐渐细衍射星芒（零径向光斑）与防重叠字形轮廓名称标签。
pub(super) fn paint_tools(
    ctx: &PaintCtx<'_>,
    hovered: Option<&HitTarget>,
    recent_calls: &[OrreryCallRecord],
    text_cache: &mut ShapedTextCache,
    window: &mut Window,
    cx: &mut App,
) {
    let frame = ctx.frame;
    let tools = &frame.tools;
    let fade = ((1.0 - frame.morph_m).powi(2) * frame.labels_opacity) as f32;
    if fade < 0.02 {
        return;
    }
    let origin = ctx.bounds.origin;
    let viewport_width = f64::from(ctx.bounds.size.width).max(320.0);
    let hero_h = f64::from(ctx.bounds.size.height).max(86.0);
    let star_color = rgba_to_hsla(ctx.palette.star);
    let light_k = light_weight_boost(ctx.mode);

    let featured = if frame.morph_m < 0.5 {
        pick_featured_tool_id(tools, recent_calls)
    } else {
        None
    };

    // 预登记核心、HUD、Agent 与密钥池标签占据区，确保外环工具标签不压字
    let mut occupied: Vec<LabelRect> =
        Vec::with_capacity(frame.agents.len() + frame.pools.len() + 6);
    // 左上 TPS HUD + 左下调用日志
    occupied.push((0.0, 0.0, 212.0, 140.0));
    occupied.push((0.0, (hero_h - 92.0).max(0.0), 324.0, hero_h));
    // 核心点云及 `:3625` 端口读数
    occupied.push((
        frame.center.x - 44.0,
        frame.center.y - 36.0,
        frame.center.x + 44.0,
        frame.center.y + 52.0,
    ));
    for p in &frame.pools {
        if p.opacity > 0.1 {
            occupied.push((
                p.position.x - 10.0,
                p.position.y - 12.0,
                p.position.x + 144.0,
                p.position.y + 12.0,
            ));
        }
    }
    for a in &frame.agents {
        if a.opacity > 0.1 {
            occupied.push((
                a.position.x - 124.0,
                a.position.y - 12.0,
                a.position.x + 10.0,
                a.position.y + 12.0,
            ));
        }
    }

    for (tool_ix, tool) in tools.iter().enumerate() {
        if tool.opacity <= 0.01 {
            continue;
        }
        let is_hovered = matches!(hovered, Some(HitTarget::Tool(id)) if id == &tool.id);
        let (is_featured, is_recent_call) = match featured {
            Some((fid, recent)) if fid == tool.id => (true, recent),
            _ => (false, false),
        };
        let op = tool.opacity as f32;
        let facing = tool.depth as f32;
        let base_a = if tool.depth >= 0.0 {
            0.38 + 0.28 * facing
        } else {
            0.18
        };
        // 极克制的夜空微星闪烁（独立相位 ±12%，开启减少动态效果时恒定 1.0）
        let star_twinkle = if ctx.reduced_motion {
            1.0_f32
        } else {
            0.88 + 0.12 * ((ctx.orbit_time_secs * 2.6 + (tool_ix as f64) * 2.399_963).sin() as f32)
        };
        let rest_color = if is_hovered {
            ctx.tokens.colors.ink.alpha((op * fade).clamp(0.0, 1.0))
        } else if is_featured && is_recent_call {
            star_color.alpha((0.76 * star_twinkle * fade * op).clamp(0.0, 1.0))
        } else {
            ctx.tokens
                .colors
                .ink
                .alpha((base_a * star_twinkle * fade * op * light_k).clamp(0.04, 0.85))
        };
        let dot_side = 2.0;
        let dot_rect = square_bounds_centered(origin, tool.position, dot_side);
        window.paint_quad(fill(dot_rect, rest_color));

        // 若为最近调用的活跃工具且星芒已收束，保留克制的细十字微星点（对齐 hero-light.png `+ context7`）
        if is_featured && is_recent_call && tool.starburst_intensity <= 0.01 {
            let c = tool.position;
            let arm = 2.5 + 0.4 * f64::from(star_twinkle);
            let mut cross = PathBuilder::stroke(px(0.75));
            cross.move_to(to_window_pt(origin, Vec2::new(c.x - arm, c.y)));
            cross.line_to(to_window_pt(origin, Vec2::new(c.x + arm, c.y)));
            cross.move_to(to_window_pt(origin, Vec2::new(c.x, c.y - arm)));
            cross.line_to(to_window_pt(origin, Vec2::new(c.x, c.y + arm)));
            if let Ok(path) = cross.build() {
                window.paint_path(
                    path,
                    star_color.alpha((0.52 * star_twinkle * fade * op).clamp(0.0, 0.80)),
                );
            }
        }

        // 调用星芒：1:1 对齐 HTML 原型 `drawStars`（零径向光斑，仅 4 向渐细衍射十字芒线 + 45° 短斜芒 + 2.5px 中心星核）
        if tool.starburst_intensity > 0.01 {
            let bloom = tool.starburst_intensity as f32;
            let ray_len = 15.0 * f64::from(bloom) + 3.0;
            let c = tool.position;
            let taper_steps = 5usize;

            for seg in 0..taper_steps {
                let t0 = (seg as f64) / (taper_steps as f64);
                let t1 = ((seg + 1) as f64) / (taper_steps as f64);
                let mid = 0.5 * (t0 + t1);
                let seg_alpha = (0.95 * bloom * (1.0 - mid as f32).powf(1.5) * op).clamp(0.0, 1.0);
                let seg_w = (1.0 - 0.65 * mid as f32).max(0.35);
                if seg_alpha < 0.01 {
                    continue;
                }
                let mut b = PathBuilder::stroke(px(seg_w));
                for (ux, uy) in [(1.0_f64, 0.0_f64), (-1.0, 0.0), (0.0, 1.0), (0.0, -1.0)] {
                    b.move_to(to_window_pt(
                        origin,
                        Vec2::new(c.x + ux * ray_len * t0, c.y + uy * ray_len * t0),
                    ));
                    b.line_to(to_window_pt(
                        origin,
                        Vec2::new(c.x + ux * ray_len * t1, c.y + uy * ray_len * t1),
                    ));
                }
                if let Ok(path) = b.build() {
                    window.paint_path(path, star_color.alpha(seg_alpha));
                }
            }

            let diag_len = ray_len * 0.32;
            let mut diag = PathBuilder::stroke(px(0.7));
            for (dx, dy) in [
                (FRAC_1_SQRT_2, FRAC_1_SQRT_2),
                (-FRAC_1_SQRT_2, FRAC_1_SQRT_2),
                (FRAC_1_SQRT_2, -FRAC_1_SQRT_2),
                (-FRAC_1_SQRT_2, -FRAC_1_SQRT_2),
            ] {
                diag.move_to(to_window_pt(origin, c));
                diag.line_to(to_window_pt(
                    origin,
                    Vec2::new(c.x + dx * diag_len, c.y + dy * diag_len),
                ));
            }
            if let Ok(path) = diag.build() {
                window.paint_path(path, star_color.alpha((0.50 * bloom * op).clamp(0.0, 0.85)));
            }

            let core_rect = square_bounds_centered(origin, c, 2.5);
            window.paint_quad(fill(
                core_rect,
                star_color.alpha((bloom + 0.2).min(1.0) * op),
            ));
        }

        // 展开态下展示悬停、星芒绽放或最活跃外环工具的 textHalo 名称（碰撞避让相邻标签）
        let show_label =
            (is_hovered || tool.starburst_intensity > 0.20 || is_featured) && frame.morph_m < 0.5;
        if show_label {
            let text_alpha = if is_hovered {
                (op * fade).clamp(0.0, 1.0)
            } else if tool.starburst_intensity > 0.20 {
                (tool.starburst_intensity as f32 * op * fade).clamp(0.0, 1.0)
            } else if is_recent_call {
                (0.84 * op * fade).clamp(0.0, 1.0)
            } else {
                (0.68 * op * fade).clamp(0.0, 1.0)
            };
            let label_color = if tool.starburst_intensity > 0.20 || is_recent_call {
                ctx.tokens.colors.live_fg.alpha(text_alpha)
            } else if is_hovered {
                ctx.tokens.colors.ink.alpha(text_alpha)
            } else {
                ctx.tokens.colors.ink_3.alpha(text_alpha)
            };

            let default_right = tool.position.x >= frame.center.x;
            let text_y = tool.position.y - 7.0;
            let measure_style = CanvasTextStyle {
                family: ctx.fonts.mono.clone(),
                family_tag: 1,
                font_size_px: ctx.tokens.typography.label.size_px,
                weight: FontWeight::MEDIUM,
                color: label_color,
                max_width: 140.0,
                scale_factor: ctx.scale_factor,
            };
            let est_w = measure_cached_text_width(text_cache, &tool.label, &measure_style, window);

            let candidate_sides = [default_right, !default_right];
            let mut chosen: Option<ToolLabelPlacement> = None;
            for on_right in candidate_sides {
                let text_x = tool.position.x + if on_right { 12.0 } else { -12.0 };
                let max_w = if on_right {
                    (viewport_width - 24.0 - text_x).min(140.0)
                } else {
                    (text_x - 24.0).min(140.0)
                };
                if max_w < 24.0 || text_y < 12.0 || text_y > hero_h - 18.0 {
                    continue;
                }
                let drawn_w = est_w.min(max_w);
                let bounds_rect = if on_right {
                    (
                        text_x - 4.0,
                        text_y - 2.0,
                        text_x + drawn_w + 4.0,
                        text_y + 16.0,
                    )
                } else {
                    (
                        text_x - drawn_w - 4.0,
                        text_y - 2.0,
                        text_x + 4.0,
                        text_y + 16.0,
                    )
                };
                let collides = occupied.iter().any(|o| rects_overlap(*o, bounds_rect));
                if !collides || is_hovered {
                    chosen = Some(ToolLabelPlacement {
                        on_right,
                        text_x,
                        max_w,
                        bounds_rect,
                    });
                    break;
                }
            }

            if let Some(placed) = chosen {
                occupied.push(placed.bounds_rect);
                let mut draw_style = measure_style;
                draw_style.max_width = placed.max_w;
                let draw = TextDraw {
                    pos: Vec2::new(placed.text_x, text_y),
                    text: &tool.label,
                    align: if placed.on_right {
                        TextAlign::Left
                    } else {
                        TextAlign::Right
                    },
                    style: draw_style,
                };
                paint_text_with_halo(ctx, text_cache, &draw, text_alpha, window, cx);
            }
        }
    }
}

/// Layer 8: 绘制 I 环模型密钥池（无描边宝石比例 3D 相位球体 + 前后深度排序 1.5px 卫星 + `textHalo` 名称与计数）。
pub(super) fn paint_pools(
    ctx: &PaintCtx<'_>,
    hovered: Option<&HitTarget>,
    text_cache: &mut ShapedTextCache,
    window: &mut Window,
    cx: &mut App,
) {
    let frame = ctx.frame;
    let c = &ctx.tokens.colors;
    let origin = ctx.bounds.origin;
    let viewport_width = f64::from(ctx.bounds.size.width).max(320.0);
    let m = frame.morph_m;

    for pool in &frame.pools {
        if pool.opacity <= 0.01 {
            continue;
        }
        let la = (pool.opacity * frame.labels_opacity) as f32;
        let is_hovered = matches!(hovered, Some(HitTarget::Pool(id)) if id == &pool.id);
        let is_lit = pool.is_active || is_hovered;
        let is_status = matches!(pool.status, NodeStatus::Warn | NodeStatus::Err);
        let sphere_col = match pool.status {
            NodeStatus::Warn => c.warn,
            NodeStatus::Err => c.err,
            NodeStatus::Live => c.live,
            NodeStatus::Neutral => c.ink,
        };

        // 宝石比例半径：展开 4.4 / 3.2px，操作 2.8 / 2.2px，加上抵达微闪
        let r_expanded = if is_lit { 4.4 } else { 3.2 };
        let r_ops = if is_lit { 2.8 } else { 2.2 };
        let radius = r_expanded + (r_ops - r_expanded) * m + pool.glint * 1.2;
        let lit_alpha = (if is_lit || is_status { 0.95 } else { 0.55 }) * la;

        // 1. 绕池 1.5px 微卫星按前后深度分两次绘制（移除卡通 13.5px 轨道椭圆线）
        let moon_a = ((1.0 - m) as f32 * la).clamp(0.0, 1.0);
        let paint_moon = |sat: &ProjectedKeySatellite, window: &mut Window| {
            let depth_mul = (0.65 + 0.35 * sat.depth) as f32;
            let base = (if is_lit { 0.85 } else { 0.45 }) * depth_mul * moon_a;
            let col = match sat.status {
                NodeStatus::Warn => c.warn.alpha(base.max(0.85 * moon_a)),
                NodeStatus::Err => c.err.alpha(base.max(0.85 * moon_a)),
                NodeStatus::Live => c.live.alpha(base),
                NodeStatus::Neutral => c.ink.alpha(base),
            };
            let snapped = Vec2::new(
                snap_to_device_pixel(sat.position.x, ctx.scale_factor),
                snap_to_device_pixel(sat.position.y, ctx.scale_factor),
            );
            let rect = square_bounds_centered(origin, snapped, 1.5);
            window.paint_quad(fill(rect, col));
        };

        if moon_a > 0.02 {
            for sat in &pool.satellites {
                if sat.depth < 0.0 {
                    paint_moon(sat, window);
                }
            }
        }

        // 2. 无描边 3D 相位宝石球体（0.22 暗面 + 真实 3D 视角到核心 cosPhase 晨昏线）
        let cos_phase = if m < 0.5 {
            let w = pool.world_pos;
            let len = (w.x * w.x + w.y * w.y + w.z * w.z).sqrt().max(1.0);
            let sin_e = frame.ez;
            let cos_e = (1.0 - sin_e * sin_e).max(0.0).sqrt();
            (-w.y * sin_e - w.z * cos_e) / len
        } else {
            0.0
        };
        paint_phase_sphere(
            PhaseSphereSpec {
                center: to_window_pt(origin, pool.position),
                radius,
                light_dir: pool.light_dir_to_core,
                cos_phase,
                color: sphere_col,
                lit_alpha,
            },
            window,
        );

        if moon_a > 0.02 {
            for sat in &pool.satellites {
                if sat.depth >= 0.0 {
                    paint_moon(sat, window);
                }
            }
        }

        // 3. 密钥池名称与 `可用/总数` 读数（文字统一采用 WCAG AA `*-fg` 状态色，全部配 textHalo 擦除背衬）
        if frame.labels_opacity > 0.05 {
            let title_color = match pool.status {
                NodeStatus::Warn => c.warn_fg.alpha(la),
                NodeStatus::Err => c.err_fg.alpha(la),
                NodeStatus::Live => c.live_fg.alpha(la),
                NodeStatus::Neutral => {
                    if is_lit {
                        c.ink.alpha(la)
                    } else {
                        c.ink_3.alpha(la)
                    }
                }
            };
            let count_color = match pool.status {
                NodeStatus::Warn => c.warn_fg.alpha(la),
                NodeStatus::Err => c.err_fg.alpha(la),
                _ => {
                    if is_lit {
                        c.ink_2.alpha(la)
                    } else {
                        c.ink_4.alpha(la)
                    }
                }
            };

            let font_px = 12.0 - 1.0 * (m as f32);
            let lx = pool.position.x + (20.0 + (12.0 - 20.0) * m);
            let text_y = pool.position.y - f64::from(font_px) * 0.62;
            // 右下角 28×28 切换按钮在 bottom=12, right=12，若处于底部重叠区则留出 48px 右边界
            let hero_h = f64::from(ctx.bounds.size.height);
            let right_limit = if text_y > hero_h - 48.0 {
                viewport_width - 48.0
            } else {
                viewport_width - 24.0
            };

            let count_text = format!("{}/{}", pool.available_keys, pool.total_keys);
            let count_style = CanvasTextStyle {
                family: ctx.fonts.mono.clone(),
                family_tag: 1,
                font_size_px: ctx.tokens.typography.label.size_px,
                weight: FontWeight::NORMAL,
                color: count_color,
                max_width: 0.0,
                scale_factor: ctx.scale_factor,
            };
            let count_w = measure_cached_text_width(text_cache, &count_text, &count_style, window);
            let max_name_w = (right_limit - lx - count_w - 8.0).max(20.0);

            let name_draw = TextDraw {
                pos: Vec2::new(lx, text_y),
                text: &pool.label,
                align: TextAlign::Left,
                style: CanvasTextStyle {
                    family: ctx.fonts.sans.clone(),
                    family_tag: 0,
                    font_size_px: font_px,
                    weight: FontWeight::MEDIUM,
                    color: title_color,
                    max_width: max_name_w,
                    scale_factor: ctx.scale_factor,
                },
            };
            let name_w = paint_text_with_halo(ctx, text_cache, &name_draw, la, window, cx);

            let sub_x = (lx + name_w + 8.0)
                .max(lx + 72.0 - 6.0 * m)
                .min(right_limit - count_w);
            let count_draw = TextDraw {
                pos: Vec2::new(sub_x, text_y + 0.5),
                text: &count_text,
                align: TextAlign::Left,
                style: count_style,
            };
            paint_text_with_halo(ctx, text_cache, &count_draw, la, window, cx);
        }
    }
}

/// 绘制无描边、0.22 暗面 + 真实 3D `cosPhase` 晨昏线的宝石比例行星球体。
fn paint_phase_sphere(spec: PhaseSphereSpec, window: &mut Window) {
    if spec.radius <= 0.3 || spec.lit_alpha <= 0.01 {
        return;
    }

    // 1. 细腻暗面整圆（0.22 倍透明度，无任何硬描边）
    if let Some(base_circle) = build_filled_ellipse(spec.center, spec.radius, spec.radius) {
        window.paint_path(
            base_circle,
            spec.color.alpha((0.22 * spec.lit_alpha).clamp(0.0, 1.0)),
        );
    }

    // 2. 朝向核心的受光相位面：外半圆 + 真实 3D cosPhase 晨昏线椭圆弧
    let dir = spec.light_dir.normalized_or(Vec2::new(-1.0, 0.0));
    let perp = Vec2::new(-dir.y, dir.x);
    let cx = f64::from(spec.center.x);
    let cy = f64::from(spec.center.y);

    let mut phase = PathBuilder::fill();
    let outer_steps = 18usize;
    for i in 0..=outer_steps {
        let a = -0.5 * PI + PI * (i as f64) / (outer_steps as f64);
        let px_v = cx + spec.radius * (a.cos() * dir.x + a.sin() * perp.x);
        let py_v = cy + spec.radius * (a.cos() * dir.y + a.sin() * perp.y);
        let p = point(px(px_v as f32), px(py_v as f32));
        if i == 0 {
            phase.move_to(p);
        } else {
            phase.line_to(p);
        }
    }
    let terminator_steps = 12usize;
    // cos_phase > 0（凸月，背向核心侧延伸），cos_phase < 0（蛾眉月，向受光侧内收）
    let terminator_x = -spec.cos_phase.clamp(-0.98, 0.98) * spec.radius;
    for i in 1..terminator_steps {
        let a = 0.5 * PI - PI * (i as f64) / (terminator_steps as f64);
        let px_v = cx + terminator_x * a.cos() * dir.x + spec.radius * a.sin() * perp.x;
        let py_v = cy + terminator_x * a.cos() * dir.y + spec.radius * a.sin() * perp.y;
        phase.line_to(point(px(px_v as f32), px(py_v as f32)));
    }
    phase.close();
    if let Ok(path) = phase.build() {
        window.paint_path(path, spec.color.alpha(spec.lit_alpha.clamp(0.0, 1.0)));
    }
}

/// 判断西侧子午弧上某个 Agent 标签是否应该绘制：
/// - 展开态（`morph_m <= 0.5`）：绘制全部可见 Agent 标签；
/// - 86px 操作态（`morph_m > 0.5`）：仅绘制当前悬停的 Agent（若有）或当前选中的 Agent，
///   保留全部方点交互命中区与悬停切换，杜绝 86px 高度下多行 emoji/变音符标签纵向叠字。
#[inline]
pub(crate) fn should_render_west_agent_label(
    morph_m: f64,
    is_selected: bool,
    is_hovered: bool,
    any_agent_hovered: bool,
) -> bool {
    if morph_m > 0.5 {
        if any_agent_hovered {
            is_hovered
        } else {
            is_selected
        }
    } else {
        true
    }
}

/// Layer 9: 绘制西侧子午弧上的 Agent 方形像素（选中实心、未选中空心）与带 `textHalo` 的标签。
pub(super) fn paint_agents(
    ctx: &PaintCtx<'_>,
    hovered: Option<&HitTarget>,
    text_cache: &mut ShapedTextCache,
    window: &mut Window,
    cx: &mut App,
) {
    let frame = ctx.frame;
    let c = &ctx.tokens.colors;
    let origin = ctx.bounds.origin;
    let m = frame.morph_m;
    let any_agent_hovered = matches!(hovered, Some(HitTarget::Agent(_)));

    for agent in &frame.agents {
        if agent.opacity <= 0.01 {
            continue;
        }
        let la = (agent.opacity * frame.labels_opacity) as f32;
        let op = agent.opacity as f32;
        let is_hovered = matches!(hovered, Some(HitTarget::Agent(id)) if id == &agent.id);
        let is_err = agent.status == NodeStatus::Err;
        let is_pend = agent.status == NodeStatus::Warn;
        let col = if is_err {
            c.err
        } else if is_pend && !agent.selected {
            c.warn
        } else {
            c.ink
        };

        let s_exp = if agent.selected { 6.0 } else { 5.0 };
        let s_ops = if agent.selected { 4.5 } else { 3.5 };
        let sq_side = s_exp + (s_ops - s_exp) * m;
        let snapped = Vec2::new(agent.position.x.round(), agent.position.y.round());
        let rect = square_bounds_centered(origin, snapped, sq_side);

        if agent.selected {
            window.paint_quad(fill(rect, col.alpha(op)));
        } else {
            let bg = sample_backdrop_color(ctx.bounds, ctx.palette, snapped);
            window.paint_quad(fill(rect, bg.alpha(op)));
            let border_a = if is_err || is_pend { 0.85 } else { 0.50 };
            window.paint_quad(outline(
                rect,
                col.alpha((border_a * op).clamp(0.0, 1.0)),
                BorderStyle::Solid,
            ));
        }

        if is_hovered {
            let outer = square_bounds_centered(origin, snapped, sq_side + 4.0);
            window.paint_quad(outline(outer, c.line_strong.alpha(op), BorderStyle::Solid));
        }

        // Agent 名称标签（右对齐在方点左侧，不压入 176px 实面底板，带 textHalo，状态文字使用 WCAG AA `err_fg`）
        if frame.labels_opacity > 0.05
            && should_render_west_agent_label(m, agent.selected, is_hovered, any_agent_hovered)
        {
            let label_color = if is_err {
                c.err_fg.alpha(la)
            } else if agent.selected || is_hovered {
                c.ink.alpha(la)
            } else {
                c.ink_3.alpha(la)
            };
            let font_px = 12.0 - 1.0 * (m as f32);
            let lx = snapped.x - (13.0 + (9.0 - 13.0) * m);
            let min_safe_x = OPERATIONAL_SLAB_WIDTH_PX + 10.0;
            let max_label_w = (lx - min_safe_x).max(24.0);
            let text_y = snapped.y - f64::from(font_px) * 0.62;

            let draw = TextDraw {
                pos: Vec2::new(lx, text_y),
                text: &agent.label,
                align: TextAlign::Right,
                style: CanvasTextStyle {
                    family: ctx.fonts.sans.clone(),
                    family_tag: 0,
                    font_size_px: font_px,
                    weight: FontWeight::MEDIUM,
                    color: label_color,
                    max_width: max_label_w,
                    scale_factor: ctx.scale_factor,
                },
            };
            paint_text_with_halo(ctx, text_cache, &draw, la, window, cx);
        }
    }
}
