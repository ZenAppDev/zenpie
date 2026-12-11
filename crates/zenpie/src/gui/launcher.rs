//! CPUI window `Options` builders for the main ZenPie desktop shell and system tray popups.

use cpui::{Bitmap, Locale, Options, TextScale};
use zenpie_desktop::prefs::{DesktopPrefs, WindowPrefs};
use zenpie_desktop::tokens::{clamp_text_scale, size};
use zenpie_desktop::ui::{build_font_set, cpui_appearance, theme_pair_for};

const WINDOW_ICON_PNG: &[u8] =
    include_bytes!("../../../../assets/brand/png/icon/graphite/zenpie-icon-graphite-light-64.png");

/// Build CPUI [`Options`] for the main desktop window from saved [`DesktopPrefs`] and geometry.
pub(super) fn build_main_window_options(
    prefs: &DesktopPrefs,
    win_prefs: &WindowPrefs,
    explicit_size: bool,
    visible: bool,
) -> Options {
    let (light, dark) = theme_pair_for(prefs.theme_preset, prefs.accent, prefs.reduce_motion);
    let width = win_prefs.width.max(size::MIN_WINDOW.0);
    let height = win_prefs.height.max(size::MIN_WINDOW.1);

    let mut opts = Options::new("ZenPie")
        .size(width, height)
        .min_size(size::MIN_WINDOW.0, size::MIN_WINDOW.1)
        .app_id("dev.zenpie.desktop")
        .locale(Locale::zh_cn())
        .themes(light, dark)
        .appearance(cpui_appearance(prefs.appearance_mode))
        .text_scale(TextScale::Fixed(clamp_text_scale(prefs.text_scale)))
        .fonts(build_font_set(
            prefs.ui_font.as_deref(),
            prefs.mono_font.as_deref(),
        ))
        .visible(visible)
        .focused(visible);

    if cfg!(target_os = "macos") {
        // Keep per-pixel alpha enabled on macOS so switching between opaque and frosted/glass
        // themes takes effect immediately at runtime without recreating the NSWindow; opaque
        // themes still paint 100% alpha and `macos_backdrop` restores `setOpaque(YES)` + shadow.
        opts = opts.integrated_title_bar(true).transparent(true);
    } else {
        opts = opts.decorations(false);
    }

    if !explicit_size && let (Some(x), Some(y)) = (win_prefs.x, win_prefs.y) {
        opts = opts.position(x, y);
    } else {
        opts = opts.centered();
    }

    if let Ok(icon) = Bitmap::from_png(WINDOW_ICON_PNG) {
        opts = opts.icon(icon);
    }

    opts
}

/// Build CPUI [`Options`] for a borderless, floating system-tray popup window (`popover` or `quick menu`).
#[cfg(any(target_os = "windows", target_os = "macos"))]
pub(super) fn build_tray_popup_options(
    title: &str,
    prefs: &DesktopPrefs,
    x: f32,
    y: f32,
    width: f32,
    height: f32,
) -> Options {
    let (light, dark) = theme_pair_for(prefs.theme_preset, prefs.accent, prefs.reduce_motion);
    Options::new(title)
        .size(width, height)
        .position(x, y)
        .resizable(false)
        .decorations(false)
        .transparent(true)
        .always_on_top(true)
        .skip_taskbar(true)
        .focused(true)
        .visible(true)
        .locale(Locale::zh_cn())
        .themes(light, dark)
        .appearance(cpui_appearance(prefs.appearance_mode))
        .text_scale(TextScale::Fixed(clamp_text_scale(prefs.text_scale)))
        .fonts(build_font_set(
            prefs.ui_font.as_deref(),
            prefs.mono_font.as_deref(),
        ))
}
