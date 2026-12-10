//! ZenPie 基础 UI 组件库（严格对齐 `DESIGN.md` Components 节）。
//!
//! 硬约束：
//! - 不出现裸 hex/rgb 字面量，所有色值与尺寸均从 `crate::theme::zp_tokens(cx)` 读取；
//! - 按钮保持原生桌面默认箭头光标，不使用手型光标；
//! - 列表与循环元素必须使用业务域稳定 `ElementId`；
//! - 严禁 `unsafe` 与 `.unwrap()`。

use std::cell::RefCell;
use std::fmt;
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::base::{ElementExt as _, Transition, transition};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Icon, IconName, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    Animation, AnimationExt as _, AnyElement, App, Bounds, BoxShadow, ClickEvent, ElementId,
    Entity, Focusable as _, Hsla, InteractiveElement as _, IntoElement, MouseButton,
    ParentElement as _, Pixels, RenderOnce, SharedString, StatefulInteractiveElement as _, Styled,
    Window, div, px, svg,
};

use crate::theme::{ZpTextStyled as _, zp_fonts, zp_tokens};
use crate::tokens::px_to_rems;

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

/// 将 `gpui_kit::base::Easing` 包装为 `gpui_kit::Animation::with_easing` 可接受的采样闭包。
#[inline]
fn easing_fn(easing: gpui_kit::base::Easing) -> impl Fn(f32) -> f32 + 'static {
    move |t| easing.sample(t)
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
    /// 危险按钮：`err-soft` 底、`err-line` 描边、`err` 字（不可逆操作二次确认）。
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

/// ZenPie 按钮组件（`DESIGN.md` Buttons 规范）。
#[derive(IntoElement)]
pub struct ZpButton {
    id: ElementId,
    label: Option<SharedString>,
    icon: Option<IconName>,
    icon_path: Option<SharedString>,
    variant: ZpButtonVariant,
    size: ZpButtonSize,
    fixed_width: Option<Pixels>,
    disabled: bool,
    confirm_pending: bool,
    tooltip_text: Option<SharedString>,
    on_click: Option<ClickHandler>,
}

impl ZpButton {
    /// 创建带稳定 `ElementId` 的默认按钮。
    pub fn new(id: impl Into<ElementId>) -> Self {
        Self {
            id: id.into(),
            label: None,
            icon: None,
            icon_path: None,
            variant: ZpButtonVariant::Default,
            size: ZpButtonSize::Normal,
            fixed_width: None,
            disabled: false,
            confirm_pending: false,
            tooltip_text: None,
            on_click: None,
        }
    }

    /// 设置按钮文案（按 Copy 规范采用“对象名”或“动词 + 对象”）。
    pub fn label(mut self, label: impl Into<SharedString>) -> Self {
        self.label = Some(label.into());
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

    /// 危险按钮第二次点击确认待命态（实心 `err` 底色提示即将执行不可逆操作）。
    pub fn confirm_pending(mut self, pending: bool) -> Self {
        self.confirm_pending = pending;
        self
    }

    /// 设置悬停提示。
    pub fn tooltip(mut self, text: impl Into<SharedString>) -> Self {
        self.tooltip_text = Some(text.into());
        self
    }

    /// 注册点击回调（禁用态下不触发）。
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

        let focus_handle = window
            .use_keyed_state((self.id.clone(), "focus"), cx, |_, cx| {
                cx.focus_handle().tab_stop(true)
            })
            .read(cx)
            .clone();
        let pressed_state = window.use_keyed_state((self.id.clone(), "pressed"), cx, |_, _| false);
        let is_pressed = !self.disabled && *pressed_state.read(cx);

        // 120ms ease-out 按下反馈（0.0 -> 1.0），在固定外框内收表面约 0.97 比例，不挤动兄弟元素
        let press_t = transition(
            (self.id.clone(), "press"),
            if is_pressed { 1.0_f32 } else { 0.0_f32 },
            Transition::new(tokens.motion.press).easing(tokens.motion.gpui_ease_out()),
            window,
            cx,
        );

        let (bg, fg, border_color, hover_bg, hover_fg, active_bg) = match self.variant {
            ZpButtonVariant::Default => (
                c.slab,
                c.ink,
                Some(c.line_strong),
                c.hover_on(c.slab),
                c.ink,
                c.pressed_on(c.slab),
            ),
            ZpButtonVariant::Primary => (
                c.ink,
                c.ink_inv,
                None,
                c.ink.opacity(0.88),
                c.ink_inv,
                c.ink.opacity(0.80),
            ),
            ZpButtonVariant::Ghost => (
                c.bench.opacity(0.0),
                c.ink_2,
                None,
                c.hover,
                c.ink,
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
                    c.err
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
                    c.err
                },
                c.err_line,
            ),
        };

