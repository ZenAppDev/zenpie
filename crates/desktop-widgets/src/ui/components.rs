use crate::pages::Status;
use crate::tokens::{GradientSpec, Palette, size, type_scale};
use cpui::{
    Color, Container, CursorIcon, Element, FontWeight, Gradient, Key, Place, Response, Scrollbar,
    Text, Ui,
};
use cpui_icons::IconName;
use std::fmt::Display;

#[inline]
pub fn c(v: u32) -> Color {
    Color::hex(v)
}

#[inline]
pub fn c_alpha(v: u32, alpha: f32) -> Color {
    Color::hex(v).alpha(alpha)
}

#[inline]
pub fn weight(w: u16) -> FontWeight {
    FontWeight(w)
}

#[inline]
pub fn gradient_from_spec(spec: GradientSpec) -> Gradient {
    Gradient::linear(
        spec.angle_deg,
        c_alpha(spec.start_rgb, spec.start_alpha),
        c_alpha(spec.end_rgb, spec.end_alpha),
    )
}

#[inline]
pub fn status_color(p: &Palette, s: Status) -> u32 {
    match s {
        Status::Ok => p.ok,
        Status::Warn => p.warn,
        Status::Error => p.error,
        Status::Idle => p.text_secondary,
    }
}

#[inline]
pub fn status_soft_bg(p: &Palette, s: Status) -> u32 {
    match s {
        Status::Ok => p.ok_soft,
        Status::Warn => p.warn_soft,
        Status::Error => p.error_soft,
        Status::Idle => p.surface_container_high,
    }
}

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

#[inline(always)]
fn once_slot<'a>(f: impl FnOnce(&mut Ui<'a>)) -> impl FnMut(&mut Ui<'a>) {
    let mut f = Some(f);
    move |ui| {
        if let Some(cb) = f.take() {
            cb(ui);
        }
    }
}

