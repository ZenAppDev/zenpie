//! ZenPie 基础 UI 组件库（严格对齐 `DESIGN.md` Components 节）。
//!
//! 硬约束：
//! - 不出现裸 hex/rgb 字面量，所有色值与尺寸均从 `crate::theme::zp_tokens(cx)` 读取；
//! - 按钮保持原生桌面默认箭头光标，不使用手型光标；
//! - 列表与循环元素必须使用业务域稳定 `ElementId`；
//! - 严禁 `unsafe` 与 `.unwrap()`。

use std::cell::{Cell, RefCell};
use std::fmt;
use std::rc::Rc;
use std::sync::OnceLock;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use gpui_kit::base::{
    Button as BaseButton, Checkbox as BaseCheckbox, CheckboxIndicator as BaseCheckboxIndicator,
    Easing, ElementExt as _, Popover as BasePopover, Presence, StyledExt as _, TooltipDefaults,
    Transition, transition,
};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::scroll::Scrollbar;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Icon, IconName, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    Anchor, AnyElement, App, Axis, Bounds, BoxShadow, ClickEvent, ElementId, Entity,
    Focusable as _, Font, FontFeatures, FontStyle, Global, Hsla, InteractiveElement as _,
    IntoElement, MouseButton, ParentElement as _, Pixels, RenderOnce, Rgba, Role, ScrollHandle,
    SharedString, StatefulInteractiveElement as _, StyleRefinement, Styled, TestSupportExt as _,
    TextRun, Toggled, Window, canvas, div, fill, linear_color_stop, linear_gradient, point, px,
    size, svg,
};

use crate::theme::{ZpTextStyled as _, tabular_nums_features, zp_fonts, zp_tokens};
use crate::tokens::{TypeRole, px_to_rems};

type ClickHandler = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>;
type SelectHandler = Rc<dyn Fn(&SharedString, &mut Window, &mut App)>;

/// 键盘聚焦内描边投影（1.5px inset `BoxShadow`，不改变控件盒模型尺寸，且仅在键盘聚焦时显现）。
#[inline]
fn inset_focus_shadow(color: Hsla, width: Pixels) -> Vec<BoxShadow> {
    vec![
        BoxShadow::new(px(0.0), px(0.0), color)
            .blur_radius(px(0.0))
            .spread_radius(width)
            .inset(),
    ]
}

/// 主按钮（`Primary`）键盘聚焦外环投影：先以 `1.5px` 表面色隔开，再描 `1.5px` 高对比外环，
/// 确保浅色模式下黑色主按钮落于白色 `slab` 上仍具备清晰 WCAG 焦点轮廓。
#[inline]
fn primary_focus_shadow(gap_color: Hsla, ring_color: Hsla, width: Pixels) -> Vec<BoxShadow> {
    let gap = px(1.5);
    vec![
        BoxShadow::new(px(0.0), px(0.0), gap_color)
            .blur_radius(px(0.0))
            .spread_radius(gap),
        BoxShadow::new(px(0.0), px(0.0), ring_color)
            .blur_radius(px(0.0))
            .spread_radius(gap + width),
    ]
}

/// 计算当前视口下的响应式抽屉宽度：宽屏采用标准 `468px`（按 `rem` 缩放），
/// 当视口宽度 `< 1100px` 时收束为 `min(drawer_width, max(360px, viewport_w * 0.44))`。
#[inline]
pub(crate) fn responsive_drawer_width(window: &Window, cx: &App) -> Pixels {
    let tokens = zp_tokens(cx);
    let base_w = tokens.layout.drawer_width.to_pixels(window.rem_size());
    let viewport_w = f32::from(window.viewport_size().width);
    if viewport_w > 0.0 && viewport_w < 1100.0 {
        px((viewport_w * 0.44).max(360.0)).min(base_w)
    } else {
        base_w
    }
}

/// 浮层沿触发方向展开的标准位移量（下方弹出 `-6px → 0`，向上翻转 `+6px → 0`）。
pub(crate) const POPOVER_SLIDE_OFFSET_PX: f32 = 6.0;

/// 进场透明度领先位移完成的时间占比（前 60% 内达到 `1.0`，避免半透明残影）。
pub(crate) const OPACITY_LEADS_MOTION_FRACTION: f32 = 0.6;

/// 计算同心嵌套内圆角（`inner_r = max(floor, outer_r - padding)`，规范下限 `4px`）。
#[inline]
pub(crate) fn concentric_inner_radius(outer: Pixels, padding: Pixels, floor: Pixels) -> Pixels {
    (outer - padding).max(floor)
}

/// 透明度领先位移映射：在进场前 60% 进度内线性抵达 `1.0`，使内容在落稳前即锐利可读。
#[inline]
pub(crate) fn opacity_leads_motion(progress: f32) -> f32 {
    (progress / OPACITY_LEADS_MOTION_FRACTION).clamp(0.0, 1.0)
}

/// 小浮层与提示条退场曲线（强 `ease-out`，快于进场且零回弹）。
#[inline]
pub(crate) fn crisp_exit_easing() -> Easing {
    Easing::cubic_bezier(0.23, 1.0, 0.32, 1.0).unwrap_or(Easing::EaseOut)
}

/// 应用级 Tooltip 预热与按压抑制状态（跨 `ZpButton` / `OverflowTooltipText` / `AgentStrip` 共享）。
///
/// 遵循 Emil Kowalski Tooltip 交互规范：
/// - 首次悬停沿用全局 `TooltipDefaults::show_delay`（500ms）；
/// - 一旦某个提示已展示并在 `grace_period`（300ms）内移至相邻控件，立即以 `0ms` 展示；
/// - 按下鼠标左键或触发点击后重置预热态，避免点击反馈与提示气泡重叠。
#[derive(Default)]
struct ZpTooltipWarmup {
    active: bool,
    last_left: Option<Instant>,
}

impl Global for ZpTooltipWarmup {}

/// 返回当前应使用的 Tooltip 延迟（处于 300ms 预热宽限期内返回 `Duration::ZERO`）。
#[inline]
pub(crate) fn zp_tooltip_delay(cx: &App) -> Duration {
    let defaults = TooltipDefaults::global(cx);
    let grace = defaults.grace_period();
    if let Some(warmup) = cx.try_global::<ZpTooltipWarmup>()
        && (warmup.active || warmup.last_left.is_some_and(|t| t.elapsed() <= grace))
    {
        return Duration::ZERO;
    }
    defaults.show_delay()
}

/// 标记某个 Tooltip 已实际构建展示，开启相邻控件的 300ms 预热宽限窗口。
#[inline]
pub(crate) fn zp_tooltip_mark_shown(cx: &mut App) {
    let warmup = cx.default_global::<ZpTooltipWarmup>();
    warmup.active = true;
    warmup.last_left = Some(Instant::now());
}

/// 指针离开带 Tooltip 的控件时刷新 300ms 预热宽限计时。
#[inline]
pub(crate) fn zp_tooltip_mark_left(cx: &mut App) {
    let warmup = cx.default_global::<ZpTooltipWarmup>();
    if warmup.active {
        warmup.active = false;
        warmup.last_left = Some(Instant::now());
    }
}

/// 按压或点击控件时立即清除 Tooltip 预热状态，防止后续交互闪出冗余提示。
#[inline]
pub(crate) fn zp_tooltip_suppress(cx: &mut App) {
    let warmup = cx.default_global::<ZpTooltipWarmup>();
    warmup.active = false;
    warmup.last_left = None;
}

/// 微小控件（勾选框对勾）触感微弹曲线（轻微过冲后落稳，不用于抽屉与大表面）。
#[inline]
pub(crate) fn tactile_pop_easing() -> Easing {
    Easing::cubic_bezier(0.34, 1.45, 0.64, 1.0).unwrap_or(Easing::EaseOut)
}

/// 按强度缩放一组投影的透明度（避免半透明淡入期间投影穿透底面形成暗块）。
#[inline]
fn scale_shadows(shadows: &[BoxShadow], strength: f32) -> Vec<BoxShadow> {
    let factor = strength.clamp(0.0, 1.0);
    shadows
        .iter()
        .cloned()
        .map(|mut s| {
            s.color.a *= factor;
            s
        })
        .collect()
}

/// 在 sRGB 空间对两种颜色做平滑插值，避免灰度/透明色在 HSLA 色相环上产生意外色偏。
///
/// 当 `t <= 0.0` 或 `t >= 1.0` 时直接返回原色，保证端点零浮点漂移。
#[inline]
pub(crate) fn smooth_lerp_hsla(from: Hsla, to: Hsla, t: f32) -> Hsla {
    let t = t.clamp(0.0, 1.0);
    if t <= 0.0 {
        return from;
    }
    if t >= 1.0 {
        return to;
    }
    let a = from.to_rgb();
    let b = to.to_rgb();
    Hsla::from(Rgba {
        r: a.r + (b.r - a.r) * t,
        g: a.g + (b.g - a.g) * t,
        b: a.b + (b.b - a.b) * t,
        a: a.a + (b.a - a.a) * t,
    })
}

/// 驱动固定短列表（`<= 10` 项）与顶栏控件的 `120ms ease-out` 悬停进度（`0.0..=1.0`）。
///
/// 底层复用 `gpui_kit::base::transition`，自动遵循 `cx.reduce_motion()` 并在空闲态保持零帧开销。
/// 严禁用于 200+ 行虚拟列表（`uniform_list` / `v_virtual_list`），以免滚动期间分配过多 keyed state。
#[inline]
pub(crate) fn smooth_hover_progress(
    id: impl Into<ElementId>,
    hovered: bool,
    window: &mut Window,
    cx: &mut App,
) -> f32 {
    smooth_hover_progress_with_motion(id, hovered, false, window, cx)
}

/// 同 [`smooth_hover_progress`]，额外允许调用方显式覆写 `reduced_motion`（供 `AppShell` 等带测试覆写视图使用）。
#[inline]
pub(crate) fn smooth_hover_progress_with_motion(
    id: impl Into<ElementId>,
    hovered: bool,
    reduced_motion: bool,
    window: &mut Window,
    cx: &mut App,
) -> f32 {
    let target = if hovered { 1.0_f32 } else { 0.0_f32 };
    let tokens = zp_tokens(cx);
    let duration = if reduced_motion || cx.reduce_motion() {
        Duration::ZERO
    } else {
        tokens.motion.hover
    };
    transition(
        (id.into(), "smooth-hover-t"),
        target,
        Transition::new(duration).easing(tokens.motion.gpui_ease_out()),
        window,
        cx,
    )
    .clamp(0.0, 1.0)
}

/// 可复用平滑悬停句柄（专供 `<= 10` 项固定短列表、顶栏导航、按钮与 `MeterSegments`）。
///
/// 结合 `window.use_keyed_state` 与 `120ms ease-out` `transition`；未悬停时零动画帧消耗。
#[derive(Clone)]
pub(crate) struct SmoothHover {
    state: Entity<bool>,
    progress: f32,
}

impl SmoothHover {
    /// 读取当前归一化悬停进度（`0.0..=1.0`）。
    #[inline]
    pub(crate) fn progress(&self) -> f32 {
        self.progress
    }

    /// 返回可直接传给 `.on_hover(...)` 的状态更新闭包。
    pub(crate) fn on_hover(&self) -> impl Fn(&bool, &mut Window, &mut App) + 'static + use<> {
        let state = self.state.clone();
        move |hovered: &bool, _window, cx| {
            let next = *hovered;
            state.update(cx, |cur, cx| {
                if *cur != next {
                    *cur = next;
                    cx.notify();
                }
            });
        }
    }

    /// 在静止色与悬停色之间按当前 `120ms ease-out` 进度平滑插值。
    #[inline]
    pub(crate) fn lerp_color(&self, rest: Hsla, hovered: Hsla) -> Hsla {
        smooth_lerp_hsla(rest, hovered, self.progress)
    }

    /// 为半透明悬停叠层（如 `c.hover`）按当前进度缩放透明度，避免透明到暗灰的亮度跳变。
    #[inline]
    pub(crate) fn overlay_bg(&self, overlay: Hsla) -> Hsla {
        overlay.alpha(overlay.a * self.progress)
    }
}

/// 为固定短列表项或顶栏控件挂接 `120ms ease-out` 平滑悬停状态。
///
/// `enabled == false` 时（如已选中或禁用态）自动将目标拉回 `0.0`。
pub(crate) fn use_smooth_hover(
    id: impl Into<ElementId>,
    enabled: bool,
    window: &mut Window,
    cx: &mut App,
) -> SmoothHover {
    use_smooth_hover_with_motion(id, enabled, false, window, cx)
}

/// 同 [`use_smooth_hover`]，额外支持调用方传入 `reduced_motion` 覆写开关。
pub(crate) fn use_smooth_hover_with_motion(
    id: impl Into<ElementId>,
    enabled: bool,
    reduced_motion: bool,
    window: &mut Window,
    cx: &mut App,
) -> SmoothHover {
    let id = id.into();
    let state = window.use_keyed_state((id.clone(), "smooth-hover-flag"), cx, |_, _| false);
    let hovered = enabled && *state.read(cx);
    let progress = smooth_hover_progress_with_motion(id, hovered, reduced_motion, window, cx);
    SmoothHover { state, progress }
}

/// 语义状态色调（遵循 `The Status-Only Color Rule`，仅用于真实状态）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum StatusTone {
    /// 中性常规态。
    #[default]
    Neutral,
    /// 运行态 / 刚发生的真实事件。
    Live,
    /// 警示态（待同步、限流、配额偏低）。
    Warn,
    /// 错误态（冲突、失败、不可逆操作）。
    Err,
}

// ============================================================================
// 0. 空间约束与智能文本工具（The Last-Resort Truncation Rule）
// ============================================================================

/// 常见模型供应商与聚合路由路径前缀（`/` 或 Bedrock `.` 形式），用于消除重复展示噪声。
const KNOWN_VENDOR_PATH_PREFIXES: &[&str] = &[
    "anthropic",
    "openai",
    "google",
    "deepseek",
    "minimax",
    "openrouter",
    "zenmux",
    "zenpie",
    "mistral",
    "mistralai",
    "xai",
    "x-ai",
    "groq",
    "qwen",
    "moonshot",
    "moonshotai",
    "zhipu",
    "zhipuai",
    "ollama",
    "meta",
    "meta-llama",
    "bedrock",
    "vertex",
    "vertex-ai",
    "azure",
    "together",
    "fireworks",
    "perplexity",
    "cohere",
    "accounts",
    "models",
];

fn normalize_vendor_ctx(raw: &str) -> String {
    let trimmed = raw
        .trim()
        .trim_end_matches('/')
        .trim_end_matches('.')
        .to_ascii_lowercase();
    trimmed
        .strip_prefix("provider-")
        .unwrap_or(&trimmed)
        .to_owned()
}

fn segment_matches_vendor(segment: &str, ctx_vendor: Option<&str>) -> bool {
    let lower = segment.to_ascii_lowercase();
    if KNOWN_VENDOR_PATH_PREFIXES.contains(&lower.as_str()) {
        return true;
    }
    if let Some(ctx) = ctx_vendor {
        if lower == ctx {
            return true;
        }
        if let Some(first) = ctx.split('-').next()
            && !first.is_empty()
            && lower == first
        {
            return true;
        }
    }
    false
}

fn strip_ascii_prefix_ignore_case<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    if s.len() > prefix.len()
        && s.is_char_boundary(prefix.len())
        && s[..prefix.len()].eq_ignore_ascii_case(prefix)
    {
        Some(&s[prefix.len()..])
    } else {
        None
    }
}

fn is_valid_calendar_date(year: &[u8], month: &[u8], day: &[u8]) -> bool {
    if year.len() != 4 || month.len() != 2 || day.len() != 2 {
        return false;
    }
    if !year.iter().all(u8::is_ascii_digit)
        || !month.iter().all(u8::is_ascii_digit)
        || !day.iter().all(u8::is_ascii_digit)
    {
        return false;
    }
    let y = (u16::from(year[0] - b'0') * 1000)
        + (u16::from(year[1] - b'0') * 100)
        + (u16::from(year[2] - b'0') * 10)
        + u16::from(year[3] - b'0');
    let m = u16::from(month[0] - b'0') * 10 + u16::from(month[1] - b'0');
    let d = u16::from(day[0] - b'0') * 10 + u16::from(day[1] - b'0');
    (2000..=2099).contains(&y) && (1..=12).contains(&m) && (1..=31).contains(&d)
}

fn strip_trailing_model_date(mut s: &str) -> &str {
    loop {
        let bytes = s.as_bytes();
        // `-YYYY-MM-DD` / `@YYYY-MM-DD` (11 bytes)
        if bytes.len() > 11 {
            let split = bytes.len() - 11;
            let tail = &bytes[split..];
            if (tail[0] == b'-' || tail[0] == b'@')
                && tail[5] == b'-'
                && tail[8] == b'-'
                && is_valid_calendar_date(&tail[1..5], &tail[6..8], &tail[9..11])
                && s.is_char_boundary(split)
            {
                s = &s[..split];
                continue;
            }
        }
        // `-YYYYMMDD` / `@YYYYMMDD` (9 bytes)
        if bytes.len() > 9 {
            let split = bytes.len() - 9;
            let tail = &bytes[split..];
            if (tail[0] == b'-' || tail[0] == b'@')
                && is_valid_calendar_date(&tail[1..5], &tail[5..7], &tail[7..9])
                && s.is_char_boundary(split)
            {
                s = &s[..split];
                continue;
            }
        }
        break;
    }
    s
}

/// 精简模型标识展示噪声（`The Last-Resort Truncation Rule`）：
///
/// 1. 剥离共享供应商路径前缀（如 `anthropic/`、`openai/`、聚合路由段或匹配的池前缀）及 Bedrock 点分前缀；
/// 2. 当 `shared_vendor_prefix` 表明上下文已展示供应商图标时，剥离冗余家族前缀（如 `anthropic` 下的 `claude-`）；
/// 3. 剥离尾部日期后缀（`-20250929`、`-2025-05-14`、`@20250101`）；
/// 4. 完整保留可区分的模型核心名与版本号。
#[must_use]
pub fn strip_model_display_noise(model_id: &str, shared_vendor_prefix: Option<&str>) -> String {
    let trimmed = model_id.trim();
    if trimmed.is_empty() {
        return String::new();
    }

    let ctx_vendor = shared_vendor_prefix
        .map(normalize_vendor_ctx)
        .filter(|v| !v.is_empty());
    let ctx_ref = ctx_vendor.as_deref();

    let mut s = trimmed;

    // 1. 剥离匹配上下文或已知供应商/网关的路径前缀（支持多层如 `openrouter/anthropic/...`）
    while let Some((head, tail)) = s.split_once('/') {
        if !tail.is_empty() && segment_matches_vendor(head, ctx_ref) {
            s = tail;
        } else {
            break;
        }
    }

    // 剥离 Bedrock 风格点分供应商前缀（如 `anthropic.claude-opus-4-6`）
    if let Some((head, tail)) = s.split_once('.')
        && !tail.is_empty()
        && segment_matches_vendor(head, ctx_ref)
    {
        s = tail;
    }

    // 2. 当上下文已显示供应商图标时，剥离冗余家族前缀（保留 `gpt-` 等不可省略核心）
    if let Some(ctx) = ctx_ref {
        let mut stripped_family = false;
        let family_prefixes: &[&str] = if ctx.contains("anthropic") || ctx.contains("claude") {
            &["claude-", "anthropic-"]
        } else if ctx.contains("deepseek") {
            &["deepseek-"]
        } else if ctx.contains("minimax") {
            &["minimax-"]
        } else if ctx.contains("mistral") {
            &["mistral-"]
        } else if ctx.contains("qwen") {
            &["qwen-"]
        } else if ctx.contains("kimi") {
            &["kimi-"]
        } else if ctx.contains("gemini") {
            &["gemini-"]
        } else if ctx.contains("openai") {
            &["openai-"]
        } else if ctx.contains("google") {
            &["google-"]
        } else if ctx.contains("zhipu") {
            &["zhipu-"]
        } else if ctx.contains("xai") {
            &["xai-"]
        } else {
            &[]
        };

        for prefix in family_prefixes {
            if let Some(rest) = strip_ascii_prefix_ignore_case(s, prefix)
                && !rest.is_empty()
            {
                s = rest;
                stripped_family = true;
                break;
            }
        }

        if !stripped_family {
            let direct = format!("{ctx}-");
            if let Some(rest) = strip_ascii_prefix_ignore_case(s, &direct)
                && !rest.is_empty()
            {
                s = rest;
            }
        }
    }

    // 3. 剥离尾部日期后缀（`-20250929`、`-2025-05-14`、`@20250101`）
    s = strip_trailing_model_date(s);

    if s.is_empty() {
        trimmed.to_owned()
    } else {
        s.to_owned()
    }
}

fn middle_truncate_preserving_tail(text: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= max_chars {
        return text.to_owned();
    }
    if max_chars == 1 {
        return "…".to_owned();
    }
    let budget = max_chars - 1;
    // 优先保护文件名后缀与扩展名（至少分配约 2/3 预算给尾部）
    let head_len = if budget >= 4 { budget / 3 } else { 0 };
    let tail_len = budget - head_len;
    let mut out = String::with_capacity(text.len());
    for &ch in &chars[..head_len] {
        out.push(ch);
    }
    out.push('…');
    for &ch in &chars[chars.len() - tail_len..] {
        out.push(ch);
    }
    out
}

/// 头部 / 中部智能路径截断：优先保留 `~/` 或 `…/` 与末两级目录和完整文件名（如 `…/opencode/opencode.json`），
/// 绝不在末尾硬切文件名。
#[must_use]
pub fn smart_truncate_path(path: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    if path.chars().count() <= max_chars {
        return path.to_owned();
    }
    if max_chars == 1 {
        return "…".to_owned();
    }

    let sep = if path.contains('\\') && !path.contains('/') {
        '\\'
    } else {
        '/'
    };
    let (home_anchor, rest) = if let Some(stripped) = path.strip_prefix("~/") {
        (Some(format!("~{sep}")), stripped)
    } else if let Some(stripped) = path.strip_prefix("~\\") {
        (Some(format!("~{sep}")), stripped)
    } else {
        (None, path)
    };

    let segs: Vec<&str> = rest.split(sep).filter(|s| !s.is_empty()).collect();
    if segs.is_empty() {
        return middle_truncate_preserving_tail(path, max_chars);
    }
    if segs.len() == 1 {
        return middle_truncate_preserving_tail(segs[0], max_chars);
    }

    let file = segs[segs.len() - 1];
    let parent = segs[segs.len() - 2];

    // 1. 优先保留 `~/…/` + 尽量多（至少末两级）路径段与完整文件名
    if let Some(ref home) = home_anchor {
        for take in (2..segs.len()).rev() {
            let joined = segs[segs.len() - take..].join(&sep.to_string());
            let candidate = format!("{home}…{sep}{joined}");
            if candidate.chars().count() <= max_chars {
                return candidate;
            }
        }
    }

    // 2. 退一步保留 `…/` + 尽量多（至少末两级）路径段与完整文件名
    for take in (2..=segs.len().saturating_sub(1)).rev() {
        let joined = segs[segs.len() - take..].join(&sep.to_string());
        let candidate = format!("…{sep}{joined}");
        if candidate.chars().count() <= max_chars {
            return candidate;
        }
    }
    // 两段路径（如 `dir/file.json`）在 `…/dir/file.json` 场景的兜底校验
    if segs.len() == 2 {
        let candidate = format!("…{sep}{parent}{sep}{file}");
        if candidate.chars().count() <= max_chars {
            return candidate;
        }
    }

    // 3. 空间更紧时压缩父目录首部，但保持完整文件名不被切碎（如 `…/long-skill…/SKILL.md`）
    let file_chars = file.chars().count();
    let fixed_with_parent = 2 + 1 + file_chars; // `…/` + `/` + file
    if max_chars >= fixed_with_parent + 4 {
        let parent_keep = max_chars - fixed_with_parent - 1; // 预留 1 字符给 `…`
        let parent_head: String = parent.chars().take(parent_keep).collect();
        return format!("…{sep}{parent_head}…{sep}{file}");
    }

    // 4. 仅保留 `~/…/<file>` 或 `…/<file>`，完整保护文件名
    if let Some(ref home) = home_anchor {
        let candidate = format!("{home}…{sep}{file}");
        if candidate.chars().count() <= max_chars {
            return candidate;
        }
    }
    let ellipsis_file = format!("…{sep}{file}");
    if ellipsis_file.chars().count() <= max_chars {
        return ellipsis_file;
    }
    if file_chars <= max_chars {
        return file.to_owned();
    }

    // 5. 极端窄宽下仍保护文件名扩展名与尾部
    middle_truncate_preserving_tail(file, max_chars)
}

