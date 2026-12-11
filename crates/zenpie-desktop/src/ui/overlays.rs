//! Shell 浮层：顶栏快捷外观浮层（14 套主题零滚动紧凑排列）、工作区切换浮层、命令面板与视觉几何测试。

mod palette;
#[cfg(test)]
mod visual_tests;
mod workspace_popover;

use gpui_kit::component::{Icon, IconName};

use super::components::{c, hairline_h, mono, scaled_rem, shadow_overlay, text, weight};
use super::motion::{TopbarPopoverSpec, presence_topbar_popover, state_layer_hover};
use super::*;
use crate::tokens::{
    AccentPreset, AppearanceMode, MAX_TEXT_SCALE, MIN_TEXT_SCALE, ThemePreset, fonts,
    format_text_scale, size, type_scale,
};

#[cfg(test)]
pub(in crate::ui) fn with_test_selector<E: InteractiveElement>(
    el: E,
    selector: impl Fn() -> String + 'static,
) -> E {
    el.debug_selector(selector)
}

#[cfg(not(test))]
pub(in crate::ui) fn with_test_selector<E>(el: E, _selector: impl Fn() -> String + 'static) -> E {
    el
}

impl ShellView {
    /// Floating centered Bubble Toast below the top bar (`TOAST_AUTO_DISMISS` = 3s).
    /// Outer wrapper leaves background clicks unobstructed; inner bubble card occludes hits.
    pub(in crate::ui) fn toast_bubble_overlay(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let live = self.live.as_ref()?;
        let msg = live
            .message
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())?;
        let p = *self.palette();
        let is_err = live.status == Status::Error;
        let dot_color = if is_err { p.error } else { p.ok };
        let border_color = if is_err { p.error } else { p.hairline };
        let fg = if is_err { p.error } else { p.text_primary };
        let hover_bg = state_layer_hover(&p, false);

