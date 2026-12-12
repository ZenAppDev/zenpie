//! CPUI 主题映射引擎（14 套主题 + 强调色 + 7 套字体方案）、原生玻璃背板钩子注册
//! 与「设置 -> 外观与字体」面板。

use std::sync::RwLock;

use cpui::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use cpui::{Appearance, Color, FontKind, FontSet, FontSpec, FontStack, TextScale, Theme, Ui};
use cpui_icons::IconName;

use super::components::{
    c, c_alpha, gradient_from_spec, label, mono_text, padded_page, pointer_on_hover, scroll_column,
    segmented_control, state_layer_hover, tonal_section, weight,
};
use super::{ShellView, font_store};
use crate::tokens::{
    AccentPreset, AppearanceMode, Palette, TEXT_SCALE_STEPS, ThemePreset, WindowBackdrop,
    clamp_text_scale, fonts, format_text_scale, size, type_scale,
};

/// Safe callback registered by `crates/zenpie/src/gui.rs` to apply platform-native
/// Mica / Acrylic / Vibrancy backdrop attributes via `RawWindowHandle` while keeping
/// `zenpie-desktop` strictly `#![forbid(unsafe_code)]`.
pub type BackdropHook = fn(RawWindowHandle, WindowBackdrop, bool);

static BACKDROP_HOOK: RwLock<Option<BackdropHook>> = RwLock::new(None);

/// Register the platform window backdrop hook (called once at GUI startup from `zenpie`).
pub fn register_backdrop_hook(hook: BackdropHook) {
    if let Ok(mut guard) = BACKDROP_HOOK.write() {
        *guard = Some(hook);
    }
}

/// Apply the registered native backdrop hook (if any) to the active CPUI window.
pub fn apply_window_backdrop(ui: &Ui<'_>, backdrop: WindowBackdrop, is_dark: bool) {
    let Some(hook) = BACKDROP_HOOK.read().ok().and_then(|g| *g) else {
        return;
    };
    if let Ok(handle) = ui.window_handle() {
        hook(handle.as_raw(), backdrop, is_dark);
    }
}

/// Map ZenPie's [`AppearanceMode`] to CPUI's [`Appearance`].
pub const fn cpui_appearance(mode: AppearanceMode) -> Appearance {
    match mode {
        AppearanceMode::Light => Appearance::Light,
        AppearanceMode::Dark => Appearance::Dark,
        AppearanceMode::System => Appearance::System,
    }
}

/// Map a resolved ZenPie [`Palette`] into a full [`cpui::Theme`].
///
/// Base font sizes remain at `1.0x` because CPUI scales them via [`Ui::set_text_scale`].
pub fn palette_to_cpui_theme(p: &Palette, reduce_motion: bool) -> Theme {
    let dark = p.is_dark();
    let white_fg = c(0xFFFFFF);
    let dark_fg = c(0x18181B);
    let semantic_fg = if dark { dark_fg } else { white_fg };
    let base = if dark { Theme::dark() } else { Theme::light() };

    Theme {
        background: c_alpha(p.canvas, p.canvas_alpha),
        foreground: c(p.text_primary),
        surface: c_alpha(p.elevated, p.elevated_alpha),
        muted: c(p.surface_container),
        muted_foreground: c(p.text_secondary),
        border: c(p.hairline),
        border_strong: c(p.border_strong),
        accent: c(p.accent),
        accent_hover: c(p.accent_hover),
        accent_active: c(p.accent_active),
        accent_foreground: c(p.on_primary),
        secondary: c(p.surface_container_high),
        secondary_foreground: c(p.text_primary),
        danger: c(p.error),
        danger_hover: c_alpha(p.error, 0.88),
        danger_active: c_alpha(p.error, 0.76),
        danger_foreground: semantic_fg,
        success: c(p.ok),
        success_foreground: semantic_fg,
        warning: c(p.warn),
        warning_foreground: semantic_fg,
        ring: c_alpha(p.accent, if dark { 0.42 } else { 0.28 }),
        shadow: Color::hex(0x000000).alpha(if dark { 0.36 } else { 0.08 }),
        scrim: Color::hex(0x000000).alpha(if dark { 0.50 } else { 0.26 }),
        tooltip: c(if dark { 0xF4F4F5 } else { 0x18181B }),
        tooltip_foreground: c(if dark { 0x18181B } else { 0xFAFAFA }),
        selection: c_alpha(p.accent, if dark { 0.30 } else { 0.20 }),
        font_size: type_scale::BODY.0,
        font_size_sm: type_scale::SUB.0,
        font_size_heading: type_scale::GROUP.0,
        font_size_title: type_scale::H1.0,
        radius_sm: size::COMPACT_CONTROL_RADIUS,
        radius: size::COMPACT_TRACK_RADIUS,
        radius_lg: size::CARD_RADIUS,
        motion: if reduce_motion { 0.0 } else { 0.14 },
        ..base
    }
}