#[inline(always)]
fn once_ui(f: impl FnOnce(&mut Ui<'_>)) -> impl FnMut(&mut Ui<'_>) {
    let mut f = Some(f);
    move |ui| {
        if let Some(cb) = f.take() {
            cb(ui);
        }
    }
}

pub trait ContainerDynExt<'a>: Sized {
    fn show_dyn(self, body: &mut dyn FnMut(&mut Ui<'a>));

    fn show_dyn_response(self, body: &mut dyn FnMut(&mut Ui<'a>)) -> Response;

    #[inline(always)]
    fn show(self, body: impl FnOnce(&mut Ui<'a>)) {
        self.show_dyn(&mut once_slot(body));
    }

    #[inline(always)]
    fn show_ret<R>(self, body: impl FnOnce(&mut Ui<'a>) -> R) -> R {
        let mut out = None;
        self.show_dyn(&mut once_slot(|ui| out = Some(body(ui))));
        out.expect("Container::children executes body once")
    }

    #[inline(always)]
    fn show_with_response(self, body: impl FnOnce(&mut Ui<'a>)) -> ((), Response) {
        ((), self.show_dyn_response(&mut once_slot(body)))
    }

    #[inline(always)]
    fn show_with_response_ret<R>(self, body: impl FnOnce(&mut Ui<'a>) -> R) -> (R, Response) {
        let mut out = None;
        let resp = self.show_dyn_response(&mut once_slot(|ui| out = Some(body(ui))));
        (
            out.expect("Container::children_with_response executes body once"),
            resp,
        )
    }
}

impl<'a> ContainerDynExt<'a> for Container<'_, 'a> {
    #[inline(never)]
    fn show_dyn(self, body: &mut dyn FnMut(&mut Ui<'a>)) {
        self.children(|ui| body(ui));
    }

    #[inline(never)]
    fn show_dyn_response(self, body: &mut dyn FnMut(&mut Ui<'a>)) -> Response {
        self.children_with_response(|ui| body(ui)).1
    }
}

#[inline(never)]
fn label_dyn<'u, 'a>(
    ui: &'u mut Ui<'a>,
    scale: (f32, u16, f32),
    color: u32,
    text: &dyn Display,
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

#[inline(always)]
pub fn label<'u, 'a>(
    ui: &'u mut Ui<'a>,
    scale: (f32, u16, f32),
    color: u32,
    text: impl Display,
) -> Element<'u, 'a, Text> {
    label_dyn(ui, scale, color, &text)
}

#[inline(always)]
pub fn metric_text<'u, 'a>(
    ui: &'u mut Ui<'a>,
    color: u32,
    text: impl Display,
) -> Element<'u, 'a, Text> {
    label_dyn(ui, type_scale::METRIC, color, &text).tabular_nums(true)
}

#[inline(always)]
pub fn mono_text<'u, 'a>(
    ui: &'u mut Ui<'a>,
    color: u32,
    text: impl Display,
) -> Element<'u, 'a, Text> {
    label_dyn(ui, type_scale::CODE, color, &text).mono()
}

#[inline(never)]
fn mono_chip_dyn(ui: &mut Ui<'_>, p: &Palette, text: &dyn Display) {
    let bg_alpha = if p.is_translucent() { 0.78 } else { 1.0 };
    ui.row()
        .px(6.0)
        .py(2.0)
        .rounded(size::COMPACT_CONTROL_RADIUS)
        .bg(c_alpha(p.surface_container_high, bg_alpha))
        .items_center()
        .show(|ui| {
            mono_text(ui, p.text_secondary, text).truncate();
        });
}

#[inline(always)]
pub fn mono_chip(ui: &mut Ui<'_>, p: &Palette, text: impl Display) {
    mono_chip_dyn(ui, p, &text);
}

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
                .show(|ui| {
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

pub fn hairline_h(ui: &mut Ui<'_>, p: &Palette) {
    ui.row().w_fill().h(1.0).bg(c(p.hairline));
}

pub fn hairline_v(ui: &mut Ui<'_>, p: &Palette) {
    ui.column().w(1.0).h_fill().bg(c(p.hairline));
}

pub fn section_divider(ui: &mut Ui<'_>, p: &Palette) {
    ui.column().w_fill().py(4.0).show(|ui| {
        hairline_h(ui, p);
    });
}

pub fn surface_card<'u, 'a>(ui: &'u mut Ui<'a>, p: &Palette) -> Container<'u, 'a> {
    let border_alpha = if p.is_translucent() { 0.80 } else { 1.0 };
    ui.column()
        .w_fill()
        .rounded(size::CARD_RADIUS)
        .bg(c_alpha(p.elevated, p.elevated_alpha))
        .border(1.0, c_alpha(p.hairline, border_alpha))
}

pub fn tonal_card<'u, 'a>(ui: &'u mut Ui<'a>, p: &Palette) -> Container<'u, 'a> {
    let alpha = if p.is_translucent() { 0.72 } else { 1.0 };
    ui.column()
        .w_fill()
        .rounded(size::CARD_RADIUS)
        .bg(c_alpha(p.surface_container, alpha))
}

pub fn tonal_section<'u, 'a>(ui: &'u mut Ui<'a>, p: &Palette) -> Container<'u, 'a> {
    tonal_card(ui, p)
}

#[inline(never)]
fn filter_chip_dyn(ui: &mut Ui<'_>, p: &Palette, text: &dyn Display, active: bool) -> Response {
    let hover_bg = state_layer_hover(p, active);
    let (_, resp) = ui
        .row()
        .h(30.0)
        .px(12.0)
        .gap(5.0)
        .rounded(size::COMPACT_TRACK_RADIUS)
        .items_center()
        .when(active, |r| {
            r.bg(c(p.primary_container)).border(
                1.0,
                c_alpha(p.accent, if p.is_dark() { 0.45 } else { 0.24 }),
            )
        })
        .when(!active, |r| {
            r.bg(c_alpha(p.elevated, p.elevated_alpha))
                .border(1.0, c(p.hairline))
                .hover(|s| s.bg(hover_bg))
        })
        .show_with_response(|ui| {
            if active {
                ui.icon(IconName::Check)
                    .size(12.0)
                    .text_color(c(p.on_primary_container));
            }
            label_dyn(
                ui,
                type_scale::SUB,
                if active {
                    p.on_primary_container
                } else {
                    p.text_secondary
                },
                text,
            )
            .font_weight(weight(if active { 600 } else { 500 }))
            .truncate();
        });
    pointer_on_hover(ui, &resp);
    resp
}

#[inline(always)]
pub fn filter_chip(ui: &mut Ui<'_>, p: &Palette, text: impl Display, active: bool) -> Response {
    filter_chip_dyn(ui, p, &text, active)
}

#[inline(never)]
fn banner_card_dyn(
    ui: &mut Ui<'_>,
    p: &Palette,
    status: Status,
    icon: IconName,
    message: &dyn Display,
    actions: &mut dyn FnMut(&mut Ui<'_>),
) {
    let fg = status_color(p, status);
    let bg = status_soft_bg(p, status);
    let border_alpha = if p.is_dark() { 0.36 } else { 0.22 };
    ui.row()
        .w_fill()
        .px(14.0)
        .py(10.0)
        .gap(12.0)
        .rounded(size::CARD_RADIUS)
        .bg(c(bg))
        .border(1.0, c_alpha(fg, border_alpha))
        .items_center()
        .justify_between()
        .show(|ui| {
            ui.row()
                .w_fill()
                .min_w(0.0)
                .items_center()
                .gap(9.0)
                .show(|ui| {
                    ui.icon(icon).size(15.0).text_color(c(fg));
                    label_dyn(ui, type_scale::SUB, p.text_primary, message).w_fill();
                });
            ui.row().items_center().gap(8.0).show(|ui| actions(ui));
        });
}

#[inline(always)]
pub fn banner_card(
    ui: &mut Ui<'_>,
    p: &Palette,
    status: Status,
    icon: IconName,
    message: impl Display,
    actions: impl FnOnce(&mut Ui<'_>),
) {
    banner_card_dyn(ui, p, status, icon, &message, &mut once_ui(actions));
}

#[inline(never)]
fn status_pill_dyn(ui: &mut Ui<'_>, p: &Palette, status: Status, text: &dyn Display) {
    let fg = status_color(p, status);
    let bg = status_soft_bg(p, status);
    ui.row()
        .px(9.0)
        .py(2.0)
        .rounded(size::COMPACT_TRACK_RADIUS)
        .bg(c(bg))
        .items_center()
        .gap(5.0)
        .show(|ui| {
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

#[inline(always)]
pub fn status_pill(ui: &mut Ui<'_>, p: &Palette, status: Status, text: impl Display) {
    status_pill_dyn(ui, p, status, &text);
}

#[inline(never)]
fn pill_box_dyn(
    ui: &mut Ui<'_>,
    bg: Color,
    fg: u32,
    text_size: f32,
    line_h: f32,
    font_w: u16,
    text: &dyn Display,
) {
    ui.row()
        .px(8.0)
        .py(2.0)
        .rounded(size::COMPACT_TRACK_RADIUS)
        .bg(bg)
        .items_center()
        .show(|ui| {
            ui.text(text)
                .text_size(text_size)
                .font_weight(weight(font_w))
                .line_height(line_h)
                .text_color(c(fg))
                .truncate();
        });
}

#[inline(always)]
pub fn info_pill(ui: &mut Ui<'_>, p: &Palette, text: impl Display) {
    pill_box_dyn(ui, c(p.info_soft), p.info, 11.5, 15.0, 600, &text);
}

#[inline(always)]
pub fn subtle_pill(ui: &mut Ui<'_>, p: &Palette, text: impl Display) {
    let bg_alpha = if p.is_translucent() { 0.78 } else { 1.0 };
    pill_box_dyn(
        ui,
        c_alpha(p.surface_container_high, bg_alpha),
        p.text_secondary,
        12.0,
        16.0,
        500,
        &text,
    );
}

pub fn scroll_column<'u, 'a>(ui: &'u mut Ui<'a>) -> Container<'u, 'a> {
    ui.scroll()
        .w_fill()
        .h_fill()
        .pb(32.0)
        .scrollbar(Scrollbar::Never)
}

pub fn bounded_scroll_box<'u, 'a>(ui: &'u mut Ui<'a>, max_h_px: f32) -> Container<'u, 'a> {
    ui.scroll()
        .w_fill()
        .max_h(max_h_px)
        .scrollbar(Scrollbar::Never)
}

pub fn padded_page<'u, 'a>(ui: &'u mut Ui<'a>) -> Container<'u, 'a> {
    ui.column()
        .w_fill()
        .h_fill()
        .max_w(size::CONTENT_MAX_W)
        .self_center()
        .pt(size::CONTENT_PAD.0)
        .px(size::CONTENT_PAD.1)
}

#[inline(always)]
pub fn page_header_bar(
    ui: &mut Ui<'_>,
    p: &Palette,
    title: impl Display,
    subtitle: Option<&str>,
    right: impl FnOnce(&mut Ui<'_>),
) {
    page_header_bar_with_title_slot(ui, p, title, subtitle, |_| {}, right);
}

#[inline(never)]
fn page_header_bar_dyn(
    ui: &mut Ui<'_>,
    p: &Palette,
    title: &dyn Display,
    subtitle: Option<&str>,
    title_slot: &mut dyn FnMut(&mut Ui<'_>),
    right: &mut dyn FnMut(&mut Ui<'_>),
) {
    ui.row()
        .w_fill()
        .pb(6.0)
        .items_center()
        .justify_between()
        .gap(16.0)
        .show(|ui| {
            ui.column().w_fill().min_w(0.0).gap(3.0).show(|ui| {
                ui.row().flex_wrap().items_center().gap(6.0).show(|ui| {
                    label_dyn(ui, type_scale::H1, p.text_primary, title);
                    title_slot(ui);
                });
                if let Some(sub) = subtitle {
                    label(ui, type_scale::SUB, p.text_secondary, sub).w_fill();
                }
            });
            ui.row().items_center().gap(8.0).show(|ui| right(ui));
        });
}

#[inline(always)]
pub fn page_header_bar_with_title_slot(
    ui: &mut Ui<'_>,
    p: &Palette,
    title: impl Display,
    subtitle: Option<&str>,
    title_slot: impl FnOnce(&mut Ui<'_>),
    right: impl FnOnce(&mut Ui<'_>),
) {
    page_header_bar_dyn(
        ui,
        p,
        &title,
        subtitle,
        &mut once_ui(title_slot),
        &mut once_ui(right),
    );
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModalSize {
    Compact,
    Standard,
    Wide,
    Detail,
}

impl ModalSize {
    pub const fn dimensions(self) -> (f32, f32) {
        match self {
            Self::Compact => (size::MODAL_COMPACT_W, 560.0),
            Self::Standard => (size::MODAL_STANDARD_W, 640.0),
            Self::Wide => (size::MODAL_WIDE_W, 680.0),
            Self::Detail => (size::MODAL_DETAIL_W, 740.0),
        }
    }
}

#[derive(Debug)]
#[must_use = "handle `should_close()` or `outside_clicked` so backdrop click / Escape dismisses the modal window"]
pub struct ModalWindowOutput<R> {
    pub inner: R,
    pub panel: Response,
    pub outside_clicked: bool,
    pub escape_pressed: bool,
}

impl<R> ModalWindowOutput<R> {
    #[inline]
    pub const fn should_close(&self) -> bool {
        self.outside_clicked || self.escape_pressed
    }
}

#[inline(never)]
fn modal_window_sized_dyn(
    ui: &mut Ui<'_>,
    p: &Palette,
    width: f32,
    max_height: f32,
    progress: f32,
    allow_escape: bool,
    body: &mut dyn FnMut(&mut Ui<'_>),
) -> (Response, bool, bool) {
    let offset_y = 8.0 * (1.0 - progress);
    let (win_w, win_h) = ui.window_size();
    let effective_w = if win_w > 0.0 {
        width.min((win_w - 64.0).max(360.0))
    } else {
        width
    };
    let effective_h = if win_h > 0.0 {
        max_height.min((win_h - 64.0).max(320.0))
    } else {
        max_height
    };
    let scrim = super::motion::modal_scrim(p, progress);
    let (blur, oy, shadow_col) = super::motion::overlay_shadow(p);
    let border_col = c(if p.is_dark() {
        p.border_strong
    } else {
        p.hairline
    });

    let (panel, scrim_resp) = ui
        .overlay(Place::Fill)
        .center()
        .p(32.0)
        .bg(scrim)
        .show_with_response_ret(|ui| {
            ui.column()
                .w(effective_w)
                .h(effective_h)
                .overflow_hidden()
                .rounded(size::DIALOG_RADIUS)
                .bg(c_alpha(p.elevated, p.elevated_alpha))
                .border(1.0, border_col)
                .shadow(blur, oy, shadow_col)
                .when(offset_y > 0.0, |c| c.offset(0.0, offset_y))
                .when(progress < 1.0, |c| c.opacity(progress))
                .show_with_response(|ui| body(ui))
                .1
        });
    let escape_pressed = allow_escape && ui.take_key(Key::Escape);
    (panel, scrim_resp.clicked(), escape_pressed)
}

#[inline(always)]
pub fn modal_window<R>(
    ui: &mut Ui<'_>,
    p: &Palette,
    modal_size: ModalSize,
    progress: f32,
    allow_escape: bool,
    body: impl FnOnce(&mut Ui<'_>) -> R,
) -> ModalWindowOutput<R> {
    let (w, max_h) = modal_size.dimensions();
    modal_window_sized(ui, p, w, max_h, progress, allow_escape, body)
}

#[inline(always)]
pub fn modal_window_sized<R>(
    ui: &mut Ui<'_>,
    p: &Palette,
    width: f32,
    max_height: f32,
    progress: f32,
    allow_escape: bool,
    body: impl FnOnce(&mut Ui<'_>) -> R,
) -> ModalWindowOutput<R> {
    let mut out = None;
    let (panel, outside_clicked, escape_pressed) = modal_window_sized_dyn(
        ui,
        p,
        width,
        max_height,
        progress,
        allow_escape,
        &mut once_ui(|ui| out = Some(body(ui))),
    );
    ModalWindowOutput {
        inner: out.expect("modal_window_sized executes body once"),
        panel,
        outside_clicked,
        escape_pressed,
    }
}

#[inline(never)]
fn modal_header_bar_dyn(
    ui: &mut Ui<'_>,
    p: &Palette,
    title: &dyn Display,
    subtitle: Option<&str>,
) -> Response {
    let mut close_resp: Option<Response> = None;
    ui.row()
        .w_fill()
        .px(20.0)
        .py(15.0)
        .items_center()
        .justify_between()
        .gap(12.0)
        .show(|ui| {
            ui.column().w_fill().min_w(0.0).gap(2.0).show(|ui| {
                label_dyn(ui, type_scale::GROUP, p.text_primary, title)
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
    close_resp.expect("modal_header_bar always renders close button")
}

#[inline(always)]
pub fn modal_header_bar(
    ui: &mut Ui<'_>,
    p: &Palette,
    title: impl Display,
    subtitle: Option<&str>,
) -> Response {
    modal_header_bar_dyn(ui, p, &title, subtitle)
}

#[inline(never)]
fn modal_footer_bar_dyn(ui: &mut Ui<'_>, p: &Palette, actions: &mut dyn FnMut(&mut Ui<'_>)) {
    hairline_h(ui, p);
    ui.row()
        .w_fill()
        .px(20.0)
        .py(12.0)
        .items_center()
        .justify_end()
        .gap(8.0)
        .show(|ui| actions(ui));
}

#[inline(always)]
pub fn modal_footer_bar(ui: &mut Ui<'_>, p: &Palette, actions: impl FnOnce(&mut Ui<'_>)) {
    modal_footer_bar_dyn(ui, p, &mut once_ui(actions));
}

#[inline(never)]
fn section_heading_dyn(
    ui: &mut Ui<'_>,
    p: &Palette,
    title: &dyn Display,
    right: &mut dyn FnMut(&mut Ui<'_>),
) {
    ui.row()
        .w_fill()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap(12.0)
        .show(|ui| {
            label_dyn(ui, type_scale::GROUP, p.text_primary, title);
            ui.row()
                .min_w(0.0)
                .flex_wrap()
                .items_center()
                .gap(8.0)
                .show(|ui| right(ui));
        });
}

#[inline(always)]
pub fn section_heading(
    ui: &mut Ui<'_>,
    p: &Palette,
    _icon: IconName,
    title: impl Display,
    right: impl FnOnce(&mut Ui<'_>),
) {
    section_heading_dyn(ui, p, &title, &mut once_ui(right));
}

#[inline(never)]
fn empty_state_card_dyn(
    ui: &mut Ui<'_>,
    p: &Palette,
    icon: IconName,
    title: &dyn Display,
    description: &dyn Display,
    action: &mut dyn FnMut(&mut Ui<'_>),
) {
    tonal_section(ui, p)
        .p(32.0)
        .items_center()
        .justify_center()
        .gap(10.0)
        .show(|ui| {
            ui.row()
                .size(40.0, 40.0)
                .rounded_full()
                .bg(c(p.surface_container_high))
                .center()
                .show(|ui| {
                    ui.icon(icon).size(18.0).text_color(c(p.text_secondary));
                });
            label_dyn(ui, type_scale::GROUP, p.text_primary, title);
            label_dyn(ui, type_scale::SUB, p.text_secondary, description);
            ui.row().pt(4.0).show(|ui| action(ui));
        });
}

#[inline(always)]
pub fn empty_state_card(
    ui: &mut Ui<'_>,
    p: &Palette,
    icon: IconName,
    title: impl Display,
    description: impl Display,
    action: impl FnOnce(&mut Ui<'_>),
) {
    empty_state_card_dyn(ui, p, icon, &title, &description, &mut once_ui(action));
}

#[inline(never)]
fn segmented_control_dyn<'s>(
    ui: &mut Ui<'_>,
    p: &Palette,
    len: usize,
    selected: usize,
    option_at: &'s dyn Fn(usize) -> &'s str,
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
        .show(|ui| {
            for i in 0..len {
                let opt = option_at(i);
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
                    .show_with_response(|ui| {
                        label(ui, type_scale::SUB, fg, opt)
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

#[inline(always)]
pub fn segmented_control<S: AsRef<str>>(
    ui: &mut Ui<'_>,
    p: &Palette,
    options: &[S],
    selected: usize,
) -> Option<usize> {
    segmented_control_dyn(ui, p, options.len(), selected, &|i| options[i].as_ref())
}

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

    #[derive(Default)]
    struct DrawerHarnessApp {
        open: bool,
        nested_open: bool,
        underlying_clicks: usize,
        inner_clicks: usize,
        open_btn_rect: Option<Rect>,
        under_btn_rect: Option<Rect>,
        panel_rect: Option<Rect>,
        inner_btn_rect: Option<Rect>,
    }

    impl App for DrawerHarnessApp {
        fn ui(&mut self, ui: &mut Ui<'_>) {
            let p = LIGHT;
            ui.column().fill().overflow_hidden().show(|ui| {
                ui.column().fill().p(24.0).gap(12.0).show(|ui| {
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
                    let modal = modal_window(ui, &p, ModalSize::Standard, 1.0, false, |ui| {
                        ui.column().fill().p(20.0).gap(12.0).show(|ui| {
                            let btn = ui.button("Inner Action").response();
                            self.inner_btn_rect = Some(btn.rect());
                            if btn.clicked() {
                                self.inner_clicks += 1;
                            }
                        });
                    });
                    self.panel_rect = Some(modal.panel.rect());
                    if modal.should_close() {
                        self.open = false;
                    }
                }

                if self.nested_open {
                    let nested = modal_window_sized(ui, &p, 520.0, 520.0, 1.0, false, |ui| {
                        ui.column().fill().p(20.0).show(|ui| {
                            label(ui, type_scale::BODY, p.text_primary, "Nested Modal");
                        });
                    });
                    if nested.should_close() {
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

    fn rect_mid(r: Rect) -> (f32, f32) {
        (r.x + r.w * 0.5, r.y + r.h * 0.5)
    }

    #[test]
    fn modal_window_dismisses_on_outside_click_and_guards_edges() {
        let mut target = Offscreen::new(1100.0, 720.0, 1.0).expect("offscreen target");
        let mut ctx = Context::new(Theme::light());
        let mut app = DrawerHarnessApp::default();

        ctx.frame(&mut target, &mut app);
        let open_rect = app.open_btn_rect.expect("open button rect");
        let under_rect = app.under_btn_rect.expect("underlying button rect");

        let (ox, oy) = rect_mid(open_rect);
        click_at(&mut ctx, &mut target, &mut app, ox, oy);
        assert!(app.open);
        let panel_rect = app.panel_rect.expect("panel rect");
        assert!((panel_rect.w - size::MODAL_STANDARD_W).abs() <= 1.0);
        let expected_x = (1100.0 - size::MODAL_STANDARD_W) * 0.5;
        assert!((panel_rect.x - expected_x).abs() <= 2.0);

        click_at(
            &mut ctx,
            &mut target,
            &mut app,
            panel_rect.x + panel_rect.w * 0.5,
            panel_rect.y + panel_rect.h * 0.8,
        );
        assert!(app.open);

        let (ix, iy) = rect_mid(app.inner_btn_rect.expect("inner button rect"));
        click_at(&mut ctx, &mut target, &mut app, ix, iy);
        assert!(app.open);
        assert_eq!(app.inner_clicks, 1);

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
        assert!(app.open);

        let (ux, uy) = rect_mid(under_rect);
        click_at(&mut ctx, &mut target, &mut app, ux, uy);
        assert!(!app.open);
        assert_eq!(app.underlying_clicks, 0);

        app.open = true;
        app.nested_open = true;
        ctx.frame(&mut target, &mut app);
        click_at(&mut ctx, &mut target, &mut app, 80.0, 300.0);
        assert!(!app.nested_open);
        assert!(app.open);
        click_at(&mut ctx, &mut target, &mut app, 80.0, 300.0);
        assert!(!app.open);
    }
}
