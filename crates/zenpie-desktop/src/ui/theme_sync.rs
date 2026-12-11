//! 主题极性、Material 3 / 石墨色板同步引擎与「设置 -> 外观与字体」面板。

use gpui_kit::component::{Theme, ThemeMode as KitThemeMode, ThemeTokens};

use super::components::{c, mono, scaled_rem, scroll_column, text, tonal_section, weight};
use super::font_store;
use super::motion::state_layer_hover;
use super::*;
use crate::tokens::{
    AccentPreset, AppearanceMode, DEFAULT_TEXT_SCALE, Palette, TEXT_SCALE_STEPS, ThemeMode,
    ThemePreset, WindowBackdrop, clamp_text_scale, fonts, format_text_scale, type_scale,
};

/// Map pure-data [`WindowBackdrop`] to GPUI's native [`WindowBackgroundAppearance`].
pub fn window_background_appearance(backdrop: WindowBackdrop) -> WindowBackgroundAppearance {
    match backdrop {
        WindowBackdrop::Opaque => WindowBackgroundAppearance::Opaque,
        WindowBackdrop::Transparent => WindowBackgroundAppearance::Transparent,
        WindowBackdrop::Mica => {
            #[cfg(windows)]
            {
                WindowBackgroundAppearance::MicaBackdrop
            }
            #[cfg(not(windows))]
            {
                WindowBackgroundAppearance::Blurred
            }
        }
        WindowBackdrop::MicaAlt => {
            #[cfg(windows)]
            {
                WindowBackgroundAppearance::MicaAltBackdrop
            }
            #[cfg(not(windows))]
            {
                WindowBackgroundAppearance::Blurred
            }
        }
        WindowBackdrop::Blurred => WindowBackgroundAppearance::Blurred,
    }
}

/// Legacy compatibility entry point called by `main.rs` before the window opens.
pub fn apply_theme(mode: ThemeMode, window: Option<&mut Window>, cx: &mut App) {
    apply_theme_spec(mode.palette(), None, None, DEFAULT_TEXT_SCALE, window, cx);
}

