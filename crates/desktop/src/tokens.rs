//! Google Material Design 3 visual tokens, curated themes, dynamic accents, and typography scale.
//!
//! Pure data with zero `gpui` dependency so the rendering layer and headless layout tests share the
//! exact same source of truth.

use serde::{Deserialize, Serialize};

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

/// Twelve curated theme presets (solid neutral/editorial/nordic, frosted glass, and ambient gradient).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThemePreset {
    /// 纯净浅色 · Google Clean Light (default).
    #[default]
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
    /// Ordered list of all 12 curated theme presets for UI pickers and exhaustive tests.
    pub const ALL: &'static [Self] = &[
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
            "google_light" | "light" => Some(Self::GoogleLight),
            "google_dark" | "dark" => Some(Self::GoogleDark),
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
            Self::GoogleDark | Self::EspressoDark | Self::MidnightNord | Self::FrostedObsidian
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
        Palette::resolve(self, AccentPreset::GoogleBlue, dark).shell_gradient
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

/// Ten Google Material 3 dynamic accent presets with WCAG AA contrast-guaranteed tonal roles.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccentPreset {
    /// Google Blue (`#1A73E8`, default).
    #[default]
    GoogleBlue,
    /// Ocean (`#0369A1`).
    Ocean,
    /// Indigo (`#4F46E5`).
    Indigo,
    /// Violet (`#7C3AED`).
    Violet,
    /// Teal (`#00897B`).
    Teal,
    /// Emerald (`#1E8E3E`).
    Emerald,
    /// Amber (`#D97706`).
    Amber,
    /// Terracotta (`#C2410C`).
    Terracotta,
    /// Rose (`#D93025`).
    Rose,
    /// Graphite (`#5F6368`).
    Graphite,
}

/// Derived Material 3 tonal accent roles for a given `(AccentPreset, is_dark)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AccentRoles {
    /// Primary interactive fill (`>= 4.5:1` against `on_primary`).
    pub primary: u32,
    /// Primary hover fill.
    pub primary_hover: u32,
    /// Primary pressed fill.
    pub primary_active: u32,
    /// Ink drawn on top of `primary`.
    pub on_primary: u32,
    /// Tonal container fill for active nav pills and highlights.
    pub primary_container: u32,
    /// Ink drawn on top of `primary_container`.
    pub on_primary_container: u32,
    /// Accent text/link color on `canvas` and `elevated` (`>= 4.5:1`).
    pub accent_text: u32,
}

impl AccentPreset {
    /// Ordered list of all 10 curated Material accents.
    pub const ALL: &'static [Self] = &[
        Self::GoogleBlue,
        Self::Ocean,
        Self::Indigo,
        Self::Violet,
        Self::Teal,
        Self::Emerald,
        Self::Amber,
        Self::Terracotta,
        Self::Rose,
        Self::Graphite,
    ];

    /// Stable persistence key.
    pub const fn as_key(self) -> &'static str {
        match self {
            Self::GoogleBlue => "google_blue",
            Self::Ocean => "ocean",
            Self::Indigo => "indigo",
            Self::Violet => "violet",
            Self::Teal => "teal",
            Self::Emerald => "emerald",
            Self::Amber => "amber",
            Self::Terracotta => "terracotta",
            Self::Rose => "rose",
            Self::Graphite => "graphite",
        }
    }

    /// Concise display label.
    pub const fn label(self) -> &'static str {
        match self {
            Self::GoogleBlue => "Google 蓝",
            Self::Ocean => "晴空蓝",
            Self::Indigo => "靛青",
            Self::Violet => "紫罗兰",
            Self::Teal => "青碧",
            Self::Emerald => "翠绿",
            Self::Amber => "琥珀",
            Self::Terracotta => "陶土橙",
            Self::Rose => "绯红",
            Self::Graphite => "石墨",
        }
    }

    /// Representative swatch hex color for the accent picker dot.
    pub const fn swatch(self) -> u32 {
        match self {
            Self::GoogleBlue => 0x1A73E8,
            Self::Ocean => 0x0284C7,
            Self::Indigo => 0x4F46E5,
            Self::Violet => 0x7C3AED,
            Self::Teal => 0x00897B,
            Self::Emerald => 0x1E8E3E,
            Self::Amber => 0xD97706,
            Self::Terracotta => 0xC2410C,
            Self::Rose => 0xD93025,
            Self::Graphite => 0x5F6368,
        }
    }

    /// Derive contrast-guaranteed Material 3 tonal roles for light or dark polarity.
    pub const fn roles(self, dark: bool) -> AccentRoles {
        match (self, dark) {
            (Self::GoogleBlue, false) => AccentRoles {
                primary: 0x1A73E8,
                primary_hover: 0x1557B0,
                primary_active: 0x174EA6,
                on_primary: 0xFFFFFF,
                primary_container: 0xD3E3FD,
                on_primary_container: 0x041E49,
                accent_text: 0x1967D2,
            },
            (Self::GoogleBlue, true) => AccentRoles {
                primary: 0x1A73E8,
                primary_hover: 0x2B7DE9,
                primary_active: 0x1557B0,
                on_primary: 0xFFFFFF,
                primary_container: 0x004A77,
                on_primary_container: 0xC2E7FF,
                accent_text: 0x8AB4F8,
            },
            (Self::Ocean, false) => AccentRoles {
                primary: 0x0369A1,
                primary_hover: 0x075985,
                primary_active: 0x0C4A6E,
                on_primary: 0xFFFFFF,
                primary_container: 0xE0F2FE,
                on_primary_container: 0x082F49,
                accent_text: 0x0369A1,
            },
            (Self::Ocean, true) => AccentRoles {
                primary: 0x0369A1,
                primary_hover: 0x0284C7,
                primary_active: 0x075985,
                on_primary: 0xFFFFFF,
                primary_container: 0x0C4A6E,
                on_primary_container: 0xBAE6FD,
                accent_text: 0x7DD3FC,
            },
            (Self::Indigo, false) => AccentRoles {
                primary: 0x4F46E5,
                primary_hover: 0x4338CA,
                primary_active: 0x3730A3,
                on_primary: 0xFFFFFF,
                primary_container: 0xE0E7FF,
                on_primary_container: 0x1E1B4B,
                accent_text: 0x4338CA,
            },
            (Self::Indigo, true) => AccentRoles {
                primary: 0x4F46E5,
                primary_hover: 0x5B52EC,
                primary_active: 0x4338CA,
                on_primary: 0xFFFFFF,
                primary_container: 0x2E2A6E,
                on_primary_container: 0xE0E7FF,
                accent_text: 0xA5B4FC,
            },
            (Self::Violet, false) => AccentRoles {
                primary: 0x7C3AED,
                primary_hover: 0x6D28D9,
                primary_active: 0x5B21B6,
                on_primary: 0xFFFFFF,
                primary_container: 0xEDE9FE,
                on_primary_container: 0x2E1065,
                accent_text: 0x6D28D9,
            },
            (Self::Violet, true) => AccentRoles {
                primary: 0x7C3AED,
                primary_hover: 0x8B5CF6,
                primary_active: 0x6D28D9,
                on_primary: 0xFFFFFF,
                primary_container: 0x3B1D7A,
                on_primary_container: 0xEDE9FE,
                accent_text: 0xC4B5FD,
            },
            (Self::Teal, false) => AccentRoles {
                primary: 0x00796B,
                primary_hover: 0x00695C,
                primary_active: 0x004D40,
                on_primary: 0xFFFFFF,
                primary_container: 0xCCFBF1,
                on_primary_container: 0x042F2E,
                accent_text: 0x00695C,
            },
            (Self::Teal, true) => AccentRoles {
                primary: 0x00796B,
                primary_hover: 0x00897B,
                primary_active: 0x00695C,
                on_primary: 0xFFFFFF,
                primary_container: 0x004D45,
                on_primary_container: 0xB2F5EA,
                accent_text: 0x5EEAD4,
            },
            (Self::Emerald, false) => AccentRoles {
                primary: 0x188038,
                primary_hover: 0x137333,
                primary_active: 0x0D652D,
                on_primary: 0xFFFFFF,
                primary_container: 0xDCFCE7,
                on_primary_container: 0x052E16,
                accent_text: 0x137333,
            },
            (Self::Emerald, true) => AccentRoles {
                primary: 0x188038,
                primary_hover: 0x1E8E3E,
                primary_active: 0x137333,
                on_primary: 0xFFFFFF,
                primary_container: 0x114724,
                on_primary_container: 0xC4EED0,
                accent_text: 0x81C995,
            },
            (Self::Amber, false) => AccentRoles {
                primary: 0xB45309,
                primary_hover: 0x92400E,
                primary_active: 0x78350F,
                on_primary: 0xFFFFFF,
                primary_container: 0xFEF3C7,
                on_primary_container: 0x451A03,
                accent_text: 0x92400E,
            },
            (Self::Amber, true) => AccentRoles {
                primary: 0xB45309,
                primary_hover: 0xC26204,
                primary_active: 0x92400E,
                on_primary: 0xFFFFFF,
                primary_container: 0x4E2E06,
                on_primary_container: 0xFDE68A,
                accent_text: 0xFBBF24,
            },
            (Self::Terracotta, false) => AccentRoles {
                primary: 0xC2410C,
                primary_hover: 0x9A3412,
                primary_active: 0x7C2D12,
                on_primary: 0xFFFFFF,
                primary_container: 0xFFEDD5,
                on_primary_container: 0x431407,
                accent_text: 0x9A3412,
            },
            (Self::Terracotta, true) => AccentRoles {
                primary: 0xC2410C,
                primary_hover: 0xD94E14,
                primary_active: 0x9A3412,
                on_primary: 0xFFFFFF,
                primary_container: 0x5C220B,
                on_primary_container: 0xFED7AA,
                accent_text: 0xFDBA74,
            },
            (Self::Rose, false) => AccentRoles {
                primary: 0xD93025,
                primary_hover: 0xB3261E,
                primary_active: 0x9C1D17,
                on_primary: 0xFFFFFF,
                primary_container: 0xFCE8E6,
                on_primary_container: 0x410E0B,
                accent_text: 0xC5221F,
            },
            (Self::Rose, true) => AccentRoles {
                primary: 0xC5221F,
                primary_hover: 0xD93025,
                primary_active: 0xA50E0E,
                on_primary: 0xFFFFFF,
                primary_container: 0x601410,
                on_primary_container: 0xF9DEDC,
                accent_text: 0xF28B82,
            },
            (Self::Graphite, false) => AccentRoles {
                primary: 0x5F6368,
                primary_hover: 0x4A4E54,
                primary_active: 0x3C4043,
                on_primary: 0xFFFFFF,
                primary_container: 0xE8EAED,
                on_primary_container: 0x1F1F1F,
                accent_text: 0x3C4043,
            },
            (Self::Graphite, true) => AccentRoles {
                primary: 0x5F6368,
                primary_hover: 0x70757A,
                primary_active: 0x4A4E54,
                on_primary: 0xFFFFFF,
                primary_container: 0x333944,
                on_primary_container: 0xE3E6EC,
                accent_text: 0xBDC1C6,
            },
        }
    }
}

