//! ZenPie Desktop visual tokens, curated themes (`GraphiteLight` / `GraphiteDark` default per
//! `ADR-0008`), dynamic accents, concentric radii, soft semantic fills, and typography scale.
//!
//! Pure data with zero `gpui` dependency so the rendering layer and headless layout tests share the
//! exact same source of truth.

use serde::{Deserialize, Serialize};

mod accents;
pub mod fonts;
mod surfaces;

pub use accents::{AccentPreset, AccentRoles};
pub use fonts::{
    DEFAULT_TEXT_SCALE, MAX_TEXT_SCALE, MIN_TEXT_SCALE, TEXT_SCALE_STEPS, clamp_text_scale,
    contrast_ratio, format_text_scale, grid_columns, sidebar_collapsed, size, step_text_scale,
    type_scale,
};

use surfaces::{
    SURFACE_GRAPHITE_DARK, SURFACE_GRAPHITE_LIGHT, compose_palette, surface_for_preset,
};

/// Native window backdrop material mapped to GPUI `WindowBackgroundAppearance`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum WindowBackdrop {
    /// Solid opaque surface.
    #[default]
    Opaque,
    /// Per-pixel transparent window surface where GPUI paints its own rounded card directly
    /// (used for Windows tray popups so DirectComposition alpha clips cleanly without DWM corner artifacts).
    Transparent,
    /// Windows 11 Mica backdrop (falls back to `Blurred` on macOS/Linux).
    Mica,
    /// Windows 11 Mica Alt backdrop (falls back to `Blurred` on macOS/Linux).
    MicaAlt,
    /// Cross-platform native blur vibrancy (`Blurred`).
    Blurred,
}

/// Pure-data linear gradient specification for translucent gradient shell themes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GradientSpec {
    /// Clockwise angle in degrees (`0.0` = top, `135.0` = top-left to bottom-right).
    pub angle_deg: f32,
    /// Start stop color (`0xRRGGBB`).
    pub start_rgb: u32,
    /// Start stop opacity (`0.0..=1.0`).
    pub start_alpha: f32,
    /// End stop color (`0xRRGGBB`).
    pub end_rgb: u32,
    /// End stop opacity (`0.0..=1.0`).
    pub end_alpha: f32,
}

/// Pure-data shadow layer specification `(offset_y, blur_radius, spread_radius, alpha)` for
/// segmented thumbs, interactive cards, and elevated popovers/sheets.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ShadowLayerSpec {
    /// Vertical offset in logical pixels.
    pub offset_y: f32,
    /// Blur radius in logical pixels.
    pub blur: f32,
    /// Spread radius in logical pixels.
    pub spread: f32,
    /// Black shadow alpha (`0.0..=1.0`).
    pub alpha: f32,
}

/// Fourteen curated theme presets (Graphite default pair per `ADR-0008`, Google M3, editorial,
/// nordic, frosted glass, and dual-polarity ambient gradients).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThemePreset {
    /// 纯净石墨浅色 · Pure Graphite Light (`ADR-0008` default).
    #[default]
    GraphiteLight,
    /// 纯净石墨深色 · Pure Graphite Dark (default dark for `AppearanceMode::System`).
    GraphiteDark,
    /// 纯净浅色 · Google Clean Light.
    GoogleLight,
    /// 炭墨深色 · Google Carbon Dark.
    GoogleDark,
    /// 暖纸书卷 · Warm Paper (opaque light).
    WarmPaper,
    /// 暮咖暖黑 · Warm Espresso (opaque dark).
    EspressoDark,
    /// 北欧冰蓝 · Nordic Frost (opaque light).
    NordicFrost,
    /// 午夜深蓝 · Midnight Fjord (opaque dark).
    MidnightNord,
    /// 磨砂冰白 · Frosted Glass Light.
    FrostedLight,
    /// 磨砂黑曜 · Frosted Obsidian.
    FrostedObsidian,
    /// 极光渐变 · Gemini Aurora.
    AuroraGlass,
    /// 晨雾渐变 · Morning Mist.
    MistGradient,
    /// 晚霞渐变 · Warm Sunset.
    SunsetGlass,
    /// 樱雾渐变 · Sakura Silk.
    SakuraGlass,
}