/// Authoritative theme, font family, text scale, and native backdrop synchronization.
pub fn apply_theme_spec(
    p: &Palette,
    ui_font: Option<&str>,
    mono_font: Option<&str>,
    text_scale: f32,
    mut window: Option<&mut Window>,
    cx: &mut App,
) {
    let dark_mode = p.is_dark();
    let kit_mode = if dark_mode {
        KitThemeMode::Dark
    } else {
        KitThemeMode::Light
    };
    let scale = clamp_text_scale(text_scale);

    if Theme::global(cx).mode != kit_mode {
        Theme::change(kit_mode, window.as_deref_mut(), cx);
    }

    if let Some(win) = window {
        win.set_background_appearance(window_background_appearance(p.backdrop));
        win.set_rem_size(px(16.0 * scale));
    }

    let ui_family = fonts::resolve_ui_font(ui_font);
    let mono_family = fonts::resolve_mono_font(mono_font);
    let on_primary = c(p.on_primary);

    let theme = Theme::global_mut(cx);
    theme.font_family = ui_family.into();
    theme.mono_font_family = mono_family.into();
    theme.font_size = px(type_scale::BODY.0 * scale);
    theme.mono_font_size = px(type_scale::CODE.0 * scale);
    theme.radius = px(size::COMPACT_TRACK_RADIUS);
    theme.radius_lg = px(size::CARD_RADIUS);

    // Canvas & ink
    theme.background = c(p.canvas).opacity(p.canvas_alpha);
    theme.foreground = c(p.text_primary);
    theme.muted = c(p.surface_container);
    theme.muted_foreground = c(p.text_secondary);
    theme.border = c(p.hairline);
    theme.input = c(p.border_strong);
    theme.ring = c(p.accent);
    theme.caret = c(p.accent);
    theme.selection = c(p.accent).opacity(if dark_mode { 0.28 } else { 0.20 });

    // Popovers, chrome, titlebar & lists
    theme.popover = c(p.elevated).opacity(p.elevated_alpha);
    theme.popover_foreground = c(p.text_primary);
    theme.sidebar = c(p.sidebar).opacity(p.shell_alpha);
    theme.sidebar_foreground = c(p.text_primary);
    theme.sidebar_border = c(p.hairline);
    theme.sidebar_accent = c(p.primary_container);
    theme.sidebar_accent_foreground = c(p.on_primary_container);
    theme.sidebar_primary = c(p.accent);
    theme.sidebar_primary_foreground = on_primary;
    theme.title_bar = c(p.sidebar).opacity(p.shell_alpha);
    theme.title_bar_border = Hsla::transparent_black();
    theme.colors.list = c(p.canvas);
    theme.list_even = c(p.surface_container);
    theme.list_head = c(p.surface_container_high);
    theme.list_hover = c(p.hover);
    theme.list_active = c(p.primary_container);
    theme.list_active_border = c(p.accent);
    theme.group_box = c(p.surface_container);
    theme.group_box_foreground = c(p.text_primary);
    theme.overlay = Hsla::black().opacity(if dark_mode { 0.48 } else { 0.24 });
    theme.skeleton = c(p.surface_container_high);

    // Primary interactive accent
    theme.primary = c(p.accent);
    theme.primary_hover = c(p.accent_hover);
    theme.primary_active = c(p.accent_active);
    theme.primary_foreground = on_primary;
    theme.button_primary = c(p.accent);
    theme.button_primary_hover = c(p.accent_hover);
    theme.button_primary_active = c(p.accent_active);
    theme.button_primary_foreground = on_primary;

    // Default / secondary / ghost controls
    theme.button = c(p.elevated);
    theme.button_hover = c(p.hover);
    theme.button_active = c(p.surface_container_high);
    theme.button_foreground = c(p.text_primary);
    theme.secondary = c(p.surface_container_high);
    theme.secondary_hover = c(p.hover);
    theme.secondary_active = c(p.border_strong);
    theme.secondary_foreground = c(p.text_primary);
    theme.button_secondary = c(p.surface_container_high);
    theme.button_secondary_hover = c(p.hover);
    theme.button_secondary_active = c(p.border_strong);
    theme.button_secondary_foreground = c(p.text_primary);

    // State-layer hover wash
    theme.accent = c(p.hover);
    theme.accent_foreground = c(p.text_primary);

    // Semantic statuses (with dedicated high-contrast white/ink foregrounds so Graphite dark never
    // puts dark `on_primary` ink on saturated red/green buttons)
    let white_fg = c(0xFFFFFF);
    let dark_fg = c(0x18181B);
    theme.danger = c(p.error);
    theme.danger_hover = c(p.error).opacity(0.88);
    theme.danger_active = c(p.error).opacity(0.76);
    theme.danger_foreground = if dark_mode { dark_fg } else { white_fg };
    theme.button_danger = c(p.error);
    theme.button_danger_hover = c(p.error).opacity(0.88);
    theme.button_danger_active = c(p.error).opacity(0.76);
    theme.button_danger_foreground = if dark_mode { dark_fg } else { white_fg };

    theme.warning = c(p.warn);
    theme.warning_hover = c(p.warn).opacity(0.88);
    theme.warning_active = c(p.warn).opacity(0.76);
    theme.warning_foreground = if dark_mode { dark_fg } else { white_fg };
    theme.button_warning = c(p.warn);
    theme.button_warning_hover = c(p.warn).opacity(0.88);
    theme.button_warning_active = c(p.warn).opacity(0.76);
    theme.button_warning_foreground = if dark_mode { dark_fg } else { white_fg };

    theme.success = c(p.ok);
    theme.success_hover = c(p.ok).opacity(0.88);
    theme.success_active = c(p.ok).opacity(0.76);
    theme.success_foreground = if dark_mode { dark_fg } else { white_fg };
    theme.button_success = c(p.ok);
    theme.button_success_hover = c(p.ok).opacity(0.88);
    theme.button_success_active = c(p.ok).opacity(0.76);
    theme.button_success_foreground = if dark_mode { dark_fg } else { white_fg };

    theme.info = c(p.info);
    theme.info_hover = c(p.info).opacity(0.88);
    theme.info_active = c(p.info).opacity(0.76);
    theme.info_foreground = if dark_mode { dark_fg } else { white_fg };
    theme.button_info = c(p.info);
    theme.button_info_hover = c(p.info).opacity(0.88);
    theme.button_info_active = c(p.info).opacity(0.76);
    theme.button_info_foreground = if dark_mode { dark_fg } else { white_fg };

    theme.link = c(p.accent_text);
    theme.link_hover = c(p.accent_text).opacity(0.84);
    theme.link_active = c(p.accent);

    // Switches, scrollbars, segmented TabBar tokens & tables
    theme.switch = c(p.border_strong);
    theme.switch_thumb = c(0xFFFFFF);
    theme.scrollbar = Hsla::transparent_black();
    theme.scrollbar_thumb = Hsla::transparent_black();
    theme.scrollbar_thumb_hover = Hsla::transparent_black();
    theme.tab = c(p.sidebar);
    theme.tab_bar = c(p.sidebar);
    theme.tab_bar_segmented = c(p.segment_track);
    theme.tab_active = c(p.segment_thumb);
    theme.tab_foreground = c(p.text_secondary);
    theme.tab_active_foreground = c(p.text_primary);
    theme.table = c(p.canvas);
    theme.table_head = c(p.surface_container_high);
    theme.table_head_foreground = c(p.text_secondary);
    theme.table_hover = c(p.hover);
    theme.table_row_border = c(p.hairline);

    theme.tokens = ThemeTokens::from(&theme.colors);
}

