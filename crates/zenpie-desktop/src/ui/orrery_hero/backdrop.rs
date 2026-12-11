//! 离屏 2× Retina 天体仪静态底图、32 帧宇宙呼吸光罩与局部涟漪/尾迹点阵叠加层。

use std::f64::consts::TAU;
use std::sync::Arc;

use gpui_kit::{Corners, Hsla, RenderImage, Rgba, Window, fill};
use image::{Frame, RgbaImage};

use crate::orrery::{
    CachedBaseDotGrid, DOT_GRID_SPACING_PX, DirectionalRipple, HERO_HEIGHT_OPERATIONAL_PX,
    NodeStatus, OrreryPalette, RoutePhase, Vec2, snap_to_device_pixel,
};

use super::PaintCtx;
use super::format::{rgba_to_hsla, square_bounds_centered, status_color};

/// 离屏 2× Retina 底图纹理最大物理尺寸上限（单张专属纹理，避免极端屏幕内存膨胀）。
const MAX_BACKDROP_TEX_WIDTH: u32 = 4096;
const MAX_BACKDROP_TEX_HEIGHT: u32 = 2048;

/// 32 帧预烘焙 `96×24` 宇宙呼吸光罩纹理参数（`32 × 96 × 24 × 4 = 294,912` B = 288 KB VRAM，0.000ms CPU/帧）。
pub(crate) const BREATHING_VEIL_FRAMES: usize = 32;
pub(crate) const BREATHING_VEIL_WIDTH: u32 = 96;
pub(crate) const BREATHING_VEIL_HEIGHT: u32 = 24;
const BREATHING_VEIL_CYCLE_SECS: f64 = 24.0;
pub(super) const BREATHING_VEIL_MAX_ALPHA: f64 = 0.46;

/// 离屏 2× Retina 天体仪静态底图缓存键（仅视口尺寸、姿态桶、主题、缩放或实面色变化时重建；稳态 100% 命中）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct BackdropCacheKey {
    width_px: i32,
    height_px: i32,
    morph_bucket: i32,
    is_dark: bool,
    scale_hundredths: i32,
    slab_rgba_bits: u32,
}

/// 预烘焙的 2× Retina 离屏静态底图缓存（封装平滑逐像素椭圆视场 + ~5000 颗引力透镜点阵 + 176px/132px 零切缝半色调底板）。
#[derive(Default)]
pub(super) struct CachedBackdropImage {
    key: Option<BackdropCacheKey>,
    pub(super) image: Option<Arc<RenderImage>>,
    pub(super) rebuild_count: usize,
}

/// 32 帧预烘焙宇宙呼吸光罩缓存键（仅随主题重建，稳态与姿态动画 0 重建）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct BreathingVeilCacheKey {
    is_dark: bool,
}

/// 32 帧 `96×24` 宇宙呼吸光罩缓存（288 KB VRAM，主题切换经 `window.drop_image` 释放旧纹理）。
#[derive(Default)]
pub(super) struct CachedBreathingVeil {
    key: Option<BreathingVeilCacheKey>,
    pub(super) image: Option<Arc<RenderImage>>,
    pub(super) rebuild_count: usize,
}

/// 局部涟漪/尾迹扫描的帧级去重标记（避免重叠影响圆重复绘制同一网格点）。
#[derive(Default)]
pub(super) struct RippleVisitTracker {
    marks: Vec<u32>,
    generation: u32,
}

/// 离屏预烘焙静态底图的输入参数束。
pub(crate) struct BackdropBakeParams<'a> {
    pub(crate) width_px: f64,
    pub(crate) height_px: f64,
    pub(crate) scale_factor: f64,
    pub(crate) palette: &'a OrreryPalette,
    pub(crate) slab_rgb: [u8; 3],
    pub(crate) dot_grid: &'a CachedBaseDotGrid,
    pub(crate) plate_x: f64,
    pub(crate) morph_m: f64,
}

