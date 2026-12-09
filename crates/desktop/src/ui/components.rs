//! 共享 UI 渲染原语：主题色转换、排版、状态徽标、卡片、对齐表格与滚动容器。
//!
//! 所有页面共用同一套间距、字号、圆角、状态色与等宽字体解析逻辑，杜绝手写散落样式与对齐漂移。

use gpui_kit::component::{ActiveTheme, Icon, IconName};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

use crate::pages::Status;
use crate::tokens::{Palette, size, type_scale};

use super::state::DiffKind;

pub(super) fn c(v: u32) -> Hsla {
    rgb(v).into()
}

pub(super) fn weight(w: u16) -> FontWeight {
    FontWeight(f32::from(w))
}

pub(super) fn text(scale: (f32, u16, f32), color: u32, s: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(scale.0))
        .font_weight(weight(scale.1))
        .line_height(px(scale.2))
        .text_color(c(color))
        .child(s.into())
}

/// 跨平台等宽文字（读取 `gpui-component` 按操作系统解析的 `mono_font_family`，Windows 自动用 Consolas/Cascadia）。
pub(super) fn mono(color: u32, s: impl Into<SharedString>, cx: &App) -> Div {
    let family = cx.theme().mono_font_family.clone();
    text(type_scale::CODE, color, s).font_family(family)
}

pub(super) fn status_color(p: &Palette, s: Status) -> u32 {
    match s {
        Status::Ok => p.ok,
        Status::Warn => p.warn,
        Status::Error => p.error,
        Status::Idle => p.text_secondary,
    }
}

pub(super) fn dot(p: &Palette, s: Status) -> Div {
    div()
        .size(px(7.))
        .flex_none()
        .rounded_full()
        .bg(c(status_color(p, s)))
}

pub(super) fn hairline_h(p: &Palette) -> Div {
    div().h(px(1.)).w_full().flex_none().bg(c(p.hairline))
}

pub(super) fn hairline_v(p: &Palette) -> Div {
    div().w(px(1.)).h_full().flex_none().bg(c(p.hairline))
}

/// 精致的语义状态徽标（低饱和半透明底 + 细描边 + 状态点 + 清晰标签）。
pub(super) fn status_pill(p: &Palette, status: Status, label: impl Into<SharedString>) -> Div {
    let fg = status_color(p, status);
    let bg_alpha = if p.is_dark() { 0.14 } else { 0.10 };
    let border_alpha = if p.is_dark() { 0.28 } else { 0.22 };
    div()
        .flex_none()
        .px(px(8.))
        .py(px(2.))
        .rounded(px(999.))
        .bg(c(fg).opacity(bg_alpha))
        .border_1()
        .border_color(c(fg).opacity(border_alpha))
        .flex()
        .items_center()
        .gap(px(5.))
        .child(div().size(px(6.)).rounded_full().bg(c(fg)))
        .child(
            div()
                .text_size(px(12.))
                .font_weight(weight(500))
                .line_height(px(16.))
                .text_color(c(fg))
                .whitespace_nowrap()
                .child(label.into()),
        )
}

/// 素净等宽信息标签（版本号、主机、端点、快捷键提示）。
pub(super) fn mono_chip(p: &Palette, label: impl Into<SharedString>, cx: &App) -> Div {
    div()
        .flex_none()
        .px(px(6.))
        .py(px(1.))
        .rounded(px(4.))
        .bg(c(p.surface_subtle()))
        .border_1()
        .border_color(c(p.hairline))
        .child(mono(p.text_secondary, label, cx).whitespace_nowrap())
}

/// 素净中性文字胶囊（如计数、标签）。
pub(super) fn subtle_pill(p: &Palette, label: impl Into<SharedString>) -> Div {
    div()
        .flex_none()
        .px(px(7.))
        .py(px(1.))
        .rounded(px(999.))
        .bg(c(p.surface_subtle()))
        .border_1()
        .border_color(c(p.hairline))
        .child(
            div()
                .text_size(px(12.))
                .font_weight(weight(500))
                .line_height(px(16.))
                .text_color(c(p.text_secondary))
                .whitespace_nowrap()
                .child(label.into()),
        )
}