        let disabled = self.disabled;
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
        let focus_ring_color = if matches!(self.variant, ZpButtonVariant::Primary) {
            c.ink_inv
        } else {
            c.ink
        };
        let focus_stroke_width = tokens.layout.focus_stroke_width;
        let surface_bg = if press_t > 0.01 { active_bg } else { bg };

        let press_down = pressed_state.clone();
        let press_up = pressed_state.clone();
        let press_up_out = pressed_state;

        let surface_layer = div()
            .absolute()
            .top(press_inset)
            .bottom(press_inset)
            .left(press_inset)
            .right(press_inset)
            .rounded(tokens.radius.md)
            .bg(surface_bg)
            .when_some(border_color, |this, bc| this.border_1().border_color(bc))
            .when(!disabled && press_t <= 0.01, |this| {
                this.group_hover("zp-btn", move |s| s.bg(hover_bg))
            });

        let mut content = h_flex()
            .relative()
            .items_center()
            .justify_center()
            .gap(tokens.spacing.xs)
            .top(px(press_t * 0.5));

        if let Some(path) = self.icon_path {
            content = content.child(
                svg()
                    .path(path)
                    .size(icon_size)
                    .text_color(fg)
                    .flex_shrink_0(),
            );
        } else if let Some(icon) = self.icon {
            content = content.child(Icon::new(icon).size(icon_size).text_color(fg));
        }
        if let Some(label) = self.label {
            content = content.child(label);
        }