impl ThemePreset {
    /// Ordered list of all 14 curated theme presets for UI pickers and exhaustive tests.
    pub const ALL: &'static [Self] = &[
        Self::GraphiteLight,
        Self::GraphiteDark,
        Self::GoogleLight,
        Self::GoogleDark,
        Self::WarmPaper,
        Self::EspressoDark,
        Self::NordicFrost,
        Self::MidnightNord,
        Self::FrostedLight,
        Self::FrostedObsidian,
        Self::AuroraGlass,
        Self::MistGradient,
        Self::SunsetGlass,
        Self::SakuraGlass,
    ];

    /// Stable persistence / CLI key.
    pub const fn as_key(self) -> &'static str {
        match self {
            Self::GraphiteLight => "graphite_light",
            Self::GraphiteDark => "graphite_dark",
            Self::GoogleLight => "google_light",
            Self::GoogleDark => "google_dark",
            Self::WarmPaper => "warm_paper",
            Self::EspressoDark => "espresso_dark",
            Self::NordicFrost => "nordic_frost",
            Self::MidnightNord => "midnight_nord",
            Self::FrostedLight => "frosted_light",
            Self::FrostedObsidian => "frosted_obsidian",
            Self::AuroraGlass => "aurora_glass",
            Self::MistGradient => "mist_gradient",
            Self::SunsetGlass => "sunset_glass",
            Self::SakuraGlass => "sakura_glass",
        }
    }

    /// Parse a persisted or legacy theme key.
    pub fn parse(key: &str) -> Option<Self> {
        match key {
            "graphite_light" | "light" => Some(Self::GraphiteLight),
            "graphite_dark" | "dark" => Some(Self::GraphiteDark),
            "google_light" => Some(Self::GoogleLight),
            "google_dark" => Some(Self::GoogleDark),
            "warm_paper" => Some(Self::WarmPaper),
            "espresso_dark" => Some(Self::EspressoDark),
            "nordic_frost" => Some(Self::NordicFrost),
            "midnight_nord" => Some(Self::MidnightNord),
            "frosted_light" => Some(Self::FrostedLight),
            "frosted_obsidian" => Some(Self::FrostedObsidian),
            "aurora_glass" => Some(Self::AuroraGlass),
            "mist_gradient" => Some(Self::MistGradient),
            "sunset_glass" => Some(Self::SunsetGlass),
            "sakura_glass" => Some(Self::SakuraGlass),
            _ => None,
        }
    }

    /// Concise Chinese display label.
    pub const fn label(self) -> &'static str {
        match self {
            Self::GraphiteLight => "纯净石墨浅色",
            Self::GraphiteDark => "纯净石墨深色",
            Self::GoogleLight => "纯净浅色",
            Self::GoogleDark => "炭墨深色",
            Self::WarmPaper => "暖纸书卷",
            Self::EspressoDark => "暮咖暖黑",
            Self::NordicFrost => "北欧冰蓝",
            Self::MidnightNord => "午夜深蓝",
            Self::FrostedLight => "磨砂冰白",
            Self::FrostedObsidian => "磨砂黑曜",
            Self::AuroraGlass => "极光渐变",
            Self::MistGradient => "晨雾渐变",
            Self::SunsetGlass => "晚霞渐变",
            Self::SakuraGlass => "樱雾渐变",
        }
    }

    /// English subtitle for theme preview cards.
    pub const fn subtitle(self) -> &'static str {
        match self {
            Self::GraphiteLight => "Pure Graphite Light",
            Self::GraphiteDark => "Pure Graphite Dark",
            Self::GoogleLight => "Google Clean Light",
            Self::GoogleDark => "Google Carbon Dark",
            Self::WarmPaper => "Warm Paper",
            Self::EspressoDark => "Warm Espresso",
            Self::NordicFrost => "Nordic Frost",
            Self::MidnightNord => "Midnight Fjord",
            Self::FrostedLight => "Frosted Glass Light",
            Self::FrostedObsidian => "Frosted Obsidian",
            Self::AuroraGlass => "Gemini Aurora",
            Self::MistGradient => "Morning Mist",
            Self::SunsetGlass => "Warm Sunset",
            Self::SakuraGlass => "Sakura Silk",
        }
    }

    /// Default polarity of this preset when not overridden by `AppearanceMode`.
    pub const fn is_dark(self) -> bool {
        matches!(
            self,
            Self::GraphiteDark
                | Self::GoogleDark
                | Self::EspressoDark
                | Self::MidnightNord
                | Self::FrostedObsidian
        )
    }

    /// Whether this preset uses native translucency / vibrancy backdrop.
    pub const fn is_translucent(self) -> bool {
        matches!(
            self,
            Self::FrostedLight
                | Self::FrostedObsidian
                | Self::AuroraGlass
                | Self::MistGradient
                | Self::SunsetGlass
                | Self::SakuraGlass
        )
    }

    /// Whether this preset renders a dual-polarity ambient linear gradient shell.
    pub const fn is_gradient(self) -> bool {
        matches!(
            self,
            Self::AuroraGlass | Self::MistGradient | Self::SunsetGlass | Self::SakuraGlass
        )
    }

    /// Adapt preset family to a requested light/dark polarity.
    pub const fn with_polarity(self, dark: bool) -> Self {
        match (self, dark) {
            (Self::GraphiteLight | Self::GraphiteDark, true) => Self::GraphiteDark,
            (Self::GraphiteLight | Self::GraphiteDark, false) => Self::GraphiteLight,
            (Self::GoogleLight | Self::GoogleDark, true) => Self::GoogleDark,
            (Self::GoogleLight | Self::GoogleDark, false) => Self::GoogleLight,
            (Self::WarmPaper | Self::EspressoDark, true) => Self::EspressoDark,
            (Self::WarmPaper | Self::EspressoDark, false) => Self::WarmPaper,
            (Self::NordicFrost | Self::MidnightNord, true) => Self::MidnightNord,
            (Self::NordicFrost | Self::MidnightNord, false) => Self::NordicFrost,
            (Self::FrostedLight | Self::FrostedObsidian, true) => Self::FrostedObsidian,
            (Self::FrostedLight | Self::FrostedObsidian, false) => Self::FrostedLight,
            (Self::AuroraGlass, _) => Self::AuroraGlass,
            (Self::MistGradient, _) => Self::MistGradient,
            (Self::SunsetGlass, _) => Self::SunsetGlass,
            (Self::SakuraGlass, _) => Self::SakuraGlass,
        }
    }

    /// Preview swatch `(shell_rgb, canvas_rgb, accent_hint_rgb)` for theme pickers.
    pub const fn preview_colors(self, dark_override: bool) -> (u32, u32, u32) {
        match self {
            Self::GraphiteLight => (0xF4F4F6, 0xFFFFFF, 0xE6E6EB),
            Self::GraphiteDark => (0x161618, 0x1E1E22, 0x34343C),
            Self::GoogleLight => (0xF0F4F9, 0xFFFFFF, 0xD3E3FD),
            Self::GoogleDark => (0x13161C, 0x1B1F27, 0x004A77),
            Self::WarmPaper => (0xEFECE4, 0xFBF9F4, 0xE6DFD1),
            Self::EspressoDark => (0x181512, 0x211D19, 0x45392F),
            Self::NordicFrost => (0xE6EDF5, 0xF9FBFD, 0xCFE0F5),
            Self::MidnightNord => (0x0E1522, 0x151E2E, 0x213657),
            Self::FrostedLight => (0xE5EEF8, 0xFFFFFF, 0xD3E3FD),
            Self::FrostedObsidian => (0x0F1218, 0x161A22, 0x004A77),
            Self::AuroraGlass => {
                if dark_override {
                    (0x1E2240, 0x181C2A, 0x3A357A)
                } else {
                    (0xDDE7FA, 0xFCFDFE, 0xEAE0FA)
                }
            }
            Self::MistGradient => {
                if dark_override {
                    (0x152924, 0x16201F, 0x1F3B36)
                } else {
                    (0xDCEBE4, 0xFCFEFD, 0xE2EAF2)
                }
            }
            Self::SunsetGlass => {
                if dark_override {
                    (0x2E1A22, 0x201820, 0x542B3E)
                } else {
                    (0xFCE7D8, 0xFFFDFB, 0xF7DFEA)
                }
            }
            Self::SakuraGlass => {
                if dark_override {
                    (0x2A1725, 0x1E1622, 0x4F2747)
                } else {
                    (0xF8E3EB, 0xFFFDFE, 0xEAE2F8)
                }
            }
        }
    }

    /// Optional ambient gradient spec for rendering real linear-gradient theme preview swatches.
    pub const fn preview_gradient(self, dark_override: bool) -> Option<GradientSpec> {
        let dark = if self.is_gradient() {
            dark_override
        } else {
            self.is_dark()
        };
        Palette::resolve(self, AccentPreset::Graphite, dark).shell_gradient
    }
}

