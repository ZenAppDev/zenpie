//! CPUI 主题映射引擎（14 套主题 + 强调色 + 6 套精选字体方案 + 实时动态切字体）与原生玻璃背板钩子。

mod panel;

use std::collections::BTreeSet;
use std::sync::RwLock;

use cpui::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use cpui::{
    Appearance, Color, FontKind, FontSet, FontSpec, FontStack, GenericFamily, TextScale, Theme, Ui,
};

use super::components::{c, c_alpha};
use super::font_store;
use crate::tokens::{
    AccentPreset, AppearanceMode, Palette, ThemePreset, WindowBackdrop, clamp_text_scale, fonts,
    size, type_scale,
};

/// Safe callback registered by `crates/zenpie/src/gui.rs` to apply platform-native
/// Mica / Acrylic / Vibrancy backdrop attributes via `RawWindowHandle` while keeping
/// `zenpie-desktop` strictly `#![forbid(unsafe_code)]`.
pub type BackdropHook = fn(RawWindowHandle, WindowBackdrop, bool);

static BACKDROP_HOOK: RwLock<Option<BackdropHook>> = RwLock::new(None);

/// Custom stack slot reserved for System Default UI (`GenericFamily::SystemUi`).
const SYSTEM_UI_STACK_IDX: u8 = 0;
/// Custom stack slot reserved for classic built-in monospace (or fallback System Mono).
const CLASSIC_MONO_STACK_IDX: u8 = 6;
/// Custom stack slot reserved for modern code monospace (or fallback System Mono).
const MODERN_MONO_STACK_IDX: u8 = 7;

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

/// Build the startup [`cpui::FontSet`] from saved `DesktopPrefs` and cached fonts in
/// `~/.zenpie/data/fonts/`.
///
/// Leaving `ui_font` or `mono_font` as `None` keeps `FontSet::ui` / `FontSet::mono` empty so CPUI
/// resolves the true OS native default font chain (Windows Segoe UI + Microsoft YaHei / macOS
/// SF Pro + PingFang SC / Linux fontconfig). All 6 curated [`fonts::FontScheme`] UI stacks
/// (`Custom(0..6)`) plus 2 monospace stacks (`Custom(6..8)`) are pre-registered in `FontSet::stacks`
/// so switching fonts takes effect immediately at runtime via CPUI 0.3 container font inheritance.
pub fn build_font_set(ui_font: Option<&str>, mono_font: Option<&str>) -> FontSet {
    let mut set = FontSet::default();
    set.cjk_language = Some("zh-CN".to_string());

    if let Some(fam) = norm_opt(ui_font) {
        let mut ui_specs = Vec::new();
        push_family_spec(&mut ui_specs, fam);
        set.ui = ui_specs;
    }

    let boot_mono = norm_opt(mono_font);
    if let Some(fam) = boot_mono {
        let mut mono_specs = Vec::new();
        push_family_spec(&mut mono_specs, fam);
        set.mono = mono_specs;
    }

    // Slots 0..6: all 6 curated FontScheme UI stacks (slot 0 = true OS System Default).
    for &scheme in fonts::FontScheme::ALL {
        let mut stack = Vec::new();
        if let Some(fam) = scheme.ui_font() {
            push_family_spec(&mut stack, fam);
        }
        stack.push(FontSpec::Generic(GenericFamily::SystemUi));
        let _ = set.add(FontStack::proportional(stack));
    }

    // Slots 6..8: live monospace switching slots (classic mono + modern code / system default mono).
    let boot_is_classic =
        boot_mono.is_some_and(|m| m.eq_ignore_ascii_case(fonts::classic_mono_font()));
    let boot_is_other_custom = boot_mono.is_some()
        && !boot_is_classic
        && !boot_mono.is_some_and(|m| m.eq_ignore_ascii_case(fonts::default_mono_font()));

    let slot6_specs = if boot_is_classic {
        vec![
            FontSpec::Name(fonts::default_mono_font().to_string()),
            FontSpec::Generic(GenericFamily::Monospace),
        ]
    } else {
        vec![
            FontSpec::Name(fonts::classic_mono_font().to_string()),
            FontSpec::Generic(GenericFamily::Monospace),
        ]
    };
    let _ = set.add(FontStack::monospaced(slot6_specs));

    let mut slot7_specs = Vec::new();
    if boot_is_other_custom {
        slot7_specs.push(FontSpec::Name(fonts::default_mono_font().to_string()));
        slot7_specs.push(FontSpec::Generic(GenericFamily::Monospace));
    } else {
        for fam in ["JetBrains Mono", "IBM Plex Mono", "Fira Code"] {
            push_family_spec(&mut slot7_specs, fam);
        }
        slot7_specs.push(FontSpec::Generic(GenericFamily::Monospace));
    }
    let _ = set.add(FontStack::monospaced(slot7_specs));

    set
}

/// Resolve the active UI [`FontKind`] for live runtime switching and report whether the chosen
/// family is applied immediately (`true`) or waiting for a restart (`false`).
pub(in crate::ui) fn live_ui_font_kind(
    current: Option<&str>,
    startup: Option<&str>,
    startup_registered: &BTreeSet<String>,
) -> (FontKind, bool) {
    let cur = norm_opt(current);
    let boot = norm_opt(startup);
    if same_opt_ci(cur, boot) {
        return (FontKind::Ui, true);
    }
    let Some(fam) = cur else {
        return (FontKind::Custom(SYSTEM_UI_STACK_IDX), true);
    };
    if fam.eq_ignore_ascii_case(fonts::default_ui_font()) {
        return if boot.is_none() {
            (FontKind::Ui, true)
        } else {
            (FontKind::Custom(SYSTEM_UI_STACK_IDX), true)
        };
    }
    for (idx, &scheme) in fonts::FontScheme::ALL.iter().enumerate() {
        if let Some(target) = scheme.ui_font()
            && target.eq_ignore_ascii_case(fam)
        {
            if font_store::is_font_installed(startup_registered, target) {
                return (FontKind::Custom(idx as u8), true);
            }
            return (FontKind::Ui, false);
        }
    }
    (FontKind::Ui, false)
}