        h_flex()
            .id(self.id)
            .group("zp-btn")
            .relative()
            .flex_shrink_0()
            .items_center()
            .justify_center()
            .rounded(tokens.radius.md)
            .text_color(fg)
            .zp_text(tokens.typography.control, &fonts)
            .whitespace_nowrap()
            .map(|this| match self.size {
                ZpButtonSize::Normal => this.h(tokens.height.control).px(tokens.spacing.md),
                ZpButtonSize::Small => this.h(tokens.height.small_control).px(tokens.spacing.sm),
                ZpButtonSize::Icon => this.size(tokens.height.control),
            })
            .when_some(self.fixed_width, |this, w| this.w(w).overflow_hidden())
            .when(!disabled, |this| {
                this.track_focus(&focus_handle)
                    .hover(move |s| s.text_color(hover_fg))
                    .focus_visible(move |s| {
                        s.shadow(inset_focus_shadow(focus_ring_color, focus_stroke_width))
                    })
            })
            .when(disabled, |this| {
                this.opacity(match self.variant {
                    ZpButtonVariant::Primary => 0.30,
                    _ => 0.45,
                })
            })
            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                // 防止标题栏内点击按钮触发窗口拖动
                window.prevent_default();
                if !disabled {
                    press_down.update(cx, |v, cx| {
                        if !*v {
                            *v = true;
                            cx.notify();
                        }
                    });
                }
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
            .when_some(
                if disabled { None } else { self.on_click },
                |this, handler| {
                    this.on_click(move |ev, window, cx| {
                        handler(ev, window, cx);
                    })
                },
            )
            .when_some(self.tooltip_text, |this, tip| {
                this.tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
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
            prefix_icon: Some(IconName::Search),
            cleanable: false,
            disabled: false,
        }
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

        let frame = h_flex()
            .id(self.id)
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
                    .rounded(tokens.radius.md)
                    .border_1()
                    .border_color(border_color),
                ZpInputVariant::Filter => this
                    .h(tokens.height.small_control)
                    .px(tokens.spacing.sm)
                    .bg(c.slab)
                    .rounded(tokens.radius.md)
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

        let measured_active = active_ix.and_then(|ix| {
            let b = bounds_rc.borrow();
            let item_b = b.items.get(ix)?;
            if b.container.size.width > px(0.0) && item_b.size.width > px(0.0) {
                Some((item_b.origin.x - b.container.origin.x, item_b.size.width))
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
                    .relative()
                    .h(tokens.height.control)
                    .px(tokens.spacing.xs)
                    .min_w(px(28.0))
                    .rounded(tokens.radius.sm)
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap(tokens.spacing.xs)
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
                                .child(n.to_string()),
                        )
                    })
                    .when_some(dot_color, |this, dc| {
                        this.child(
                            div()
                                .size(tokens.layout.status_dot_size)
                                .rounded(tokens.radius.full)
                                .bg(dc),
                        )
                    })
                    // 首帧尚未量测 bounds 时先以静态底线兜底，确保无头首帧即完整呈现
                    .when(active && !has_sliding, |this| {
                        this.child(
                            div()
                                .absolute()
                                .left_0()
                                .right_0()
                                .bottom_0()
                                .h(tokens.layout.underline_height)
                                .bg(c.ink),
                        )
                    }),
            );
        }

        h_flex()
            .id(self.id)
            .relative()
            .items_center()
            .gap(tokens.spacing.md)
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
            StatusTone::Live => c.live,
            StatusTone::Warn => c.warn,
            StatusTone::Err => c.err,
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
                    .items_center()
                    .gap(tokens.spacing.xl)
                    .child(
                        h_flex()
                            .items_baseline()
                            .gap(tokens.spacing.xs)
                            .child(
                                div()
                                    .text_color(readout_color)
                                    .zp_text(tokens.typography.readout, &fonts)
                                    .child(self.readout),
                            )
                            .when_some(formatted_denom, |this, denom| {
                                this.child(
                                    div()
                                        .text_color(c.ink_3)
                                        .zp_text(tokens.typography.label, &fonts)
                                        .child(denom),
                                )
                            })
                            .when_some(self.readout_unit, |this, unit| {
                                this.child(
                                    div()
                                        .text_color(c.ink_3)
                                        .zp_text(tokens.typography.label, &fonts)
                                        .child(unit),
                                )
                            }),
                    )
                    .children(self.kvs.into_iter().map(|kv| {
                        let val_color = match kv.tone {
                            StatusTone::Neutral => c.ink,
                            StatusTone::Live => c.live,
                            StatusTone::Warn => c.warn,
                            StatusTone::Err => c.err,
                        };
                        v_flex()
                            .gap(tokens.spacing.xxs)
                            .child(
                                div()
                                    .text_color(c.ink_3)
                                    .zp_text(tokens.typography.label, &fonts)
                                    .child(kv.key),
                            )
                            .child(
                                div()
                                    .text_color(val_color)
                                    .zp_text(tokens.typography.name, &fonts)
                                    .child(kv.value),
                            )
                    })),
            )
            .child(
                h_flex()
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
        let row_id = self.id.clone();
        let title_tip = self.title.clone();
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
                this.on_click(move |ev, window, cx| cb(ev, window, cx))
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
                                        div()
                                            .id((row_id.clone(), "title"))
                                            .min_w_0()
                                            .truncate()
                                            .text_color(title_color)
                                            .group_hover("row", move |s| s.text_color(c.ink))
                                            .zp_text(tokens.typography.name, &fonts)
                                            .tooltip(move |window, cx| {
                                                Tooltip::new(title_tip.clone()).build(window, cx)
                                            })
                                            .child(self.title),
                                    )
                                    .when(self.unused && self.unused_tag, |this| {
                                        this.child(
                                            div()
                                                .flex_shrink_0()
                                                .text_color(c.ink_3)
                                                .zp_text(tokens.typography.label, &fonts)
                                                .child("未使用"),
                                        )
                                    }),
                            )
                            .when_some(self.subtitle, |this, sub| {
                                let sub_tip = sub.clone();
                                this.child(
                                    div()
                                        .id((row_id, "subtitle"))
                                        .truncate()
                                        .text_color(c.ink_3)
                                        .zp_text(subtitle_role, &fonts)
                                        .tooltip(move |window, cx| {
                                            Tooltip::new(sub_tip.clone()).build(window, cx)
                                        })
                                        .child(sub),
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
    closing: bool,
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
            closing: false,
            body: Vec::new(),
            footer: None,
            on_close: None,
        }
    }

    /// 设置副标题（技术标识 / URL / 命令，使用 `mono` 字体并允许自然换行，避免截断）。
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

    /// 标记抽屉正在执行关闭退场动画（180ms `ease-drawer` 滑向右缘）。
    pub fn closing(mut self, closing: bool) -> Self {
        self.closing = closing;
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
        let fonts = zp_fonts(cx);
        let m = tokens.motion;

        let drawer_id = self.id.clone();
        let title_tip = self.title.clone();
        let drawer_w_px = tokens.layout.drawer_width.to_pixels(window.rem_size());
        let closing = self.closing;

        let close_btn = ZpButton::new((drawer_id.clone(), "close"))
            .icon_only()
            .icon(IconName::Close)
            .tooltip("关闭抽屉 (Esc)")
            .when_some(self.on_close, |btn, cb| {
                btn.on_click(move |ev, window, cx| cb(ev, window, cx))
            });

        let body_content: AnyElement = match self.content_key {
            Some(key) => v_flex()
                .w_full()
                .children(self.body)
                .with_animation(
                    (drawer_id.clone(), key),
                    Animation::new(m.drawer_switch).with_easing(easing_fn(m.gpui_ease_out())),
                    |this, delta| this.opacity(delta),
                )
                .into_any_element(),
            None => v_flex().w_full().children(self.body).into_any_element(),
        };

        let slide_anim_id = (
            drawer_id.clone(),
            if closing { "slide-exit" } else { "slide-enter" },
        );
        let slide_duration = if closing {
            m.drawer_exit
        } else {
            m.drawer_enter
        };
        let drawer_shadows = tokens.shadow.drawer_shadows();
        // 16px 右缘精密滑移距离：兼顾 240ms/180ms ease-drawer 空间连贯感与首帧立即可交互
        let slide_travel = px(16.0).min(drawer_w_px);

        v_flex()
            .id(self.id)
            .relative()
            .w(tokens.layout.drawer_width)
            .h_full()
            .flex_shrink_0()
            .bg(c.slab)
            .border_l_1()
            .border_color(c.line_strong)
            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                // 避免点击抽屉内部冒泡到列表空白处误关抽屉
                cx.stop_propagation();
            })
            // 自适应高度标题栏（min_h 50px，15px Headline + 可选 17px 品牌图标 + 自动换行 mono 副标题）
            .child(
                h_flex()
                    .w_full()
                    .min_h(px_to_rems(50.0))
                    .flex_shrink_0()
                    .px(tokens.spacing.xl)
                    .py(tokens.spacing.md)
                    .border_b_1()
                    .border_color(c.line)
                    .items_start()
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
                                        div()
                                            .id((drawer_id.clone(), "title"))
                                            .flex_1()
                                            .min_w_0()
                                            .truncate()
                                            .text_color(c.ink)
                                            .zp_text(tokens.typography.headline, &fonts)
                                            .tooltip(move |window, cx| {
                                                Tooltip::new(title_tip.clone()).build(window, cx)
                                            })
                                            .child(self.title),
                                    ),
                            )
                            .when_some(self.subtitle, |this, sub| {
                                this.child(
                                    div()
                                        .w_full()
                                        .text_color(c.ink_3)
                                        .zp_text(tokens.typography.mono, &fonts)
                                        .child(sub),
                                )
                            }),
                    )
                    .child(close_btn),
            )
            // 全宽可滚动内容区（无外层 24px 边距，使分区发丝线与悬停高亮贯穿整条 468px）
            .child(
                v_flex()
                    .id((drawer_id, "body"))
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_y_scrollbar()
                    .child(body_content),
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
            .with_animation(
                slide_anim_id,
                Animation::new(slide_duration).with_easing(easing_fn(m.gpui_ease_drawer())),
                move |this, delta| {
                    let (offset, opacity) = if closing {
                        (slide_travel * delta, 1.0 - delta)
                    } else {
                        (slide_travel * (1.0 - delta), 0.12 + 0.88 * delta)
                    };
                    this.left(offset)
                        .opacity(opacity)
                        .shadow(scale_shadows(&drawer_shadows, opacity.powi(3)))
                },
            )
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
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);

        let ((w, h), radius, solid_color) = match self.size {
            MeterSize::Small => (tokens.layout.meter_small, tokens.radius.px, c.ink_2),
            MeterSize::Large => (tokens.layout.meter_large, tokens.radius.xs, c.ink),
        };
        let has_warn = self
            .segments
            .iter()
            .any(|s| matches!(s, KeySegmentState::RateLimited));
        let has_err = self
            .segments
            .iter()
            .any(|s| matches!(s, KeySegmentState::Error));
        let summary_color = if has_err {
            c.err
        } else if has_warn {
            c.warn
        } else {
            c.ink_3
        };

        h_flex()
            .id(self.id.clone())
            .items_center()
            .gap(tokens.spacing.sm)
            .child(
                h_flex()
                    .items_center()
                    .gap(tokens.layout.meter_gap)
                    .children(self.segments.into_iter().map(|state| {
                        let base = div().w(w).h(h).rounded(radius);
                        match state {
                            KeySegmentState::Active => base.bg(solid_color),
                            KeySegmentState::Standby => base.bg(solid_color).opacity(0.28),
                            KeySegmentState::Disabled => {
                                base.border_1().border_color(c.line_strong)
                            }
                            KeySegmentState::RateLimited => base.bg(c.warn),
                            KeySegmentState::Error => base.bg(c.err),
                        }
                    })),
            )
            .when_some(self.summary_text, |this, text| {
                this.child(
                    div()
                        .text_color(summary_color)
                        .zp_text(tokens.typography.mono, &fonts)
                        .child(text),
                )
            })
    }
}