/// Appearance polarity mode (`system` | `light` | `dark`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AppearanceMode {
    /// Follow the operating system light/dark setting dynamically.
    System,
    /// Force light polarity (default).
    #[default]
    Light,
    /// Force dark polarity.
    Dark,
}

impl AppearanceMode {
    /// All supported appearance modes.
    pub const ALL: &'static [Self] = &[Self::System, Self::Light, Self::Dark];

    /// Stable persistence key.
    pub const fn as_key(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }

    /// Concise display label.
    pub const fn label(self) -> &'static str {
        match self {
            Self::System => "跟随系统",
            Self::Light => "浅色",
            Self::Dark => "深色",
        }
    }

    /// Resolve whether the active surface should render in dark polarity.
    pub const fn resolve_dark(self, preset: ThemePreset, system_is_dark: bool) -> bool {
        match self {
            Self::Light => false,
            Self::Dark => true,
            Self::System => {
                let _ = preset;
                system_is_dark
            }
        }
    }
}

/// Complete resolved theme palette. Colors are `0xRRGGBB`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Palette {
    /// Main workspace inner sheet surface (`surface_canvas`).
    pub canvas: u32,
    /// Outer shell, topbar, and navigation drawer chrome (`surface_dim`).
    pub sidebar: u32,
    /// Elevated popovers, drawers, sheets, and menus.
    pub elevated: u32,
    /// Subtle inline expanded editor surface (`surface_container_low`).
    pub surface_container_low: u32,
    /// Subtle tonal container inside the workspace (`surface_container`).
    pub surface_container: u32,
    /// Stronger tonal container / TopBar search pill (`surface_container_high`).
    pub surface_container_high: u32,
    /// 1-step deeper segmented track fill so the elevated thumb pops cleanly.
    pub segment_track: u32,
    /// Elevated segmented sliding thumb fill.
    pub segment_thumb: u32,
    /// Interactive row hover tint.
    pub hover: u32,
    /// Subtle 1px tonal divider (`border_subtle` / `outline_variant`).
    pub hairline: u32,
    /// Stronger input / active control outline (`border_strong`).
    pub border_strong: u32,
    /// Primary headings, body prose, and input values.
    pub text_primary: u32,
    /// Secondary labels, table headers, and helper copy (`>= 4.5:1`).
    pub text_secondary: u32,
    /// Tertiary timestamps, hints, and muted metadata (`>= 4.5:1` on canvas).
    pub text_tertiary: u32,
    /// Primary interactive accent (`primary`).
    pub accent: u32,
    /// Primary hover accent.
    pub accent_hover: u32,
    /// Primary pressed accent.
    pub accent_active: u32,
    /// High-contrast ink rendered on top of `accent` (`on_primary`).
    pub on_primary: u32,
    /// High-contrast accent text/link color on `canvas` & `elevated`.
    pub accent_text: u32,
    /// Tonal container fill for active nav pills (`primary_container`).
    pub primary_container: u32,
    /// High-contrast ink inside `primary_container` (`on_primary_container`).
    pub on_primary_container: u32,
    /// Semantic healthy / synced status.
    pub ok: u32,
    /// Dedicated soft semantic healthy tint.
    pub ok_soft: u32,
    /// Semantic warning / drift / cooldown status.
    pub warn: u32,
    /// Dedicated soft semantic warning tint.
    pub warn_soft: u32,
    /// Semantic error / offline / isolated status.
    pub error: u32,
    /// Dedicated soft semantic error tint.
    pub error_soft: u32,
    /// Semantic informational / remote workspace status.
    pub info: u32,
    /// Dedicated soft semantic informational tint.
    pub info_soft: u32,
    /// Whether this resolved palette is dark.
    pub dark: bool,
    /// Native window backdrop material.
    pub backdrop: WindowBackdrop,
    /// Opacity applied to outer shell chrome (`1.0` for solid, `~0.64-0.76` for glass).
    pub shell_alpha: f32,
    /// Opacity applied to inner rounded workspace sheet (`1.0` for solid, `~0.84` for glass).
    pub canvas_alpha: f32,
    /// Opacity applied to elevated popovers and sheets (`1.0` for solid, `~0.90` for glass).
    pub elevated_alpha: f32,
    /// Optional ambient linear gradient behind translucent gradient themes.
    pub shell_gradient: Option<GradientSpec>,
}

