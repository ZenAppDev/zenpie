use serde::{Deserialize, Deserializer, Serialize};

pub mod fonts;
mod surfaces;

pub use fonts::{
    DEFAULT_TEXT_SCALE, MAX_TEXT_SCALE, MIN_TEXT_SCALE, TEXT_SCALE_STEPS, clamp_text_scale,
    contrast_ratio, format_text_scale, grid_columns, sidebar_collapsed, size, step_text_scale,
    type_scale,
};

use surfaces::{
    SURFACE_GOOGLE_BLUE_DARK, SURFACE_GOOGLE_BLUE_LIGHT, compose_palette, surface_for_preset,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum WindowBackdrop {
    #[default]
    Opaque,
    Transparent,
    Blurred,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ShadowLayerSpec {
    pub offset_y: f32,
    pub blur: f32,
    pub spread: f32,
    pub alpha: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ThemePreset {
    #[default]
    GoogleBlue,
    GoogleGreen,
    GoogleIndigo,
    GoogleNeutral,
}

impl<'de> Deserialize<'de> for ThemePreset {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Ok(Self::parse(&raw).unwrap_or_default())
    }
}

impl ThemePreset {
    pub const ALL: &'static [Self] = &[
        Self::GoogleBlue,
        Self::GoogleGreen,
        Self::GoogleIndigo,
        Self::GoogleNeutral,
    ];

    pub const fn as_key(self) -> &'static str {
        match self {
            Self::GoogleBlue => "google_blue",
            Self::GoogleGreen => "google_green",
            Self::GoogleIndigo => "google_indigo",
            Self::GoogleNeutral => "google_neutral",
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
            _ => None,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::GoogleBlue => "Google 蓝",
            Self::GoogleGreen => "Google 绿",
            Self::GoogleIndigo => "Gemini 靛紫",
            Self::GoogleNeutral => "纯净石墨",
        }
    }

    pub const fn subtitle(self) -> &'static str {
        match self {
            Self::GoogleBlue => "Google Clean Blue",
            Self::GoogleGreen => "Google Sage Green",
            Self::GoogleIndigo => "Gemini Indigo",
            Self::GoogleNeutral => "Google Neutral",
        }
    }

    pub const fn preview_colors(self, dark: bool) -> (u32, u32, u32) {
        let p = Palette::resolve(self, dark);
        (p.sidebar, p.canvas, p.primary_container)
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

pub const LIGHT: Palette = compose_palette(SURFACE_GOOGLE_BLUE_LIGHT);
pub const DARK: Palette = compose_palette(SURFACE_GOOGLE_BLUE_DARK);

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
    pub const fn palette(self) -> &'static Palette {
        match self {
            ThemeMode::Light => &LIGHT,
            ThemeMode::Dark => &DARK,
        }
    }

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn google_defaults_and_concentric_geometry() {
        assert_eq!(ThemePreset::default(), ThemePreset::GoogleBlue);
        assert_eq!(ThemePreset::ALL.len(), 4);
        assert_eq!(ThemePreset::GoogleBlue.label(), "Google 蓝");
        assert_eq!(size::TRACK_RADIUS, 10.0);
        assert_eq!(size::CONTROL_RADIUS, 7.0);
        assert_eq!(size::COMPACT_TRACK_RADIUS, 8.0);
        assert_eq!(size::COMPACT_CONTROL_RADIUS, 5.0);
        assert_eq!(size::CARD_RADIUS, 12.0);
        assert_eq!(size::DIALOG_RADIUS, 20.0);
        assert_eq!(size::SHEET_RADIUS, 16.0);
    }

    #[test]
    fn all_google_palettes_meet_wcag_aa_including_tertiary_and_semantic_pills() {
        for &preset in ThemePreset::ALL {
            for dark in [false, true] {
                let p = Palette::resolve(preset, dark);
                let name = format!("{preset:?}/{}", if dark { "dark" } else { "light" });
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
                    "{name} active selection pill contrast too low (got {:.2})",
                    contrast_ratio(p.on_primary_container, p.primary_container)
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
}