/// Build light + dark [`cpui::Theme`] pair for a given `(ThemePreset, AccentPreset, reduce_motion)`.
pub fn theme_pair_for(
    preset: ThemePreset,
    accent: AccentPreset,
    reduce_motion: bool,
) -> (Theme, Theme) {
    let light_p = Palette::resolve(preset, accent, false);
    let dark_p = Palette::resolve(preset, accent, true);
    (
        palette_to_cpui_theme(&light_p, reduce_motion),
        palette_to_cpui_theme(&dark_p, reduce_motion),
    )
}

fn push_family_spec(specs: &mut Vec<FontSpec>, family: &str) {
    let trimmed = family.trim();
    if trimmed.is_empty() {
        return;
    }
    if let Some(dl) = font_store::find_downloadable(trimmed)
        && let Some(dir) = font_store::fonts_dir()
    {
        let cached = dir.join(dl.file_name);
        if cached.is_file() {
            specs.push(FontSpec::Path(cached));
        }
    }
    specs.push(FontSpec::Name(trimmed.to_string()));
}

/// Build the startup [`cpui::FontSet`] from saved `DesktopPrefs` and cached fonts in
/// `~/.zenpie/data/fonts/`, pre-registering all 7 [`fonts::FontScheme`] stacks for live previews.
pub fn build_font_set(ui_font: Option<&str>, mono_font: Option<&str>) -> FontSet {
    let mut set = FontSet::default();
    set.cjk_language = Some("zh-CN".to_string());

    let mut ui_specs = Vec::new();
    if let Some(fam) = ui_font {
        push_family_spec(&mut ui_specs, fam);
    }
    push_family_spec(&mut ui_specs, fonts::default_ui_font());
    set.ui = ui_specs;

    let mut mono_specs = Vec::new();
    if let Some(fam) = mono_font {
        push_family_spec(&mut mono_specs, fam);
    }
    push_family_spec(&mut mono_specs, fonts::default_mono_font());
    set.mono = mono_specs;

    // Pre-register all 7 curated FontSchemes into Custom(0..7) (fits FontSet::MAX_STACKS = 8).
    for &scheme in fonts::FontScheme::ALL {
        let mut stack = Vec::new();
        push_family_spec(&mut stack, scheme.resolved_ui_font());
        if scheme.resolved_ui_font() != fonts::default_ui_font() {
            push_family_spec(&mut stack, fonts::default_ui_font());
        }
        let _ = set.add(FontStack::proportional(stack));
    }

    set
}

/// Return the number of cached `.ttf`/`.otf` font files present in `~/.zenpie/data/fonts/`.
pub fn cached_font_file_count() -> usize {
    font_store::fonts_dir()
        .map(|dir| font_store::read_cached_font_files(&dir).len())
        .unwrap_or(0)
}