/// 将 sRGB `[r, g, b, a]` 打包为 GPUI `RenderImage` 所需的直通 Alpha BGRA `[b, g, r, a]` 字节序。
///
/// 经对照 `gpui-pre-0.3.16/src/assets.rs:42`（"A cached and processed image, in BGRA format"）、
/// `gpui-pre-0.3.16/src/platform.rs:3562-3567`（`pixel.swap(0, 2)`）与
/// `gpui-pre-apple-0.3.16/src/metal_atlas.rs:308`（`MTLPixelFormat::BGRA8Unorm` + 直通 Alpha 混合）核实，
/// 确保浅色/深色主题离屏渲染 100% 像素级准确。
#[inline]
pub(crate) const fn pack_rgba_to_gpui_bgra(r: u8, g: u8, b: u8, a: u8) -> [u8; 4] {
    [b, g, r, a]
}

#[inline]
fn hsla_to_rgb_u8(c: Hsla) -> [u8; 3] {
    let rgba: Rgba = c.into();
    [
        (rgba.r.clamp(0.0, 1.0) * 255.0).round() as u8,
        (rgba.g.clamp(0.0, 1.0) * 255.0).round() as u8,
        (rgba.b.clamp(0.0, 1.0) * 255.0).round() as u8,
    ]
}

#[inline]
fn rgb_u8_bits(rgb: [u8; 3]) -> u32 {
    (u32::from(rgb[0]) << 16) | (u32::from(rgb[1]) << 8) | u32::from(rgb[2])
}

/// 将 100% 不透明矩形 `[x0, y0, x1, y1]` 直接盖印到 BGRA 离屏缓冲（用于实面底板与半色调过渡方格）。
#[inline]
fn stamp_opaque_rect_bgra(
    buf: &mut [u8],
    w_dev: usize,
    h_dev: usize,
    rect: [i32; 4],
    bgra: [u8; 4],
) {
    let min_x = rect[0].clamp(0, w_dev as i32) as usize;
    let min_y = rect[1].clamp(0, h_dev as i32) as usize;
    let max_x = rect[2].clamp(0, w_dev as i32) as usize;
    let max_y = rect[3].clamp(0, h_dev as i32) as usize;
    if min_x >= max_x || min_y >= max_y {
        return;
    }
    for y in min_y..max_y {
        let row_start = y * w_dev;
        for x in min_x..max_x {
            let off = (row_start + x) * 4;
            buf[off..off + 4].copy_from_slice(&bgra);
        }
    }
}

/// 将半透明点阵方点 `[x0, y0, x1, y1]` 以精确直通 Alpha-Over 混合进不透明 BGRA 离屏缓冲（2× Retina 像素锐利）。
#[inline]
fn blend_rect_bgra(
    buf: &mut [u8],
    w_dev: usize,
    h_dev: usize,
    rect: [i32; 4],
    src_bgr: [f32; 3],
    alpha: f32,
) {
    let min_x = rect[0].clamp(0, w_dev as i32) as usize;
    let min_y = rect[1].clamp(0, h_dev as i32) as usize;
    let max_x = rect[2].clamp(0, w_dev as i32) as usize;
    let max_y = rect[3].clamp(0, h_dev as i32) as usize;
    if min_x >= max_x || min_y >= max_y || alpha <= 0.001 {
        return;
    }
    let a = alpha.clamp(0.0, 1.0);
    let inv_a = 1.0 - a;
    let sb = src_bgr[0] * a;
    let sg = src_bgr[1] * a;
    let sr = src_bgr[2] * a;
    for y in min_y..max_y {
        let row_start = y * w_dev;
        for x in min_x..max_x {
            let off = (row_start + x) * 4;
            buf[off] = (sb + f32::from(buf[off]) * inv_a).round() as u8;
            buf[off + 1] = (sg + f32::from(buf[off + 1]) * inv_a).round() as u8;
            buf[off + 2] = (sr + f32::from(buf[off + 2]) * inv_a).round() as u8;
            buf[off + 3] = 255;
        }
    }
}

