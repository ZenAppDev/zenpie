//! Native `gpui-kit 0.13.0` motion primitives (`Presence` real enter+exit unmounting at `Absent`
//! for 0.0% idle CPU/GPU, spring `TabBar` helpers, mount-gated `ShimmerText` / `Skeleton`, and
//! `reduce_motion` synchronization).

use std::time::Duration;

use gpui_kit::base::{
    Easing, Presence, PresenceSample, ReduceMotionPreference, Transition, TransitionId,
    set_reduce_motion_preference,
};
use gpui_kit::component::shimmer::ShimmerText;
use gpui_kit::component::skeleton::Skeleton;
use gpui_kit::component::tab::{Tab, TabBar};
use gpui_kit::component::{Sizable, Size};
use gpui_kit::*;

use crate::tokens::{Palette, size, type_scale};

use super::components::{c, scaled_rem, tonal_section};
pub use super::components::{shadow_card_hover, shadow_overlay, shadow_thumb};

/// Synchronize ZenPie's `reduce_motion` toggle into `gpui_base` so every `Presence`, `spring()`,
/// `transition()`, `TabBar`, and `ShimmerText` honors the user's choice immediately.
pub fn sync_reduce_motion(reduce_motion: bool, cx: &mut App) {
    let pref = if reduce_motion {
        ReduceMotionPreference::Reduce
    } else {
        ReduceMotionPreference::Allow
    };
    set_reduce_motion_preference(pref, cx);
}

/// Sample a `180ms Easing::EaseOut` `Presence` lifecycle.
///
/// Once `is_open == false` finishes its exit phase (`PresencePhase::Absent`), `should_render()`
/// returns `false` and zero `request_animation_frame` calls occur (`0.0%` idle CPU/GPU).
pub fn sample_presence(
    id: impl Into<TransitionId>,
    is_open: bool,
    window: &mut Window,
    cx: &mut App,
) -> PresenceSample {
    Presence::new(id, is_open)
        .transition(Transition::new(Duration::from_millis(180)).easing(Easing::EaseOut))
        .sample(window, cx)
}

/// Configuration for [`presence_slide_over_drawer`].
#[derive(Debug, Clone, Copy)]
pub struct SlideOverDrawerSpec<'a> {
    /// Stable transition ID for `Presence` lifecycle sampling.
    pub presence_id: &'a str,
    /// Backdrop interactive element ID.
    pub backdrop_id: &'a str,
    /// Whether the drawer is currently open.
    pub is_open: bool,
    /// Drawer panel width in logical pixels.
    pub width_px: f32,
    /// Active theme palette for scrim polarity.
    pub palette: &'a Palette,
}

/// Render a `Presence`-animated right-hand slide-over inspector/drawer (`180ms EaseOut`).
///
/// Completely unmounts (`None`) when `PresencePhase::Absent`.
pub fn presence_slide_over_drawer<V: 'static>(
    spec: SlideOverDrawerSpec<'_>,
    window: &mut Window,
    cx: &mut Context<V>,
    on_close: impl Fn(&mut V, &ClickEvent, &mut Window, &mut Context<V>) + 'static,
    build_panel: impl FnOnce(&mut Window, &mut Context<V>) -> Div,
) -> Option<AnyElement> {
    let sample = sample_presence(
        SharedString::from(spec.presence_id.to_string()),
        spec.is_open,
        window,
        cx,
    );
    if !sample.should_render() {
        return None;
    }
    let scrim_base = if spec.palette.is_dark() { 0.44 } else { 0.24 };
    let slide_offset = -24.0 * (1.0 - sample.progress);
    let panel = build_panel(window, cx)
        .occlude()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_mouse_up(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .w(px(spec.width_px))
        .h_full()
        .relative()
        .right(px(slide_offset))
        .opacity(sample.progress);

    Some(
        div()
            .id(SharedString::from(spec.backdrop_id.to_string()))
            .occlude()
            .absolute()
            .inset_0()
            .bg(Hsla::black().opacity(scrim_base * sample.progress))
            .flex()
            .justify_end()
            .on_click(cx.listener(on_close))
            .child(panel)
            .into_any_element(),
    )
}

/// Configuration for [`presence_topbar_popover`].
#[derive(Debug, Clone, Copy)]
pub struct TopbarPopoverSpec<'a> {
    /// Stable transition ID for `Presence` lifecycle sampling.
    pub presence_id: &'a str,
    /// Backdrop interactive element ID.
    pub backdrop_id: &'a str,
    /// Whether the popover is currently open.
    pub is_open: bool,
    /// Whether to anchor the popover to the trailing (`true`) or leading (`false`) edge.
    pub align_end: bool,
    /// Horizontal edge padding in logical pixels.
    pub horizontal_pad: f32,
}