/// 紧凑格式化毫秒延迟：`< 10_000` 显示 `"{ms}ms"`，`>= 10_000` 转为 `"{:.1}s"`，永不截断精确数字。
#[must_use]
pub fn compact_latency_ms(ms: u32) -> String {
    if ms >= 10_000 {
        format!("{:.1}s", f64::from(ms) / 1000.0)
    } else {
        format!("{ms}ms")
    }
}

/// UTF-8 安全字符截断：按 Unicode 字符（而非字节）限长，超长时以 `…` 收尾。
#[must_use]
pub fn truncate_chars_safe(s: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    if s.chars().count() <= max_chars {
        return s.to_owned();
    }
    if max_chars == 1 {
        return "…".to_owned();
    }
    let head: String = s.chars().take(max_chars - 1).collect();
    format!("{head}…")
}

/// UTF-8 安全的 SHA / 摘要中间省略（`<= 16` 字符原样返回，超长保留前 8 与后 6 字符）。
#[must_use]
pub fn truncate_sha_safe(sha: &str) -> String {
    let chars: Vec<char> = sha.chars().collect();
    if chars.len() <= 16 {
        sha.to_owned()
    } else {
        let head: String = chars[..8].iter().collect();
        let tail: String = chars[chars.len() - 6..].iter().collect();
        format!("{head}…{tail}")
    }
}

/// 格式化存储占用体积（支持 `B / KB / MB / GB / TB`）。
#[must_use]
pub fn format_storage_bytes(bytes: u64) -> String {
    const KB: u64 = 1024;
    const MB: u64 = KB * 1024;
    const GB: u64 = MB * 1024;
    const TB: u64 = GB * 1024;
    if bytes < KB {
        format!("{bytes} B")
    } else if bytes < MB {
        format!("{:.1} KB", bytes as f64 / KB as f64)
    } else if bytes < GB {
        format!("{:.1} MB", bytes as f64 / MB as f64)
    } else if bytes < TB {
        format!("{:.2} GB", bytes as f64 / GB as f64)
    } else {
        format!("{:.2} TB", bytes as f64 / TB as f64)
    }
}

/// 紧凑格式化 TPS 读数：`< 1_000` 显示一位小数，`>= 1_000` 转 `K`，`>= 1_000_000` 转 `M`。
#[must_use]
pub fn compact_tps_label(tps: f64) -> String {
    if !tps.is_finite() || tps <= 0.0 {
        return "0.0".to_string();
    }
    if tps >= 1_000_000.0 {
        format!("{:.1}M", tps / 1_000_000.0)
    } else if tps >= 1_000.0 {
        format!("{:.1}K", tps / 1_000.0)
    } else {
        format!("{tps:.1}")
    }
}

#[cfg(unix)]
fn parse_tzif_utc_offset(bytes: &[u8], now_secs: i64) -> Option<i64> {
    fn read_u32_be(buf: &[u8], off: usize) -> Option<usize> {
        let slice = buf.get(off..off + 4)?;
        let arr: [u8; 4] = slice.try_into().ok()?;
        Some(u32::from_be_bytes(arr) as usize)
    }
    fn read_i32_be(buf: &[u8], off: usize) -> Option<i32> {
        let slice = buf.get(off..off + 4)?;
        let arr: [u8; 4] = slice.try_into().ok()?;
        Some(i32::from_be_bytes(arr))
    }
    fn read_i64_be(buf: &[u8], off: usize) -> Option<i64> {
        let slice = buf.get(off..off + 8)?;
        let arr: [u8; 8] = slice.try_into().ok()?;
        Some(i64::from_be_bytes(arr))
    }

    if bytes.get(0..4)? != b"TZif" {
        return None;
    }
    let version = *bytes.get(4)?;
    let (hdr_off, is_64) = if version == b'2' || version == b'3' {
        let v1_utcnt = read_u32_be(bytes, 20)?;
        let v1_stdcnt = read_u32_be(bytes, 24)?;
        let v1_leapcnt = read_u32_be(bytes, 28)?;
        let v1_timecnt = read_u32_be(bytes, 32)?;
        let v1_typecnt = read_u32_be(bytes, 36)?;
        let v1_charcnt = read_u32_be(bytes, 40)?;
        let v1_body = v1_timecnt
            .checked_mul(5)?
            .checked_add(v1_typecnt.checked_mul(6)?)?
            .checked_add(v1_charcnt)?
            .checked_add(v1_leapcnt.checked_mul(8)?)?
            .checked_add(v1_stdcnt)?
            .checked_add(v1_utcnt)?;
        let v2_off = 44usize.checked_add(v1_body)?;
        if bytes.get(v2_off..v2_off + 4) == Some(b"TZif") {
            (v2_off, true)
        } else {
            (0, false)
        }
    } else {
        (0, false)
    };

    let timecnt = read_u32_be(bytes, hdr_off + 32)?;
    let typecnt = read_u32_be(bytes, hdr_off + 36)?;
    if typecnt == 0 {
        return None;
    }
    let time_size = if is_64 { 8 } else { 4 };
    let times_off = hdr_off.checked_add(44)?;
    let types_off = times_off.checked_add(timecnt.checked_mul(time_size)?)?;
    let ttinfo_off = types_off.checked_add(timecnt)?;

    let mut chosen_type = 0usize;
    for i in 0..timecnt {
        let t_off = times_off + i * time_size;
        let ts = if is_64 {
            read_i64_be(bytes, t_off)?
        } else {
            i64::from(read_i32_be(bytes, t_off)?)
        };
        if ts <= now_secs {
            chosen_type = usize::from(*bytes.get(types_off + i)?);
        } else {
            break;
        }
    }
    if chosen_type >= typecnt {
        chosen_type = 0;
    }
    let utoff = read_i32_be(bytes, ttinfo_off + chosen_type * 6)?;
    Some(i64::from(utoff))
}

fn local_utc_offset_secs() -> i64 {
    static OFFSET: OnceLock<i64> = OnceLock::new();
    *OFFSET.get_or_init(|| {
        #[cfg(unix)]
        {
            let now_secs = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_secs() as i64);
            if let Ok(bytes) = std::fs::read("/etc/localtime")
                && let Some(off) = parse_tzif_utc_offset(&bytes, now_secs)
            {
                return off;
            }
        }
        0
    })
}

/// 按给定 UTC 偏移秒数格式化 Unix 毫秒时间戳为 `HH:MM:SS`（`0` 返回 `"—"`）。
#[must_use]
pub fn format_hms_with_offset(epoch_ms: u64, offset_secs: i64) -> String {
    if epoch_ms == 0 {
        return "—".to_string();
    }
    let total_secs = (epoch_ms / 1_000) as i64 + offset_secs;
    let day_secs = total_secs.rem_euclid(86_400) as u64;
    let hours = day_secs / 3_600;
    let minutes = (day_secs % 3_600) / 60;
    let seconds = day_secs % 60;
    format!("{hours:02}:{minutes:02}:{seconds:02}")
}

/// 将 Unix 毫秒时间戳转换为本地时区 `HH:MM:SS`（`0` 返回 `"—"`；无本地时区信息时平滑回退 UTC）。
#[must_use]
pub fn format_local_hms(epoch_ms: u64) -> String {
    format_hms_with_offset(epoch_ms, local_utc_offset_secs())
}

/// 根据当前滚动偏移与最大可滚距离，判定首尾渐隐遮罩是否应显示。
///
/// GPUI `ScrollHandle::offset()` 向右/向下滚动时为负值，`max_offset()` 为非负值。
#[inline]
#[must_use]
pub fn scroll_edge_fade_visibility(offset: Pixels, max_offset: Pixels) -> (bool, bool) {
    let scrollable = max_offset > px(1.0);
    let show_start = scrollable && offset < px(-1.0);
    let show_end = scrollable && offset > px(1.0) - max_offset;
    (show_start, show_end)
}

#[derive(Default)]
struct OverflowMeasureState {
    cached_text: SharedString,
    cached_family: SharedString,
    cached_size_bits: u32,
    cached_weight_bits: u32,
    cached_tabular: bool,
    measured_width: Pixels,
    has_bounds: bool,
    overflows: bool,
}

/// 溢出感知提示文本（`The Last-Resort Truncation Rule` #4）：
///
/// 使用 `window.text_system().shape_line(...)` 缓存测量文本自然宽度，并在 `on_prepaint` 与实际可用宽度比对；
/// **仅当文本真正被截断或已被提前精简（`full_text != text`）时才挂载 Tooltip**，杜绝对完整展示文本弹出重复提示。
#[derive(IntoElement)]
pub struct OverflowTooltipText {
    id: ElementId,
    text: SharedString,
    full_text: Option<SharedString>,
    role: Option<TypeRole>,
    text_color: Option<Hsla>,
    group_hover_color: Option<(SharedString, Hsla)>,
    tabular_nums: bool,
    tooltip_enabled: bool,
    available_width_hint: Option<Pixels>,
    style: StyleRefinement,
}

impl OverflowTooltipText {
    /// 创建单行截断且仅在溢出时显示 Tooltip 的文本元素。
    pub fn new(id: impl Into<ElementId>, text: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            text: text.into(),
            full_text: None,
            role: None,
            text_color: None,
            group_hover_color: None,
            tabular_nums: false,
            tooltip_enabled: true,
            available_width_hint: None,
            style: StyleRefinement::default(),
        }
    }

    /// 指定完整原文（当展示文案已由 `strip_model_display_noise` 或 `smart_truncate_path` 精简时，
    /// 即使展示文案未在容器内继续截断，也会在悬停时展示完整原文）。
    pub fn full_text(mut self, full: impl Into<SharedString>) -> Self {
        self.full_text = Some(full.into());
        self
    }

    /// 设置排版角色（默认 `tokens.typography.body`）。
    pub fn role(mut self, role: TypeRole) -> Self {
        self.role = Some(role);
        self
    }

    /// 设置文字颜色（默认 `tokens.colors.ink`）。
    pub fn color(mut self, color: Hsla) -> Self {
        self.text_color = Some(color);
        self
    }

    /// 设置所属悬停组激活时的文字提亮色（如 `ListRow` 的 `"row"` 或 `CheckboxGridCell` 的 `"grid-cell"`）。
    pub fn group_hover_color(mut self, group: impl Into<SharedString>, color: Hsla) -> Self {
        self.group_hover_color = Some((group.into(), color));
        self
    }

    /// 启用 OpenType 等宽数字对齐（`tnum`）。
    pub fn tabular_nums(mut self, enabled: bool) -> Self {
        self.tabular_nums = enabled;
        self
    }

    /// 控制是否允许在截断溢出时挂载悬停 Tooltip（例如宿主浮层展开时可临时关闭，避免气泡盖住浮层）。
    pub fn tooltip_enabled(mut self, enabled: bool) -> Self {
        self.tooltip_enabled = enabled;
        self
    }

    /// 提供可选的初始可用宽度提示（供首帧 `prepaint` 前预先判定是否溢出，后续由实际布局宽度精确覆盖）。
    pub fn available_width_hint(mut self, width: Pixels) -> Self {
        self.available_width_hint = Some(width);
        self
    }
}

impl Styled for OverflowTooltipText {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl fmt::Debug for OverflowTooltipText {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OverflowTooltipText")
            .field("id", &self.id)
            .field("text", &self.text)
            .field("full_text", &self.full_text)
            .finish()
    }
}

impl RenderOnce for OverflowTooltipText {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);

        let role = self.role.unwrap_or(tokens.typography.body);
        let color = self.text_color.unwrap_or(c.ink);
        let family = fonts.for_role(role.font_role);
        let font_size_px = role.size.to_pixels(window.rem_size());
        let size_bits = f32::from(font_size_px).to_bits();
        let weight_bits = role.weight.0.to_bits();

        let state_rc = window
            .use_keyed_state((self.id.clone(), "overflow-measure"), cx, |_, _| {
                Rc::new(RefCell::new(OverflowMeasureState::default()))
            })
            .read(cx)
            .clone();

        let measured_width = {
            let mut st = state_rc.borrow_mut();
            let needs_measure = st.cached_text != self.text
                || st.cached_family != family
                || st.cached_size_bits != size_bits
                || st.cached_weight_bits != weight_bits
                || st.cached_tabular != self.tabular_nums;
            if needs_measure {
                let width = if self.text.is_empty() {
                    px(0.0)
                } else {
                    let features = if self.tabular_nums {
                        tabular_nums_features()
                    } else {
                        FontFeatures::default()
                    };
                    let run = TextRun {
                        len: self.text.len(),
                        font: Font {
                            family: family.clone(),
                            features,
                            fallbacks: None,
                            weight: role.weight,
                            style: FontStyle::Normal,
                        },
                        color,
                        background_color: None,
                        underline: None,
                        strikethrough: None,
                    };
                    window
                        .text_system()
                        .shape_line(self.text.clone(), font_size_px, &[run], None)
                        .width
                };
                st.cached_text = self.text.clone();
                st.cached_family = family;
                st.cached_size_bits = size_bits;
                st.cached_weight_bits = weight_bits;
                st.cached_tabular = self.tabular_nums;
                st.measured_width = width;
                if !st.has_bounds
                    && let Some(hint) = self.available_width_hint
                {
                    st.overflows = width > hint + px(0.5);
                }
            }
            st.measured_width
        };

        let already_shortened = self
            .full_text
            .as_ref()
            .is_some_and(|full| full != &self.text);
        let tip_text = self.full_text.unwrap_or_else(|| self.text.clone());
        let show_tooltip = self.tooltip_enabled
            && !tip_text.is_empty()
            && (already_shortened || state_rc.borrow().overflows);
        let show_delay = zp_tooltip_delay(cx);
        let prepaint_state = state_rc;

        div()
            .id(self.id)
            .min_w_0()
            .truncate()
            .text_color(color)
            .zp_text(role, &fonts)
            .when(self.tabular_nums, |this| this.zp_tabular_nums())
            .when_some(self.group_hover_color, |this, (group, hover_color)| {
                this.group_hover(group, move |s| s.text_color(hover_color))
            })
            .refine_style(&self.style)
            .on_prepaint(move |bounds, window, _cx| {
                let mut st = prepaint_state.borrow_mut();
                let clipped =
                    bounds.size.width > px(0.0) && measured_width > bounds.size.width + px(0.5);
                st.has_bounds = true;
                if st.overflows != clipped {
                    st.overflows = clipped;
                    window.request_animation_frame();
                }
            })
            .when(show_tooltip, |this| {
                this.on_hover(|hovered, _, cx| {
                    if !*hovered {
                        zp_tooltip_mark_left(cx);
                    }
                })
                .tooltip_show_delay(show_delay)
                .tooltip(move |window, cx| {
                    zp_tooltip_mark_shown(cx);
                    Tooltip::new(tip_text.clone()).build(window, cx)
                })
            })
            .child(self.text)
    }
}

/// 便捷构造 [`OverflowTooltipText`]（供视图层快速替换无条件 `.truncate().tooltip(...)`）。
#[inline]
pub fn render_overflow_tooltip_text(
    id: impl Into<ElementId>,
    text: impl Into<SharedString>,
    role: TypeRole,
    color: Hsla,
) -> OverflowTooltipText {
    OverflowTooltipText::new(id, text).role(role).color(color)
}

/// 非交互式滚动边缘渐隐遮罩（`The Last-Resort Truncation Rule` #3）。
///
/// 作为 `relative()` 滚动容器的兄弟叠层挂载，无 hitbox（鼠标点击与滚轮完全穿透），
/// 仅在仍有更多内容的一侧渲染 `16–20px` 的 `surface -> transparent` 线性渐变。
#[derive(IntoElement)]
pub struct ScrollEdgeFade {
    id: Option<ElementId>,
    axis: Axis,
    surface: Hsla,
    fade_size: Pixels,
    show_start: bool,
    show_end: bool,
}

impl ScrollEdgeFade {
    /// 创建水平滚动区左右渐隐遮罩（默认宽 `20px`）。
    pub fn horizontal(surface: Hsla) -> Self {
        Self {
            id: None,
            axis: Axis::Horizontal,
            surface,
            fade_size: px(20.0),
            show_start: false,
            show_end: false,
        }
    }

    /// 创建垂直滚动区上下渐隐遮罩（默认高 `20px`）。
    pub fn vertical(surface: Hsla) -> Self {
        Self {
            id: None,
            axis: Axis::Vertical,
            surface,
            fade_size: px(20.0),
            show_start: false,
            show_end: false,
        }
    }

    /// 绑定稳定 `ElementId` 以启用 `120ms` 透明度平滑显隐过渡（不传时立即显隐）。
    pub fn id(mut self, id: impl Into<ElementId>) -> Self {
        self.id = Some(id.into());
        self
    }

    /// 设置渐隐带宽度（水平）或高度（垂直），规范建议 `16–20px`。
    pub fn fade_size(mut self, size: Pixels) -> Self {
        self.fade_size = size;
        self
    }

    /// 是否显示起点侧（左 / 上）渐隐遮罩。
    pub fn show_start(mut self, show: bool) -> Self {
        self.show_start = show;
        self
    }

    /// 是否显示终点侧（右 / 下）渐隐遮罩。
    pub fn show_end(mut self, show: bool) -> Self {
        self.show_end = show;
        self
    }

    /// 直接从 GPUI `ScrollHandle` 派生首尾渐隐显隐状态。
    pub fn from_scroll_handle(mut self, handle: &ScrollHandle) -> Self {
        let offset = handle.offset();
        let max_offset = handle.max_offset();
        let (show_start, show_end) = match self.axis {
            Axis::Horizontal => scroll_edge_fade_visibility(offset.x, max_offset.x),
            Axis::Vertical => scroll_edge_fade_visibility(offset.y, max_offset.y),
        };
        self.show_start = show_start;
        self.show_end = show_end;
        self
    }
}

impl fmt::Debug for ScrollEdgeFade {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ScrollEdgeFade")
            .field("axis", &self.axis)
            .field("fade_size", &self.fade_size)
            .field("show_start", &self.show_start)
            .field("show_end", &self.show_end)
            .finish()
    }
}

impl RenderOnce for ScrollEdgeFade {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let (start_opacity, end_opacity) = if let Some(id) = self.id {
            let policy = Transition::new(tokens.motion.hover).easing(tokens.motion.gpui_ease_out());
            let start = transition(
                (id.clone(), "fade-start"),
                if self.show_start { 1.0_f32 } else { 0.0_f32 },
                policy.clone(),
                window,
                cx,
            );
            let end = transition(
                (id, "fade-end"),
                if self.show_end { 1.0_f32 } else { 0.0_f32 },
                policy,
                window,
                cx,
            );
            (start, end)
        } else {
            (
                if self.show_start { 1.0_f32 } else { 0.0_f32 },
                if self.show_end { 1.0_f32 } else { 0.0_f32 },
            )
        };

        let surface = self.surface;
        let transparent = surface.opacity(0.0);
        let angle = match self.axis {
            Axis::Horizontal => 90.0,
            Axis::Vertical => 180.0,
        };
        let fade_size = self.fade_size;
        let axis = self.axis;

        div()
            .absolute()
            .inset_0()
            .when(start_opacity > 0.005, |this| {
                this.child(
                    div()
                        .absolute()
                        .map(|el| match axis {
                            Axis::Horizontal => el.top_0().bottom_0().left_0().w(fade_size),
                            Axis::Vertical => el.left_0().right_0().top_0().h(fade_size),
                        })
                        .opacity(start_opacity)
                        .bg(linear_gradient(
                            angle,
                            linear_color_stop(surface, 0.0),
                            linear_color_stop(transparent, 1.0),
                        )),
                )
            })
            .when(end_opacity > 0.005, |this| {
                this.child(
                    div()
                        .absolute()
                        .map(|el| match axis {
                            Axis::Horizontal => el.top_0().bottom_0().right_0().w(fade_size),
                            Axis::Vertical => el.left_0().right_0().bottom_0().h(fade_size),
                        })
                        .opacity(end_opacity)
                        .bg(linear_gradient(
                            angle,
                            linear_color_stop(transparent, 0.0),
                            linear_color_stop(surface, 1.0),
                        )),
                )
            })
    }
}

// ============================================================================
// 1. ZpButton
// ============================================================================

/// `ZpButton` 语义变体。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ZpButtonVariant {
    /// 默认按钮：`slab` 底、`ink` 字、`line-strong` 描边。
    #[default]
    Default,
    /// 主按钮：`ink` 底、`ink-inv` 字（每个区域最多一个）。
    Primary,
    /// 幽灵按钮：无底无框、`ink-2` 字。
    Ghost,
    /// 危险按钮：`err-soft` 底、`err-line` 描边、`err-fg` 字（WCAG AA，不可逆操作二次确认）。
    Danger,
}

/// `ZpButton` 尺寸档位。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ZpButtonSize {
    /// 标准 28px 高、左右内边距 12px。
    #[default]
    Normal,
    /// 小号 24px 高、左右内边距 8px。
    Small,
    /// 28×28px 图标按钮。
    Icon,
}

/// ZenPie 按钮组件（`DESIGN.md` Buttons 规范，底层复基 `gpui_kit::base::Button`）。
#[derive(IntoElement)]
pub struct ZpButton {
    id: ElementId,
    label: Option<SharedString>,
    accessibility_label: Option<SharedString>,
    icon: Option<IconName>,
    icon_path: Option<SharedString>,
    variant: ZpButtonVariant,
    size: ZpButtonSize,
    radius_override: Option<Pixels>,
    fixed_width: Option<Pixels>,
    disabled: bool,
    selected: bool,
    confirm_pending: bool,
    smooth_hover: bool,
    tooltip_text: Option<SharedString>,
    tooltip_show_delay: Option<Duration>,
    on_click: Option<ClickHandler>,
}

impl ZpButton {
    /// 创建带稳定 `ElementId` 的默认按钮。
    pub fn new(id: impl Into<ElementId>) -> Self {
        Self {
            id: id.into(),
            label: None,
            accessibility_label: None,
            icon: None,
            icon_path: None,
            variant: ZpButtonVariant::Default,
            size: ZpButtonSize::Normal,
            radius_override: None,
            fixed_width: None,
            disabled: false,
            selected: false,
            confirm_pending: false,
            smooth_hover: false,
            tooltip_text: None,
            tooltip_show_delay: None,
            on_click: None,
        }
    }

    /// 设置按钮文案（按 Copy 规范采用“对象名”或“动词 + 对象”）。
    pub fn label(mut self, label: impl Into<SharedString>) -> Self {
        self.label = Some(label.into());
        self
    }

    /// 设置无障碍朗读名称（图标按钮未传时自动回退至 `tooltip`）。
    pub fn accessibility_label(mut self, label: impl Into<SharedString>) -> Self {
        self.accessibility_label = Some(label.into());
        self
    }

    /// 设置前置或独立内置图标。
    pub fn icon(mut self, icon: IconName) -> Self {
        self.icon = Some(icon);
        self
    }

    /// 设置前置或独立单色 SVG 图标路径（优先于 `icon`）。
    pub fn icon_path(mut self, path: impl Into<SharedString>) -> Self {
        self.icon_path = Some(path.into());
        self
    }

    /// 切换为主按钮变体。
    pub fn primary(mut self) -> Self {
        self.variant = ZpButtonVariant::Primary;
        self
    }

    /// 切换为次级默认按钮变体（`slab` 底 + `line-strong` 描边）。
    pub fn secondary(mut self) -> Self {
        self.variant = ZpButtonVariant::Default;
        self
    }

    /// 切换为幽灵按钮变体。
    pub fn ghost(mut self) -> Self {
        self.variant = ZpButtonVariant::Ghost;
        self
    }

    /// 切换为危险按钮变体。
    pub fn danger(mut self) -> Self {
        self.variant = ZpButtonVariant::Danger;
        self
    }

    /// 指定变体。
    pub fn with_variant(mut self, variant: ZpButtonVariant) -> Self {
        self.variant = variant;
        self
    }

    /// 切换为 24px 小按钮。
    pub fn small(mut self) -> Self {
        self.size = ZpButtonSize::Small;
        self
    }

