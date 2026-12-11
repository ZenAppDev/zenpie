//! 动效、焦点投影、Tooltip 预热与语义状态色调原语。

use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui_kit::base::{Easing, TooltipDefaults, Transition, transition};
use gpui_kit::{
    App, BoxShadow, ClickEvent, ElementId, Entity, Global, Hsla, Pixels, Rgba, SharedString,
    Window, px,
};

use crate::theme::zp_tokens;

pub(super) type ClickHandler = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>;
pub(super) type SelectHandler = Rc<dyn Fn(&SharedString, &mut Window, &mut App)>;

/// 键盘聚焦内描边投影（1.5px inset `BoxShadow`，不改变控件盒模型尺寸，且仅在键盘聚焦时显现）。
#[inline]
pub(super) fn inset_focus_shadow(color: Hsla, width: Pixels) -> Vec<BoxShadow> {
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
pub(super) fn primary_focus_shadow(
    gap_color: Hsla,
    ring_color: Hsla,
    width: Pixels,
) -> Vec<BoxShadow> {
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
pub(super) fn scale_shadows(shadows: &[BoxShadow], strength: f32) -> Vec<BoxShadow> {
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
