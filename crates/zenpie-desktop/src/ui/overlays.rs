//! Shell 浮层：右上角 3 秒自动消失悬浮 Toast、顶栏快捷外观浮层（14 套主题一屏无滚动）、
//! 工作区切换浮层与 `Ctrl/Cmd+K` 命令面板。

mod palette;
#[cfg(test)]
mod visual_tests;
mod workspace_popover;

use cpui::{Align, Edges, Response, Side, ToastPosition, Ui};
use cpui_icons::IconName;

use super::components::{
    c, c_alpha, gradient_from_spec, hairline_h, label, mono_text, pointer_on_hover,
    segmented_control, state_layer_hover, weight,
};
use super::theme_sync::font_scheme_preview_kind;
use super::{ShellView, TOAST_AUTO_DISMISS, font_store};
use crate::shell::{PageId, SettingsSection};
use crate::tokens::{
    AccentPreset, AppearanceMode, MAX_TEXT_SCALE, MIN_TEXT_SCALE, ThemePreset, fonts,
    format_text_scale, size, type_scale,
};

impl ShellView {
    /// Configure CPUI's floating toast slot at top-right (below TopBar) and flush queued toasts
    /// with 3s auto-dismiss (`TOAST_AUTO_DISMISS`).
    pub(in crate::ui) fn flush_toasts(&mut self, ui: &mut Ui<'_>) {
        ui.set_toast_position(ToastPosition::TopRight);
        ui.set_toast_insets(Edges {
            top: size::TOPBAR_H,
            ..Edges::default()
        });
        for (msg, is_error) in self.pending_toasts.drain(..) {
            let toast = ui.toast(msg).duration(TOAST_AUTO_DISMISS);
            if is_error {
                let _ = toast.danger();
            } else {
                let _ = toast.success();
            }
        }
    }