/// 离屏预烘焙完整 2× Retina 天体仪静态背景（单张 `Arc<RenderImage>`，直通 BGRA 格式）：
/// 1. 逐像素平滑径向椭圆视场渐变（彻底消除 10 层离散贝塞尔阶梯感，且每帧 0 `paint_path`）；
/// 2. 全部 ~5,000 颗引力透镜 10px 测量点阵（确定性 CMB 颗粒，2× Retina 像素锐利）；
/// 3. 100% 不透明 `176px` 实面底板 + `132px` 零切缝半色调过渡带。
pub(crate) fn bake_backdrop_render_image(params: &BackdropBakeParams<'_>) -> Arc<RenderImage> {
    let palette = params.palette;
    let w_logical = params.width_px.max(1.0);
    let h_logical = params.height_px.max(1.0);
    let bake_scale = params.scale_factor.clamp(1.0, 2.0);
    let w_dev = ((w_logical * bake_scale).round() as u32).clamp(1, MAX_BACKDROP_TEX_WIDTH) as usize;
    let h_dev =
        ((h_logical * bake_scale).round() as u32).clamp(1, MAX_BACKDROP_TEX_HEIGHT) as usize;
    let sx = (w_dev as f64) / w_logical;
    let sy = (h_dev as f64) / h_logical;

    let mut raw = vec![0u8; w_dev * h_dev * 4];

    // Pass 1: 逐像素平滑径向椭圆视场渐变（预计算 nx² / ny²，内层零除法）
    let cx = w_logical * f64::from(palette.backdrop_center_x_ratio);
    let cy = h_logical * 0.50;
    let inv_rx = 1.0 / (w_logical * f64::from(palette.backdrop_ellipse_width_ratio)).max(1.0);
    let inv_ry = 1.0 / (h_logical * f64::from(palette.backdrop_ellipse_height_ratio)).max(1.0);
    let mid_stop = palette.backdrop_mid_stop.clamp(0.1, 0.9);
    let inv_mid = 1.0 / mid_stop;
    let inv_tail = 1.0 / (1.0 - mid_stop);

    let c0_r = palette.backdrop_center.r * 255.0;
    let c0_g = palette.backdrop_center.g * 255.0;
    let c0_b = palette.backdrop_center.b * 255.0;
    let c1_r = palette.backdrop_mid.r * 255.0;
    let c1_g = palette.backdrop_mid.g * 255.0;
    let c1_b = palette.backdrop_mid.b * 255.0;
    let c2_r = palette.backdrop_edge.r * 255.0;
    let c2_g = palette.backdrop_edge.g * 255.0;
    let c2_b = palette.backdrop_edge.b * 255.0;

    let mut nx_sq = Vec::with_capacity(w_dev);
    for x in 0..w_dev {
        let lx = (x as f64 + 0.5) / sx;
        let nx = ((lx - cx) * inv_rx) as f32;
        nx_sq.push(nx * nx);
    }
    let mut ny_sq = Vec::with_capacity(h_dev);
    for y in 0..h_dev {
        let ly = (y as f64 + 0.5) / sy;
        let ny = ((ly - cy) * inv_ry) as f32;
        ny_sq.push(ny * ny);
    }

    for (y, &ny2) in ny_sq.iter().enumerate() {
        let row_off = y * w_dev * 4;
        for (x, &nx2) in nx_sq.iter().enumerate() {
            let r_norm = (nx2 + ny2).sqrt().min(1.0);
            let (r, g, b) = if r_norm <= mid_stop {
                let t = r_norm * inv_mid;
                (
                    c0_r + (c1_r - c0_r) * t,
                    c0_g + (c1_g - c0_g) * t,
                    c0_b + (c1_b - c0_b) * t,
                )
            } else {
                let t = (r_norm - mid_stop) * inv_tail;
                (
                    c1_r + (c2_r - c1_r) * t,
                    c1_g + (c2_g - c1_g) * t,
                    c1_b + (c2_b - c1_b) * t,
                )
            };
            let px_bytes = pack_rgba_to_gpui_bgra(
                r.round().clamp(0.0, 255.0) as u8,
                g.round().clamp(0.0, 255.0) as u8,
                b.round().clamp(0.0, 255.0) as u8,
                255,
            );
            let off = row_off + x * 4;
            raw[off..off + 4].copy_from_slice(&px_bytes);
        }
    }

    // Pass 2: 将全部 ~5,000 颗引力透镜点阵与零切缝半色调方格直接烘焙进同一离屏底图
    let dot_r = (palette.grid_dot.r * 255.0).clamp(0.0, 255.0);
    let dot_g = (palette.grid_dot.g * 255.0).clamp(0.0, 255.0);
    let dot_b = (palette.grid_dot.b * 255.0).clamp(0.0, 255.0);
    let slab_bgra = pack_rgba_to_gpui_bgra(
        params.slab_rgb[0],
        params.slab_rgb[1],
        params.slab_rgb[2],
        255,
    );
    let max_paint_y = if params.morph_m > 0.99 {
        HERO_HEIGHT_OPERATIONAL_PX as f32
    } else {
        h_logical as f32 + 5.0
    };

    for dot in &params.dot_grid.dots {
        if dot.grid_y > max_paint_y {
            continue;
        }
        let u = dot.halftone_coverage;
        if u > 0.001 {
            if f64::from(dot.grid_x) + 5.0 <= params.plate_x {
                continue;
            }
            if dot.halftone_side_px >= 0.25 {
                let cx_dev = f64::from(dot.grid_x) * sx;
                let cy_dev = f64::from(dot.grid_y) * sy;
                let half_w = f64::from(dot.halftone_side_px) * 0.5 * sx;
                let half_h = f64::from(dot.halftone_side_px) * 0.5 * sy;
                let x0 = (cx_dev - half_w).round() as i32;
                let y0 = (cy_dev - half_h).round() as i32;
                let x1 = ((cx_dev + half_w).round() as i32).max(x0 + 1);
                let y1 = ((cy_dev + half_h).round() as i32).max(y0 + 1);
                stamp_opaque_rect_bgra(&mut raw, w_dev, h_dev, [x0, y0, x1, y1], slab_bgra);
            }
            if u > 0.92 {
                continue;
            }
        }
        if dot.base_alpha < 0.015 {
            continue;
        }
        let cx_dev = f64::from(dot.lensed_x) * sx;
        let cy_dev = f64::from(dot.lensed_y) * sy;
        let side_w = (f64::from(dot.base_size_px) * sx).round().max(1.0) as i32;
        let side_h = (f64::from(dot.base_size_px) * sy).round().max(1.0) as i32;
        let x0 = (cx_dev - f64::from(side_w) * 0.5).round() as i32;
        let y0 = (cy_dev - f64::from(side_h) * 0.5).round() as i32;
        blend_rect_bgra(
            &mut raw,
            w_dev,
            h_dev,
            [x0, y0, x0 + side_w, y0 + side_h],
            [dot_b, dot_g, dot_r],
            dot.base_alpha,
        );
    }

    // Pass 3: 100% 不透明实面底板（plate_x > 0 时平滑滑入，精确裁齐右边界）
    if params.plate_x > 0.0 {
        let slab_right = (params.plate_x.min(w_logical) * sx).round() as i32;
        stamp_opaque_rect_bgra(
            &mut raw,
            w_dev,
            h_dev,
            [0, 0, slab_right, h_dev as i32],
            slab_bgra,
        );
    }

    let rgba_img = RgbaImage::from_raw(w_dev as u32, h_dev as u32, raw)
        .expect("backdrop BGRA buffer size matches w_dev * h_dev * 4");
    Arc::new(RenderImage::new(vec![Frame::new(rgba_img)]))
}