/// Complete resolved Google Material 3 theme palette. Colors are `0xRRGGBB`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Palette {
    /// Main workspace inner sheet surface (`surface_canvas`).
    pub canvas: u32,
    /// Outer shell, topbar, and navigation drawer chrome (`surface_shell`).
    pub sidebar: u32,
    /// Elevated popovers, drawers, sheets, and menus.
    pub elevated: u32,
    /// Subtle tonal container inside the workspace (`surface_container`).
    pub surface_container: u32,
    /// Stronger tonal container / segmented track (`surface_container_high`).
    pub surface_container_high: u32,
    /// Interactive row hover tint.
    pub hover: u32,
    /// Subtle 1px tonal divider (`outline_variant`).
    pub hairline: u32,
    /// Stronger input / active control outline (`outline`).
    pub border_strong: u32,
    /// Primary headings, body prose, and input values.
    pub text_primary: u32,
    /// Secondary labels, table headers, and helper copy (`>= 4.5:1`).
    pub text_secondary: u32,
    /// Tertiary timestamps, hints, and muted metadata.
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
    /// Semantic warning / drift / cooldown status.
    pub warn: u32,
    /// Semantic error / offline / isolated status.
    pub error: u32,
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

#[derive(Debug, Clone, Copy)]
struct SurfaceSpec {
    canvas: u32,
    sidebar: u32,
    elevated: u32,
    surface_container: u32,
    surface_container_high: u32,
    hover: u32,
    hairline: u32,
    border_strong: u32,
    text_primary: u32,
    text_secondary: u32,
    text_tertiary: u32,
    ok: u32,
    warn: u32,
    error: u32,
    dark: bool,
    backdrop: WindowBackdrop,
    shell_alpha: f32,
    canvas_alpha: f32,
    elevated_alpha: f32,
    shell_gradient: Option<GradientSpec>,
}

const SURFACE_GOOGLE_LIGHT: SurfaceSpec = SurfaceSpec {
    canvas: 0xFFFFFF,
    sidebar: 0xF0F4F9,
    elevated: 0xFFFFFF,
    surface_container: 0xF8FAFD,
    surface_container_high: 0xEDF2FA,
    hover: 0xE5ECF6,
    hairline: 0xDDE3EA,
    border_strong: 0xC4C7C5,
    text_primary: 0x1F1F1F,
    text_secondary: 0x444746,
    text_tertiary: 0x5F6368,
    ok: 0x137333,
    warn: 0xB06000,
    error: 0xC5221F,
    dark: false,
    backdrop: WindowBackdrop::Opaque,
    shell_alpha: 1.0,
    canvas_alpha: 1.0,
    elevated_alpha: 1.0,
    shell_gradient: None,
};

