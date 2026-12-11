//! 浮层与容器组件：右侧详情抽屉（`DetailDrawer`）、提示条（`Toast`）与命令面板（`CommandPalette`）。

use std::cell::Cell;
use std::fmt;
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::base::{ElementExt as _, Presence, Transition, transition};
use gpui_kit::component::input::InputState;
use gpui_kit::component::scroll::{ScrollableElement as _, Scrollbar};
use gpui_kit::component::{IconName, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, ClickEvent, ElementId, Entity, InteractiveElement as _, IntoElement,
    MouseButton, ParentElement as _, RenderOnce, ScrollHandle, SharedString,
    StatefulInteractiveElement as _, Styled, TestSupportExt as _, Window, div, linear_color_stop,
    linear_gradient, point, px, svg,
};

use super::button_input::{ZpButton, ZpInput};
use super::motion::{
    ClickHandler, SelectHandler, StatusTone, concentric_inner_radius, crisp_exit_easing,
    opacity_leads_motion, responsive_drawer_width, scale_shadows,
};
use super::overflow_fade::{OverflowTooltipText, ScrollEdgeFade, scroll_edge_fade_visibility};
use crate::theme::{ZpTextStyled as _, zp_fonts, zp_tokens};
use crate::tokens::px_to_rems;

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
    pub(super) icon_path: Option<SharedString>,
    pub(super) content_key: Option<SharedString>,
    instant_swap: bool,
    pub(super) closing: bool,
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

        let (_, has_more_below) = scroll_edge_fade_visibility(
            body_scroll_handle.offset().y,
            body_scroll_handle.max_offset().y,
        );
        let bottom_cue_opacity = transition(
            (drawer_id.clone(), "body-bottom-cue"),
            if has_more_below { 1.0_f32 } else { 0.0_f32 },
            Transition::new(m.hover).easing(m.gpui_ease_out()),
            window,
            cx,
        );
        let bottom_cue_tint = c
            .ink
            .opacity(if tokens.mode.is_dark() { 0.14 } else { 0.05 });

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
                            .fade_size(px(28.0))
                            .from_scroll_handle(&body_scroll_handle),
                    )
                    .when(bottom_cue_opacity > 0.005, |this| {
                        this.child(
                            div()
                                .absolute()
                                .left_0()
                                .right_0()
                                .bottom_0()
                                .h(px(28.0))
                                .opacity(bottom_cue_opacity)
                                .bg(linear_gradient(
                                    180.0,
                                    linear_color_stop(bottom_cue_tint.opacity(0.0), 0.0),
                                    linear_color_stop(bottom_cue_tint, 1.0),
                                )),
                        )
                    })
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
    pub(super) closing: bool,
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

impl fmt::Debug for CommandPalette {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CommandPalette")
            .field("id", &self.id)
            .field("items", &self.items)
            .field("selected_index", &self.selected_index)
            .finish()
    }
}