    /// 切换为 28×28px 图标按钮（默认幽灵底）。
    pub fn icon_only(mut self) -> Self {
        self.size = ZpButtonSize::Icon;
        self.variant = ZpButtonVariant::Ghost;
        self
    }

    /// 覆盖圆角（用于嵌套在 `rounded.lg` 浮层内的按钮对齐同心内圆角 `tokens.radius.sm`）。
    pub fn radius(mut self, radius: Pixels) -> Self {
        self.radius_override = Some(radius);
        self
    }

    /// 固定按钮宽度（避免二次确认等动态文案切换时挤动相邻控件，遵循 `The Fixed Position Rule`）。
    pub fn fixed_width(mut self, width: Pixels) -> Self {
        self.fixed_width = Some(width);
        self
    }

    /// 设置禁用态。
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// 设置持久选中态（例如对应浮层或菜单展开时的触发按钮）。
    pub fn selected(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }

    /// 危险按钮第二次点击确认待命态（实心 `err` 底色提示即将执行不可逆操作）。
    pub fn confirm_pending(mut self, pending: bool) -> Self {
        self.confirm_pending = pending;
        self
    }

    /// 启用 `120ms ease-out` 平滑悬停背景与前景色过渡（专供顶栏与固定少量图标按钮，遵循 `reduced_motion`）。
    pub fn smooth_hover(mut self, enabled: bool) -> Self {
        self.smooth_hover = enabled;
        self
    }

    /// 设置悬停提示（遵循全局 `TooltipDefaults` 预热延迟）。
    pub fn tooltip(mut self, text: impl Into<SharedString>) -> Self {
        self.tooltip_text = Some(text.into());
        self
    }

    /// 覆盖该按钮的 Tooltip 显示延迟（默认读取 `TooltipDefaults::global(cx)`）。
    pub fn tooltip_show_delay(mut self, delay: Duration) -> Self {
        self.tooltip_show_delay = Some(delay);
        self
    }

    /// 注册点击回调（禁用态下不触发；支持鼠标点击与键盘 Enter/Space）。
    pub fn on_click(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_click = Some(Rc::new(handler));
        self
    }
}

impl RenderOnce for ZpButton {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);

        let pressed_state = window.use_keyed_state((self.id.clone(), "pressed"), cx, |_, _| false);
        let is_pressed = !self.disabled && *pressed_state.read(cx);

        // 非对称按下反馈（100ms 压下 / 150ms ease-out 抬起），在固定外框内收表面并微移 ~1px，零布局抖动
        let press_duration = if cx.reduce_motion() {
            Duration::ZERO
        } else if is_pressed {
            Duration::from_millis(100)
        } else {
            Duration::from_millis(150)
        };
        let press_t = transition(
            (self.id.clone(), "press"),
            if is_pressed { 1.0_f32 } else { 0.0_f32 },
            Transition::new(press_duration).easing(tokens.motion.gpui_ease_out()),
            window,
            cx,
        );

        let (bg, fg, border_color, hover_bg, hover_fg, active_bg, selected_bg) = match self.variant
        {
            ZpButtonVariant::Default => (
                c.slab,
                c.ink,
                Some(c.line_strong),
                c.hover_on(c.slab),
                c.ink,
                c.pressed_on(c.slab),
                c.pressed_on(c.slab),
            ),
            ZpButtonVariant::Primary => (
                c.ink,
                c.ink_inv,
                None,
                c.ink.opacity(0.88),
                c.ink_inv,
                c.ink.opacity(0.80),
                c.ink.opacity(0.84),
            ),
            ZpButtonVariant::Ghost => (
                c.bench.opacity(0.0),
                c.ink_2,
                None,
                c.hover,
                c.ink,
                c.pressed,
                c.pressed,
            ),
            ZpButtonVariant::Danger => (
                if self.confirm_pending {
                    c.err
                } else {
                    c.err_soft
                },
                if self.confirm_pending {
                    c.ink_inv
                } else {
                    c.err_fg
                },
                Some(if self.confirm_pending {
                    c.err
                } else {
                    c.err_line
                }),
                if self.confirm_pending {
                    c.err.opacity(0.90)
                } else {
                    c.err.opacity(0.16)
                },
                if self.confirm_pending {
                    c.ink_inv
                } else {
                    c.err_fg
                },
                if self.confirm_pending {
                    c.err.opacity(0.80)
                } else {
                    c.err_line
                },
                c.err_line,
            ),
        };

        let disabled = self.disabled;
        let selected = self.selected && !disabled;
        let smooth_hover_handle = self.smooth_hover.then(|| {
            use_smooth_hover(
                self.id.clone(),
                !disabled && !selected && !is_pressed && press_t <= 0.01,
                window,
                cx,
            )
        });
        let icon_size = match self.size {
            ZpButtonSize::Small => px_to_rems(13.0),
            ZpButtonSize::Normal | ZpButtonSize::Icon => px_to_rems(14.0),
        };
        let btn_height_px = match self.size {
            ZpButtonSize::Small => tokens.height.small_control.to_pixels(window.rem_size()),
            ZpButtonSize::Normal | ZpButtonSize::Icon => {
                tokens.height.control.to_pixels(window.rem_size())
            }
        };
        // 按 press_scale (0.97) 计算四边内收量，视觉等同中心缩放 0.97 且零布局抖动
        let press_inset = btn_height_px * ((1.0 - tokens.motion.press_scale) * 0.5 * press_t);
        let is_primary = matches!(self.variant, ZpButtonVariant::Primary);
        let focus_stroke_width = tokens.layout.focus_stroke_width;
        let resting_bg = if selected {
            selected_bg
        } else if let Some(ref sh) = smooth_hover_handle {
            if matches!(self.variant, ZpButtonVariant::Ghost) {
                sh.overlay_bg(hover_bg)
            } else {
                sh.lerp_color(bg, hover_bg)
            }
        } else {
            bg
        };
        let surface_bg = if is_pressed || press_t > 0.01 {
            active_bg
        } else {
            resting_bg
        };
        let effective_fg = if selected {
            hover_fg
        } else if let Some(ref sh) = smooth_hover_handle {
            sh.lerp_color(fg, hover_fg)
        } else {
            fg
        };
        let disabled_opacity = match self.variant {
            ZpButtonVariant::Primary => 0.30,
            _ => 0.45,
        };
        let tooltip_delay = self
            .tooltip_show_delay
            .unwrap_or_else(|| zp_tooltip_delay(cx));
        let has_tooltip = self.tooltip_text.is_some();
        let a11y_label = self
            .accessibility_label
            .or_else(|| self.label.clone())
            .or_else(|| self.tooltip_text.clone());

        let press_down = pressed_state.clone();
        let press_up = pressed_state.clone();
        let press_up_out = pressed_state;

        let corner_radius = self.radius_override.unwrap_or(tokens.radius.md);

        let surface_layer = div()
            .absolute()
            .top(press_inset)
            .bottom(press_inset)
            .left(press_inset)
            .right(press_inset)
            .rounded(corner_radius)
            .bg(surface_bg)
            .when_some(border_color, |this, bc| this.border_1().border_color(bc))
            .when(
                smooth_hover_handle.is_none()
                    && !disabled
                    && !selected
                    && !is_pressed
                    && press_t <= 0.01,
                |this| this.group_hover("zp-btn", move |s| s.bg(hover_bg)),
            );

        let mut content = h_flex()
            .relative()
            .items_center()
            .justify_center()
            .gap(tokens.spacing.xs)
            .top(px(press_t));

        if let Some(path) = self.icon_path {
            content = content.child(
                svg()
                    .path(path)
                    .size(icon_size)
                    .text_color(effective_fg)
                    .flex_shrink_0(),
            );
        } else if let Some(icon) = self.icon {
            content = content.child(Icon::new(icon).size(icon_size).text_color(effective_fg));
        }
        if let Some(label) = self.label {
            content = content.child(label);
        }

        let use_instant_hover = smooth_hover_handle.is_none();

        BaseButton::new(self.id)
            .disabled(disabled)
            .selected(selected)
            .when_some(a11y_label, |this, label| this.accessibility_label(label))
            .styles(move |styles| styles.disabled(move |style| style.opacity(disabled_opacity)))
            .group("zp-btn")
            .relative()
            .flex_shrink_0()
            .rounded(corner_radius)
            .text_color(effective_fg)
            .zp_text(tokens.typography.control, &fonts)
            .whitespace_nowrap()
            .map(|this| match self.size {
                ZpButtonSize::Normal => this.h(tokens.height.control).px(tokens.spacing.md),
                ZpButtonSize::Small => this.h(tokens.height.small_control).px(tokens.spacing.sm),
                ZpButtonSize::Icon => this.size(tokens.height.control),
            })
            .when_some(self.fixed_width, |this, w| {
                this.min_w(px_to_rems(f32::from(w)))
            })
            .when(use_instant_hover, |this| {
                this.hover(move |s| s.text_color(hover_fg))
            })
            .when(smooth_hover_handle.is_some() || has_tooltip, |this| {
                let sh_handler = smooth_hover_handle.map(|sh| sh.on_hover());
                this.on_hover(move |hovered, window, cx| {
                    if let Some(ref cb) = sh_handler {
                        cb(hovered, window, cx);
                    }
                    if has_tooltip && !*hovered {
                        zp_tooltip_mark_left(cx);
                    }
                })
            })
            .active(move |s| s.text_color(hover_fg))
            .when(!disabled, |this| {
                this.focus_visible(move |s| {
                    let shadows = if is_primary {
                        primary_focus_shadow(c.slab, c.ink, focus_stroke_width)
                    } else {
                        inset_focus_shadow(c.ink, focus_stroke_width)
                    };
                    s.shadow(shadows)
                })
                .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                    // 防止标题栏内点击按钮触发窗口拖动，并清除 Tooltip 预热防止点击闪出气泡
                    window.prevent_default();
                    zp_tooltip_suppress(cx);
                    press_down.update(cx, |v, cx| {
                        if !*v {
                            *v = true;
                            cx.notify();
                        }
                    });
                })
                .on_mouse_up(MouseButton::Left, move |_, _, cx| {
                    press_up.update(cx, |v, cx| {
                        if *v {
                            *v = false;
                            cx.notify();
                        }
                    });
                })
                .on_mouse_up_out(MouseButton::Left, move |_, _, cx| {
                    press_up_out.update(cx, |v, cx| {
                        if *v {
                            *v = false;
                            cx.notify();
                        }
                    });
                })
            })
            .when_some(self.on_click, |this, handler| {
                this.on_click(move |ev, window, cx| {
                    handler(ev, window, cx);
                })
            })
            .when_some(self.tooltip_text, |this, tip| {
                this.tooltip_show_delay(tooltip_delay)
                    .tooltip(move |window, cx| {
                        zp_tooltip_mark_shown(cx);
                        Tooltip::new(tip.clone()).build(window, cx)
                    })
            })
            .child(surface_layer)
            .child(content)
    }
}

// ============================================================================
// 2. ZpInput & FilterInput
// ============================================================================

/// 输入框呈现变体。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ZpInputVariant {
    /// 标准输入框：28px 高、`slab` 底、`line` 描边、聚焦 `line-strong`、6px 圆角。
    #[default]
    Standard,
    /// 筛选输入框：24px 高、带搜索图标前缀、6px 圆角。
    Filter,
    /// 无框输入条（命令面板 / 页面内输入条）：44px 高、仅底部一条 `line` 分隔。
    Inline,
}

/// ZenPie 输入框（包装真实 `gpui_kit::component::input::Input`，保留原生编辑、选区与 IME）。
#[derive(IntoElement)]
pub struct ZpInput {
    id: ElementId,
    state: Entity<InputState>,
    variant: ZpInputVariant,
    radius_override: Option<Pixels>,
    prefix_icon: Option<IconName>,
    cleanable: bool,
    disabled: bool,
}

impl ZpInput {
    /// 创建标准 28px 输入框。
    pub fn new(id: impl Into<ElementId>, state: &Entity<InputState>) -> Self {
        Self {
            id: id.into(),
            state: state.clone(),
            variant: ZpInputVariant::Standard,
            radius_override: None,
            prefix_icon: None,
            cleanable: false,
            disabled: false,
        }
    }

    /// 创建 24px 筛选输入框（默认带搜索图标与一键清除）。
    pub fn filter(id: impl Into<ElementId>, state: &Entity<InputState>) -> Self {
        Self {
            id: id.into(),
            state: state.clone(),
            variant: ZpInputVariant::Filter,
            radius_override: None,
            prefix_icon: Some(IconName::Search),
            cleanable: true,
            disabled: false,
        }
    }

    /// 创建 44px 无框输入条（命令面板 / 页面内输入条）。
    pub fn inline(id: impl Into<ElementId>, state: &Entity<InputState>) -> Self {
        Self {
            id: id.into(),
            state: state.clone(),
            variant: ZpInputVariant::Inline,
            radius_override: None,
            prefix_icon: Some(IconName::Search),
            cleanable: false,
            disabled: false,
        }
    }

    /// 覆盖输入框圆角（用于嵌套在 `rounded.lg` 浮层内时对齐同心内圆角 `tokens.radius.sm`）。
    pub fn radius(mut self, radius: Pixels) -> Self {
        self.radius_override = Some(radius);
        self
    }

    /// 自定义前缀图标。
    pub fn prefix_icon(mut self, icon: Option<IconName>) -> Self {
        self.prefix_icon = icon;
        self
    }

    /// 是否显示清除按钮。
    pub fn cleanable(mut self, cleanable: bool) -> Self {
        self.cleanable = cleanable;
        self
    }

    /// 是否禁用输入。
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }
}

/// 筛选输入框类型别名（与 `DESIGN.md` 命名一致）。
pub type FilterInput = ZpInput;

impl RenderOnce for ZpInput {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);

        let is_focused = self.state.read(cx).focus_handle(cx).is_focused(window);
        let border_color = if is_focused { c.line_strong } else { c.line };

        let inner = Input::new(&self.state)
            .xsmall()
            .appearance(false)
            .cleanable(self.cleanable)
            .disabled(self.disabled);

        let corner_radius = self.radius_override.unwrap_or(tokens.radius.md);

        let frame = h_flex()
            .id(self.id)
            .test_support()
            .w_full()
            .items_center()
            .gap(tokens.spacing.xs)
            .text_color(c.ink)
            .zp_text(tokens.typography.control, &fonts)
            .map(|this| match self.variant {
                ZpInputVariant::Standard => this
                    .h(tokens.height.control)
                    .px(tokens.spacing.sm)
                    .bg(c.slab)
                    .rounded(corner_radius)
                    .border_1()
                    .border_color(border_color),
                ZpInputVariant::Filter => this
                    .h(tokens.height.small_control)
                    .px(tokens.spacing.sm)
                    .bg(c.slab)
                    .rounded(corner_radius)
                    .border_1()
                    .border_color(border_color),
                ZpInputVariant::Inline => this
                    .h(tokens.height.topbar)
                    .px(tokens.spacing.lg)
                    .bg(c.slab)
                    .border_b_1()
                    .border_color(c.line),
            })
            .when(self.disabled, |this| this.opacity(0.45));

        frame
            .when_some(self.prefix_icon, |this, icon| {
                this.child(Icon::new(icon).size(px_to_rems(13.0)).text_color(c.ink_3))
            })
            .child(div().flex_1().min_w_0().child(inner))
    }
}

// ============================================================================
// 3. SegmentedUnderline
// ============================================================================

/// 分段下划线控件单个条目。
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct SegmentItem {
    /// 稳定业务标识。
    pub id: SharedString,
    /// 展示标签。
    pub label: SharedString,
    /// 可选计数（以 `ink-3` 弱化显示）。
    pub count: Option<usize>,
    /// 可选 5px 状态提示点（仅 `Warn` / `Err`）。
    pub status_dot: Option<StatusTone>,
}

impl SegmentItem {
    /// 创建基本分段条目。
    pub fn new(id: impl Into<SharedString>, label: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            count: None,
            status_dot: None,
        }
    }

    /// 附加计数。
    pub fn count(mut self, count: usize) -> Self {
        self.count = Some(count);
        self
    }

    /// 附加 5px 状态提示点。
    pub fn status_dot(mut self, tone: StatusTone) -> Self {
        self.status_dot = Some(tone);
        self
    }
}

/// 带 1.5px 下划线的分段控件（`DESIGN.md` Navigation 节，禁止胶囊底色）。
#[derive(IntoElement)]
pub struct SegmentedUnderline {
    id: ElementId,
    items: Vec<SegmentItem>,
    active_id: SharedString,
    on_select: Option<SelectHandler>,
}

impl SegmentedUnderline {
    /// 创建分段控件。
    pub fn new(
        id: impl Into<ElementId>,
        items: Vec<SegmentItem>,
        active_id: impl Into<SharedString>,
    ) -> Self {
        Self {
            id: id.into(),
            items,
            active_id: active_id.into(),
            on_select: None,
        }
    }

    /// 注册切换回调。
    pub fn on_select(
        mut self,
        handler: impl Fn(&SharedString, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_select = Some(Rc::new(handler));
        self
    }
}

#[derive(Debug, Clone, Default)]
struct SegmentBounds {
    container: Bounds<Pixels>,
    items: Vec<Bounds<Pixels>>,
    measured: bool,
}

impl SegmentBounds {
    fn new(len: usize) -> Self {
        Self {
            container: Bounds::default(),
            items: vec![Bounds::default(); len],
            measured: false,
        }
    }

    fn resize(&mut self, len: usize) {
        if self.items.len() != len {
            self.items.resize(len, Bounds::default());
        }
    }
}

impl RenderOnce for SegmentedUnderline {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let on_select = self.on_select;
        let group_id = self.id.clone();
        let num_items = self.items.len();
        let active_ix = self.items.iter().position(|item| item.id == self.active_id);

        let bounds_rc = window
            .use_keyed_state((group_id.clone(), "bounds"), cx, |_, _| {
                Rc::new(RefCell::new(SegmentBounds::new(num_items)))
            })
            .read(cx)
            .clone();
        bounds_rc.borrow_mut().resize(num_items);

        let dot_slot_pad = px_to_rems(7.0);
        let dot_slot_pad_px = dot_slot_pad.to_pixels(window.rem_size());
        let measured_active = active_ix.and_then(|ix| {
            let b = bounds_rc.borrow();
            let item_b = b.items.get(ix)?;
            if b.container.size.width > px(0.0) && item_b.size.width > px(0.0) {
                Some((
                    item_b.origin.x - b.container.origin.x,
                    (item_b.size.width - dot_slot_pad_px).max(px(0.0)),
                ))
            } else {
                None
            }
        });

        // 200ms ease-out 可打断滑动下划线（reduced_motion 下自动直切，零动画帧）
        let sliding_indicator = measured_active.map(|(target_left, target_width)| {
            let policy =
                Transition::new(tokens.motion.nav_underline).easing(tokens.motion.gpui_ease_out());
            let left = transition(
                (group_id.clone(), "underline-left"),
                target_left,
                policy.clone(),
                window,
                cx,
            );
            let width = transition(
                (group_id.clone(), "underline-width"),
                target_width,
                policy,
                window,
                cx,
            );
            div()
                .absolute()
                .bottom_0()
                .left(left)
                .w(width)
                .h(tokens.layout.underline_height)
                .bg(c.ink)
        });
        let has_sliding = sliding_indicator.is_some();

        let container_bounds = bounds_rc.clone();
        let focus_stroke_width = tokens.layout.focus_stroke_width;
        let mut rendered_items = Vec::with_capacity(num_items);

        for (ix, item) in self.items.into_iter().enumerate() {
            let active = active_ix == Some(ix);
            let item_id = item.id.clone();
            let handler = on_select.clone();
            let item_bounds = bounds_rc.clone();
            let focus_handle = window
                .use_keyed_state((group_id.clone(), item.id.clone()), cx, |_, cx| {
                    cx.focus_handle().tab_stop(true)
                })
                .read(cx)
                .clone();

            let dot_color = match item.status_dot {
                Some(StatusTone::Warn) => Some(c.warn),
                Some(StatusTone::Err) => Some(c.err),
                Some(StatusTone::Live) => Some(c.live),
                Some(StatusTone::Neutral) | None => None,
            };
            let text_color = if active { c.ink } else { c.ink_3 };
            let hover_color = if active { c.ink } else { c.ink_2 };

            rendered_items.push(
                div()
                    .id((group_id.clone(), item.id.clone()))
                    .test_support()
                    .role(Role::Tab)
                    .aria_selected(active)
                    .relative()
                    .h(tokens.height.control)
                    .pl_0()
                    .pr(dot_slot_pad)
                    .rounded(tokens.radius.sm)
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap(tokens.spacing.xs)
                    .whitespace_nowrap()
                    .text_color(text_color)
                    .zp_text(tokens.typography.control, &fonts)
                    .track_focus(&focus_handle)
                    .hover(move |s| s.text_color(hover_color))
                    .focus_visible(move |s| s.shadow(inset_focus_shadow(c.ink, focus_stroke_width)))
                    .when_some(handler, |this, cb| {
                        this.on_click(move |_, window, cx| cb(&item_id, window, cx))
                    })
                    .on_prepaint(move |bounds, _, _| {
                        let mut b = item_bounds.borrow_mut();
                        if let Some(slot) = b.items.get_mut(ix) {
                            *slot = bounds;
                        }
                    })
                    .child(item.label)
                    .when_some(item.count, |this, n| {
                        this.child(
                            div()
                                .text_color(c.ink_3)
                                .zp_text(tokens.typography.label, &fonts)
                                .zp_tabular_nums()
                                .child(n.to_string()),
                        )
                    })
                    // 绝对定位固定槽位 + 透明度显隐：状态点落在右侧预留槽内，既不裁切也不挤动邻居
                    .child(
                        div()
                            .absolute()
                            .top_1()
                            .right_0()
                            .size(tokens.layout.status_dot_size)
                            .rounded(tokens.radius.full)
                            .bg(dot_color.unwrap_or(c.warn))
                            .opacity(if dot_color.is_some() { 1.0 } else { 0.0 }),
                    )
                    // 首帧尚未量测 bounds 时先以静态底线兜底，确保无头首帧即完整呈现
                    .when(active && !has_sliding, |this| {
                        this.child(
                            div()
                                .absolute()
                                .left_0()
                                .right(dot_slot_pad)
                                .bottom_0()
                                .h(tokens.layout.underline_height)
                                .bg(c.ink),
                        )
                    }),
            );
        }

        h_flex()
            .id(self.id)
            .role(Role::TabList)
            .relative()
            .items_center()
            .gap(px_to_rems(13.0))
            .on_prepaint(move |bounds, window, cx| {
                let mut b = container_bounds.borrow_mut();
                let was_measured = b.measured;
                b.container = bounds;
                if !was_measured && bounds.size.width > px(0.0) {
                    b.measured = true;
                    if !cx.reduce_motion() {
                        window.request_animation_frame();
                    }
                }
            })
            .children(rendered_items)
            .when_some(sliding_indicator, |this, bar| this.child(bar))
    }
}

// ============================================================================
// 4. PageHead
// ============================================================================

/// `PageHead` 键值项（Label 键名 + Name 值）。
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct PageHeadKv {
    /// 键名（11px `ink-3`）。
    pub key: SharedString,
    /// 键值（13px Medium）。
    pub value: SharedString,
    /// 状态色调（常态 `Neutral` 为 `ink`，警示 `Warn`，错误 `Err`）。
    pub tone: StatusTone,
}

impl PageHeadKv {
    /// 创建中性键值项。
    pub fn new(key: impl Into<SharedString>, value: impl Into<SharedString>) -> Self {
        Self {
            key: key.into(),
            value: value.into(),
            tone: StatusTone::Neutral,
        }
    }

    /// 设置状态色调。
    pub fn tone(mut self, tone: StatusTone) -> Self {
        self.tone = tone;
        self
    }
}

/// 86px 实材质页头（`DESIGN.md` Page Head 节）。
///
/// 左侧为每页唯一的一处 24px Geist Pixel Square 主读数（可选拆分 11px `ink-3` 分母与单位）
/// + 最多两组键值；右侧为页级全局控制。
#[derive(IntoElement)]
pub struct PageHead {
    readout: SharedString,
    readout_denominator: Option<SharedString>,
    readout_unit: Option<SharedString>,
    readout_tone: StatusTone,
    kvs: Vec<PageHeadKv>,
    controls: Vec<AnyElement>,
}