// ============================================================================
// 8. ZpCheckbox & CheckboxGridCell
// ============================================================================

/// 共享方形勾选框（`DESIGN.md` Checkbox 规范：12×12px、4px 圆角、按下居中收缩至 ~0.84 比例）。
///
/// 可独立用于模型可见性勾选（带键盘 `tab_stop` + 内描边聚焦环 + Space/Enter 切换），
/// 也可由 `CheckboxGridCell` 复用以避免重复造轮子（`The One Concept, One Component Rule`）。
#[derive(IntoElement)]
pub struct ZpCheckbox {
    id: ElementId,
    checked: bool,
    disabled: bool,
    focusable: bool,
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
        let focusable = self.focusable && !disabled;
        let focus_handle = focusable.then(|| {
            window
                .use_keyed_state((self.id.clone(), "focus"), cx, |_, cx| {
                    cx.focus_handle().tab_stop(true)
                })
                .read(cx)
                .clone()
        });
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
        let base_px = tokens.layout.checkbox_size.to_pixels(window.rem_size());
        let scale = 1.0 - (1.0 - tokens.motion.checkbox_press_scale) * press_t;
        let box_size = base_px * scale;
        let check_size = px(9.0 * scale);
        let focus_stroke_width = tokens.layout.focus_stroke_width;

