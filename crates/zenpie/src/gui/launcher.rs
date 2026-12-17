use cpui::{Locale, Options, TextScale};
use zenpie_desktop::prefs::{DesktopPrefs, WindowPrefs};
use zenpie_desktop::tokens::{clamp_text_scale, size};
use zenpie_desktop::ui::{brand_icon_light, build_font_set, cpui_appearance, theme_pair_for};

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
        opts = opts.integrated_title_bar(true).transparent(true);
    } else {
        opts = opts.decorations(false);
    }

    if !explicit_size && let (Some(x), Some(y)) = (win_prefs.x, win_prefs.y) {
        opts = opts.position(x, y);
    } else {
        opts = opts.centered();
    }

    if let Some(icon) = brand_icon_light() {
        opts = opts.icon(icon);
    }

    opts
}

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