impl PageHead {
    /// 创建页头并设置唯一的 24px 像素主读数。
    pub fn new(readout: impl Into<SharedString>) -> Self {
        Self {
            readout: readout.into(),
            readout_denominator: None,
            readout_unit: None,
            readout_tone: StatusTone::Neutral,
            kvs: Vec::new(),
            controls: Vec::new(),
        }
    }

    /// 为主读数附加分母（11px `ink-3`，例如 `"16"` 或 `"/ 16"`，自动规范为 `"/ 16"` 样式）。
    pub fn readout_denominator(mut self, denominator: impl Into<SharedString>) -> Self {
        self.readout_denominator = Some(denominator.into());
        self
    }

    /// 为主读数附加单位标签（11px `ink-3`）。
    pub fn readout_unit(mut self, unit: impl Into<SharedString>) -> Self {
        self.readout_unit = Some(unit.into());
        self
    }

    /// 设置主读数状态色调（例如 429 限流时传 `StatusTone::Warn`）。
    pub fn readout_tone(mut self, tone: StatusTone) -> Self {
        self.readout_tone = tone;
        self
    }

    /// 添加一组键值对（规范建议最多两组）。
    pub fn kv(mut self, kv: PageHeadKv) -> Self {
        if self.kvs.len() < 2 {
            self.kvs.push(kv);
        }
        self
    }

    /// 向右侧控制区添加一个控件。
    pub fn control(mut self, el: impl IntoElement) -> Self {
        self.controls.push(el.into_any_element());
        self
    }
}

impl RenderOnce for PageHead {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);

        let readout_color = match self.readout_tone {
            StatusTone::Neutral => c.ink,
            StatusTone::Live => c.live_fg,
            StatusTone::Warn => c.warn_fg,
            StatusTone::Err => c.err_fg,
        };
        let formatted_denom = self.readout_denominator.map(|denom| {
            let trimmed = denom.trim();
            if trimmed.starts_with('/') {
                SharedString::from(trimmed.to_owned())
            } else {
                SharedString::from(format!("/ {trimmed}"))
            }
        });

        h_flex()
            .w_full()
            .h(tokens.height.page_head)
            .flex_shrink_0()
            .px(tokens.spacing.xl)
            .bg(c.slab)
            .border_b_1()
            .border_color(c.line)
            .items_center()
            .justify_between()
            .gap(tokens.spacing.xl)
            .child(
                h_flex()
                    .min_w_0()
                    .items_center()
                    .gap(tokens.spacing.xl)
                    .child(
                        h_flex()
                            .flex_shrink_0()
                            .items_baseline()
                            .gap(tokens.spacing.xs)
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .whitespace_nowrap()
                                    .text_color(readout_color)
                                    .zp_text(tokens.typography.readout, &fonts)
                                    .zp_tabular_nums()
                                    .child(self.readout),
                            )
                            .when_some(formatted_denom, |this, denom| {
                                this.child(
                                    div()
                                        .flex_shrink_0()
                                        .whitespace_nowrap()
                                        .text_color(c.ink_3)
                                        .zp_text(tokens.typography.label, &fonts)
                                        .zp_tabular_nums()
                                        .child(denom),
                                )
                            })
                            .when_some(self.readout_unit, |this, unit| {
                                this.child(
                                    div()
                                        .flex_shrink_0()
                                        .whitespace_nowrap()
                                        .text_color(c.ink_3)
                                        .zp_text(tokens.typography.label, &fonts)
                                        .child(unit),
                                )
                            }),
                    )
                    .children(self.kvs.into_iter().map(|kv| {
                        let val_color = match kv.tone {
                            StatusTone::Neutral => c.ink,
                            StatusTone::Live => c.live_fg,
                            StatusTone::Warn => c.warn_fg,
                            StatusTone::Err => c.err_fg,
                        };
                        v_flex()
                            .flex_shrink_0()
                            .gap(tokens.spacing.xxs)
                            .child(
                                div()
                                    .whitespace_nowrap()
                                    .text_color(c.ink_3)
                                    .zp_text(tokens.typography.label, &fonts)
                                    .child(kv.key),
                            )
                            .child(
                                div()
                                    .whitespace_nowrap()
                                    .text_color(val_color)
                                    .zp_text(tokens.typography.name, &fonts)
                                    .zp_tabular_nums()
                                    .child(kv.value),
                            )
                    })),
            )
            .child(
                h_flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap(tokens.spacing.sm)
                    .children(self.controls),
            )
    }
}

// ============================================================================
// 5. ListRow
// ============================================================================

/// 56px 列表对象行（`DESIGN.md` List Row 节）。
///
/// - 默认：`bench` 底、名称 `ink-2`、悬停 `hover` 且通过 `.group("row")` 提亮标题至 `ink`；
/// - 选中：`slab` 底、单条 1px 上下发丝线（复用相邻行底线，杜绝 2px 双线）、名称 `ink`；
/// - 未使用：名称降至 `ink-3` 并可显示中性“未使用”标注；
/// - 遵循 `The Drawer Zone Rule`：横向比较信息放名称右侧（`middle`），行尾（`trailing`）仅放次要信息；
///   行内子元素可使用 `.group_hover("row", ...)` 实现悬停显隐。
#[derive(IntoElement)]
pub struct ListRow {
    id: ElementId,
    title: SharedString,
    subtitle: Option<SharedString>,
    subtitle_is_sans: bool,
    selected: bool,
    unused: bool,
    unused_tag: bool,
    leading: Option<AnyElement>,
    leading_icon_path: Option<SharedString>,
    middle: Option<AnyElement>,
    trailing: Option<AnyElement>,
    stop_propagation: bool,
    on_click: Option<ClickHandler>,
}

impl ListRow {
    /// 创建带稳定业务 `ElementId` 的列表行。
    pub fn new(id: impl Into<ElementId>, title: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            subtitle: None,
            subtitle_is_sans: false,
            selected: false,
            unused: false,
            unused_tag: false,
            leading: None,
            leading_icon_path: None,
            middle: None,
            trailing: None,
            stop_propagation: true,
            on_click: None,
        }
    }

    /// 设置技术标识副标题（路径 / URL / 模型 ID，使用 12px `Mono` 字体）。
    pub fn subtitle(mut self, subtitle: impl Into<SharedString>) -> Self {
        self.subtitle = Some(subtitle.into());
        self.subtitle_is_sans = false;
        self
    }

    /// 设置无衬线副标题（普通描述或分类，使用 11px `Label` 字体，避免非技术文案滥用等宽字）。
    pub fn subtitle_sans(mut self, subtitle: impl Into<SharedString>) -> Self {
        self.subtitle = Some(subtitle.into());
        self.subtitle_is_sans = true;
        self
    }

    /// 设置选中态（`slab` 底 + 单条 `line` 发丝线）。
    pub fn selected(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }

    /// 标记为未被任何激活 Agent 使用（名称降为 `ink-3`）。
    pub fn unused(mut self, unused: bool) -> Self {
        self.unused = unused;
        self
    }

    /// 当 `unused == true` 时附加“未使用”中性文字标注（如模型页密钥池）。
    pub fn show_unused_tag(mut self, show: bool) -> Self {
        self.unused_tag = show;
        self
    }

    /// 设置行首自定义插槽（如状态点或复合徽标）。
    pub fn leading(mut self, el: impl IntoElement) -> Self {
        self.leading = Some(el.into_any_element());
        self
    }

    /// 设置行首 17px 无框单色品牌 SVG 图标路径（例如供应商或 MCP 图标）。
    pub fn leading_icon_path(mut self, path: impl Into<SharedString>) -> Self {
        self.leading_icon_path = Some(path.into());
        self
    }

    /// 设置名称列右侧的横向比较区（不受右侧 468px 抽屉遮挡）。
    pub fn middle(mut self, el: impl IntoElement) -> Self {
        self.middle = Some(el.into_any_element());
        self
    }

    /// 设置行尾次要信息/操作区（可使用 `.group_hover("row", ...)` 在悬停时显现）。
    pub fn trailing(mut self, el: impl IntoElement) -> Self {
        self.trailing = Some(el.into_any_element());
        self
    }

    /// 控制点击行时是否阻止事件向父级空白区域冒泡（默认 `true`，避免点击列表行误触发父级空白处关闭抽屉）。
    pub fn stop_propagation(mut self, stop: bool) -> Self {
        self.stop_propagation = stop;
        self
    }

    /// 注册点击事件。
    pub fn on_click(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_click = Some(Rc::new(handler));
        self
    }
}

impl RenderOnce for ListRow {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);

        let bg = if self.selected { c.slab } else { c.bench };
        let title_color = if self.selected {
            c.ink
        } else if self.unused {
            c.ink_3
        } else {
            c.ink_2
        };
        let icon_color = if self.unused { c.ink_3 } else { c.ink };
        let selected = self.selected;
        let stop_propagation = self.stop_propagation;
        let row_id = self.id.clone();
        let subtitle_role = if self.subtitle_is_sans {
            tokens.typography.label
        } else {
            tokens.typography.mono
        };

        h_flex()
            .id(self.id)
            .group("row")
            .w_full()
            .h(tokens.height.list_row)
            .flex_shrink_0()
            .px(tokens.spacing.xl)
            .bg(bg)
            .border_b_1()
            .border_color(c.line)
            .items_center()
            .justify_between()
            .gap(tokens.spacing.lg)
            .when(!selected, |this| {
                this.hover(move |s| s.bg(c.hover_on(bg)))
                    .active(move |s| s.bg(c.pressed_on(bg)))
            })
            .when_some(self.on_click, |this, cb| {
                this.on_click(move |ev, window, cx| {
                    if stop_propagation {
                        cx.stop_propagation();
                    }
                    cb(ev, window, cx);
                })
            })
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .items_center()
                    .gap(tokens.spacing.lg)
                    .when_some(self.leading, |this, el| this.child(el))
                    .when_some(self.leading_icon_path, |this, path| {
                        this.child(
                            svg()
                                .path(path)
                                .size(px_to_rems(17.0))
                                .text_color(icon_color)
                                .flex_shrink_0(),
                        )
                    })
                    .child(
                        v_flex()
                            .w(px_to_rems(220.0))
                            .flex_shrink_0()
                            .overflow_hidden()
                            .gap(tokens.spacing.xxs)
                            .child(
                                h_flex()
                                    .min_w_0()
                                    .items_center()
                                    .gap(tokens.spacing.sm)
                                    .child(
                                        OverflowTooltipText::new(
                                            (row_id.clone(), "title"),
                                            self.title,
                                        )
                                        .role(tokens.typography.name)
                                        .color(title_color)
                                        .group_hover_color("row", c.ink),
                                    )
                                    .when(self.unused && self.unused_tag, |this| {
                                        this.child(
                                            div()
                                                .flex_shrink_0()
                                                .whitespace_nowrap()
                                                .text_color(c.ink_3)
                                                .zp_text(tokens.typography.label, &fonts)
                                                .child("未使用"),
                                        )
                                    }),
                            )
                            .when_some(self.subtitle, |this, sub| {
                                this.child(
                                    OverflowTooltipText::new((row_id, "subtitle"), sub)
                                        .role(subtitle_role)
                                        .color(c.ink_3)
                                        .w_full(),
                                )
                            }),
                    )
                    .when_some(self.middle, |this, mid| {
                        this.child(div().flex_shrink_0().child(mid))
                    }),
            )
            .when_some(self.trailing, |this, tr| {
                this.child(
                    h_flex()
                        .flex_shrink_0()
                        .items_center()
                        .gap(tokens.spacing.sm)
                        .child(tr),
                )
            })
    }
}

// ============================================================================
// 6. DetailDrawer
// ============================================================================

/// 468px 右侧详情抽屉（`DESIGN.md` Detail Drawer 节）。
///
/// - 实材质 `slab` 底 + 左侧 `line-strong` 发丝线 + 抽屉阴影，**不加遮罩**，左侧列表保持可点击；
/// - 自动右缘滑入（240ms `ease-drawer`），通过 `.closing(true)` 触发 180ms `ease-drawer` 滑出，
///   通过 `.content_key(...)` 在抽屉保持打开时执行 160ms 原地内容淡入切换；
/// - 滚动区采用全宽铺满（无外层 24px 边距），使各分区发丝线与行悬停色可贯穿整条 468px 宽度；
/// - 底部操作栏采用内凹 `bench` 表面，与主内容区形成清晰材质层级。
#[derive(IntoElement)]
pub struct DetailDrawer {
    id: ElementId,
    title: SharedString,
    subtitle: Option<SharedString>,
    icon_path: Option<SharedString>,
    content_key: Option<SharedString>,
    instant_swap: bool,
    closing: bool,
    sub_header: Option<AnyElement>,
    body: Vec<AnyElement>,
    footer: Option<AnyElement>,
    on_close: Option<ClickHandler>,
}

impl DetailDrawer {
    /// 创建详情抽屉。
    pub fn new(id: impl Into<ElementId>, title: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            subtitle: None,
            icon_path: None,
            content_key: None,
            instant_swap: false,
            closing: false,
            sub_header: None,
            body: Vec::new(),
            footer: None,
            on_close: None,
        }
    }

    /// 设置副标题（技术标识 / URL / 命令，使用单行截断 `OverflowTooltipText`，仅溢出时悬停展示完整值）。
    pub fn subtitle(mut self, subtitle: impl Into<SharedString>) -> Self {
        self.subtitle = Some(subtitle.into());
        self
    }

    /// 设置标题栏前置 17px 无框单色品牌 SVG 图标路径。
    pub fn icon_path(mut self, path: impl Into<SharedString>) -> Self {
        self.icon_path = Some(path.into());
        self
    }

    /// 设置内容切换键：抽屉保持打开状态下键变化时触发 160ms `ease-out` 原地淡入，不重新滑入抽屉。
    pub fn content_key(mut self, key: impl Into<SharedString>) -> Self {
        self.content_key = Some(key.into());
        self
    }

    /// 键盘连续导航时禁用内容原地淡入动画，保持 `0ms` 即时响应（Emil 高频键盘规则）。
    pub fn instant_swap(mut self, instant: bool) -> Self {
        self.instant_swap = instant;
        self
    }

    /// 标记抽屉正在执行关闭退场动画（180ms `ease-drawer` 滑向右缘）。
    pub fn closing(mut self, closing: bool) -> Self {
        self.closing = closing;
        self
    }

    /// 设置固定子顶栏（紧贴标题栏下方、滚动体上方，不随正文滚出视口，适合分段标签与筛选栏）。
    pub fn sub_header(mut self, el: impl IntoElement) -> Self {
        self.sub_header = Some(el.into_any_element());
        self
    }

    /// 添加抽屉内容分区（全宽 468px，由分区自行管理内边距与发丝线）。
    pub fn child(mut self, el: impl IntoElement) -> Self {
        self.body.push(el.into_any_element());
        self
    }

    /// 设置底部固定操作栏（内凹 `bench` 表面，遵循 `The Fixed Position Rule`）。
    pub fn footer(mut self, el: impl IntoElement) -> Self {
        self.footer = Some(el.into_any_element());
        self
    }

    /// 注册关闭按钮回调。
    pub fn on_close(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_close = Some(Rc::new(handler));
        self
    }
}

impl RenderOnce for DetailDrawer {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let m = tokens.motion;

        let drawer_id = self.id.clone();
        let drawer_w_px = responsive_drawer_width(window, cx);
        let closing = self.closing;
        let has_subtitle = self.subtitle.is_some();

        let close_btn = ZpButton::new((drawer_id.clone(), "close"))
            .icon_only()
            .icon(IconName::Close)
            .tooltip("关闭抽屉（Esc）")
            .when_some(self.on_close, |btn, cb| {
                btn.on_click(move |ev, window, cx| cb(ev, window, cx))
            });

        // 抽屉保持打开状态下切换对象时，使用固定键可打断 `transition`（160ms ease-out）执行轻滑 + 淡入，
        // 避免单调递增值键泄露；`instant_swap` 或 `reduced_motion` 时严格 0ms 直切。
        let body_scroll_handle = window
            .use_keyed_state((drawer_id.clone(), "body-scroll"), cx, |_, _| {
                ScrollHandle::new()
            })
            .read(cx)
            .clone();

        let (content_opacity, content_offset_x) = match self.content_key {
            Some(key) => {
                let swap_state = window.use_keyed_state(
                    (drawer_id.clone(), "content-swap-state"),
                    cx,
                    |_, _| (key.clone(), false, false),
                );
                let (parity, ever_swapped) = {
                    let needs_bump = swap_state.read(cx).0 != key;
                    if needs_bump {
                        body_scroll_handle.set_offset(point(px(0.0), px(0.0)));
                        swap_state.update(cx, |(last_key, parity, ever_swapped), _| {
                            *last_key = key.clone();
                            *parity = !*parity;
                            *ever_swapped = true;
                        });
                    }
                    let st = swap_state.read(cx);
                    (st.1, st.2)
                };
                let target = if parity { 1.0_f32 } else { 0.0_f32 };
                let swap_dur = if !ever_swapped || self.instant_swap || cx.reduce_motion() {
                    Duration::ZERO
                } else {
                    m.drawer_switch
                };
                let sampled = transition(
                    (drawer_id.clone(), "content-swap-t"),
                    target,
                    Transition::new(swap_dur).easing(m.gpui_ease_out()),
                    window,
                    cx,
                );
                if !ever_swapped || self.instant_swap || cx.reduce_motion() {
                    (1.0_f32, px(0.0))
                } else {
                    let t = (1.0 - (target - sampled).abs()).clamp(0.0, 1.0);
                    (0.35 + 0.65 * opacity_leads_motion(t), px(8.0 * (1.0 - t)))
                }
            }
            None => (1.0_f32, px(0.0)),
        };

        let last_scrollable = window
            .use_keyed_state((drawer_id.clone(), "body-scrollable"), cx, |_, _| {
                Rc::new(Cell::new(false))
            })
            .read(cx)
            .clone();
        let scroll_handle_prepaint = body_scroll_handle.clone();

        let body_content = v_flex()
            .relative()
            .left(content_offset_x)
            .opacity(content_opacity)
            .w_full()
            .on_prepaint(move |_bounds, window, _cx| {
                let scrollable = scroll_handle_prepaint.max_offset().y > px(1.0);
                if last_scrollable.replace(scrollable) != scrollable {
                    window.request_animation_frame();
                }
            })
            .children(self.body);

        // 基于 gpui_kit::base::Presence 的可打断抽屉进出场（64px 滑程，240ms 进 / 180ms 出，ease-drawer）
        let slide_duration = if closing {
            m.drawer_exit
        } else {
            m.drawer_enter
        };
        let presence = Presence::new((drawer_id.clone(), "presence"), !closing)
            .transition(Transition::new(slide_duration).easing(m.gpui_ease_drawer()))
            .sample(window, cx);
        let p = presence.progress.clamp(0.0, 1.0);
        let drawer_shadows = tokens.shadow.drawer_shadows();
        let slide_travel = px(64.0).min(drawer_w_px);
        let slide_offset = slide_travel * (1.0 - p);
        // 透明先于位移落定：进场前 60% 内即达 1.0，大抽屉全程零回弹
        let drawer_opacity = if closing {
            p
        } else {
            0.15 + 0.85 * opacity_leads_motion(p)
        };

        v_flex()
            .id(self.id)
            .relative()
            .left(slide_offset)
            .opacity(drawer_opacity)
            .shadow(scale_shadows(&drawer_shadows, drawer_opacity.powi(3)))
            .w(drawer_w_px)
            .h_full()
            .flex_shrink_0()
            .bg(c.slab)
            .border_l_1()
            .border_color(c.line_strong)
            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                // 避免点击抽屉内部冒泡到列表空白处误关抽屉
                cx.stop_propagation();
            })
            // 标题栏（min_h 56px 对齐 4px 网格与 SyncDiffModal，Title 18px/600 + 可选 17px 品牌图标 + 截断单行 mono 副标题）
            .child(
                h_flex()
                    .id((drawer_id.clone(), "header"))
                    .test_support()
                    .w_full()
                    .min_h(tokens.height.list_row)
                    .flex_shrink_0()
                    .px(tokens.spacing.xl)
                    .py(tokens.spacing.md)
                    .border_b_1()
                    .border_color(c.line)
                    .when(has_subtitle, |this| this.items_start())
                    .when(!has_subtitle, |this| this.items_center())
                    .justify_between()
                    .gap(tokens.spacing.md)
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap(tokens.spacing.xs)
                            .child(
                                h_flex()
                                    .min_w_0()
                                    .items_center()
                                    .gap(tokens.spacing.sm)
                                    .when_some(self.icon_path, |this, path| {
                                        this.child(
                                            svg()
                                                .path(path)
                                                .size(px_to_rems(17.0))
                                                .text_color(c.ink)
                                                .flex_shrink_0(),
                                        )
                                    })
                                    .child(
                                        OverflowTooltipText::new(
                                            (drawer_id.clone(), "title"),
                                            self.title,
                                        )
                                        .role(tokens.typography.title)
                                        .color(c.ink)
                                        .tabular_nums(true)
                                        .flex_1(),
                                    ),
                            )
                            .when_some(self.subtitle, |this, sub| {
                                this.child(
                                    OverflowTooltipText::new((drawer_id.clone(), "subtitle"), sub)
                                        .role(tokens.typography.mono)
                                        .color(c.ink_3)
                                        .w_full(),
                                )
                            }),
                    )
                    .child(close_btn),
            )
            // 可选固定子顶栏（不随正文滚动，如系统抽屉分段导航、筛选条）
            .when_some(self.sub_header, |this, sub| {
                this.child(div().w_full().flex_shrink_0().child(sub))
            })
            // 全宽可滚动内容区（自动挂载上下 ScrollEdgeFade + 垂直 Scrollbar，杜绝硬裁文字边缘）
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_hidden()
                    .child(
                        v_flex()
                            .id((drawer_id.clone(), "body"))
                            .size_full()
                            .overflow_y_scroll()
                            .track_scroll(&body_scroll_handle)
                            .on_scroll(move |_, window, _| {
                                window.refresh();
                            })
                            .child(body_content),
                    )
                    .child(
                        ScrollEdgeFade::vertical(c.slab)
                            .id((drawer_id, "body-fade"))
                            .from_scroll_handle(&body_scroll_handle),
                    )
                    .child(
                        div()
                            .absolute()
                            .inset_0()
                            .child(Scrollbar::vertical(&body_scroll_handle)),
                    ),
            )
            // 可选固定底栏（内凹 bench 表面）
            .when_some(self.footer, |this, footer| {
                this.child(
                    h_flex()
                        .w_full()
                        .flex_shrink_0()
                        .py(tokens.spacing.md)
                        .px(tokens.spacing.xl)
                        .bg(c.bench)
                        .border_t_1()
                        .border_color(c.line)
                        .items_center()
                        .justify_between()
                        .gap(tokens.spacing.sm)
                        .child(footer),
                )
            })
    }
}

// ============================================================================
// 7. MeterSegments
// ============================================================================

/// 计量竖条规格（工作台小号 4×12px，模型页大号 8×16px）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MeterSize {
    /// 工作台路由条：4×12px，1px 圆角。
    #[default]
    Small,
    /// 模型页列表：8×16px，2px 圆角。
    Large,
}

/// 单把 API Key 在计量竖条中的状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeySegmentState {
    /// 正在承接请求：实心。
    Active,
    /// 故障转移备用 Key：变淡（透明度 0.28）。
    Standby,
    /// 已停用：空心（`line-strong` 1px 描边）。
    Disabled,
    /// 限流（429）：`warn` 实心。
    RateLimited,
    /// 异常 / 鉴权失败：`err` 实心。
    Error,
}

/// API Key 池计量竖条（`DESIGN.md` Meter Segments 节）。
#[derive(IntoElement)]
pub struct MeterSegments {
    id: ElementId,
    segments: Vec<KeySegmentState>,
    size: MeterSize,
    summary_text: Option<SharedString>,
}

impl MeterSegments {
    /// 创建计量竖条。
    pub fn new(id: impl Into<ElementId>, segments: Vec<KeySegmentState>) -> Self {
        Self {
            id: id.into(),
            segments,
            size: MeterSize::Small,
            summary_text: None,
        }
    }

    /// 使用小号 4×12px（工作台）。
    pub fn small(mut self) -> Self {
        self.size = MeterSize::Small;
        self
    }

