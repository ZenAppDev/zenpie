use super::{Palette, ThemePreset, WallpaperGradient, WindowBackdrop};

#[derive(Debug, Clone, Copy)]
pub struct SurfaceSpec {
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
        light: $canvas:expr, $grad:expr, $sidebar:expr, $elevated:expr,
        $low:expr, $mid:expr, $high:expr, $track:expr, $thumb:expr,
        $hover:expr, $hair:expr, $bstrong:expr,
        $tp:expr, $ts:expr, $tt:expr,
        $pri:expr, $pri_h:expr, $pri_a:expr, $pc:expr, $opc:expr, $at:expr,
        $info:expr, $info_s:expr
    ) => {
        SurfaceSpec {
            canvas: $canvas,
            canvas_gradient: $grad,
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
        dark: $canvas:expr, $grad:expr, $sidebar:expr, $elevated:expr,
        $low:expr, $mid:expr, $high:expr, $track:expr, $thumb:expr,
        $hover:expr, $hair:expr, $bstrong:expr,
        $tp:expr, $ts:expr, $tt:expr,
        $pri:expr, $pri_h:expr, $pri_a:expr, $pc:expr, $opc:expr, $at:expr,
        $info:expr, $info_s:expr
    ) => {
        SurfaceSpec {
            canvas: $canvas,
            canvas_gradient: $grad,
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

const fn grad(angle: f32, from: u32, via: u32, to: u32) -> Option<WallpaperGradient> {
    Some(WallpaperGradient {
        angle,
        from,
        via,
        to,
    })
}

pub const SURFACE_GOOGLE_BLUE_LIGHT: SurfaceSpec = surface_spec!(
    light: 0xFFFFFF, None, 0xF6F8FB, 0xFFFFFF, 0xF6F7FA, 0xEEF1F6, 0xE3E8F1, 0xE8ECF3, 0xFFFFFF,
    0xEAEFF7, 0xE1E5EC, 0xC3CBD8, 0x161A22, 0x3C4452, 0x5B6474,
    0x2563EB, 0x1D4ED8, 0x1E40AF, 0xE8F0FE, 0x11327A, 0x1D4ED8, 0x2563EB, 0xE8F0FE
);

pub const SURFACE_GOOGLE_BLUE_DARK: SurfaceSpec = surface_spec!(
    dark: 0x16181D, None, 0x101216, 0x1F222A, 0x1B1E25, 0x242832, 0x2E3340, 0x1B1E25, 0x2F3542,
    0x282D38, 0x2D323E, 0x495162, 0xECEEF3, 0xB8BFCB, 0x96A0B0,
    0x2F6BEF, 0x4B82F5, 0x2563EB, 0x1A2C50, 0xD3E3FF, 0x8AB4F8, 0x8AB4F8, 0x182842
);

const SURFACE_GOOGLE_GREEN_LIGHT: SurfaceSpec = surface_spec!(
    light: 0xFFFFFF, None, 0xF5F9F6, 0xFFFFFF, 0xF5F8F6, 0xEDF3EF, 0xE1ECE5, 0xE5EFE8, 0xFFFFFF,
    0xE8F2EB, 0xDDE7E0, 0xBECFC3, 0x161A22, 0x3B4640, 0x59665E,
    0x15803D, 0x166534, 0x14532D, 0xE4F5EA, 0x0D3D1E, 0x146C33, 0x2563EB, 0xE8F0FE
);

const SURFACE_GOOGLE_GREEN_DARK: SurfaceSpec = surface_spec!(
    dark: 0x141815, None, 0x0F120F, 0x1D241F, 0x19201B, 0x222B25, 0x2C3830, 0x19201B, 0x2D3931,
    0x252F29, 0x2C372F, 0x495B4F, 0xECF1ED, 0xB8C5BD, 0x94A49A,
    0x15803D, 0x188A43, 0x116832, 0x143620, 0xCBF2D8, 0x6EE7A0, 0x8AB4F8, 0x182842
);

const SURFACE_GOOGLE_INDIGO_LIGHT: SurfaceSpec = surface_spec!(
    light: 0xFFFFFF, None, 0xF7F7FB, 0xFFFFFF, 0xF7F7FB, 0xEFEFF7, 0xE5E4F2, 0xE8E7F4, 0xFFFFFF,
    0xECEBF8, 0xE2E1EE, 0xC6C4D8, 0x171825, 0x3E4056, 0x5D5F78,
    0x4F46E5, 0x4338CA, 0x3730A3, 0xECEBFE, 0x2E2585, 0x4338CA, 0x4F46E5, 0xECEBFE
);

const SURFACE_GOOGLE_INDIGO_DARK: SurfaceSpec = surface_spec!(
    dark: 0x16161D, None, 0x101016, 0x20202C, 0x1B1B25, 0x252535, 0x303045, 0x1B1B25, 0x31314A,
    0x29293B, 0x303044, 0x4E4E6B, 0xEEEEF5, 0xBDBCD0, 0x9A99B5,
    0x5B56E8, 0x4F46E5, 0x4338CA, 0x282454, 0xE2E0FF, 0xA5B4FC, 0xA5B4FC, 0x22233F
);

const SURFACE_GOOGLE_NEUTRAL_LIGHT: SurfaceSpec = surface_spec!(
    light: 0xFFFFFF, None, 0xF7F7F7, 0xFFFFFF, 0xF7F7F7, 0xF0F0F0, 0xE6E6E6, 0xECECEC, 0xFFFFFF,
    0xEEEEEE, 0xE3E3E3, 0xC8C8C8, 0x181818, 0x3F3F3F, 0x5E5E5E,
    0x27272A, 0x18181B, 0x000000, 0xECECEE, 0x18181B, 0x27272A, 0x3F3F46, 0xF0F0F2
);

const SURFACE_GOOGLE_NEUTRAL_DARK: SurfaceSpec = surface_spec!(
    dark: 0x171717, None, 0x111111, 0x222222, 0x1C1C1C, 0x272727, 0x323232, 0x1C1C1C, 0x2E2E2E,
    0x2B2B2B, 0x303030, 0x4B4B4B, 0xEDEDED, 0xBDBDBD, 0x989898,
    0x52525B, 0x3F3F46, 0x27272A, 0x2E2E30, 0xF2F2F3, 0xE4E4E7, 0xD4D4D8, 0x29292B
);

const SURFACE_AURORA_MINT_LIGHT: SurfaceSpec = surface_spec!(
    light: 0xF2FAF9, grad(135.0, 0xE8FBF4, 0xF0F9FB, 0xEEF4FF), 0xEDF7F6, 0xFFFFFF,
    0xF3FAF8, 0xE7F3F1, 0xD9EBE8, 0xE2F0EE, 0xFFFFFF,
    0xE4F2F0, 0xD4E6E3, 0xB2CFCB, 0x102221, 0x35504E, 0x55716E,
    0x0D9488, 0x0F766E, 0x115E59, 0xCCFBF1, 0x0F4C46, 0x0F766E, 0x0284C7, 0xE0F2FE
);

const SURFACE_AURORA_MINT_DARK: SurfaceSpec = surface_spec!(
    dark: 0x0F1D21, grad(135.0, 0x0B1B1D, 0x0F2026, 0x121A2C), 0x0B1518, 0x17272D,
    0x132227, 0x1B2E35, 0x243B44, 0x132227, 0x243A42,
    0x20353D, 0x253B44, 0x3E5B66, 0xE8F4F3, 0xAFC7C6, 0x8AA6A6,
    0x0D9488, 0x14B8A6, 0x0F766E, 0x133B3B, 0xC6F6EE, 0x5EEAD4, 0x38BDF8, 0x132C3D
);

const SURFACE_SUNSET_AMBER_LIGHT: SurfaceSpec = surface_spec!(
    light: 0xFFF7F0, grad(135.0, 0xFFF1E6, 0xFFF7ED, 0xFDF1F5), 0xFBF3EC, 0xFFFFFF,
    0xFDF5EE, 0xF7EAE0, 0xEEDCCF, 0xF3E6DC, 0xFFFFFF,
    0xF5E8DE, 0xE8D8CC, 0xCEB9A9, 0x241912, 0x523E32, 0x735C4F,
    0xC2410C, 0x9A3412, 0x7C2D12, 0xFFEDD5, 0x7C2D12, 0xB45309, 0x0284C7, 0xE0F2FE
);

const SURFACE_SUNSET_AMBER_DARK: SurfaceSpec = surface_spec!(
    dark: 0x1F1613, grad(135.0, 0x211410, 0x221714, 0x1E1522), 0x17100E, 0x2A1F1C,
    0x241A17, 0x30231F, 0x3C2D28, 0x241A17, 0x3B2C27,
    0x352723, 0x3F2F2A, 0x5E4841, 0xF6EDE8, 0xCBBAB0, 0xA69185,
    0xD97706, 0xEA8A1A, 0xB45309, 0x452712, 0xFDE6C4, 0xFBBF24, 0x60A5FA, 0x1B2942
);

const SURFACE_SAKURA_ROSE_LIGHT: SurfaceSpec = surface_spec!(
    light: 0xFDF4F7, grad(135.0, 0xFFEFF3, 0xFCECF4, 0xF3F0FF), 0xF9EFF3, 0xFFFFFF,
    0xFBF2F6, 0xF4E6EE, 0xEAD7E2, 0xF1E2EB, 0xFFFFFF,
    0xF3E4ED, 0xE6D3DF, 0xCBB1C1, 0x24151D, 0x523A47, 0x735968,
    0xBE185D, 0x9D174D, 0x831843, 0xFCE7F3, 0x831843, 0xBE185D, 0x4F46E5, 0xECEBFE
);

const SURFACE_SAKURA_ROSE_DARK: SurfaceSpec = surface_spec!(
    dark: 0x1D141D, grad(135.0, 0x21131C, 0x211522, 0x19162B), 0x160F17, 0x281D29,
    0x221823, 0x2E2130, 0x3A2A3D, 0x221823, 0x392A3C,
    0x332536, 0x3E2D41, 0x5C4661, 0xF5ECF2, 0xCBB7C5, 0xA58F9E,
    0xE11D48, 0xF43F5E, 0xBE123C, 0x48172B, 0xFFD6E5, 0xFB7185, 0xA5B4FC, 0x222342
);

const SURFACE_OCEAN_MIST_LIGHT: SurfaceSpec = surface_spec!(
    light: 0xF2F8FD, grad(135.0, 0xE8F6FF, 0xF1F7FD, 0xEEF1FF), 0xEDF4FA, 0xFFFFFF,
    0xF3F8FC, 0xE6F0F8, 0xD8E7F4, 0xE1ECF6, 0xFFFFFF,
    0xE3EEF8, 0xD3E2F0, 0xB1C9DF, 0x0F1C29, 0x354B60, 0x546C84,
    0x0284C7, 0x0369A1, 0x075985, 0xE0F2FE, 0x0C4A6E, 0x0369A1, 0x2563EB, 0xE8F0FE
);

const SURFACE_OCEAN_MIST_DARK: SurfaceSpec = surface_spec!(
    dark: 0x0E1A28, grad(135.0, 0x0A1624, 0x0F1F33, 0x151A33), 0x0A131E, 0x162537,
    0x122030, 0x1A2C41, 0x233852, 0x122030, 0x233850,
    0x1F3249, 0x253B55, 0x3E5B7D, 0xE9F2FA, 0xAFC4DA, 0x8AA3BE,
    0x0284C7, 0x0EA5E9, 0x0369A1, 0x12334F, 0xCAE8FF, 0x38BDF8, 0x60A5FA, 0x162847
);

const SURFACE_TWILIGHT_VIOLET_LIGHT: SurfaceSpec = surface_spec!(
    light: 0xF6F3FD, grad(135.0, 0xF1ECFF, 0xF5F1FD, 0xFCEEF7), 0xF2EEF9, 0xFFFFFF,
    0xF6F3FB, 0xECE6F7, 0xE1D8F0, 0xE8E1F4, 0xFFFFFF,
    0xEAE3F6, 0xDCD3EC, 0xBFB2D9, 0x1B1429, 0x44395C, 0x655980,
    0x7C3AED, 0x6D28D9, 0x5B21B6, 0xEDE9FE, 0x4C1D95, 0x6D28D9, 0x4F46E5, 0xECEBFE
);

const SURFACE_TWILIGHT_VIOLET_DARK: SurfaceSpec = surface_spec!(
    dark: 0x181427, grad(135.0, 0x141126, 0x1B1632, 0x24162C), 0x110E1D, 0x221D36,
    0x1D182E, 0x27213E, 0x322B4E, 0x1D182E, 0x322B4C,
    0x2D2646, 0x362E54, 0x53487C, 0xF0ECF9, 0xC2B9D8, 0x9C91B8,
    0x7C3AED, 0x8B5CF6, 0x6D28D9, 0x31215E, 0xE4DAFF, 0xC4B5FD, 0x93C5FD, 0x1D2847
);

const SURFACE_FOREST_MOSS_LIGHT: SurfaceSpec = surface_spec!(
    light: 0xF4F8F2, grad(135.0, 0xECF7EE, 0xF4F8F1, 0xF6F7E9), 0xEFF4EC, 0xFFFFFF,
    0xF4F8F2, 0xE9F1E6, 0xDCE8D8, 0xE4EDE0, 0xFFFFFF,
    0xE6EFE3, 0xD7E3D2, 0xB7CBB0, 0x142017, 0x3B4E3F, 0x5B6F5F,
    0x2F6F4E, 0x245A3E, 0x1B4630, 0xE2F3E8, 0x16422A, 0x245A3E, 0x0D9488, 0xCCFBF1
);

const SURFACE_FOREST_MOSS_DARK: SurfaceSpec = surface_spec!(
    dark: 0x131C16, grad(135.0, 0x0F1A14, 0x142019, 0x1A2014), 0x0E1510, 0x1C2820,
    0x18231C, 0x212F26, 0x2B3C31, 0x18231C, 0x2B3B30,
    0x26352B, 0x2D3F33, 0x4A6252, 0xEBF3ED, 0xB7C7BC, 0x92A698,
    0x2E7D54, 0x369464, 0x236644, 0x193B29, 0xCCF0DA, 0x6EE7A8, 0x5EEAD4, 0x133330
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
        (ThemePreset::AuroraMint, false) => SURFACE_AURORA_MINT_LIGHT,
        (ThemePreset::AuroraMint, true) => SURFACE_AURORA_MINT_DARK,
        (ThemePreset::SunsetAmber, false) => SURFACE_SUNSET_AMBER_LIGHT,
        (ThemePreset::SunsetAmber, true) => SURFACE_SUNSET_AMBER_DARK,
        (ThemePreset::SakuraRose, false) => SURFACE_SAKURA_ROSE_LIGHT,
        (ThemePreset::SakuraRose, true) => SURFACE_SAKURA_ROSE_DARK,
        (ThemePreset::OceanMist, false) => SURFACE_OCEAN_MIST_LIGHT,
        (ThemePreset::OceanMist, true) => SURFACE_OCEAN_MIST_DARK,
        (ThemePreset::TwilightViolet, false) => SURFACE_TWILIGHT_VIOLET_LIGHT,
        (ThemePreset::TwilightViolet, true) => SURFACE_TWILIGHT_VIOLET_DARK,
        (ThemePreset::ForestMoss, false) => SURFACE_FOREST_MOSS_LIGHT,
        (ThemePreset::ForestMoss, true) => SURFACE_FOREST_MOSS_DARK,
    }
}

pub const fn compose_palette(surface: SurfaceSpec) -> Palette {
    Palette {
        canvas: surface.canvas,
        canvas_gradient: surface.canvas_gradient,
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
