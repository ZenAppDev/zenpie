use super::{Palette, ThemePreset, WindowBackdrop};

#[derive(Debug, Clone, Copy)]
pub struct SurfaceSpec {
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
    pub primary: u32,
    pub primary_hover: u32,
    pub primary_active: u32,
    pub on_primary: u32,
    pub primary_container: u32,
    pub on_primary_container: u32,
    pub accent_text: u32,
    pub ok: u32,
    pub ok_soft: u32,
    pub warn: u32,
    pub warn_soft: u32,
    pub error: u32,
    pub error_soft: u32,
    pub info: u32,
    pub info_soft: u32,
    pub dark: bool,
}

macro_rules! surface_spec {
    (
        light: $canvas:expr, $sidebar:expr, $elevated:expr,
        $low:expr, $mid:expr, $high:expr, $track:expr, $thumb:expr,
        $hover:expr, $hair:expr, $bstrong:expr,
        $tp:expr, $ts:expr, $tt:expr,
        $pri:expr, $pri_h:expr, $pri_a:expr, $pc:expr, $opc:expr, $at:expr,
        $info:expr, $info_s:expr
    ) => {
        SurfaceSpec {
            canvas: $canvas,
            sidebar: $sidebar,
            elevated: $elevated,
            surface_container_low: $low,
            surface_container: $mid,
            surface_container_high: $high,
            segment_track: $track,
            segment_thumb: $thumb,
            hover: $hover,
            hairline: $hair,
            border_strong: $bstrong,
            text_primary: $tp,
            text_secondary: $ts,
            text_tertiary: $tt,
            primary: $pri,
            primary_hover: $pri_h,
            primary_active: $pri_a,
            on_primary: 0xFFFFFF,
            primary_container: $pc,
            on_primary_container: $opc,
            accent_text: $at,
            ok: 0x15803D,
            ok_soft: 0xEAF7EE,
            warn: 0xB45309,
            warn_soft: 0xFDF4E3,
            error: 0xDC2626,
            error_soft: 0xFCEBEB,
            info: $info,
            info_soft: $info_s,
            dark: false,
        }
    };
    (
        dark: $canvas:expr, $sidebar:expr, $elevated:expr,
        $low:expr, $mid:expr, $high:expr, $track:expr, $thumb:expr,
        $hover:expr, $hair:expr, $bstrong:expr,
        $tp:expr, $ts:expr, $tt:expr,
        $pri:expr, $pri_h:expr, $pri_a:expr, $pc:expr, $opc:expr, $at:expr,
        $info:expr, $info_s:expr
    ) => {
        SurfaceSpec {
            canvas: $canvas,
            sidebar: $sidebar,
            elevated: $elevated,
            surface_container_low: $low,
            surface_container: $mid,
            surface_container_high: $high,
            segment_track: $track,
            segment_thumb: $thumb,
            hover: $hover,
            hairline: $hair,
            border_strong: $bstrong,
            text_primary: $tp,
            text_secondary: $ts,
            text_tertiary: $tt,
            primary: $pri,
            primary_hover: $pri_h,
            primary_active: $pri_a,
            on_primary: 0xFFFFFF,
            primary_container: $pc,
            on_primary_container: $opc,
            accent_text: $at,
            ok: 0x4ADE80,
            ok_soft: 0x132A1D,
            warn: 0xFBBF24,
            warn_soft: 0x2E2410,
            error: 0xF87171,
            error_soft: 0x331A1C,
            info: $info,
            info_soft: $info_s,
            dark: true,
        }
    };
}

pub const SURFACE_GOOGLE_BLUE_LIGHT: SurfaceSpec = surface_spec!(
    light: 0xFFFFFF, 0xF6F8FB, 0xFFFFFF, 0xF6F7FA, 0xEEF1F6, 0xE3E8F1, 0xE8ECF3, 0xFFFFFF,
    0xEAEFF7, 0xE1E5EC, 0xC3CBD8, 0x161A22, 0x3C4452, 0x5B6474,
    0x2563EB, 0x1D4ED8, 0x1E40AF, 0xE8F0FE, 0x11327A, 0x1D4ED8, 0x2563EB, 0xE8F0FE
);

pub const SURFACE_GOOGLE_BLUE_DARK: SurfaceSpec = surface_spec!(
    dark: 0x16181D, 0x101216, 0x1F222A, 0x1B1E25, 0x242832, 0x2E3340, 0x1B1E25, 0x2F3542,
    0x282D38, 0x2D323E, 0x495162, 0xECEEF3, 0xB8BFCB, 0x96A0B0,
    0x2F6BEF, 0x4B82F5, 0x2563EB, 0x1A2C50, 0xD3E3FF, 0x8AB4F8, 0x8AB4F8, 0x182842
);

const SURFACE_GOOGLE_GREEN_LIGHT: SurfaceSpec = surface_spec!(
    light: 0xFFFFFF, 0xF5F9F6, 0xFFFFFF, 0xF5F8F6, 0xEDF3EF, 0xE1ECE5, 0xE5EFE8, 0xFFFFFF,
    0xE8F2EB, 0xDDE7E0, 0xBECFC3, 0x161A22, 0x3B4640, 0x59665E,
    0x15803D, 0x166534, 0x14532D, 0xE4F5EA, 0x0D3D1E, 0x146C33, 0x2563EB, 0xE8F0FE
);

