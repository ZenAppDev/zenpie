//! 天体仪左侧仪表区 HUD：Geist Pixel Square TPS 主读数、24 格游标刻度尺、首字延迟/可用密钥 KPI 与 4 列调用日志。

use gpui_kit::{App, Bounds, Corners, FontWeight, TextAlign, Window, fill, point, px, size};

use crate::orrery::{NodeStatus, Vec2, snap_to_device_pixel, vernier_metrics};

use super::format::{
    VERNIER_MAJOR_EVERY, VERNIER_TICK_COUNT, compact_call_target_label, format_call_latency,
    format_ttft_readout, smoothstep_f64, to_window_pt, vernier_tip_index,
};
use super::text::{CanvasTextStyle, ShapedTextCache, TextDraw, paint_cached_text};
use super::{CallRowHitRegion, GaugeSnapshot, MAX_RECENT_CALLS_DISPLAY, PaintCtx};

/// 24 格游标刻度尺绘制参数束。
struct VernierScaleSpec {
    left_x: f64,
    center_y: f64,
    ratio: Option<f64>,
    tip_is_live: bool,
    is_degraded: bool,
}

/// Layer 11: 绘制左侧仪表区（Geist Pixel Square TPS + `tok/s` + 24 格居中游标 + `首字延迟`/`可用密钥` KPI + 4 列调用日志）。
///
/// 全部偏移严格对齐 4px 网格（`24 / 16 / 8 / 4 / 72 / 64 / 152 / 288`），状态文字统一采用 WCAG AA `*-fg` 色值，
/// 第 4 列耗时永不截断（`max_width = 0.0`），第 3 列模型标识先剥离供应商前缀与日期后缀再按需截断。
pub(super) fn paint_tps_gauge(
    ctx: &PaintCtx<'_>,
    gauge: &GaugeSnapshot,
    text_cache: &mut ShapedTextCache,
    call_hit_regions: &mut Vec<CallRowHitRegion>,
    window: &mut Window,
    cx: &mut App,
) {
    call_hit_regions.clear();
    let c = &ctx.tokens.colors;
    let origin = ctx.bounds.origin;
    let m = gauge.morph_m.clamp(0.0, 1.0);
    let hero_h = f64::from(ctx.bounds.size.height);

    let left_x = 24.0_f64;
    let readout_font_px = ctx.tokens.typography.readout_hero.size_px
        + (ctx.tokens.typography.readout.size_px - ctx.tokens.typography.readout_hero.size_px)
            * m as f32;
    // 4px 网格垂直锚点：展开态 top = 24px（与 left_x = 24px 对称）；
    // 操作态 top = 16px（24px TPS + 4px 间距 + 8px 游标 + 4px 间距 + 14px ms = 54px -> 上下各 16px 完美居中于 86px）
    let readout_top_y = 24.0 + (16.0 - 24.0) * m;

    let readout_color = if gauge.tip_is_live { c.ink } else { c.ink_2 };
    let readout_draw = TextDraw {
        pos: Vec2::new(left_x, readout_top_y),
        text: &gauge.formatted_tps,
        align: TextAlign::Left,
        style: CanvasTextStyle {
            family: ctx.fonts.readout.clone(),
            family_tag: 2,
            font_size_px: readout_font_px,
            weight: FontWeight::NORMAL,
            color: readout_color,
            max_width: 0.0,
            scale_factor: ctx.scale_factor,
        },
    };
    let readout_w = paint_cached_text(origin, text_cache, &readout_draw, window, cx);

    // `tok/s` 单位标签（11px mono，右侧 8px 网格间距，光学基线对齐主读数）
    let unit_y = readout_top_y + f64::from(readout_font_px)
        - f64::from(ctx.tokens.typography.label.size_px)
        - 2.0;
    let unit_draw = TextDraw {
        pos: Vec2::new(left_x + readout_w + 8.0, unit_y),
        text: "tok/s",
        align: TextAlign::Left,
        style: CanvasTextStyle {
            family: ctx.fonts.mono.clone(),
            family_tag: 1,
            font_size_px: ctx.tokens.typography.label.size_px,
            weight: FontWeight::NORMAL,
            color: c.ink_3,
            max_width: 0.0,
            scale_factor: ctx.scale_factor,
        },
    };
    paint_cached_text(origin, text_cache, &unit_draw, window, cx);

    // 24 格垂直居中游标刻度尺（展开态距主读数 8px，操作态 4px，游标高 8px -> 中轴 +4px）
    let vernier_gap = 8.0 - 4.0 * m;
    let vernier_center_y = readout_top_y + f64::from(readout_font_px) + vernier_gap + 4.0;
    paint_vernier_scale(
        ctx,
        VernierScaleSpec {
            left_x,
            center_y: vernier_center_y,
            ratio: gauge.vernier_ratio,
            tip_is_live: gauge.tip_is_live,
            is_degraded: gauge.is_degraded,
        },
        window,
    );

    let ttft_text = gauge
        .ttft_ms
        .map_or_else(|| "—".to_owned(), format_ttft_readout);
    let keys_text = gauge
        .key_counts
        .map_or_else(|| "—".to_owned(), |(ok, total)| format!("{ok} / {total}"));

    // 展开态 KPI 行：首字延迟 & 可用密钥（4px 网格：游标中轴 +16px，行距 16px，列间距 72px；仅可用密钥在降级时染 WCAG AA `warn_fg`）
    let meta_fade = (1.0 - m / 0.45).clamp(0.0, 1.0) as f32;
    if meta_fade > 0.02 {
        let meta_y = vernier_center_y + 16.0;
        let ttft_val_color = c.ink.alpha(meta_fade);
        let keys_val_color = if gauge.is_degraded {
            c.warn_fg.alpha(meta_fade)
        } else {
            c.ink.alpha(meta_fade)
        };
        let key_label_color = c.ink_3.alpha(meta_fade);
        let kpi_label_style = CanvasTextStyle {
            family: ctx.fonts.sans.clone(),
            family_tag: 0,
            font_size_px: ctx.tokens.typography.label.size_px,
            weight: FontWeight::NORMAL,
            color: key_label_color,
            max_width: 0.0,
            scale_factor: ctx.scale_factor,
        };
        let ttft_val_style = CanvasTextStyle {
            family: ctx.fonts.mono.clone(),
            family_tag: 1,
            font_size_px: ctx.tokens.typography.mono.size_px,
            weight: FontWeight::MEDIUM,
            color: ttft_val_color,
            max_width: 0.0,
            scale_factor: ctx.scale_factor,
        };
        let keys_val_style = CanvasTextStyle {
            color: keys_val_color,
            ..ttft_val_style.clone()
        };

        // Col 1: 首字延迟
        paint_cached_text(
            origin,
            text_cache,
            &TextDraw {
                pos: Vec2::new(left_x, meta_y),
                text: "首字延迟",
                align: TextAlign::Left,
                style: kpi_label_style.clone(),
            },
            window,
            cx,
        );
        paint_cached_text(
            origin,
            text_cache,
            &TextDraw {
                pos: Vec2::new(left_x, meta_y + 16.0),
                text: &ttft_text,
                align: TextAlign::Left,
                style: ttft_val_style,
            },
            window,
            cx,
        );

        // Col 2: 可用密钥
        let col2_x = left_x + 72.0;
        paint_cached_text(
            origin,
            text_cache,
            &TextDraw {
                pos: Vec2::new(col2_x, meta_y),
                text: "可用密钥",
                align: TextAlign::Left,
                style: kpi_label_style,
            },
            window,
            cx,
        );
        paint_cached_text(
            origin,
            text_cache,
            &TextDraw {
                pos: Vec2::new(col2_x, meta_y + 16.0),
                text: &keys_text,
                align: TextAlign::Left,
                style: keys_val_style,
            },
            window,
            cx,
        );
    }

    // 操作态实面底板内：游标刻度尺下方 4px（中轴 +8px）展示紧凑首字延迟读数（保持中性 ink_3）
    let compact_ms_fade = smoothstep_f64(0.35, 0.85, m) as f32;
    if compact_ms_fade > 0.02 {
        let ms_color = c.ink_3.alpha(compact_ms_fade);
        let compact_draw = TextDraw {
            pos: Vec2::new(left_x, vernier_center_y + 8.0),
            text: &ttft_text,
            align: TextAlign::Left,
            style: CanvasTextStyle {
                family: ctx.fonts.mono.clone(),
                family_tag: 1,
                font_size_px: ctx.tokens.typography.label.size_px,
                weight: FontWeight::NORMAL,
                color: ms_color,
                max_width: 0.0,
                scale_factor: ctx.scale_factor,
            },
        };
        paint_cached_text(origin, text_cache, &compact_draw, window, cx);
    }

    // 展开态左下角：4 列等宽调用日志 `HH:MM:SS  Agent  Target  XXms`（自然大气透明度衰减 1.0 → 0.58 → 0.34）
    if !gauge.recent_calls.is_empty() && m < 0.55 && gauge.labels_opacity > 0.05 {
        let base_fade = ((1.0 - m / 0.55) * gauge.labels_opacity).clamp(0.0, 1.0) as f32;
        let row_h = 20.0;
        let count = gauge.recent_calls.len().min(MAX_RECENT_CALLS_DISPLAY);
        let start_y = (hero_h - 24.0 - (count as f64) * row_h).max(vernier_center_y + 56.0);
        const ROW_OPACITIES: [f32; 3] = [1.0, 0.58, 0.34];

        let col_ts_x = left_x;
        let col_ag_x = left_x + 64.0;
        let col_tar_x = left_x + 152.0;
        let col_ms_right_x = left_x + 288.0;

        for (ix, rec) in gauge.recent_calls.iter().take(count).enumerate() {
            let is_hovered = gauge.hovered_call_id.as_deref() == Some(rec.id.as_ref());
            let row_fade = if is_hovered {
                base_fade
            } else {
                base_fade * ROW_OPACITIES.get(ix).copied().unwrap_or(0.34)
            };
            if row_fade <= 0.01 {
                continue;
            }
            let y = start_y + (ix as f64) * row_h;
            let hit_x0 = (left_x - 6.0).max(0.0);
            let hit_x1 = col_ms_right_x + 6.0;
            let hit_y0 = y - 2.0;
            let hit_y1 = y + row_h - 2.0;
            call_hit_regions.push(CallRowHitRegion {
                request_id: rec.id.to_string(),
                x0: hit_x0,
                y0: hit_y0,
                x1: hit_x1,
                y1: hit_y1,
            });
            if is_hovered {
                let hover_rect = Bounds::new(
                    point(origin.x + px(hit_x0 as f32), origin.y + px(hit_y0 as f32)),
                    size(px((hit_x1 - hit_x0) as f32), px((hit_y1 - hit_y0) as f32)),
                );
                window.paint_quad(
                    fill(hover_rect, c.hover.alpha(c.hover.a * base_fade))
                        .corner_radii(Corners::all(ctx.tokens.radius.sm)),
                );
            }

            let mono_row_base = CanvasTextStyle {
                family: ctx.fonts.mono.clone(),
                family_tag: 1,
                font_size_px: ctx.tokens.typography.label.size_px,
                weight: FontWeight::NORMAL,
                color: c.ink_3.alpha(row_fade),
                max_width: 0.0,
                scale_factor: ctx.scale_factor,
            };

            // Col 1: HH:MM:SS
            let ts_str = rec.timestamp.as_deref().unwrap_or("—");
            let mut ts_style = mono_row_base.clone();
            ts_style.max_width = 56.0;
            paint_cached_text(
                origin,
                text_cache,
                &TextDraw {
                    pos: Vec2::new(col_ts_x, y),
                    text: ts_str,
                    align: TextAlign::Left,
                    style: ts_style,
                },
                window,
                cx,
            );

            // Col 2: Agent
            let mut ag_style = mono_row_base.clone();
            ag_style.max_width = 80.0;
            ag_style.weight = FontWeight::MEDIUM;
            ag_style.color = c.ink.alpha(row_fade);
            paint_cached_text(
                origin,
                text_cache,
                &TextDraw {
                    pos: Vec2::new(col_ag_x, y),
                    text: rec.agent_label.as_ref(),
                    align: TextAlign::Left,
                    style: ag_style,
                },
                window,
                cx,
            );

            // Col 4: Latency (右对齐，永不截断：max_width = 0.0，>= 10_000ms 转紧凑秒，WCAG AA `warn_fg`/`err_fg`)
            let ms_text = format_call_latency(rec.latency_ms);
            let mut ms_style = mono_row_base.clone();
            ms_style.color = match rec.status {
                NodeStatus::Warn => c.warn_fg.alpha(row_fade),
                NodeStatus::Err => c.err_fg.alpha(row_fade),
                _ => c.ink_3.alpha(row_fade),
            };
            let ms_w = paint_cached_text(
                origin,
                text_cache,
                &TextDraw {
                    pos: Vec2::new(col_ms_right_x, y),
                    text: &ms_text,
                    align: TextAlign::Right,
                    style: ms_style,
                },
                window,
                cx,
            );

            // Col 3: Target model / tool（先剥离供应商前缀与日期后缀，再动态让出第 4 列耗时宽度，绝不撞字；WCAG AA `live_fg`）
            let tar_text = compact_call_target_label(rec.pool_label.as_ref(), rec.is_tool);
            let mut tar_style = mono_row_base;
            tar_style.max_width = (col_ms_right_x - ms_w - 8.0 - col_tar_x).clamp(32.0, 96.0);
            tar_style.color = if rec.is_tool {
                c.live_fg.alpha(row_fade)
            } else {
                c.ink_3.alpha(row_fade)
            };
            paint_cached_text(
                origin,
                text_cache,
                &TextDraw {
                    pos: Vec2::new(col_tar_x, y),
                    text: &tar_text,
                    align: TextAlign::Left,
                    style: tar_style,
                },
                window,
                cx,
            );
        }
    }
}

