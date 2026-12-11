//! Shared UI primitives: color & elevation shadow helpers, `rems`-scaled typography,
//! `tabular-nums` metrics, colorblind-safe status pills, tonal surface sections, and privacy masking.
//!
//! Typography uses `rems(px / 16.0)` so `window.set_rem_size(px(16.0 * text_scale))` scales
//! every page cleanly across `0.90..=1.25` without requiring per-call-site plumbing.

use std::sync::{Arc, LazyLock};

use gpui_kit::base::box_shadow;
use gpui_kit::component::{ActiveTheme, Icon, IconName};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

use crate::pages::Status;
use crate::tokens::{Palette, size, type_scale};

use super::state::DiffKind;

pub(in crate::ui) static TABULAR_NUMS: LazyLock<FontFeatures> =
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

/// Crisp 2-layer micro-shadow (`0 1px 2px` + `0.5px` ring) for elevated segmented control thumbs.
pub fn shadow_thumb(p: &Palette) -> Vec<BoxShadow> {
    p.shadow_thumb_spec()
        .into_iter()
        .map(|s| {
            box_shadow(
                px(0.0),
                px(s.offset_y),
                px(s.blur),
                px(s.spread),
                Hsla::black().opacity(s.alpha),
            )
        })
        .collect()
}

/// Subtle card hover elevation (`0 4px 12px`).
pub fn shadow_card_hover(p: &Palette) -> Vec<BoxShadow> {
    let s = p.shadow_card_hover_spec();
    vec![box_shadow(
        px(0.0),
        px(s.offset_y),
        px(s.blur),
        px(s.spread),
        Hsla::black().opacity(s.alpha),
    )]
}

/// Elevated popover / modal sheet shadow (`0 12px 32px`).
pub fn shadow_overlay(p: &Palette) -> Vec<BoxShadow> {
    let s = p.shadow_overlay_spec();
    vec![box_shadow(
        px(0.0),
        px(s.offset_y),
        px(s.blur),
        px(s.spread),
        Hsla::black().opacity(s.alpha),
    )]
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
pub(super) fn metric_text(color: u32, s: impl Into<SharedString>) -> Div {
    text(type_scale::METRIC, color, s).font_features(TABULAR_NUMS.clone())
}

/// Monospace text strictly for IDs, keys, endpoints, paths, and logs.
pub(super) fn mono(color: u32, s: impl Into<SharedString>, cx: &App) -> Div {
    let family = cx.theme().mono_font_family.clone();
    text(type_scale::CODE, color, s).font_family(family)
}

/// Privacy mask helper when `hide_accounts` is active in the TopBar eye toggle.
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

/// Dedicated soft semantic background token for status badges & pills.
pub(super) fn status_soft_bg(p: &Palette, s: Status) -> u32 {
    match s {
        Status::Ok => p.ok_soft,
        Status::Warn => p.warn_soft,
        Status::Error => p.error_soft,
        Status::Idle => p.surface_container_high,
    }
}

/// Colorblind-safe compact status glyph: pairs color with distinct geometry
/// (filled circle for `Ok`, diamond/square alert for `Warn`, crisp `×` badge for `Error`, hollow ring for `Idle`).
pub(super) fn dot(p: &Palette, s: Status) -> Div {
    let fg = status_color(p, s);
    match s {
        Status::Ok => div().size(px(7.)).flex_none().rounded_full().bg(c(fg)),
        Status::Warn => div().size(px(7.)).flex_none().rounded(px(2.)).bg(c(fg)),
        Status::Error => div()
            .size(px(11.))
            .flex_none()
            .rounded_full()
            .bg(c(p.error_soft))
            .border_1()
            .border_color(c(fg).opacity(0.45))
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(9.))
            .font_weight(weight(700))
            .line_height(px(9.))
            .text_color(c(fg))
            .child("×"),
        Status::Idle => div()
            .size(px(7.))
            .flex_none()
            .rounded_full()
            .border_1()
            .border_color(c(fg)),
    }
}

pub(super) fn hairline_h(p: &Palette) -> Div {
    div().h(px(1.)).w_full().flex_none().bg(c(p.hairline))
}

/// 1px tonal section divider with vertical breathing room.
pub(super) fn section_divider(p: &Palette) -> Div {
    div().w_full().py(px(4.)).child(hairline_h(p))
}

/// Subtle tonal section container (`surface_container`) for grouping related content without
/// nested card-in-card borders.
///
/// Always carries `flex_shrink_0()` so `overflow_hidden()` tonal list containers never collapse
/// to a `0px` automatic minimum size under Taffy / CSS Flexbox §4.5 inside scroll columns.
pub(super) fn tonal_section(p: &Palette) -> Div {
    let alpha = if p.is_translucent() { 0.72 } else { 1.0 };
    div()
        .flex_shrink_0()
        .rounded(px(size::CARD_RADIUS))
        .bg(c(p.surface_container).opacity(alpha))
        .flex()
        .flex_col()
}