/// Default Pure Graphite Light palette (`GraphiteLight` + `Graphite`, `ADR-0008`).
pub const LIGHT: Palette = compose_palette(SURFACE_GRAPHITE_LIGHT, AccentPreset::Graphite);

/// Default Pure Graphite Dark palette (`GraphiteDark` + `Graphite`, `ADR-0008`).
pub const DARK: Palette = compose_palette(SURFACE_GRAPHITE_DARK, AccentPreset::Graphite);

impl Palette {
    /// Resolve a palette for any `(ThemePreset, AccentPreset)` using the preset's native polarity.
    pub const fn for_preset(preset: ThemePreset, accent: AccentPreset) -> Self {
        Self::resolve(preset, accent, preset.is_dark())
    }

    /// Resolve a palette for `(ThemePreset, AccentPreset)` with an explicit dark/light polarity.
    pub const fn resolve(preset: ThemePreset, accent: AccentPreset, dark: bool) -> Self {
        compose_palette(surface_for_preset(preset, dark), accent)
    }

    /// Whether this palette renders in dark polarity.
    pub const fn is_dark(&self) -> bool {
        self.dark
    }

    /// Whether this palette uses translucent glass/gradient backdrop rendering.
    pub const fn is_translucent(&self) -> bool {
        !matches!(self.backdrop, WindowBackdrop::Opaque)
    }