        let press_down = pressed_state.clone();
        let press_up = pressed_state.clone();
        let press_up_out = pressed_state;

        let inner_box = div()
            .size(box_size)
            .flex_shrink_0()
            .rounded(tokens.radius.sm)
            .flex()
            .items_center()
            .justify_center()
            .map(|this| {
                if disabled {
                    this.border_1().border_color(c.line)
                } else if self.checked {
                    this.bg(c.ink).child(
                        Icon::new(IconName::Check)
                            .size(check_size)
                            .text_color(c.ink_inv),
                    )
                } else {
                    this.border_1().border_color(c.line_strong)
                }
            });

        div()
            .id(self.id)
            .size(tokens.layout.checkbox_size)
            .flex_shrink_0()
            .rounded(tokens.radius.sm)
            .flex()
            .items_center()
            .justify_center()
            .when_some(focus_handle, |this, fh| {
                this.track_focus(&fh)
                    .focus_visible(move |s| s.shadow(inset_focus_shadow(c.ink, focus_stroke_width)))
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
            .when_some(if disabled { None } else { self.on_toggle }, |this, cb| {
                this.on_click(move |ev, window, cx| cb(ev, window, cx))
            })
            .child(inner_box)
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

    /// 标记为待写入（右侧出现 `warn` 方点与文字线索）。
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

    /// 设置行尾安静元信息（如基线延迟 `"14ms"` 或 `"Skill"`）。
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

        let focus_handle = (!unsupported).then(|| {
            window
                .use_keyed_state((self.id.clone(), "focus"), cx, |_, cx| {
                    cx.focus_handle().tab_stop(true)
                })
                .read(cx)
                .clone()
        });
        let pressed_state = window.use_keyed_state((self.id.clone(), "pressed"), cx, |_, _| false);
        let is_pressed = !unsupported && *pressed_state.read(cx);
        let focus_stroke_width = tokens.layout.focus_stroke_width;

        let press_down = pressed_state.clone();
        let press_up = pressed_state.clone();
        let press_up_out = pressed_state;

        let checkbox = ZpCheckbox::new((self.id.clone(), "cb"), self.checked)
            .disabled(unsupported)
            .focusable(false)
            .pressed(is_pressed);

        let cell_tip = self
            .unsupported_reason
            .clone()
            .unwrap_or_else(|| self.label.clone());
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

        h_flex()
            .id(self.id)
            .group("grid-cell")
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
            .tooltip(move |window, cx| Tooltip::new(cell_tip.clone()).build(window, cx))
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .items_center()
                    .gap(tokens.spacing.sm)
                    .child(checkbox)
                    .when_some(icon_el, |this, el| this.child(el))
                    .child(
                        div()
                            .truncate()
                            .text_color(label_color)
                            .when(!unsupported && !self.checked, |this| {
                                this.group_hover("grid-cell", move |s| s.text_color(c.ink_2))
                            })
                            .zp_text(tokens.typography.name, &fonts)
                            .child(self.label),
                    ),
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
                                    .opacity(0.0)
                                    .group_hover("grid-cell", |s| s.opacity(1.0))
                                    .text_color(c.ink_3)
                                    .zp_text(tokens.typography.label, &fonts)
                                    .child(mode),
                            )
                        })
                        .when_some(self.trailing_meta, |this, meta| {
                            this.child(
                                div()
                                    .flex_shrink_0()
                                    .text_color(c.ink_3)
                                    .zp_text(tokens.typography.mono, &fonts)
                                    .child(meta),
                            )
                        })
                        .when(self.pending_sync, |this| {
                            this.child(
                                h_flex()
                                    .flex_shrink_0()
                                    .items_center()
                                    .gap(tokens.spacing.xs)
                                    .child(div().size(px(4.0)).bg(c.warn))
                                    .child(
                                        div()
                                            .text_color(c.warn)
                                            .zp_text(tokens.typography.label, &fonts)
                                            .child("待写入"),
                                    ),
                            )
                        })
                    })
                    .when_some(self.unsupported_reason, |this, reason| {
                        this.child(
                            div()
                                .flex_shrink_0()
                                .text_color(c.ink_3)
                                .zp_text(tokens.typography.label, &fonts)
                                .child(reason),
                        )
                    }),
            )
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

