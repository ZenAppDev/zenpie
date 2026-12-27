use crate::ui::components::ContainerDynExt;
use cpui::Ui;
use cpui_icons::IconName;

use super::{to_cpui_gradient, wallpaper_gradient_for};
use crate::ui::ShellView;
use crate::ui::components::{
    c, c_alpha, label, padded_page, page_header_bar, pointer_on_hover, scroll_column,
    segmented_control, state_layer_hover, status_pill, subtle_pill, surface_card, weight,
};
use desktop_model::pages::Status;
use desktop_model::tokens::{
    AppearanceMode, Palette, TEXT_SCALE_STEPS, ThemePreset, format_text_scale, size, type_scale,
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
        .px(pad.0)
        .py(pad.1)
        .gap(gap)
        .justify_between()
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
    is_gradient_card: bool,
) -> bool {
    let preview = Palette::resolve(preset, dark_preview);
    let preview_grad = preset
        .wallpaper_gradient(dark_preview)
        .map(to_cpui_gradient);
    let preview_h = if is_gradient_card { 54.0 } else { 42.0 };
    let pad = if is_gradient_card {
        (10.0, 10.0)
    } else {
        (9.0, 9.0)
    };
    selectable_card(ui, p, active, pad, 8.0, &mut |ui| {
        ui.row()
            .w_fill()
            .h(preview_h)
            .rounded(8.0)
            .p(5.0)
            .gap(5.0)
            .items_center()
            .border(1.0, c_alpha(preview.border_strong, 0.55))
            .bg(c(preview.sidebar))
            .when_some(preview_grad, |r, grad| r.bg_gradient(grad))
            .show(|ui| {
                ui.column()
                    .w(26.0)
                    .h_fill()
                    .p(3.5)
                    .gap(3.5)
                    .rounded(5.0)
                    .bg(c_alpha(
                        preview.sidebar,
                        if is_gradient_card { 0.82 } else { 1.0 },
                    ))
                    .justify_center()
                    .show(|ui| {
                        ui.row()
                            .w_fill()
                            .h(4.0)
                            .rounded_full()
                            .bg(c(preview.accent));
                        ui.row()
                            .w(13.0)
                            .h(3.5)
                            .rounded_full()
                            .bg(c_alpha(preview.accent, 0.55));
                        if is_gradient_card {
                            ui.row()
                                .w(16.0)
                                .h(3.5)
                                .rounded_full()
                                .bg(c_alpha(preview.text_tertiary, 0.35));
                        }
                    });
                ui.column()
                    .w_fill()
                    .h_fill()
                    .p(5.0)
                    .gap(4.0)
                    .rounded(5.5)
                    .bg(c_alpha(
                        preview.elevated,
                        if is_gradient_card { 0.88 } else { 1.0 },
                    ))
                    .border(1.0, c_alpha(preview.hairline, 0.7))
                    .justify_center()
                    .show(|ui| {
                        ui.row()
                            .w(32.0)
                            .h(4.5)
                            .rounded_full()
                            .bg(c_alpha(preview.accent, 0.90));
                        ui.row()
                            .w_fill()
                            .h(3.5)
                            .rounded_full()
                            .bg(c_alpha(preview.text_secondary, 0.30));
                        if is_gradient_card {
                            ui.row()
                                .w(48.0)
                                .h(3.5)
                                .rounded_full()
                                .bg(c_alpha(preview.accent, 0.38));
                        }
                    });
            });

        ui.column().w_fill().gap(2.0).show(|ui| {
            ui.row()
                .w_fill()
                .items_center()
                .justify_between()
                .gap(6.0)
                .show(|ui| {
                    ui.row()
                        .w_fill()
                        .min_w(0.0)
                        .items_center()
                        .gap(6.0)
                        .show(|ui| {
                            ui.row().size(8.0, 8.0).rounded_full().bg(c(preview.accent));
                            styled_text(
                                ui,
                                preset.label(),
                                12.5,
                                17.0,
                                if active { 600 } else { 500 },
                                card_fg(p, active, true),
                            );
                        });
                    if active {
                        ui.icon(IconName::Check)
                            .size(12.0)
                            .text_color(c(p.on_primary_container));
                    }
                });
            styled_text(
                ui,
                preset.subtitle(),
                11.0,
                14.0,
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

        padded_page(ui)
            .max_w(size::SETTINGS_MAX_W)
            .gap(16.0)
            .show(|ui| {
                page_header_bar(
                    ui,
                    &p,
                    "外观与配色",
                    Some("浅色与深色外观、经典纯色与壁纸渐变配色、界面缩放，使用原生系统字体并实时生效"),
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
                    surface_card(ui, &p).px(16.0).py(13.0).show(|ui| {
                        header_row(ui, &mut |ui| {
                            ui.column().w_fill().min_w(0.0).gap(2.0).show(|ui| {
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
                            label(ui, type_scale::GROUP, p.text_primary, "经典纯色");
                            label(
                                ui,
                                type_scale::CAPTION,
                                p.text_tertiary,
                                "简洁高对比纯色界面，自动适配浅色与深色",
                            );
                        });
                        ui.grid_cols(4)
                            .w_fill()
                            .gap(12.0)
                            .items_stretch()
                            .show(|ui| {
                                for &preset in ThemePreset::CLASSIC {
                                    if render_theme_preset_card(
                                        ui,
                                        &p,
                                        preset,
                                        self.theme_preset == preset,
                                        dark,
                                        false,
                                    ) {
                                        act.preset = Some(preset);
                                    }
                                }
                            });
                    });

                    surface_card(ui, &p).p(16.0).gap(12.0).show(|ui| {
                        header_row(ui, &mut |ui| {
                            ui.row().items_center().gap(8.0).show(|ui| {
                                label(ui, type_scale::GROUP, p.text_primary, "壁纸渐变");
                                subtle_pill(ui, &p, format!("{} 组", ThemePreset::GRADIENTS.len()));
                            });
                            label(
                                ui,
                                type_scale::CAPTION,
                                p.text_tertiary,
                                "柔和多段渐变背景与协调强调色，支持浅色与深色双模式",
                            );
                        });
                        ui.grid_cols(3)
                            .w_fill()
                            .gap(12.0)
                            .items_stretch()
                            .show(|ui| {
                                for &preset in ThemePreset::GRADIENTS {
                                    if render_theme_preset_card(
                                        ui,
                                        &p,
                                        preset,
                                        self.theme_preset == preset,
                                        dark,
                                        true,
                                    ) {
                                        act.preset = Some(preset);
                                    }
                                }
                            });
                    });

                    surface_card(ui, &p).p(16.0).gap(12.0).show(|ui| {
                        header_row(ui, &mut |ui| {
                            ui.row().items_center().gap(8.0).show(|ui| {
                                label(ui, type_scale::GROUP, p.text_primary, "界面缩放与预览");
                                subtle_pill(ui, &p, "原生系统字体");
                            });
                            ui.row().items_center().gap(8.0).show(|ui| {
                                label(ui, type_scale::SUB, p.text_secondary, "缩放：");
                                if let Some(i) = segmented_control(ui, &p, &scales, scale_idx) {
                                    act.scale = TEXT_SCALE_STEPS.get(i).copied();
                                }
                            });
                        });
                        self.render_live_appearance_preview(ui, &p, &scale_label);
                    });

                    surface_card(ui, &p).px(16.0).py(13.0).show(|ui| {
                        header_row(ui, &mut |ui| {
                            ui.column().w_fill().min_w(0.0).gap(2.0).show(|ui| {
                                label(ui, type_scale::BODY, p.text_primary, "减弱界面动效")
                                    .font_weight(weight(600));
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
        if act.reduce_motion != self.reduce_motion {
            self.set_reduce_motion(act.reduce_motion, ui);
        }
    }

    fn render_live_appearance_preview(&self, ui: &mut Ui<'_>, p: &Palette, scale_label: &str) {
        let wall_grad = wallpaper_gradient_for(p);
        ui.row()
            .w_fill()
            .gap(12.0)
            .p(12.0)
            .rounded(size::CARD_RADIUS)
            .bg(c(p.canvas))
            .when_some(wall_grad, |r, grad| r.bg_gradient(grad))
            .border(1.0, c(p.hairline))
            .items_stretch()
            .show(|ui| {
                surface_card(ui, p)
                    .p(12.0)
                    .gap(8.0)
                    .justify_between()
                    .show(|ui| {
                        ui.column().w_fill().gap(4.0).show(|ui| {
                            ui.row()
                                .w_fill()
                                .items_center()
                                .justify_between()
                                .gap(8.0)
                                .show(|ui| {
                                    label(ui, type_scale::CAPTION, p.text_tertiary, "当前主题预览");
                                    label(
                                        ui,
                                        type_scale::CAPTION,
                                        p.accent_text,
                                        self.theme_preset.label(),
                                    )
                                    .font_weight(weight(600));
                                });
                            styled_text(
                                ui,
                                "ZenPie 智能路由与多模型工作台",
                                14.5,
                                20.0,
                                600,
                                p.text_primary,
                            );
                            label(
                                ui,
                                type_scale::SUB,
                                p.text_secondary,
                                "使用系统原生清晰字形与柔和层次，日常调度、插件管理与日志排查一目了然。",
                            )
                            .w_fill();
                        });
                        ui.row().w_fill().items_center().gap(8.0).show(|ui| {
                            ui.row()
                                .h(24.0)
                                .px(10.0)
                                .rounded(size::COMPACT_CONTROL_RADIUS)
                                .bg(c(p.accent))
                                .items_center()
                                .show(|ui| {
                                    label(ui, type_scale::CAPTION, p.on_primary, "主要操作")
                                        .font_weight(weight(600));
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

                surface_card(ui, p)
                    .p(12.0)
                    .gap(8.0)
                    .justify_between()
                    .show(|ui| {
                        ui.row()
                            .w_fill()
                            .items_center()
                            .justify_between()
                            .gap(8.0)
                            .show(|ui| {
                                label(ui, type_scale::CAPTION, p.text_tertiary, "等宽日志与快捷键");
                                label(
                                    ui,
                                    type_scale::CAPTION,
                                    p.text_secondary,
                                    format!("当前 {scale_label}"),
                                )
                                .tabular_nums(true);
                            });
                        ui.column()
                            .w_fill()
                            .px(10.0)
                            .py(7.0)
                            .gap(2.5)
                            .rounded(size::COMPACT_TRACK_RADIUS)
                            .bg(c(p.surface_container_high))
                            .show(|ui| {
                                for (line, col) in [
                                    ("GET  /v1/models             200   14ms", p.text_primary),
                                    ("POST /v1/chat/completions   200  412ms", p.text_primary),
                                    ("route = \"claude-sonnet\" -> ok", p.accent_text),
                                ] {
                                    ui.text(line)
                                        .w_fill()
                                        .mono()
                                        .text_size(12.0)
                                        .line_height(16.5)
                                        .text_color(c(col))
                                        .truncate();
                                }
                            });
                        label(
                            ui,
                            type_scale::CAPTION,
                            p.text_tertiary,
                            "快捷键 Ctrl/Cmd + / - / 0 随时缩放界面",
                        )
                        .w_fill()
                        .truncate();
                    });
            });
    }
}
