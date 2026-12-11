//! 画布文字排版缓存（16 阶 Alpha 量化 + LRU 淘汰）与 8 向字形轮廓背衬（`textHalo`）渲染。

use std::collections::HashMap;

use gpui_kit::{
    App, Font, FontWeight, Hsla, Pixels, Point, Rgba, ShapedLine, SharedString, TextAlign, TextRun,
    Window, font, px,
};

use crate::orrery::Vec2;

use super::PaintCtx;
use super::format::{sample_backdrop_color, to_window_pt};

/// 画布排版文字缓存上限（采用 LRU 分批淘汰，避免淡入淡出期间整表清空抖动）。
const MAX_TEXT_CACHE_ENTRIES: usize = 512;

/// 画布排版文字缓存键（避免 60–120Hz 逐帧重复二分 `shape_line`）。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct TextCacheKey {
    text: String,
    max_width_px: i32,
    family_tag: u8,
    font_size_tenths: i32,
    weight_num: u16,
    color_rgba_bits: u32,
    scale_hundredths: i32,
}

/// 带 16 阶 Alpha 量化与 LRU 淘汰的画布文字排版缓存（避免淡入淡出时清空热标签）。
pub(super) struct ShapedTextCache {
    entries: HashMap<TextCacheKey, (u64, ShapedLine)>,
    access_seq: u64,
}

impl Default for ShapedTextCache {
    fn default() -> Self {
        Self {
            entries: HashMap::with_capacity(128),
            access_seq: 0,
        }
    }
}

impl ShapedTextCache {
    fn get_or_insert_with(
        &mut self,
        key: TextCacheKey,
        build: impl FnOnce() -> ShapedLine,
    ) -> &ShapedLine {
        self.access_seq = self.access_seq.wrapping_add(1);
        let seq = self.access_seq;
        if let Some((last_used, _)) = self.entries.get_mut(&key) {
            *last_used = seq;
            return &self
                .entries
                .get(&key)
                .expect("cached shaped line present")
                .1;
        }
        if self.entries.len() >= MAX_TEXT_CACHE_ENTRIES {
            self.evict_oldest_quarter();
        }
        let shaped = build();
        self.entries.insert(key.clone(), (seq, shaped));
        &self
            .entries
            .get(&key)
            .expect("just inserted shaped line in cache")
            .1
    }

    fn evict_oldest_quarter(&mut self) {
        let count = self.entries.len();
        if count == 0 {
            return;
        }
        let mut stamps: Vec<u64> = self.entries.values().map(|(ts, _)| *ts).collect();
        let drop_n = (count / 4).max(1);
        let (_, pivot, _) = stamps.select_nth_unstable(drop_n - 1);
        let cutoff = *pivot;
        self.entries.retain(|_, (ts, _)| *ts > cutoff);
    }

    #[cfg(test)]
    pub(super) fn len(&self) -> usize {
        self.entries.len()
    }
}

/// 画布文字排版样式参数束（消除跨层重复传参）。
#[derive(Clone)]
pub(super) struct CanvasTextStyle {
    pub(super) family: SharedString,
    pub(super) family_tag: u8,
    pub(super) font_size_px: f32,
    pub(super) weight: FontWeight,
    pub(super) color: Hsla,
    pub(super) max_width: f64,
    pub(super) scale_factor: f64,
}

/// 单次画布文字绘制描述（位置、文本、对齐与排版样式）。
pub(super) struct TextDraw<'a> {
    pub(super) pos: Vec2,
    pub(super) text: &'a str,
    pub(super) align: TextAlign,
    pub(super) style: CanvasTextStyle,
}

/// 将颜色量化为稳定缓存键（Alpha 量化为 16 阶，避免淡入淡出期间击穿整个排版缓存）并返回对应量化色值。
#[inline]
pub(super) fn quantize_color_for_cache(c: Hsla) -> (u32, Hsla) {
    let rgba: Rgba = c.into();
    let r = (rgba.r.clamp(0.0, 1.0) * 255.0).round() as u32;
    let g = (rgba.g.clamp(0.0, 1.0) * 255.0).round() as u32;
    let b = (rgba.b.clamp(0.0, 1.0) * 255.0).round() as u32;
    let a_step = (rgba.a.clamp(0.0, 1.0) * 16.0).round() as u32;
    let bits = (r << 24) | (g << 16) | (b << 8) | a_step;
    let quantized_alpha = (a_step as f32) / 16.0;
    (bits, c.alpha(quantized_alpha))
}

pub(super) fn get_or_shape_cached<'a>(
    cache: &'a mut ShapedTextCache,
    text: &str,
    style: &CanvasTextStyle,
    window: &Window,
) -> &'a ShapedLine {
    let (color_rgba_bits, quantized_color) = quantize_color_for_cache(style.color);
    let key = TextCacheKey {
        text: text.to_owned(),
        max_width_px: if style.max_width > 0.0 {
            style.max_width.round() as i32
        } else {
            0
        },
        family_tag: style.family_tag,
        font_size_tenths: (style.font_size_px * 10.0).round() as i32,
        weight_num: style.weight.0 as u16,
        color_rgba_bits,
        scale_hundredths: (style.scale_factor * 100.0).round() as i32,
    };
    cache.get_or_insert_with(key, || {
        if style.max_width > 0.0 {
            shape_canvas_text_truncated(text, style, quantized_color, window)
        } else {
            shape_canvas_text(text, style, quantized_color, window)
        }
    })
}

