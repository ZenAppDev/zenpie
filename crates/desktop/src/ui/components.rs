//! Shared Google Material 3 UI primitives: color helpers, `rems`-scaled typography,
//! `tabular-nums` metrics, tonal surface sections, aligned tables, and privacy masking.
//!
//! Typography uses `rems(px / 16.0)` so `window.set_rem_size(px(16.0 * text_scale))` scales
//! every page cleanly across `0.90..=1.25` without requiring per-call-site plumbing.

use std::sync::{Arc, LazyLock};
use std::time::Duration;

use gpui_kit::component::{ActiveTheme, Icon, IconName};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

use crate::pages::Status;
use crate::tokens::{Palette, size, type_scale};

use super::state::DiffKind;

static TABULAR_NUMS: LazyLock<FontFeatures> =
    LazyLock::new(|| FontFeatures(Arc::new(vec![("tnum".to_string(), 1)])));

pub(super) fn c(v: u32) -> Hsla {
    rgb(v).into()
}

pub(super) fn weight(w: u16) -> FontWeight {
    FontWeight(f32::from(w))
}

/// Convert a base `16px`-anchored design size into `rems` so `window.set_rem_size` scales smoothly.
#[inline]
pub(super) fn scaled_rem(px_at_1x: f32) -> Rems {
    rems(px_at_1x / 16.0)
}

/// Primary text builder using `rems` for smooth `text_scale` zoom and automatic `tnum` on metrics.
pub(super) fn text(scale: (f32, u16, f32), color: u32, s: impl Into<SharedString>) -> Div {
    let d = div()
        .text_size(scaled_rem(scale.0))
        .font_weight(weight(scale.1))
        .line_height(scaled_rem(scale.2))
        .text_color(c(color));
    if (scale.0 - type_scale::METRIC.0).abs() < f32::EPSILON {
        d.font_features(TABULAR_NUMS.clone()).child(s.into())
    } else {
        d.child(s.into())
    }
}

/// Explicit tabular-numerals metric display (`tabular-nums` on the UI sans family).
#[allow(dead_code)]
pub(super) fn metric_text(color: u32, s: impl Into<SharedString>) -> Div {
    text(type_scale::METRIC, color, s).font_features(TABULAR_NUMS.clone())
}

/// Monospace text strictly for IDs, keys, endpoints, paths, and logs.
pub(super) fn mono(color: u32, s: impl Into<SharedString>, cx: &App) -> Div {
    let family = cx.theme().mono_font_family.clone();
    text(type_scale::CODE, color, s).font_family(family)
}