const SURFACE_GOOGLE_DARK: SurfaceSpec = SurfaceSpec {
    canvas: 0x1B1F27,
    sidebar: 0x13161C,
    elevated: 0x1F242E,
    surface_container: 0x232833,
    surface_container_high: 0x2A303D,
    hover: 0x282E3A,
    hairline: 0x2E3543,
    border_strong: 0x444C5C,
    text_primary: 0xE3E3E3,
    text_secondary: 0xB0B5C0,
    text_tertiary: 0x8A919E,
    ok: 0x81C995,
    warn: 0xFDD663,
    error: 0xF28B82,
    dark: true,
    backdrop: WindowBackdrop::Opaque,
    shell_alpha: 1.0,
    canvas_alpha: 1.0,
    elevated_alpha: 1.0,
    shell_gradient: None,
};

const SURFACE_FROSTED_LIGHT: SurfaceSpec = SurfaceSpec {
    canvas: 0xFFFFFF,
    sidebar: 0xEEF3F9,
    elevated: 0xFFFFFF,
    surface_container: 0xF5F8FC,
    surface_container_high: 0xE9EFF8,
    hover: 0xE1EAF5,
    hairline: 0xD5DFEC,
    border_strong: 0xBCC8D8,
    text_primary: 0x1A1D21,
    text_secondary: 0x424852,
    text_tertiary: 0x5B6370,
    ok: 0x137333,
    warn: 0xB06000,
    error: 0xC5221F,
    dark: false,
    backdrop: WindowBackdrop::Mica,
    shell_alpha: 0.74,
    canvas_alpha: 0.84,
    elevated_alpha: 0.92,
    shell_gradient: None,
};

const SURFACE_FROSTED_OBSIDIAN: SurfaceSpec = SurfaceSpec {
    canvas: 0x161A22,
    sidebar: 0x0F1218,
    elevated: 0x1B202B,
    surface_container: 0x1E232E,
    surface_container_high: 0x262C39,
    hover: 0x252C3B,
    hairline: 0x363F52,
    border_strong: 0x4A556D,
    text_primary: 0xE8ECF4,
    text_secondary: 0xB0B7C6,
    text_tertiary: 0x8892A4,
    ok: 0x81C995,
    warn: 0xFDD663,
    error: 0xF28B82,
    dark: true,
    backdrop: WindowBackdrop::MicaAlt,
    shell_alpha: 0.76,
    canvas_alpha: 0.84,
    elevated_alpha: 0.92,
    shell_gradient: None,
};

const SURFACE_AURORA_LIGHT: SurfaceSpec = SurfaceSpec {
    canvas: 0xFCFDFE,
    sidebar: 0xECEFF9,
    elevated: 0xFFFFFF,
    surface_container: 0xF4F6FC,
    surface_container_high: 0xEAEFF9,
    hover: 0xE2E8F8,
    hairline: 0xD7DDF0,
    border_strong: 0xBCC5E0,
    text_primary: 0x1B1D26,
    text_secondary: 0x43485C,
    text_tertiary: 0x5E647A,
    ok: 0x137333,
    warn: 0xB06000,
    error: 0xC5221F,
    dark: false,
    backdrop: WindowBackdrop::Blurred,
    shell_alpha: 0.64,
    canvas_alpha: 0.84,
    elevated_alpha: 0.92,
    shell_gradient: Some(GradientSpec {
        angle_deg: 135.0,
        start_rgb: 0xDDE7FA,
        start_alpha: 0.84,
        end_rgb: 0xEAE0FA,
        end_alpha: 0.84,
    }),
};

const SURFACE_AURORA_DARK: SurfaceSpec = SurfaceSpec {
    canvas: 0x181C2A,
    sidebar: 0x131624,
    elevated: 0x1D2233,
    surface_container: 0x202538,
    surface_container_high: 0x282E44,
    hover: 0x262D45,
    hairline: 0x343C59,
    border_strong: 0x4A5478,
    text_primary: 0xE8ECFA,
    text_secondary: 0xB1B8D0,
    text_tertiary: 0x8892B0,
    ok: 0x81C995,
    warn: 0xFDD663,
    error: 0xF28B82,
    dark: true,
    backdrop: WindowBackdrop::Blurred,
    shell_alpha: 0.68,
    canvas_alpha: 0.84,
    elevated_alpha: 0.92,
    shell_gradient: Some(GradientSpec {
        angle_deg: 135.0,
        start_rgb: 0x16223C,
        start_alpha: 0.86,
        end_rgb: 0x281B3E,
        end_alpha: 0.86,
    }),
};

const SURFACE_MIST_LIGHT: SurfaceSpec = SurfaceSpec {
    canvas: 0xFCFEFD,
    sidebar: 0xECF3F0,
    elevated: 0xFFFFFF,
    surface_container: 0xF3F8F6,
    surface_container_high: 0xE8F0ED,
    hover: 0xDFEAE5,
    hairline: 0xD2E0DA,
    border_strong: 0xB5C8C0,
    text_primary: 0x1A211E,
    text_secondary: 0x404E48,
    text_tertiary: 0x5A6A63,
    ok: 0x137333,
    warn: 0xB06000,
    error: 0xC5221F,
    dark: false,
    backdrop: WindowBackdrop::Blurred,
    shell_alpha: 0.66,
    canvas_alpha: 0.85,
    elevated_alpha: 0.92,
    shell_gradient: Some(GradientSpec {
        angle_deg: 135.0,
        start_rgb: 0xDCEBE4,
        start_alpha: 0.84,
        end_rgb: 0xE2EAF2,
        end_alpha: 0.84,
    }),
};

const SURFACE_MIST_DARK: SurfaceSpec = SurfaceSpec {
    canvas: 0x16201F,
    sidebar: 0x111918,
    elevated: 0x1B2624,
    surface_container: 0x1E2A28,
    surface_container_high: 0x263432,
    hover: 0x243330,
    hairline: 0x30423E,
    border_strong: 0x445C57,
    text_primary: 0xE6F0EC,
    text_secondary: 0xAEBFB8,
    text_tertiary: 0x849991,
    ok: 0x81C995,
    warn: 0xFDD663,
    error: 0xF28B82,
    dark: true,
    backdrop: WindowBackdrop::Blurred,
    shell_alpha: 0.68,
    canvas_alpha: 0.84,
    elevated_alpha: 0.92,
    shell_gradient: Some(GradientSpec {
        angle_deg: 135.0,
        start_rgb: 0x152924,
        start_alpha: 0.86,
        end_rgb: 0x1A2530,
        end_alpha: 0.86,
    }),
};

const SURFACE_WARM_PAPER: SurfaceSpec = SurfaceSpec {
    canvas: 0xFBF9F4,
    sidebar: 0xEFECE4,
    elevated: 0xFFFDF9,
    surface_container: 0xF4F1EA,
    surface_container_high: 0xEAE5DB,
    hover: 0xE3DDD1,
    hairline: 0xDDD6C8,
    border_strong: 0xC2B9A7,
    text_primary: 0x1D1A16,
    text_secondary: 0x4E4840,
    text_tertiary: 0x6B6359,
    ok: 0x137333,
    warn: 0xB06000,
    error: 0xC5221F,
    dark: false,
    backdrop: WindowBackdrop::Opaque,
    shell_alpha: 1.0,
    canvas_alpha: 1.0,
    elevated_alpha: 1.0,
    shell_gradient: None,
};