/// Layer 0+1: 绘制预烘焙 2× Retina 离屏静态底图（每帧仅 1 次 `window.paint_image`，稳态 0 重建、0 quad、0 path）。
pub(super) fn paint_prebaked_backdrop(
    ctx: &PaintCtx<'_>,
    cache: &mut CachedBackdropImage,
    dot_grid: &CachedBaseDotGrid,
    window: &mut Window,
) {
    let w = f64::from(ctx.bounds.size.width);
    let h = f64::from(ctx.bounds.size.height);
    if w <= 1.0 || h <= 1.0 {
        return;
    }

    let morph_m = ctx.frame.morph_m;
    let slab_rgb = hsla_to_rgb_u8(ctx.tokens.colors.slab);
    let morph_bucket = if morph_m <= 0.005 {
        0
    } else if morph_m >= 0.995 {
        100
    } else {
        (morph_m.clamp(0.0, 1.0) * 100.0).round() as i32
    };
    let key = BackdropCacheKey {
        width_px: w.round() as i32,
        height_px: h.round() as i32,
        morph_bucket,
        is_dark: ctx.mode.is_dark(),
        scale_hundredths: (ctx.scale_factor.clamp(1.0, 2.0) * 100.0).round() as i32,
        slab_rgba_bits: rgb_u8_bits(slab_rgb),
    };

    let image = if cache.key == Some(key)
        && let Some(existing) = cache.image.as_ref()
    {
        existing.clone()
    } else {
        let baked = bake_backdrop_render_image(&BackdropBakeParams {
            width_px: w,
            height_px: h,
            scale_factor: ctx.scale_factor,
            palette: ctx.palette,
            slab_rgb,
            dot_grid,
            plate_x: ctx.frame.plate_x,
            morph_m,
        });
        if let Some(old_img) = cache.image.replace(baked.clone()) {
            let _ = window.drop_image(old_img);
        }
        cache.key = Some(key);
        cache.rebuild_count += 1;
        baked
    };

    let _ = window.paint_image(ctx.bounds, ctx.bounds, Corners::default(), image, 0, false);
}

