//! 「设置 -> 外观与字体」面板布局与组件渲染。

use cpui::{FontKind, Ui};
use cpui_icons::IconName;

use super::font_scheme_preview_kind;
use crate::pages::Status;
use crate::tokens::{
    AccentPreset, AppearanceMode, Palette, TEXT_SCALE_STEPS, ThemePreset, fonts, format_text_scale,
    size, type_scale,
};
use crate::ui::components::{
    c, c_alpha, gradient_from_spec, label, padded_page, pointer_on_hover, scroll_column,
    segmented_control, state_layer_hover, status_pill, tonal_section, weight,
};
use crate::ui::{ShellView, font_store};

fn polarity_solid_presets(dark: bool) -> &'static [ThemePreset] {
    if dark {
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
    }
}

const GRADIENT_PRESETS: &[ThemePreset] = &[
    ThemePreset::AuroraGlass,
    ThemePreset::MistGradient,
    ThemePreset::SunsetGlass,
    ThemePreset::SakuraGlass,
];

fn render_theme_preset_card(
    ui: &mut Ui<'_>,
    p: &Palette,
    preset: ThemePreset,
    active: bool,
    dark_preview: bool,
) -> bool {
    let (shell_rgb, canvas_rgb, pill_rgb) = preset.preview_colors(dark_preview);
    let preview_grad = preset.preview_gradient(dark_preview);
    let hover_bg = state_layer_hover(p, active);

    let (_, resp) = ui
        .column()
        .w_fill()
        .p(6.0)
        .gap(4.0)
        .rounded(size::CARD_RADIUS)
        .bg(c(if active {
            p.primary_container
        } else {
            p.surface_container_low
        }))
        .border(1.0, c(if active { p.accent } else { p.hairline }))
        .hover(|s| s.bg(hover_bg))
        .children_with_response(|ui| {
            // Refined mini app-window preview capsule (sidebar rail + rounded workspace sheet)
            ui.row()
                .w_fill()
                .h(30.0)
                .rounded(6.0)
                .p(3.0)
                .gap(3.0)
                .items_center()
                .border(1.0, c_alpha(p.hairline, 0.55))
                .when_some(preview_grad, |r, grad| {
                    r.bg_gradient(gradient_from_spec(grad))
                })
                .when(preview_grad.is_none(), |r| r.bg(c(shell_rgb)))
                .children(|ui| {
                    ui.column()
                        .w(24.0)
                        .h_fill()
                        .p(3.0)
                        .gap(3.0)
                        .justify_center()
                        .children(|ui| {
                            ui.row().w_fill().h(4.0).rounded_full().bg(c(pill_rgb));
                            ui.row()
                                .w(12.0)
                                .h(3.5)
                                .rounded_full()
                                .bg(c_alpha(pill_rgb, 0.62));
                        });
                    ui.column()
                        .w_fill()
                        .h_fill()
                        .p(4.0)
                        .gap(3.0)
                        .rounded(4.5)
                        .bg(c(canvas_rgb))
                        .children(|ui| {
                            ui.row()
                                .w(28.0)
                                .h(4.0)
                                .rounded_full()
                                .bg(c_alpha(pill_rgb, 0.85));
                            ui.row()
                                .w_fill()
                                .h(3.5)
                                .rounded_full()
                                .bg(c_alpha(pill_rgb, 0.42));
                        });
                });

            ui.column().w_fill().gap(1.5).children(|ui| {
                ui.row()
                    .w_fill()
                    .items_center()
                    .justify_between()
                    .gap(4.0)
                    .children(|ui| {
                        ui.text(preset.label())
                            .w_fill()
                            .text_size(12.5)
                            .font_weight(weight(if active { 600 } else { 500 }))
                            .line_height(16.5)
                            .text_color(c(if active {
                                p.on_primary_container
                            } else {
                                p.text_primary
                            }))
                            .truncate();
                        if active {
                            ui.icon(IconName::Check)
                                .size(12.0)
                                .text_color(c(p.on_primary_container));
                        }
                    });
                ui.text(preset.subtitle())
                    .w_fill()
                    .text_size(10.5)
                    .line_height(13.5)
                    .text_color(c(if active {
                        p.on_primary_container
                    } else {
                        p.text_tertiary
                    }))
                    .truncate();
            });
        });
    pointer_on_hover(ui, &resp);
    resp.clicked()
}