const SURFACE_ESPRESSO_DARK: SurfaceSpec = SurfaceSpec {
    canvas: 0x211D19,
    sidebar: 0x181512,
    elevated: 0x26211D,
    surface_container: 0x2A2520,
    surface_container_high: 0x332D27,
    hover: 0x312B25,
    hairline: 0x3A332C,
    border_strong: 0x52483F,
    text_primary: 0xF0EAE2,
    text_secondary: 0xBEB4A8,
    text_tertiary: 0x978C80,
    ok: 0x81C995,
    warn: 0xFDD663,
    error: 0xF28B82,
    dark: true,
    backdrop: WindowBackdrop::Opaque,
    shell_alpha: 1.0,
    canvas_alpha: 1.0,
    elevated_alpha: 1.0,
    shell_gradient: None,
};

const SURFACE_NORDIC_FROST: SurfaceSpec = SurfaceSpec {
    canvas: 0xF9FBFD,
    sidebar: 0xE6EDF5,
    elevated: 0xFFFFFF,
    surface_container: 0xEFF4FA,
    surface_container_high: 0xE2EBF4,
    hover: 0xD8E4F0,
    hairline: 0xCFDCEB,
    border_strong: 0xB3C5DA,
    text_primary: 0x141C26,
    text_secondary: 0x3E4C5E,
    text_tertiary: 0x5A6A7E,
    ok: 0x137333,
    warn: 0xB06000,
    error: 0xC5221F,
    dark: false,
    backdrop: WindowBackdrop::Opaque,
    shell_alpha: 1.0,
    canvas_alpha: 1.0,
    elevated_alpha: 1.0,
    shell_gradient: None,
};

const SURFACE_MIDNIGHT_NORD: SurfaceSpec = SurfaceSpec {
    canvas: 0x151E2E,
    sidebar: 0x0E1522,
    elevated: 0x1A2538,
    surface_container: 0x1D283B,
    surface_container_high: 0x253249,
    hover: 0x223047,
    hairline: 0x2B3A54,
    border_strong: 0x3F5275,
    text_primary: 0xE8EFFA,
    text_secondary: 0xADBCD4,
    text_tertiary: 0x8295B3,
    ok: 0x81C995,
    warn: 0xFDD663,
    error: 0xF28B82,
    dark: true,
    backdrop: WindowBackdrop::Opaque,
    shell_alpha: 1.0,
    canvas_alpha: 1.0,
    elevated_alpha: 1.0,
    shell_gradient: None,
};

const SURFACE_SUNSET_LIGHT: SurfaceSpec = SurfaceSpec {
    canvas: 0xFFFDFB,
    sidebar: 0xF9EAE3,
    elevated: 0xFFFFFF,
    surface_container: 0xFBF3EE,
    surface_container_high: 0xF4E7DF,
    hover: 0xEFE0D8,
    hairline: 0xE6D3C9,
    border_strong: 0xCEB5A8,
    text_primary: 0x211815,
    text_secondary: 0x52423C,
    text_tertiary: 0x705D56,
    ok: 0x137333,
    warn: 0xB06000,
    error: 0xC5221F,
    dark: false,
    backdrop: WindowBackdrop::Blurred,
    shell_alpha: 0.64,
    canvas_alpha: 0.85,
    elevated_alpha: 0.92,
    shell_gradient: Some(GradientSpec {
        angle_deg: 135.0,
        start_rgb: 0xFCE7D8,
        start_alpha: 0.86,
        end_rgb: 0xF7DFEA,
        end_alpha: 0.86,
    }),
};

const SURFACE_SUNSET_DARK: SurfaceSpec = SurfaceSpec {
    canvas: 0x201820,
    sidebar: 0x171118,
    elevated: 0x251C26,
    surface_container: 0x291F2A,
    surface_container_high: 0x332735,
    hover: 0x312533,
    hairline: 0x423346,
    border_strong: 0x5B4761,
    text_primary: 0xF5EBF0,
    text_secondary: 0xC4B3BD,
    text_tertiary: 0x9C8994,
    ok: 0x81C995,
    warn: 0xFDD663,
    error: 0xF28B82,
    dark: true,
    backdrop: WindowBackdrop::Blurred,
    shell_alpha: 0.68,
    canvas_alpha: 0.84,
    elevated_alpha: 0.92,
    shell_gradient: Some(GradientSpec {
        angle_deg: 135.0,
        start_rgb: 0x2E1A22,
        start_alpha: 0.88,
        end_rgb: 0x241C32,
        end_alpha: 0.88,
    }),
};

const SURFACE_SAKURA_LIGHT: SurfaceSpec = SurfaceSpec {
    canvas: 0xFFFDFE,
    sidebar: 0xF4E6F0,
    elevated: 0xFFFFFF,
    surface_container: 0xFAF1F7,
    surface_container_high: 0xF2E5F0,
    hover: 0xEADCE9,
    hairline: 0xE2CFE0,
    border_strong: 0xC9B2C7,
    text_primary: 0x1F1722,
    text_secondary: 0x4E4054,
    text_tertiary: 0x6B5A73,
    ok: 0x137333,
    warn: 0xB06000,
    error: 0xC5221F,
    dark: false,
    backdrop: WindowBackdrop::Blurred,
    shell_alpha: 0.64,
    canvas_alpha: 0.85,
    elevated_alpha: 0.92,
    shell_gradient: Some(GradientSpec {
        angle_deg: 135.0,
        start_rgb: 0xF8E3EB,
        start_alpha: 0.86,
        end_rgb: 0xEAE2F8,
        end_alpha: 0.86,
    }),
};

const SURFACE_SAKURA_DARK: SurfaceSpec = SurfaceSpec {
    canvas: 0x1E1622,
    sidebar: 0x16101B,
    elevated: 0x241B29,
    surface_container: 0x281E2E,
    surface_container_high: 0x32263A,
    hover: 0x302438,
    hairline: 0x41324B,
    border_strong: 0x5A4668,
    text_primary: 0xF3EBF7,
    text_secondary: 0xC2B3CA,
    text_tertiary: 0x9988A3,
    ok: 0x81C995,
    warn: 0xFDD663,
    error: 0xF28B82,
    dark: true,
    backdrop: WindowBackdrop::Blurred,
    shell_alpha: 0.68,
    canvas_alpha: 0.84,
    elevated_alpha: 0.92,
    shell_gradient: Some(GradientSpec {
        angle_deg: 135.0,
        start_rgb: 0x2A1725,
        start_alpha: 0.88,
        end_rgb: 0x1E1832,
        end_alpha: 0.88,
    }),
};

