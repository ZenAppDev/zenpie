mod panel;

use super::components::{c, c_alpha};
use cpui::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use cpui::{Appearance, Color, FontSet, Gradient, TextScale, Theme, Ui};
use desktop_model::tokens::{
    AppearanceMode, Palette, ThemePreset, WallpaperGradient, WindowBackdrop, clamp_text_scale,
    size, type_scale,
};
use std::sync::RwLock;

pub type BackdropHook = fn(RawWindowHandle, WindowBackdrop, bool);
static BACKDROP_HOOK: RwLock<Option<BackdropHook>> = RwLock::new(None);

pub fn register_backdrop_hook(hook: BackdropHook) {
    if let Ok(mut guard) = BACKDROP_HOOK.write() {
        *guard = Some(hook);
    }
}

pub fn apply_window_backdrop(ui: &Ui<'_>, backdrop: WindowBackdrop, is_dark: bool) {
    if let Some(hook) = BACKDROP_HOOK.read().ok().and_then(|g| *g)
        && let Ok(handle) = ui.window_handle()
    {
        hook(handle.as_raw(), backdrop, is_dark);
    }
}

pub const fn cpui_appearance(mode: AppearanceMode) -> Appearance {
    match mode {
        AppearanceMode::Light => Appearance::Light,
        AppearanceMode::Dark => Appearance::Dark,
        AppearanceMode::System => Appearance::System,
    }
}

pub fn to_cpui_gradient(g: WallpaperGradient) -> Gradient {
    Gradient::linear(g.angle, c(g.from), c(g.to)).via(c(g.via))
}

pub fn wallpaper_gradient_for(p: &Palette) -> Option<Gradient> {
    p.canvas_gradient.map(to_cpui_gradient)
}

pub fn palette_to_cpui_theme(p: &Palette, reduce_motion: bool) -> Theme {
    let dark = p.is_dark();
    let fg = c(if dark { 0x18181B } else { 0xFFFFFF });
    let base = if dark { Theme::dark() } else { Theme::light() };
    Theme {
        background: c(p.canvas),
        foreground: c(p.text_primary),
        surface: c(p.elevated),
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
        danger_foreground: fg,
        success: c(p.ok),
        success_foreground: fg,
        warning: c(p.warn),
        warning_foreground: fg,
        ring: c_alpha(p.accent, if dark { 0.42 } else { 0.28 }),
        shadow: Color::hex(0x000000).alpha(if dark { 0.34 } else { 0.07 }),
        scrim: Color::hex(0x000000).alpha(if dark { 0.52 } else { 0.28 }),
        tooltip: c(if dark { 0xE8EAED } else { 0x303134 }),
        tooltip_foreground: c(if dark { 0x181C24 } else { 0xF8FAFD }),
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

pub fn theme_pair_for(preset: ThemePreset, reduce_motion: bool) -> (Theme, Theme) {
    (
        palette_to_cpui_theme(&Palette::resolve(preset, false), reduce_motion),
        palette_to_cpui_theme(&Palette::resolve(preset, true), reduce_motion),
    )
}

pub fn build_font_set() -> FontSet {
    let mut set = FontSet::default();
    set.cjk_language = Some("zh-CN".to_string());
    set
}

pub fn apply_theme_to_ui(
    ui: &mut Ui<'_>,
    preset: ThemePreset,
    mode: AppearanceMode,
    text_scale: f32,
    reduce_motion: bool,
) {
    let (light, dark) = theme_pair_for(preset, reduce_motion);
    ui.set_themes(light, dark);
    ui.set_appearance(cpui_appearance(mode));
    ui.set_text_scale(TextScale::Fixed(clamp_text_scale(text_scale)));
}
