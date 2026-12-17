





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


#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum WindowBackdrop {
    
    #[default]
    Opaque,
    
    
    Transparent,
    
    Mica,
    
    MicaAlt,
    
    Blurred,
}


#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GradientSpec {
    
    pub angle_deg: f32,
    
    pub start_rgb: u32,
    
    pub start_alpha: f32,
    
    pub end_rgb: u32,
    
    pub end_alpha: f32,
}



#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ShadowLayerSpec {
    
    pub offset_y: f32,
    
    pub blur: f32,
    
    pub spread: f32,
    
    pub alpha: f32,
}



#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThemePreset {
    
    #[default]
    GraphiteLight,
    
    GraphiteDark,
    
    GoogleLight,
    
    GoogleDark,
    
    WarmPaper,
    
    EspressoDark,
    
    NordicFrost,
    
    MidnightNord,
    
    FrostedLight,
    
    FrostedObsidian,
    
    AuroraGlass,
    
    MistGradient,
    
    SunsetGlass,
    
    SakuraGlass,
}

impl ThemePreset {
    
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

    
    pub const fn is_gradient(self) -> bool {
        matches!(
            self,
            Self::AuroraGlass | Self::MistGradient | Self::SunsetGlass | Self::SakuraGlass
        )
    }

    
    
    pub const fn fixed_appearance_mode(self) -> Option<AppearanceMode> {
        if self.is_gradient() {
            None
        } else if self.is_dark() {
            Some(AppearanceMode::Dark)
        } else {
            Some(AppearanceMode::Light)
        }
    }

    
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

    
    pub const fn preview_gradient(self, dark_override: bool) -> Option<GradientSpec> {
        let dark = if self.is_gradient() {
            dark_override
        } else {
            self.is_dark()
        };
        Palette::resolve(self, AccentPreset::Graphite, dark).shell_gradient
    }
}


#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AppearanceMode {
    
    System,
    
    #[default]
    Light,
    
    Dark,
}

impl AppearanceMode {
    
    pub const ALL: &'static [Self] = &[Self::System, Self::Light, Self::Dark];

    
    pub const fn as_key(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }

    
    pub const fn label(self) -> &'static str {
        match self {
            Self::System => "跟随系统",
            Self::Light => "浅色",
            Self::Dark => "深色",
        }
    }

    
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


#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Palette {
    
    pub canvas: u32,
    
    pub sidebar: u32,
    
    pub elevated: u32,
    
    pub surface_container_low: u32,
    
    pub surface_container: u32,
    
    pub surface_container_high: u32,
    
    pub segment_track: u32,
    
    pub segment_thumb: u32,
    
    pub hover: u32,
    
    pub hairline: u32,
    
    pub border_strong: u32,
    
    pub text_primary: u32,
    
    pub text_secondary: u32,
    
    pub text_tertiary: u32,
    
    pub accent: u32,
    
    pub accent_hover: u32,
    
    pub accent_active: u32,
    
    pub on_primary: u32,
    
    pub accent_text: u32,
    
    pub primary_container: u32,
    
    pub on_primary_container: u32,
    
    pub ok: u32,
    
    pub ok_soft: u32,
    
    pub warn: u32,
    
    pub warn_soft: u32,
    
    pub error: u32,
    
    pub error_soft: u32,
    
    pub info: u32,
    
    pub info_soft: u32,
    
    pub dark: bool,
    
    pub backdrop: WindowBackdrop,
    
    pub shell_alpha: f32,
    
    pub canvas_alpha: f32,
    
    pub elevated_alpha: f32,
    
    pub shell_gradient: Option<GradientSpec>,
}


pub const LIGHT: Palette = compose_palette(SURFACE_GRAPHITE_LIGHT, AccentPreset::Graphite);


pub const DARK: Palette = compose_palette(SURFACE_GRAPHITE_DARK, AccentPreset::Graphite);

impl Palette {
    
    pub const fn for_preset(preset: ThemePreset, accent: AccentPreset) -> Self {
        Self::resolve(preset, accent, preset.is_dark())
    }

    
    pub const fn resolve(preset: ThemePreset, accent: AccentPreset, dark: bool) -> Self {
        compose_palette(surface_for_preset(preset, dark), accent)
    }

    
    pub const fn is_dark(&self) -> bool {
        self.dark
    }

    
    pub const fn is_translucent(&self) -> bool {
        !matches!(self.backdrop, WindowBackdrop::Opaque)
    }

    
    pub const fn surface_container_high(&self) -> u32 {
        self.surface_container_high
    }

    
    pub const fn outline_variant(&self) -> u32 {
        self.hairline
    }

    
    pub const fn primary(&self) -> u32 {
        self.accent
    }

    
    pub const fn primary_container(&self) -> u32 {
        self.primary_container
    }

    
    pub const fn on_primary_container(&self) -> u32 {
        self.on_primary_container
    }

    
    pub const fn accent_text(&self) -> u32 {
        self.accent_text
    }

    
    pub const fn text_tertiary(&self) -> u32 {
        self.text_tertiary
    }

    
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

    
    pub const fn shadow_card_hover_spec(&self) -> ShadowLayerSpec {
        ShadowLayerSpec {
            offset_y: 4.0,
            blur: 12.0,
            spread: 0.0,
            alpha: if self.dark { 0.22 } else { 0.06 },
        }
    }

    
    pub const fn shadow_overlay_spec(&self) -> ShadowLayerSpec {
        ShadowLayerSpec {
            offset_y: 12.0,
            blur: 32.0,
            spread: 0.0,
            alpha: if self.dark { 0.42 } else { 0.16 },
        }
    }
}


#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ThemeMode {
    
    #[default]
    Light,
    
    Dark,
}

impl ThemeMode {
    
    pub const fn palette(self) -> &'static Palette {
        match self {
            ThemeMode::Light => &LIGHT,
            ThemeMode::Dark => &DARK,
        }
    }

    
    pub const fn default_preset(self) -> ThemePreset {
        match self {
            ThemeMode::Light => ThemePreset::GraphiteLight,
            ThemeMode::Dark => ThemePreset::GraphiteDark,
        }
    }

    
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