const fn compose_palette(surface: SurfaceSpec, accent: AccentPreset) -> Palette {
    let roles = accent.roles(surface.dark);
    Palette {
        canvas: surface.canvas,
        sidebar: surface.sidebar,
        elevated: surface.elevated,
        surface_container: surface.surface_container,
        surface_container_high: surface.surface_container_high,
        hover: surface.hover,
        hairline: surface.hairline,
        border_strong: surface.border_strong,
        text_primary: surface.text_primary,
        text_secondary: surface.text_secondary,
        text_tertiary: surface.text_tertiary,
        accent: roles.primary,
        accent_hover: roles.primary_hover,
        accent_active: roles.primary_active,
        on_primary: roles.on_primary,
        accent_text: roles.accent_text,
        primary_container: roles.primary_container,
        on_primary_container: roles.on_primary_container,
        ok: surface.ok,
        warn: surface.warn,
        error: surface.error,
        dark: surface.dark,
        backdrop: surface.backdrop,
        shell_alpha: surface.shell_alpha,
        canvas_alpha: surface.canvas_alpha,
        elevated_alpha: surface.elevated_alpha,
        shell_gradient: surface.shell_gradient,
    }
}

/// Default Google Clean Light palette (`GoogleLight` + `GoogleBlue`).
pub const LIGHT: Palette = compose_palette(SURFACE_GOOGLE_LIGHT, AccentPreset::GoogleBlue);

/// Default Google Carbon Dark palette (`GoogleDark` + `GoogleBlue`).
pub const DARK: Palette = compose_palette(SURFACE_GOOGLE_DARK, AccentPreset::GoogleBlue);

impl Palette {
    /// Resolve a palette for any `(ThemePreset, AccentPreset)` using the preset's native polarity.
    pub const fn for_preset(preset: ThemePreset, accent: AccentPreset) -> Self {
        Self::resolve(preset, accent, preset.is_dark())
    }

    /// Resolve a palette for `(ThemePreset, AccentPreset)` with an explicit dark/light polarity.
    pub const fn resolve(preset: ThemePreset, accent: AccentPreset, dark: bool) -> Self {
        let surface = match (preset, dark) {
            (ThemePreset::GoogleLight | ThemePreset::GoogleDark, false) => SURFACE_GOOGLE_LIGHT,
            (ThemePreset::GoogleLight | ThemePreset::GoogleDark, true) => SURFACE_GOOGLE_DARK,
            (ThemePreset::WarmPaper | ThemePreset::EspressoDark, false) => SURFACE_WARM_PAPER,
            (ThemePreset::WarmPaper | ThemePreset::EspressoDark, true) => SURFACE_ESPRESSO_DARK,
            (ThemePreset::NordicFrost | ThemePreset::MidnightNord, false) => SURFACE_NORDIC_FROST,
            (ThemePreset::NordicFrost | ThemePreset::MidnightNord, true) => SURFACE_MIDNIGHT_NORD,
            (ThemePreset::FrostedLight | ThemePreset::FrostedObsidian, false) => {
                SURFACE_FROSTED_LIGHT
            }
            (ThemePreset::FrostedLight | ThemePreset::FrostedObsidian, true) => {
                SURFACE_FROSTED_OBSIDIAN
            }
            (ThemePreset::AuroraGlass, false) => SURFACE_AURORA_LIGHT,
            (ThemePreset::AuroraGlass, true) => SURFACE_AURORA_DARK,
            (ThemePreset::MistGradient, false) => SURFACE_MIST_LIGHT,
            (ThemePreset::MistGradient, true) => SURFACE_MIST_DARK,
            (ThemePreset::SunsetGlass, false) => SURFACE_SUNSET_LIGHT,
            (ThemePreset::SunsetGlass, true) => SURFACE_SUNSET_DARK,
            (ThemePreset::SakuraGlass, false) => SURFACE_SAKURA_LIGHT,
            (ThemePreset::SakuraGlass, true) => SURFACE_SAKURA_DARK,
        };
        compose_palette(surface, accent)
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

    /// Subtle tonal section container (`surface_container`).
    pub const fn surface_container(&self) -> u32 {
        self.surface_container
    }

    /// Stronger tonal container (`surface_container_high`).
    pub const fn surface_container_high(&self) -> u32 {
        self.surface_container_high
    }

    /// Material 3 subtle divider (`outline_variant`).
    pub const fn outline_variant(&self) -> u32 {
        self.hairline
    }

    /// Material 3 primary accent (`primary`).
    pub const fn primary(&self) -> u32 {
        self.accent
    }

    /// Material 3 ink on `primary` (`on_primary`).
    pub const fn on_primary(&self) -> u32 {
        self.on_primary
    }

    /// Material 3 tonal active pill surface (`primary_container`).
    pub const fn primary_container(&self) -> u32 {
        self.primary_container
    }

    /// Material 3 ink inside `primary_container` (`on_primary_container`).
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
        self.surface_container_high
    }

    /// Segmented control active thumb fill.
    pub const fn segment_active(&self) -> u32 {
        self.elevated
    }

    /// Stronger border for inputs, outlined buttons, and focused containers.
    pub const fn border_strong(&self) -> u32 {
        self.border_strong
    }

    /// Tertiary muted ink (timestamps, hints, placeholders).
    pub const fn text_tertiary(&self) -> u32 {
        self.text_tertiary
    }
}

/// Legacy binary light/dark theme mode kept for CLI (`--theme light|dark`) and compatibility.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ThemeMode {
    /// Light polarity (default).
    #[default]
    Light,
    /// Dark polarity.
    Dark,
}