/// Colorblind-safe semantic status pill: pairs dedicated soft semantic tint (`ok_soft` /
/// `warn_soft` / `error_soft`) with a distinct shape/icon indicator (`Check` / `!` / `×` / hollow ring).
pub(super) fn status_pill(p: &Palette, status: Status, label: impl Into<SharedString>) -> Div {
    let fg = status_color(p, status);
    let bg = status_soft_bg(p, status);
    let glyph: AnyElement = match status {
        Status::Ok => Icon::new(IconName::Check)
            .size(px(11.))
            .text_color(c(fg))
            .into_any_element(),
        Status::Warn => Icon::new(IconName::TriangleAlert)
            .size(px(11.))
            .text_color(c(fg))
            .into_any_element(),
        Status::Error => Icon::new(IconName::CircleX)
            .size(px(11.))
            .text_color(c(fg))
            .into_any_element(),
        Status::Idle => div()
            .size(px(7.))
            .rounded_full()
            .border_1()
            .border_color(c(fg))
            .into_any_element(),
    };
    div()
        .flex_none()
        .px(px(9.))
        .py(px(2.))
        .rounded(px(size::COMPACT_TRACK_RADIUS))
        .bg(c(bg))
        .flex()
        .items_center()
        .gap(px(5.))
        .child(glyph)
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

/// Informational semantic pill (`info` ink on `info_soft` tint, used for remote server badges).
pub(super) fn info_pill(p: &Palette, label: impl Into<SharedString>) -> Div {
    div()
        .flex_none()
        .px(px(8.))
        .py(px(2.))
        .rounded(px(size::COMPACT_TRACK_RADIUS))
        .bg(c(p.info_soft))
        .flex()
        .items_center()
        .gap(px(4.))
        .child(
            div()
                .text_size(scaled_rem(11.5))
                .font_weight(weight(600))
                .line_height(scaled_rem(15.))
                .text_color(c(p.info))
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
        .rounded(px(size::COMPACT_CONTROL_RADIUS))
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
        .rounded(px(size::COMPACT_TRACK_RADIUS))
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

/// Wheel-only vertical scroll container with zero visible scrollbar chrome and zero right gutter.
///
/// Wraps children inside a `.flex_none().h_auto()` inner column so `overflow_hidden()` cards
/// never shrink-collapse inside flex scroll containers while keeping the UI free of scrollbars.
#[derive(IntoElement)]
pub(super) struct CleanScrollColumn {
    id: ElementId,
    max_h_px: Option<f32>,
    content: Div,
}

impl Styled for CleanScrollColumn {
    fn style(&mut self) -> &mut StyleRefinement {
        self.content.style()
    }
}

impl ParentElement for CleanScrollColumn {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.content.extend(elements);
    }
}

impl RenderOnce for CleanScrollColumn {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        if let Some(max_h) = self.max_h_px {
            div()
                .id(self.id)
                .w_full()
                .h_auto()
                .min_h_0()
                .max_h(px(max_h))
                .flex_shrink_0()
                .flex()
                .flex_col()
                .overflow_y_scroll()
                .child(self.content)
        } else {
            div()
                .id(self.id)
                .flex_1()
                .min_h_0()
                .w_full()
                .flex()
                .flex_col()
                .overflow_y_scroll()
                .child(self.content)
        }
    }
}

/// Vertical wheel-only scroll container with `min_h_0()`, generous bottom breathing room, and zero
/// visible scrollbar chrome.
pub(super) fn scroll_column(id: impl Into<ElementId>) -> CleanScrollColumn {
    CleanScrollColumn {
        id: id.into(),
        max_h_px: None,
        content: div()
            .flex_none()
            .w_full()
            .h_auto()
            .min_h_full()
            .pb(px(32.))
            .flex()
            .flex_col(),
    }
}

/// Bounded vertical wheel-only scroll container with zero visible scrollbar chrome for sheets,
/// pickers, and embedded lists.
pub(super) fn bounded_scroll_box(id: impl Into<ElementId>, max_h_px: f32) -> CleanScrollColumn {
    CleanScrollColumn {
        id: id.into(),
        max_h_px: Some(max_h_px),
        content: div().flex_none().w_full().h_auto().flex().flex_col(),
    }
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

/// Line-by-line diff row with dedicated soft semantic background tint.
pub(super) fn diff_line_row(p: &Palette, kind: DiffKind, line: &str, cx: &App) -> Div {
    let (fg, bg, prefix) = match kind {
        DiffKind::Context => (p.text_secondary, None, "  "),
        DiffKind::Removed => (p.error, Some(c(p.error_soft)), "- "),
        DiffKind::Added => (p.ok, Some(c(p.ok_soft)), "+ "),
    };
    div()
        .w_full()
        .px(px(8.))
        .py(px(1.))
        .rounded(px(4.))
        .when_some(bg, |d, color| d.bg(color))
        .child(mono(fg, format!("{prefix}{line}"), cx))
}