    /// 使用大号 8×16px（模型页）。
    pub fn large(mut self) -> Self {
        self.size = MeterSize::Large;
        self
    }

    /// 可选附加文本摘要（如 `"3/4"` 或 `"429"`，作为第二非色彩线索）。
    pub fn summary(mut self, text: impl Into<SharedString>) -> Self {
        self.summary_text = Some(text.into());
        self
    }
}

impl RenderOnce for MeterSegments {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);

        // 健康竖条默认采用克制的 c.ink_2，悬停时在固定垂直槽位内以 120ms ease-out 居中抬升并提亮（零布局偏移）：
        // - Small：固定 16px 槽位内 12px → 15px
        // - Large：固定 18px 槽位内 16px → 18px
        let ((w, rest_h), hover_h, slot_h, radius) = match self.size {
            MeterSize::Small => (
                tokens.layout.meter_small,
                tokens.layout.meter_small.1 + px(3.0),
                px(16.0),
                tokens.radius.px,
            ),
            MeterSize::Large => (
                tokens.layout.meter_large,
                tokens.layout.meter_large.1 + px(2.0),
                tokens.layout.meter_large.1 + px(2.0),
                tokens.radius.xs,
            ),
        };
        let hover = use_smooth_hover(self.id.clone(), true, window, cx);
        let hover_t = hover.progress();
        let lifted_h = px(f32::from(rest_h) + (f32::from(hover_h) - f32::from(rest_h)) * hover_t);
        let active_bar_bg = hover.lerp_color(c.ink_2, c.ink);
        let standby_opacity = 0.28 + (0.45 - 0.28) * hover_t;

        let has_warn = self
            .segments
            .iter()
            .any(|s| matches!(s, KeySegmentState::RateLimited));
        let has_err = self
            .segments
            .iter()
            .any(|s| matches!(s, KeySegmentState::Error));
        let summary_color = if has_err {
            c.err_fg
        } else if has_warn {
            c.warn_fg
        } else {
            c.ink_3
        };

        h_flex()
            .id(self.id.clone())
            .flex_shrink_0()
            .items_center()
            .gap(tokens.spacing.sm)
            .on_hover(hover.on_hover())
            .child(
                h_flex()
                    .flex_shrink_0()
                    .h(slot_h)
                    .items_center()
                    .gap(tokens.layout.meter_gap)
                    .children(self.segments.into_iter().map(|state| {
                        let base = div().w(w).rounded(radius).flex_shrink_0();
                        match state {
                            KeySegmentState::Active => base.h(lifted_h).bg(active_bar_bg),
                            KeySegmentState::Standby => {
                                base.h(rest_h).bg(c.ink_2).opacity(standby_opacity)
                            }
                            KeySegmentState::Disabled => {
                                base.h(rest_h).border_1().border_color(c.line_strong)
                            }
                            KeySegmentState::RateLimited => base.h(lifted_h).bg(c.warn),
                            KeySegmentState::Error => base.h(lifted_h).bg(c.err),
                        }
                    })),
            )
            .when_some(self.summary_text, |this, text| {
                this.child(
                    div()
                        .flex_shrink_0()
                        .whitespace_nowrap()
                        .text_color(summary_color)
                        .zp_text(tokens.typography.mono, &fonts)
                        .zp_tabular_nums()
                        .child(text),
                )
            })
    }
}

// ============================================================================
// 8. ZpCheckbox & CheckboxGridCell
// ============================================================================

/// 共享方形勾选框（`DESIGN.md` Checkbox 规范：12×12px、4px 圆角、按下居中收缩至 ~0.84 比例、140ms 对勾过渡）。
///
/// 可独立用于模型可见性勾选（复基 `gpui_kit::base::Checkbox`，带 `Role::CheckBox`、键盘 `tab_stop`、
/// 内描边聚焦环与 Space/Enter 切换），也可由 `CheckboxGridCell` 以 `focusable(false)` 复用。
#[derive(IntoElement)]
pub struct ZpCheckbox {
    id: ElementId,
    checked: bool,
    disabled: bool,
    focusable: bool,
    accessibility_label: Option<SharedString>,
    pressed_override: Option<bool>,
    on_toggle: Option<ClickHandler>,
}

impl ZpCheckbox {
    /// 创建方形勾选框。
    pub fn new(id: impl Into<ElementId>, checked: bool) -> Self {
        Self {
            id: id.into(),
            checked,
            disabled: false,
            focusable: true,
            accessibility_label: None,
            pressed_override: None,
            on_toggle: None,
        }
    }

    /// 设置禁用态。
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// 控制是否独立参与键盘 Tab 焦点（嵌入在可聚焦整行控件中时可设为 `false` 避免重复焦点）。
    pub fn focusable(mut self, focusable: bool) -> Self {
        self.focusable = focusable;
        self
    }

    /// 设置无障碍朗读名称。
    pub fn accessibility_label(mut self, label: impl Into<SharedString>) -> Self {
        self.accessibility_label = Some(label.into());
        self
    }

    /// 由外层容器驱动按下态（如整格点击 `CheckboxGridCell` 时联动内部 12px → 10px 收缩动效）。
    pub fn pressed(mut self, pressed: bool) -> Self {
        self.pressed_override = Some(pressed);
        self
    }

    /// 注册切换回调（禁用态下不触发）。
    pub fn on_toggle(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_toggle = Some(Rc::new(handler));
        self
    }
}

impl RenderOnce for ZpCheckbox {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;

        let disabled = self.disabled;
        let pressed_state = window.use_keyed_state((self.id.clone(), "pressed"), cx, |_, _| false);
        let is_pressed = !disabled
            && self
                .pressed_override
                .unwrap_or_else(|| *pressed_state.read(cx));

        // 120ms ease-out 居中收缩 12px -> ~10px（0.84 比例），固定 12×12 槽位零布局抖动
        let press_t = transition(
            (self.id.clone(), "press"),
            if is_pressed { 1.0_f32 } else { 0.0_f32 },
            Transition::new(tokens.motion.press).easing(tokens.motion.gpui_ease_out()),
            window,
            cx,
        );
        // 140ms 对勾进出过渡：勾选时保留微小控件专属触感微弹，取消勾选以 ease-out 干脆收起；reduced_motion 下自动直切
        let check_easing = if !disabled && self.checked {
            tactile_pop_easing()
        } else {
            tokens.motion.gpui_ease_out()
        };
        let check_t = transition(
            (self.id.clone(), "check-mark"),
            if !disabled && self.checked {
                1.0_f32
            } else {
                0.0_f32
            },
            Transition::new(Duration::from_millis(140)).easing(check_easing),
            window,
            cx,
        );
        let check_opacity = check_t.clamp(0.0, 1.0);

        let base_px = tokens.layout.checkbox_size.to_pixels(window.rem_size());
        let scale = 1.0 - (1.0 - tokens.motion.checkbox_press_scale) * press_t;
        let box_size = base_px * scale;
        let check_size = px(9.0 * scale * (0.65 + 0.35 * check_t.max(0.0)));
        let focus_stroke_width = tokens.layout.focus_stroke_width;

        let press_down = pressed_state.clone();
        let press_up = pressed_state.clone();
        let press_up_out = pressed_state;

        let inner_box = BaseCheckboxIndicator::new()
            .checked(self.checked)
            .disabled(disabled)
            .relative()
            .size(box_size)
            .flex_shrink_0()
            .rounded(tokens.radius.sm)
            .flex()
            .items_center()
            .justify_center()
            .map(|this| {
                if disabled {
                    this.border_1().border_color(c.line)
                } else {
                    this.border_1()
                        .border_color(if check_opacity > 0.5 {
                            c.ink
                        } else {
                            c.line_strong
                        })
                        .when(check_opacity > 0.01, |this| {
                            this.bg(c.ink.opacity(check_opacity)).child(
                                Icon::new(IconName::Check)
                                    .size(check_size)
                                    .text_color(c.ink_inv)
                                    .opacity(check_opacity),
                            )
                        })
                }
            });

        if self.focusable {
            BaseCheckbox::new(self.id)
                .checked(self.checked)
                .disabled(disabled)
                .when_some(self.accessibility_label, |this, label| {
                    this.accessibility_label(label)
                })
                .size(tokens.layout.checkbox_size)
                .flex_shrink_0()
                .rounded(tokens.radius.sm)
                .flex()
                .items_center()
                .justify_center()
                .when(!disabled, |this| {
                    this.focus_visible(move |s| {
                        s.shadow(inset_focus_shadow(c.ink, focus_stroke_width))
                    })
                })
                .when(!disabled && self.pressed_override.is_none(), |this| {
                    this.on_mouse_down(MouseButton::Left, move |_, _, cx| {
                        press_down.update(cx, |v, cx| {
                            if !*v {
                                *v = true;
                                cx.notify();
                            }
                        });
                    })
                    .on_mouse_up(MouseButton::Left, move |_, _, cx| {
                        press_up.update(cx, |v, cx| {
                            if *v {
                                *v = false;
                                cx.notify();
                            }
                        });
                    })
                    .on_mouse_up_out(MouseButton::Left, move |_, _, cx| {
                        press_up_out.update(cx, |v, cx| {
                            if *v {
                                *v = false;
                                cx.notify();
                            }
                        });
                    })
                })
                .when_some(self.on_toggle, |this, cb| {
                    this.on_change(move |_next, ev, window, cx| cb(ev, window, cx))
                })
                .child(inner_box)
                .into_any_element()
        } else {
            div()
                .id(self.id)
                .size(tokens.layout.checkbox_size)
                .flex_shrink_0()
                .rounded(tokens.radius.sm)
                .flex()
                .items_center()
                .justify_center()
                .when(!disabled && self.pressed_override.is_none(), |this| {
                    this.on_mouse_down(MouseButton::Left, move |_, _, cx| {
                        press_down.update(cx, |v, cx| {
                            if !*v {
                                *v = true;
                                cx.notify();
                            }
                        });
                    })
                    .on_mouse_up(MouseButton::Left, move |_, _, cx| {
                        press_up.update(cx, |v, cx| {
                            if *v {
                                *v = false;
                                cx.notify();
                            }
                        });
                    })
                    .on_mouse_up_out(MouseButton::Left, move |_, _, cx| {
                        press_up_out.update(cx, |v, cx| {
                            if *v {
                                *v = false;
                                cx.notify();
                            }
                        });
                    })
                })
                .when_some(if disabled { None } else { self.on_toggle }, |this, cb| {
                    this.on_click(move |ev, window, cx| cb(ev, window, cx))
                })
                .child(inner_box)
                .into_any_element()
        }
    }
}

/// 工作台工具勾选框网格单元（`DESIGN.md` Checkbox Grid 节：高 48px，复用 `ZpCheckbox` 12px 4px 圆角勾选框）。
#[derive(IntoElement)]
pub struct CheckboxGridCell {
    id: ElementId,
    label: SharedString,
    checked: bool,
    pending_sync: bool,
    unsupported_reason: Option<SharedString>,
    icon: Option<IconName>,
    icon_path: Option<SharedString>,
    trailing_meta: Option<SharedString>,
    load_mode: Option<SharedString>,
    on_toggle: Option<ClickHandler>,
}

impl CheckboxGridCell {
    /// 创建勾选框网格单元。
    pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>, checked: bool) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            checked,
            pending_sync: false,
            unsupported_reason: None,
            icon: None,
            icon_path: None,
            trailing_meta: None,
            load_mode: None,
            on_toggle: None,
        }
    }

    /// 标记为待写入（右上角出现绝对定位 `4×4px` `warn` 方点，零布局偏移）。
    pub fn pending_sync(mut self, pending: bool) -> Self {
        self.pending_sync = pending;
        self
    }

    /// 标记不支持原因（绝不静默禁用；以 AA 对比度 `ink-3` 呈现）。
    pub fn unsupported_reason(mut self, reason: impl Into<SharedString>) -> Self {
        self.unsupported_reason = Some(reason.into());
        self
    }

    /// 设置内置工具图标。
    pub fn icon(mut self, icon: IconName) -> Self {
        self.icon = Some(icon);
        self
    }

    /// 设置无框单色 SVG 工具图标路径（优先于 `icon`）。
    pub fn icon_path(mut self, path: impl Into<SharedString>) -> Self {
        self.icon_path = Some(path.into());
        self
    }

    /// 设置行尾安静元信息（如基线延迟 `"14ms"` 或 `"100.0s"`，最小 `46px` 右对齐槽位）。
    pub fn trailing_meta(mut self, meta: impl Into<SharedString>) -> Self {
        self.trailing_meta = Some(meta.into());
        self
    }

    /// 设置悬停显现的加载方式提示（如 `"常驻"` / `"按需"`），在固定占位槽内通过透明度显隐，不挤动布局。
    pub fn load_mode(mut self, mode: impl Into<SharedString>) -> Self {
        self.load_mode = Some(mode.into());
        self
    }

    /// 注册切换回调（支持鼠标点击及键盘聚焦后 Space/Enter 触发）。
    pub fn on_toggle(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_toggle = Some(Rc::new(handler));
        self
    }
}

impl RenderOnce for CheckboxGridCell {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);

        let unsupported = self.unsupported_reason.is_some();
        let bg = if self.checked && !unsupported {
            c.slab
        } else {
            c.bench
        };
        let hover_bg = c.hover_on(bg);
        let pressed_bg = c.pressed_on(bg);
        // AA 对比度：停用/不支持文案提升至 ink-3，不再使用不可读的 ink-4
        let label_color = if unsupported {
            c.ink_3
        } else if self.checked {
            c.ink
        } else {
            c.ink_3
        };
        let icon_color = if unsupported {
            c.ink_3.opacity(0.6)
        } else {
            label_color
        };

        let cell_id = self.id.clone();
        let focus_handle = (!unsupported).then(|| {
            window
                .use_keyed_state((cell_id.clone(), "focus"), cx, |_, cx| {
                    cx.focus_handle().tab_stop(true)
                })
                .read(cx)
                .clone()
        });
        let pressed_state = window.use_keyed_state((cell_id.clone(), "pressed"), cx, |_, _| false);
        let is_pressed = !unsupported && *pressed_state.read(cx);
        let focus_stroke_width = tokens.layout.focus_stroke_width;

        let press_down = pressed_state.clone();
        let press_up = pressed_state.clone();
        let press_up_out = pressed_state;

        let checkbox = ZpCheckbox::new((cell_id.clone(), "cb"), self.checked)
            .disabled(unsupported)
            .focusable(false)
            .pressed(is_pressed);

        let icon_el: Option<AnyElement> = if let Some(path) = self.icon_path {
            Some(
                svg()
                    .path(path)
                    .size(px_to_rems(14.0))
                    .text_color(icon_color)
                    .flex_shrink_0()
                    .into_any_element(),
            )
        } else {
            self.icon.map(|icon| {
                Icon::new(icon)
                    .size(px_to_rems(14.0))
                    .text_color(icon_color)
                    .into_any_element()
            })
        };

        let mut label_el = OverflowTooltipText::new((cell_id.clone(), "label"), self.label.clone())
            .role(tokens.typography.name)
            .color(label_color)
            .flex_1();
        if !unsupported && !self.checked {
            label_el = label_el.group_hover_color("grid-cell", c.ink_2);
        }

        h_flex()
            .id(self.id)
            .role(Role::CheckBox)
            .aria_toggled(if self.checked && !unsupported {
                Toggled::True
            } else {
                Toggled::False
            })
            .aria_label(self.label)
            .group("grid-cell")
            .relative()
            .w_full()
            .h(tokens.height.grid_cell)
            .px(tokens.spacing.xl)
            .bg(bg)
            .border_b_1()
            .border_color(c.line)
            .items_center()
            .justify_between()
            .gap(tokens.spacing.sm)
            .when_some(focus_handle, |this, fh| {
                this.track_focus(&fh)
                    .focus_visible(move |s| s.shadow(inset_focus_shadow(c.ink, focus_stroke_width)))
            })
            .when(!unsupported, |this| {
                this.hover(move |s| s.bg(hover_bg))
                    .active(move |s| s.bg(pressed_bg))
                    .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                        press_down.update(cx, |v, cx| {
                            if !*v {
                                *v = true;
                                cx.notify();
                            }
                        });
                    })
                    .on_mouse_up(MouseButton::Left, move |_, _, cx| {
                        press_up.update(cx, |v, cx| {
                            if *v {
                                *v = false;
                                cx.notify();
                            }
                        });
                    })
                    .on_mouse_up_out(MouseButton::Left, move |_, _, cx| {
                        press_up_out.update(cx, |v, cx| {
                            if *v {
                                *v = false;
                                cx.notify();
                            }
                        });
                    })
                    .when_some(self.on_toggle, |this, cb| {
                        this.on_click(move |ev, window, cx| cb(ev, window, cx))
                    })
            })
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .items_center()
                    .gap(tokens.spacing.sm)
                    .child(checkbox)
                    .when_some(icon_el, |this, el| this.child(el))
                    .child(label_el),
            )
            .child(
                h_flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap(tokens.spacing.sm)
                    .when(!unsupported, |this| {
                        this.when_some(self.load_mode, |this, mode| {
                            this.child(
                                div()
                                    .flex_shrink_0()
                                    .whitespace_nowrap()
                                    .opacity(0.0)
                                    .group_hover("grid-cell", |s| s.opacity(1.0))
                                    .text_color(c.ink_3)
                                    .zp_text(tokens.typography.label, &fonts)
                                    .child(mode),
                            )
                        })
                        .when_some(self.trailing_meta, |this, meta| {
                            let trailing = div()
                                .min_w(px_to_rems(46.0))
                                .flex_shrink_0()
                                .flex()
                                .justify_end()
                                .whitespace_nowrap()
                                .text_color(c.ink_3)
                                .zp_text(tokens.typography.mono, &fonts)
                                .zp_tabular_nums()
                                .child(meta);
                            #[cfg(test)]
                            let trailing = trailing
                                .id((cell_id.clone(), "trailing-meta"))
                                .test_support();
                            this.child(trailing)
                        })
                    })
                    .when_some(self.unsupported_reason, |this, reason| {
                        this.child(
                            OverflowTooltipText::new((cell_id, "unsupported"), reason)
                                .role(tokens.typography.label)
                                .color(c.ink_3)
                                .max_w(px_to_rems(160.0)),
                        )
                    }),
            )
            // 待写入以右上角绝对定位 4×4px warn 方点表达（对齐 AgentStrip 视觉语言，零布局偏移）
            .when(!unsupported && self.pending_sync, |this| {
                this.child(
                    div()
                        .absolute()
                        .top(tokens.spacing.sm)
                        .right(tokens.spacing.sm)
                        .size(px(4.0))
                        .bg(c.warn),
                )
            })
    }
}

// ============================================================================
// 9. AgentStrip
// ============================================================================

/// 能力页 Agent 条单格状态。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentChipState {
    /// 已分配并已写入：实色。
    Assigned,
    /// 未分配：淡色（`ink-3` @ 0.45 透明度，浅深双主题可读）。
    Unassigned,
    /// 已修改为待写入：实色 + 右上角 `warn` 4px 方点。
    PendingWrite,
    /// 已修改为待移除：淡色 + 右上角 `warn` 4px 方点。
    PendingRemove,
    /// 不支持该能力：无框居中 `7×1px` 短横线，悬停说明原因。
    Unsupported(SharedString),
}

/// Agent 条单个芯片数据。
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct AgentChip {
    /// Agent 稳定业务标识（如 `"claude-code"`）。
    pub id: SharedString,
    /// 1–2 字符缩写或代号（仅在未提供 `icon_path` 时作为无框极简回退）。
    pub short_label: SharedString,
    /// 完整名称（用于悬停提示）。
    pub full_name: SharedString,
    /// 可选单色品牌 SVG 图标路径（优先渲染 14px 无框单色 SVG）。
    pub icon_path: Option<SharedString>,
    /// 当前分配状态。
    pub state: AgentChipState,
}

impl AgentChip {
    /// 构造 Agent 芯片。
    pub fn new(
        id: impl Into<SharedString>,
        short_label: impl Into<SharedString>,
        full_name: impl Into<SharedString>,
        state: AgentChipState,
    ) -> Self {
        Self {
            id: id.into(),
            short_label: short_label.into(),
            full_name: full_name.into(),
            icon_path: None,
            state,
        }
    }

    /// 设置无框单色品牌 SVG 图标路径。
    pub fn icon_path(mut self, path: impl Into<SharedString>) -> Self {
        self.icon_path = Some(path.into());
        self
    }
}

/// `AgentStrip` 默认最多直接展示的槽位数（超出时优先展示活跃/待同步项并收拢至交互式 `+N` 弹层）。
pub const MAX_VISIBLE_AGENT_CHIPS: usize = 6;

/// 能力页与模型页 Agent 分配条（`DESIGN.md` Agent Strip 节：22px 无框单色品牌图标、右上角 `warn` 方点、不支持显示无框 7×1px 短横线）。
///
/// - 当 `agents.len() > max_visible` 时，在保持原有 `agent_order` 相对顺序的前提下，
///   将活跃/待同步（`Assigned | PendingWrite | PendingRemove`）优先前置，
///   其余项收拢为交互式 `+N` 弹层触发器，点击即可在原位一步切换任意 Agent 分配而无需打开侧抽屉；
/// - 当 `on_toggle` 为 `None`（只读态）时不渲染按钮悬停态，避免误导用户可点击。
#[derive(IntoElement)]
pub struct AgentStrip {
    id: ElementId,
    agents: Vec<AgentChip>,
    max_visible: usize,
    on_toggle: Option<SelectHandler>,
}

impl AgentStrip {
    /// 创建 Agent 分配条。
    pub fn new(id: impl Into<ElementId>, agents: Vec<AgentChip>) -> Self {
        Self {
            id: id.into(),
            agents,
            max_visible: MAX_VISIBLE_AGENT_CHIPS,
            on_toggle: None,
        }
    }

    /// 设置最多直接展示的 Agent 槽位数（下限 `2`，超出时末尾 1 格用于交互式 `+N` 弹层）。
    pub fn max_visible(mut self, max: usize) -> Self {
        self.max_visible = max.max(2);
        self
    }

    /// 注册单格切换回调（不支持项不触发；提供回调后各交互格自动获得键盘焦点与 Space/Enter 切换）。
    pub fn on_toggle(
        mut self,
        handler: impl Fn(&SharedString, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_toggle = Some(Rc::new(handler));
        self
    }
}

/// 生成 `AgentStrip` 单格悬停提示文案（统一采用全角冒号，禁止 `·` 中点拼接）。
#[inline]
pub(crate) fn agent_chip_tooltip(full_name: &str, state: &AgentChipState) -> SharedString {
    match state {
        AgentChipState::Assigned => SharedString::from(format!("{full_name}：已写入")),
        AgentChipState::Unassigned => SharedString::from(format!("{full_name}：未分配")),
        AgentChipState::PendingWrite => SharedString::from(format!("{full_name}：待写入")),
        AgentChipState::PendingRemove => SharedString::from(format!("{full_name}：待移除")),
        AgentChipState::Unsupported(reason) => SharedString::from(format!("{full_name}：{reason}")),
    }
}

fn is_chip_priority_active(state: &AgentChipState) -> bool {
    matches!(
        state,
        AgentChipState::Assigned | AgentChipState::PendingWrite | AgentChipState::PendingRemove
    )
}

fn is_chip_pending(state: &AgentChipState) -> bool {
    matches!(
        state,
        AgentChipState::PendingWrite | AgentChipState::PendingRemove
    )
}

impl RenderOnce for AgentStrip {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let strip_id = self.id.clone();
        let on_toggle = self.on_toggle;
        let focus_stroke_width = tokens.layout.focus_stroke_width;
        let max_visible = self.max_visible.max(2);

        let all_agents = self.agents;
        let has_overflow = all_agents.len() > max_visible;
        let (visible_chips, overflow_chips): (Vec<AgentChip>, Vec<AgentChip>) = if !has_overflow {
            (all_agents.clone(), Vec::new())
        } else {
            let visible_cap = max_visible.saturating_sub(1).max(1);
            let mut active_indices = Vec::new();
            let mut rest_indices = Vec::new();
            for (idx, chip) in all_agents.iter().enumerate() {
                if is_chip_priority_active(&chip.state) {
                    active_indices.push(idx);
                } else {
                    rest_indices.push(idx);
                }
            }
            let mut visible_indices = Vec::with_capacity(visible_cap);
            for idx in active_indices.into_iter().chain(rest_indices) {
                if visible_indices.len() < visible_cap {
                    visible_indices.push(idx);
                } else {
                    break;
                }
            }
            let visible = visible_indices
                .iter()
                .map(|&i| all_agents[i].clone())
                .collect::<Vec<_>>();
            let overflow = all_agents
                .iter()
                .enumerate()
                .filter(|(i, _)| !visible_indices.contains(i))
                .map(|(_, chip)| chip.clone())
                .collect::<Vec<_>>();
            (visible, overflow)
        };