    /// Outer chrome surface (`surface_shell`).
    pub const fn surface_shell(&self) -> u32 {
        self.sidebar
    }

    /// Main workspace inner sheet surface (`surface_canvas`).
    pub const fn surface_canvas(&self) -> u32 {
        self.canvas
    }

    /// Subtle inline expanded editor container (`surface_container_low`).
    pub const fn surface_container_low(&self) -> u32 {
        self.surface_container_low
    }

    /// Subtle tonal section container (`surface_container`).
    pub const fn surface_container(&self) -> u32 {
        self.surface_container
    }

    /// Stronger tonal container (`surface_container_high`).
    pub const fn surface_container_high(&self) -> u32 {
        self.surface_container_high
    }

    /// Subtle 1px divider (`outline_variant`).
    pub const fn outline_variant(&self) -> u32 {
        self.hairline
    }

    /// Primary accent (`primary`).
    pub const fn primary(&self) -> u32 {
        self.accent
    }

    /// Ink on `primary` (`on_primary`).
    pub const fn on_primary(&self) -> u32 {
        self.on_primary
    }

    /// Tonal active pill surface (`primary_container`).
    pub const fn primary_container(&self) -> u32 {
        self.primary_container
    }

    /// Ink inside `primary_container` (`on_primary_container`).
    pub const fn on_primary_container(&self) -> u32 {
        self.on_primary_container
    }

    /// High-contrast accent text color on `canvas` and `elevated`.
    pub const fn accent_text(&self) -> u32 {
        self.accent_text
    }

    /// Primary button hover fill.
    pub const fn accent_hover(&self) -> u32 {
        self.accent_hover
    }

    /// Primary button active fill.
    pub const fn accent_active(&self) -> u32 {
        self.accent_active
    }

    /// Subtle raised surface (table header, code chip, tonal section).
    pub const fn surface_subtle(&self) -> u32 {
        self.surface_container
    }

    /// Segmented control track fill.
    pub const fn segment_track(&self) -> u32 {
        self.segment_track
    }

    /// Segmented control elevated thumb fill.
    pub const fn segment_thumb(&self) -> u32 {
        self.segment_thumb
    }

    /// Legacy alias for segmented control active thumb fill.
    pub const fn segment_active(&self) -> u32 {
        self.segment_thumb
    }

    /// Stronger border for inputs, outlined buttons, and focused containers.
    pub const fn border_strong(&self) -> u32 {
        self.border_strong
    }

    /// Tertiary muted ink (timestamps, hints, placeholders).
    pub const fn text_tertiary(&self) -> u32 {
        self.text_tertiary
    }

    /// Pure-data 2-layer micro-shadow spec for elevated segmented control thumbs.
    pub const fn shadow_thumb_spec(&self) -> [ShadowLayerSpec; 2] {
        if self.dark {
            [
                ShadowLayerSpec {
                    offset_y: 1.0,
                    blur: 2.0,
                    spread: 0.0,
                    alpha: 0.34,
                },
                ShadowLayerSpec {
                    offset_y: 0.0,
                    blur: 0.0,
                    spread: 0.5,
                    alpha: 0.22,
                },
            ]
        } else {
            [
                ShadowLayerSpec {
                    offset_y: 1.0,
                    blur: 2.0,
                    spread: 0.0,
                    alpha: 0.14,
                },
                ShadowLayerSpec {
                    offset_y: 0.0,
                    blur: 0.0,
                    spread: 0.5,
                    alpha: 0.08,
                },
            ]
        }
    }

