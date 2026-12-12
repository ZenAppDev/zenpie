//! 按钮（`ZpButton`）与输入框（`ZpInput` / `FilterInput`）组件。

use std::fmt;
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::base::{Button as BaseButton, Transition, transition};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Icon, IconName, Sizable as _, h_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, ClickEvent, ElementId, Entity, Focusable as _, InteractiveElement as _, IntoElement,
    MouseButton, ParentElement as _, Pixels, RenderOnce, SharedString,
    StatefulInteractiveElement as _, Styled, TestSupportExt as _, Window, div, px, svg,
};

use super::motion::{
    ClickHandler, inset_focus_shadow, primary_focus_shadow, use_smooth_hover, zp_tooltip_delay,
    zp_tooltip_mark_left, zp_tooltip_mark_shown, zp_tooltip_suppress,
};
use crate::theme::{ZpTextStyled as _, zp_fonts, zp_tokens};
use crate::tokens::px_to_rems;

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
    pub(super) fixed_width: Option<Pixels>,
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

    /// 危险按钮第二次点击确认待命态（实心 `err-fg` 底色配 `ink-inv` 满足 WCAG AA，提示即将执行不可逆操作）。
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

        // 遵循 tokens.motion.press（120ms 压下 / 90ms ease-out 干脆抬起），支持热重载且在固定外框内零布局抖动
        let press_duration = if cx.reduce_motion() {
            Duration::ZERO
        } else if is_pressed {
            tokens.motion.press
        } else {
            tokens.motion.press.mul_f32(0.75)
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
                    c.err_fg
                } else {
                    c.err_soft
                },
                if self.confirm_pending {
                    c.ink_inv
                } else {
                    c.err_fg
                },
                Some(if self.confirm_pending {
                    c.err_fg
                } else {
                    c.err_line
                }),
                if self.confirm_pending {
                    c.err_fg.opacity(0.90)
                } else {
                    c.err.opacity(0.16)
                },
                if self.confirm_pending {
                    c.ink_inv
                } else {
                    c.err_fg
                },
                if self.confirm_pending {
                    c.err_fg.opacity(0.80)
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
        // 聚焦时描边换成 `ink`，再补 0.5px 内描边，合计 1.5px，与按钮的键盘焦点同粗。
        let border_color = if is_focused { c.ink } else { c.line };
        let focus_ring = is_focused
            .then(|| inset_focus_shadow(c.ink, tokens.layout.focus_stroke_width - px(1.0)));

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
                    .border_color(border_color)
                    .when_some(focus_ring.clone(), |el, ring| el.shadow(ring)),
                ZpInputVariant::Filter => this
                    .h(tokens.height.small_control)
                    .px(tokens.spacing.sm)
                    .bg(c.slab)
                    .rounded(corner_radius)
                    .border_1()
                    .border_color(border_color)
                    .when_some(focus_ring.clone(), |el, ring| el.shadow(ring)),
                ZpInputVariant::Inline => this
                    .h(tokens.height.topbar)
                    .px(tokens.spacing.lg)
                    .bg(c.slab)
                    .border_b_1()
                    .border_color(border_color),
            })
            .when(self.disabled, |this| this.opacity(0.45));

        frame
            .when_some(self.prefix_icon, |this, icon| {
                this.child(Icon::new(icon).size(px_to_rems(13.0)).text_color(c.ink_3))
            })
            .child(div().flex_1().min_w_0().child(inner))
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