/// Resolve the active monospace [`FontKind`] for live preview rendering and report whether the
/// chosen family is applied immediately (`true`) or waiting for a restart (`false`).
pub(in crate::ui) fn live_mono_font_kind(
    current: Option<&str>,
    startup: Option<&str>,
    startup_registered: &BTreeSet<String>,
) -> (FontKind, bool) {
    let cur = norm_opt(current);
    let boot = norm_opt(startup);
    if same_opt_ci(cur, boot) {
        return (FontKind::Mono, true);
    }
    let boot_is_classic = boot.is_some_and(|b| b.eq_ignore_ascii_case(fonts::classic_mono_font()));
    let boot_is_default =
        boot.is_none() || boot.is_some_and(|b| b.eq_ignore_ascii_case(fonts::default_mono_font()));
    let boot_is_other_custom = !boot_is_classic && !boot_is_default;

    let wants_default =
        cur.is_none() || cur.is_some_and(|c| c.eq_ignore_ascii_case(fonts::default_mono_font()));
    if wants_default {
        return if boot_is_default {
            (FontKind::Mono, true)
        } else if boot_is_classic {
            (FontKind::Custom(CLASSIC_MONO_STACK_IDX), true)
        } else {
            (FontKind::Custom(MODERN_MONO_STACK_IDX), true)
        };
    }

    let Some(fam) = cur else {
        return (FontKind::Mono, true);
    };
    if fam.eq_ignore_ascii_case(fonts::classic_mono_font()) {
        return if boot_is_classic {
            (FontKind::Mono, true)
        } else {
            (FontKind::Custom(CLASSIC_MONO_STACK_IDX), true)
        };
    }
    if !boot_is_other_custom
        && fam.eq_ignore_ascii_case("JetBrains Mono")
        && font_store::is_font_installed(startup_registered, "JetBrains Mono")
    {
        return (FontKind::Custom(MODERN_MONO_STACK_IDX), true);
    }
    (FontKind::Mono, false)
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

/// Synchronize ZenPie theme pair, appearance mode, and text scale into CPUI.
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

#[cfg(test)]
mod tests {
    use super::*;

    #[core::prelude::v1::test]
    fn system_default_font_set_leaves_ui_and_mono_empty_and_registers_eight_live_stacks() {
        let set = build_font_set(None, None);
        assert!(
            set.ui.is_empty(),
            "SystemDefault UI must leave FontSet::ui empty for true OS native fallback"
        );
        assert!(
            set.mono.is_empty(),
            "SystemDefault Mono must leave FontSet::mono empty for true OS native fallback"
        );
        assert_eq!(set.stacks.len(), FontSet::MAX_STACKS);
        assert_eq!(
            font_scheme_preview_kind(fonts::FontScheme::SystemDefault),
            FontKind::Custom(0)
        );
    }

    #[core::prelude::v1::test]
    fn live_font_kind_switches_immediately_between_system_default_and_registered_schemes() {
        let registered = font_store::installed_font_set(&[
            fonts::default_ui_font().to_string(),
            fonts::default_mono_font().to_string(),
            fonts::classic_mono_font().to_string(),
            fonts::FontScheme::CjkModern.resolved_ui_font().to_string(),
            "Inter".to_string(),
            "JetBrains Mono".to_string(),
        ]);

        // Booted at SystemDefault -> switching to CjkModern & Developer applies live via Custom slots
        assert_eq!(
            live_ui_font_kind(None, None, &registered),
            (FontKind::Ui, true)
        );
        assert_eq!(
            live_ui_font_kind(fonts::FontScheme::CjkModern.ui_font(), None, &registered),
            (FontKind::Custom(1), true)
        );
        assert_eq!(
            live_ui_font_kind(Some("Inter"), None, &registered),
            (FontKind::Custom(3), true)
        );
        // Freshly downloaded font not present at startup reports restart-needed honestly
        assert_eq!(
            live_ui_font_kind(Some("LXGW WenKai"), None, &registered),
            (FontKind::Ui, false)
        );

        // Booted with a custom font -> switching back to System Default applies live via Custom(0)
        assert_eq!(
            live_ui_font_kind(None, Some("Inter"), &registered),
            (FontKind::Custom(SYSTEM_UI_STACK_IDX), true)
        );

        // Mono live switching from System Default to Classic Mono & JetBrains Mono
        assert_eq!(
            live_mono_font_kind(None, None, &registered),
            (FontKind::Mono, true)
        );
        assert_eq!(
            live_mono_font_kind(Some(fonts::classic_mono_font()), None, &registered),
            (FontKind::Custom(CLASSIC_MONO_STACK_IDX), true)
        );
        assert_eq!(
            live_mono_font_kind(Some("JetBrains Mono"), None, &registered),
            (FontKind::Custom(MODERN_MONO_STACK_IDX), true)
        );
        // Booted with Classic Mono -> switching back to System Default uses Custom(6)
        assert_eq!(
            live_mono_font_kind(None, Some(fonts::classic_mono_font()), &registered),
            (FontKind::Custom(CLASSIC_MONO_STACK_IDX), true)
        );
    }
}