struct AppearanceActions {
    picked_mode: Option<AppearanceMode>,
    picked_preset: Option<ThemePreset>,
    picked_accent: Option<AccentPreset>,
    picked_scale: Option<f32>,
    picked_scheme: Option<fonts::FontScheme>,
    picked_ui_font: Option<Option<String>>,
    picked_mono_font: Option<Option<String>>,
    reset_defaults: bool,
    reduce_motion: bool,
    hide_accounts: bool,
}

struct LivePreviewSpec<'a> {
    ui_kind: FontKind,
    mono_kind: FontKind,
    ui_label: &'a str,
    mono_label: &'a str,
    scale_label: &'a str,
}

impl ShellView {
    /// Appearance & Typography settings panel (`Settings -> 外观与字体`).
    ///
    /// Organizes polarity-matched presets (5 solid/frosted + 4 dual-polarity gradients), 10 accents,
    /// 6 curated font schemes (`3 × 2` balanced grid starting with explicit `系统默认`), always-visible
    /// UI & Monospace fine-tuning pickers, rich 2-column live typography/code preview card, and
    /// interface switches into a balanced full-height desktop view.
    pub(in crate::ui) fn live_appearance_settings(&mut self, ui: &mut Ui<'_>) {
        let p = *self.palette();
        let dark_preview = p.is_dark();

        let mode_options: Vec<&str> = AppearanceMode::ALL.iter().map(|m| m.label()).collect();
        let mode_idx = AppearanceMode::ALL
            .iter()
            .position(|&m| m == self.appearance_mode)
            .unwrap_or(1);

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

        let mut act = AppearanceActions {
            picked_mode: None,
            picked_preset: None,
            picked_accent: None,
            picked_scale: None,
            picked_scheme: None,
            picked_ui_font: None,
            picked_mono_font: None,
            reset_defaults: false,
            reduce_motion: self.reduce_motion,
            hide_accounts: self.hide_accounts,
        };

        let solid_presets = polarity_solid_presets(dark_preview);
        let solid_group_label = match self.appearance_mode {
            AppearanceMode::System => {
                if dark_preview {
                    "当前深色外观 · 经典与磨砂（5 · 跟随系统自动切换）"
                } else {
                    "当前浅色外观 · 经典与磨砂（5 · 跟随系统自动切换）"
                }
            }
            AppearanceMode::Dark => "深色外观 · 经典与磨砂（5）",
            AppearanceMode::Light => "浅色外观 · 经典与磨砂（5）",
        };
        let active_ui_label = fonts::display_ui_font(self.ui_font.as_deref());
        let active_mono_label = fonts::display_mono_font(self.mono_font.as_deref());
        let active_ui_kind = self.active_ui_font_kind();
        let active_mono_kind = self.active_mono_font_kind();
        let fonts_live = self.fonts_applied_live();
        let customized = self.is_appearance_customized();
        let scale_label = format_text_scale(self.text_scale);

        padded_page(ui).children(|ui| {
            scroll_column(ui).pb(12.0).children(|ui| {
                ui.column().w_fill().items_center().children(|ui| {
                    ui.column().w_fill().max_w(1180.0).gap(10.0).children(|ui| {
                        // Header bar with active summary + conditional one-click reset
                        ui.row()
                            .w_fill()
                            .items_center()
                            .justify_between()
                            .gap(12.0)
                            .children(|ui| {
                                ui.row().items_baseline().gap(12.0).children(|ui| {
                                    label(ui, type_scale::H1, p.text_primary, "外观与字体");
                                    label(
                                        ui,
                                        type_scale::SUB,
                                        p.text_secondary,
                                        "主题风格、强调色、界面与等宽字体，所选方案实时生效",
                                    );
                                });
                                ui.row().items_center().gap(8.0).children(|ui| {
                                    ui.row()
                                        .h(26.0)
                                        .px(10.0)
                                        .rounded_full()
                                        .bg(c(p.surface_container))
                                        .border(1.0, c(p.hairline))
                                        .items_center()
                                        .gap(6.0)
                                        .children(|ui| {
                                            ui.icon(IconName::Type)
                                                .size(12.0)
                                                .text_color(c(p.text_secondary));
                                            ui.text(format_args!(
                                                "{active_ui_label} · {scale_label}"
                                            ))
                                            .text_size(11.5)
                                            .font_medium()
                                            .line_height(15.0)
                                            .text_color(c(p.text_secondary))
                                            .truncate();
                                        });
                                    if customized {
                                        let reset_hover = state_layer_hover(&p, false);
                                        let (_, reset_resp) = ui
                                            .row()
                                            .h(26.0)
                                            .px(10.0)
                                            .rounded(size::COMPACT_CONTROL_RADIUS)
                                            .bg(c(p.surface_container_high))
                                            .hover(|s| s.bg(reset_hover))
                                            .items_center()
                                            .gap(4.0)
                                            .children_with_response(|ui| {
                                                ui.icon(IconName::Sync)
                                                    .size(11.5)
                                                    .text_color(c(p.text_secondary));
                                                ui.text("恢复默认")
                                                    .text_size(11.5)
                                                    .font_medium()
                                                    .line_height(15.0)
                                                    .text_color(c(p.text_primary))
                                                    .truncate();
                                            });
                                        pointer_on_hover(ui, &reset_resp);
                                        if reset_resp.clicked() {
                                            act.reset_defaults = true;
                                        }
                                    }
                                });
                            });

                        // Section 1: Polarity + Accents + Polarity-grouped Presets
                        tonal_section(ui, &p).p(13.0).gap(8.0).children(|ui| {
                            ui.row()
                                .w_fill()
                                .flex_wrap()
                                .items_center()
                                .justify_between()
                                .gap(12.0)
                                .children(|ui| {
                                    ui.row().items_center().gap(12.0).children(|ui| {
                                        ui.row().items_center().gap(6.0).children(|ui| {
                                            ui.icon(IconName::Palette)
                                                .size(15.0)
                                                .text_color(c(p.text_secondary));
                                            label(
                                                ui,
                                                type_scale::GROUP,
                                                p.text_primary,
                                                "外观与配色",
                                            );
                                        });
                                        if let Some(idx) =
                                            segmented_control(ui, &p, &mode_options, mode_idx)
                                            && let Some(&mode) = AppearanceMode::ALL.get(idx)
                                        {
                                            act.picked_mode = Some(mode);
                                        }
                                    });

                                    // 10 circular accent dots + active label
                                    ui.row().items_center().gap(6.0).children(|ui| {
                                        for &acc in AccentPreset::ALL {
                                            let active = self.accent == acc;
                                            let (_, resp) = ui
                                                .row()
                                                .size(22.0, 22.0)
                                                .rounded_full()
                                                .bg(c(acc.swatch()))
                                                .when(active, |r| r.border(2.0, c(p.text_primary)))
                                                .center()
                                                .children_with_response(|ui| {
                                                    if active {
                                                        ui.icon(IconName::Check)
                                                            .size(11.0)
                                                            .text_color(c(0xFFFFFF));
                                                    }
                                                });
                                            pointer_on_hover(ui, &resp);
                                            if resp.clicked() {
                                                act.picked_accent = Some(acc);
                                            }
                                        }
                                        ui.row()
                                            .ml(4.0)
                                            .px(9.0)
                                            .py(3.0)
                                            .rounded_full()
                                            .bg(c(p.surface_container_high))
                                            .items_center()
                                            .children(|ui| {
                                                ui.text(self.accent.label())
                                                    .text_size(11.5)
                                                    .font_medium()
                                                    .line_height(15.0)
                                                    .text_color(c(p.text_secondary))
                                                    .truncate();
                                            });
                                    });
                                });

                            // Row 1: 5 polarity-matched solid/frosted presets
                            ui.column().w_fill().gap(6.0).children(|ui| {
                                label(ui, type_scale::CAPTION, p.text_tertiary, solid_group_label);
                                ui.grid_cols(5)
                                    .w_fill()
                                    .gap(10.0)
                                    .items_stretch()
                                    .children(|ui| {
                                        for &preset in solid_presets {
                                            let active = self.theme_preset == preset;
                                            if render_theme_preset_card(
                                                ui,
                                                &p,
                                                preset,
                                                active,
                                                dark_preview,
                                            ) {
                                                act.picked_preset = Some(preset);
                                            }
                                        }
                                    });
                            });

                            // Row 2: 4 dual-polarity ambient gradient presets
                            ui.column().w_fill().gap(6.0).children(|ui| {
                                label(
                                    ui,
                                    type_scale::CAPTION,
                                    p.text_tertiary,
                                    "光影渐变（4 · 自动适配当前深浅色外观）",
                                );
                                ui.grid_cols(4)
                                    .w_fill()
                                    .gap(10.0)
                                    .items_stretch()
                                    .children(|ui| {
                                        for &preset in GRADIENT_PRESETS {
                                            let active = self.theme_preset == preset;
                                            if render_theme_preset_card(
                                                ui,
                                                &p,
                                                preset,
                                                active,
                                                dark_preview,
                                            ) {
                                                act.picked_preset = Some(preset);
                                            }
                                        }
                                    });
                            });
                        });

                        // Section 2: Typography, Curated Font Schemes, Pickers & Rich Live Preview
                        tonal_section(ui, &p).p(13.0).gap(9.0).children(|ui| {
                            ui.row()
                                .w_fill()
                                .flex_wrap()
                                .items_center()
                                .justify_between()
                                .gap(12.0)
                                .children(|ui| {
                                    ui.row().items_center().gap(12.0).children(|ui| {
                                        ui.row().items_center().gap(6.0).children(|ui| {
                                            ui.icon(IconName::Type)
                                                .size(15.0)
                                                .text_color(c(p.text_secondary));
                                            label(
                                                ui,
                                                type_scale::GROUP,
                                                p.text_primary,
                                                "字体与排版",
                                            );
                                        });
                                        if let Some(idx) =
                                            segmented_control(ui, &p, &scale_options, scale_idx)
                                            && let Some(&scale) = TEXT_SCALE_STEPS.get(idx)
                                        {
                                            act.picked_scale = Some(scale);
                                        }
                                    });

                                    if fonts_live {
                                        status_pill(ui, &p, Status::Ok, "切换实时生效");
                                    } else {
                                        status_pill(ui, &p, Status::Warn, "重启应用后生效");
                                    }
                                });

                            // 6 balanced FontScheme cards (`3 × 2` grid, explicit `系统默认` first)
                            ui.column().w_fill().gap(8.0).children(|ui| {
                                for chunk in fonts::FontScheme::ALL.chunks(3) {
                                    ui.row().w_fill().gap(10.0).items_stretch().children(|ui| {
                                        for &scheme in chunk {
                                            if self.render_font_scheme_card(ui, &p, scheme) {
                                                act.picked_scheme = Some(scheme);
                                            }
                                        }
                                    });
                                }
                            });

                            if let Some(err) = &self.font_download_error {
                                label(ui, type_scale::SUB, p.error, err);
                            } else if let Some(notice) = &self.font_restart_notice {
                                label(ui, type_scale::CAPTION, p.warn, notice);
                            }

                            // Always-visible 2-column UI & Monospace fine-tuning pickers
                            ui.row().w_fill().gap(10.0).items_stretch().children(|ui| {
                                if let Some(choice) = self.render_font_picker_panel(ui, &p, false) {
                                    act.picked_ui_font = Some(choice);
                                }
                                if let Some(choice) = self.render_font_picker_panel(ui, &p, true) {
                                    act.picked_mono_font = Some(choice);
                                }
                            });

                            // Rich 2-column Live Typography & Code Preview Card
                            self.render_live_typography_preview(
                                ui,
                                &p,
                                &LivePreviewSpec {
                                    ui_kind: active_ui_kind,
                                    mono_kind: active_mono_kind,
                                    ui_label: &active_ui_label,
                                    mono_label: &active_mono_label,
                                    scale_label: &scale_label,
                                },
                            );
                        });

                        // Section 3: Motion & Privacy switches
                        tonal_section(ui, &p)
                            .px(16.0)
                            .py(10.0)
                            .flex_row()
                            .items_center()
                            .gap(20.0)
                            .children(|ui| {
                                ui.row()
                                    .w_fill()
                                    .items_center()
                                    .justify_between()
                                    .gap(12.0)
                                    .children(|ui| {
                                        ui.column().w_fill().gap(2.0).children(|ui| {
                                            label(
                                                ui,
                                                type_scale::BODY,
                                                p.text_primary,
                                                "减弱界面动效",
                                            );
                                            label(
                                                ui,
                                                type_scale::SUB,
                                                p.text_secondary,
                                                "关闭页面与浮层过渡动画",
                                            );
                                        });
                                        ui.switch(&mut act.reduce_motion, "");
                                    });
                                ui.column().w(1.0).h(32.0).bg(c(p.hairline));
                                ui.row()
                                    .w_fill()
                                    .items_center()
                                    .justify_between()
                                    .gap(12.0)
                                    .children(|ui| {
                                        ui.column().w_fill().gap(2.0).children(|ui| {
                                            label(ui, type_scale::BODY, p.text_primary, "隐私模式");
                                            label(
                                                ui,
                                                type_scale::SUB,
                                                p.text_secondary,
                                                "遮罩账号邮箱与敏感密钥备注",
                                            );
                                        });
                                        ui.switch(&mut act.hide_accounts, "");
                                    });
                            });
                    });
                });
            });
        });

        if act.reset_defaults {
            self.reset_appearance_defaults(ui);
            return;
        }
        if let Some(mode) = act.picked_mode {
            self.set_appearance_mode(mode, ui);
        }
        if let Some(preset) = act.picked_preset {
            self.set_theme_preset(preset, ui);
        }
        if let Some(acc) = act.picked_accent {
            self.set_accent(acc, ui);
        }
        if let Some(scale) = act.picked_scale {
            self.set_text_scale(scale, ui);
        }
        if let Some(scheme) = act.picked_scheme {
            self.select_font_scheme(scheme, ui);
        }
        if let Some(choice) = act.picked_ui_font {
            self.select_ui_font(choice, ui);
        }
        if let Some(choice) = act.picked_mono_font {
            self.select_mono_font(choice, ui);
        }
        if act.reduce_motion != self.reduce_motion {
            self.set_reduce_motion(act.reduce_motion, ui);
        }
        if act.hide_accounts != self.hide_accounts {
            self.toggle_hide_accounts();
        }
    }