impl ThemeMode {
    /// Corresponding default Material 3 palette.
    pub const fn palette(self) -> &'static Palette {
        match self {
            ThemeMode::Light => &LIGHT,
            ThemeMode::Dark => &DARK,
        }
    }

    /// Map into default [`ThemePreset`].
    pub const fn default_preset(self) -> ThemePreset {
        match self {
            ThemeMode::Light => ThemePreset::GoogleLight,
            ThemeMode::Dark => ThemePreset::GoogleDark,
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

/// Supported discrete UI text scale stops (`90%` to `125%`).
pub const TEXT_SCALE_STEPS: [f32; 5] = [0.90, 1.00, 1.10, 1.15, 1.25];

/// Default UI text scale (`1.00` = `100%`).
pub const DEFAULT_TEXT_SCALE: f32 = 1.0;

/// Minimum allowed UI text scale.
pub const MIN_TEXT_SCALE: f32 = 0.90;

/// Maximum allowed UI text scale.
pub const MAX_TEXT_SCALE: f32 = 1.25;

/// Clamp arbitrary persisted/user text scale safely into `0.90..=1.25`.
pub fn clamp_text_scale(scale: f32) -> f32 {
    if !scale.is_finite() {
        return DEFAULT_TEXT_SCALE;
    }
    scale.clamp(MIN_TEXT_SCALE, MAX_TEXT_SCALE)
}

/// Step text scale up (`delta > 0`) or down (`delta < 0`) along [`TEXT_SCALE_STEPS`].
pub fn step_text_scale(current: f32, delta: i8) -> f32 {
    let clamped = clamp_text_scale(current);
    let nearest = TEXT_SCALE_STEPS
        .iter()
        .enumerate()
        .min_by(|(_, a), (_, b)| (*a - clamped).abs().total_cmp(&(*b - clamped).abs()))
        .map_or(1, |(i, _)| i);
    let next = if delta > 0 {
        (nearest + 1).min(TEXT_SCALE_STEPS.len() - 1)
    } else if delta < 0 {
        nearest.saturating_sub(1)
    } else {
        nearest
    };
    TEXT_SCALE_STEPS[next]
}

/// Format text scale as a compact percentage label (e.g. `"100%"`).
pub fn format_text_scale(scale: f32) -> String {
    format!("{}%", (clamp_text_scale(scale) * 100.0).round() as u32)
}

/// Platform-smart UI & Mono font presets, curated font schemes, and resolution helpers.
pub mod fonts {
    /// Seven curated UI + Mono font pairings: 5 built-in OS schemes (zero download required)
    /// plus 2 curated open-source schemes (`Developer` and `WenKai`) downloadable on demand.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
    pub enum FontScheme {
        /// 现代清晰 · Platform default UI + Mono (pre-installed).
        SystemModern,
        /// 中文雅致 · Refined OS CJK sans + pre-installed mono.
        CjkRefined,
        /// 几何极简 · Clean OS geometric sans + pre-installed mono.
        Geometric,
        /// 硬朗工程 · Crisp OS technical/engineering sans + pre-installed mono.
        Technical,
        /// 书卷人文 · OS editorial serif + pre-installed mono.
        Editorial,
        /// 极客代码 · Inter + JetBrains Mono (open-source, downloadable on demand).
        Developer,
        /// 霞鹜文楷 · LXGW WenKai + JetBrains Mono (open-source CJK, downloadable on demand).
        WenKai,
    }

    impl FontScheme {
        /// Ordered list of all 7 curated font schemes.
        pub const ALL: &'static [Self] = &[
            Self::SystemModern,
            Self::CjkRefined,
            Self::Geometric,
            Self::Technical,
            Self::Editorial,
            Self::Developer,
            Self::WenKai,
        ];

        /// Stable UI element / key identifier.
        pub const fn as_key(self) -> &'static str {
            match self {
                Self::SystemModern => "system_modern",
                Self::CjkRefined => "cjk_refined",
                Self::Geometric => "geometric",
                Self::Technical => "technical",
                Self::Editorial => "editorial",
                Self::Developer => "developer",
                Self::WenKai => "wenkai",
            }
        }

        /// Concise Chinese display label.
        pub const fn label(self) -> &'static str {
            match self {
                Self::SystemModern => "现代清晰",
                Self::CjkRefined => "中文雅致",
                Self::Geometric => "几何极简",
                Self::Technical => "硬朗工程",
                Self::Editorial => "书卷人文",
                Self::Developer => "极客代码",
                Self::WenKai => "霞鹜文楷",
            }
        }

        /// Whether this scheme uses downloadable open-source fonts (`Developer` / `WenKai`)
        /// rather than OS pre-installed fonts.
        pub const fn is_downloadable_scheme(self) -> bool {
            matches!(self, Self::Developer | Self::WenKai)
        }

        /// Concise pairing subtitle showing the active platform's UI + Mono families.
        pub const fn subtitle(self) -> &'static str {
            match self {
                Self::SystemModern => {
                    #[cfg(target_os = "windows")]
                    {
                        "Segoe UI Variable · Cascadia Mono"
                    }
                    #[cfg(target_os = "macos")]
                    {
                        "SF Pro Text · SF Mono"
                    }
                    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
                    {
                        "Noto Sans · JetBrains Mono"
                    }
                }
                Self::CjkRefined => {
                    #[cfg(target_os = "windows")]
                    {
                        "微软雅黑 UI · Consolas"
                    }
                    #[cfg(target_os = "macos")]
                    {
                        "苹方 · Menlo"
                    }
                    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
                    {
                        "Noto Sans CJK SC · DejaVu Sans Mono"
                    }
                }
                Self::Geometric => {
                    #[cfg(target_os = "windows")]
                    {
                        "等线 DengXian · Consolas"
                    }
                    #[cfg(target_os = "macos")]
                    {
                        "Avenir Next · SF Mono"
                    }
                    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
                    {
                        "Ubuntu · Ubuntu Mono"
                    }
                }
                Self::Technical => {
                    #[cfg(target_os = "windows")]
                    {
                        "Bahnschrift · Consolas"
                    }
                    #[cfg(target_os = "macos")]
                    {
                        "Helvetica Neue · Menlo"
                    }
                    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
                    {
                        "DejaVu Sans · Liberation Mono"
                    }
                }
                Self::Editorial => {
                    #[cfg(target_os = "windows")]
                    {
                        "Sitka Text · Consolas"
                    }
                    #[cfg(target_os = "macos")]
                    {
                        "Georgia · Menlo"
                    }
                    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
                    {
                        "Noto Serif · DejaVu Sans Mono"
                    }
                }
                Self::Developer => "Inter · JetBrains Mono",
                Self::WenKai => "霞鹜文楷 · JetBrains Mono",
            }
        }

        /// Optional UI sans font override (`None` = platform default).
        pub const fn ui_font(self) -> Option<&'static str> {
            match self {
                Self::SystemModern => None,
                Self::CjkRefined => {
                    #[cfg(target_os = "windows")]
                    {
                        Some("Microsoft YaHei UI")
                    }
                    #[cfg(target_os = "macos")]
                    {
                        Some("PingFang SC")
                    }
                    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
                    {
                        Some("Noto Sans CJK SC")
                    }
                }
                Self::Geometric => {
                    #[cfg(target_os = "windows")]
                    {
                        Some("DengXian")
                    }
                    #[cfg(target_os = "macos")]
                    {
                        Some("Avenir Next")
                    }
                    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
                    {
                        Some("Ubuntu")
                    }
                }
                Self::Technical => {
                    #[cfg(target_os = "windows")]
                    {
                        Some("Bahnschrift")
                    }
                    #[cfg(target_os = "macos")]
                    {
                        Some("Helvetica Neue")
                    }
                    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
                    {
                        Some("DejaVu Sans")
                    }
                }
                Self::Editorial => {
                    #[cfg(target_os = "windows")]
                    {
                        Some("Sitka Text")
                    }
                    #[cfg(target_os = "macos")]
                    {
                        Some("Georgia")
                    }
                    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
                    {
                        Some("Noto Serif")
                    }
                }
                Self::Developer => Some("Inter"),
                Self::WenKai => Some("LXGW WenKai"),
            }
        }

        /// Optional monospace font override (`None` = platform default).
        pub const fn mono_font(self) -> Option<&'static str> {
            match self {
                Self::SystemModern => None,
                Self::CjkRefined => {
                    #[cfg(target_os = "windows")]
                    {
                        Some("Consolas")
                    }
                    #[cfg(target_os = "macos")]
                    {
                        Some("Menlo")
                    }
                    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
                    {
                        Some("DejaVu Sans Mono")
                    }
                }
                Self::Geometric => {
                    #[cfg(target_os = "windows")]
                    {
                        Some("Consolas")
                    }
                    #[cfg(target_os = "macos")]
                    {
                        Some("SF Mono")
                    }
                    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
                    {
                        Some("Ubuntu Mono")
                    }
                }
                Self::Technical => {
                    #[cfg(target_os = "windows")]
                    {
                        Some("Consolas")
                    }
                    #[cfg(target_os = "macos")]
                    {
                        Some("Menlo")
                    }
                    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
                    {
                        Some("Liberation Mono")
                    }
                }
                Self::Editorial => {
                    #[cfg(target_os = "windows")]
                    {
                        Some("Consolas")
                    }
                    #[cfg(target_os = "macos")]
                    {
                        Some("Menlo")
                    }
                    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
                    {
                        Some("DejaVu Sans Mono")
                    }
                }
                Self::Developer | Self::WenKai => Some("JetBrains Mono"),
            }
        }

        /// Concrete UI font family for live preview rendering.
        pub const fn resolved_ui_font(self) -> &'static str {
            match self.ui_font() {
                Some(f) => f,
                None => default_ui_font(),
            }
        }

        /// Concrete monospace font family for live preview rendering.
        pub const fn resolved_mono_font(self) -> &'static str {
            match self.mono_font() {
                Some(f) => f,
                None => default_mono_font(),
            }
        }

        /// Returns `true` if the active `(ui_font, mono_font)` pair matches this scheme.
        pub fn matches(self, ui_font: Option<&str>, mono_font: Option<&str>) -> bool {
            fn norm(opt: Option<&str>) -> Option<&str> {
                opt.map(str::trim).filter(|s| !s.is_empty())
            }
            let cur_ui = norm(ui_font);
            let cur_mono = norm(mono_font);
            let same_family = |cur: Option<&str>, target: Option<&str>, default_fam: &str| {
                cur.unwrap_or(default_fam) == target.unwrap_or(default_fam)
            };
            same_family(cur_ui, self.ui_font(), default_ui_font())
                && same_family(cur_mono, self.mono_font(), default_mono_font())
        }
    }

    /// Curated UI sans font options: `(family_value_or_empty_for_default, display_label)`.
    #[cfg(target_os = "windows")]
    pub const UI_PRESETS: &[(&str, &str)] = &[
        ("", "系统默认（Segoe UI Variable）"),
        ("Segoe UI Variable Text", "Segoe UI Variable Text"),
        ("Microsoft YaHei UI", "微软雅黑 UI"),
        ("DengXian", "等线（DengXian）"),
        ("Bahnschrift", "Bahnschrift"),
        ("Sitka Text", "Sitka Text"),
        ("Georgia", "Georgia"),
        ("KaiTi", "楷体（KaiTi）"),
        ("Segoe UI", "Segoe UI"),
        ("Inter", "Inter"),
        ("IBM Plex Sans", "IBM Plex Sans"),
        ("LXGW WenKai", "霞鹜文楷（LXGW WenKai）"),
        ("Noto Sans SC", "Noto Sans SC"),
        ("Noto Serif SC", "思源宋体（Noto Serif SC）"),
        ("HarmonyOS Sans SC", "鸿蒙黑体（HarmonyOS Sans）"),
        ("MiSans", "小米兰亭（MiSans）"),
    ];

    /// Curated UI sans font options for macOS.
    #[cfg(target_os = "macos")]
    pub const UI_PRESETS: &[(&str, &str)] = &[
        ("", "系统默认（SF Pro Text）"),
        ("SF Pro Text", "SF Pro Text"),
        ("PingFang SC", "苹方（PingFang SC）"),
        ("Avenir Next", "Avenir Next"),
        ("Helvetica Neue", "Helvetica Neue"),
        ("Georgia", "Georgia"),
        ("Songti SC", "宋体（Songti SC）"),
        ("Kaiti SC", "楷体（Kaiti SC）"),
        ("Inter", "Inter"),
        ("IBM Plex Sans", "IBM Plex Sans"),
        ("LXGW WenKai", "霞鹜文楷（LXGW WenKai）"),
        ("Noto Sans SC", "Noto Sans SC"),
        ("Noto Serif SC", "思源宋体（Noto Serif SC）"),
        ("MiSans", "小米兰亭（MiSans）"),
    ];

    /// Curated UI sans font options for Linux / other Unix platforms.
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    pub const UI_PRESETS: &[(&str, &str)] = &[
        ("", "系统默认（Noto Sans）"),
        ("Noto Sans", "Noto Sans"),
        ("Noto Sans CJK SC", "思源黑体（Noto Sans CJK SC）"),
        ("Noto Serif", "Noto Serif"),
        ("Noto Serif CJK SC", "思源宋体（Noto Serif CJK SC）"),
        ("Ubuntu", "Ubuntu"),
        ("IBM Plex Sans", "IBM Plex Sans"),
        ("Inter", "Inter"),
        ("LXGW WenKai", "霞鹜文楷（LXGW WenKai）"),
        ("DejaVu Sans", "DejaVu Sans"),
        ("HarmonyOS Sans SC", "鸿蒙黑体（HarmonyOS Sans）"),
        ("MiSans", "小米兰亭（MiSans）"),
    ];

    /// Curated monospace font options (strictly for IDs, keys, endpoints, and logs).
    #[cfg(target_os = "windows")]
    pub const MONO_PRESETS: &[(&str, &str)] = &[
        ("", "系统默认（Cascadia Mono）"),
        ("Cascadia Mono", "Cascadia Mono"),
        ("Cascadia Code", "Cascadia Code"),
        ("Consolas", "Consolas"),
        ("JetBrains Mono", "JetBrains Mono"),
        ("Fira Code", "Fira Code"),
        ("IBM Plex Mono", "IBM Plex Mono"),
        ("Maple Mono", "Maple Mono"),
        ("Sarasa Mono SC", "更纱黑体（Sarasa Mono SC）"),
    ];

    /// Curated monospace font options for macOS.
    #[cfg(target_os = "macos")]
    pub const MONO_PRESETS: &[(&str, &str)] = &[
        ("", "系统默认（SF Mono）"),
        ("SF Mono", "SF Mono"),
        ("Menlo", "Menlo"),
        ("Monaco", "Monaco"),
        ("JetBrains Mono", "JetBrains Mono"),
        ("Fira Code", "Fira Code"),
        ("IBM Plex Mono", "IBM Plex Mono"),
        ("Maple Mono", "Maple Mono"),
        ("Sarasa Mono SC", "更纱黑体（Sarasa Mono SC）"),
    ];

    /// Curated monospace font options for Linux / other Unix platforms.
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    pub const MONO_PRESETS: &[(&str, &str)] = &[
        ("", "系统默认（JetBrains Mono）"),
        ("JetBrains Mono", "JetBrains Mono"),
        ("Fira Code", "Fira Code"),
        ("IBM Plex Mono", "IBM Plex Mono"),
        ("Ubuntu Mono", "Ubuntu Mono"),
        ("DejaVu Sans Mono", "DejaVu Sans Mono"),
        ("Liberation Mono", "Liberation Mono"),
        ("Maple Mono", "Maple Mono"),
        ("Sarasa Mono SC", "更纱黑体（Sarasa Mono SC）"),
    ];

    /// Platform-smart default UI sans font family.
    pub const fn default_ui_font() -> &'static str {
        #[cfg(target_os = "windows")]
        {
            "Segoe UI Variable Text"
        }
        #[cfg(target_os = "macos")]
        {
            "SF Pro Text"
        }
        #[cfg(not(any(target_os = "windows", target_os = "macos")))]
        {
            "Noto Sans"
        }
    }

    /// Platform-smart default monospace font family.
    pub const fn default_mono_font() -> &'static str {
        #[cfg(target_os = "windows")]
        {
            "Cascadia Mono"
        }
        #[cfg(target_os = "macos")]
        {
            "SF Mono"
        }
        #[cfg(not(any(target_os = "windows", target_os = "macos")))]
        {
            "JetBrains Mono"
        }
    }

    /// Resolve an optional user UI font override into a non-empty family name.
    pub fn resolve_ui_font(custom: Option<&str>) -> String {
        custom
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(default_ui_font())
            .to_string()
    }

    /// Resolve an optional user monospace font override into a non-empty family name.
    pub fn resolve_mono_font(custom: Option<&str>) -> String {
        custom
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(default_mono_font())
            .to_string()
    }
}

