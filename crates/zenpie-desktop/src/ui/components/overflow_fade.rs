//! 溢出感知提示文本（`OverflowTooltipText`）与非交互式滚动边缘渐隐遮罩（`ScrollEdgeFade`）。

use std::cell::RefCell;
use std::fmt;
use std::rc::Rc;

use gpui_kit::base::{ElementExt as _, StyledExt as _, Transition, transition};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, Axis, ElementId, Font, FontFeatures, FontStyle, Hsla, InteractiveElement as _,
    IntoElement, ParentElement as _, Pixels, RenderOnce, ScrollHandle, SharedString,
    StatefulInteractiveElement as _, StyleRefinement, Styled, TextRun, Window, div,
    linear_color_stop, linear_gradient, px,
};

use super::motion::{zp_tooltip_delay, zp_tooltip_mark_left, zp_tooltip_mark_shown};
use crate::theme::{ZpTextStyled as _, tabular_nums_features, zp_fonts, zp_tokens};
use crate::tokens::TypeRole;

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