impl ShellView {
    /// Compact Appearance & Typography settings panel (`Settings -> 外观与字体`).
    ///
    /// Fits all 14 themes (7×2 grid), 10 accents, 7 font schemes, live preview, text scale, and
    /// interface switches cleanly inside a `960×640` viewport without scrolling.
    #[inline(never)]
    pub(in crate::ui) fn live_appearance_settings(&self, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette();
        let dark_preview = p.is_dark();

        let mode_options: Vec<String> = AppearanceMode::ALL
            .iter()
            .map(|m| m.label().to_string())
            .collect();
        let mode_idx = AppearanceMode::ALL
            .iter()
            .position(|&m| m == self.appearance_mode)
            .unwrap_or(1);

        let mut theme_grid = div().w_full().flex().flex_col().gap(px(8.));
        for row_presets in ThemePreset::ALL.chunks(7) {
            let mut row = div().w_full().flex().gap(px(7.));
            for &preset in row_presets {
                let active = self.theme_preset == preset;
                let (shell_rgb, canvas_rgb, pill_rgb) = preset.preview_colors(dark_preview);
                let preview_grad = preset.preview_gradient(dark_preview);
                let hover_bg = state_layer_hover(p, active);
                let mut swatch = div()
                    .h(px(22.))
                    .w_full()
                    .rounded(px(6.))
                    .p(px(2.5))
                    .border_1()
                    .border_color(c(p.hairline).opacity(0.6))
                    .flex()
                    .items_center()
                    .gap(px(3.));
                if let Some(grad) = preview_grad {
                    swatch = swatch.bg(linear_gradient(
                        grad.angle_deg,
                        linear_color_stop(c(grad.start_rgb), 0.0),
                        linear_color_stop(c(grad.end_rgb), 1.0),
                    ));
                } else {
                    swatch = swatch.bg(c(shell_rgb));
                }
                swatch = swatch
                    .child(div().w(px(14.)).h(px(6.)).rounded_full().bg(c(pill_rgb)))
                    .child(div().flex_1().h_full().rounded(px(4.)).bg(c(canvas_rgb)));

                row = row.child(
                    div()
                        .id(SharedString::from(format!(
                            "settings-theme-{}",
                            preset.as_key()
                        )))
                        .flex_1()
                        .min_w_0()
                        .p(px(6.))
                        .rounded(px(size::CARD_RADIUS))
                        .cursor_pointer()
                        .bg(if active {
                            c(p.primary_container)
                        } else {
                            c(p.surface_container)
                        })
                        .border_1()
                        .border_color(if active { c(p.accent) } else { c(p.hairline) })
                        .hover(move |d| d.bg(hover_bg))
                        .flex()
                        .flex_col()
                        .gap(px(5.))
                        .child(swatch)
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(px(3.))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .text_size(scaled_rem(11.5))
                                        .font_weight(weight(if active { 600 } else { 500 }))
                                        .line_height(scaled_rem(15.))
                                        .text_color(c(if active {
                                            p.on_primary_container
                                        } else {
                                            p.text_primary
                                        }))
                                        .whitespace_nowrap()
                                        .overflow_hidden()
                                        .text_ellipsis()
                                        .child(preset.label()),
                                )
                                .when(active, |d| {
                                    d.child(
                                        Icon::new(IconName::Check)
                                            .size(px(11.))
                                            .text_color(c(p.on_primary_container)),
                                    )
                                }),
                        )
                        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                            this.set_theme_preset(preset, window, cx);
                        })),
                );
            }
            theme_grid = theme_grid.child(row);
        }

        let mut accent_dots = div().flex().items_center().gap(px(5.));
        for &acc in AccentPreset::ALL {
            let active = self.accent == acc;
            accent_dots = accent_dots.child(
                div()
                    .id(SharedString::from(format!(
                        "settings-accent-{}",
                        acc.as_key()
                    )))
                    .size(px(20.))
                    .rounded_full()
                    .cursor_pointer()
                    .bg(c(acc.swatch()))
                    .when(active, |d| d.border_2().border_color(c(p.text_primary)))
                    .flex()
                    .items_center()
                    .justify_center()
                    .when(active, |d| {
                        d.child(
                            Icon::new(IconName::Check)
                                .size(px(10.))
                                .text_color(c(0xFFFFFF)),
                        )
                    })
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        this.set_accent(acc, window, cx);
                    })),
            );
        }
        accent_dots = accent_dots.child(
            div()
                .ml(px(3.))
                .px(px(7.))
                .py(px(1.))
                .rounded_full()
                .bg(c(p.surface_container_high))
                .text_size(scaled_rem(11.))
                .font_weight(weight(500))
                .text_color(c(p.text_secondary))
                .whitespace_nowrap()
                .child(self.accent.label()),
        );

        let scale_options: Vec<String> = TEXT_SCALE_STEPS
            .iter()
            .map(|&s| format_text_scale(s))
            .collect();
        let scale_idx = TEXT_SCALE_STEPS
            .iter()
            .enumerate()
            .min_by(|(_, a), (_, b)| {
                (*a - self.text_scale)
                    .abs()
                    .total_cmp(&(*b - self.text_scale).abs())
            })
            .map_or(1, |(i, _)| i);

        let mut font_scheme_grid = div().w_full().flex().flex_col().gap(px(7.));
        for row_schemes in fonts::FontScheme::ALL.chunks(4) {
            let mut row = div().w_full().flex().gap(px(8.));
            for &scheme in row_schemes {
                let active = scheme.matches(self.ui_font.as_deref(), self.mono_font.as_deref());
                let downloading = self.is_scheme_downloading(scheme);
                let needs_download =
                    font_store::missing_downloadables_for_scheme(scheme, &self.installed_fonts)
                        .is_ok_and(|list| !list.is_empty());
                let hover_bg = state_layer_hover(p, active);
                let ui_preview_family: SharedString = if font_store::is_font_installed(
                    &self.installed_fonts,
                    scheme.resolved_ui_font(),
                ) {
                    scheme.resolved_ui_font().into()
                } else {
                    fonts::default_ui_font().into()
                };
                let meta_tag = if downloading {
                    "下载中…"
                } else if needs_download {
                    "点击下载"
                } else if scheme.is_downloadable_scheme() {
                    "已就绪"
                } else {
                    "系统内置"
                };
                let trailing_icon: Option<AnyElement> = if active {
                    Some(
                        Icon::new(IconName::Check)
                            .size(px(13.))
                            .text_color(c(p.on_primary_container))
                            .into_any_element(),
                    )
                } else if downloading {
                    Some(
                        Icon::new(IconName::Loader)
                            .size(px(12.))
                            .text_color(c(p.accent_text))
                            .into_any_element(),
                    )
                } else if needs_download {
                    Some(
                        Icon::new(IconName::ArrowDown)
                            .size(px(12.))
                            .text_color(c(p.accent_text))
                            .into_any_element(),
                    )
                } else {
                    None
                };

                row = row.child(
                    div()
                        .id(SharedString::from(format!(
                            "settings-font-scheme-{}",
                            scheme.as_key()
                        )))
                        .flex_1()
                        .min_w_0()
                        .h(px(42.))
                        .px(px(8.))
                        .rounded(px(size::CARD_RADIUS))
                        .cursor_pointer()
                        .bg(if active {
                            c(p.primary_container)
                        } else {
                            c(p.surface_container)
                        })
                        .border_1()
                        .border_color(if active { c(p.accent) } else { c(p.hairline) })
                        .hover(move |d| d.bg(hover_bg))
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(
                            div()
                                .flex_none()
                                .size(px(26.))
                                .rounded(px(size::CONTROL_RADIUS))
                                .bg(if active {
                                    c(p.canvas).opacity(if p.is_dark() { 0.35 } else { 0.78 })
                                } else {
                                    c(p.surface_container_high)
                                })
                                .flex()
                                .items_center()
                                .justify_center()
                                .font_family(ui_preview_family)
                                .text_size(scaled_rem(12.5))
                                .font_weight(weight(600))
                                .text_color(c(if active {
                                    p.on_primary_container
                                } else {
                                    p.text_primary
                                }))
                                .child("Aa"),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(px(1.))
                                .child(
                                    div()
                                        .text_size(scaled_rem(12.))
                                        .font_weight(weight(if active { 600 } else { 500 }))
                                        .line_height(scaled_rem(15.))
                                        .text_color(c(if active {
                                            p.on_primary_container
                                        } else {
                                            p.text_primary
                                        }))
                                        .whitespace_nowrap()
                                        .overflow_hidden()
                                        .text_ellipsis()
                                        .child(scheme.label()),
                                )
                                .child(
                                    div()
                                        .text_size(scaled_rem(10.5))
                                        .line_height(scaled_rem(13.))
                                        .text_color(c(if active {
                                            p.on_primary_container
                                        } else if needs_download || downloading {
                                            p.accent_text
                                        } else {
                                            p.text_tertiary
                                        }))
                                        .whitespace_nowrap()
                                        .overflow_hidden()
                                        .text_ellipsis()
                                        .child(meta_tag),
                                ),
                        )
                        .when_some(trailing_icon, |d, ic| d.child(ic))
                        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                            this.select_font_scheme(scheme, window, cx);
                        })),
                );
            }
            for _ in row_schemes.len()..4 {
                row = row.child(div().flex_1().min_w_0());
            }
            font_scheme_grid = font_scheme_grid.child(row);
        }

        let custom_fonts_drawer = self.render_custom_fonts_drawer(p, cx);
        let custom_toggle_hover = state_layer_hover(p, false);
        let custom_expanded = self.custom_fonts_expanded;

        let live_preview_strip = div()
            .w_full()
            .px(px(10.))
            .py(px(6.))
            .rounded(px(size::COMPACT_TRACK_RADIUS))
            .bg(c(p.surface_container))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(12.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(scaled_rem(12.5))
                    .font_weight(weight(500))
                    .text_color(c(p.text_primary))
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .text_ellipsis()
                    .child("Aa 简体中文 0123 · Ctrl/Cmd + / - / 0 随时缩放"),
            )
            .child(mono(p.accent_text, "claude-sonnet-4 · 128K", cx).flex_none());

        let centered = div()
            .debug_selector(|| "appearance-page-content".to_string())
            .flex_shrink_0()
            .w_full()
            .max_w(px(860.))
            .mx_auto()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(
                div()
                    .flex()
                    .items_baseline()
                    .gap(px(10.))
                    .child(text(type_scale::H1, p.text_primary, "外观与字体"))
                    .child(text(
                        type_scale::SUB,
                        p.text_secondary,
                        "主题风格、强调色、字体方案与界面偏好",
                    )),
            )
            .child(
                tonal_section(p)
                    .flex_shrink_0()
                    .p(px(12.))
                    .gap(px(10.))
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .justify_between()
                            .gap(px(10.))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(10.))
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(6.))
                                            .child(
                                                Icon::new(IconName::Palette)
                                                    .size(px(14.))
                                                    .text_color(c(p.text_secondary)),
                                            )
                                            .child(text(
                                                type_scale::GROUP,
                                                p.text_primary,
                                                "外观与配色",
                                            )),
                                    )
                                    .child(self.segmented(
                                        "settings-appearance-mode",
                                        &mode_options,
                                        mode_idx,
                                        |this, idx, window, cx| {
                                            if let Some(&mode) = AppearanceMode::ALL.get(idx) {
                                                this.set_appearance_mode(mode, window, cx);
                                            }
                                        },
                                        cx,
                                    )),
                            )
                            .child(accent_dots),
                    )
                    .child(theme_grid),
            )
            .child(
                tonal_section(p)
                    .flex_shrink_0()
                    .p(px(12.))
                    .gap(px(9.))
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .justify_between()
                            .gap(px(10.))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(10.))
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(6.))
                                            .child(
                                                Icon::new(IconName::ALargeSmall)
                                                    .size(px(14.))
                                                    .text_color(c(p.text_secondary)),
                                            )
                                            .child(text(
                                                type_scale::GROUP,
                                                p.text_primary,
                                                "字体与缩放",
                                            )),
                                    )
                                    .child(self.segmented(
                                        "settings-text-scale",
                                        &scale_options,
                                        scale_idx,
                                        |this, idx, window, cx| {
                                            if let Some(&scale) = TEXT_SCALE_STEPS.get(idx) {
                                                this.set_text_scale(scale, window, cx);
                                            }
                                        },
                                        cx,
                                    )),
                            )
                            .child(
                                div()
                                    .id("settings-toggle-custom-fonts")
                                    .h(px(26.))
                                    .px(px(10.))
                                    .rounded(px(size::COMPACT_CONTROL_RADIUS))
                                    .bg(c(p.surface_container_high))
                                    .hover(move |d| d.bg(custom_toggle_hover))
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .gap(px(4.))
                                    .child(text(
                                        type_scale::SUB,
                                        p.text_secondary,
                                        if custom_expanded {
                                            "收起自定义"
                                        } else {
                                            "自定义字体"
                                        },
                                    ))
                                    .child(
                                        Icon::new(if custom_expanded {
                                            IconName::ChevronUp
                                        } else {
                                            IconName::ChevronDown
                                        })
                                        .size(px(12.))
                                        .text_color(c(p.text_secondary)),
                                    )
                                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                        this.custom_fonts_expanded = !this.custom_fonts_expanded;
                                        cx.notify();
                                    })),
                            ),
                    )
                    .child(font_scheme_grid)
                    .when_some(self.font_download_error.clone(), |col, err| {
                        col.child(text(type_scale::SUB, p.error, err))
                    })
                    .child(live_preview_strip)
                    .when_some(custom_fonts_drawer, |col, drawer| col.child(drawer)),
            )
            .child(
                tonal_section(p)
                    .flex_shrink_0()
                    .px(px(14.))
                    .py(px(10.))
                    .flex_row()
                    .items_center()
                    .gap(px(16.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(10.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .child(text(type_scale::BODY, p.text_primary, "减弱界面动效"))
                                    .child(text(
                                        type_scale::SUB,
                                        p.text_secondary,
                                        "关闭页面与浮层过渡动画",
                                    )),
                            )
                            .child(
                                Switch::new("settings-reduce-motion")
                                    .checked(self.reduce_motion)
                                    .on_click(cx.listener(|this, checked: &bool, _, cx| {
                                        this.set_reduce_motion(*checked, cx);
                                    })),
                            ),
                    )
                    .child(div().w(px(1.)).h(px(28.)).bg(c(p.hairline)))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(10.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .child(text(type_scale::BODY, p.text_primary, "隐私模式"))
                                    .child(text(
                                        type_scale::SUB,
                                        p.text_secondary,
                                        "遮罩账号邮箱与敏感密钥备注",
                                    )),
                            )
                            .child(
                                Switch::new("settings-hide-accounts")
                                    .checked(self.hide_accounts)
                                    .on_click(cx.listener(|this, checked: &bool, _, cx| {
                                        this.hide_accounts = *checked;
                                        this.persist_prefs();
                                        cx.notify();
                                    })),
                            ),
                    ),
            );

        self.padded()
            .child(
                scroll_column("live-appearance-scroll")
                    .pb(px(16.))
                    .child(centered),
            )
            .into_any_element()
    }

    fn render_font_preset_chips(&self, is_mono: bool, cx: &mut Context<Self>) -> Div {
        let p = self.palette();
        let (id_prefix, presets, cur_font, fallback_family) = if is_mono {
            (
                "settings-mono-font",
                fonts::MONO_PRESETS,
                self.mono_font.as_deref().unwrap_or(""),
                fonts::default_mono_font(),
            )
        } else {
            (
                "settings-ui-font",
                fonts::UI_PRESETS,
                self.ui_font.as_deref().unwrap_or(""),
                fonts::default_ui_font(),
            )
        };
        let visible = font_store::filter_visible_presets(presets, &self.installed_fonts);
        let mut row = div().flex().flex_wrap().gap(px(6.));
        for (val, label, availability) in visible {
            let active = cur_font == val;
            let downloading = !val.is_empty() && self.is_font_downloading(val);
            let is_downloadable =
                matches!(availability, font_store::FontAvailability::Downloadable(_));
            let hover_bg = state_layer_hover(p, active);
            let chip_family: SharedString = if val.is_empty() || is_downloadable {
                fallback_family.into()
            } else {
                val.into()
            };
            let next_font = (!val.is_empty()).then(|| val.to_string());
            row = row.child(
                div()
                    .id(SharedString::from(format!(
                        "{id_prefix}-{}",
                        if val.is_empty() { "default" } else { val }
                    )))
                    .h(px(26.))
                    .px(px(10.))
                    .rounded(px(size::COMPACT_CONTROL_RADIUS))
                    .cursor_pointer()
                    .bg(if active {
                        c(p.primary_container)
                    } else {
                        c(p.surface_container_high)
                    })
                    .hover(move |d| d.bg(hover_bg))
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .when(downloading, |d| {
                        d.child(
                            Icon::new(IconName::Loader)
                                .size(px(11.))
                                .text_color(c(p.accent_text)),
                        )
                    })
                    .when(!downloading && is_downloadable, |d| {
                        d.child(
                            Icon::new(IconName::ArrowDown)
                                .size(px(11.))
                                .text_color(c(p.accent_text)),
                        )
                    })
                    .child(
                        div()
                            .font_family(chip_family)
                            .text_size(scaled_rem(11.5))
                            .font_weight(weight(if active { 600 } else { 400 }))
                            .text_color(c(if active {
                                p.on_primary_container
                            } else {
                                p.text_primary
                            }))
                            .whitespace_nowrap()
                            .child(label),
                    )
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        if is_mono {
                            this.select_mono_font(next_font.clone(), window, cx);
                        } else {
                            this.select_ui_font(next_font.clone(), window, cx);
                        }
                    })),
            );
        }
        row
    }

    fn render_custom_fonts_drawer(&self, p: &Palette, cx: &mut Context<Self>) -> Option<Div> {
        if !self.custom_fonts_expanded {
            return None;
        }
        let ui_font_row = self.render_font_preset_chips(false, cx);
        let mono_font_row = self.render_font_preset_chips(true, cx);

        Some(
            div()
                .pt(px(8.))
                .border_t_1()
                .border_color(c(p.hairline))
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(5.))
                        .child(text(type_scale::SUB, p.text_secondary, "界面字体"))
                        .child(ui_font_row),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(5.))
                        .child(text(type_scale::SUB, p.text_secondary, "等宽字体"))
                        .child(mono_font_row),
                ),
        )
    }
}