    /// TopBar Quick Appearance Popover anchored to `trigger`: zero-scroll compact swatch grid
    /// showing polarity-matched themes, 10 circular accent dots, 6 curated font schemes, and zoom.
    pub(in crate::ui) fn appearance_popover_for(&mut self, ui: &mut Ui<'_>, trigger: &Response) {
        let p = *self.palette();
        let dark_preview = p.is_dark();
        let active_ui_font = self.active_ui_font_kind();
        let mode_options: Vec<&str> = AppearanceMode::ALL.iter().map(|m| m.label()).collect();
        let mode_idx = AppearanceMode::ALL
            .iter()
            .position(|&m| m == self.appearance_mode)
            .unwrap_or(1);

        let mut picked_mode: Option<AppearanceMode> = None;
        let mut picked_preset: Option<ThemePreset> = None;
        let mut picked_accent: Option<AccentPreset> = None;
        let mut picked_scheme: Option<fonts::FontScheme> = None;
        let mut zoom_delta: Option<i8> = None;
        let mut zoom_reset = false;
        let mut goto_appearance = false;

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

        ui.popover(trigger)
            .side(Side::Bottom)
            .align(Align::End)
            .w(416.0)
            .children(|ui| {
                ui.column()
                    .w_fill()
                    .font(active_ui_font)
                    .gap(8.0)
                    .children(|ui| {
                        // Header row
                        ui.row()
                            .w_fill()
                            .items_center()
                            .justify_between()
                            .children(|ui| {
                                label(ui, type_scale::GROUP, p.text_primary, "外观与配色");
                                let hover_bg = state_layer_hover(&p, false);
                                let (_, more_resp) = ui
                                    .row()
                                    .px(8.0)
                                    .py(2.0)
                                    .rounded(size::COMPACT_CONTROL_RADIUS)
                                    .hover(|s| s.bg(hover_bg))
                                    .children_with_response(|ui| {
                                        label(ui, type_scale::SUB, p.accent_text(), "全部设置 →");
                                    });
                                pointer_on_hover(ui, &more_resp);
                                if more_resp.clicked() {
                                    goto_appearance = true;
                                    ui.close_popover();
                                }
                            });

                        // Polarity segmented toggle
                        if let Some(idx) = segmented_control(ui, &p, &mode_options, mode_idx)
                            && let Some(&mode) = AppearanceMode::ALL.get(idx)
                        {
                            picked_mode = Some(mode);
                        }

                        // Polarity-aligned compact zero-scroll swatch rows (5 solid/frosted + 4 gradients)
                        let solid_presets: &[ThemePreset] = if dark_preview {
                            &[
                                ThemePreset::GraphiteDark,
                                ThemePreset::GoogleDark,
                                ThemePreset::EspressoDark,
                                ThemePreset::MidnightNord,
                                ThemePreset::FrostedObsidian,
                            ]
                        } else {
                            &[
                                ThemePreset::GraphiteLight,
                                ThemePreset::GoogleLight,
                                ThemePreset::WarmPaper,
                                ThemePreset::NordicFrost,
                                ThemePreset::FrostedLight,
                            ]
                        };
                        let gradient_presets: &[ThemePreset] = &[
                            ThemePreset::AuroraGlass,
                            ThemePreset::MistGradient,
                            ThemePreset::SunsetGlass,
                            ThemePreset::SakuraGlass,
                        ];

                        for (cols, group) in [(5u32, solid_presets), (4u32, gradient_presets)] {
                            ui.grid_cols(cols)
                                .w_fill()
                                .gap(5.0)
                                .items_stretch()
                                .children(|ui| {
                                    for &preset in group {
                                        let active = active_preset == preset;
                                        let (shell_rgb, canvas_rgb, pill_rgb) =
                                            preset.preview_colors(dark_preview);
                                        let preview_grad = preset.preview_gradient(dark_preview);
                                        let hover_bg = state_layer_hover(&p, active);

                                        let (_, resp) = ui
                                            .column()
                                            .w_fill()
                                            .p(4.0)
                                            .gap(3.0)
                                            .rounded(size::COMPACT_TRACK_RADIUS)
                                            .bg(c(if active {
                                                p.primary_container
                                            } else {
                                                p.surface_container
                                            }))
                                            .border(
                                                1.0,
                                                c(if active { p.accent } else { p.hairline }),
                                            )
                                            .hover(|s| s.bg(hover_bg))
                                            .children_with_response(|ui| {
                                                ui.row()
                                                    .w_fill()
                                                    .h(16.0)
                                                    .p(2.0)
                                                    .gap(2.0)
                                                    .rounded(4.0)
                                                    .items_center()
                                                    .border(1.0, c_alpha(p.hairline, 0.55))
                                                    .when_some(preview_grad, |r, grad| {
                                                        r.bg_gradient(gradient_from_spec(grad))
                                                    })
                                                    .when(preview_grad.is_none(), |r| {
                                                        r.bg(c(shell_rgb))
                                                    })
                                                    .children(|ui| {
                                                        ui.row()
                                                            .size(9.0, 5.0)
                                                            .rounded_full()
                                                            .bg(c(pill_rgb));
                                                        ui.row()
                                                            .w_fill()
                                                            .h_fill()
                                                            .rounded(3.0)
                                                            .bg(c(canvas_rgb));
                                                    });

                                                ui.row()
                                                    .w_fill()
                                                    .items_center()
                                                    .justify_between()
                                                    .gap(2.0)
                                                    .children(|ui| {
                                                        ui.text(preset.label())
                                                            .w_fill()
                                                            .text_size(10.5)
                                                            .font_weight(weight(if active {
                                                                600
                                                            } else {
                                                                500
                                                            }))
                                                            .line_height(14.0)
                                                            .text_color(c(if active {
                                                                p.on_primary_container
                                                            } else {
                                                                p.text_primary
                                                            }))
                                                            .truncate();
                                                        if active {
                                                            ui.icon(IconName::Check)
                                                                .size(9.5)
                                                                .text_color(c(
                                                                    p.on_primary_container
                                                                ));
                                                        }
                                                    });
                                            });
                                        pointer_on_hover(ui, &resp);
                                        if resp.clicked() {
                                            picked_preset = Some(preset);
                                        }
                                    }
                                });
                        }

                        hairline_h(ui, &p);

                        // 10 circular accent dots
                        ui.row()
                            .w_fill()
                            .items_center()
                            .justify_between()
                            .gap(8.0)
                            .children(|ui| {
                                label(ui, type_scale::SUB, p.text_secondary, "强调色");
                                ui.row().items_center().gap(5.0).children(|ui| {
                                    for &acc in AccentPreset::ALL {
                                        let active = active_accent == acc;
                                        let (_, resp) = ui
                                            .row()
                                            .size(20.0, 20.0)
                                            .rounded_full()
                                            .bg(c(acc.swatch()))
                                            .when(active, |r| r.border(2.0, c(p.text_primary)))
                                            .center()
                                            .children_with_response(|ui| {
                                                if active {
                                                    ui.icon(IconName::Check)
                                                        .size(10.0)
                                                        .text_color(c(0xFFFFFF));
                                                }
                                            });
                                        pointer_on_hover(ui, &resp);
                                        if resp.clicked() {
                                            picked_accent = Some(acc);
                                        }
                                    }
                                });
                            });

                        hairline_h(ui, &p);

                        // 6 curated FontScheme quick pills (`系统默认` first)
                        ui.column().w_fill().gap(5.0).children(|ui| {
                            label(ui, type_scale::SUB, p.text_secondary, "字体方案");
                            ui.flow().w_fill().gap(5.0).children(|ui| {
                                for (s_idx, &scheme) in fonts::FontScheme::ALL.iter().enumerate() {
                                    let active =
                                        scheme.matches(ui_font.as_deref(), mono_font.as_deref());
                                    let downloading =
                                        downloading_schemes.get(s_idx).copied().unwrap_or(false);
                                    let needs_download =
                                        font_store::missing_downloadables_for_scheme(
                                            scheme,
                                            &installed_fonts,
                                        )
                                        .is_ok_and(|list| !list.is_empty());
                                    let hover_bg = state_layer_hover(&p, active);

                                    let (_, resp) = ui
                                        .row()
                                        .h(22.0)
                                        .px(8.0)
                                        .gap(3.0)
                                        .items_center()
                                        .rounded(size::COMPACT_CONTROL_RADIUS)
                                        .bg(c(if active {
                                            p.primary_container
                                        } else {
                                            p.surface_container_high
                                        }))
                                        .hover(|s| s.bg(hover_bg))
                                        .children_with_response(|ui| {
                                            if downloading {
                                                ui.icon(IconName::Loader).size(10.0).text_color(c(
                                                    if active {
                                                        p.on_primary_container
                                                    } else {
                                                        p.accent_text
                                                    },
                                                ));
                                            } else if needs_download && !active {
                                                ui.icon(IconName::ArrowDown)
                                                    .size(10.0)
                                                    .text_color(c(p.accent_text));
                                            }
                                            ui.text(if downloading {
                                                "下载中…"
                                            } else {
                                                scheme.label()
                                            })
                                            .font(font_scheme_preview_kind(scheme))
                                            .text_size(11.5)
                                            .font_weight(weight(if active { 600 } else { 500 }))
                                            .line_height(15.0)
                                            .text_color(c(if active {
                                                p.on_primary_container
                                            } else {
                                                p.text_primary
                                            }))
                                            .truncate();
                                        });
                                    pointer_on_hover(ui, &resp);
                                    if resp.clicked() {
                                        picked_scheme = Some(scheme);
                                    }
                                }
                            });
                        });

                        hairline_h(ui, &p);

                        // Text scale - / 100% / +
                        let can_zoom_out = text_scale > MIN_TEXT_SCALE + 0.001;
                        let can_zoom_in = text_scale < MAX_TEXT_SCALE - 0.001;
                        let hover_bg = state_layer_hover(&p, false);
                        ui.row()
                            .w_fill()
                            .items_center()
                            .justify_between()
                            .children(|ui| {
                                label(ui, type_scale::SUB, p.text_secondary, "文字缩放");
                                ui.row().items_center().gap(5.0).children(|ui| {
                                    let (_, out_resp) = ui
                                        .row()
                                        .size(24.0, 24.0)
                                        .rounded(size::COMPACT_CONTROL_RADIUS)
                                        .bg(c(p.surface_container_high))
                                        .when(can_zoom_out, |r| r.hover(|s| s.bg(hover_bg)))
                                        .when(!can_zoom_out, |r| r.opacity(0.45))
                                        .center()
                                        .children_with_response(|ui| {
                                            ui.icon(IconName::Minus)
                                                .size(12.0)
                                                .text_color(c(p.text_primary));
                                        });
                                    if can_zoom_out {
                                        pointer_on_hover(ui, &out_resp);
                                        if out_resp.clicked() {
                                            zoom_delta = Some(-1);
                                        }
                                    }

                                    let (_, reset_resp) = ui
                                        .row()
                                        .h(24.0)
                                        .px(9.0)
                                        .rounded(size::COMPACT_CONTROL_RADIUS)
                                        .bg(c(p.surface_container))
                                        .hover(|s| s.bg(hover_bg))
                                        .center()
                                        .children_with_response(|ui| {
                                            mono_text(
                                                ui,
                                                p.text_primary,
                                                format_text_scale(text_scale),
                                            );
                                        });
                                    pointer_on_hover(ui, &reset_resp);
                                    if reset_resp.clicked() {
                                        zoom_reset = true;
                                    }

                                    let (_, in_resp) = ui
                                        .row()
                                        .size(24.0, 24.0)
                                        .rounded(size::COMPACT_CONTROL_RADIUS)
                                        .bg(c(p.surface_container_high))
                                        .when(can_zoom_in, |r| r.hover(|s| s.bg(hover_bg)))
                                        .when(!can_zoom_in, |r| r.opacity(0.45))
                                        .center()
                                        .children_with_response(|ui| {
                                            ui.icon(IconName::Plus)
                                                .size(12.0)
                                                .text_color(c(p.text_primary));
                                        });
                                    if can_zoom_in {
                                        pointer_on_hover(ui, &in_resp);
                                        if in_resp.clicked() {
                                            zoom_delta = Some(1);
                                        }
                                    }
                                });
                            });
                    });
            });

        if goto_appearance {
            self.goto(PageId::Settings(SettingsSection::Appearance));
        }
        if let Some(mode) = picked_mode {
            self.set_appearance_mode(mode, ui);
        }
        if let Some(preset) = picked_preset {
            self.set_theme_preset(preset, ui);
        }
        if let Some(acc) = picked_accent {
            self.set_accent(acc, ui);
        }
        if let Some(scheme) = picked_scheme {
            self.select_font_scheme(scheme, ui);
        }
        if let Some(delta) = zoom_delta {
            self.step_zoom(delta, ui);
        }
        if zoom_reset {
            self.set_text_scale(1.0, ui);
        }
    }
}