        let bubble = with_test_selector(
            div()
                .occlude()
                .max_w(px(520.))
                .px(px(14.))
                .py(px(8.))
                .rounded_full()
                .bg(c(p.elevated).opacity(0.96))
                .border_1()
                .border_color(c(border_color))
                .shadow(shadow_overlay(&p))
                .flex()
                .items_center()
                .gap(px(8.))
                .child(
                    div()
                        .size(px(7.))
                        .flex_none()
                        .rounded_full()
                        .bg(c(dot_color)),
                )
                .child(
                    div().flex_1().min_w_0().child(
                        text(type_scale::SUB, fg, msg.to_string())
                            .font_weight(weight(500))
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .text_ellipsis(),
                    ),
                )
                .child(with_test_selector(
                    div()
                        .id("shell-toast-close")
                        .size(px(20.))
                        .flex_none()
                        .rounded_full()
                        .cursor_pointer()
                        .hover(move |d| d.bg(hover_bg))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            Icon::new(IconName::Close)
                                .size(px(12.))
                                .text_color(c(p.text_secondary)),
                        )
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            if let Some(live) = &mut this.live {
                                live.message = None;
                            }
                            this.toast_seq = this.toast_seq.wrapping_add(1);
                            this.toast_last_text = None;
                            this.toast_dismiss_task = None;
                            cx.notify();
                        })),
                    || "shell-toast-close".to_string(),
                )),
            || "shell-toast-bubble".to_string(),
        );

        Some(
            div()
                .absolute()
                .top(px(size::TOPBAR_H + 10.))
                .left_0()
                .right_0()
                .px(px(16.))
                .flex()
                .justify_center()
                .child(bubble)
                .into_any_element(),
        )
    }

    /// TopBar Quick Appearance Popover: zero-scroll 5×3 compact swatch grid (all 14 themes visible
    /// inside `960×640` minimum window), 10 circular accent dots, 7 font schemes, polarity & zoom.
    pub(in crate::ui) fn appearance_popover_overlay(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let p = *self.palette();
        let dark_preview = p.is_dark();

        let mode_options: Vec<String> = AppearanceMode::ALL
            .iter()
            .map(|m| m.label().to_string())
            .collect();
        let mode_idx = AppearanceMode::ALL
            .iter()
            .position(|&m| m == self.appearance_mode)
            .unwrap_or(1);

        let installed_fonts = self.installed_fonts.clone();
        let ui_font = self.ui_font.clone();
        let mono_font = self.mono_font.clone();
        let active_preset = self.theme_preset;
        let active_accent = self.accent;
        let text_scale = self.text_scale;
        let downloading_schemes: Vec<bool> = fonts::FontScheme::ALL
            .iter()
            .map(|&s| self.is_scheme_downloading(s))
            .collect();

        presence_topbar_popover(
            TopbarPopoverSpec {
                presence_id: "appearance-popover-presence",
                backdrop_id: "appearance-popover-backdrop",
                is_open: self.appearance_menu_open,
                align_end: true,
                horizontal_pad: 14.,
            },
            window,
            cx,
            |this, _: &ClickEvent, _, cx| {
                this.appearance_menu_open = false;
                cx.notify();
            },
            |_window, cx| {
                let mut theme_grid = div()
                    .id("quick-theme-grid")
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(px(5.));

                for row_presets in ThemePreset::ALL.chunks(5) {
                    let mut row = div().w_full().flex().gap(px(5.));
                    for &preset in row_presets {
                        let active = active_preset == preset;
                        let (shell_rgb, canvas_rgb, pill_rgb) = preset.preview_colors(dark_preview);
                        let preview_grad = preset.preview_gradient(dark_preview);
                        let hover_bg = state_layer_hover(&p, active);
                        let mut swatch = div()
                            .h(px(15.))
                            .w_full()
                            .rounded(px(4.))
                            .p(px(2.))
                            .border_1()
                            .border_color(c(p.hairline).opacity(0.55))
                            .flex()
                            .items_center()
                            .gap(px(2.));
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
                            .child(div().w(px(9.)).h(px(5.)).rounded_full().bg(c(pill_rgb)))
                            .child(div().flex_1().h_full().rounded(px(3.)).bg(c(canvas_rgb)));

                        let theme_key = preset.as_key();
                        let theme_card = div()
                            .id(SharedString::from(format!("quick-theme-{theme_key}")))
                            .flex_1()
                            .min_w_0()
                            .p(px(4.))
                            .rounded(px(size::COMPACT_TRACK_RADIUS))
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
                            .gap(px(3.))
                            .child(swatch)
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(2.))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .text_size(scaled_rem(10.5))
                                            .font_weight(weight(if active { 600 } else { 500 }))
                                            .line_height(scaled_rem(13.5))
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
                                                .size(px(9.5))
                                                .text_color(c(p.on_primary_container)),
                                        )
                                    }),
                            )
                            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                this.set_theme_preset(preset, window, cx);
                            }));
                        row = row.child(with_test_selector(theme_card, move || {
                            format!("quick-theme-{theme_key}")
                        }));
                    }
                    for _ in row_presets.len()..5 {
                        row = row.child(div().flex_1().min_w_0());
                    }
                    theme_grid = theme_grid.child(row);
                }

                let mut accent_row = div().flex().items_center().gap(px(5.));
                for &acc in AccentPreset::ALL {
                    let active = active_accent == acc;
                    accent_row = accent_row.child(
                        div()
                            .id(SharedString::from(format!("quick-accent-{}", acc.as_key())))
                            .size(px(20.))
                            .rounded_full()
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .justify_center()
                            .bg(c(acc.swatch()))
                            .when(active, |d| d.border_2().border_color(c(p.text_primary)))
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

                let mut font_scheme_row = div().flex().flex_wrap().items_center().gap(px(5.));
                for (s_idx, &scheme) in fonts::FontScheme::ALL.iter().enumerate() {
                    let active = scheme.matches(ui_font.as_deref(), mono_font.as_deref());
                    let downloading = downloading_schemes.get(s_idx).copied().unwrap_or(false);
                    let needs_download = super::font_store::missing_downloadables_for_scheme(
                        scheme,
                        &installed_fonts,
                    )
                    .is_ok_and(|list| !list.is_empty());
                    let hover_bg = state_layer_hover(&p, active);
                    let pill_family: SharedString = if super::font_store::is_font_installed(
                        &installed_fonts,
                        scheme.resolved_ui_font(),
                    ) {
                        scheme.resolved_ui_font().into()
                    } else {
                        fonts::default_ui_font().into()
                    };
                    font_scheme_row = font_scheme_row.child(
                        div()
                            .id(SharedString::from(format!(
                                "quick-font-scheme-{}",
                                scheme.as_key()
                            )))
                            .h(px(22.))
                            .px(px(8.))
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
                            .gap(px(3.))
                            .when(downloading, |d| {
                                d.child(Icon::new(IconName::Loader).size(px(10.)).text_color(c(
                                    if active {
                                        p.on_primary_container
                                    } else {
                                        p.accent_text
                                    },
                                )))
                            })
                            .when(!downloading && needs_download && !active, |d| {
                                d.child(
                                    Icon::new(IconName::ArrowDown)
                                        .size(px(10.))
                                        .text_color(c(p.accent_text)),
                                )
                            })
                            .child(
                                div()
                                    .font_family(pill_family)
                                    .text_size(scaled_rem(11.5))
                                    .font_weight(weight(if active { 600 } else { 500 }))
                                    .line_height(scaled_rem(15.))
                                    .text_color(c(if active {
                                        p.on_primary_container
                                    } else {
                                        p.text_primary
                                    }))
                                    .whitespace_nowrap()
                                    .child(if downloading {
                                        "下载中…"
                                    } else {
                                        scheme.label()
                                    }),
                            )
                            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                this.select_font_scheme(scheme, window, cx);
                            })),
                    );
                }

                let can_zoom_out = text_scale > MIN_TEXT_SCALE + 0.001;
                let can_zoom_in = text_scale < MAX_TEXT_SCALE - 0.001;
                with_test_selector(div(), || "appearance-popover-card".to_string())
                    .w(px(416.))
                    .p(px(12.))
                    .rounded(px(size::SHEET_RADIUS))
                    .bg(c(p.elevated).opacity(p.elevated_alpha))
                    .border_1()
                    .border_color(c(p.border_strong))
                    .shadow(shadow_overlay(&p))
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(text(type_scale::GROUP, p.text_primary, "外观与配色"))
                            .child(
                                div()
                                    .id("quick-appearance-more")
                                    .px(px(8.))
                                    .py(px(2.))
                                    .rounded(px(size::COMPACT_CONTROL_RADIUS))
                                    .cursor_pointer()
                                    .hover(|d| d.bg(state_layer_hover(&p, false)))
                                    .child(text(type_scale::SUB, p.accent_text(), "全部设置 →"))
                                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                        this.appearance_menu_open = false;
                                        this.goto(PageId::Settings(SettingsSection::Appearance));
                                        cx.notify();
                                    })),
                            ),
                    )
                    .child(self.segmented(
                        "quick-appearance-mode",
                        &mode_options,
                        mode_idx,
                        |this, idx, window, cx| {
                            if let Some(&mode) = AppearanceMode::ALL.get(idx) {
                                this.set_appearance_mode(mode, window, cx);
                            }
                        },
                        cx,
                    ))
                    .child(theme_grid)
                    .child(hairline_h(&p))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.))
                            .child(text(type_scale::SUB, p.text_secondary, "强调色"))
                            .child(accent_row),
                    )
                    .child(hairline_h(&p))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(5.))
                            .child(text(type_scale::SUB, p.text_secondary, "字体方案"))
                            .child(font_scheme_row),
                    )
                    .child(hairline_h(&p))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(text(type_scale::SUB, p.text_secondary, "文字缩放"))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(5.))
                                    .child(
                                        div()
                                            .id("quick-zoom-out")
                                            .size(px(24.))
                                            .rounded(px(size::COMPACT_CONTROL_RADIUS))
                                            .bg(c(p.surface_container_high))
                                            .when(can_zoom_out, |d| {
                                                d.cursor_pointer()
                                                    .hover(|h| h.bg(state_layer_hover(&p, false)))
                                            })
                                            .when(!can_zoom_out, |d| d.opacity(0.45))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .child(
                                                Icon::new(IconName::Minus)
                                                    .size(px(12.))
                                                    .text_color(c(p.text_primary)),
                                            )
                                            .on_click(cx.listener(
                                                |this, _: &ClickEvent, window, cx| {
                                                    this.step_zoom(-1, window, cx);
                                                },
                                            )),
                                    )
                                    .child(
                                        div()
                                            .id("quick-zoom-reset")
                                            .px(px(9.))
                                            .h(px(24.))
                                            .rounded(px(size::COMPACT_CONTROL_RADIUS))
                                            .bg(c(p.surface_container))
                                            .cursor_pointer()
                                            .hover(|h| h.bg(state_layer_hover(&p, false)))
                                            .flex()
                                            .items_center()
                                            .child(mono(
                                                p.text_primary,
                                                format_text_scale(text_scale),
                                                cx,
                                            ))
                                            .on_click(cx.listener(
                                                |this, _: &ClickEvent, window, cx| {
                                                    this.set_text_scale(1.0, window, cx);
                                                },
                                            )),
                                    )
                                    .child(
                                        div()
                                            .id("quick-zoom-in")
                                            .size(px(24.))
                                            .rounded(px(size::COMPACT_CONTROL_RADIUS))
                                            .bg(c(p.surface_container_high))
                                            .when(can_zoom_in, |d| {
                                                d.cursor_pointer()
                                                    .hover(|h| h.bg(state_layer_hover(&p, false)))
                                            })
                                            .when(!can_zoom_in, |d| d.opacity(0.45))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .child(
                                                Icon::new(IconName::Plus)
                                                    .size(px(12.))
                                                    .text_color(c(p.text_primary)),
                                            )
                                            .on_click(cx.listener(
                                                |this, _: &ClickEvent, window, cx| {
                                                    this.step_zoom(1, window, cx);
                                                },
                                            )),
                                    ),
                            ),
                    )
            },
        )
    }
}