/// 统一抬升卡片容器。
pub(super) fn surface_card(p: &Palette) -> Div {
    div()
        .rounded(px(size::CARD_RADIUS + 2.))
        .bg(c(p.elevated))
        .border_1()
        .border_color(c(p.hairline))
        .flex()
        .flex_col()
}

/// 统一页面顶部标题栏：严格垂直居中对齐标题与右侧操作区，绝不在 H1 上内嵌不对称底部 padding。
pub(super) fn page_header_bar(
    p: &Palette,
    title: impl Into<SharedString>,
    subtitle: Option<SharedString>,
    right: Option<AnyElement>,
) -> Div {
    let mut left = div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(2.))
        .child(text(type_scale::H1, p.text_primary, title));
    if let Some(sub) = subtitle {
        left = left.child(text(type_scale::SUB, p.text_secondary, sub));
    }
    div()
        .w_full()
        .pb(px(4.))
        .flex()
        .items_center()
        .justify_between()
        .gap(px(16.))
        .child(left)
        .when_some(right, |d, r| {
            d.child(div().flex_none().flex().items_center().gap(px(8.)).child(r))
        })
}

/// 带图标的卡片分组标题行。
pub(super) fn section_heading(
    p: &Palette,
    icon: IconName,
    title: impl Into<SharedString>,
    right: Option<AnyElement>,
) -> Div {
    div()
        .w_full()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(12.))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(
                    Icon::new(icon)
                        .size(px(15.))
                        .text_color(c(p.text_secondary)),
                )
                .child(text(type_scale::GROUP, p.text_primary, title)),
        )
        .when_some(right, |d, r| d.child(div().flex_none().child(r)))
}

/// 统一垂直滚动容器：带 `min_h_0()` 防 Flex 溢出，并预留底部呼吸留白防止末行被裁切。
pub(super) fn scroll_column(id: impl Into<ElementId>) -> Stateful<Div> {
    div()
        .id(id)
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .pb(px(28.))
        .flex()
        .flex_col()
}

/// 精致空状态卡片（居中克制，不把主按钮拉宽成通栏色块）。
pub(super) fn empty_state_card(
    p: &Palette,
    icon: IconName,
    title: impl Into<SharedString>,
    description: impl Into<SharedString>,
    action: Option<AnyElement>,
) -> Div {
    surface_card(p)
        .p(px(28.))
        .items_center()
        .justify_center()
        .gap(px(10.))
        .child(
            div()
                .size(px(38.))
                .rounded(px(10.))
                .bg(c(p.surface_subtle()))
                .border_1()
                .border_color(c(p.hairline))
                .flex()
                .items_center()
                .justify_center()
                .child(
                    Icon::new(icon)
                        .size(px(18.))
                        .text_color(c(p.text_secondary)),
                ),
        )
        .child(text(type_scale::GROUP, p.text_primary, title))
        .child(text(type_scale::SUB, p.text_secondary, description))
        .when_some(action, |d, a| d.child(div().pt(px(4.)).child(a)))
}

/// 对齐表格列宽规格：固定像素列与弹性占比列明确分离，彻底根除表头与数据列错位。
#[derive(Debug, Clone, Copy)]
pub(super) enum ColWidth {
    /// 固定像素宽度（不伸缩、不挤压）。
    Fixed(f32),
    /// 剩余空间弹性列（`flex_1 + min_w_0 + flex_basis(0)`，严格与表头同宽）。
    Flex,
}

#[derive(Debug, Clone)]
pub(super) struct ColSpec {
    pub(super) title: &'static str,
    pub(super) width: ColWidth,
    pub(super) mono: bool,
}

impl ColSpec {
    pub(super) const fn fixed(title: &'static str, width: f32) -> Self {
        Self {
            title,
            width: ColWidth::Fixed(width),
            mono: false,
        }
    }

