//! 天体仪纯函数几何、色值与读数格式化辅助（无副作用、零裸 hex/rgb、零 glow/blur）。

use std::f64::consts::PI;

use gpui_kit::{Bounds, Hsla, PathBuilder, Pixels, Point, Rgba, point, px, size};

use crate::orrery::{NodeStatus, OrreryPalette, RgbaColor, Vec2, VernierSpring};
use crate::tokens::{ColorTokens, ThemeMode};

/// 游标刻度尺总刻度数（24 格，每 6 格一主刻度，总宽 93.5px 稳妥落入 176px 实面内）。
pub(super) const VERNIER_TICK_COUNT: usize = 24;

/// 游标刻度尺主刻度间隔（每 6 格一主刻度）。
pub(super) const VERNIER_MAJOR_EVERY: usize = 6;

/// 三次贝塞尔曲线拟合四分之一圆/椭圆的经典控制点系数 `4/3 * (√2 - 1)`。
const ELLIPSE_KAPPA: f64 = 0.552_284_749_830_793_6;

#[inline]
pub(super) fn rgba_to_hsla(c: RgbaColor) -> Hsla {
    Hsla::from(Rgba {
        r: c.r,
        g: c.g,
        b: c.b,
        a: c.a,
    })
}

#[cfg(test)]
#[inline]
pub(super) fn lerp_rgba(a: RgbaColor, b: RgbaColor, t: f32) -> RgbaColor {
    let t = t.clamp(0.0, 1.0);
    RgbaColor::new(
        a.r + (b.r - a.r) * t,
        a.g + (b.g - a.g) * t,
        a.b + (b.b - a.b) * t,
        a.a + (b.a - a.a) * t,
    )
}

#[inline]
pub(super) fn status_color(status: NodeStatus, colors: &ColorTokens, fallback: Hsla) -> Hsla {
    match status {
        NodeStatus::Neutral => fallback,
        NodeStatus::Live => colors.live,
        NodeStatus::Warn => colors.warn,
        NodeStatus::Err => colors.err,
    }
}

#[inline]
pub(super) fn to_window_pt(origin: Point<Pixels>, v: Vec2) -> Point<Pixels> {
    point(origin.x + px(v.x as f32), origin.y + px(v.y as f32))
}

#[inline]
pub(super) fn square_bounds_centered(
    origin: Point<Pixels>,
    center: Vec2,
    side_px: f64,
) -> Bounds<Pixels> {
    let half = (side_px * 0.5) as f32;
    let side = side_px as f32;
    Bounds::new(
        point(
            origin.x + px(center.x as f32 - half),
            origin.y + px(center.y as f32 - half),
        ),
        size(px(side), px(side)),
    )
}

#[inline]
pub(super) fn sanitize_non_negative_tps(tps: f64) -> f64 {
    if tps.is_finite() && tps > 0.0 {
        tps
    } else {
        0.0
    }
}

/// 判定当前游标是否承载有效 TPS 读数（与 HTML 原型 `zenpie-orrery.html:2950-2953` 一致：
/// 读数 `<= 0` 且处于静止或目标 `<= 0` 时返回 `false`，显示 `'—'` 且零刻度点亮）。
#[inline]
pub(crate) fn has_tps_reading(spring: &VernierSpring) -> bool {
    let display = spring.display_value();
    !(display <= 0.0 && (spring.is_settled() || spring.target() <= 0.0))
}

/// 格式化 TPS 主读数：
/// - `<= 0.0`（空载/未接管 Agent 如 `dsh`）：显示 `'—'`（与 HTML 原型一致）；
/// - `>= 1_000_000`（或四舍五入达 1000.0K）：紧凑 `1.0M` 格式；
/// - `>= 10_000`：紧凑 `10.0K` / `999.9K` 格式，绝不撑破 176px 实面；
/// - `>= 1_000`：千分位逗号 `1,234`；
/// - `< 1_000`：整数或一位小数。
pub(crate) fn format_tps_readout(spring: &VernierSpring) -> String {
    if !has_tps_reading(spring) {
        return "—".to_owned();
    }
    let val = spring.display_value().max(0.0);
    let target = spring.target().max(0.0);
    if val >= 999_950.0 {
        return format!("{:.1}M", val / 1_000_000.0);
    }
    if val >= 10_000.0 {
        return format!("{:.1}K", val / 1_000.0);
    }
    let use_integer = target >= 10.0 || (target - target.round()).abs() < 0.05;
    if use_integer {
        let rounded = val.round() as u64;
        if rounded >= 1_000 {
            format_u64_with_commas(rounded)
        } else {
            format!("{rounded}")
        }
    } else {
        format!("{val:.1}")
    }
}