/// 能力页与模型页 Agent 分配条（`DESIGN.md` Agent Strip 节：22px 无框单色品牌图标、右上角 `warn` 方点、不支持显示无框 7×1px 短横线）。
///
/// 当 `on_toggle` 为 `None`（只读态，例如模型页路由归属展示）时不渲染按钮悬停态，避免误导用户可点击。
#[derive(IntoElement)]
pub struct AgentStrip {
    id: ElementId,
    agents: Vec<AgentChip>,
    on_toggle: Option<SelectHandler>,
}

impl AgentStrip {
    /// 创建 Agent 分配条。
    pub fn new(id: impl Into<ElementId>, agents: Vec<AgentChip>) -> Self {
        Self {
            id: id.into(),
            agents,
            on_toggle: None,
        }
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

impl RenderOnce for AgentStrip {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let strip_id = self.id.clone();
        let on_toggle = self.on_toggle;
        let focus_stroke_width = tokens.layout.focus_stroke_width;

        let mut rendered_chips = Vec::with_capacity(self.agents.len());
        for chip in self.agents {
            let chip_id = chip.id.clone();
            let handler = on_toggle.clone();
            let is_unsupported = matches!(chip.state, AgentChipState::Unsupported(_));
            let interactive = !is_unsupported && handler.is_some();

            let (fg, has_warn_dot, tip) = match &chip.state {
                AgentChipState::Assigned => (
                    c.ink,
                    false,
                    SharedString::from(format!("{} · 已写入", chip.full_name)),
                ),
                AgentChipState::Unassigned => (
                    c.ink_3.opacity(0.45),
                    false,
                    SharedString::from(format!("{} · 未分配", chip.full_name)),
                ),
                AgentChipState::PendingWrite => (
                    c.ink,
                    true,
                    SharedString::from(format!("{} · 待写入", chip.full_name)),
                ),
                AgentChipState::PendingRemove => (
                    c.ink_3.opacity(0.45),
                    true,
                    SharedString::from(format!("{} · 待移除", chip.full_name)),
                ),
                AgentChipState::Unsupported(reason) => (
                    c.ink_3.opacity(0.55),
                    false,
                    SharedString::from(format!("{}：{reason}", chip.full_name)),
                ),
            };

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

            rendered_chips.push(
                div()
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
                                this.on_click(move |_, window, cx| cb(&chip_id, window, cx))
                            })
                    })
                    .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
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
                    }),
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