    pub(super) const fn fixed_mono(title: &'static str, width: f32) -> Self {
        Self {
            title,
            width: ColWidth::Fixed(width),
            mono: true,
        }
    }

    pub(super) const fn flex(title: &'static str) -> Self {
        Self {
            title,
            width: ColWidth::Flex,
            mono: false,
        }
    }
}

fn table_cell_box(width: ColWidth) -> Div {
    match width {
        ColWidth::Fixed(w) => div().w(px(w)).flex_none().overflow_hidden(),
        ColWidth::Flex => div().flex_1().min_w_0().overflow_hidden(),
    }
}

/// 精准对齐的数据表：表头与数据行使用完全一致的列宽盒模型，超长单行优雅省略。
pub(super) fn aligned_table(p: &Palette, cols: &[ColSpec], rows: &[Vec<String>], cx: &App) -> Div {
    let header = div()
        .h(px(34.))
        .px(px(14.))
        .bg(c(p.surface_subtle()))
        .border_b_1()
        .border_color(c(p.hairline))
        .flex()
        .items_center()
        .gap(px(12.))
        .children(cols.iter().map(|col| {
            table_cell_box(col.width).child(
                div()
                    .text_size(px(12.))
                    .font_weight(weight(600))
                    .line_height(px(16.))
                    .text_color(c(p.text_secondary))
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .child(col.title),
            )
        }));

    let mut body = surface_card(p).overflow_hidden().child(header);
    for (idx, row) in rows.iter().enumerate() {
        let row_div = div()
            .min_h(px(size::TABLE_ROW_H - 2.))
            .px(px(14.))
            .py(px(7.))
            .when(idx > 0, |d| d.border_t_1().border_color(c(p.hairline)))
            .hover(|d| d.bg(c(p.hover).opacity(0.45)))
            .flex()
            .items_center()
            .gap(px(12.))
            .children(cols.iter().enumerate().map(|(ci, col)| {
                let val = row.get(ci).cloned().unwrap_or_default();
                let cell = table_cell_box(col.width);
                if col.title == "级别" {
                    let st = match val.as_str() {
                        "ERROR" => Status::Error,
                        "WARN" => Status::Warn,
                        "INFO" => Status::Ok,
                        _ => Status::Idle,
                    };
                    cell.child(status_pill(p, st, val))
                } else if col.title == "状态" {
                    let code = val.parse::<u16>().unwrap_or(0);
                    let st = if (200..300).contains(&code) {
                        Status::Ok
                    } else if (400..500).contains(&code) {
                        Status::Warn
                    } else if code >= 500 {
                        Status::Error
                    } else {
                        Status::Idle
                    };
                    cell.child(status_pill(p, st, val))
                } else if col.mono {
                    cell.child(
                        mono(p.text_primary, val, cx)
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .text_ellipsis(),
                    )
                } else {
                    cell.child(
                        text(type_scale::SUB, p.text_primary, val)
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .text_ellipsis(),
                    )
                }
            }));
        body = body.child(row_div);
    }
    body
}

/// 带柔和语义底色的逐行 Diff 渲染行。
pub(super) fn diff_line_row(p: &Palette, kind: DiffKind, line: &str, cx: &App) -> Div {
    let (fg, bg, prefix) = match kind {
        DiffKind::Context => (p.text_secondary, None, "  "),
        DiffKind::Removed => (
            p.error,
            Some(c(p.error).opacity(if p.is_dark() { 0.14 } else { 0.08 })),
            "- ",
        ),
        DiffKind::Added => (
            p.ok,
            Some(c(p.ok).opacity(if p.is_dark() { 0.14 } else { 0.08 })),
            "+ ",
        ),
    };
    div()
        .w_full()
        .px(px(8.))
        .py(px(1.))
        .rounded(px(3.))
        .when_some(bg, |d, color| d.bg(color))
        .child(mono(fg, format!("{prefix}{line}"), cx))
}