    fn render_font_scheme_card(
        &self,
        ui: &mut Ui<'_>,
        p: &Palette,
        scheme: fonts::FontScheme,
    ) -> bool {
        let active = scheme.matches(self.ui_font.as_deref(), self.mono_font.as_deref());
        let downloading = self.is_scheme_downloading(scheme);
        let needs_download =
            font_store::missing_downloadables_for_scheme(scheme, &self.installed_fonts)
                .is_ok_and(|list| !list.is_empty());
        let hover_bg = state_layer_hover(p, active);
        let badge_text = if downloading {
            "下载中…"
        } else if needs_download {
            "可下载"
        } else if scheme == fonts::FontScheme::SystemDefault {
            "原生默认"
        } else if scheme.is_downloadable_scheme() {
            "已就绪"
        } else {
            "系统内置"
        };

        let (_, resp) = ui
            .column()
            .w_fill()
            .min_w(0.0)
            .min_h(50.0)
            .px(11.0)
            .py(7.0)
            .justify_center()
            .rounded(size::CARD_RADIUS)
            .bg(c(if active {
                p.primary_container
            } else {
                p.surface_container_low
            }))
            .border(1.0, c(if active { p.accent } else { p.hairline }))
            .hover(|s| s.bg(hover_bg))
            .children_with_response(|ui| {
                ui.row().w_fill().gap(9.0).items_center().children(|ui| {
                    ui.row()
                        .size(32.0, 32.0)
                        .rounded(size::CONTROL_RADIUS)
                        .bg(if active {
                            c_alpha(p.canvas, if p.is_dark() { 0.35 } else { 0.80 })
                        } else {
                            c(p.surface_container_high)
                        })
                        .center()
                        .children(|ui| {
                            ui.text("Aa")
                                .font(font_scheme_preview_kind(scheme))
                                .text_size(14.0)
                                .font_semibold()
                                .line_height(18.0)
                                .text_color(c(if active {
                                    p.on_primary_container
                                } else {
                                    p.text_primary
                                }));
                        });

                    ui.column().w_fill().min_w(0.0).gap(1.5).children(|ui| {
                        ui.row().w_fill().items_center().gap(6.0).children(|ui| {
                            ui.text(scheme.label())
                                .text_size(13.0)
                                .font_weight(weight(if active { 600 } else { 500 }))
                                .line_height(17.0)
                                .text_color(c(if active {
                                    p.on_primary_container
                                } else {
                                    p.text_primary
                                }))
                                .truncate();
                            ui.row()
                                .px(6.0)
                                .py(1.0)
                                .rounded_full()
                                .bg(if active {
                                    c_alpha(p.canvas, if p.is_dark() { 0.24 } else { 0.65 })
                                } else {
                                    c(p.surface_container_high)
                                })
                                .items_center()
                                .children(|ui| {
                                    ui.text(badge_text)
                                        .text_size(10.5)
                                        .font_medium()
                                        .line_height(13.5)
                                        .text_color(c(if active {
                                            p.on_primary_container
                                        } else if needs_download || downloading {
                                            p.accent_text
                                        } else {
                                            p.text_tertiary
                                        }))
                                        .truncate();
                                });
                        });
                        ui.text(scheme.subtitle())
                            .w_fill()
                            .text_size(11.5)
                            .line_height(15.0)
                            .text_color(c(if active {
                                p.on_primary_container
                            } else {
                                p.text_tertiary
                            }))
                            .truncate();
                    });

                    ui.row().size(16.0, 16.0).center().children(|ui| {
                        if active {
                            ui.icon(IconName::Check)
                                .size(13.5)
                                .text_color(c(p.on_primary_container));
                        } else if downloading {
                            ui.icon(IconName::Loader)
                                .size(13.0)
                                .text_color(c(p.accent_text));
                        } else if needs_download {
                            ui.icon(IconName::ArrowDown)
                                .size(13.0)
                                .text_color(c(p.accent_text));
                        }
                    });
                });
            });
        pointer_on_hover(ui, &resp);
        resp.clicked()
    }