/// 绘制 24 格垂直居中游标刻度尺（`align-items: center`，未点亮 `0.55` 透明度；
/// `ratio == None` 时零刻度点亮、不渲染 8px 尖端，匹配 HTML 原型 0 TPS 态）。
fn paint_vernier_scale(ctx: &PaintCtx<'_>, spec: VernierScaleSpec, window: &mut Window) {
    let origin = ctx.bounds.origin;
    let colors = &ctx.tokens.colors;
    let tick_w = f64::from(vernier_metrics::TICK_WIDTH_PX);
    let tick_gap = f64::from(vernier_metrics::TICK_GAP_PX);
    let minor_h = f64::from(vernier_metrics::MINOR_TICK_HEIGHT_PX);
    let major_h = f64::from(vernier_metrics::MAJOR_TICK_HEIGHT_PX);
    let tip_h = f64::from(vernier_metrics::TIP_HEIGHT_PX);
    let pitch = tick_w + tick_gap;

    let tip_ix = vernier_tip_index(spec.ratio);
    let tip_color = if spec.is_degraded {
        colors.warn
    } else if spec.tip_is_live {
        colors.live
    } else {
        colors.ink_3
    };

    for ix in 0..VERNIER_TICK_COUNT {
        let is_tip = tip_ix == Some(ix);
        let is_major = ix % VERNIER_MAJOR_EVERY == 0;
        let is_lit = tip_ix.is_some_and(|tip| ix < tip);

        let h = if is_tip {
            tip_h
        } else if is_major {
            major_h
        } else {
            minor_h
        };
        let color = if is_tip {
            tip_color
        } else if is_lit {
            colors.ink_2.alpha(0.90)
        } else {
            colors.line_strong.alpha(0.55)
        };

        let x = snap_to_device_pixel(spec.left_x + (ix as f64) * pitch, ctx.scale_factor);
        let y = snap_to_device_pixel(spec.center_y - h * 0.5, ctx.scale_factor);
        let rect = Bounds::new(
            to_window_pt(origin, Vec2::new(x, y)),
            size(px(tick_w as f32), px(h as f32)),
        );
        window.paint_quad(fill(rect, color));
    }
}