        let mut rendered_chips =
            Vec::with_capacity(visible_chips.len() + usize::from(has_overflow));
        for chip in visible_chips {
            let chip_id = chip.id.clone();
            let handler = on_toggle.clone();
            let is_unsupported = matches!(chip.state, AgentChipState::Unsupported(_));
            let interactive = !is_unsupported && handler.is_some();

            let (fg, has_warn_dot) = match &chip.state {
                AgentChipState::Assigned => (c.ink, false),
                AgentChipState::Unassigned => (c.ink_3.opacity(0.45), false),
                AgentChipState::PendingWrite => (c.ink, true),
                AgentChipState::PendingRemove => (c.ink_3.opacity(0.45), true),
                AgentChipState::Unsupported(_) => (c.ink_3.opacity(0.55), false),
            };
            let tip = agent_chip_tooltip(chip.full_name.as_ref(), &chip.state);

            let focus_handle = interactive.then(|| {
                window
                    .use_keyed_state((strip_id.clone(), chip.id.clone()), cx, |_, cx| {
                        cx.focus_handle().tab_stop(true)
                    })
                    .read(cx)
                    .clone()
            });

            let glyph: AnyElement = if is_unsupported {
                // 无框居中 7×1px 水平短横线（ag-na），绝不加方框
                div().w(px(7.0)).h(px(1.0)).bg(fg).into_any_element()
            } else if let Some(path) = chip.icon_path {
                svg()
                    .path(path)
                    .size(px_to_rems(14.0))
                    .text_color(fg)
                    .flex_shrink_0()
                    .into_any_element()
            } else {
                // 仅在未提供 icon_path 时的无框极简单字母/缩写回退
                div()
                    .text_color(fg)
                    .zp_text(tokens.typography.label, &fonts)
                    .child(chip.short_label)
                    .into_any_element()
            };

            let chip_el = div()
                .id((strip_id.clone(), chip.id))
                .relative()
                .size(tokens.layout.agent_square_size)
                .rounded(tokens.radius.sm)
                .flex()
                .items_center()
                .justify_center()
                .when_some(focus_handle, |this, fh| {
                    this.track_focus(&fh).focus_visible(move |s| {
                        s.shadow(inset_focus_shadow(c.ink, focus_stroke_width))
                    })
                })
                .when(interactive, |this| {
                    this.hover(move |s| s.bg(c.hover))
                        .active(move |s| s.bg(c.pressed))
                        .when_some(handler, |this, cb| {
                            this.on_click(move |_, window, cx| {
                                zp_tooltip_suppress(cx);
                                cb(&chip_id, window, cx);
                            })
                        })
                })
                .on_hover(|hovered, _, cx| {
                    if !*hovered {
                        zp_tooltip_mark_left(cx);
                    }
                })
                .tooltip_show_delay(zp_tooltip_delay(cx))
                .tooltip(move |window, cx| {
                    zp_tooltip_mark_shown(cx);
                    Tooltip::new(tip.clone()).build(window, cx)
                })
                .child(glyph)
                .when(has_warn_dot, |this| {
                    // 右上角 4px 方点（The Square Pixel Rule）
                    this.child(
                        div()
                            .absolute()
                            .top(px(1.0))
                            .right(px(1.0))
                            .size(px(4.0))
                            .bg(c.warn),
                    )
                });
            #[cfg(test)]
            let chip_el = chip_el.test_support();
            rendered_chips.push(chip_el.into_any_element());
        }

        if has_overflow {
            let overflow_count = overflow_chips.len();
            let overflow_has_pending = overflow_chips
                .iter()
                .any(|chip| is_chip_pending(&chip.state));
            let overflow_names: Vec<&str> = overflow_chips
                .iter()
                .take(5)
                .map(|chip| chip.full_name.as_ref())
                .collect();
            let overflow_tip = SharedString::from(if overflow_count > overflow_names.len() {
                format!(
                    "另外 {overflow_count} 个 Agent：{} 等（点击展开全部）",
                    overflow_names.join("、")
                )
            } else {
                format!(
                    "另外 {overflow_count} 个 Agent：{}（点击展开全部）",
                    overflow_names.join("、")
                )
            });

            let open_state = window.use_keyed_state(
                (strip_id.clone(), SharedString::from("overflow-open")),
                cx,
                |_, _| false,
            );
            let is_open = *open_state.read(cx);
            let open_state_for_change = open_state.clone();
            let vp = window.viewport_size();
            let safe_bounds = Bounds::new(
                point(px(12.0), px(12.0)),
                size(
                    (vp.width - px(24.0)).max(px(280.0)),
                    (vp.height - px(24.0)).max(px(220.0)),
                ),
            );
            let trigger_id = (strip_id.clone(), SharedString::from("overflow"));
            let panel_id = (strip_id.clone(), SharedString::from("overflow-panel"));
            let popover_id = (strip_id.clone(), SharedString::from("overflow-popover"));
            let panel_strip_id = strip_id.clone();
            let panel_agents = all_agents;
            let panel_on_toggle = on_toggle;
            let panel_has_toggle = panel_on_toggle.is_some();

            let overflow_popover = BasePopover::new(popover_id)
                .anchor(Anchor::BottomRight)
                .offset(px(6.0))
                .boundary(safe_bounds)
                .open(is_open)
                .on_open_change(move |next_open: &bool, _, cx| {
                    let next = *next_open;
                    open_state_for_change.update(cx, |cur, cx| {
                        if *cur != next {
                            *cur = next;
                            cx.notify();
                        }
                    });
                })
                .trigger_with(move |pop_open, _window, cx| {
                    let t = zp_tokens(cx);
                    let tc = t.colors;
                    let tf = zp_fonts(cx);
                    let btn = div()
                        .id(trigger_id.clone())
                        .relative()
                        .min_w(t.layout.agent_square_size)
                        .h(t.layout.agent_square_size)
                        .px(px(4.0))
                        .rounded(t.radius.sm)
                        .flex()
                        .items_center()
                        .justify_center()
                        .bg(if pop_open {
                            tc.hover
                        } else {
                            tc.hover.opacity(0.0)
                        })
                        .hover(move |s| s.bg(tc.hover))
                        .active(move |s| s.bg(tc.pressed))
                        .text_color(if pop_open { tc.ink } else { tc.ink_2 })
                        .zp_text(t.typography.mono, &tf)
                        .font_features(tabular_nums_features())
                        .when(!pop_open, |this| {
                            let tip = overflow_tip.clone();
                            this.on_hover(|hovered, _, cx| {
                                if !*hovered {
                                    zp_tooltip_mark_left(cx);
                                }
                            })
                            .tooltip_show_delay(zp_tooltip_delay(cx))
                            .tooltip(move |window, cx| {
                                zp_tooltip_mark_shown(cx);
                                Tooltip::new(tip.clone()).build(window, cx)
                            })
                        })
                        .child(format!("+{overflow_count}"))
                        .when(overflow_has_pending, |this| {
                            this.child(
                                div()
                                    .absolute()
                                    .top(px(1.0))
                                    .right(px(1.0))
                                    .size(px(4.0))
                                    .bg(tc.warn),
                            )
                        });
                    #[cfg(test)]
                    let btn = btn.test_support();
                    btn.into_any_element()
                })
                .content(move |_pop_state, _window, cx| {
                    let t = zp_tokens(cx);
                    let tc = t.colors;
                    let tf = zp_fonts(cx);
                    let header_title = if panel_has_toggle {
                        "分配给 Agent"
                    } else {
                        "已关联 Agent"
                    };

                    let mut rows = Vec::with_capacity(panel_agents.len());
                    for chip in &panel_agents {
                        let chip_id = chip.id.clone();
                        let row_handler = panel_on_toggle.clone();
                        let is_unsupported = matches!(chip.state, AgentChipState::Unsupported(_));
                        let interactive = !is_unsupported && row_handler.is_some();
                        let (fg, trailing): (Hsla, AnyElement) = match &chip.state {
                            AgentChipState::Assigned => (
                                tc.ink,
                                Icon::new(IconName::Check)
                                    .size(px_to_rems(12.0))
                                    .text_color(tc.ink)
                                    .into_any_element(),
                            ),
                            AgentChipState::Unassigned => {
                                (tc.ink_2, div().w(px(12.0)).into_any_element())
                            }
                            AgentChipState::PendingWrite => (
                                tc.ink,
                                h_flex()
                                    .items_center()
                                    .gap(t.spacing.xs)
                                    .child(div().size(px(4.0)).bg(tc.warn))
                                    .child(
                                        Icon::new(IconName::Check)
                                            .size(px_to_rems(12.0))
                                            .text_color(tc.ink),
                                    )
                                    .into_any_element(),
                            ),
                            AgentChipState::PendingRemove => (
                                tc.ink_3,
                                h_flex()
                                    .items_center()
                                    .gap(t.spacing.xs)
                                    .child(div().size(px(4.0)).bg(tc.warn))
                                    .child(
                                        div()
                                            .text_color(tc.ink_3)
                                            .zp_text(t.typography.label, &tf)
                                            .child("待移除"),
                                    )
                                    .into_any_element(),
                            ),
                            AgentChipState::Unsupported(_) => (
                                tc.ink_3.opacity(0.65),
                                div()
                                    .text_color(tc.ink_3)
                                    .zp_text(t.typography.label, &tf)
                                    .child("不支持")
                                    .into_any_element(),
                            ),
                        };

                        let icon_el: AnyElement = if let Some(path) = chip.icon_path.clone() {
                            svg()
                                .path(path)
                                .size(px_to_rems(14.0))
                                .text_color(fg)
                                .flex_shrink_0()
                                .into_any_element()
                        } else {
                            div()
                                .w(px_to_rems(14.0))
                                .text_color(fg)
                                .zp_text(t.typography.label, &tf)
                                .child(chip.short_label.clone())
                                .into_any_element()
                        };

                        let row_el = h_flex()
                            .id((
                                panel_strip_id.clone(),
                                SharedString::from(format!("overflow-row:{}", chip.id)),
                            ))
                            .h(px_to_rems(28.0))
                            .px(t.spacing.sm)
                            .rounded(t.radius.sm)
                            .items_center()
                            .justify_between()
                            .gap(t.spacing.sm)
                            .when(interactive, |this| {
                                this.hover(move |s| s.bg(tc.hover_on(tc.slab)))
                                    .active(move |s| s.bg(tc.pressed_on(tc.slab)))
                                    .when_some(row_handler, |this, cb| {
                                        this.on_click(move |_, window, cx| {
                                            cx.stop_propagation();
                                            zp_tooltip_suppress(cx);
                                            cb(&chip_id, window, cx);
                                        })
                                    })
                            })
                            .child(
                                h_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .items_center()
                                    .gap(t.spacing.sm)
                                    .child(icon_el)
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .overflow_hidden()
                                            .whitespace_nowrap()
                                            .text_ellipsis()
                                            .text_color(fg)
                                            .zp_text(t.typography.control, &tf)
                                            .child(chip.full_name.clone()),
                                    ),
                            )
                            .child(trailing);
                        #[cfg(test)]
                        let row_el = row_el.test_support();
                        rows.push(row_el);
                    }

                    let panel = v_flex()
                        .id(panel_id.clone())
                        .w(px_to_rems(232.0))
                        .bg(tc.slab)
                        .rounded(t.radius.lg)
                        .border_1()
                        .border_color(tc.line_strong)
                        .shadow(t.shadow.overlay_shadows())
                        .p(t.spacing.xs)
                        .gap(px(2.0))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                            cx.stop_propagation();
                        })
                        .child(
                            div()
                                .px(t.spacing.sm)
                                .py(t.spacing.xs)
                                .text_color(tc.ink_3)
                                .zp_text(t.typography.label, &tf)
                                .child(header_title),
                        )
                        .child(
                            v_flex()
                                .max_h(px_to_rems(276.0))
                                .overflow_y_scrollbar()
                                .gap(px(1.0))
                                .children(rows),
                        );
                    #[cfg(test)]
                    let panel = panel.test_support();
                    panel.into_any_element()
                });

            rendered_chips.push(
                div()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                        cx.stop_propagation();
                    })
                    .child(overflow_popover)
                    .into_any_element(),
            );
        }

        h_flex()
            .id(self.id)
            .items_center()
            .gap(tokens.spacing.xs)
            .children(rendered_chips)
    }
}

// ============================================================================
// 10. VernierScaleView
// ============================================================================

/// 游标刻度尺尖端指针色调。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum VernierTone {
    /// 配额常规态：尖端用 `ink`（若 `value < 0.45` 自动用 `Warn`）。
    #[default]
    Quota,
    /// 天体仪 TPS 运行态：尖端用 `live`。
    Live,
    /// 强制警示态：尖端用 `warn`。
    Warn,
}

/// 根据归一化读数与刻度总数计算尖端刻度索引；`None` 或非有限值时返回 `None`（0 格点亮）。
#[inline]
pub(crate) fn vernier_scale_tip_index(value: Option<f32>, tick_count: usize) -> Option<usize> {
    let val = value?;
    if !val.is_finite() || tick_count == 0 {
        return None;
    }
    let max_ix = tick_count.saturating_sub(1);
    let clamped = val.clamp(0.0, 1.0);
    Some(((clamped * max_ix as f32).round() as usize).min(max_ix))
}

/// 游标刻度尺视图（`DESIGN.md` Vernier Scale 节）。
///
/// 使用单一轻量 `canvas` 元素直接绘制全部刻度（将每行 20 个 Taffy 布局节点压缩为 1 个）：
/// 刻度宽 `1.5px`、间距 `2.5px`、方角（`0px` 圆角）、垂直居中对称游标样式：
/// 普通刻度 `4px`、主刻度 `7px`、尖端指针 `8px`、未点亮刻度 `0.55` 透明度。
/// 阻尼振子物理积分由 `orrery::spring` 驱动，本视图接收当前归一化位置 `0.0..=1.0` 或 `None`（非活跃 0 点亮）。
#[derive(IntoElement)]
pub struct VernierScaleView {
    id: ElementId,
    value: Option<f32>,
    tick_count: usize,
    major_every: usize,
    tone: VernierTone,
    readout_text: Option<SharedString>,
}

impl VernierScaleView {
    /// 创建游标刻度尺（默认 20 格对称游标刻度，每 5 格及末格为主刻度）。
    pub fn new(id: impl Into<ElementId>, value: f32) -> Self {
        Self {
            id: id.into(),
            value: value.is_finite().then(|| value.clamp(0.0, 1.0)),
            tick_count: 20,
            major_every: 5,
            tone: VernierTone::Quota,
            readout_text: None,
        }
    }

    /// 创建可空读数的游标刻度尺：`None` 表示无读数 / 非活跃（0 格点亮，全部呈中性弱化刻度）。
    pub fn optional(id: impl Into<ElementId>, value: Option<f32>) -> Self {
        Self {
            id: id.into(),
            value: value.filter(|v| v.is_finite()).map(|v| v.clamp(0.0, 1.0)),
            tick_count: 20,
            major_every: 5,
            tone: VernierTone::Quota,
            readout_text: None,
        }
    }

    /// 创建非活跃态游标刻度尺（0 格点亮，适用于未接管 Agent 或 0 流量态）。
    pub fn inactive(id: impl Into<ElementId>) -> Self {
        Self::optional(id, None)
    }

    /// 设置总刻度数（至少 2 格）。
    pub fn tick_count(mut self, count: usize) -> Self {
        self.tick_count = count.max(2);
        self
    }

    /// 设置主刻度步长。
    pub fn major_every(mut self, step: usize) -> Self {
        self.major_every = step.max(1);
        self
    }

    /// 设置尖端指针色调。
    pub fn tone(mut self, tone: VernierTone) -> Self {
        self.tone = tone;
        self
    }

    /// 附加右侧数值读数（等宽数字对齐，永不截断）。
    pub fn readout(mut self, text: impl Into<SharedString>) -> Self {
        self.readout_text = Some(text.into());
        self
    }
}

impl RenderOnce for VernierScaleView {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);

        let tick_count = self.tick_count;
        let major_every = self.major_every;
        let max_ix = tick_count.saturating_sub(1);
        let tip_ix = vernier_scale_tip_index(self.value, tick_count);

        let tip_color = match self.tone {
            VernierTone::Live => c.live,
            VernierTone::Warn => c.warn,
            VernierTone::Quota => {
                if self.value.is_some_and(|v| v < 0.45) {
                    c.warn
                } else {
                    c.ink
                }
            }
        };

        let tick_w = tokens.layout.vernier_tick_width;
        let tick_gap = tokens.layout.vernier_tick_gap;
        let minor_h = tokens.layout.vernier_minor_height;
        let major_h = tokens.layout.vernier_major_height;
        let tip_h = tokens.layout.vernier_tip_height;
        let lit_color = c.ink_2;
        let unlit_color = c.line_strong.opacity(0.55);

        let total_w = tick_w * (tick_count as f32) + tick_gap * (max_ix as f32);
        let tick_w_f = f32::from(tick_w);
        let pitch = tick_w_f + f32::from(tick_gap);
        let minor_h_f = f32::from(minor_h);
        let major_h_f = f32::from(major_h);
        let tip_h_f = f32::from(tip_h);

        let ticks_canvas = canvas(
            |_, _, _| {},
            move |bounds, _, window, _| {
                let scale = window.scale_factor().max(1.0);
                let snap = |v: f32| (v * scale).round() / scale;
                let origin_x = f32::from(bounds.origin.x);
                let center_y = f32::from(bounds.origin.y) + f32::from(bounds.size.height) * 0.5;

                for ix in 0..tick_count {
                    let is_tip = tip_ix == Some(ix);
                    let is_major = ix % major_every == 0 || ix == max_ix;
                    let is_lit = tip_ix.is_some_and(|tip| ix < tip);

                    let h = if is_tip {
                        tip_h_f
                    } else if is_major {
                        major_h_f
                    } else {
                        minor_h_f
                    };
                    let color = if is_tip {
                        tip_color
                    } else if is_lit {
                        lit_color
                    } else {
                        unlit_color
                    };

                    let x = snap(origin_x + (ix as f32) * pitch);
                    let y = snap(center_y - h * 0.5);
                    window.paint_quad(fill(
                        Bounds::new(point(px(x), px(y)), size(px(tick_w_f), px(h))),
                        color,
                    ));
                }
            },
        )
        .w(total_w)
        .h(tip_h)
        .flex_shrink_0();

        h_flex()
            .id(self.id.clone())
            .flex_shrink_0()
            .items_center()
            .gap(tokens.spacing.sm)
            .child(ticks_canvas)
            .when_some(self.readout_text, |this, text| {
                // 配额态由 warn 尖端承担警示，读数保持安静的 ink-3；显式 Warn/Live 使用 WCAG AA *_fg 染色
                let text_color = match self.tone {
                    VernierTone::Warn => c.warn_fg,
                    VernierTone::Live => c.live_fg,
                    VernierTone::Quota => c.ink_3,
                };
                this.child(
                    div()
                        .flex_shrink_0()
                        .whitespace_nowrap()
                        .text_color(text_color)
                        .zp_text(tokens.typography.mono, &fonts)
                        .zp_tabular_nums()
                        .child(text),
                )
            })
    }
}

// ============================================================================
// 11. Toast
// ============================================================================

/// 底部操作确认提示条（`DESIGN.md` Overlays / toast 规范：`ink` 底、`ink-inv` 字、高 28px、6px 圆角）。
///
/// 内置 220ms `ease-out` 向上滑入 + 淡入动画（含投影三次方缓入避免半透明穿透），
/// 可通过 `.closing(true)` 触发 140ms `ease-out` 退出动画；`reduced_motion` 下自动直切。
#[derive(IntoElement)]
pub struct Toast {
    id: ElementId,
    message: SharedString,
    tone: StatusTone,
    closing: bool,
}

impl Toast {
    /// 创建提示条。
    pub fn new(id: impl Into<ElementId>, message: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            message: message.into(),
            tone: StatusTone::Neutral,
            closing: false,
        }
    }

    /// 设置状态提示点色调。
    pub fn tone(mut self, tone: StatusTone) -> Self {
        self.tone = tone;
        self
    }

    /// 标记正在执行退场动画（140ms `ease-out` 向下滑出 + 淡出）。
    pub fn closing(mut self, closing: bool) -> Self {
        self.closing = closing;
        self
    }
}

impl RenderOnce for Toast {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let m = tokens.motion;
        let toast_id = self.id.clone();
        let closing = self.closing;
        let base_shadows = tokens.shadow.overlay_shadows();

        let dot_color = match self.tone {
            StatusTone::Neutral => None,
            StatusTone::Live => Some(c.live),
            StatusTone::Warn => Some(c.warn),
            StatusTone::Err => Some(c.err),
        };
        let reduced_motion = cx.reduce_motion();
        let (duration, anim_easing) = if reduced_motion {
            (Duration::ZERO, m.gpui_ease_out())
        } else if closing {
            (Duration::from_millis(140), crisp_exit_easing())
        } else {
            (m.toast_enter, m.gpui_ease_out())
        };
        let presence = Presence::new((toast_id.clone(), "presence"), !closing)
            .transition(Transition::new(duration).easing(anim_easing))
            .sample(window, cx);
        let p = presence.progress.clamp(0.0, 1.0);
        let (opacity, y_offset) = if reduced_motion {
            (if closing { p } else { 1.0 }, px(0.0))
        } else if closing {
            (p, px(14.0 * (1.0 - p)))
        } else {
            (opacity_leads_motion(p), px(14.0 * (1.0 - p)))
        };

        h_flex()
            .id(self.id)
            .relative()
            .top(y_offset)
            .opacity(opacity)
            .max_w(px_to_rems(460.0))
            .h(tokens.height.control)
            .px(tokens.spacing.md)
            .rounded(tokens.radius.md)
            .bg(c.ink)
            .shadow(scale_shadows(&base_shadows, opacity.powi(3)))
            .items_center()
            .gap(tokens.spacing.sm)
            .when_some(dot_color, |this, dc| {
                this.child(
                    div()
                        .size(tokens.layout.status_dot_size)
                        .rounded(tokens.radius.full)
                        .flex_shrink_0()
                        .bg(dc),
                )
            })
            .child(
                OverflowTooltipText::new((toast_id, "message"), self.message)
                    .role(tokens.typography.control)
                    .color(c.ink_inv),
            )
    }
}

// ============================================================================
// 12. CommandPalette
// ============================================================================

/// 命令面板单条命令。
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct CommandPaletteItem {
    /// 稳定业务标识。
    pub id: SharedString,
    /// 命令标题。
    pub title: SharedString,
    /// 可选所属分组或上下文标签。
    pub category: Option<SharedString>,
    /// 可选快捷键提示（如 `"⌘1"`）。
    pub shortcut: Option<SharedString>,
}

impl CommandPaletteItem {
    /// 创建命令条目。
    pub fn new(id: impl Into<SharedString>, title: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            category: None,
            shortcut: None,
        }
    }

    /// 附加分类标签。
    pub fn category(mut self, category: impl Into<SharedString>) -> Self {
        self.category = Some(category.into());
        self
    }

    /// 附加快捷键提示。
    pub fn shortcut(mut self, shortcut: impl Into<SharedString>) -> Self {
        self.shortcut = Some(shortcut.into());
        self
    }
}

/// `⌘K` 命令面板骨架（`DESIGN.md` Overlays 节：480px 宽、8px 圆角、`scrim` 遮罩、0ms 开关无动画）。
#[derive(IntoElement)]
pub struct CommandPalette {
    id: ElementId,
    input_state: Entity<InputState>,
    items: Vec<CommandPaletteItem>,
    selected_index: usize,
    on_select: Option<SelectHandler>,
    on_dismiss: Option<ClickHandler>,
}