    fn render_font_picker_panel(
        &self,
        ui: &mut Ui<'_>,
        p: &Palette,
        is_mono: bool,
    ) -> Option<Option<String>> {
        let (heading, presets, cur_font, active_display) = if is_mono {
            (
                "等宽字体（代码 / 日志 / 密钥）",
                fonts::MONO_PRESETS,
                self.mono_font.as_deref().unwrap_or(""),
                fonts::display_mono_font(self.mono_font.as_deref()),
            )
        } else {
            (
                "界面字体（标题 / 正文 / 菜单）",
                fonts::UI_PRESETS,
                self.ui_font.as_deref().unwrap_or(""),
                fonts::display_ui_font(self.ui_font.as_deref()),
            )
        };
        let visible = font_store::filter_visible_presets(presets, &self.installed_fonts);
        let mut chosen: Option<Option<String>> = None;

        ui.column()
            .w_fill()
            .min_w(0.0)
            .p(9.0)
            .gap(6.0)
            .rounded(size::COMPACT_TRACK_RADIUS)
            .bg(c(p.surface_container_low))
            .border(1.0, c(p.hairline))
            .children(|ui| {
                ui.row()
                    .w_fill()
                    .items_center()
                    .justify_between()
                    .gap(8.0)
                    .children(|ui| {
                        label(ui, type_scale::CAPTION, p.text_secondary, heading)
                            .font_medium()
                            .truncate();
                        ui.text(active_display)
                            .text_size(11.5)
                            .font_medium()
                            .line_height(15.0)
                            .text_color(c(p.accent_text))
                            .truncate();
                    });

                ui.flow().w_fill().gap(5.0).children(|ui| {
                    for (val, chip_label, availability) in visible {
                        let active = if val.is_empty() {
                            cur_font.is_empty()
                        } else {
                            cur_font.eq_ignore_ascii_case(val)
                        };
                        let downloading = !val.is_empty() && self.is_font_downloading(val);
                        let is_downloadable =
                            matches!(availability, font_store::FontAvailability::Downloadable(_));
                        let hover_bg = state_layer_hover(p, active);
                        let (_, resp) = ui
                            .row()
                            .h(23.0)
                            .px(7.5)
                            .gap(3.5)
                            .items_center()
                            .rounded(size::COMPACT_CONTROL_RADIUS)
                            .bg(c(if active {
                                p.primary_container
                            } else {
                                p.surface_container_high
                            }))
                            .when(active, |r| r.border(1.0, c(p.accent)))
                            .hover(|s| s.bg(hover_bg))
                            .children_with_response(|ui| {
                                if downloading {
                                    ui.icon(IconName::Loader)
                                        .size(11.0)
                                        .text_color(c(p.accent_text));
                                } else if is_downloadable {
                                    ui.icon(IconName::ArrowDown)
                                        .size(11.0)
                                        .text_color(c(p.accent_text));
                                }
                                ui.text(chip_label)
                                    .text_size(11.5)
                                    .font_weight(weight(if active { 600 } else { 400 }))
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
                            chosen = Some((!val.is_empty()).then(|| val.to_string()));
                        }
                    }
                });
            });

        chosen
    }

    fn render_live_typography_preview(
        &self,
        ui: &mut Ui<'_>,
        p: &Palette,
        spec: &LivePreviewSpec<'_>,
    ) {
        let active_ui_kind = spec.ui_kind;
        let active_mono_kind = spec.mono_kind;
        let active_ui_label = spec.ui_label;
        let active_mono_label = spec.mono_label;
        let scale_label = spec.scale_label;
        ui.row()
            .w_fill()
            .gap(12.0)
            .p(11.0)
            .rounded(size::CARD_RADIUS)
            .bg(c(p.surface_container_low))
            .border(1.0, c(p.hairline))
            .items_stretch()
            .children(|ui| {
                // Left pane: Real UI + CJK/English typography specimen in active UI font
                ui.column()
                    .w_fill()
                    .min_w(0.0)
                    .font(active_ui_kind)
                    .gap(6.0)
                    .justify_between()
                    .children(|ui| {
                        ui.column().w_fill().gap(4.0).children(|ui| {
                            ui.row()
                                .w_fill()
                                .items_center()
                                .justify_between()
                                .gap(8.0)
                                .children(|ui| {
                                    label(
                                        ui,
                                        type_scale::CAPTION,
                                        p.text_tertiary,
                                        "实时界面排版预览",
                                    );
                                    ui.text(active_ui_label)
                                        .text_size(11.5)
                                        .font_medium()
                                        .line_height(15.0)
                                        .text_color(c(p.accent_text))
                                        .truncate();
                                });
                            ui.text("ZenPie 智能路由与多模型工作台")
                                .w_fill()
                                .text_size(15.0)
                                .font_semibold()
                                .line_height(21.0)
                                .text_color(c(p.text_primary))
                                .truncate();
                            ui.text("清晰的字形层次与舒适行距，让日常路由调度、插件管理与日志排查在长时间阅读下依然轻松。")
                                .w_fill()
                                .text_size(12.5)
                                .line_height(18.5)
                                .text_color(c(p.text_secondary));
                        });

                        ui.row().w_fill().items_center().gap(8.0).children(|ui| {
                            ui.row()
                                .h(23.0)
                                .px(10.0)
                                .rounded(size::COMPACT_CONTROL_RADIUS)
                                .bg(c(p.accent))
                                .items_center()
                                .children(|ui| {
                                    ui.text("主要操作")
                                        .text_size(11.5)
                                        .font_semibold()
                                        .line_height(15.0)
                                        .text_color(c(p.on_primary));
                                });
                            status_pill(ui, p, Status::Ok, "服务运行正常");
                            ui.text("12.4 ms · 128K")
                                .text_size(12.0)
                                .font_medium()
                                .tabular_nums(true)
                                .text_color(c(p.text_secondary))
                                .truncate();
                        });
                    });

                ui.column().w(1.0).h_fill().bg(c(p.hairline));

                // Right pane: Real Monospace code & request log specimen in active Mono font
                ui.column()
                    .w_fill()
                    .min_w(0.0)
                    .gap(6.0)
                    .justify_between()
                    .children(|ui| {
                        ui.row()
                            .w_fill()
                            .items_center()
                            .justify_between()
                            .gap(8.0)
                            .children(|ui| {
                                label(ui, type_scale::CAPTION, p.text_tertiary, "等宽代码与日志预览");
                                ui.text(active_mono_label)
                                    .font(active_mono_kind)
                                    .text_size(11.5)
                                    .font_medium()
                                    .line_height(15.0)
                                    .text_color(c(p.accent_text))
                                    .truncate();
                            });

                        ui.column()
                            .w_fill()
                            .px(10.0)
                            .py(6.5)
                            .gap(2.5)
                            .rounded(size::COMPACT_TRACK_RADIUS)
                            .bg(c(p.surface_container_high))
                            .children(|ui| {
                                for (line_text, color_hex) in [
                                    ("GET  /v1/models             200   14ms", p.text_primary),
                                    ("POST /v1/chat/completions   200  412ms", p.text_primary),
                                    ("model = \"claude-sonnet\" // 0O 1lI -> =>", p.accent_text),
                                ] {
                                    ui.text(line_text)
                                        .w_fill()
                                        .font(active_mono_kind)
                                        .text_size(12.0)
                                        .line_height(16.5)
                                        .text_color(c(color_hex))
                                        .truncate();
                                }
                            });

                        ui.row()
                            .w_fill()
                            .items_center()
                            .justify_between()
                            .gap(8.0)
                            .children(|ui| {
                                label(
                                    ui,
                                    type_scale::CAPTION,
                                    p.text_tertiary,
                                    "快捷键 Ctrl/Cmd + / - / 0 随时缩放",
                                )
                                .truncate();
                                ui.text(format_args!("当前 {scale_label}"))
                                    .font(active_mono_kind)
                                    .text_size(11.5)
                                    .line_height(15.0)
                                    .text_color(c(p.text_secondary));
                            });
                    });
            });
    }
}
