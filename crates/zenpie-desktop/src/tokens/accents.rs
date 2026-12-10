//! Curated Material 3 & Graphite neutral accent presets with WCAG AA contrast-guaranteed tonal roles.

use serde::{Deserialize, Serialize};

/// Ten curated dynamic accent presets with WCAG AA contrast-guaranteed tonal roles.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccentPreset {
    /// 石墨中性 (`#1C1C21` light / `#EDEDF1` dark selection ink, `ADR-0008` default).
    #[default]
    Graphite,
    /// Google Blue (`#1A73E8`).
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
}

/// Derived tonal accent roles for a given `(AccentPreset, is_dark)`.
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
    /// Ordered list of all 10 curated accents (`Graphite` default first).
    pub const ALL: &'static [Self] = &[
        Self::Graphite,
        Self::GoogleBlue,
        Self::Ocean,
        Self::Indigo,
        Self::Violet,
        Self::Teal,
        Self::Emerald,
        Self::Amber,
        Self::Terracotta,
        Self::Rose,
    ];

    /// Stable persistence key.
    pub const fn as_key(self) -> &'static str {
        match self {
            Self::Graphite => "graphite",
            Self::GoogleBlue => "google_blue",
            Self::Ocean => "ocean",
            Self::Indigo => "indigo",
            Self::Violet => "violet",
            Self::Teal => "teal",
            Self::Emerald => "emerald",
            Self::Amber => "amber",
            Self::Terracotta => "terracotta",
            Self::Rose => "rose",
        }
    }

    /// Concise Chinese display label.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Graphite => "石墨中性",
            Self::GoogleBlue => "Google 蓝",
            Self::Ocean => "晴空蓝",
            Self::Indigo => "靛青",
            Self::Violet => "紫罗兰",
            Self::Teal => "青碧",
            Self::Emerald => "翠绿",
            Self::Amber => "琥珀",
            Self::Terracotta => "陶土橙",
            Self::Rose => "绯红",
        }
    }

    /// Representative swatch hex color for the accent picker dot.
    pub const fn swatch(self) -> u32 {
        match self {
            Self::Graphite => 0x3A3A44,
            Self::GoogleBlue => 0x1A73E8,
            Self::Ocean => 0x0284C7,
            Self::Indigo => 0x4F46E5,
            Self::Violet => 0x7C3AED,
            Self::Teal => 0x00897B,
            Self::Emerald => 0x1E8E3E,
            Self::Amber => 0xD97706,
            Self::Terracotta => 0xC2410C,
            Self::Rose => 0xD93025,
        }
    }

    /// Derive contrast-guaranteed tonal roles for light or dark polarity.
    pub const fn roles(self, dark: bool) -> AccentRoles {
        match (self, dark) {
            (Self::Graphite, false) => AccentRoles {
                primary: 0x1C1C21,
                primary_hover: 0x2C2C34,
                primary_active: 0x121216,
                on_primary: 0xFFFFFF,
                primary_container: 0xE6E6EB,
                on_primary_container: 0x1C1C21,
                accent_text: 0x27272E,
            },
            (Self::Graphite, true) => AccentRoles {
                primary: 0x52525E,
                primary_hover: 0x636370,
                primary_active: 0x42424C,
                on_primary: 0xFFFFFF,
                primary_container: 0x2E2E36,
                on_primary_container: 0xEDEDF1,
                accent_text: 0xD4D4DC,
            },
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
        }
    }
}