    /// Pure-data card hover elevation shadow spec (`4px` y-offset, `12px` blur).
    pub const fn shadow_card_hover_spec(&self) -> ShadowLayerSpec {
        ShadowLayerSpec {
            offset_y: 4.0,
            blur: 12.0,
            spread: 0.0,
            alpha: if self.dark { 0.22 } else { 0.06 },
        }
    }

    /// Pure-data overlay / popover / sheet elevation shadow spec (`12px` y-offset, `32px` blur).
    pub const fn shadow_overlay_spec(&self) -> ShadowLayerSpec {
        ShadowLayerSpec {
            offset_y: 12.0,
            blur: 32.0,
            spread: 0.0,
            alpha: if self.dark { 0.42 } else { 0.16 },
        }
    }
}

/// Binary light/dark theme mode kept for CLI (`--theme light|dark`) and early startup.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ThemeMode {
    /// Light polarity (default).
    #[default]
    Light,
    /// Dark polarity.
    Dark,
}

impl ThemeMode {
    /// Corresponding default Graphite palette (`ADR-0008`).
    pub const fn palette(self) -> &'static Palette {
        match self {
            ThemeMode::Light => &LIGHT,
            ThemeMode::Dark => &DARK,
        }
    }

    /// Map into default [`ThemePreset`] (`GraphiteLight` / `GraphiteDark`).
    pub const fn default_preset(self) -> ThemePreset {
        match self {
            ThemeMode::Light => ThemePreset::GraphiteLight,
            ThemeMode::Dark => ThemePreset::GraphiteDark,
        }
    }

    /// Map into [`AppearanceMode`].
    pub const fn appearance_mode(self) -> AppearanceMode {
        match self {
            ThemeMode::Light => AppearanceMode::Light,
            ThemeMode::Dark => AppearanceMode::Dark,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn graphite_defaults_honor_adr_0008_and_concentric_geometry() {
        assert_eq!(ThemePreset::default(), ThemePreset::GraphiteLight);
        assert_eq!(AccentPreset::default(), AccentPreset::Graphite);
        assert_eq!(ThemePreset::GraphiteLight.label(), "纯净石墨浅色");
        assert_eq!(ThemePreset::GraphiteDark.label(), "纯净石墨深色");
        assert_eq!(AccentPreset::Graphite.label(), "石墨中性");
        assert_eq!(
            ThemePreset::GraphiteLight.with_polarity(true),
            ThemePreset::GraphiteDark
        );
        assert_eq!(
            ThemePreset::GraphiteDark.with_polarity(false),
            ThemePreset::GraphiteLight
        );
        assert_eq!(size::TRACK_RADIUS, 10.0);
        assert_eq!(size::CONTROL_RADIUS, 7.0);
        assert_eq!(size::COMPACT_TRACK_RADIUS, 8.0);
        assert_eq!(size::COMPACT_CONTROL_RADIUS, 5.0);
        assert_eq!(size::CARD_RADIUS, 10.0);
        assert_eq!(size::SHEET_RADIUS, 16.0);
    }

    #[test]
    fn graphite_light_and_dark_meet_wcag_aa_including_tertiary_and_semantic_pills() {
        for (name, p) in [("GraphiteLight", LIGHT), ("GraphiteDark", DARK)] {
            assert!(
                contrast_ratio(p.text_primary, p.canvas) >= 13.0,
                "{name} primary on canvas contrast too low"
            );
            assert!(
                contrast_ratio(p.text_secondary, p.canvas) >= 7.0,
                "{name} secondary on canvas contrast too low"
            );
            assert!(
                contrast_ratio(p.text_tertiary, p.canvas) >= 5.5,
                "{name} tertiary on canvas must exceed 5.5:1 (got {:.2})",
                contrast_ratio(p.text_tertiary, p.canvas)
            );
            assert!(
                contrast_ratio(p.on_primary_container, p.primary_container) >= 10.0,
                "{name} active selection pill contrast too low"
            );
            assert!(
                contrast_ratio(p.text_primary, p.surface_container_low) >= 12.0,
                "{name} inline editor surface contrast too low"
            );
            assert!(
                contrast_ratio(p.text_primary, p.segment_thumb) >= 10.0,
                "{name} segmented thumb contrast too low"
            );
            assert_ne!(p.segment_track, p.segment_thumb);
            assert_ne!(p.ok_soft, p.canvas);
            assert_ne!(p.warn_soft, p.canvas);
            assert_ne!(p.error_soft, p.canvas);
            assert_ne!(p.info_soft, p.canvas);
        }
    }
}