/// Layout dimension constants in logical pixels.
pub mod size {
    /// Single-line TopBar height.
    pub const TOPBAR_H: f32 = 46.0;
    /// Expanded Google Navigation Drawer width.
    pub const SIDEBAR_W: f32 = 228.0;
    /// Collapsed icon-rail width.
    pub const SIDEBAR_COLLAPSED_W: f32 = 64.0;
    /// Auto-collapse sidebar below this viewport width.
    pub const COLLAPSE_BELOW: f32 = 1080.0;
    /// Minimum window dimensions.
    pub const MIN_WINDOW: (f32, f32) = (960.0, 640.0);
    /// Legacy default window dimensions (auto-upgraded when untouched).
    pub const LEGACY_DEFAULT_WINDOW: (f32, f32) = (1240.0, 800.0);
    /// Default window dimensions.
    pub const DEFAULT_WINDOW: (f32, f32) = (1400.0, 880.0);
    /// macOS traffic-light inset clearance.
    pub const MACOS_TRAFFIC_LIGHTS: f32 = 76.0;
    /// Centered command-bar pill width range.
    pub const COMMAND_BAR_W: (f32, f32) = (320.0, 420.0);
    /// Elevated rounded inner workspace sheet corner radius.
    pub const SHEET_RADIUS: f32 = 16.0;
    /// Generous centered max reading width inside the workspace sheet.
    pub const CONTENT_MAX_W: f32 = 1200.0;
    /// Workspace content padding `(vertical, horizontal)`.
    pub const CONTENT_PAD: (f32, f32) = (24.0, 32.0);
    /// Scope / anomaly banner height.
    pub const BANNER_H: f32 = 36.0;
    /// MasterDetail left list width.
    pub const MASTER_LIST_W: f32 = 280.0;
    /// MasterDetail row height.
    pub const MASTER_ROW_H: f32 = 56.0;
    /// Selected indicator bar width.
    pub const SELECTED_BAR_W: f32 = 2.0;
    /// GridCards column gap.
    pub const GRID_GAP: f32 = 16.0;
    /// Minimum width of a single GridCard before reducing column count.
    pub const MIN_CARD_W: f32 = 260.0;
    /// Standard surface container radius.
    pub const CARD_RADIUS: f32 = 10.0;
    /// Right-hand approval / inspector drawer width.
    pub const DRAWER_W: f32 = 520.0;
    /// FormSettings maximum form width.
    pub const FORM_MAX_W: f32 = 720.0;
    /// FormSettings left label column width.
    pub const FORM_LABEL_W: f32 = 200.0;
    /// Sticky save bar height.
    pub const STICKY_BAR_H: f32 = 52.0;
    /// Dashboard / ledger table row height.
    pub const TABLE_ROW_H: f32 = 40.0;
    /// Vertical breathing gap between major page sections.
    pub const SECTION_GAP: f32 = 24.0;
}

