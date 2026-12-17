//! Shared CPUI immediate-mode UI primitives for ZenPie Desktop:
//! color & gradient helpers, scaled typography, `tabular-nums` metrics, colorblind-safe
//! status pills, tonal surface sections, clean scroll containers, segmented controls,
//! empty-state cards, diff rows, and privacy masking.

use std::fmt::Display;

use cpui::{
    Color, Container, CursorIcon, Element, FontWeight, Gradient, Response, Scrollbar, Text, Ui,
};
use cpui_icons::IconName;

use crate::pages::Status;
use crate::tokens::{GradientSpec, Palette, size, type_scale};

use super::state::DiffKind;

/// Convert a 24-bit `0xRRGGBB` design token into an opaque [`cpui::Color`].
#[inline]
pub fn c(v: u32) -> Color {
    Color::hex(v)
}

/// Convert a 24-bit `0xRRGGBB` design token with alpha `0.0..=1.0` into a [`cpui::Color`].
#[inline]
pub fn c_alpha(v: u32, alpha: f32) -> Color {
    Color::hex(v).alpha(alpha)
}

/// Convert a numeric CSS font weight (`100..=900`) into a CPUI [`FontWeight`].
#[inline]
pub fn weight(w: u16) -> FontWeight {
    FontWeight(w)
}

/// Build a linear [`cpui::Gradient`] from a pure-data [`GradientSpec`].
#[inline]
pub fn gradient_from_spec(spec: GradientSpec) -> Gradient {
    Gradient::linear(
        spec.angle_deg,
        c_alpha(spec.start_rgb, spec.start_alpha),
        c_alpha(spec.end_rgb, spec.end_alpha),
    )
}

/// Resolve the semantic foreground hex token for a [`Status`].
#[inline]
pub fn status_color(p: &Palette, s: Status) -> u32 {
    match s {
        Status::Ok => p.ok,
        Status::Warn => p.warn,
        Status::Error => p.error,
        Status::Idle => p.text_secondary,
    }
}

/// Resolve the dedicated soft semantic background hex token for a [`Status`].
#[inline]
pub fn status_soft_bg(p: &Palette, s: Status) -> u32 {
    match s {
        Status::Ok => p.ok_soft,
        Status::Warn => p.warn_soft,
        Status::Error => p.error_soft,
        Status::Idle => p.surface_container_high,
    }
}

/// Tonal state-layer hover tint for pills, rows, cards, and segmented controls.
#[inline]
pub fn state_layer_hover(p: &Palette, emphasized: bool) -> Color {
    if emphasized {
        c_alpha(p.primary_container, if p.is_dark() { 0.85 } else { 0.92 })
    } else if p.is_translucent() {
        c_alpha(p.hover, if p.is_dark() { 0.62 } else { 0.72 })
    } else {
        c(p.hover)
    }
}

/// Primary text builder applying a [`type_scale`] tuple `(px, weight, line_height)`.
///
/// Automatically enables `tabular-nums` for [`type_scale::METRIC`].
pub fn label<'u, 'a>(
    ui: &'u mut Ui<'a>,
    scale: (f32, u16, f32),
    color: u32,
    text: impl Display,
) -> Element<'u, 'a, Text> {
    let el = ui
        .text(text)
        .text_size(scale.0)
        .font_weight(weight(scale.1))
        .line_height(scale.2)
        .text_color(c(color));
    if (scale.0 - type_scale::METRIC.0).abs() < f32::EPSILON {
        el.tabular_nums(true)
    } else {
        el
    }
}

/// Explicit tabular-numerals metric display (`tabular-nums` on the UI sans family).
pub fn metric_text<'u, 'a>(
    ui: &'u mut Ui<'a>,
    color: u32,
    text: impl Display,
) -> Element<'u, 'a, Text> {
    label(ui, type_scale::METRIC, color, text).tabular_nums(true)
}

/// Monospace text strictly for IDs, keys, endpoints, paths, and logs.
pub fn mono_text<'u, 'a>(
    ui: &'u mut Ui<'a>,
    color: u32,
    text: impl Display,
) -> Element<'u, 'a, Text> {
    label(ui, type_scale::CODE, color, text).mono()
}

