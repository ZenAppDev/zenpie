use crate::ui::components::ContainerDynExt;
use cpui::{FontKind, Ui};
use cpui_icons::IconName;

use super::font_scheme_preview_kind;
use crate::ui::components::{
    c, c_alpha, hairline_h, label, padded_page, page_header_bar, pointer_on_hover, scroll_column,
    segmented_control, state_layer_hover, status_pill, surface_card, weight,
};
use crate::ui::{ShellView, font_store};
use desktop_model::pages::Status;
use desktop_model::tokens::{
    AppearanceMode, Palette, TEXT_SCALE_STEPS, ThemePreset, fonts, format_text_scale, size,
    type_scale,
};

#[inline(never)]
fn styled_text(ui: &mut Ui<'_>, text: &str, sz: f32, lh: f32, w: u16, fg: u32) {
    ui.text(text)
        .w_fill()
        .text_size(sz)
        .font_weight(weight(w))
        .line_height(lh)
        .text_color(c(fg))
        .truncate();
}

#[inline(never)]
fn header_row(ui: &mut Ui<'_>, body: &mut dyn FnMut(&mut Ui<'_>)) {
    ui.row()
        .w_fill()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap(12.0)
        .show(|ui| body(ui));
}

#[inline(never)]
fn selectable_card(
    ui: &mut Ui<'_>,
    p: &Palette,
    active: bool,
    pad: (f32, f32),
    gap: f32,
    min_h: f32,
    body: &mut dyn FnMut(&mut Ui<'_>),
) -> bool {
    let hover_bg = state_layer_hover(p, active);
    let bg = if active {
        p.primary_container
    } else {
        p.surface_container_low
    };
    let border = if active { p.accent } else { p.hairline };
    let (_, resp) = ui
        .column()
        .w_fill()
        .min_w(0.0)
        .min_h(min_h)
        .px(pad.0)
        .py(pad.1)
        .gap(gap)
        .justify_center()
        .rounded(size::CARD_RADIUS)
        .bg(c(bg))
        .border(1.0, c(border))
        .hover(|s| s.bg(hover_bg))
        .show_with_response(|ui| body(ui));
    pointer_on_hover(ui, &resp);
    resp.clicked()
}

fn card_fg(p: &Palette, active: bool, primary: bool) -> u32 {
    if active {
        p.on_primary_container
    } else if primary {
        p.text_primary
    } else {
        p.text_tertiary
    }
}

fn render_theme_preset_card(
    ui: &mut Ui<'_>,
    p: &Palette,
    preset: ThemePreset,
    active: bool,
    dark_preview: bool,
) -> bool {
    let (shell_rgb, canvas_rgb, pill_rgb) = preset.preview_colors(dark_preview);
    selectable_card(ui, p, active, (8.0, 8.0), 6.0, 0.0, &mut |ui| {
        ui.row()
            .w_fill()
            .h(38.0)
            .rounded(8.0)
            .p(4.0)
            .gap(4.0)
            .items_center()
            .border(1.0, c_alpha(p.hairline, 0.55))
            .bg(c(shell_rgb))
            .show(|ui| {
                ui.column()
                    .w(24.0)
                    .h_fill()
                    .p(3.0)
                    .gap(3.0)
                    .justify_center()
                    .show(|ui| {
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
                    .show(|ui| {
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
        ui.column().w_fill().gap(1.5).show(|ui| {
            ui.row()
                .w_fill()
                .items_center()
                .justify_between()
                .gap(4.0)
                .show(|ui| {
                    styled_text(
                        ui,
                        preset.label(),
                        12.5,
                        16.5,
                        if active { 600 } else { 500 },
                        card_fg(p, active, true),
                    );
                    if active {
                        ui.icon(IconName::Check)
                            .size(12.0)
                            .text_color(c(p.on_primary_container));
                    }
                });
            styled_text(
                ui,
                preset.subtitle(),
                10.5,
                13.5,
                400,
                card_fg(p, active, false),
            );
        });
    })
}

#[derive(Default)]
struct AppearanceActions {
    mode: Option<AppearanceMode>,
    preset: Option<ThemePreset>,
    scale: Option<f32>,
    scheme: Option<fonts::FontScheme>,
    ui_font: Option<Option<String>>,
    mono_font: Option<Option<String>>,
    reset: bool,
    reduce_motion: bool,
}

impl ShellView {
    pub(in crate::ui) fn live_appearance_settings(&mut self, ui: &mut Ui<'_>) {
        let p = *self.palette();
        let dark = p.is_dark();
        let modes: Vec<&str> = AppearanceMode::ALL.iter().map(|m| m.label()).collect();
        let mode_idx = AppearanceMode::ALL
            .iter()
            .position(|&m| m == self.appearance_mode)
            .unwrap_or(1);
        let scales: Vec<String> = TEXT_SCALE_STEPS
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
            reduce_motion: self.reduce_motion,
            ..Default::default()
        };
        let customized = self.is_appearance_customized();
        let scale_label = format_text_scale(self.text_scale);
        let active_ui = (
            self.active_ui_font_kind(),
            fonts::display_ui_font(self.ui_font.as_deref()),
        );
        let active_mono = (
            self.active_mono_font_kind(),
            fonts::display_mono_font(self.mono_font.as_deref()),
        );

        padded_page(ui)
            .max_w(size::SETTINGS_MAX_W)
            .gap(16.0)
            .show(|ui| {
                page_header_bar(
                    ui,
                    &p,
                    "外观与字体",
                    Some("配色方案、界面与等宽字体，所选方案实时生效"),
                    |ui| {
                        if customized
                            && ui
                                .button("恢复默认")
                                .icon(IconName::Sync)
                                .outline()
                                .clicked()
                        {
                            act.reset = true;
                        }
                    },
                );

                scroll_column(ui).pb(16.0).gap(12.0).show(|ui| {
                    surface_card(ui, &p).px(16.0).py(12.0).show(|ui| {
                        header_row(ui, &mut |ui| {
                            ui.column().w_fill().min_w(200.0).gap(2.0).show(|ui| {
                                label(ui, type_scale::GROUP, p.text_primary, "深浅色外观");
                                label(
                                    ui,
                                    type_scale::SUB,
                                    p.text_secondary,
                                    "选择浅色、深色或跟随系统自动切换界面外观",
                                )
                                .w_fill();
                            });
                            if let Some(i) = segmented_control(ui, &p, &modes, mode_idx) {
                                act.mode = AppearanceMode::ALL.get(i).copied();
                            }
                        });
                    });

                    surface_card(ui, &p).p(16.0).gap(12.0).show(|ui| {
                        header_row(ui, &mut |ui| {
                            label(ui, type_scale::GROUP, p.text_primary, "配色方案");
                            label(
                                ui,
                                type_scale::CAPTION,
                                p.text_tertiary,
                                "自动适配浅色、深色与跟随系统外观",
                            );
                        });
                        ui.grid_cols(4)
                            .w_fill()
                            .gap(12.0)
                            .items_stretch()
                            .show(|ui| {
                                for &preset in ThemePreset::ALL {
                                    if render_theme_preset_card(
                                        ui,
                                        &p,
                                        preset,
                                        self.theme_preset == preset,
                                        dark,
                                    ) {
                                        act.preset = Some(preset);
                                    }
                                }
                            });
                    });

                    surface_card(ui, &p).p(13.0).gap(9.0).show(|ui| {
                        header_row(ui, &mut |ui| {
                            label(ui, type_scale::GROUP, p.text_primary, "字体与排版");
                            ui.row().items_center().gap(8.0).show(|ui| {
                                label(ui, type_scale::SUB, p.text_secondary, "字号：");
                                if let Some(i) = segmented_control(ui, &p, &scales, scale_idx) {
                                    act.scale = TEXT_SCALE_STEPS.get(i).copied();
                                }
                            });
                        });
                        for chunk in fonts::FontScheme::ALL.chunks(3) {
                            ui.row().w_fill().gap(10.0).items_stretch().show(|ui| {
                                for &scheme in chunk {
                                    if self.render_font_scheme_card(ui, &p, scheme) {
                                        act.scheme = Some(scheme);
                                    }
                                }
                            });
                        }
                        if let Some(err) = &self.font_download_error {
                            label(ui, type_scale::SUB, p.error, err);
                        } else if let Some(notice) = &self.font_restart_notice {
                            label(ui, type_scale::CAPTION, p.warn, notice);
                        }
                        ui.row().w_fill().gap(10.0).items_stretch().show(|ui| {
                            act.ui_font = self.render_font_picker_panel(ui, &p, false);
                            act.mono_font = self.render_font_picker_panel(ui, &p, true);
                        });
                        ui.column()
                            .w_fill()
                            .pt(6.0)
                            .pb(4.0)
                            .show(|ui| hairline_h(ui, &p));
                        self.render_live_typography_preview(
                            ui,
                            &p,
                            active_ui,
                            active_mono,
                            &scale_label,
                        );
                    });

                    surface_card(ui, &p).px(16.0).py(12.0).show(|ui| {
                        header_row(ui, &mut |ui| {
                            ui.column().w_fill().min_w(0.0).gap(2.0).show(|ui| {
                                label(ui, type_scale::BODY, p.text_primary, "减弱界面动效");
                                label(
                                    ui,
                                    type_scale::SUB,
                                    p.text_secondary,
                                    "关闭页面与浮层过渡动画",
                                )
                                .w_fill();
                            });
                            ui.switch(&mut act.reduce_motion, "");
                        });
                    });
                });
            });

        if act.reset {
            self.reset_appearance_defaults(ui);
            return;
        }
        if let Some(v) = act.mode {
            self.set_appearance_mode(v, ui);
        }
        if let Some(v) = act.preset {
            self.set_theme_preset(v, ui);
        }
        if let Some(v) = act.scale {
            self.set_text_scale(v, ui);
        }
        if let Some(v) = act.scheme {
            self.select_font_scheme(v, ui);
        }
        if let Some(v) = act.ui_font {
            self.select_ui_font(v, ui);
        }
        if let Some(v) = act.mono_font {
            self.select_mono_font(v, ui);
        }
        if act.reduce_motion != self.reduce_motion {
            self.set_reduce_motion(act.reduce_motion, ui);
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
        let needs_dl = font_store::missing_downloadables_for_scheme(scheme, &self.installed_fonts)
            .is_ok_and(|list| !list.is_empty());
        let badge = if downloading {
            "下载中…"
        } else if needs_dl {
            "可下载"
        } else if scheme == fonts::FontScheme::SystemDefault {
            "原生默认"
        } else if scheme.is_downloadable_scheme() {
            "已就绪"
        } else {
            "系统内置"
        };
        let fg = card_fg(p, active, true);
        let pill_bg = if active {
            c_alpha(p.canvas, if p.is_dark() { 0.24 } else { 0.65 })
        } else {
            c(p.surface_container_high)
        };
        selectable_card(ui, p, active, (11.0, 7.0), 0.0, 50.0, &mut |ui| {
            ui.row().w_fill().gap(9.0).items_center().show(|ui| {
                let tile_bg = if active {
                    c_alpha(p.canvas, if p.is_dark() { 0.35 } else { 0.80 })
                } else {
                    c(p.surface_container_high)
                };
                ui.row()
                    .size(32.0, 32.0)
                    .rounded(size::CONTROL_RADIUS)
                    .bg(tile_bg)
                    .center()
                    .show(|ui| {
                        ui.text("Aa")
                            .font(font_scheme_preview_kind(scheme))
                            .text_size(14.0)
                            .font_semibold()
                            .line_height(18.0)
                            .text_color(c(fg));
                    });
                ui.column().w_fill().min_w(0.0).gap(1.5).show(|ui| {
                    ui.row().w_fill().items_center().gap(6.0).show(|ui| {
                        styled_text(
                            ui,
                            scheme.label(),
                            13.0,
                            17.0,
                            if active { 600 } else { 500 },
                            fg,
                        );
                        ui.row()
                            .px(6.0)
                            .py(1.0)
                            .rounded_full()
                            .bg(pill_bg)
                            .items_center()
                            .show(|ui| {
                                let bfg = if active {
                                    p.on_primary_container
                                } else if needs_dl || downloading {
                                    p.accent_text
                                } else {
                                    p.text_tertiary
                                };
                                styled_text(ui, badge, 10.5, 13.5, 500, bfg);
                            });
                    });
                    styled_text(
                        ui,
                        scheme.subtitle(),
                        11.5,
                        15.0,
                        400,
                        card_fg(p, active, false),
                    );
                });
                let icon = if active {
                    Some((IconName::Check, 13.5, p.on_primary_container))
                } else if downloading {
                    Some((IconName::Loader, 13.0, p.accent_text))
                } else if needs_dl {
                    Some((IconName::ArrowDown, 13.0, p.accent_text))
                } else {
                    None
                };
                ui.row().size(16.0, 16.0).center().show(|ui| {
                    if let Some((ic, sz, ic_fg)) = icon {
                        ui.icon(ic).size(sz).text_color(c(ic_fg));
                    }
                });
            });
        })
    }

    fn render_font_picker_panel(
        &self,
        ui: &mut Ui<'_>,
        p: &Palette,
        is_mono: bool,
    ) -> Option<Option<String>> {
        let (heading, presets, cur, display) = if is_mono {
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
        let mut chosen = None;
        ui.column()
            .w_fill()
            .min_w(0.0)
            .p(9.0)
            .gap(6.0)
            .rounded(size::COMPACT_TRACK_RADIUS)
            .bg(c(p.surface_container_low))
            .border(1.0, c(p.hairline))
            .show(|ui| {
                ui.row()
                    .w_fill()
                    .items_center()
                    .justify_between()
                    .gap(8.0)
                    .show(|ui| {
                        label(ui, type_scale::CAPTION, p.text_secondary, heading)
                            .font_medium()
                            .truncate();
                        styled_text(ui, &display, 11.5, 15.0, 500, p.accent_text);
                    });
                ui.flow().w_fill().gap(5.0).show(|ui| {
                    for (val, chip_label, avail) in
                        font_store::filter_visible_presets(presets, &self.installed_fonts)
                    {
                        let active = if val.is_empty() {
                            cur.is_empty()
                        } else {
                            cur.eq_ignore_ascii_case(val)
                        };
                        let dl = !val.is_empty() && self.is_font_downloading(val);
                        let is_dl = matches!(avail, font_store::FontAvailability::Downloadable(_));
                        let hover_bg = state_layer_hover(p, active);
                        let bg = if active {
                            p.primary_container
                        } else {
                            p.surface_container_high
                        };
                        let (_, resp) = ui
                            .row()
                            .h(23.0)
                            .px(7.5)
                            .gap(3.5)
                            .items_center()
                            .rounded(size::COMPACT_CONTROL_RADIUS)
                            .bg(c(bg))
                            .when(active, |r| r.border(1.0, c(p.accent)))
                            .hover(|s| s.bg(hover_bg))
                            .show_with_response(|ui| {
                                if dl || is_dl {
                                    ui.icon(if dl {
                                        IconName::Loader
                                    } else {
                                        IconName::ArrowDown
                                    })
                                    .size(11.0)
                                    .text_color(c(p.accent_text));
                                }
                                styled_text(
                                    ui,
                                    chip_label,
                                    11.5,
                                    15.0,
                                    if active { 600 } else { 400 },
                                    card_fg(p, active, true),
                                );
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
        (ui_kind, ui_label): (FontKind, String),
        (mono_kind, mono_label): (FontKind, String),
        scale_label: &str,
    ) {
        ui.row()
            .w_fill()
            .gap(12.0)
            .p(11.0)
            .rounded(size::CARD_RADIUS)
            .bg(c(p.surface_container_low))
            .border(1.0, c(p.hairline))
            .items_stretch()
            .show(|ui| {
                ui.column().w_fill().min_w(0.0).font(ui_kind).gap(6.0).justify_between().show(|ui| {
                    ui.column().w_fill().gap(4.0).show(|ui| {
                        ui.row().w_fill().items_center().justify_between().gap(8.0).show(|ui| {
                            label(ui, type_scale::CAPTION, p.text_tertiary, "实时界面排版预览");
                            styled_text(ui, &ui_label, 11.5, 15.0, 500, p.accent_text);
                        });
                        styled_text(ui, "ZenPie 智能路由与多模型工作台", 15.0, 21.0, 600, p.text_primary);
                        ui.text("清晰的字形层次与舒适行距，让日常路由调度、插件管理与日志排查在长时间阅读下依然轻松。")
                            .w_fill()
                            .text_size(12.5)
                            .line_height(18.5)
                            .text_color(c(p.text_secondary));
                    });
                    ui.row().w_fill().items_center().gap(8.0).show(|ui| {
                        ui.row()
                            .h(23.0)
                            .px(10.0)
                            .rounded(size::COMPACT_CONTROL_RADIUS)
                            .bg(c(p.accent))
                            .items_center()
                            .show(|ui| {
                                styled_text(ui, "主要操作", 11.5, 15.0, 600, p.on_primary);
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
                ui.column().w_fill().min_w(0.0).gap(6.0).justify_between().show(|ui| {
                    ui.row().w_fill().items_center().justify_between().gap(8.0).show(|ui| {
                        label(ui, type_scale::CAPTION, p.text_tertiary, "等宽代码与日志预览");
                        ui.text(&mono_label)
                            .font(mono_kind)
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
                        .show(|ui| {
                            for (line, col) in [
                                ("GET  /v1/models             200   14ms", p.text_primary),
                                ("POST /v1/chat/completions   200  412ms", p.text_primary),
                                ("model = \"claude-sonnet\" // 0O 1lI -> =>", p.accent_text),
                            ] {
                                ui.text(line)
                                    .w_fill()
                                    .font(mono_kind)
                                    .text_size(12.0)
                                    .line_height(16.5)
                                    .text_color(c(col))
                                    .truncate();
                            }
                        });
                    ui.row().w_fill().items_center().justify_between().gap(8.0).show(|ui| {
                        label(ui, type_scale::CAPTION, p.text_tertiary, "快捷键 Ctrl/Cmd + / - / 0 随时缩放").truncate();
                        ui.text(format_args!("当前 {scale_label}"))
                            .font(mono_kind)
                            .text_size(11.5)
                            .line_height(15.0)
                            .text_color(c(p.text_secondary));
                    });
                });
            });
    }
}