impl CommandPalette {
    /// 创建命令面板。
    pub fn new(
        id: impl Into<ElementId>,
        input_state: &Entity<InputState>,
        items: Vec<CommandPaletteItem>,
        selected_index: usize,
    ) -> Self {
        Self {
            id: id.into(),
            input_state: input_state.clone(),
            items,
            selected_index,
            on_select: None,
            on_dismiss: None,
        }
    }

    /// 注册选中执行回调。
    pub fn on_select(
        mut self,
        handler: impl Fn(&SharedString, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_select = Some(Rc::new(handler));
        self
    }

    /// 注册点击遮罩关闭回调。
    pub fn on_dismiss(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_dismiss = Some(Rc::new(handler));
        self
    }
}

impl RenderOnce for CommandPalette {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let palette_id = self.id.clone();
        let on_select = self.on_select;
        let selected_index = self.selected_index;
        let is_empty = self.items.is_empty();
        // 同心内圆角：外圆角 8px（lg）- 内边距 8px（sm），受 4px（sm）下限保护
        let item_radius = concentric_inner_radius(
            tokens.radius.lg,
            tokens.spacing.sm.to_pixels(window.rem_size()),
            tokens.radius.sm,
        );

        // 遮罩层（scrim）+ 居中偏上 480px 面板，0ms 开关无动画
        div()
            .id((self.id.clone(), "scrim"))
            .absolute()
            .inset_0()
            .bg(c.scrim)
            .flex()
            .justify_center()
            .items_start()
            .pt(px_to_rems(88.0))
            .when_some(self.on_dismiss, |this, cb| {
                this.on_click(move |ev, window, cx| cb(ev, window, cx))
            })
            .child(
                v_flex()
                    .id(self.id)
                    .w(tokens.layout.command_palette_width)
                    .bg(c.slab)
                    .rounded(tokens.radius.lg)
                    .overflow_hidden()
                    .shadow(tokens.shadow.overlay_shadows())
                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                        cx.stop_propagation();
                    })
                    // 44px 无框输入框 + 底部 1px line
                    .child(ZpInput::inline(
                        (palette_id.clone(), "input"),
                        &self.input_state,
                    ))
                    // 36px 命令条目列表
                    .child(
                        v_flex()
                            .p(tokens.spacing.sm)
                            .gap(tokens.spacing.xxs)
                            .max_h(px_to_rems(320.0))
                            .overflow_y_scrollbar()
                            .when(is_empty, |this| {
                                this.child(
                                    div()
                                        .h(tokens.height.command_item)
                                        .px(tokens.spacing.md)
                                        .flex()
                                        .items_center()
                                        .text_color(c.ink_3)
                                        .zp_text(tokens.typography.body, &fonts)
                                        .child("没有匹配的命令"),
                                )
                            })
                            .children(self.items.into_iter().enumerate().map(move |(ix, item)| {
                                let selected = ix == selected_index;
                                let item_id = item.id.clone();
                                let cb = on_select.clone();
                                h_flex()
                                    .id((palette_id.clone(), item.id))
                                    .w_full()
                                    .h(tokens.height.command_item)
                                    .px(tokens.spacing.md)
                                    .rounded(item_radius)
                                    .items_center()
                                    .justify_between()
                                    .gap(tokens.spacing.sm)
                                    .when(selected, |this| this.bg(c.hover).text_color(c.ink))
                                    .when(!selected, |this| {
                                        this.text_color(c.ink_2)
                                            .hover(move |s| s.bg(c.hover).text_color(c.ink))
                                    })
                                    .zp_text(tokens.typography.name, &fonts)
                                    .when_some(cb, |this, handler| {
                                        this.on_click(move |_, window, cx| {
                                            handler(&item_id, window, cx)
                                        })
                                    })
                                    .child(
                                        h_flex()
                                            .flex_1()
                                            .min_w_0()
                                            .items_center()
                                            .gap(tokens.spacing.sm)
                                            .child(div().min_w_0().truncate().child(item.title))
                                            .when_some(item.category, |this, cat| {
                                                this.child(
                                                    div()
                                                        .flex_shrink_0()
                                                        .whitespace_nowrap()
                                                        .text_color(c.ink_3)
                                                        .zp_text(tokens.typography.label, &fonts)
                                                        .child(cat),
                                                )
                                            }),
                                    )
                                    .when_some(item.shortcut, |this, sc| {
                                        this.child(
                                            div()
                                                .flex_shrink_0()
                                                .whitespace_nowrap()
                                                .text_color(c.ink_3)
                                                .zp_text(tokens.typography.mono, &fonts)
                                                .child(sc),
                                        )
                                    })
                            })),
                    ),
            )
    }
}

impl fmt::Debug for ZpButton {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ZpButton")
            .field("id", &self.id)
            .field("label", &self.label)
            .field("variant", &self.variant)
            .field("size", &self.size)
            .field("disabled", &self.disabled)
            .finish()
    }
}

impl fmt::Debug for ZpInput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ZpInput")
            .field("id", &self.id)
            .field("variant", &self.variant)
            .field("cleanable", &self.cleanable)
            .field("disabled", &self.disabled)
            .finish()
    }
}

impl fmt::Debug for SegmentedUnderline {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SegmentedUnderline")
            .field("id", &self.id)
            .field("items", &self.items)
            .field("active_id", &self.active_id)
            .finish()
    }
}

impl fmt::Debug for PageHead {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PageHead")
            .field("readout", &self.readout)
            .field("readout_denominator", &self.readout_denominator)
            .field("readout_unit", &self.readout_unit)
            .field("readout_tone", &self.readout_tone)
            .field("kvs", &self.kvs)
            .finish()
    }
}

impl fmt::Debug for ListRow {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ListRow")
            .field("id", &self.id)
            .field("title", &self.title)
            .field("subtitle_is_sans", &self.subtitle_is_sans)
            .field("selected", &self.selected)
            .field("unused", &self.unused)
            .finish()
    }
}

impl fmt::Debug for DetailDrawer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DetailDrawer")
            .field("id", &self.id)
            .field("title", &self.title)
            .field("subtitle", &self.subtitle)
            .field("content_key", &self.content_key)
            .field("closing", &self.closing)
            .finish()
    }
}

impl fmt::Debug for MeterSegments {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MeterSegments")
            .field("id", &self.id)
            .field("segments", &self.segments)
            .field("size", &self.size)
            .finish()
    }
}

impl fmt::Debug for ZpCheckbox {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ZpCheckbox")
            .field("id", &self.id)
            .field("checked", &self.checked)
            .field("disabled", &self.disabled)
            .field("focusable", &self.focusable)
            .finish()
    }
}

impl fmt::Debug for CheckboxGridCell {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CheckboxGridCell")
            .field("id", &self.id)
            .field("label", &self.label)
            .field("checked", &self.checked)
            .field("pending_sync", &self.pending_sync)
            .finish()
    }
}

impl fmt::Debug for AgentStrip {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AgentStrip")
            .field("id", &self.id)
            .field("agents", &self.agents)
            .finish()
    }
}

impl fmt::Debug for VernierScaleView {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VernierScaleView")
            .field("id", &self.id)
            .field("value", &self.value)
            .field("tick_count", &self.tick_count)
            .field("tone", &self.tone)
            .finish()
    }
}

impl fmt::Debug for Toast {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Toast")
            .field("id", &self.id)
            .field("message", &self.message)
            .field("tone", &self.tone)
            .field("closing", &self.closing)
            .finish()
    }
}

impl fmt::Debug for CommandPalette {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CommandPalette")
            .field("id", &self.id)
            .field("items", &self.items)
            .field("selected_index", &self.selected_index)
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::apply_theme;
    use crate::tokens::ThemeMode;
    use gpui_kit::{AppContext as _, Context, Render};

    #[test]
    fn inset_focus_shadow_is_inset_zero_blur_with_exact_spread() {
        let color = zp_tokens_light_ink();
        let shadows = inset_focus_shadow(color, px(1.5));
        assert_eq!(shadows.len(), 1);
        let s = &shadows[0];
        assert!(s.inset);
        assert_eq!(s.blur_radius, px(0.0));
        assert_eq!(s.spread_radius, px(1.5));
        assert_eq!(s.offset.x, px(0.0));
        assert_eq!(s.offset.y, px(0.0));
        assert_eq!(s.color, color);
    }

    fn zp_tokens_light_ink() -> Hsla {
        crate::tokens::DesignTokens::for_mode(ThemeMode::Light)
            .colors
            .ink
    }

    #[test]
    fn scale_shadows_scales_alpha_and_clamps_bounds() {
        let base = vec![BoxShadow::new(
            px(0.0),
            px(4.0),
            Hsla::from(gpui_kit::Rgba {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 0.5,
            }),
        )];
        let zero = scale_shadows(&base, -1.0);
        assert!((zero[0].color.a - 0.0).abs() < 1e-6);
        let half = scale_shadows(&base, 0.5);
        assert!((half[0].color.a - 0.25).abs() < 1e-6);
        let over = scale_shadows(&base, 2.0);
        assert!((over[0].color.a - 0.5).abs() < 1e-6);
    }

    #[test]
    fn upgraded_builder_defaults_and_options_match_spec() {
        let vernier = VernierScaleView::new("v-default", 0.42).readout("42%");
        assert_eq!(vernier.tick_count, 20);
        assert_eq!(vernier.major_every, 5);

        let head = PageHead::new("13")
            .readout_denominator("16")
            .readout_unit("可用密钥")
            .readout_tone(StatusTone::Warn);
        assert_eq!(head.readout_denominator.as_deref(), Some("16"));
        assert_eq!(head.readout_tone, StatusTone::Warn);

        let row = ListRow::new("r1", "Anthropic")
            .leading_icon_path("icons/anthropic.svg")
            .subtitle_sans("Anthropic 协议");
        assert!(row.subtitle_is_sans);
        assert_eq!(
            row.leading_icon_path.as_deref(),
            Some("icons/anthropic.svg")
        );

        let drawer = DetailDrawer::new("d1", "ZenMux")
            .icon_path("icons/zenmux.svg")
            .content_key("pool-zenmux")
            .closing(true);
        assert_eq!(drawer.icon_path.as_deref(), Some("icons/zenmux.svg"));
        assert_eq!(drawer.content_key.as_deref(), Some("pool-zenmux"));
        assert!(drawer.closing);

        let btn = ZpButton::new("b1")
            .danger()
            .fixed_width(px(120.0))
            .label("移除密钥");
        assert_eq!(btn.fixed_width, Some(px(120.0)));

        let chip = AgentChip::new("claude-code", "CC", "Claude Code", AgentChipState::Assigned)
            .icon_path("icons/claude-code.svg");
        assert_eq!(chip.icon_path.as_deref(), Some("icons/claude-code.svg"));

        let cb = ZpCheckbox::new("cb1", true).disabled(false).focusable(true);
        assert!(cb.checked);
        assert!(cb.focusable);

        let toast = Toast::new("t1", "已保存").closing(true);
        assert!(toast.closing);
    }

    struct ComponentsHarness {
        active_seg: SharedString,
        drawer_key: SharedString,
        drawer_closing: bool,
        toast_closing: bool,
        checked: bool,
    }

    impl Render for ComponentsHarness {
        fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let segs = vec![
                SegmentItem::new("low", "低"),
                SegmentItem::new("mid", "中"),
                SegmentItem::new("high", "高"),
            ];
            let interactive_chips = vec![
                AgentChip::new("cc", "CC", "Claude Code", AgentChipState::Assigned)
                    .icon_path("icons/claude-code.svg"),
                AgentChip::new("oc", "OC", "OpenCode", AgentChipState::Unassigned),
                AgentChip::new("cx", "CX", "Codex", AgentChipState::PendingWrite),
                AgentChip::new("pi", "PI", "Pi", AgentChipState::PendingRemove),
                AgentChip::new(
                    "zd",
                    "ZD",
                    "Zed",
                    AgentChipState::Unsupported(SharedString::from("Zed 没有 Skills 机制")),
                ),
            ];
            let readonly_chips = vec![AgentChip::new(
                "cc",
                "CC",
                "Claude Code",
                AgentChipState::Assigned,
            )];