/// Strict 4-step typography scale: `(font_size_px, weight, line_height_px)`.
///
/// Rendering maps these via `rems(px / 16.0)` so `window.set_rem_size(16.0 * text_scale)` scales
/// every page smoothly without mutating call sites.
pub mod type_scale {
    /// Page title (`20px`, SemiBold).
    pub const H1: (f32, u16, f32) = (20.0, 600, 28.0);
    /// Primary body copy and controls (`14px`, Regular).
    pub const BODY: (f32, u16, f32) = (14.0, 400, 21.0);
    /// Section headings differentiated by weight (`14px`, SemiBold).
    pub const GROUP: (f32, u16, f32) = (14.0, 600, 21.0);
    /// Secondary labels, table headers, and metadata (`13px`, Regular).
    pub const SUB: (f32, u16, f32) = (13.0, 400, 19.0);
    /// Monospace IDs, keys, endpoints, and logs (`12px`, Regular).
    pub const CODE: (f32, u16, f32) = (12.0, 400, 18.0);
    /// Tabular KPI numeric readout (`24px`, SemiBold, `tnum`).
    pub const METRIC: (f32, u16, f32) = (24.0, 600, 30.0);

    /// Scale a `(size, weight, line_height)` tuple by the user's `text_scale`.
    pub fn scaled(base: (f32, u16, f32), scale: f32) -> (f32, u16, f32) {
        let s = super::clamp_text_scale(scale);
        (
            (base.0 * s * 2.0).round() / 2.0,
            base.1,
            (base.2 * s * 2.0).round() / 2.0,
        )
    }
}

/// GridCards column count: `960-1279px` -> 2 cols, `>= 1280px` -> 3 cols.
pub const fn grid_columns(window_width: f32) -> usize {
    if window_width >= 1280.0 { 3 } else { 2 }
}

/// Whether the navigation drawer auto-collapses to an icon rail at `window_width`.
pub const fn sidebar_collapsed(window_width: f32) -> bool {
    window_width < size::COLLAPSE_BELOW
}

/// WCAG 2.x relative luminance contrast ratio between two `0xRRGGBB` colors.
pub fn contrast_ratio(fg: u32, bg: u32) -> f64 {
    fn lum(c: u32) -> f64 {
        let ch = |v: u32| {
            let s = f64::from(v & 0xFF) / 255.0;
            if s <= 0.039_28 {
                s / 12.92
            } else {
                ((s + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * ch(c >> 16) + 0.7152 * ch(c >> 8) + 0.0722 * ch(c)
    }
    let (a, b) = (lum(fg), lum(bg));
    let (hi, lo) = if a > b { (a, b) } else { (b, a) };
    (hi + 0.05) / (lo + 0.05)
}
