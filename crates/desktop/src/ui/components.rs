//! ZenPie 基础 UI 组件库（严格对齐 `DESIGN.md` Components 节）。
//!
//! 硬约束：
//! - 不出现裸 hex/rgb 字面量，所有色值与尺寸均从 `crate::theme::zp_tokens(cx)` 读取；
//! - 按钮保持原生桌面默认箭头光标，不使用手型光标；
//! - 列表与循环元素必须使用业务域稳定 `ElementId`；
//! - 严禁 `unsafe` 与 `.unwrap()`。

use std::fmt;
use std::rc::Rc;

use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Icon, IconName, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, ClickEvent, ElementId, Entity, Focusable as _, InteractiveElement as _,
    IntoElement, MouseButton, ParentElement as _, RenderOnce, SharedString,
    StatefulInteractiveElement as _, Styled, Window, div, px,
};

use crate::theme::{ZpTextStyled as _, zp_fonts, zp_tokens};
use crate::tokens::px_to_rems;

type ClickHandler = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>;
type SelectHandler = Rc<dyn Fn(&SharedString, &mut Window, &mut App)>;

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
    variant: ZpButtonVariant,
    size: ZpButtonSize,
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
            variant: ZpButtonVariant::Default,
            size: ZpButtonSize::Normal,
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

    /// 设置前置或独立图标。
    pub fn icon(mut self, icon: IconName) -> Self {
        self.icon = Some(icon);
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

    /// 设置禁用态。
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// 危险按钮第二次点击确认待命态（加粗 `err` 描边提示即将执行不可逆操作）。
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
            .use_keyed_state(self.id.clone(), cx, |_, cx| {
                cx.focus_handle().tab_stop(true)
            })
            .read(cx)
            .clone();
        let is_focused = focus_handle.is_focused(window);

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
                    c.err_soft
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

        let mut el = h_flex()
            .id(self.id)
            .flex_shrink_0()
            .items_center()
            .justify_center()
            .gap(tokens.spacing.xs)
            .rounded(tokens.radius.md)
            .bg(bg)
            .text_color(fg)
            .zp_text(tokens.typography.control, &fonts)
            .whitespace_nowrap()
            .when_some(border_color, |this, bc| this.border_1().border_color(bc))
            .map(|this| match self.size {
                ZpButtonSize::Normal => this.h(tokens.height.control).px(tokens.spacing.md),
                ZpButtonSize::Small => this.h(tokens.height.small_control).px(tokens.spacing.sm),
                ZpButtonSize::Icon => this.size(tokens.height.control),
            })
            .when(!disabled, |this| {
                this.track_focus(&focus_handle)
                    .hover(move |s| s.bg(hover_bg).text_color(hover_fg))
                    .active(move |s| s.bg(active_bg))
            })
            .when(is_focused && !disabled, |this| {
                this.border(tokens.layout.focus_stroke_width)
                    .border_color(c.ink)
            })
            .when(disabled, |this| {
                this.opacity(match self.variant {
                    ZpButtonVariant::Primary => 0.30,
                    _ => 0.45,
                })
            })
            .on_mouse_down(MouseButton::Left, |_, window, _| {
                // 防止标题栏内点击按钮触发窗口拖动
                window.prevent_default();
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
            });

        if let Some(icon) = self.icon {
            el = el.child(Icon::new(icon).size(icon_size).text_color(fg));
        }
        if let Some(label) = self.label {
            el = el.child(label);
        }
        el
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

impl RenderOnce for SegmentedUnderline {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let on_select = self.on_select;
        let group_id = self.id.clone();

        h_flex()
            .id(self.id)
            .items_center()
            .gap(tokens.spacing.lg)
            .children(self.items.into_iter().map(move |item| {
                let active = item.id == self.active_id;
                let item_id = item.id.clone();
                let handler = on_select.clone();
                let dot_color = match item.status_dot {
                    Some(StatusTone::Warn) => Some(c.warn),
                    Some(StatusTone::Err) => Some(c.err),
                    Some(StatusTone::Live) => Some(c.live),
                    Some(StatusTone::Neutral) | None => None,
                };
                let text_color = if active { c.ink } else { c.ink_3 };
                let hover_color = if active { c.ink } else { c.ink_2 };

                div()
                    .id((group_id.clone(), item.id.clone()))
                    .relative()
                    .h(tokens.height.control)
                    .flex()
                    .items_center()
                    .gap(tokens.spacing.xs)
                    .text_color(text_color)
                    .zp_text(tokens.typography.control, &fonts)
                    .hover(move |s| s.text_color(hover_color))
                    .when_some(handler, |this, cb| {
                        this.on_click(move |_, window, cx| cb(&item_id, window, cx))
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
                    .when(active, |this| {
                        this.child(
                            div()
                                .absolute()
                                .left_0()
                                .right_0()
                                .bottom_0()
                                .h(tokens.layout.underline_height)
                                .bg(c.ink),
                        )
                    })
            }))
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
/// 左侧为每页唯一的一处 24px Geist Pixel Square 主读数 + 最多两组键值；右侧为页级全局控制。
#[derive(IntoElement)]
pub struct PageHead {
    readout: SharedString,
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
            readout_unit: None,
            readout_tone: StatusTone::Neutral,
            kvs: Vec::new(),
            controls: Vec::new(),
        }
    }

    /// 为主读数附加单位标签（11px `ink-3`）。
    pub fn readout_unit(mut self, unit: impl Into<SharedString>) -> Self {
        self.readout_unit = Some(unit.into());
        self
    }

    /// 设置主读数状态色调（例如 `Live` / `Warn`）。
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
/// - 默认：`bench` 底、名称 `ink-2`、悬停 `hover` + `ink`；
/// - 选中：`slab` 底、上下各一条 `line` 发丝线、名称 `ink`；
/// - 未使用：名称降至 `ink-3` 并可显示中性“未使用”标注；
/// - 遵循 `The Drawer Zone Rule`：横向比较信息放名称右侧（`middle`），行尾（`trailing`）仅放次要信息。
#[derive(IntoElement)]
pub struct ListRow {
    id: ElementId,
    title: SharedString,
    subtitle: Option<SharedString>,
    selected: bool,
    unused: bool,
    unused_tag: bool,
    leading: Option<AnyElement>,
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
            selected: false,
            unused: false,
            unused_tag: false,
            leading: None,
            middle: None,
            trailing: None,
            on_click: None,
        }
    }

    /// 设置次要标识行（如模型 ID / 协议路径，使用 `mono` 字体）。
    pub fn subtitle(mut self, subtitle: impl Into<SharedString>) -> Self {
        self.subtitle = Some(subtitle.into());
        self
    }

    /// 设置选中态（`slab` 底 + 上下 `line` 发丝线）。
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

    /// 设置行首插槽（如状态点或 Agent 图标）。
    pub fn leading(mut self, el: impl IntoElement) -> Self {
        self.leading = Some(el.into_any_element());
        self
    }

    /// 设置名称列右侧的横向比较区（不受右侧 468px 抽屉遮挡）。
    pub fn middle(mut self, el: impl IntoElement) -> Self {
        self.middle = Some(el.into_any_element());
        self
    }

    /// 设置行尾次要信息/操作区。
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
        let selected = self.selected;

        h_flex()
            .id(self.id)
            .w_full()
            .h(tokens.height.list_row)
            .flex_shrink_0()
            .px(tokens.spacing.xl)
            .bg(bg)
            .items_center()
            .justify_between()
            .gap(tokens.spacing.lg)
            .when(selected, |this| {
                this.border_t_1().border_b_1().border_color(c.line)
            })
            .when(!selected, |this| {
                this.border_b_1()
                    .border_color(c.line.opacity(0.6))
                    .hover(move |s| s.bg(c.hover).text_color(c.ink))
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
                                            .min_w_0()
                                            .truncate()
                                            .text_color(title_color)
                                            .zp_text(tokens.typography.name, &fonts)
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
                                this.child(
                                    div()
                                        .truncate()
                                        .text_color(c.ink_3)
                                        .zp_text(tokens.typography.mono, &fonts)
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
/// 实材质 `slab` 底 + 左侧 `line-strong` 发丝线 + 抽屉阴影，**不加遮罩**，左侧列表保持可点击。
#[derive(IntoElement)]
pub struct DetailDrawer {
    id: ElementId,
    title: SharedString,
    subtitle: Option<SharedString>,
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
            body: Vec::new(),
            footer: None,
            on_close: None,
        }
    }

    /// 设置副标题（技术标识，使用 `mono` 字体）。
    pub fn subtitle(mut self, subtitle: impl Into<SharedString>) -> Self {
        self.subtitle = Some(subtitle.into());
        self
    }

    /// 添加抽屉内容分区。
    pub fn child(mut self, el: impl IntoElement) -> Self {
        self.body.push(el.into_any_element());
        self
    }

    /// 设置底部固定操作栏（遵循 `The Fixed Position Rule`）。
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
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);

        let close_btn = ZpButton::new((self.id.clone(), "close"))
            .icon_only()
            .icon(IconName::Close)
            .tooltip("关闭抽屉 (Esc)")
            .when_some(self.on_close, |btn, cb| {
                btn.on_click(move |ev, window, cx| cb(ev, window, cx))
            });

        v_flex()
            .id(self.id.clone())
            .w(tokens.layout.drawer_width)
            .h_full()
            .flex_shrink_0()
            .bg(c.slab)
            .border_l_1()
            .border_color(c.line_strong)
            .shadow(tokens.shadow.drawer_shadows())
            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                // 避免点击抽屉内部冒泡到列表空白处误关抽屉
                cx.stop_propagation();
            })
            // 固定 56px 标题栏
            .child(
                h_flex()
                    .w_full()
                    .h(tokens.height.list_row)
                    .flex_shrink_0()
                    .px(tokens.spacing.xl)
                    .border_b_1()
                    .border_color(c.line)
                    .items_center()
                    .justify_between()
                    .gap(tokens.spacing.md)
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap(tokens.spacing.xxs)
                            .child(
                                div()
                                    .truncate()
                                    .text_color(c.ink)
                                    .zp_text(tokens.typography.title, &fonts)
                                    .child(self.title),
                            )
                            .when_some(self.subtitle, |this, sub| {
                                this.child(
                                    div()
                                        .truncate()
                                        .text_color(c.ink_3)
                                        .zp_text(tokens.typography.mono, &fonts)
                                        .child(sub),
                                )
                            }),
                    )
                    .child(close_btn),
            )
            // 可滚动内容区（padding 16px 24px）
            .child(
                v_flex()
                    .id((self.id, "body"))
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scrollbar()
                    .py(tokens.spacing.lg)
                    .px(tokens.spacing.xl)
                    .gap(tokens.spacing.lg)
                    .children(self.body),
            )
            // 可选固定底栏
            .when_some(self.footer, |this, footer| {
                this.child(
                    h_flex()
                        .w_full()
                        .flex_shrink_0()
                        .py(tokens.spacing.md)
                        .px(tokens.spacing.xl)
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
// 8. CheckboxGridCell
// ============================================================================

/// 工作台工具勾选框网格单元（`DESIGN.md` Checkbox Grid 节：高 48px，12px 4px 圆角勾选框）。
#[derive(IntoElement)]
pub struct CheckboxGridCell {
    id: ElementId,
    label: SharedString,
    checked: bool,
    pending_sync: bool,
    unsupported_reason: Option<SharedString>,
    icon: Option<IconName>,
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
            on_toggle: None,
        }
    }

    /// 标记为待写入（右上角出现 `warn` 方点与文字线索）。
    pub fn pending_sync(mut self, pending: bool) -> Self {
        self.pending_sync = pending;
        self
    }

    /// 标记不支持原因（绝不静默禁用）。
    pub fn unsupported_reason(mut self, reason: impl Into<SharedString>) -> Self {
        self.unsupported_reason = Some(reason.into());
        self
    }

    /// 设置工具图标。
    pub fn icon(mut self, icon: IconName) -> Self {
        self.icon = Some(icon);
        self
    }

    /// 注册切换回调。
    pub fn on_toggle(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_toggle = Some(Rc::new(handler));
        self
    }
}

impl RenderOnce for CheckboxGridCell {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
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
        let label_color = if unsupported {
            c.ink_4
        } else if self.checked {
            c.ink
        } else {
            c.ink_3
        };

        let checkbox = div()
            .size(tokens.layout.checkbox_size)
            .flex_shrink_0()
            .rounded(tokens.radius.sm)
            .flex()
            .items_center()
            .justify_center()
            .map(|this| {
                if unsupported {
                    this.border_1().border_color(c.line)
                } else if self.checked {
                    this.bg(c.ink).child(
                        Icon::new(IconName::Check)
                            .size(px_to_rems(9.0))
                            .text_color(c.ink_inv),
                    )
                } else {
                    this.border_1().border_color(c.line_strong)
                }
            });

        h_flex()
            .id(self.id)
            .w_full()
            .h(tokens.height.grid_cell)
            .px(tokens.spacing.xl)
            .bg(bg)
            .border_b_1()
            .border_color(c.line)
            .items_center()
            .justify_between()
            .gap(tokens.spacing.sm)
            .when(!unsupported, |this| {
                this.hover(move |s| s.bg(hover_bg))
                    .active(move |s| s.bg(pressed_bg))
                    .when_some(self.on_toggle, |this, cb| {
                        this.on_click(move |ev, window, cx| cb(ev, window, cx))
                    })
            })
            .when_some(self.unsupported_reason.clone(), |this, reason| {
                this.tooltip(move |window, cx| Tooltip::new(reason.clone()).build(window, cx))
            })
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .items_center()
                    .gap(tokens.spacing.sm)
                    .child(checkbox)
                    .when_some(self.icon, |this, icon| {
                        this.child(
                            Icon::new(icon)
                                .size(px_to_rems(14.0))
                                .text_color(label_color),
                        )
                    })
                    .child(
                        div()
                            .truncate()
                            .text_color(label_color)
                            .zp_text(tokens.typography.name, &fonts)
                            .child(self.label),
                    ),
            )
            .when(self.pending_sync && !unsupported, |this| {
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
            .when_some(self.unsupported_reason, |this, reason| {
                this.child(
                    div()
                        .flex_shrink_0()
                        .text_color(c.ink_4)
                        .zp_text(tokens.typography.label, &fonts)
                        .child(reason),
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
    /// 未分配：淡色。
    Unassigned,
    /// 已修改为待写入：实色 + 右上角 `warn` 方点。
    PendingWrite,
    /// 已修改为待移除：淡色 + 右上角 `warn` 方点。
    PendingRemove,
    /// 不支持该能力：显示短横线 `—`，悬停说明原因。
    Unsupported(SharedString),
}

/// Agent 条单个芯片数据。
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct AgentChip {
    /// Agent 稳定业务标识（如 `"claude-code"`）。
    pub id: SharedString,
    /// 1–2 字符缩写或代号（如 `"CC"`）。
    pub short_label: SharedString,
    /// 完整名称（用于悬停提示）。
    pub full_name: SharedString,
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
            state,
        }
    }
}

/// 能力页 Agent 分配条（`DESIGN.md` Agent Strip 节：22px 见方、4px 圆角、右上角 `warn` 方点、不支持显示短横线）。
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

    /// 注册单格切换回调（不支持项不触发）。
    pub fn on_toggle(
        mut self,
        handler: impl Fn(&SharedString, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_toggle = Some(Rc::new(handler));
        self
    }
}

impl RenderOnce for AgentStrip {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let strip_id = self.id.clone();
        let on_toggle = self.on_toggle;

        h_flex()
            .id(self.id)
            .items_center()
            .gap(tokens.spacing.xs)
            .children(self.agents.into_iter().map(move |chip| {
                let chip_id = chip.id.clone();
                let handler = on_toggle.clone();
                let (bg, fg, border_color, has_warn_dot, unsupported_tip, label_text) =
                    match &chip.state {
                        AgentChipState::Assigned => (
                            c.slab,
                            c.ink,
                            c.line_strong,
                            false,
                            None,
                            chip.short_label.clone(),
                        ),
                        AgentChipState::Unassigned => (
                            c.bench,
                            c.ink_4,
                            c.line,
                            false,
                            None,
                            chip.short_label.clone(),
                        ),
                        AgentChipState::PendingWrite => (
                            c.slab,
                            c.ink,
                            c.warn_line,
                            true,
                            None,
                            chip.short_label.clone(),
                        ),
                        AgentChipState::PendingRemove => (
                            c.bench,
                            c.ink_3,
                            c.warn_line,
                            true,
                            None,
                            chip.short_label.clone(),
                        ),
                        AgentChipState::Unsupported(reason) => (
                            c.bench,
                            c.ink_4,
                            c.line.opacity(0.6),
                            false,
                            Some(SharedString::from(format!(
                                "{}：{}",
                                chip.full_name, reason
                            ))),
                            SharedString::from("—"),
                        ),
                    };

                let is_unsupported = unsupported_tip.is_some();
                let tip: SharedString = unsupported_tip.unwrap_or_else(|| match &chip.state {
                    AgentChipState::Assigned => {
                        SharedString::from(format!("{} · 已写入", chip.full_name))
                    }
                    AgentChipState::Unassigned => {
                        SharedString::from(format!("{} · 未分配", chip.full_name))
                    }
                    AgentChipState::PendingWrite => {
                        SharedString::from(format!("{} · 待写入", chip.full_name))
                    }
                    AgentChipState::PendingRemove => {
                        SharedString::from(format!("{} · 待移除", chip.full_name))
                    }
                    AgentChipState::Unsupported(r) => {
                        SharedString::from(format!("{}：{r}", chip.full_name))
                    }
                });

                div()
                    .id((strip_id.clone(), chip.id))
                    .relative()
                    .size(tokens.layout.agent_square_size)
                    .rounded(tokens.radius.sm)
                    .bg(bg)
                    .border_1()
                    .border_color(border_color)
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_color(fg)
                    .zp_text(tokens.typography.label, &fonts)
                    .when(!is_unsupported, |this| {
                        let chip_hover_bg = c.hover_on(bg);
                        this.hover(move |s| s.bg(chip_hover_bg).border_color(c.line_strong))
                            .when_some(handler, |this, cb| {
                                this.on_click(move |_, window, cx| cb(&chip_id, window, cx))
                            })
                    })
                    .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                    .child(label_text)
                    .when(has_warn_dot, |this| {
                        // 右上角外锚 warn 方点（Square Pixel Rule，避免遮挡两位缩写字母）
                        this.child(
                            div()
                                .absolute()
                                .top(px(-1.0))
                                .right(px(-1.0))
                                .size(px(4.0))
                                .bg(c.warn),
                        )
                    })
            }))
    }
}

// ============================================================================
// 10. VernierScaleView
// ============================================================================

/// 游标刻度尺尖端指针色调。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum VernierTone {
    /// 配额常规态：尖端用 `ink`（若 `value < 0.45` 可自动用 `Warn`）。
    #[default]
    Quota,
    /// 天体仪 TPS 运行态：尖端用 `live`。
    Live,
    /// 强制警示态：尖端用 `warn`。
    Warn,
}

/// 游标刻度尺视图（`DESIGN.md` Vernier Scale 节）。
///
/// 刻度宽 `1.5px`、间距 `2.5px`、方角（`0px` 圆角）、普通刻度 `4px`、主刻度 `7px`、尖端指针 `8px`。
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
    /// 创建游标刻度尺（默认 21 格刻度，每 5 格一个主刻度）。
    pub fn new(id: impl Into<ElementId>, value: f32) -> Self {
        Self {
            id: id.into(),
            value: value.clamp(0.0, 1.0),
            tick_count: 21,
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

        h_flex()
            .id(self.id.clone())
            .items_center()
            .gap(tokens.spacing.sm)
            .child(
                h_flex()
                    .items_end()
                    .h(tip_h)
                    .gap(tick_gap)
                    .children((0..self.tick_count).map(|ix| {
                        let is_tip = ix == tip_ix;
                        let is_major = ix % self.major_every == 0;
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
                            c.line_strong
                        };

                        div().w(tick_w).h(h).bg(color)
                    })),
            )
            .when_some(self.readout_text, |this, text| {
                let text_color = if matches!(self.tone, VernierTone::Warn)
                    || (matches!(self.tone, VernierTone::Quota) && self.value < 0.45)
                {
                    c.warn
                } else if matches!(self.tone, VernierTone::Live) {
                    c.live
                } else {
                    c.ink_2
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
#[derive(IntoElement)]
pub struct Toast {
    id: ElementId,
    message: SharedString,
    tone: StatusTone,
}

impl Toast {
    /// 创建提示条。
    pub fn new(id: impl Into<ElementId>, message: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            message: message.into(),
            tone: StatusTone::Neutral,
        }
    }

    /// 设置状态提示点色调。
    pub fn tone(mut self, tone: StatusTone) -> Self {
        self.tone = tone;
        self
    }
}

impl RenderOnce for Toast {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);

        let dot_color = match self.tone {
            StatusTone::Neutral => None,
            StatusTone::Live => Some(c.live),
            StatusTone::Warn => Some(c.warn),
            StatusTone::Err => Some(c.err),
        };

        h_flex()
            .id(self.id)
            .h(tokens.height.control)
            .px(tokens.spacing.md)
            .rounded(tokens.radius.md)
            .bg(c.ink)
            .text_color(c.ink_inv)
            .zp_text(tokens.typography.control, &fonts)
            .shadow(tokens.shadow.overlay_shadows())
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