/// Clean monospace inline token chip (version, host, endpoint, shortcut hint).
pub fn mono_chip(ui: &mut Ui<'_>, p: &Palette, text: impl Display) {
    let bg_alpha = if p.is_translucent() { 0.78 } else { 1.0 };
    ui.row()
        .px(6.0)
        .py(2.0)
        .rounded(size::COMPACT_CONTROL_RADIUS)
        .bg(c_alpha(p.surface_container_high, bg_alpha))
        .items_center()
        .children(|ui| {
            mono_text(ui, p.text_secondary, text).truncate();
        });
}

/// Privacy mask helper when `hide_accounts` is active in the TopBar eye toggle.
pub fn mask_account(value: &str, hidden: bool) -> String {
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

/// Compact status glyph: filled circle (`Ok` / `Warn`), crisp `×` badge (`Error`),
/// or hollow ring (`Idle`).
pub fn dot(ui: &mut Ui<'_>, p: &Palette, s: Status) {
    let fg = status_color(p, s);
    match s {
        Status::Ok | Status::Warn => {
            ui.row().size(7.0, 7.0).rounded_full().bg(c(fg));
        }
        Status::Error => {
            ui.row()
                .size(12.0, 12.0)
                .rounded_full()
                .bg(c(p.error_soft))
                .border(1.0, c_alpha(fg, 0.45))
                .center()
                .children(|ui| {
                    ui.text("×")
                        .text_size(9.0)
                        .font_bold()
                        .line_height(9.0)
                        .text_color(c(fg));
                });
        }
        Status::Idle => {
            ui.row().size(7.0, 7.0).rounded_full().border(1.0, c(fg));
        }
    }
}

/// Full-width 1px horizontal hairline divider using `p.hairline`.
pub fn hairline_h(ui: &mut Ui<'_>, p: &Palette) {
    ui.row().w_fill().h(1.0).bg(c(p.hairline));
}

/// Full-height 1px vertical hairline divider using `p.hairline`.
pub fn hairline_v(ui: &mut Ui<'_>, p: &Palette) {
    ui.column().w(1.0).h_fill().bg(c(p.hairline));
}

/// 1px tonal section divider with vertical breathing room.
pub fn section_divider(ui: &mut Ui<'_>, p: &Palette) {
    ui.column().w_fill().py(4.0).children(|ui| {
        hairline_h(ui, p);
    });
}

/// Subtle tonal section container (`surface_container`) for grouping related content
/// without nested card-in-card borders.
pub fn tonal_section<'u, 'a>(ui: &'u mut Ui<'a>, p: &Palette) -> Container<'u, 'a> {
    let alpha = if p.is_translucent() { 0.72 } else { 1.0 };
    ui.column()
        .w_fill()
        .rounded(size::CARD_RADIUS)
        .bg(c_alpha(p.surface_container, alpha))
}

/// Colorblind-safe semantic status pill pairing a soft tint with a distinct icon/shape.
pub fn status_pill(ui: &mut Ui<'_>, p: &Palette, status: Status, text: impl Display) {
    let fg = status_color(p, status);
    let bg = status_soft_bg(p, status);
    ui.row()
        .px(9.0)
        .py(2.0)
        .rounded(size::COMPACT_TRACK_RADIUS)
        .bg(c(bg))
        .items_center()
        .gap(5.0)
        .children(|ui| {
            match status {
                Status::Ok => {
                    ui.icon(IconName::Check).size(11.0).text_color(c(fg));
                }
                Status::Warn => {
                    ui.icon(IconName::Warning).size(11.0).text_color(c(fg));
                }
                Status::Error => {
                    ui.icon(IconName::Error).size(11.0).text_color(c(fg));
                }
                Status::Idle => {
                    ui.row().size(7.0, 7.0).rounded_full().border(1.0, c(fg));
                }
            }
            ui.text(text)
                .text_size(12.0)
                .font_medium()
                .line_height(16.0)
                .text_color(c(fg))
                .truncate();
        });
}

/// Informational semantic pill (`info` ink on `info_soft` tint, used for remote server badges).
pub fn info_pill(ui: &mut Ui<'_>, p: &Palette, text: impl Display) {
    ui.row()
        .px(8.0)
        .py(2.0)
        .rounded(size::COMPACT_TRACK_RADIUS)
        .bg(c(p.info_soft))
        .items_center()
        .gap(4.0)
        .children(|ui| {
            ui.text(text)
                .text_size(11.5)
                .font_semibold()
                .line_height(15.0)
                .text_color(c(p.info))
                .truncate();
        });
}

/// Subtle neutral capsule for compact counts and status metadata.
pub fn subtle_pill(ui: &mut Ui<'_>, p: &Palette, text: impl Display) {
    let bg_alpha = if p.is_translucent() { 0.78 } else { 1.0 };
    ui.row()
        .px(8.0)
        .py(2.0)
        .rounded(size::COMPACT_TRACK_RADIUS)
        .bg(c_alpha(p.surface_container_high, bg_alpha))
        .items_center()
        .children(|ui| {
            ui.text(text)
                .text_size(12.0)
                .font_medium()
                .line_height(16.0)
                .text_color(c(p.text_secondary))
                .truncate();
        });
}

/// Vertical scroll container filling available space with wheel/touch/keyboard scrolling and
/// zero visible scrollbar chrome (`Scrollbar::Never`).
pub fn scroll_column<'u, 'a>(ui: &'u mut Ui<'a>) -> Container<'u, 'a> {
    ui.scroll()
        .w_fill()
        .h_fill()
        .pb(32.0)
        .scrollbar(Scrollbar::Never)
}

/// Bounded vertical scroll container for popovers, pickers, and embedded lists with zero visible
/// scrollbar chrome (`Scrollbar::Never`).
pub fn bounded_scroll_box<'u, 'a>(ui: &'u mut Ui<'a>, max_h_px: f32) -> Container<'u, 'a> {
    ui.scroll()
        .w_fill()
        .max_h(max_h_px)
        .scrollbar(Scrollbar::Never)
}

/// Centered page shell wrapper enforcing [`size::CONTENT_MAX_W`] and standard padding.
pub fn padded_page<'u, 'a>(ui: &'u mut Ui<'a>) -> Container<'u, 'a> {
    ui.column()
        .w_fill()
        .h_fill()
        .max_w(size::CONTENT_MAX_W)
        .self_center()
        .pt(size::CONTENT_PAD.0)
        .px(size::CONTENT_PAD.1)
}

/// Page top header bar: opens directly with H1 + optional subtitle + aligned right action slot.
pub fn page_header_bar(
    ui: &mut Ui<'_>,
    p: &Palette,
    title: impl Display,
    subtitle: Option<&str>,
    right: impl FnOnce(&mut Ui<'_>),
) {
    page_header_bar_with_title_slot(ui, p, title, subtitle, |_| {}, right);
}

/// Page top header bar with an inline slot right next to the H1 title (e.g. icon-only refresh).
pub fn page_header_bar_with_title_slot(
    ui: &mut Ui<'_>,
    p: &Palette,
    title: impl Display,
    subtitle: Option<&str>,
    title_slot: impl FnOnce(&mut Ui<'_>),
    right: impl FnOnce(&mut Ui<'_>),
) {
    ui.row()
        .w_fill()
        .pb(6.0)
        .items_center()
        .justify_between()
        .gap(16.0)
        .children(|ui| {
            ui.column().w_fill().min_w(0.0).gap(3.0).children(|ui| {
                ui.row().flex_wrap().items_center().gap(6.0).children(|ui| {
                    label(ui, type_scale::H1, p.text_primary, title);
                    title_slot(ui);
                });
                if let Some(sub) = subtitle {
                    label(ui, type_scale::SUB, p.text_secondary, sub).w_fill();
                }
            });
            ui.row().items_center().gap(8.0).children(right);
        });
}

/// Result returned by [`floating_page_drawer`] and [`floating_page_drawer_sized`].
#[derive(Debug)]
#[must_use = "handle `outside_clicked` so clicking outside dismisses the in-page drawer"]
pub struct FloatingDrawerOutput<R> {
    /// Value returned by the caller's drawer body closure.
    pub inner: R,
    /// Interaction response of the drawer panel itself (for geometry and debug bounds).
    pub panel: Response,
    /// `true` when the user clicked the in-page area outside the drawer panel.
    pub outside_clicked: bool,
}

/// 520px in-page floating right drawer overlapping the current page without squeezing content.
///
/// Must be rendered as a direct child of a `fill().overflow_hidden()` page container after the
/// main page body so it floats cleanly above the right edge of the workspace sheet (leaving
/// TopBar & Sidebar visible) while intercepting pointer & scroll events inside the drawer and
/// reporting clicks on the remaining in-page area via [`FloatingDrawerOutput::outside_clicked`].
pub fn floating_page_drawer<R>(
    ui: &mut Ui<'_>,
    p: &Palette,
    slide_offset_x: f32,
    opacity: f32,
    body: impl FnOnce(&mut Ui<'_>) -> R,
) -> FloatingDrawerOutput<R> {
    floating_page_drawer_sized(ui, p, size::DRAWER_W, slide_offset_x, opacity, body)
}

/// Width-configurable in-page floating right drawer overlapping the current page without squeezing
/// content (leaving TopBar & Sidebar visible).
///
/// Clamps wide drawers (`> DRAWER_W`) cleanly inside narrow viewports so the drawer never
/// overflows the left edge of the workspace sheet. Renders a full-page transparent backdrop inside
/// the workspace container so clicks outside the drawer panel are intercepted and reported via
/// [`FloatingDrawerOutput::outside_clicked`].
pub fn floating_page_drawer_sized<R>(
    ui: &mut Ui<'_>,
    p: &Palette,
    width: f32,
    slide_offset_x: f32,
    opacity: f32,
    body: impl FnOnce(&mut Ui<'_>) -> R,
) -> FloatingDrawerOutput<R> {
    let win_w = ui.window_size().0;
    let effective_w = if win_w > 0.0 {
        width
            .min((win_w - 120.0).max(size::DRAWER_W))
            .max(size::DRAWER_W)
    } else {
        width.max(size::DRAWER_W)
    };
    let (blur, oy, shadow_col) = super::motion::overlay_shadow(p);
    let ((inner, panel), scrim_resp) = ui
        .row()
        .absolute()
        .inset(0.0)
        .fill()
        .justify_end()
        .overflow_hidden()
        .children_with_response(|ui| {
            // `children_with_response` on the panel captures clicks on blank space inside the
            // drawer so they never fall through to the outer in-page scrim.
            ui.row()
                .w(effective_w)
                .h_fill()
                .overflow_hidden()
                .when(slide_offset_x > 0.0, |r| r.offset(slide_offset_x, 0.0))
                .when(opacity < 1.0, |r| r.opacity(opacity))
                .bg(c_alpha(p.elevated, p.elevated_alpha))
                .shadow(blur, oy, shadow_col)
                .children_with_response(|ui| {
                    hairline_v(ui, p);
                    ui.column()
                        .fill()
                        .min_w(0.0)
                        .max_w(effective_w - 1.0)
                        .overflow_hidden()
                        .children(body)
                })
        });
    FloatingDrawerOutput {
        inner,
        panel,
        outside_clicked: scrim_resp.clicked(),
    }
}

/// Standard top header bar + bottom hairline for an in-page floating drawer.
///
/// Returns the close button [`Response`] so callers can both close the drawer on click and
/// optionally record debug bounds in headless UI tests.
pub fn drawer_header_bar(
    ui: &mut Ui<'_>,
    p: &Palette,
    title: impl Display,
    subtitle: Option<&str>,
) -> Response {
    let mut close_resp: Option<Response> = None;
    ui.row()
        .w_fill()
        .px(20.0)
        .py(16.0)
        .items_center()
        .justify_between()
        .gap(12.0)
        .children(|ui| {
            ui.column().w_fill().min_w(0.0).gap(2.0).children(|ui| {
                label(ui, type_scale::GROUP, p.text_primary, title)
                    .font_weight(weight(600))
                    .truncate();
                if let Some(sub) = subtitle
                    && !sub.is_empty()
                {
                    label(ui, type_scale::CAPTION, p.text_secondary, sub);
                }
            });
            close_resp = Some(
                ui.button("关闭")
                    .icon(IconName::Close)
                    .ghost()
                    .icon_only()
                    .tooltip("关闭")
                    .response(),
            );
        });
    hairline_h(ui, p);
    close_resp.expect("drawer_header_bar always renders close button")
}

/// Clean section heading row without decorative leading icon and with optional right control.
pub fn section_heading(
    ui: &mut Ui<'_>,
    p: &Palette,
    _icon: IconName,
    title: impl Display,
    right: impl FnOnce(&mut Ui<'_>),
) {
    ui.row()
        .w_fill()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap(12.0)
        .children(|ui| {
            label(ui, type_scale::GROUP, p.text_primary, title);
            ui.row()
                .min_w(0.0)
                .flex_wrap()
                .items_center()
                .gap(8.0)
                .children(right);
        });
}

/// Calm empty-state view with centered icon, concise copy, and optional primary action slot.
pub fn empty_state_card(
    ui: &mut Ui<'_>,
    p: &Palette,
    icon: IconName,
    title: impl Display,
    description: impl Display,
    action: impl FnOnce(&mut Ui<'_>),
) {
    tonal_section(ui, p)
        .p(32.0)
        .items_center()
        .justify_center()
        .gap(10.0)
        .children(|ui| {
            ui.row()
                .size(40.0, 40.0)
                .rounded_full()
                .bg(c(p.surface_container_high))
                .center()
                .children(|ui| {
                    ui.icon(icon).size(18.0).text_color(c(p.text_secondary));
                });
            label(ui, type_scale::GROUP, p.text_primary, title);
            label(ui, type_scale::SUB, p.text_secondary, description);
            ui.row().pt(4.0).children(action);
        });
}

/// Line-by-line diff row with dedicated soft semantic background tint.
pub fn diff_line_row(ui: &mut Ui<'_>, p: &Palette, kind: DiffKind, line: &str) {
    let (fg, bg, prefix) = match kind {
        DiffKind::Context => (p.text_secondary, None, "  "),
        DiffKind::Removed => (p.error, Some(c(p.error_soft)), "- "),
        DiffKind::Added => (p.ok, Some(c(p.ok_soft)), "+ "),
    };
    // Use `column` (cross-axis X) rather than `row` (main-axis X) so `w_fill()` constrains the
    // monospace leaf strictly to the available card width and forces grapheme-level wrapping on
    // long unbroken tokens (SHA-256 hashes, URLs, API keys) instead of flooring at `min_content`.
    ui.column()
        .w_fill()
        .min_w(0.0)
        .px(8.0)
        .py(2.0)
        .rounded(4.0)
        .when_some(bg, |col_el, col| col_el.bg(col))
        .children(|ui| {
            mono_text(ui, fg, format_args!("{prefix}{line}")).w_fill();
        });
}

/// Apple / Linear concentric segmented control (outer track `8px`, active thumb `5px` + shadow).
///
/// Returns `Some(new_index)` when the user selects a different option.
pub fn segmented_control<S: AsRef<str>>(
    ui: &mut Ui<'_>,
    p: &Palette,
    options: &[S],
    selected: usize,
) -> Option<usize> {
    let mut picked = None;
    let hover_bg = state_layer_hover(p, false);
    let thumb_spec = p.shadow_thumb_spec()[0];
    let thumb_shadow_color = Color::hex(0x000000).alpha(thumb_spec.alpha);

    ui.row()
        .p(size::TRACK_PADDING)
        .gap(2.0)
        .rounded(size::COMPACT_TRACK_RADIUS)
        .bg(c(p.segment_track))
        .items_center()
        .children(|ui| {
            for (i, opt) in options.iter().enumerate() {
                let active = i == selected;
                let fg = if active {
                    p.text_primary
                } else {
                    p.text_secondary
                };
                let (_, resp) = ui
                    .row()
                    .h(26.0)
                    .px(11.0)
                    .rounded(size::COMPACT_CONTROL_RADIUS)
                    .items_center()
                    .when(active, |r| {
                        r.bg(c(p.segment_thumb)).shadow(
                            thumb_spec.blur,
                            thumb_spec.offset_y,
                            thumb_shadow_color,
                        )
                    })
                    .when(!active, |r| r.hover(|s| s.bg(hover_bg)))
                    .children_with_response(|ui| {
                        label(ui, type_scale::SUB, fg, opt.as_ref())
                            .font_weight(weight(if active { 600 } else { 500 }))
                            .truncate();
                    });
                if resp.hovered() {
                    ui.set_cursor(CursorIcon::Pointer);
                }
                if resp.clicked() && i != selected {
                    picked = Some(i);
                }
            }
        });
    picked
}

/// Set pointer cursor when a response is hovered.
#[inline]
pub fn pointer_on_hover(ui: &mut Ui<'_>, resp: &Response) {
    if resp.hovered() {
        ui.set_cursor(CursorIcon::Pointer);
    }
}

#[cfg(test)]
mod tests {
    use cpui::{App, Context, Offscreen, Rect, Theme};

    use super::*;
    use crate::tokens::LIGHT;

    struct DrawerHarnessApp {
        palette: Palette,
        open: bool,
        nested_open: bool,
        underlying_clicks: usize,
        inner_clicks: usize,
        open_btn_rect: Option<Rect>,
        under_btn_rect: Option<Rect>,
        panel_rect: Option<Rect>,
        inner_btn_rect: Option<Rect>,
    }

    impl DrawerHarnessApp {
        fn new() -> Self {
            Self {
                palette: LIGHT,
                open: false,
                nested_open: false,
                underlying_clicks: 0,
                inner_clicks: 0,
                open_btn_rect: None,
                under_btn_rect: None,
                panel_rect: None,
                inner_btn_rect: None,
            }
        }
    }

    impl App for DrawerHarnessApp {
        fn ui(&mut self, ui: &mut Ui<'_>) {
            let p = self.palette;
            ui.column().fill().overflow_hidden().children(|ui| {
                ui.column().fill().p(24.0).gap(12.0).children(|ui| {
                    let open_resp = ui.button("Open Drawer").response();
                    self.open_btn_rect = Some(open_resp.rect());
                    if open_resp.clicked() {
                        self.open = true;
                    }
                    let under_resp = ui.button("Underlying Action").response();
                    self.under_btn_rect = Some(under_resp.rect());
                    if under_resp.clicked() {
                        self.underlying_clicks += 1;
                    }
                });

                if self.open {
                    let drawer = floating_page_drawer(ui, &p, 0.0, 1.0, |ui| {
                        ui.column().fill().p(20.0).gap(12.0).children(|ui| {
                            let btn = ui.button("Inner Action").response();
                            self.inner_btn_rect = Some(btn.rect());
                            if btn.clicked() {
                                self.inner_clicks += 1;
                            }
                        });
                    });
                    self.panel_rect = Some(drawer.panel.rect());
                    if drawer.outside_clicked {
                        self.open = false;
                    }
                }

                if self.nested_open {
                    let nested = floating_page_drawer_sized(ui, &p, 520.0, 0.0, 1.0, |ui| {
                        ui.column().fill().p(20.0).children(|ui| {
                            label(ui, type_scale::BODY, p.text_primary, "Nested Drawer");
                        });
                    });
                    if nested.outside_clicked {
                        self.nested_open = false;
                    }
                }
            });
        }
    }

    fn click_at(
        ctx: &mut Context,
        target: &mut Offscreen,
        app: &mut DrawerHarnessApp,
        x: f32,
        y: f32,
    ) {
        ctx.input.pointer = Some((x, y));
        ctx.input.pressed = true;
        ctx.input.down = true;
        ctx.frame(target, app);
        ctx.input.pressed = false;
        ctx.input.released = true;
        ctx.input.down = false;
        ctx.frame(target, app);
        ctx.input.released = false;
        ctx.frame(target, app);
    }

    #[test]
    fn floating_page_drawer_dismisses_on_outside_click_and_guards_edges() {
        let mut target = Offscreen::new(1100.0, 720.0, 1.0).expect("offscreen target");
        let mut ctx = Context::new(Theme::light());
        let mut app = DrawerHarnessApp::new();

        ctx.frame(&mut target, &mut app);
        let open_rect = app.open_btn_rect.expect("open button rect");
        let under_rect = app.under_btn_rect.expect("underlying button rect");

        // 1. Clicking trigger button opens drawer without immediately dismissing on the same frame
        click_at(
            &mut ctx,
            &mut target,
            &mut app,
            open_rect.x + open_rect.w * 0.5,
            open_rect.y + open_rect.h * 0.5,
        );
        assert!(app.open, "drawer must stay open after trigger click");
        let panel_rect = app.panel_rect.expect("panel rect");
        assert!((panel_rect.w - size::DRAWER_W).abs() <= 1.0);
        assert!(panel_rect.x > 400.0, "drawer must dock on the right edge");

        // 2. Clicking blank space inside the drawer panel keeps it open
        click_at(
            &mut ctx,
            &mut target,
            &mut app,
            panel_rect.x + panel_rect.w * 0.5,
            panel_rect.y + panel_rect.h * 0.8,
        );
        assert!(
            app.open,
            "clicking blank space inside drawer must not dismiss it"
        );

        // 3. Clicking a control inside the drawer fires its action without dismissing
        let inner_rect = app.inner_btn_rect.expect("inner button rect");
        click_at(
            &mut ctx,
            &mut target,
            &mut app,
            inner_rect.x + inner_rect.w * 0.5,
            inner_rect.y + inner_rect.h * 0.5,
        );
        assert!(app.open, "clicking inner button must keep drawer open");
        assert_eq!(app.inner_clicks, 1);

        // 4. Dragging from inside the drawer out to the left scrim must NOT dismiss on release
        ctx.input.pointer = Some((panel_rect.x + 80.0, panel_rect.y + 200.0));
        ctx.input.pressed = true;
        ctx.input.down = true;
        ctx.frame(&mut target, &mut app);
        ctx.input.pressed = false;
        ctx.input.pointer = Some((panel_rect.x - 100.0, panel_rect.y + 200.0));
        ctx.input.released = true;
        ctx.input.down = false;
        ctx.frame(&mut target, &mut app);
        ctx.input.released = false;
        ctx.frame(&mut target, &mut app);
        assert!(
            app.open,
            "releasing outside after pressing inside must not dismiss drawer"
        );

        // 5. Clicking outside over an underlying page button closes the drawer WITHOUT firing it
        click_at(
            &mut ctx,
            &mut target,
            &mut app,
            under_rect.x + under_rect.w * 0.5,
            under_rect.y + under_rect.h * 0.5,
        );
        assert!(
            !app.open,
            "clicking outside the drawer panel must dismiss it"
        );
        assert_eq!(
            app.underlying_clicks, 0,
            "outside-click scrim must intercept click without triggering underlying buttons"
        );

        // 6. Stacked drawers: clicking outside closes only the topmost drawer first
        app.open = true;
        app.nested_open = true;
        ctx.frame(&mut target, &mut app);
        click_at(&mut ctx, &mut target, &mut app, 80.0, 300.0);
        assert!(
            !app.nested_open,
            "topmost stacked drawer must close on outside click"
        );
        assert!(
            app.open,
            "lower drawer must stay open when topmost stacked drawer closes"
        );
        click_at(&mut ctx, &mut target, &mut app, 80.0, 300.0);
        assert!(
            !app.open,
            "second outside click must close remaining drawer"
        );
    }
}