/// 游标刻度尺视图（`DESIGN.md` Vernier Scale 节）。
///
/// 刻度宽 `1.5px`、间距 `2.5px`、方角（`0px` 圆角）、垂直居中对称游标样式（`.items_center()`）：
/// 普通刻度 `4px`、主刻度 `7px`、尖端指针 `8px`、未点亮刻度 `0.55` 透明度。
/// 阻尼振子物理积分由 `orrery::spring` 驱动，本视图接收当前归一化位置 `0.0..=1.0`。
#[derive(IntoElement)]
pub struct VernierScaleView {
    id: ElementId,
    value: f32,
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
            value: value.clamp(0.0, 1.0),
            tick_count: 20,
            major_every: 5,
            tone: VernierTone::Quota,
            readout_text: None,
        }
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

    /// 附加右侧数值读数（等宽数字对齐）。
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

        let max_ix = self.tick_count.saturating_sub(1);
        let tip_ix = ((self.value * max_ix as f32).round() as usize).min(max_ix);

        let tip_color = match self.tone {
            VernierTone::Live => c.live,
            VernierTone::Warn => c.warn,
            VernierTone::Quota => {
                if self.value < 0.45 {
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
        let unlit_color = c.line_strong.opacity(0.55);

        h_flex()
            .id(self.id.clone())
            .items_center()
            .gap(tokens.spacing.sm)
            .child(h_flex().items_center().h(tip_h).gap(tick_gap).children(
                (0..self.tick_count).map(|ix| {
                    let is_tip = ix == tip_ix;
                    let is_major = ix % self.major_every == 0 || ix == max_ix;
                    let is_lit = ix <= tip_ix;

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
                        c.ink_2
                    } else {
                        unlit_color
                    };

                    div().w(tick_w).h(h).bg(color)
                }),
            ))
            .when_some(self.readout_text, |this, text| {
                // 配额态由 warn 尖端承担警示，读数保持安静的 ink-3；仅显式 Warn/Live 染色读数
                let text_color = match self.tone {
                    VernierTone::Warn => c.warn,
                    VernierTone::Live => c.live,
                    VernierTone::Quota => c.ink_3,
                };
                this.child(
                    div()
                        .text_color(text_color)
                        .zp_text(tokens.typography.mono, &fonts)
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
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let m = tokens.motion;
        let closing = self.closing;
        let base_shadows = tokens.shadow.overlay_shadows();

        let dot_color = match self.tone {
            StatusTone::Neutral => None,
            StatusTone::Live => Some(c.live),
            StatusTone::Warn => Some(c.warn),
            StatusTone::Err => Some(c.err),
        };
        let anim_id = (
            self.id.clone(),
            if closing { "toast-exit" } else { "toast-enter" },
        );
        let duration = if closing {
            Duration::from_millis(140)
        } else {
            m.toast_enter
        };

        h_flex()
            .id(self.id)
            .relative()
            .h(tokens.height.control)
            .px(tokens.spacing.md)
            .rounded(tokens.radius.md)
            .bg(c.ink)
            .text_color(c.ink_inv)
            .zp_text(tokens.typography.control, &fonts)
            .items_center()
            .gap(tokens.spacing.sm)
            .when_some(dot_color, |this, dc| {
                this.child(
                    div()
                        .size(tokens.layout.status_dot_size)
                        .rounded(tokens.radius.full)
                        .bg(dc),
                )
            })
            .child(self.message)
            .with_animation(
                anim_id,
                Animation::new(duration).with_easing(easing_fn(m.gpui_ease_out())),
                move |this, delta| {
                    let (opacity, y_offset) = if closing {
                        (1.0 - delta, px(14.0 * delta))
                    } else {
                        (delta, px(14.0 * (1.0 - delta)))
                    };
                    this.top(y_offset)
                        .opacity(opacity)
                        .shadow(scale_shadows(&base_shadows, opacity.powi(3)))
                },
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
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let palette_id = self.id.clone();
        let on_select = self.on_select;
        let selected_index = self.selected_index;
        let is_empty = self.items.is_empty();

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
                                    .rounded(tokens.radius.md)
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
                                            .items_center()
                                            .gap(tokens.spacing.sm)
                                            .child(item.title)
                                            .when_some(item.category, |this, cat| {
                                                this.child(
                                                    div()
                                                        .text_color(c.ink_3)
                                                        .zp_text(tokens.typography.label, &fonts)
                                                        .child(cat),
                                                )
                                            }),
                                    )
                                    .when_some(item.shortcut, |this, sc| {
                                        this.child(
                                            div()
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
                        .kv(PageHeadKv::new("首字延迟", "51 ms"))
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
                        .subtitle_sans("备援密钥池")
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
}