/// Render a `Presence`-animated TopBar anchored popover (`180ms EaseOut`, `6px` vertical settle).
///
/// Completely unmounts (`None`) when `PresencePhase::Absent`.
pub fn presence_topbar_popover<V: 'static>(
    spec: TopbarPopoverSpec<'_>,
    window: &mut Window,
    cx: &mut Context<V>,
    on_close: impl Fn(&mut V, &ClickEvent, &mut Window, &mut Context<V>) + 'static,
    build_card: impl FnOnce(&mut Window, &mut Context<V>) -> Div,
) -> Option<AnyElement> {
    let sample = sample_presence(
        SharedString::from(spec.presence_id.to_string()),
        spec.is_open,
        window,
        cx,
    );
    if !sample.should_render() {
        return None;
    }
    let top_offset = size::TOPBAR_H + 6.0 - 6.0 * (1.0 - sample.progress);
    let card = build_card(window, cx)
        .occlude()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_mouse_up(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .opacity(sample.progress);
    let backdrop = div()
        .id(SharedString::from(spec.backdrop_id.to_string()))
        .occlude()
        .absolute()
        .inset_0()
        .pt(px(top_offset))
        .flex()
        .items_start()
        .on_click(cx.listener(on_close));
    let aligned = if spec.align_end {
        backdrop.pr(px(spec.horizontal_pad)).justify_end()
    } else {
        backdrop.pl(px(spec.horizontal_pad)).justify_start()
    };
    Some(aligned.child(card).into_any_element())
}

/// Configuration for [`presence_modal_sheet`].
#[derive(Debug, Clone, Copy)]
pub struct ModalSheetSpec<'a> {
    /// Stable transition ID for `Presence` lifecycle sampling.
    pub presence_id: &'a str,
    /// Backdrop interactive element ID.
    pub backdrop_id: &'a str,
    /// Whether the modal sheet is currently open.
    pub is_open: bool,
    /// Top offset from viewport top in logical pixels.
    pub top_pad: f32,
    /// Active theme palette for scrim polarity.
    pub palette: &'a Palette,
}