/// 格式化调用日志第 4 列耗时：`< 10_000ms` 显示 `XXms`，`>= 10_000ms` 转为紧凑秒（`12.5s`、`30.0s`），永不截断数字。
pub(crate) fn format_call_latency(latency_ms: u64) -> String {
    if latency_ms >= 10_000 {
        format!("{:.1}s", (latency_ms as f64) / 1000.0)
    } else {
        format!("{latency_ms}ms")
    }
}

/// 格式化 KPI 首字延迟读数：`< 10_000ms` 显示 `XXms`，`>= 10_000ms` 显示紧凑 `XX.Xs`（遵循 DESIGN.md 数值单位紧贴规范）。
pub(crate) fn format_ttft_readout(ttft_ms: u64) -> String {
    if ttft_ms >= 10_000 {
        format!("{:.1}s", (ttft_ms as f64) / 1000.0)
    } else {
        format!("{ttft_ms}ms")
    }
}

/// 精简调用日志第 3 列模型标识：剥离常见供应商路径前缀（`anthropic/`、`openai/` 等）、
/// 冗余家族前缀（`claude-`）及尾部日期后缀（`-20250929`、`-2025-05-14`、`@20250219`），
/// 优先通过消除重复信息释放宽度，最后才回退省略号截断。
pub(crate) fn compact_call_target_label(raw: &str, is_tool: bool) -> String {
    let trimmed = raw.trim();
    if is_tool || trimmed.is_empty() {
        return trimmed.to_owned();
    }

    // 1. 剥离任意 `vendor/` 路径前缀（例如 `anthropic/`、`openai/`、`openrouter/anthropic/`）
    let mut s = match trimmed.rsplit_once('/') {
        Some((_, tail)) if !tail.is_empty() => tail,
        _ => trimmed,
    };

    // 2. 剥离冗余 `claude-` 前缀（对齐 hero-light.png 的 `opus-4-6` / `sonnet-4-6`），
    //    先校验 UTF-8 字符边界，避免多字节中文/Emoji 模型名触发切片 panic
    if s.len() > 7 && s.is_char_boundary(7) && s[..7].eq_ignore_ascii_case("claude-") {
        s = &s[7..];
    }

    // 3. 剥离尾部日期后缀：`-YYYYMMDD`、`@YYYYMMDD` 或 `-YYYY-MM-DD`
    s = strip_trailing_model_date(s);

    if s.is_empty() {
        trimmed.to_owned()
    } else {
        s.to_owned()
    }
}

fn strip_trailing_model_date(s: &str) -> &str {
    let bytes = s.as_bytes();
    // `-YYYY-MM-DD` (11 bytes)
    if bytes.len() > 11 {
        let cut = bytes.len() - 11;
        let tail = &bytes[cut..];
        if s.is_char_boundary(cut)
            && tail[0] == b'-'
            && tail[1..5].iter().all(u8::is_ascii_digit)
            && tail[5] == b'-'
            && tail[6..8].iter().all(u8::is_ascii_digit)
            && tail[8] == b'-'
            && tail[9..11].iter().all(u8::is_ascii_digit)
            && &tail[1..3] == b"20"
        {
            return &s[..cut];
        }
    }
    // `-YYYYMMDD` or `@YYYYMMDD` (9 bytes)
    if bytes.len() > 9 {
        let cut = bytes.len() - 9;
        let tail = &bytes[cut..];
        if s.is_char_boundary(cut)
            && (tail[0] == b'-' || tail[0] == b'@')
            && tail[1..9].iter().all(u8::is_ascii_digit)
            && &tail[1..3] == b"20"
        {
            return &s[..cut];
        }
    }
    s
}