/// 根据轨道仿真时间计算 32 帧宇宙呼吸光罩的当前帧号（24s 无缝周期循环）。
#[inline]
pub(crate) fn breathing_veil_frame_index(orbit_time_secs: f64) -> usize {
    if !orbit_time_secs.is_finite() {
        return 0;
    }
    (((orbit_time_secs / BREATHING_VEIL_CYCLE_SECS).rem_euclid(1.0)
        * (BREATHING_VEIL_FRAMES as f64)) as usize)
        % BREATHING_VEIL_FRAMES
}

/// 预烘焙 32 帧 `96×24` 无缝周期宇宙呼吸光罩（单张 `Arc<RenderImage>`，288 KB VRAM，0.000ms CPU/帧）：
///
/// 每帧按精确径向大气色 `G(u, v)` 与平滑周期 2D 波场调制透明度 `a ∈ [0, 0.46]`，
/// 使 ~5,000 颗 2× Retina 底图点阵随宇宙潮汐呼吸起伏，同时空白背景满足 `mix(G, G, a) == G` 零接缝。
pub(crate) fn bake_breathing_veil_render_image(palette: &OrreryPalette) -> Arc<RenderImage> {
    let w = BREATHING_VEIL_WIDTH as usize;
    let h = BREATHING_VEIL_HEIGHT as usize;
    let inv_w = 1.0 / (w as f64);
    let inv_h = 1.0 / (h as f64);

    // 预计算每个纹素的归一化坐标与精确大气 RGB，避免 32 帧重复开方插值
    let mut u_coords = Vec::with_capacity(w);
    for tx in 0..w {
        u_coords.push((tx as f64 + 0.5) * inv_w);
    }
    let mut v_coords = Vec::with_capacity(h);
    for ty in 0..h {
        v_coords.push((ty as f64 + 0.5) * inv_h);
    }
    let mut base_rgb = Vec::with_capacity(w * h);
    for &v in &v_coords {
        for &u in &u_coords {
            base_rgb.push(palette.sample_backdrop_rgb_u8_uv(u, v));
        }
    }

    let mut frames = Vec::with_capacity(BREATHING_VEIL_FRAMES);
    for k in 0..BREATHING_VEIL_FRAMES {
        let phi = TAU * (k as f64) / (BREATHING_VEIL_FRAMES as f64);
        let mut raw = vec![0u8; w * h * 4];
        for (ty, &v) in v_coords.iter().enumerate() {
            let cos_v7 = (v * 7.0 - phi).cos();
            let sin_v9 = (v * 9.0 + phi).sin();
            let row_base = ty * w;
            for (tx, &u) in u_coords.iter().enumerate() {
                let wave = 0.5
                    + 0.5
                        * (0.58 * (u * 14.0 + phi).sin() * cos_v7
                            + 0.42 * (u * 10.0 - phi).cos() * sin_v9);
                let alpha = (wave.clamp(0.0, 1.0) * BREATHING_VEIL_MAX_ALPHA)
                    .clamp(0.0, BREATHING_VEIL_MAX_ALPHA);
                let a_u8 = (alpha * 255.0).round().clamp(0.0, 255.0) as u8;
                let rgb = base_rgb[row_base + tx];
                let px_bytes = pack_rgba_to_gpui_bgra(rgb[0], rgb[1], rgb[2], a_u8);
                let off = (row_base + tx) * 4;
                raw[off..off + 4].copy_from_slice(&px_bytes);
            }
        }
        let rgba_img = RgbaImage::from_raw(BREATHING_VEIL_WIDTH, BREATHING_VEIL_HEIGHT, raw)
            .expect("breathing veil BGRA buffer matches 96 * 24 * 4");
        frames.push(Frame::new(rgba_img));
    }

    Arc::new(RenderImage::new(frames))
}