/// Privacy mask helper when `hide_accounts` is active in the TopBar eye toggle.
#[allow(dead_code)]
pub(super) fn mask_account(value: &str, hidden: bool) -> String {
    if !hidden {
        return value.to_string();
    }
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if let Some((local, domain)) = trimmed.split_once('@') {
        let head: String = local.chars().take(2).collect();
        return format!("{head}•••@{domain}");
    }
    let chars: Vec<char> = trimmed.chars().collect();
    if chars.len() <= 4 {
        return "••••".into();
    }
    let head: String = chars.iter().take(2).collect();
    let tail: String = chars[chars.len() - 2..].iter().collect();
    format!("{head}••••{tail}")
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

#[allow(dead_code)]
pub(super) fn hairline_v(p: &Palette) -> Div {
    div().w(px(1.)).h_full().flex_none().bg(c(p.hairline))
}

/// 1px tonal section divider with vertical breathing room (Material 3 framing).
#[allow(dead_code)]
pub(super) fn section_divider(p: &Palette) -> Div {
    div().w_full().py(px(4.)).child(hairline_h(p))
}

/// Subtle tonal section container (`surface_container`) for grouping related content without
/// nested card-in-card borders.
pub(super) fn tonal_section(p: &Palette) -> Div {
    let alpha = if p.is_translucent() { 0.72 } else { 1.0 };
    div()
        .rounded(px(12.))
        .bg(c(p.surface_container).opacity(alpha))
        .flex()
        .flex_col()
}

/// Semantic status indicator pill (reserved for genuine runtime status cells).
pub(super) fn status_pill(p: &Palette, status: Status, label: impl Into<SharedString>) -> Div {
    let fg = status_color(p, status);
    let bg_alpha = if p.is_dark() { 0.16 } else { 0.10 };
    div()
        .flex_none()
        .px(px(9.))
        .py(px(2.))
        .rounded_full()
        .bg(c(fg).opacity(bg_alpha))
        .flex()
        .items_center()
        .gap(px(5.))
        .child(div().size(px(6.)).rounded_full().bg(c(fg)))
        .child(
            div()
                .text_size(scaled_rem(12.))
                .font_weight(weight(500))
                .line_height(scaled_rem(16.))
                .text_color(c(fg))
                .whitespace_nowrap()
                .child(label.into()),
        )
}

/// Clean monospace inline token (version, host, endpoint, shortcut hint).
pub(super) fn mono_chip(p: &Palette, label: impl Into<SharedString>, cx: &App) -> Div {
    let bg_alpha = if p.is_translucent() { 0.78 } else { 1.0 };
    div()
        .flex_none()
        .px(px(6.))
        .py(px(1.))
        .rounded(px(5.))
        .bg(c(p.surface_container_high).opacity(bg_alpha))
        .child(mono(p.text_secondary, label, cx).whitespace_nowrap())
}

/// Subtle neutral capsule for compact counts and status metadata.
pub(super) fn subtle_pill(p: &Palette, label: impl Into<SharedString>) -> Div {
    let bg_alpha = if p.is_translucent() { 0.78 } else { 1.0 };
    div()
        .flex_none()
        .px(px(8.))
        .py(px(1.))
        .rounded_full()
        .bg(c(p.surface_container_high).opacity(bg_alpha))
        .child(
            div()
                .text_size(scaled_rem(12.))
                .font_weight(weight(500))
                .line_height(scaled_rem(16.))
                .text_color(c(p.text_secondary))
                .whitespace_nowrap()
                .child(label.into()),
        )
}

/// Material 3 tonal surface container (replaces heavy bordered card boxes with calm surface tint).
pub(super) fn surface_card(p: &Palette) -> Div {
    let bg_alpha = if p.is_translucent() { 0.76 } else { 1.0 };
    let border_alpha = if p.is_translucent() { 0.75 } else { 0.85 };
    div()
        .rounded(px(size::CARD_RADIUS + 2.))
        .bg(c(p.surface_container).opacity(bg_alpha))
        .border_1()
        .border_color(c(p.hairline).opacity(border_alpha))
        .flex()
        .flex_col()
}

/// Page top header bar: opens directly with H1 (zero eyebrow kickers) + aligned right action slot.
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
        .gap(px(3.))
        .child(text(type_scale::H1, p.text_primary, title));
    if let Some(sub) = subtitle {
        left = left.child(text(type_scale::SUB, p.text_secondary, sub));
    }
    div()
        .w_full()
        .pb(px(6.))
        .flex()
        .items_center()
        .justify_between()
        .gap(px(16.))
        .child(left)
        .when_some(right, |d, r| {
            d.child(div().flex_none().flex().items_center().gap(px(8.)).child(r))
        })
}

/// Clean section heading row with subtle icon and optional right control.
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

/// Vertical scroll container with `min_h_0()` and generous bottom breathing room.
pub(super) fn scroll_column(id: impl Into<ElementId>) -> Stateful<Div> {
    div()
        .id(id)
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .pb(px(32.))
        .flex()
        .flex_col()
}

