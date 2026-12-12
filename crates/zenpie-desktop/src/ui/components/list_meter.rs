//! 列表对象行（`ListRow`）与 API Key 池计量竖条（`MeterSegments`）。

use std::fmt;
use std::rc::Rc;

use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, ClickEvent, ElementId, Hsla, InteractiveElement as _, IntoElement,
    ParentElement as _, Rems, RenderOnce, SharedString, StatefulInteractiveElement as _, Styled,
    TestSupportExt as _, Window, div, px, svg,
};

use super::motion::{ClickHandler, StatusTone};
use super::overflow_fade::OverflowTooltipText;
use crate::theme::{ZpTextStyled as _, zp_fonts, zp_tokens};
use crate::tokens::px_to_rems;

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
    pub(super) title_width: Option<Rems>,
    subtitle: Option<SharedString>,
    pub(super) subtitle_is_sans: bool,
    selected: bool,
    unused: bool,
    unused_tag: bool,
    leading: Option<AnyElement>,
    pub(super) leading_icon_path: Option<SharedString>,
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
            title_width: None,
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

    /// 设置标题与副标题列的固定宽度（默认 `220px`）。
    pub fn title_width(mut self, width: Rems) -> Self {
        self.title_width = Some(width);
        self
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
        let title_width = self.title_width.unwrap_or_else(|| px_to_rems(220.0));
        let subtitle_role = if self.subtitle_is_sans {
            tokens.typography.label
        } else {
            tokens.typography.mono
        };

        h_flex()
            .id(self.id)
            .group("row")
            .relative()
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
            .when(selected, |this| {
                this.child(
                    div()
                        .absolute()
                        .left_0()
                        .top_0()
                        .bottom_0()
                        .w(px(2.0))
                        .bg(c.ink),
                )
            })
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
                            .w(title_width)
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

        // 遵循 DESIGN.md 与虚拟列表零额外 keyed-state 原则：保持静态固定高度，不做高频悬停增高动画
        let ((w, rest_h), radius) = match self.size {
            MeterSize::Small => (tokens.layout.meter_small, tokens.radius.px),
            MeterSize::Large => (tokens.layout.meter_large, tokens.radius.xs),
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
            .child(
                h_flex()
                    .flex_shrink_0()
                    .h(rest_h)
                    .items_center()
                    .gap(tokens.layout.meter_gap)
                    .children(self.segments.into_iter().map(|state| {
                        let base = div().w(w).h(rest_h).rounded(radius).flex_shrink_0();
                        match state {
                            KeySegmentState::Active => base.bg(c.ink_2),
                            KeySegmentState::Standby => base.bg(c.ink_2).opacity(0.28),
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

impl fmt::Debug for MeterSegments {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MeterSegments")
            .field("id", &self.id)
            .field("segments", &self.segments)
            .field("size", &self.size)
            .finish()
    }
}

// ============================================================================
// 8. SettingRow
// ============================================================================

/// 40px 设置行（`DESIGN.md` Setting Row 节）。
///
/// 左侧 Body 标签，右侧依次为状态位与控件。控件即时生效，不配分区保存按钮；
/// 一次性操作按钮放在行尾，结果写进同一行的状态位（见 The Cursor Path Rule）。
#[derive(IntoElement)]
pub struct SettingRow {
    id: ElementId,
    label: SharedString,
    status: Option<(SharedString, StatusTone)>,
    status_color_override: Option<Hsla>,
    mono_status: bool,
    control: Option<AnyElement>,
}

impl SettingRow {
    /// 创建带稳定业务 `ElementId` 的设置行。
    pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            status: None,
            status_color_override: None,
            mono_status: false,
            control: None,
        }
    }

    /// 状态位是地址、路径、节点 ID 这类技术值时用等宽字体。
    pub fn mono(mut self) -> Self {
        self.mono_status = true;
        self
    }

    /// 设置状态位文字（只在异常时使用 `Warn` / `Err`）。
    pub fn status(mut self, text: impl Into<SharedString>, tone: StatusTone) -> Self {
        self.status = Some((text.into(), tone));
        self
    }

    /// 覆盖状态位前景色（用于 1.4s `live` 褪色等过渡色插值）。
    pub fn status_color(mut self, color: Hsla) -> Self {
        self.status_color_override = Some(color);
        self
    }

    /// 设置右侧控件（Switch、分段、步进或行尾按钮）。
    pub fn control(mut self, el: impl IntoElement) -> Self {
        self.control = Some(el.into_any_element());
        self
    }
}

impl RenderOnce for SettingRow {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        h_flex()
            .id(self.id.clone())
            .test_support()
            .w_full()
            .h(tokens.height.dense_row)
            .flex_shrink_0()
            .px(tokens.spacing.xl)
            .items_center()
            .gap(tokens.spacing.md)
            .child(
                div()
                    .flex_shrink_0()
                    .whitespace_nowrap()
                    .text_color(c.ink)
                    .zp_text(tokens.typography.body, &fonts)
                    .child(self.label),
            )
            // 状态位占据标签与控件之间的剩余宽度，放不下时截断，悬停显示全文。
            .child(div().flex_1().min_w_0().flex().justify_end().when_some(
                self.status,
                |this, (text, tone)| {
                    let color = self.status_color_override.unwrap_or(match tone {
                        StatusTone::Neutral => c.ink_3,
                        StatusTone::Live => c.live_fg,
                        StatusTone::Warn => c.warn_fg,
                        StatusTone::Err => c.err_fg,
                    });
                    let role = if self.mono_status {
                        tokens.typography.mono
                    } else {
                        tokens.typography.label
                    };
                    this.child(
                        OverflowTooltipText::new((self.id.clone(), "status"), text)
                            .role(role)
                            .color(color)
                            .tabular_nums(true),
                    )
                },
            ))
            .when_some(self.control, |this, el| {
                this.child(h_flex().flex_shrink_0().items_center().child(el))
            })
    }
}

impl fmt::Debug for SettingRow {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SettingRow")
            .field("id", &self.id)
            .field("label", &self.label)
            .finish()
    }
}

// ---------------------------------------------------------------------------
// 9. SectionLabel
// ---------------------------------------------------------------------------

/// 抽屉与设置面板的分区标签（`DESIGN.md` 设置面板：Label 字号、`ink-3`、上下各一条 `line`）。
///
/// 所有抽屉的分区都用它，不再用 Headline 大标题；右侧可放计数或一个 ghost 按钮。
#[derive(IntoElement)]
pub struct SectionLabel {
    text: SharedString,
    trailing: Option<AnyElement>,
}

impl SectionLabel {
    /// 创建分区标签。
    pub fn new(text: impl Into<SharedString>) -> Self {
        Self {
            text: text.into(),
            trailing: None,
        }
    }

    /// 右侧元素：计数或一个 ghost 按钮。
    pub fn trailing(mut self, el: impl IntoElement) -> Self {
        self.trailing = Some(el.into_any_element());
        self
    }
}

impl RenderOnce for SectionLabel {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        h_flex()
            .w_full()
            .h(tokens.height.group_header)
            .flex_shrink_0()
            .px(tokens.spacing.xl)
            .items_center()
            .justify_between()
            .gap(tokens.spacing.sm)
            .bg(c.bench)
            .border_t_1()
            .border_b_1()
            .border_color(c.line)
            .child(
                div()
                    .whitespace_nowrap()
                    .text_color(c.ink_3)
                    .zp_text(tokens.typography.label, &fonts)
                    .child(self.text),
            )
            .when_some(self.trailing, |this, el| {
                this.child(h_flex().flex_shrink_0().items_center().child(el))
            })
    }
}

impl fmt::Debug for SectionLabel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SectionLabel")
            .field("text", &self.text)
            .finish()
    }
}