const SURFACE_GOOGLE_GREEN_DARK: SurfaceSpec = surface_spec!(
    dark: 0x141815, 0x0F120F, 0x1D241F, 0x19201B, 0x222B25, 0x2C3830, 0x19201B, 0x2D3931,
    0x252F29, 0x2C372F, 0x495B4F, 0xECF1ED, 0xB8C5BD, 0x94A49A,
    0x15803D, 0x188A43, 0x116832, 0x143620, 0xCBF2D8, 0x6EE7A0, 0x8AB4F8, 0x182842
);

const SURFACE_GOOGLE_INDIGO_LIGHT: SurfaceSpec = surface_spec!(
    light: 0xFFFFFF, 0xF7F7FB, 0xFFFFFF, 0xF7F7FB, 0xEFEFF7, 0xE5E4F2, 0xE8E7F4, 0xFFFFFF,
    0xECEBF8, 0xE2E1EE, 0xC6C4D8, 0x171825, 0x3E4056, 0x5D5F78,
    0x4F46E5, 0x4338CA, 0x3730A3, 0xECEBFE, 0x2E2585, 0x4338CA, 0x4F46E5, 0xECEBFE
);

const SURFACE_GOOGLE_INDIGO_DARK: SurfaceSpec = surface_spec!(
    dark: 0x16161D, 0x101016, 0x20202C, 0x1B1B25, 0x252535, 0x303045, 0x1B1B25, 0x31314A,
    0x29293B, 0x303044, 0x4E4E6B, 0xEEEEF5, 0xBDBCD0, 0x9A99B5,
    0x5B56E8, 0x4F46E5, 0x4338CA, 0x282454, 0xE2E0FF, 0xA5B4FC, 0xA5B4FC, 0x22233F
);

const SURFACE_GOOGLE_NEUTRAL_LIGHT: SurfaceSpec = surface_spec!(
    light: 0xFFFFFF, 0xF7F7F7, 0xFFFFFF, 0xF7F7F7, 0xF0F0F0, 0xE6E6E6, 0xECECEC, 0xFFFFFF,
    0xEEEEEE, 0xE3E3E3, 0xC8C8C8, 0x181818, 0x3F3F3F, 0x5E5E5E,
    0x27272A, 0x18181B, 0x000000, 0xECECEE, 0x18181B, 0x27272A, 0x3F3F46, 0xF0F0F2
);

const SURFACE_GOOGLE_NEUTRAL_DARK: SurfaceSpec = surface_spec!(
    dark: 0x171717, 0x111111, 0x222222, 0x1C1C1C, 0x272727, 0x323232, 0x1C1C1C, 0x2E2E2E,
    0x2B2B2B, 0x303030, 0x4B4B4B, 0xEDEDED, 0xBDBDBD, 0x989898,
    0x52525B, 0x3F3F46, 0x27272A, 0x2E2E30, 0xF2F2F3, 0xE4E4E7, 0xD4D4D8, 0x29292B
);

pub const fn surface_for_preset(preset: ThemePreset, dark: bool) -> SurfaceSpec {
    match (preset, dark) {
        (ThemePreset::GoogleBlue, false) => SURFACE_GOOGLE_BLUE_LIGHT,
        (ThemePreset::GoogleBlue, true) => SURFACE_GOOGLE_BLUE_DARK,
        (ThemePreset::GoogleGreen, false) => SURFACE_GOOGLE_GREEN_LIGHT,
        (ThemePreset::GoogleGreen, true) => SURFACE_GOOGLE_GREEN_DARK,
        (ThemePreset::GoogleIndigo, false) => SURFACE_GOOGLE_INDIGO_LIGHT,
        (ThemePreset::GoogleIndigo, true) => SURFACE_GOOGLE_INDIGO_DARK,
        (ThemePreset::GoogleNeutral, false) => SURFACE_GOOGLE_NEUTRAL_LIGHT,
        (ThemePreset::GoogleNeutral, true) => SURFACE_GOOGLE_NEUTRAL_DARK,
    }
}

pub const fn compose_palette(surface: SurfaceSpec) -> Palette {
    Palette {
        canvas: surface.canvas,
        sidebar: surface.sidebar,
        elevated: surface.elevated,
        surface_container_low: surface.surface_container_low,
        surface_container: surface.surface_container,
        surface_container_high: surface.surface_container_high,
        segment_track: surface.segment_track,
        segment_thumb: surface.segment_thumb,
        hover: surface.hover,
        hairline: surface.hairline,
        border_strong: surface.border_strong,
        text_primary: surface.text_primary,
        text_secondary: surface.text_secondary,
        text_tertiary: surface.text_tertiary,
        accent: surface.primary,
        accent_hover: surface.primary_hover,
        accent_active: surface.primary_active,
        on_primary: surface.on_primary,
        accent_text: surface.accent_text,
        primary_container: surface.primary_container,
        on_primary_container: surface.on_primary_container,
        ok: surface.ok,
        ok_soft: surface.ok_soft,
        warn: surface.warn,
        warn_soft: surface.warn_soft,
        error: surface.error,
        error_soft: surface.error_soft,
        info: surface.info,
        info_soft: surface.info_soft,
        dark: surface.dark,
        backdrop: WindowBackdrop::Opaque,
    }
}