/// Calm empty state view with centered icon, concise copy, and at most one primary action.
pub(super) fn empty_state_card(
    p: &Palette,
    icon: IconName,
    title: impl Into<SharedString>,
    description: impl Into<SharedString>,
    action: Option<AnyElement>,
) -> Div {
    tonal_section(p)
        .p(px(32.))
        .items_center()
        .justify_center()
        .gap(px(10.))
        .child(
            div()
                .size(px(40.))
                .rounded_full()
                .bg(c(p.surface_container_high))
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

/// Aligned table column sizing.
#[derive(Debug, Clone, Copy)]
pub(super) enum ColWidth {
    /// Fixed pixel width column.
    Fixed(f32),
    /// Elastic remaining-width column (`flex_1 + min_w_0`).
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

/// Clean hairline-separated data table with identical column geometry across header and body rows.
pub(super) fn aligned_table(p: &Palette, cols: &[ColSpec], rows: &[Vec<String>], cx: &App) -> Div {
    let header = div()
        .h(px(36.))
        .px(px(14.))
        .bg(c(p.surface_container_high).opacity(if p.is_translucent() { 0.72 } else { 1.0 }))
        .border_b_1()
        .border_color(c(p.hairline))
        .flex()
        .items_center()
        .gap(px(12.))
        .children(cols.iter().map(|col| {
            table_cell_box(col.width).child(
                div()
                    .text_size(scaled_rem(12.))
                    .font_weight(weight(600))
                    .line_height(scaled_rem(16.))
                    .text_color(c(p.text_secondary))
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .child(col.title),
            )
        }));

    let mut body = surface_card(p).overflow_hidden().child(header);
    for (idx, row) in rows.iter().enumerate() {
        let row_div = div()
            .min_h(px(size::TABLE_ROW_H))
            .px(px(14.))
            .py(px(7.))
            .when(idx > 0, |d| d.border_t_1().border_color(c(p.hairline)))
            .hover(|d| d.bg(c(p.hover).opacity(0.55)))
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

/// Line-by-line diff row with soft semantic background tint.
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
        .rounded(px(4.))
        .when_some(bg, |d, color| d.bg(color))
        .child(mono(fg, format!("{prefix}{line}"), cx))
}

// ------------------------------------------------------------------ Google Material 3 Expressive Motion

/// Material 3 Expressive brisk deceleration curve (strictly monotonic ease-out, zero bounce).
#[inline]
pub fn m3_ease_out(t: f32) -> f32 {
    let clamped = t.clamp(0.0, 1.0);
    let inv = 1.0 - clamped;
    1.0 - inv * inv * inv
}

/// Google Material 3 tonal state-layer hover tint for pills, rows, cards, and segmented controls.
#[inline]
pub fn state_layer_hover(p: &Palette, emphasized: bool) -> Hsla {
    if emphasized {
        c(p.primary_container).opacity(if p.is_dark() { 0.85 } else { 0.92 })
    } else if p.is_translucent() {
        c(p.hover).opacity(if p.is_dark() { 0.62 } else { 0.72 })
    } else {
        c(p.hover)
    }
}

/// Page content entrance transition (`160ms` subtle fade + `6px` vertical settle).
/// Renders instantaneously when `reduce_motion` is enabled.
pub fn animate_page_enter(el: Div, id: impl Into<ElementId>, reduce_motion: bool) -> AnyElement {
    if reduce_motion {
        return el.into_any_element();
    }
    el.with_animation(
        id,
        Animation::new(Duration::from_millis(160)).with_easing(m3_ease_out),
        |this, delta| {
            let y_offset = (1.0 - delta) * 6.0;
            this.opacity(0.45 + 0.55 * delta).mt(px(y_offset))
        },
    )
    .into_any_element()
}

/// 2nd-level sub-navigation reveal transition (`150ms` brisk ease-out fade + `4px` settle).
/// Renders instantaneously when `reduce_motion` is enabled.
pub fn animate_subnav_reveal(el: Div, id: impl Into<ElementId>, reduce_motion: bool) -> AnyElement {
    if reduce_motion {
        return el.into_any_element();
    }
    el.with_animation(
        id,
        Animation::new(Duration::from_millis(150)).with_easing(m3_ease_out),
        |this, delta| {
            let y_offset = (1.0 - delta) * 4.0;
            this.opacity(0.15 + 0.85 * delta).mt(px(y_offset))
        },
    )
    .into_any_element()
}

/// Floating popover / command palette / tray popover entrance (`170ms` fade + `6px` rise).
/// Renders instantaneously when `reduce_motion` is enabled.
pub fn animate_popover_enter(el: Div, id: impl Into<ElementId>, reduce_motion: bool) -> AnyElement {
    if reduce_motion {
        return el.into_any_element();
    }
    el.with_animation(
        id,
        Animation::new(Duration::from_millis(170)).with_easing(m3_ease_out),
        |this, delta| {
            let y_offset = (1.0 - delta) * 6.0;
            this.opacity(delta).mt(px(y_offset))
        },
    )
    .into_any_element()
}

/// Side sheet / inspector drawer entrance (`190ms` fade + `12px` slide-in from right).
/// Renders instantaneously when `reduce_motion` is enabled.
pub fn animate_sheet_enter(el: Div, id: impl Into<ElementId>, reduce_motion: bool) -> AnyElement {
    if reduce_motion {
        return el.into_any_element();
    }
    el.with_animation(
        id,
        Animation::new(Duration::from_millis(190)).with_easing(m3_ease_out),
        |this, delta| {
            let x_offset = (1.0 - delta) * 12.0;
            this.opacity(0.25 + 0.75 * delta).ml(px(x_offset))
        },
    )
    .into_any_element()
}

/// Smooth horizontal width transition for the collapsible sidebar rail (`180ms` ease-out).
pub fn animate_rail_width(
    el: Div,
    id: impl Into<ElementId>,
    from_w: f32,
    to_w: f32,
    reduce_motion: bool,
) -> AnyElement {
    if reduce_motion || (from_w - to_w).abs() < 0.5 {
        return el.w(px(to_w)).into_any_element();
    }
    el.with_animation(
        id,
        Animation::new(Duration::from_millis(180)).with_easing(m3_ease_out),
        move |this, delta| {
            let w = from_w + (to_w - from_w) * delta;
            this.w(px(w))
        },
    )
    .into_any_element()
}