            v_flex()
                .relative()
                .size_full()
                .child(
                    PageHead::new("13")
                        .readout_denominator("/ 16")
                        .readout_unit("可用密钥")
                        .readout_tone(StatusTone::Warn)
                        .kv(PageHeadKv::new("首字延迟", "51ms"))
                        .control(
                            ZpButton::new("h-danger")
                                .danger()
                                .fixed_width(px(116.0))
                                .label("移除供应商"),
                        ),
                )
                .child(
                    SegmentedUnderline::new("h-seg", segs, self.active_seg.clone()).on_select(
                        cx.listener(|this, id: &SharedString, _, cx| {
                            this.active_seg = id.clone();
                            cx.notify();
                        }),
                    ),
                )
                .child(
                    ListRow::new("h-row-1", "Anthropic")
                        .leading_icon_path("icons/anthropic.svg")
                        .subtitle("api.anthropic.com")
                        .selected(false)
                        .middle(AgentStrip::new("h-ro-strip", readonly_chips))
                        .trailing(VernierScaleView::new("h-vernier", 0.41).readout("41%")),
                )
                .child(
                    ListRow::new("h-row-2", "ZenMux")
                        .subtitle_sans("备用密钥池")
                        .selected(true)
                        .middle(
                            AgentStrip::new("h-rw-strip", interactive_chips)
                                .on_toggle(|_, _, _| {}),
                        ),
                )
                .child(
                    CheckboxGridCell::new("h-cell-1", "context7", self.checked)
                        .icon_path("icons/context7.svg")
                        .load_mode("常驻")
                        .trailing_meta("14ms")
                        .pending_sync(true)
                        .on_toggle(cx.listener(|this, _, _, cx| {
                            this.checked = !this.checked;
                            cx.notify();
                        })),
                )
                .child(
                    CheckboxGridCell::new("h-cell-2", "rust-rules", false)
                        .unsupported_reason("Zed 没有 Skills 机制"),
                )
                .child(ZpCheckbox::new("h-cb", self.checked).on_toggle(|_, _, _| {}))
                .child(
                    div().absolute().top_0().right_0().bottom_0().child(
                        DetailDrawer::new("h-drawer", "ZenMux")
                            .icon_path("icons/zenmux.svg")
                            .subtitle("https://zenmux.ai/api/v1/chat/completions")
                            .content_key(self.drawer_key.clone())
                            .closing(self.drawer_closing)
                            .child(div().w_full().child("section"))
                            .footer(div().child("footer")),
                    ),
                )
                .child(
                    Toast::new("h-toast", "已同步配置")
                        .tone(StatusTone::Neutral)
                        .closing(self.toast_closing),
                )
        }
    }

    #[gpui_kit::test]
    fn upgraded_components_render_across_themes_transitions_and_reduced_motion(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            apply_theme(ThemeMode::Light, cx);
            cx.set_reduce_motion(false);
        });

        let (view, vcx) = cx.add_window_view(|_, _| ComponentsHarness {
            active_seg: SharedString::from("low"),
            drawer_key: SharedString::from("item-a"),
            drawer_closing: false,
            toast_closing: false,
            checked: true,
        });

        // Frame 1 (Light, motion on)
        vcx.update(|window, cx| {
            window.draw(cx).clear(cx);
        });

        // Switch segment + drawer content_key + Dark theme (verifies transition retargeting & 160ms swap)
        vcx.update(|window, cx| {
            apply_theme(ThemeMode::Dark, cx);
            view.update(cx, |this, cx| {
                this.active_seg = SharedString::from("high");
                this.drawer_key = SharedString::from("item-b");
                this.checked = false;
                cx.notify();
            });
            window.draw(cx).clear(cx);
        });

        // Trigger closing animations + reduced_motion (snaps cleanly without panic)
        vcx.update(|window, cx| {
            cx.set_reduce_motion(true);
            view.update(cx, |this, cx| {
                this.drawer_closing = true;
                this.toast_closing = true;
                this.active_seg = SharedString::from("mid");
                cx.notify();
            });
            window.draw(cx).clear(cx);
        });
    }

    #[gpui_kit::test]
    async fn keyboard_focus_and_click_activate_upgraded_primitives(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        use gpui_kit::test::TestWindowExt as _;

        cx.update(|cx| {
            gpui_kit::init(cx);
            apply_theme(ThemeMode::Light, cx);
            cx.set_reduce_motion(true);
        });

        struct InteractiveHarness {
            active_seg: SharedString,
            cell_checked: bool,
            cb_checked: bool,
            last_agent: Option<SharedString>,
            btn_clicks: usize,
        }

        impl Render for InteractiveHarness {
            fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let segs = vec![
                    SegmentItem::new("low", "低"),
                    SegmentItem::new("high", "高"),
                ];
                let chips = vec![
                    AgentChip::new("cc", "CC", "Claude Code", AgentChipState::Assigned),
                    AgentChip::new(
                        "zd",
                        "ZD",
                        "Zed",
                        AgentChipState::Unsupported(SharedString::from("不支持")),
                    ),
                ];

                v_flex()
                    .size_full()
                    .child(
                        ZpButton::new("k-btn")
                            .fixed_width(px(110.0))
                            .label("测活")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.btn_clicks += 1;
                                cx.notify();
                            })),
                    )
                    .child(
                        SegmentedUnderline::new("k-seg", segs, self.active_seg.clone()).on_select(
                            cx.listener(|this, id: &SharedString, _, cx| {
                                this.active_seg = id.clone();
                                cx.notify();
                            }),
                        ),
                    )
                    .child(
                        CheckboxGridCell::new("k-cell", "context7", self.cell_checked).on_toggle(
                            cx.listener(|this, _, _, cx| {
                                this.cell_checked = !this.cell_checked;
                                cx.notify();
                            }),
                        ),
                    )
                    .child(
                        ZpCheckbox::new("k-cb", self.cb_checked).on_toggle(cx.listener(
                            |this, _, _, cx| {
                                this.cb_checked = !this.cb_checked;
                                cx.notify();
                            },
                        )),
                    )
                    .child(AgentStrip::new("k-strip", chips).on_toggle(cx.listener(
                        |this, id: &SharedString, _, cx| {
                            this.last_agent = Some(id.clone());
                            cx.notify();
                        },
                    )))
            }
        }

        let (handle, view) = cx
            .update(|cx| {
                gpui_kit::open_window(
                    gpui_kit::WindowOptions {
                        window_bounds: Some(gpui_kit::WindowBounds::Windowed(
                            gpui_kit::Bounds::new(
                                Default::default(),
                                gpui_kit::size(px(800.0), px(600.0)),
                            ),
                        )),
                        ..Default::default()
                    },
                    cx,
                    |_, cx| {
                        cx.new(|_| InteractiveHarness {
                            active_seg: SharedString::from("low"),
                            cell_checked: false,
                            cb_checked: false,
                            last_agent: None,
                            btn_clicks: 0,
                        })
                    },
                )
            })
            .await
            .expect("open interactive harness window");

        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);

            // Tab 序列依次经过：k-btn -> k-seg(low) -> k-seg(high) -> k-cell -> k-cb -> k-strip(cc)
            window.press("tab", cx);
            window.press("enter", cx);
            assert_eq!(view.read(cx).btn_clicks, 1);

            window.press("tab", cx); // k-seg(low)
            window.press("tab", cx); // k-seg(high)
            window.press("space", cx);
            assert_eq!(view.read(cx).active_seg.as_ref(), "high");

            window.press("tab", cx); // k-cell
            window.press("space", cx);
            assert!(view.read(cx).cell_checked);

            window.press("tab", cx); // k-cb
            window.press("enter", cx);
            assert!(view.read(cx).cb_checked);

            window.press("tab", cx); // k-strip(cc); unsupported zd 不参与 tab 焦点
            window.press("space", cx);
            assert_eq!(view.read(cx).last_agent.as_deref(), Some("cc"));
        })
        .expect("update interactive harness window");
    }

    #[test]
    fn strip_model_display_noise_handles_vendor_prefixes_family_and_dates() {
        // 含供应商上下文时：剥离路径前缀、冗余家族前缀和日期后缀
        assert_eq!(
            strip_model_display_noise("anthropic/claude-sonnet-4-6-20250929", Some("anthropic")),
            "sonnet-4-6"
        );
        assert_eq!(
            strip_model_display_noise("claude-opus-4-6-20260901", Some("provider-anthropic")),
            "opus-4-6"
        );
        assert_eq!(
            strip_model_display_noise("deepseek/deepseek-reasoner-20250120", Some("deepseek")),
            "reasoner"
        );
        // OpenAI 保留 `gpt-` 作为区分核心
        assert_eq!(
            strip_model_display_noise("openai/gpt-5.4-2025-05-14", Some("openai")),
            "gpt-5.4"
        );
        // 无供应商上下文时：剥离已知路径/点分前缀和日期后缀，保留家族名
        assert_eq!(
            strip_model_display_noise("anthropic/claude-sonnet-4-6-20250929", None),
            "claude-sonnet-4-6"
        );
        assert_eq!(
            strip_model_display_noise("openrouter/anthropic/claude-opus-4-6@20250101", None),
            "claude-opus-4-6"
        );
        assert_eq!(
            strip_model_display_noise(
                "enterprise-gateway-eu-central-1/anthropic.claude-opus-4-6-20260901",
                Some("enterprise-gateway-eu-central-1"),
            ),
            "claude-opus-4-6"
        );
        // 非日期数字版本号绝不误删
        assert_eq!(
            strip_model_display_noise("gpt-4o-mini", None),
            "gpt-4o-mini"
        );
        assert_eq!(strip_model_display_noise("   ", None), "");
    }

    #[test]
    fn smart_truncate_path_preserves_anchor_last_segments_and_filename() {
        let p = "~/.config/opencode/opencode.json";
        assert_eq!(smart_truncate_path(p, 40), p);
        assert_eq!(smart_truncate_path(p, 28), "~/…/opencode/opencode.json");
        assert_eq!(smart_truncate_path(p, 24), "…/opencode/opencode.json");
        assert_eq!(smart_truncate_path(p, 16), "…/opencode.json");

        // 超长父目录压缩时仍完整保留文件名 `SKILL.md`
        let skill = "~/.zenpie/data/skills/very-long-skill-name/SKILL.md";
        let truncated = smart_truncate_path(skill, 26);
        assert!(truncated.chars().count() <= 26, "got: {truncated}");
        assert!(truncated.ends_with("/SKILL.md"), "got: {truncated}");

        // 绝对路径保留末两级
        let abs = "/Users/demo/.config/opencode/opencode.json";
        assert_eq!(smart_truncate_path(abs, 26), "…/opencode/opencode.json");

        // 极端边界
        assert_eq!(smart_truncate_path(p, 0), "");
        assert_eq!(smart_truncate_path(p, 1), "…");
        let tiny = smart_truncate_path("superlongfilename.json", 12);
        assert!(tiny.chars().count() <= 12);
        assert!(tiny.ends_with(".json"), "应保留扩展名: {tiny}");
    }

    #[test]
    fn compact_latency_and_scroll_fade_visibility_match_spec() {
        assert_eq!(compact_latency_ms(0), "0ms");
        assert_eq!(compact_latency_ms(38), "38ms");
        assert_eq!(compact_latency_ms(9_999), "9999ms");
        assert_eq!(compact_latency_ms(10_000), "10.0s");
        assert_eq!(compact_latency_ms(12_500), "12.5s");
        assert_eq!(compact_latency_ms(30_000), "30.0s");

        assert_eq!(
            scroll_edge_fade_visibility(px(0.0), px(0.0)),
            (false, false)
        );
        assert_eq!(
            scroll_edge_fade_visibility(px(0.0), px(120.0)),
            (false, true)
        );
        assert_eq!(
            scroll_edge_fade_visibility(px(-40.0), px(120.0)),
            (true, true)
        );
        assert_eq!(
            scroll_edge_fade_visibility(px(-120.0), px(120.0)),
            (true, false)
        );

        // AgentStrip 提示文案统一使用全角冒号，杜绝中点 `·`
        for state in [
            AgentChipState::Assigned,
            AgentChipState::Unassigned,
            AgentChipState::PendingWrite,
            AgentChipState::PendingRemove,
            AgentChipState::Unsupported(SharedString::from("Zed 没有 Skills 机制")),
        ] {
            let tip = agent_chip_tooltip("Claude Code", &state);
            assert!(!tip.contains('·'), "不得含中点: {tip}");
            assert!(tip.starts_with("Claude Code："), "应以全角冒号连接: {tip}");
        }

        // Vernier tip index 边界与非活跃态（0 点亮）
        assert_eq!(vernier_scale_tip_index(None, 20), None);
        assert_eq!(vernier_scale_tip_index(Some(f32::NAN), 20), None);
        assert_eq!(vernier_scale_tip_index(Some(0.0), 20), Some(0));
        assert_eq!(vernier_scale_tip_index(Some(0.5), 20), Some(10));
        assert_eq!(vernier_scale_tip_index(Some(1.0), 20), Some(19));
    }

    #[gpui_kit::test]
    fn segmented_underline_aligns_flush_and_status_dot_causes_zero_shift(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            apply_theme(ThemeMode::Light, cx);
            cx.set_reduce_motion(true);
        });

        struct SegHarness {
            show_dot: bool,
        }

        impl Render for SegHarness {
            fn render(
                &mut self,
                _window: &mut Window,
                _cx: &mut Context<Self>,
            ) -> impl IntoElement {
                let mut second = SegmentItem::new("skills", "Skills").count(4);
                if self.show_dot {
                    second = second.status_dot(StatusTone::Warn);
                }
                let items = vec![
                    SegmentItem::new("all", "全部").count(12),
                    second,
                    SegmentItem::new("cli", "CLI").count(2),
                ];
                div()
                    .w(px(600.0))
                    .pl(px(24.0))
                    .child(SegmentedUnderline::new("seg-align", items, "all"))
            }
        }

        let (view, vcx) = cx.add_window_view(|_, _| SegHarness { show_dot: false });
        vcx.update(|window, cx| window.draw(cx).clear(cx));

        let tab_bounds = |vcx: &mut gpui_kit::VisualTestContext, tab_id: &'static str| {
            use gpui_kit::test::TestWindowExt as _;
            vcx.update(|window, _| {
                window
                    .find((ElementId::from("seg-align"), SharedString::from(tab_id)))
                    .bounds()
            })
        };

        let tab_all_before = tab_bounds(vcx, "all");
        let tab_skills_before = tab_bounds(vcx, "skills");
        let tab_cli_before = tab_bounds(vcx, "cli");

        assert_eq!(
            tab_all_before.origin.x,
            px(24.0),
            "首项必须与 24px 页边距齐平，不得再偏右 4px"
        );

        vcx.update(|window, cx| {
            view.update(cx, |this, cx| {
                this.show_dot = true;
                cx.notify();
            });
            window.draw(cx).clear(cx);
        });

        let tab_skills_after = tab_bounds(vcx, "skills");
        let tab_cli_after = tab_bounds(vcx, "cli");

        assert_eq!(
            tab_skills_before.size.width, tab_skills_after.size.width,
            "显示状态圆点不得改变当前页签宽度"
        );
        assert_eq!(
            tab_cli_before.origin.x, tab_cli_after.origin.x,
            "显示状态圆点不得挤动右侧兄弟页签"
        );
    }

    #[gpui_kit::test]
    fn checkbox_grid_cell_pending_dot_causes_zero_shift_and_paints_warn_square(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            apply_theme(ThemeMode::Light, cx);
            cx.set_reduce_motion(true);
        });

        struct CellHarness {
            pending: bool,
        }

        impl Render for CellHarness {
            fn render(
                &mut self,
                _window: &mut Window,
                _cx: &mut Context<Self>,
            ) -> impl IntoElement {
                div().w(px(360.0)).child(
                    CheckboxGridCell::new("cell-pos", "context7", true)
                        .trailing_meta("14ms")
                        .pending_sync(self.pending),
                )
            }
        }

        let (view, vcx) = cx.add_window_view(|_, _| CellHarness { pending: false });
        vcx.update(|window, cx| window.draw(cx).clear(cx));

        let warn_bg: gpui_kit::Background = crate::tokens::DesignTokens::for_mode(ThemeMode::Light)
            .colors
            .warn
            .into();
        let count_warn_4px_dots = |vcx: &mut gpui_kit::VisualTestContext| {
            vcx.update(|window, _| {
                let expected = px(4.0).scale(window.scale_factor());
                window
                    .painted_quads()
                    .iter()
                    .filter(|q| {
                        q.background == warn_bg
                            && q.bounds.size.width == expected
                            && q.bounds.size.height == expected
                    })
                    .count()
            })
        };

        let meta_bounds = |vcx: &mut gpui_kit::VisualTestContext| {
            use gpui_kit::test::TestWindowExt as _;
            vcx.update(|window, _| {
                window
                    .find((ElementId::from("cell-pos"), "trailing-meta"))
                    .bounds()
            })
        };

        assert_eq!(count_warn_4px_dots(vcx), 0);
        let meta_before = meta_bounds(vcx);
        assert_eq!(
            meta_before.size.width,
            px(46.0),
            "trailing_meta 应至少为 46px 槽位以容纳 100.0s"
        );

        vcx.update(|window, cx| {
            view.update(cx, |this, cx| {
                this.pending = true;
                cx.notify();
            });
            window.draw(cx).clear(cx);
        });

        let meta_after = meta_bounds(vcx);
        assert_eq!(
            count_warn_4px_dots(vcx),
            1,
            "pending_sync 应绘制 1 个右上角 4×4px warn 方点"
        );
        assert_eq!(
            meta_before, meta_after,
            "开启 pending_sync 不得移动或挤压 trailing_meta 槽位"
        );
    }

    #[gpui_kit::test]
    fn list_row_stops_click_propagation_by_default_and_allows_opt_out(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        use std::cell::Cell;

        cx.update(|cx| {
            gpui_kit::init(cx);
            apply_theme(ThemeMode::Light, cx);
            cx.set_reduce_motion(true);
        });

        struct RowBubbleHarness {
            stop_prop: bool,
            row_clicks: Rc<Cell<usize>>,
            parent_clicks: Rc<Cell<usize>>,
        }

        impl Render for RowBubbleHarness {
            fn render(
                &mut self,
                _window: &mut Window,
                _cx: &mut Context<Self>,
            ) -> impl IntoElement {
                let row_clicks = self.row_clicks.clone();
                let parent_clicks = self.parent_clicks.clone();
                div()
                    .id("row-parent-zone")
                    .w(px(400.0))
                    .h(px(120.0))
                    .on_click(move |_, _, _| {
                        parent_clicks.set(parent_clicks.get() + 1);
                    })
                    .child(
                        ListRow::new("row-bubble-test", "Anthropic")
                            .stop_propagation(self.stop_prop)
                            .on_click(move |_, _, _| {
                                row_clicks.set(row_clicks.get() + 1);
                            }),
                    )
            }
        }

        let row_clicks = Rc::new(Cell::new(0));
        let parent_clicks = Rc::new(Cell::new(0));
        let (view, vcx) = cx.add_window_view({
            let row_clicks = row_clicks.clone();
            let parent_clicks = parent_clicks.clone();
            move |_, _| RowBubbleHarness {
                stop_prop: true,
                row_clicks,
                parent_clicks,
            }
        });
        vcx.update(|window, cx| window.draw(cx).clear(cx));

        // 默认 stop_propagation(true)：点击 ListRow 不得冒泡到父级空白关闭处理器
        vcx.simulate_click(point(px(80.0), px(24.0)), gpui_kit::Modifiers::default());
        assert_eq!(row_clicks.get(), 1);
        assert_eq!(parent_clicks.get(), 0);

        // 显式 stop_propagation(false) 时允许冒泡
        vcx.update(|window, cx| {
            view.update(cx, |this, cx| {
                this.stop_prop = false;
                cx.notify();
            });
            window.draw(cx).clear(cx);
        });
        vcx.simulate_click(point(px(80.0), px(24.0)), gpui_kit::Modifiers::default());
        assert_eq!(row_clicks.get(), 2);
        assert_eq!(parent_clicks.get(), 1);
    }

    #[gpui_kit::test]
    fn vernier_canvas_renders_single_node_and_zero_lit_ticks_when_inactive(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            apply_theme(ThemeMode::Light, cx);
            cx.set_reduce_motion(true);
        });

        struct VernierHarness {
            value: Option<f32>,
        }

        impl Render for VernierHarness {
            fn render(
                &mut self,
                _window: &mut Window,
                _cx: &mut Context<Self>,
            ) -> impl IntoElement {
                div().w(px(240.0)).h(px(40.0)).child(
                    VernierScaleView::optional("v-canvas", self.value)
                        .tone(VernierTone::Live)
                        .readout("44 TPS"),
                )
            }
        }

        let light = crate::tokens::DesignTokens::for_mode(ThemeMode::Light).colors;
        let live_bg: gpui_kit::Background = light.live.into();
        let lit_bg: gpui_kit::Background = light.ink_2.into();
        let unlit_bg: gpui_kit::Background = light.line_strong.opacity(0.55).into();

        // 活跃态（0.5 -> tip = 10，10 格点亮 + 1 格 live 尖端 + 9 格未点亮）
        let (view, vcx) = cx.add_window_view(|_, _| VernierHarness { value: Some(0.5) });
        vcx.update(|window, cx| window.draw(cx).clear(cx));
        let (tips, lits, unlits) = vcx.update(|window, _| {
            let quads = window.painted_quads();
            let tips = quads.iter().filter(|q| q.background == live_bg).count();
            let lits = quads.iter().filter(|q| q.background == lit_bg).count();
            let unlits = quads.iter().filter(|q| q.background == unlit_bg).count();
            (tips, lits, unlits)
        });
        assert_eq!(tips, 1, "活跃游标应绘制 1 根尖端指针");
        assert_eq!(lits, 10, "value=0.5 对应 10 格已点亮刻度");
        assert_eq!(unlits, 9, "其余 9 格保持未点亮弱化态");

        // 非活跃态（None -> 0 格点亮，全部 20 格未点亮）
        vcx.update(|window, cx| {
            view.update(cx, |this, cx| {
                this.value = None;
                cx.notify();
            });
            window.draw(cx).clear(cx);
        });
        let (tips_idle, lits_idle, unlits_idle) = vcx.update(|window, _| {
            let quads = window.painted_quads();
            let tips = quads.iter().filter(|q| q.background == live_bg).count();
            let lits = quads.iter().filter(|q| q.background == lit_bg).count();
            let unlits = quads.iter().filter(|q| q.background == unlit_bg).count();
            (tips, lits, unlits)
        });
        assert_eq!(tips_idle, 0, "非活跃态不得点亮尖端");
        assert_eq!(lits_idle, 0, "非活跃态不得点亮任何刻度");
        assert_eq!(unlits_idle, 20, "非活跃态应绘制全部 20 格未点亮刻度");
    }

    #[gpui_kit::test]
    fn overflow_tooltip_text_detects_truncation_without_false_positives(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            apply_theme(ThemeMode::Light, cx);
            cx.set_reduce_motion(true);
            TooltipDefaults::new()
                .with_show_delay(Duration::from_millis(50))
                .install(cx);
        });

        struct OverflowHarness;

        impl Render for OverflowHarness {
            fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let tokens = zp_tokens(cx);
                let c = tokens.colors;
                v_flex()
                    .w(px(120.0))
                    .child(
                        div()
                            .w_full()
                            .h(px(24.0))
                            .child(render_overflow_tooltip_text(
                                "ov-short",
                                "OK",
                                tokens.typography.name,
                                c.ink,
                            )),
                    )
                    .child(
                        div()
                            .w_full()
                            .h(px(24.0))
                            .child(render_overflow_tooltip_text(
                                "ov-long",
                                "enterprise-gateway-eu-central-1/anthropic.claude-opus-4-6-20260901",
                                tokens.typography.name,
                                c.ink,
                            )),
                    )
                    .child(
                        div().w_full().h(px(24.0)).child(
                            OverflowTooltipText::new("ov-preshortened", "sonnet-4-6")
                                .full_text("anthropic/claude-sonnet-4-6-20250929")
                                .role(tokens.typography.mono)
                                .color(c.ink),
                        ),
                    )
            }
        }

        let (_view, vcx) = cx.add_window_view(|_, _| OverflowHarness);
        // 第 1 帧 prepaint 完成实际宽度量测，第 2 帧按量测结果决定是否挂载 Tooltip
        vcx.update(|window, cx| window.draw(cx).clear(cx));
        vcx.update(|window, cx| window.draw(cx).clear(cx));

        let tooltip_quad_count = |vcx: &mut gpui_kit::VisualTestContext| {
            let slab_bg: gpui_kit::Background =
                crate::tokens::DesignTokens::for_mode(ThemeMode::Light)
                    .colors
                    .slab
                    .into();
            vcx.update(|window, _| {
                window
                    .painted_quads()
                    .iter()
                    .filter(|q| q.background == slab_bg)
                    .count()
            })
        };

        // 1. 悬停完整放得下的短文本 `OK`：不得弹出 Tooltip
        vcx.simulate_mouse_move(
            point(px(20.0), px(12.0)),
            None,
            gpui_kit::Modifiers::default(),
        );
        vcx.executor().advance_clock(Duration::from_secs(1));
        vcx.run_until_parked();
        vcx.update(|window, cx| window.draw(cx).clear(cx));
        assert_eq!(
            tooltip_quad_count(vcx),
            0,
            "未截断的短文本不得弹出冗余 Tooltip"
        );

        // 2. 悬停被截断的超长文本：必须弹出 Tooltip
        vcx.simulate_mouse_move(
            point(px(20.0), px(36.0)),
            None,
            gpui_kit::Modifiers::default(),
        );
        vcx.executor().advance_clock(Duration::from_secs(1));
        vcx.run_until_parked();
        vcx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(
            tooltip_quad_count(vcx) > 0,
            "真正被截断的超长文本悬停时必须弹出 Tooltip"
        );

        // 3. 移出清场后，悬停已预精简文本（full_text != text）：必须弹出完整原文 Tooltip
        vcx.simulate_mouse_move(
            point(px(300.0), px(300.0)),
            None,
            gpui_kit::Modifiers::default(),
        );
        vcx.executor().advance_clock(Duration::from_secs(1));
        vcx.run_until_parked();
        vcx.update(|window, cx| window.draw(cx).clear(cx));

        vcx.simulate_mouse_move(
            point(px(20.0), px(60.0)),
            None,
            gpui_kit::Modifiers::default(),
        );
        vcx.executor().advance_clock(Duration::from_secs(1));
        vcx.run_until_parked();
        vcx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(
            tooltip_quad_count(vcx) > 0,
            "已通过智能去噪精简的文本悬停时必须弹出完整原文 Tooltip"
        );
    }

    #[gpui_kit::test]
    fn detail_drawer_header_is_56px_and_scroll_edge_fade_is_click_through(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        use std::cell::Cell;

        cx.update(|cx| {
            gpui_kit::init(cx);
            apply_theme(ThemeMode::Light, cx);
            cx.set_reduce_motion(true);
        });

        struct DrawerAndFadeHarness {
            clicks: Rc<Cell<usize>>,
        }

        impl Render for DrawerAndFadeHarness {
            fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let c = zp_tokens(cx).colors;
                let clicks = self.clicks.clone();
                h_flex()
                    .items_start()
                    .w(px(800.0))
                    .h(px(400.0))
                    .child(
                        div()
                            .relative()
                            .w(px(200.0))
                            .h(px(40.0))
                            .child(
                                div()
                                    .id("under-fade-btn")
                                    .size_full()
                                    .on_click(move |_, _, _| clicks.set(clicks.get() + 1)),
                            )
                            .child(
                                ScrollEdgeFade::horizontal(c.slab)
                                    .id("test-edge-fade")
                                    .show_start(true)
                                    .show_end(true),
                            ),
                    )
                    .child(
                        DetailDrawer::new("drawer-56", "Anthropic")
                            .content_key("pool-a")
                            .child(div().h(px(40.0)).child("body")),
                    )
            }
        }

        let clicks = Rc::new(Cell::new(0));
        let (_view, vcx) = cx.add_window_view({
            let clicks = clicks.clone();
            move |_, _| DrawerAndFadeHarness { clicks }
        });
        vcx.update(|window, cx| window.draw(cx).clear(cx));

        let header = vcx.update(|window, _| {
            use gpui_kit::test::TestWindowExt as _;
            window
                .find((ElementId::from("drawer-56"), "header"))
                .bounds()
        });
        assert!(
            header.size.height >= px(56.0),
            "DetailDrawer 标题栏高度必须 >= 56px（4px 网格），实测 {:?}",
            header.size.height
        );

        // 点击被 ScrollEdgeFade 覆盖的左缘与右缘，必须完全穿透到底层按钮
        vcx.simulate_click(point(px(8.0), px(20.0)), gpui_kit::Modifiers::default());
        vcx.simulate_click(point(px(192.0), px(20.0)), gpui_kit::Modifiers::default());
        assert_eq!(clicks.get(), 2, "ScrollEdgeFade 必须完全非交互且点击穿透");
    }

    #[gpui_kit::test]
    fn meter_segments_smooth_hover_lifts_centered_from_12_to_15_with_zero_shift(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            apply_theme(ThemeMode::Light, cx);
            cx.set_reduce_motion(false);
        });

        struct MeterHarness;

        impl Render for MeterHarness {
            fn render(
                &mut self,
                _window: &mut Window,
                _cx: &mut Context<Self>,
            ) -> impl IntoElement {
                div().w(px(200.0)).h(px(40.0)).child(
                    MeterSegments::new(
                        "meter-hover-test",
                        vec![
                            KeySegmentState::Active,
                            KeySegmentState::Standby,
                            KeySegmentState::RateLimited,
                        ],
                    )
                    .small()
                    .summary("2/3"),
                )
            }
        }

        let (_view, vcx) = cx.add_window_view(|_, _| MeterHarness);
        vcx.update(|window, cx| window.draw(cx).clear(cx));

        let light = crate::tokens::DesignTokens::for_mode(ThemeMode::Light).colors;
        let rest_active_bg: gpui_kit::Background = light.ink_2.into();
        let hover_active_bg: gpui_kit::Background = light.ink.into();
        let warn_bg: gpui_kit::Background = light.warn.into();

        // 静止态：Active 竖条高 12px 且为 c.ink_2，Warn 竖条高 12px
        let (has_rest_active, has_rest_warn) = vcx.update(|window, _| {
            let scale = window.scale_factor();
            let bar_w = px(4.0).scale(scale);
            let rest_h = px(12.0).scale(scale);
            let quads = window.painted_quads();
            let active = quads.iter().any(|q| {
                q.bounds.size.width == bar_w
                    && q.bounds.size.height == rest_h
                    && q.background == rest_active_bg
            });
            let warn = quads.iter().any(|q| {
                q.bounds.size.width == bar_w
                    && q.bounds.size.height == rest_h
                    && q.background == warn_bg
            });
            (active, warn)
        });
        assert!(has_rest_active, "静止态健康竖条应为 4×12px 且着色 c.ink_2");
        assert!(has_rest_warn, "静止态限流竖条应为 4×12px");

        // 悬停到计量竖条并推进 160ms（超过 120ms ease-out 时长）
        vcx.simulate_mouse_move(
            point(px(6.0), px(8.0)),
            None,
            gpui_kit::Modifiers::default(),
        );
        vcx.update(|window, cx| window.draw(cx).clear(cx));
        vcx.executor().advance_clock(Duration::from_millis(160));
        vcx.update(|window, cx| window.draw(cx).clear(cx));

        // 悬停完成态：Active 竖条抬升至 15px 且提亮至 c.ink，Warn 竖条同步抬升至 15px
        let (has_hover_active, has_hover_warn) = vcx.update(|window, _| {
            let scale = window.scale_factor();
            let bar_w = px(4.0).scale(scale);
            let lifted_h = px(15.0).scale(scale);
            let quads = window.painted_quads();
            let active = quads.iter().any(|q| {
                q.bounds.size.width == bar_w
                    && q.bounds.size.height == lifted_h
                    && q.background == hover_active_bg
            });
            let warn = quads.iter().any(|q| {
                q.bounds.size.width == bar_w
                    && q.bounds.size.height == lifted_h
                    && q.background == warn_bg
            });
            (active, warn)
        });
        assert!(
            has_hover_active,
            "悬停后健康竖条应在固定 16px 槽位内平滑抬升至 15px 并提亮为 c.ink"
        );
        assert!(has_hover_warn, "悬停后限流竖条应同步平滑抬升至 15px");
    }

    #[test]
    fn vibedesign_concentric_radius_and_motion_helpers_behave_precisely() {
        // 同心内圆角：r = max(4px, R - p)
        assert_eq!(
            concentric_inner_radius(px(8.0), px(4.0), px(4.0)),
            px(4.0),
            "8px 浮层 + 4px 内边距应得 4px 内圆角"
        );
        assert_eq!(
            concentric_inner_radius(px(8.0), px(8.0), px(4.0)),
            px(4.0),
            "8px 浮层 + 8px 内边距应触发 4px 下限保护"
        );
        assert_eq!(
            concentric_inner_radius(px(12.0), px(6.0), px(4.0)),
            px(6.0),
            "12px 容器 + 6px 内边距应得 6px 内圆角"
        );

        // 透明领先位移：前 60% 内抵达 1.0，首尾精确钳制
        assert_eq!(opacity_leads_motion(0.0), 0.0);
        assert!((opacity_leads_motion(0.3) - 0.5).abs() < 1e-5);
        assert_eq!(opacity_leads_motion(0.6), 1.0);
        assert_eq!(opacity_leads_motion(1.0), 1.0);

        // 勾选框微弹曲线：中段轻微过冲，起点 0、终点 1
        let pop = tactile_pop_easing();
        assert!((pop.sample(0.0) - 0.0).abs() < 1e-4);
        assert!((pop.sample(1.0) - 1.0).abs() < 1e-4);
        assert!(
            pop.sample(0.65) > 1.0,
            "勾选框微弹曲线中段应产生轻微触感过冲"
        );
    }

    #[test]
    fn shared_hygiene_formatters_are_utf8_safe_and_accurate() {
        // UTF-8 字符安全截断（中文、emoji、RTL 阿拉伯文绝不 panic）
        assert_eq!(truncate_chars_safe("短文本", 5), "短文本");
        assert_eq!(truncate_chars_safe("你好世界🚀测试", 5), "你好世界…");
        assert_eq!(truncate_chars_safe("مراقب القياسات", 6), "مراقب…");
        assert_eq!(truncate_chars_safe("abc", 1), "…");
        assert_eq!(truncate_chars_safe("abc", 0), "");

        // SHA 安全中间省略（ASCII 与非 ASCII 均不 panic）
        assert_eq!(truncate_sha_safe("a1b2c3d4"), "a1b2c3d4");
        assert_eq!(
            truncate_sha_safe("3f2a1b0c9d8e7f6a5b4c3d2e1f0a9b8c7d6e5f4a"),
            "3f2a1b0c…6e5f4a"
        );
        assert_eq!(
            truncate_sha_safe("中文摘要前缀9a8b7c6d5e4f3a2b1c0d"),
            "中文摘要前缀9a…2b1c0d"
        );

        // 存储体积格式化（B / KB / MB / GB / TB）
        assert_eq!(format_storage_bytes(512), "512 B");
        assert_eq!(format_storage_bytes(2048), "2.0 KB");
        assert_eq!(format_storage_bytes(18 * 1024 * 1024), "18.0 MB");
        assert_eq!(format_storage_bytes(12 * 1024 * 1024 * 1024), "12.00 GB");
        assert_eq!(
            format_storage_bytes(2 * 1024 * 1024 * 1024 * 1024),
            "2.00 TB"
        );

        // 时间格式化：0 返回 "—"，偏移计算支持正负跨日回绕
        assert_eq!(format_local_hms(0), "—");
        assert_eq!(format_hms_with_offset(0, 28_800), "—");
        assert_eq!(format_hms_with_offset(1_000, 0), "00:00:01");
        assert_eq!(format_hms_with_offset(1_000, 8 * 3600), "08:00:01");
        assert_eq!(format_hms_with_offset(1_000, -3600), "23:00:01");

        // 紧凑 TPS 标签（常规 / K / M / 非法值保护）
        assert_eq!(compact_tps_label(0.0), "0.0");
        assert_eq!(compact_tps_label(-10.0), "0.0");
        assert_eq!(compact_tps_label(f64::NAN), "0.0");
        assert_eq!(compact_tps_label(42.5), "42.5");
        assert_eq!(compact_tps_label(1_500.0), "1.5K");
        assert_eq!(compact_tps_label(2_340_000.0), "2.3M");
    }
}