// ---------------------------------------------------------------------------
// 10. DrawerSummary
// ---------------------------------------------------------------------------

/// 对象抽屉标题下的概要键值（`DESIGN.md` 对象抽屉：最多 4 组，Label 键名在上，值在下）。
///
/// 每组只放一个事实；技术值（版本、地址、ID）用 Mono。
#[derive(IntoElement, Default)]
pub struct DrawerSummary {
    items: Vec<(SharedString, SharedString, bool)>,
}

impl DrawerSummary {
    /// 创建空概要。
    pub fn new() -> Self {
        Self::default()
    }

    /// 追加一组普通文字键值。
    pub fn item(mut self, key: impl Into<SharedString>, value: impl Into<SharedString>) -> Self {
        self.items.push((key.into(), value.into(), false));
        self
    }

    /// 追加一组技术值（Mono、等宽数字）。
    pub fn mono_item(
        mut self,
        key: impl Into<SharedString>,
        value: impl Into<SharedString>,
    ) -> Self {
        self.items.push((key.into(), value.into(), true));
        self
    }
}

impl RenderOnce for DrawerSummary {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        h_flex()
            .w_full()
            .px(tokens.spacing.xl)
            .pt(tokens.spacing.md)
            .pb(tokens.spacing.lg)
            .gap(tokens.spacing.xxl)
            .children(self.items.into_iter().take(4).map(|(key, value, mono)| {
                v_flex()
                    .min_w_0()
                    .gap(tokens.spacing.xxs)
                    .child(
                        div()
                            .whitespace_nowrap()
                            .text_color(c.ink_3)
                            .zp_text(tokens.typography.label, &fonts)
                            .child(key),
                    )
                    .child(
                        div()
                            .whitespace_nowrap()
                            .text_color(c.ink)
                            .zp_text(
                                if mono {
                                    tokens.typography.mono
                                } else {
                                    tokens.typography.name
                                },
                                &fonts,
                            )
                            .zp_tabular_nums()
                            .child(value),
                    )
            }))
    }
}

impl fmt::Debug for DrawerSummary {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DrawerSummary")
            .field("items", &self.items.len())
            .finish()
    }
}