/// Return the pre-registered [`FontKind::Custom`] stack index for a [`fonts::FontScheme`].
pub fn font_scheme_preview_kind(scheme: fonts::FontScheme) -> FontKind {
    fonts::FontScheme::ALL
        .iter()
        .position(|&s| s == scheme)
        .map_or(FontKind::Ui, |idx| FontKind::Custom(idx as u8))
}

/// Synchronize ZenPie theme pair, appearance mode, text scale, and native window backdrop into CPUI.
pub fn apply_theme_to_ui(
    ui: &mut Ui<'_>,
    preset: ThemePreset,
    mode: AppearanceMode,
    accent: AccentPreset,
    text_scale: f32,
    reduce_motion: bool,
) {
    let (light, dark) = theme_pair_for(preset, accent, reduce_motion);
    ui.set_themes(light, dark);
    ui.set_appearance(cpui_appearance(mode));
    ui.set_text_scale(TextScale::Fixed(clamp_text_scale(text_scale)));
}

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
        .p(8.0)
        .gap(7.0)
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
                .h(34.0)
                .rounded(7.0)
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

            ui.column().w_fill().gap(2.0).children(|ui| {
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
                            .line_height(17.0)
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
                    .line_height(14.0)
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

impl ShellView {
    /// Appearance & Typography settings panel (`Settings -> 外观与字体`).
    ///
    /// Organizes polarity-matched presets (5 solid/frosted + 4 dual-polarity gradients), 10 accents,
    /// 7 breathing font scheme cards, live preview strip, and interface switches into a balanced,
    /// centered single-screen view with zero vertical scrollbars.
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

        let mut picked_mode: Option<AppearanceMode> = None;
        let mut picked_preset: Option<ThemePreset> = None;
        let mut picked_accent: Option<AccentPreset> = None;
        let mut picked_scale: Option<f32> = None;
        let mut picked_scheme: Option<fonts::FontScheme> = None;
        let mut picked_ui_font: Option<Option<String>> = None;
        let mut picked_mono_font: Option<Option<String>> = None;
        let mut toggle_custom_fonts = false;
        let mut reduce_motion = self.reduce_motion;
        let mut hide_accounts = self.hide_accounts;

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
        let active_ui_font = fonts::resolve_ui_font(self.ui_font.as_deref());
        let active_mono_font = fonts::resolve_mono_font(self.mono_font.as_deref());

        padded_page(ui).children(|ui| {
            scroll_column(ui).pb(16.0).children(|ui| {
                ui.column().w_fill().items_center().children(|ui| {
                    ui.column().w_fill().max_w(1160.0).gap(14.0).children(|ui| {
                        // Header
                        ui.row().items_baseline().gap(12.0).children(|ui| {
                            label(ui, type_scale::H1, p.text_primary, "外观与字体");
                            label(
                                ui,
                                type_scale::SUB,
                                p.text_secondary,
                                "主题风格、强调色、字体方案与界面偏好",
                            );
                        });

                        // Section 1: Polarity + Accents + Polarity-grouped Presets (5 solid/frosted + 4 gradients)
                        tonal_section(ui, &p).p(16.0).gap(12.0).children(|ui| {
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
                                            picked_mode = Some(mode);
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
                                                picked_accent = Some(acc);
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
                                                picked_preset = Some(preset);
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
                                                picked_preset = Some(preset);
                                            }
                                        }
                                    });
                            });
                        });

                        // Section 2: Typography & Text Scale
                        tonal_section(ui, &p).p(16.0).gap(12.0).children(|ui| {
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
                                                "字体与缩放",
                                            );
                                        });
                                        if let Some(idx) =
                                            segmented_control(ui, &p, &scale_options, scale_idx)
                                            && let Some(&scale) = TEXT_SCALE_STEPS.get(idx)
                                        {
                                            picked_scale = Some(scale);
                                        }
                                    });

                                    let custom_hover = state_layer_hover(&p, false);
                                    let (_, toggle_resp) = ui
                                        .row()
                                        .h(28.0)
                                        .px(11.0)
                                        .rounded(size::COMPACT_CONTROL_RADIUS)
                                        .bg(c(p.surface_container_high))
                                        .hover(|s| s.bg(custom_hover))
                                        .items_center()
                                        .gap(5.0)
                                        .children_with_response(|ui| {
                                            label(
                                                ui,
                                                type_scale::SUB,
                                                p.text_secondary,
                                                if self.custom_fonts_expanded {
                                                    "收起自定义"
                                                } else {
                                                    "自定义字体"
                                                },
                                            );
                                            ui.icon(if self.custom_fonts_expanded {
                                                IconName::ChevronUp
                                            } else {
                                                IconName::ChevronDown
                                            })
                                            .size(12.0)
                                            .text_color(c(p.text_secondary));
                                        });
                                    pointer_on_hover(ui, &toggle_resp);
                                    if toggle_resp.clicked() {
                                        toggle_custom_fonts = true;
                                    }
                                });

                            // 7 FontScheme cards (4 columns, natural breathing height & equal-row stretch)
                            ui.grid_cols(4)
                                .w_fill()
                                .gap(10.0)
                                .items_stretch()
                                .children(|ui| {
                                    for &scheme in fonts::FontScheme::ALL {
                                        let active = scheme.matches(
                                            self.ui_font.as_deref(),
                                            self.mono_font.as_deref(),
                                        );
                                        let downloading = self.is_scheme_downloading(scheme);
                                        let needs_download =
                                            font_store::missing_downloadables_for_scheme(
                                                scheme,
                                                &self.installed_fonts,
                                            )
                                            .is_ok_and(|list| !list.is_empty());
                                        let hover_bg = state_layer_hover(&p, active);
                                        let meta_tag = if downloading {
                                            "下载中…"
                                        } else if needs_download {
                                            "点击下载"
                                        } else if scheme.is_downloadable_scheme() {
                                            "已就绪"
                                        } else {
                                            "系统内置"
                                        };

                                        let (_, resp) = ui
                                            .row()
                                            .w_fill()
                                            .min_h(58.0)
                                            .px(12.0)
                                            .py(10.0)
                                            .gap(10.0)
                                            .items_center()
                                            .rounded(size::CARD_RADIUS)
                                            .bg(c(if active {
                                                p.primary_container
                                            } else {
                                                p.surface_container_low
                                            }))
                                            .border(
                                                1.0,
                                                c(if active { p.accent } else { p.hairline }),
                                            )
                                            .hover(|s| s.bg(hover_bg))
                                            .children_with_response(|ui| {
                                                ui.row()
                                                    .size(32.0, 32.0)
                                                    .rounded(size::CONTROL_RADIUS)
                                                    .bg(if active {
                                                        c_alpha(
                                                            p.canvas,
                                                            if p.is_dark() { 0.35 } else { 0.78 },
                                                        )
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

                                                ui.column().w_fill().gap(3.0).children(|ui| {
                                                    ui.text(scheme.label())
                                                        .text_size(13.0)
                                                        .font_weight(weight(if active {
                                                            600
                                                        } else {
                                                            500
                                                        }))
                                                        .line_height(18.0)
                                                        .text_color(c(if active {
                                                            p.on_primary_container
                                                        } else {
                                                            p.text_primary
                                                        }))
                                                        .truncate();
                                                    ui.text(meta_tag)
                                                        .text_size(11.5)
                                                        .line_height(16.0)
                                                        .text_color(c(if active {
                                                            p.on_primary_container
                                                        } else if needs_download || downloading {
                                                            p.accent_text
                                                        } else {
                                                            p.text_tertiary
                                                        }))
                                                        .truncate();
                                                });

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
                                        pointer_on_hover(ui, &resp);
                                        if resp.clicked() {
                                            picked_scheme = Some(scheme);
                                        }
                                    }
                                });

                            if let Some(err) = &self.font_download_error {
                                label(ui, type_scale::SUB, p.error, err);
                            }

                            // Live typography preview strip
                            ui.row()
                                .w_fill()
                                .px(12.0)
                                .py(8.0)
                                .rounded(size::COMPACT_TRACK_RADIUS)
                                .bg(c(p.surface_container_low))
                                .items_center()
                                .justify_between()
                                .gap(12.0)
                                .children(|ui| {
                                    ui.text("Aa 简体中文 0123 · Ctrl/Cmd + / - / 0 随时缩放")
                                        .w_fill()
                                        .text_size(13.0)
                                        .font_medium()
                                        .line_height(19.0)
                                        .text_color(c(p.text_primary))
                                        .truncate();
                                    mono_text(
                                        ui,
                                        p.accent_text,
                                        format!("{active_ui_font} · {active_mono_font} · 128K"),
                                    )
                                    .truncate();
                                });

                            // Collapsible custom font chips drawer
                            if self.custom_fonts_expanded {
                                ui.column().w_fill().pt(8.0).gap(8.0).children(|ui| {
                                    super::components::hairline_h(ui, &p);
                                    if let Some(choice) =
                                        self.render_font_preset_chips(ui, &p, false)
                                    {
                                        picked_ui_font = Some(choice);
                                    }
                                    if let Some(choice) =
                                        self.render_font_preset_chips(ui, &p, true)
                                    {
                                        picked_mono_font = Some(choice);
                                    }
                                });
                            }
                        });

                        // Section 3: Motion & Privacy switches
                        tonal_section(ui, &p)
                            .px(18.0)
                            .py(14.0)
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
                                        ui.switch(&mut reduce_motion, "");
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
                                        ui.switch(&mut hide_accounts, "");
                                    });
                            });
                    });
                });
            });
        });

        if let Some(mode) = picked_mode {
            self.set_appearance_mode(mode, ui);
        }
        if let Some(preset) = picked_preset {
            self.set_theme_preset(preset, ui);
        }
        if let Some(acc) = picked_accent {
            self.set_accent(acc, ui);
        }
        if let Some(scale) = picked_scale {
            self.set_text_scale(scale, ui);
        }
        if let Some(scheme) = picked_scheme {
            self.select_font_scheme(scheme, ui);
        }
        if let Some(choice) = picked_ui_font {
            self.select_ui_font(choice, ui);
        }
        if let Some(choice) = picked_mono_font {
            self.select_mono_font(choice, ui);
        }
        if toggle_custom_fonts {
            self.custom_fonts_expanded = !self.custom_fonts_expanded;
        }
        if reduce_motion != self.reduce_motion {
            self.set_reduce_motion(reduce_motion, ui);
        }
        if hide_accounts != self.hide_accounts {
            self.toggle_hide_accounts();
        }
    }

    fn render_font_preset_chips(
        &self,
        ui: &mut Ui<'_>,
        p: &Palette,
        is_mono: bool,
    ) -> Option<Option<String>> {
        let (heading, presets, cur_font) = if is_mono {
            (
                "等宽字体",
                fonts::MONO_PRESETS,
                self.mono_font.as_deref().unwrap_or(""),
            )
        } else {
            (
                "界面字体",
                fonts::UI_PRESETS,
                self.ui_font.as_deref().unwrap_or(""),
            )
        };
        let visible = font_store::filter_visible_presets(presets, &self.installed_fonts);
        let mut chosen: Option<Option<String>> = None;

        ui.column().w_fill().gap(5.0).children(|ui| {
            label(ui, type_scale::SUB, p.text_secondary, heading);
            ui.flow().w_fill().gap(6.0).children(|ui| {
                for (val, chip_label, availability) in visible {
                    let active = cur_font == val;
                    let downloading = !val.is_empty() && self.is_font_downloading(val);
                    let is_downloadable =
                        matches!(availability, font_store::FontAvailability::Downloadable(_));
                    let hover_bg = state_layer_hover(p, active);
                    let (_, resp) = ui
                        .row()
                        .h(26.0)
                        .px(10.0)
                        .gap(4.0)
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
}