/// Render a `Presence`-animated centered modal sheet (`180ms EaseOut`, scrim + `8px` vertical settle).
///
/// Completely unmounts (`None`) when `PresencePhase::Absent`.
pub fn presence_modal_sheet<V: 'static>(
    spec: ModalSheetSpec<'_>,
    window: &mut Window,
    cx: &mut Context<V>,
    on_close: impl Fn(&mut V, &ClickEvent, &mut Window, &mut Context<V>) + 'static,
    build_card: impl FnOnce(&mut Window, &mut Context<V>) -> Div,
) -> Option<AnyElement> {
    let sample = sample_presence(
        SharedString::from(spec.presence_id.to_string()),
        spec.is_open,
        window,
        cx,
    );
    if !sample.should_render() {
        return None;
    }
    let scrim_base = if spec.palette.is_dark() { 0.48 } else { 0.24 };
    let y_settle = 8.0 * (1.0 - sample.progress);
    let card = build_card(window, cx)
        .occlude()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_mouse_up(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .mt(px(y_settle))
        .opacity(sample.progress);

    Some(
        div()
            .id(SharedString::from(spec.backdrop_id.to_string()))
            .occlude()
            .absolute()
            .inset_0()
            .pt(px(spec.top_pad))
            .bg(Hsla::black().opacity(scrim_base * sample.progress))
            .flex()
            .items_start()
            .justify_center()
            .on_click(cx.listener(on_close))
            .child(card)
            .into_any_element(),
    )
}

/// Spring-animated segmented `TabBar` (`gpui_kit::component::tab::TabBar::segmented`) using
/// concentric `TRACK_RADIUS` / `COMPACT_TRACK_RADIUS` and `p.segment_track` + `p.segment_thumb`.
pub fn themed_segmented_tab_bar(
    id: impl Into<ElementId>,
    labels: impl IntoIterator<Item = impl Into<SharedString>>,
    selected: usize,
    compact: bool,
    p: &Palette,
    on_select: impl Fn(&usize, &mut Window, &mut App) + 'static,
) -> TabBar {
    let radius = if compact {
        size::COMPACT_TRACK_RADIUS
    } else {
        size::TRACK_RADIUS
    };
    let bar_size = if compact { Size::Small } else { Size::Medium };
    TabBar::new(id)
        .segmented()
        .with_size(bar_size)
        .rounded(px(radius))
        .bg(c(p.segment_track))
        .selected_index(selected)
        .children(labels.into_iter().map(|lbl| Tab::new().label(lbl.into())))
        .on_click(on_select)
}

/// Spring-animated pill `TabBar` (`TabBar::pill`) for secondary category bars.
pub fn themed_pill_tab_bar(
    id: impl Into<ElementId>,
    labels: impl IntoIterator<Item = impl Into<SharedString>>,
    selected: usize,
    on_select: impl Fn(&usize, &mut Window, &mut App) + 'static,
) -> TabBar {
    TabBar::new(id)
        .pill()
        .with_size(Size::Small)
        .selected_index(selected)
        .children(labels.into_iter().map(|lbl| Tab::new().label(lbl.into())))
        .on_click(on_select)
}

/// Spring-animated underline `TabBar` (`TabBar::underline`).
pub fn themed_underline_tab_bar(
    id: impl Into<ElementId>,
    labels: impl IntoIterator<Item = impl Into<SharedString>>,
    selected: usize,
    on_select: impl Fn(&usize, &mut Window, &mut App) + 'static,
) -> TabBar {
    TabBar::new(id)
        .underline()
        .selected_index(selected)
        .children(labels.into_iter().map(|lbl| Tab::new().label(lbl.into())))
        .on_click(on_select)
}

/// Strictly mount-gated `ShimmerText` loading status: mounts ONLY while `is_loading && is_empty`
/// so settled/populated views consume `0.0%` CPU/GPU.
pub fn mount_gated_shimmer(
    p: &Palette,
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    is_loading: bool,
    is_empty: bool,
) -> Option<AnyElement> {
    if !(is_loading && is_empty) {
        return None;
    }
    Some(
        ShimmerText::new(label)
            .id(id)
            .text_size(scaled_rem(type_scale::SUB.0))
            .line_height(scaled_rem(type_scale::SUB.2))
            .text_color(c(p.text_secondary))
            .into_any_element(),
    )
}

/// Strictly mount-gated `Skeleton` card grid: mounts ONLY while `is_loading && is_empty`
/// and unmounts immediately once items or an error arrive (`0.0%` idle CPU/GPU).
pub fn mount_gated_skeleton_cards(
    p: &Palette,
    count: usize,
    card_width: f32,
    is_loading: bool,
    is_empty: bool,
) -> Option<AnyElement> {
    if !(is_loading && is_empty) {
        return None;
    }
    let n = count.clamp(1, 12);
    let mut grid = div().w_full().flex().flex_wrap().gap(px(size::GRID_GAP));
    for idx in 0..n {
        grid = grid.child(
            tonal_section(p)
                .id(SharedString::from(format!("loading-skeleton-card-{idx}")))
                .w(px(card_width))
                .p(px(16.))
                .gap(px(10.))
                .border_1()
                .border_color(c(p.hairline))
                .child(Skeleton::new().w(px(120.)).h(px(16.)).rounded(px(5.)))
                .child(
                    Skeleton::new()
                        .secondary()
                        .w_full()
                        .h(px(12.))
                        .rounded(px(4.)),
                )
                .child(
                    Skeleton::new()
                        .secondary()
                        .w(px((card_width * 0.65).max(80.)))
                        .h(px(12.))
                        .rounded(px(4.)),
                ),
        );
    }
    Some(grid.into_any_element())
}

/// Brisk cubic deceleration curve (strictly monotonic ease-out, zero overshoot).
#[inline]
pub fn m3_ease_out(t: f32) -> f32 {
    let clamped = t.clamp(0.0, 1.0);
    let inv = 1.0 - clamped;
    1.0 - inv * inv * inv
}

/// Tonal state-layer hover tint for pills, rows, cards, and segmented controls.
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

/// Side sheet / inspector drawer entrance (`180ms` fade + `12px` slide-in from right).
pub fn animate_sheet_enter(el: Div, id: impl Into<ElementId>, reduce_motion: bool) -> AnyElement {
    if reduce_motion {
        return el.into_any_element();
    }
    el.with_animation(
        id,
        Animation::new(Duration::from_millis(180)).with_easing(m3_ease_out),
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