/// 根据归一化比例计算 24 格游标的尖端刻度索引；无有效读数（`None`）时返回 `None`（零点亮）。
#[inline]
pub(crate) fn vernier_tip_index(ratio: Option<f64>) -> Option<usize> {
    let ratio = ratio?;
    if !ratio.is_finite() {
        return None;
    }
    let max_ix = VERNIER_TICK_COUNT.saturating_sub(1);
    let clamped = ratio.clamp(0.0, 1.0);
    Some(((clamped * (max_ix as f64)).round() as usize).min(max_ix))
}

fn format_u64_with_commas(n: u64) -> String {
    let digits = n.to_string();
    let len = digits.len();
    let mut out = String::with_capacity(len + len / 3);
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (len - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

#[inline]
pub(super) fn light_weight_boost(mode: ThemeMode) -> f32 {
    match mode {
        ThemeMode::Dark => 1.0,
        ThemeMode::Light => 1.18,
    }
}

#[inline]
pub(super) fn smoothstep_f64(edge0: f64, edge1: f64, x: f64) -> f64 {
    let denom = edge1 - edge0;
    if denom.abs() < 1e-12 {
        return if x >= edge1 { 1.0 } else { 0.0 };
    }
    let t = ((x - edge0) / denom).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// 计算姿态切换折展箭头的连续旋转角（弧度）：展开态 `m = 0` 为 `0`（向上），操作态 `m = 1` 为 `π`（向下）。
#[inline]
pub(crate) fn pose_chevron_angle_rad(morph_m: f64) -> f64 {
    if !morph_m.is_finite() {
        return 0.0;
    }
    morph_m.clamp(0.0, 1.0) * PI
}

/// 生成绕 `center` 连续旋转 `angle_rad` 的 2 段折展箭头顶点 `[左翼, 顶点, 右翼]`（适配 `14×14px` 画布、`1.5px` 描边）。
#[inline]
pub(crate) fn rotated_chevron_points(center: Vec2, angle_rad: f64) -> [Vec2; 3] {
    let (sin_a, cos_a) = angle_rad.sin_cos();
    let base = [
        Vec2::new(-3.5, 1.75),
        Vec2::new(0.0, -1.75),
        Vec2::new(3.5, 1.75),
    ];
    base.map(|p| {
        Vec2::new(
            center.x + p.x * cos_a - p.y * sin_a,
            center.y + p.x * sin_a + p.y * cos_a,
        )
    })
}

/// 在给定局部坐标处采样精确的椭圆视场底色（供 `textHalo` 无痕擦除背衬使用）。
pub(super) fn sample_backdrop_color(
    bounds: Bounds<Pixels>,
    palette: &OrreryPalette,
    local_pos: Vec2,
) -> Hsla {
    let w = f64::from(bounds.size.width).max(1.0);
    let h = f64::from(bounds.size.height).max(1.0);
    rgba_to_hsla(palette.sample_backdrop_rgba_uv(local_pos.x / w, local_pos.y / h))
}

/// 用四段三次贝塞尔构造闭合椭圆填充路径。
pub(super) fn build_filled_ellipse(
    center: Point<Pixels>,
    rx: f64,
    ry: f64,
) -> Option<gpui_kit::Path> {
    if rx <= 0.25 || ry <= 0.25 {
        return None;
    }
    let cx = f64::from(center.x);
    let cy = f64::from(center.y);
    let kx = rx * ELLIPSE_KAPPA;
    let ky = ry * ELLIPSE_KAPPA;

    let pt = |x: f64, y: f64| point(px(x as f32), px(y as f32));
    let mut builder = PathBuilder::fill();
    builder.move_to(pt(cx + rx, cy));
    builder.cubic_bezier_to(pt(cx, cy - ry), pt(cx + rx, cy - ky), pt(cx + kx, cy - ry));
    builder.cubic_bezier_to(pt(cx - rx, cy), pt(cx - kx, cy - ry), pt(cx - rx, cy - ky));
    builder.cubic_bezier_to(pt(cx, cy + ry), pt(cx - rx, cy + ky), pt(cx - kx, cy + ry));
    builder.cubic_bezier_to(pt(cx + rx, cy), pt(cx + kx, cy + ry), pt(cx + rx, cy + ky));
    builder.close();
    builder.build().ok()
}
