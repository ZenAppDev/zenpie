mod panel;

use super::components::{c, c_alpha};
use super::font_store;
use cpui::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use cpui::{
    Appearance, Color, FontKind, FontSet, FontSpec, FontStack, GenericFamily, TextScale, Theme, Ui,
};
use desktop_model::tokens::{
    AppearanceMode, Palette, ThemePreset, WindowBackdrop, clamp_text_scale, fonts, size, type_scale,
};
use std::collections::BTreeSet;
use std::sync::RwLock;

pub type BackdropHook = fn(RawWindowHandle, WindowBackdrop, bool);
static BACKDROP_HOOK: RwLock<Option<BackdropHook>> = RwLock::new(None);
const SYSTEM_UI_STACK_IDX: u8 = 0;
const CLASSIC_MONO_STACK_IDX: u8 = 6;
const MODERN_MONO_STACK_IDX: u8 = 7;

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
    if desktop_model::util::has_exact_system_font(trimmed) {
        specs.push(FontSpec::Name(trimmed.to_string()));
    }
}

fn single_family_specs(family: &str) -> Vec<FontSpec> {
    let mut specs = Vec::new();
    push_family_spec(&mut specs, family);
    specs
}

fn norm_opt(opt: Option<&str>) -> Option<&str> {
    opt.map(str::trim).filter(|s| !s.is_empty())
}

fn same_opt_ci(a: Option<&str>, b: Option<&str>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(x), Some(y)) => x.eq_ignore_ascii_case(y),
        _ => false,
    }
}

pub fn build_font_set(ui_font: Option<&str>, mono_font: Option<&str>) -> FontSet {
    let mut set = FontSet::default();
    set.cjk_language = Some("zh-CN".to_string());
    if let Some(fam) = norm_opt(ui_font) {
        set.ui = single_family_specs(fam);
    }
    let boot_mono = norm_opt(mono_font);
    if let Some(fam) = boot_mono {
        set.mono = single_family_specs(fam);
    }
    for &scheme in fonts::FontScheme::ALL {
        let mut stack = scheme.ui_font().map_or_else(Vec::new, single_family_specs);
        stack.push(FontSpec::Generic(GenericFamily::SystemUi));
        let _ = set.add(FontStack::proportional(stack));
    }
    let boot_is_classic =
        boot_mono.is_some_and(|m| m.eq_ignore_ascii_case(fonts::classic_mono_font()));
    let boot_is_other = boot_mono.is_some()
        && !boot_is_classic
        && !boot_mono.is_some_and(|m| m.eq_ignore_ascii_case(fonts::default_mono_font()));
    let slot6_fam = if boot_is_classic {
        fonts::default_mono_font()
    } else {
        fonts::classic_mono_font()
    };
    let mut slot6 = Vec::new();
    push_family_spec(&mut slot6, slot6_fam);
    slot6.push(FontSpec::Generic(GenericFamily::Monospace));
    let _ = set.add(FontStack::monospaced(slot6));
    let mut slot7 = Vec::new();
    if boot_is_other {
        push_family_spec(&mut slot7, fonts::default_mono_font());
    } else {
        for fam in ["JetBrains Mono", "IBM Plex Mono", "Fira Code"] {
            push_family_spec(&mut slot7, fam);
        }
    }
    slot7.push(FontSpec::Generic(GenericFamily::Monospace));
    let _ = set.add(FontStack::monospaced(slot7));
    set
}

pub fn live_ui_font_kind(
    current: Option<&str>,
    startup: Option<&str>,
    startup_registered: &BTreeSet<String>,
) -> (FontKind, bool) {
    let (cur, boot) = (norm_opt(current), norm_opt(startup));
    if same_opt_ci(cur, boot) {
        return (FontKind::Ui, true);
    }
    let Some(fam) = cur else {
        return (FontKind::Custom(SYSTEM_UI_STACK_IDX), true);
    };
    if fam.eq_ignore_ascii_case(fonts::default_ui_font()) {
        return (
            if boot.is_none() {
                FontKind::Ui
            } else {
                FontKind::Custom(SYSTEM_UI_STACK_IDX)
            },
            true,
        );
    }
    for (idx, &scheme) in fonts::FontScheme::ALL.iter().enumerate() {
        if let Some(target) = scheme.ui_font()
            && target.eq_ignore_ascii_case(fam)
        {
            return if font_store::is_font_installed(startup_registered, target) {
                (FontKind::Custom(idx as u8), true)
            } else {
                (FontKind::Ui, false)
            };
        }
    }
    (FontKind::Ui, false)
}

pub fn live_mono_font_kind(
    current: Option<&str>,
    startup: Option<&str>,
    startup_registered: &BTreeSet<String>,
) -> (FontKind, bool) {
    let (cur, boot) = (norm_opt(current), norm_opt(startup));
    if same_opt_ci(cur, boot) {
        return (FontKind::Mono, true);
    }
    let boot_is_classic = boot.is_some_and(|b| b.eq_ignore_ascii_case(fonts::classic_mono_font()));
    let boot_is_default =
        boot.is_none() || boot.is_some_and(|b| b.eq_ignore_ascii_case(fonts::default_mono_font()));
    if cur.is_none() || cur.is_some_and(|c| c.eq_ignore_ascii_case(fonts::default_mono_font())) {
        let kind = if boot_is_default {
            FontKind::Mono
        } else if boot_is_classic {
            FontKind::Custom(CLASSIC_MONO_STACK_IDX)
        } else {
            FontKind::Custom(MODERN_MONO_STACK_IDX)
        };
        return (kind, true);
    }
    let Some(fam) = cur else {
        return (FontKind::Mono, true);
    };
    if fam.eq_ignore_ascii_case(fonts::classic_mono_font()) {
        return (
            if boot_is_classic {
                FontKind::Mono
            } else {
                FontKind::Custom(CLASSIC_MONO_STACK_IDX)
            },
            true,
        );
    }
    if (boot_is_classic || boot_is_default)
        && fam.eq_ignore_ascii_case("JetBrains Mono")
        && font_store::is_font_installed(startup_registered, "JetBrains Mono")
    {
        return (FontKind::Custom(MODERN_MONO_STACK_IDX), true);
    }
    (FontKind::Mono, false)
}

pub fn font_scheme_preview_kind(scheme: fonts::FontScheme) -> FontKind {
    fonts::FontScheme::ALL
        .iter()
        .position(|&s| s == scheme)
        .map_or(FontKind::Ui, |idx| FontKind::Custom(idx as u8))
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