pub(super) fn measure_cached_text_width(
    cache: &mut ShapedTextCache,
    text: &str,
    style: &CanvasTextStyle,
    window: &Window,
) -> f64 {
    let line = get_or_shape_cached(cache, text, style, window);
    f64::from(line.width())
}

/// 绘制带紧贴字形笔画的 8 向轮廓背衬（等价于 HTML Canvas `strokeText`，零矩形底块遮挡动效与星芒）。
pub(super) fn paint_text_with_halo(
    ctx: &PaintCtx<'_>,
    cache: &mut ShapedTextCache,
    draw: &TextDraw<'_>,
    halo_alpha: f32,
    window: &mut Window,
    cx: &mut App,
) -> f64 {
    let w = measure_cached_text_width(cache, draw.text, &draw.style, window);
    let h = f64::from(draw.style.font_size_px) * 1.25;
    let draw_x = match draw.align {
        TextAlign::Left => draw.pos.x,
        TextAlign::Center => draw.pos.x - w * 0.5,
        TextAlign::Right => draw.pos.x - w,
    };
    let line_h = px((draw.style.font_size_px * 1.4).round());

    // 先以局部视场采样色在 8 个微偏移点绘制字形轮廓（仅保护字形笔画本身，字周与星芒 100% 透明通透）
    if halo_alpha > 0.02 && w > 0.5 {
        let center_sample = Vec2::new(draw_x + w * 0.5, draw.pos.y + h * 0.5);
        let halo_col = sample_backdrop_color(ctx.bounds, ctx.palette, center_sample)
            .alpha((0.62 * halo_alpha).clamp(0.0, 0.72));
        let mut halo_style = draw.style.clone();
        halo_style.color = halo_col;
        let halo_shaped = get_or_shape_cached(cache, draw.text, &halo_style, window);
        const HALO_OFFSETS: [(f64, f64); 8] = [
            (-1.2, 0.0),
            (1.2, 0.0),
            (0.0, -1.2),
            (0.0, 1.2),
            (-0.85, -0.85),
            (0.85, -0.85),
            (-0.85, 0.85),
            (0.85, 0.85),
        ];
        for (ox, oy) in HALO_OFFSETS {
            let _ = halo_shaped.paint(
                to_window_pt(ctx.bounds.origin, Vec2::new(draw_x + ox, draw.pos.y + oy)),
                line_h,
                TextAlign::Left,
                None,
                window,
                cx,
            );
        }
    }

    let shaped = get_or_shape_cached(cache, draw.text, &draw.style, window);
    let _ = shaped.paint(
        to_window_pt(ctx.bounds.origin, Vec2::new(draw_x, draw.pos.y)),
        line_h,
        TextAlign::Left,
        None,
        window,
        cx,
    );
    w
}

pub(super) fn paint_cached_text(
    origin: Point<Pixels>,
    cache: &mut ShapedTextCache,
    draw: &TextDraw<'_>,
    window: &mut Window,
    cx: &mut App,
) -> f64 {
    let shaped = get_or_shape_cached(cache, draw.text, &draw.style, window);
    let w = f64::from(shaped.width());
    let draw_x = match draw.align {
        TextAlign::Left => draw.pos.x,
        TextAlign::Center => draw.pos.x - w * 0.5,
        TextAlign::Right => draw.pos.x - w,
    };
    let line_h = px((draw.style.font_size_px * 1.4).round());
    let _ = shaped.paint(
        to_window_pt(origin, Vec2::new(draw_x, draw.pos.y)),
        line_h,
        TextAlign::Left,
        None,
        window,
        cx,
    );
    w
}

fn shape_canvas_text(
    text: &str,
    style: &CanvasTextStyle,
    color: Hsla,
    window: &Window,
) -> ShapedLine {
    let mut f: Font = font(style.family.clone());
    f.weight = style.weight;
    let run = TextRun {
        len: text.len(),
        font: f,
        color,
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    window.text_system().shape_line(
        SharedString::from(text.to_owned()),
        px(style.font_size_px),
        &[run],
        None,
    )
}

fn shape_canvas_text_truncated(
    text: &str,
    style: &CanvasTextStyle,
    color: Hsla,
    window: &Window,
) -> ShapedLine {
    let full = shape_canvas_text(text, style, color, window);
    if style.max_width <= 0.0 || f64::from(full.width()) <= style.max_width {
        return full;
    }

    let char_ends: Vec<usize> = text
        .char_indices()
        .map(|(ix, ch)| ix + ch.len_utf8())
        .collect();
    let mut lo = 0usize;
    let mut hi = char_ends.len();
    let mut best = shape_canvas_text("…", style, color, window);

    while lo < hi {
        let mid = lo + (hi - lo).div_ceil(2);
        let prefix = text[..char_ends[mid - 1]].trim_end();
        let candidate = format!("{prefix}…");
        let shaped = shape_canvas_text(&candidate, style, color, window);
        if f64::from(shaped.width()) <= style.max_width {
            best = shaped;
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }

    best
}
