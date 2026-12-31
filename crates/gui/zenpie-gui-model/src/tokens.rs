use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

pub mod fonts;
mod surfaces;

pub use fonts::{
    DEFAULT_TEXT_SCALE, TEXT_SCALE_STEPS, clamp_text_scale, format_text_scale, grid_columns,
    sidebar_collapsed, size, step_text_scale, type_scale,
};

use crate::i18n::{HostKey, Locale, current_locale, host_text};
use surfaces::{compose_palette, surface_for_preset};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum WindowBackdrop {
    #[default]
    Opaque,
    Transparent,
    Blurred,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WallpaperGradient {
    pub angle: f32,
    pub from: u32,
    pub via: u32,
    pub to: u32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ShadowLayerSpec {
    pub offset_y: f32,
    pub blur: f32,
    pub spread: f32,
    pub alpha: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum ThemePreset {
    #[default]
    GoogleBlue,
    GoogleGreen,
    GoogleIndigo,
    GoogleNeutral,
    AuroraMint,
    SunsetAmber,
    SakuraRose,
    OceanMist,
    TwilightViolet,
    ForestMoss,
}

impl Serialize for ThemePreset {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        zenpie_x::json::display_from_str_or_default::serialize(self, serializer)
    }
}

impl<'de> Deserialize<'de> for ThemePreset {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        zenpie_x::json::display_from_str_or_default::deserialize(deserializer)
    }
}

impl fmt::Display for ThemePreset {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_key())
    }
}

impl FromStr for ThemePreset {
    type Err = &'static str;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s).ok_or("unknown theme preset")
    }
}

impl ThemePreset {
    pub const CLASSIC: &'static [Self] = &[
        Self::GoogleBlue,
        Self::GoogleGreen,
        Self::GoogleIndigo,
        Self::GoogleNeutral,
    ];

    pub const GRADIENTS: &'static [Self] = &[
        Self::AuroraMint,
        Self::OceanMist,
        Self::TwilightViolet,
        Self::SakuraRose,
        Self::SunsetAmber,
        Self::ForestMoss,
    ];

    pub const ALL: &'static [Self] = &[
        Self::GoogleBlue,
        Self::GoogleGreen,
        Self::GoogleIndigo,
        Self::GoogleNeutral,
        Self::AuroraMint,
        Self::OceanMist,
        Self::TwilightViolet,
        Self::SakuraRose,
        Self::SunsetAmber,
        Self::ForestMoss,
    ];

    pub const fn as_key(self) -> &'static str {
        match self {
            Self::GoogleBlue => "google_blue",
            Self::GoogleGreen => "google_green",
            Self::GoogleIndigo => "google_indigo",
            Self::GoogleNeutral => "google_neutral",
            Self::AuroraMint => "aurora_mint",
            Self::SunsetAmber => "sunset_amber",
            Self::SakuraRose => "sakura_rose",
            Self::OceanMist => "ocean_mist",
            Self::TwilightViolet => "twilight_violet",
            Self::ForestMoss => "forest_moss",
        }
    }

    pub fn parse(key: &str) -> Option<Self> {
        match key.trim().to_ascii_lowercase().replace('-', "_").as_str() {
            "google_blue" | "google_light" | "google_dark" | "light" | "dark" | "blue" => {
                Some(Self::GoogleBlue)
            }
            "google_green" | "green" => Some(Self::GoogleGreen),
            "google_indigo" | "indigo" => Some(Self::GoogleIndigo),
            "google_neutral" | "neutral" | "graphite" => Some(Self::GoogleNeutral),
            "aurora_mint" | "aurora" | "mint" | "teal" => Some(Self::AuroraMint),
            "sunset_amber" | "sunset" | "amber" => Some(Self::SunsetAmber),
            "sakura_rose" | "sakura" | "rose" => Some(Self::SakuraRose),
            "ocean_mist" | "ocean" | "sky" => Some(Self::OceanMist),
            "twilight_violet" | "twilight" | "violet" => Some(Self::TwilightViolet),
            "forest_moss" | "forest" | "moss" => Some(Self::ForestMoss),
            _ => None,
        }
    }

    pub const fn label_for(self, locale: Locale) -> &'static str {
        let key = match self {
            Self::GoogleBlue => HostKey::ThemeGoogleBlue,
            Self::GoogleGreen => HostKey::ThemeGoogleGreen,
            Self::GoogleIndigo => HostKey::ThemeGoogleIndigo,
            Self::GoogleNeutral => HostKey::ThemeGoogleNeutral,
            Self::AuroraMint => HostKey::ThemeAuroraMint,
            Self::SunsetAmber => HostKey::ThemeSunsetAmber,
            Self::SakuraRose => HostKey::ThemeSakuraRose,
            Self::OceanMist => HostKey::ThemeOceanMist,
            Self::TwilightViolet => HostKey::ThemeTwilightViolet,
            Self::ForestMoss => HostKey::ThemeForestMoss,
        };
        host_text(locale, key)
    }

    pub fn label(self) -> &'static str {
        self.label_for(current_locale())
    }

    pub const fn subtitle(self) -> &'static str {
        match self {
            Self::GoogleBlue => "Google Clean Blue",
            Self::GoogleGreen => "Google Sage Green",
            Self::GoogleIndigo => "Gemini Indigo",
            Self::GoogleNeutral => "Google Neutral",
            Self::AuroraMint => "Aurora Mint",
            Self::SunsetAmber => "Sunset Amber",
            Self::SakuraRose => "Sakura Rose",
            Self::OceanMist => "Ocean Mist",
            Self::TwilightViolet => "Twilight Violet",
            Self::ForestMoss => "Forest Moss",
        }
    }

    pub const fn wallpaper_gradient(self, dark: bool) -> Option<WallpaperGradient> {
        Palette::resolve(self, dark).canvas_gradient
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

    pub const fn label_for(self, locale: Locale) -> &'static str {
        let key = match self {
            Self::System => HostKey::ThemeModeSystem,
            Self::Light => HostKey::ThemeModeLight,
            Self::Dark => HostKey::ThemeModeDark,
        };
        host_text(locale, key)
    }

    pub fn label(self) -> &'static str {
        self.label_for(current_locale())
    }

    pub const fn resolve_dark(self, system_is_dark: bool) -> bool {
        match self {
            Self::Light => false,
            Self::Dark => true,
            Self::System => system_is_dark,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Palette {
    pub canvas: u32,
    pub canvas_gradient: Option<WallpaperGradient>,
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
}

impl Palette {
    pub const fn resolve(preset: ThemePreset, dark: bool) -> Self {
        compose_palette(surface_for_preset(preset, dark))
    }

    pub const fn is_dark(&self) -> bool {
        self.dark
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
    pub const fn default_preset(self) -> ThemePreset {
        ThemePreset::GoogleBlue
    }

    pub const fn appearance_mode(self) -> AppearanceMode {
        match self {
            ThemeMode::Light => AppearanceMode::Light,
            ThemeMode::Dark => AppearanceMode::Dark,
        }
    }
}