/// Layer 1a: 绘制 32 帧预烘焙宇宙呼吸光罩（单次 `window.paint_image`，稳态 0 重建、0 点阵 quad）。
pub(super) fn paint_breathing_veil(
    ctx: &PaintCtx<'_>,
    cache: &mut CachedBreathingVeil,
    window: &mut Window,
) {
    if f64::from(ctx.bounds.size.width) <= 1.0 || f64::from(ctx.bounds.size.height) <= 1.0 {
        return;
    }

    let key = BreathingVeilCacheKey {
        is_dark: ctx.mode.is_dark(),
    };
    let image = if cache.key == Some(key)
        && let Some(existing) = cache.image.as_ref()
    {
        existing.clone()
    } else {
        let baked = bake_breathing_veil_render_image(ctx.palette);
        if let Some(old_img) = cache.image.replace(baked.clone()) {
            let _ = window.drop_image(old_img);
        }
        cache.key = Some(key);
        cache.rebuild_count += 1;
        baked
    };

    let frame_index = breathing_veil_frame_index(ctx.orbit_time_secs);
    let _ = window.paint_image(
        ctx.bounds,
        ctx.bounds,
        Corners::default(),
        image,
        frame_index,
        false,
    );
}

/// Layer 1b: 仅在活跃涟漪与在途星点尾迹的紧凑包围盒内叠加局部扰动点阵；
/// 无活跃涟漪与路由时直接返回 `0`（静默帧发射 **0** 个点阵 quad！）。
pub(super) fn paint_ripple_dot_overlay(
    ctx: &PaintCtx<'_>,
    dot_grid: &CachedBaseDotGrid,
    tracker: &mut RippleVisitTracker,
    ripples: &[DirectionalRipple],
    window: &mut Window,
) -> usize {
    let routes = &ctx.frame.routes;
    let has_active_wake = routes.iter().any(|r| !r.head_inside_core);
    if (ripples.is_empty() && !has_active_wake) || dot_grid.cols == 0 || dot_grid.rows == 0 {
        return 0;
    }

    let colors = &ctx.tokens.colors;
    let base_dot = rgba_to_hsla(ctx.palette.grid_dot);
    let base_alpha = ctx.palette.grid_dot.a;
    let origin = ctx.bounds.origin;
    let max_paint_y = if ctx.frame.morph_m > 0.99 {
        HERO_HEIGHT_OPERATIONAL_PX as f32
    } else {
        f32::from(ctx.bounds.size.height) + 5.0
    };

    let total_cells = dot_grid.cols * dot_grid.rows;
    if tracker.marks.len() < total_cells {
        tracker.marks.resize(total_cells, 0);
    }
    tracker.generation = tracker.generation.wrapping_add(1);
    if tracker.generation == 0 {
        tracker.marks.fill(0);
        tracker.generation = 1;
    }
    let gen_tag = tracker.generation;
    let max_col = dot_grid.cols - 1;
    let max_row = dot_grid.rows - 1;
    let mut emitted_quads = 0usize;

    // 汇总需要扫描的局部扰动圆（涟漪 + 在途路由头 20px 尾迹）
    let mut influence_circles: Vec<(Vec2, f64)> = Vec::with_capacity(ripples.len() + routes.len());
    for active_ripple in ripples {
        let reach = active_ripple.max_influence_radius();
        if reach > 0.5 {
            influence_circles.push((active_ripple.origin, reach));
        }
    }
    for route in routes {
        if !route.head_inside_core {
            influence_circles.push((route.head_position, 20.0));
        }
    }

    for (center, reach) in influence_circles {
        let min_x = center.x - reach;
        let max_x = center.x + reach;
        let min_y = center.y - reach;
        let max_y = center.y + reach;

        let col_start = ((min_x - dot_grid.ox) / DOT_GRID_SPACING_PX)
            .floor()
            .max(0.0) as usize;
        let col_end = (((max_x - dot_grid.ox) / DOT_GRID_SPACING_PX)
            .ceil()
            .max(0.0) as usize)
            .min(max_col);
        let row_start = ((min_y - dot_grid.oy) / DOT_GRID_SPACING_PX)
            .floor()
            .max(0.0) as usize;
        let row_end = (((max_y - dot_grid.oy) / DOT_GRID_SPACING_PX)
            .ceil()
            .max(0.0) as usize)
            .min(max_row);

        if col_start > col_end || row_start > row_end {
            continue;
        }

        for row in row_start..=row_end {
            let row_offset = row * dot_grid.cols;
            for col in col_start..=col_end {
                let cell_idx = row_offset + col;
                if tracker.marks[cell_idx] == gen_tag {
                    continue;
                }
                tracker.marks[cell_idx] = gen_tag;

                let Some(dot) = dot_grid.dot_at(col, row) else {
                    continue;
                };
                if dot.grid_y > max_paint_y || dot.halftone_coverage > 0.92 {
                    continue;
                }

                let base_pos = Vec2::new(f64::from(dot.grid_x), f64::from(dot.grid_y));
                let mut disp = Vec2::default();
                let mut ripple_boost = 0.0_f64;
                let mut best_ripple_energy = 0.0_f64;
                let mut tint = NodeStatus::Neutral;
                for ripple in ripples {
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
                // 在途星点邻近点阵微亮尾迹（对齐 HTML 原型 `wakes`：d < 20px 时柔和轻推并微亮附近宇宙点阵）
                for route in routes {
                    if route.head_inside_core {
                        continue;
                    }
                    let wx = base_pos.x - route.head_position.x;
                    let wy = base_pos.y - route.head_position.y;
                    let d2 = wx * wx + wy * wy;
                    if d2 < 400.0 {
                        let d = d2.sqrt().max(1.0);
                        let dim_w = if route.phase == RoutePhase::SpiralToTool && !route.head_front
                        {
                            0.5
                        } else {
                            1.0
                        };
                        let e = (1.0 - d / 20.0).powi(2) * dim_w * 0.42;
                        disp.x += (wx / d) * e * 1.8;
                        disp.y += (wy / d) * e * 1.8;
                        ripple_boost += e;
                        if route.status != NodeStatus::Neutral && e > best_ripple_energy {
                            best_ripple_energy = e;
                            tint = route.status;
                        }
                    }
                }
                if ripple_boost <= 1e-4 {
                    continue;
                }

                let fade_out = (1.0 - dot.halftone_coverage).clamp(0.0, 1.0);
                let core_a = dot.core_alpha;
                let color = match tint {
                    NodeStatus::Neutral => {
                        let boosted = (dot.base_alpha
                            + base_alpha * (ripple_boost as f32) * 1.55 * core_a * fade_out)
                            .clamp(0.0, 0.72);
                        base_dot.alpha(boosted)
                    }
                    status => {
                        let s_color = status_color(status, colors, base_dot);
                        let ripple_alpha = ((base_alpha * 1.25
                            + (ripple_boost as f32 * 1.40 * core_a).max(0.0) * 0.36)
                            * fade_out)
                            .clamp(0.0, 0.68);
                        s_color.alpha(ripple_alpha)
                    }
                };
                if color.a < 0.015 {
                    continue;
                }
                let side = if ripple_boost > 0.40 {
                    2.0_f64
                } else if ripple_boost > 0.16 {
                    f64::from(dot.base_size_px).max(1.5)
                } else {
                    f64::from(dot.base_size_px)
                };
                let pos = Vec2::new(
                    snap_to_device_pixel(f64::from(dot.lensed_x) + disp.x, ctx.scale_factor),
                    snap_to_device_pixel(f64::from(dot.lensed_y) + disp.y, ctx.scale_factor),
                );
                let rect = square_bounds_centered(origin, pos, side);
                window.paint_quad(fill(rect, color));
                emitted_quads += 1;
            }
        }
    }

    emitted_quads
}
