//! Platform-smart UI & Mono font presets, curated font schemes, concentric geometry constants,
//! typography scale, and WCAG luminance contrast helpers.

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

/// Layout dimension & concentric radius constants in logical pixels.
pub mod size {
    /// Single-line TopBar height.
    pub const TOPBAR_H: f32 = 46.0;
    /// Expanded Navigation Drawer width.
    pub const SIDEBAR_W: f32 = 228.0;
    /// Collapsed icon-rail width.
    pub const SIDEBAR_COLLAPSED_W: f32 = 64.0;
    /// Auto-collapse sidebar below this viewport width.
    pub const COLLAPSE_BELOW: f32 = 1080.0;
    /// Minimum window dimensions.
    pub const MIN_WINDOW: (f32, f32) = (960.0, 640.0);
    /// Default window dimensions.
    pub const DEFAULT_WINDOW: (f32, f32) = (1560.0, 960.0);
    /// macOS traffic-light inset clearance.
    pub const MACOS_TRAFFIC_LIGHTS: f32 = 76.0;
    /// Centered command-bar pill width range.
    pub const COMMAND_BAR_W: (f32, f32) = (320.0, 420.0);
    /// Standard 36px segmented track outer radius (`inner = 10 - 3 = 7`).
    pub const TRACK_RADIUS: f32 = 10.0;
    /// Standard 36px segmented thumb / control radius (`7px`).
    pub const CONTROL_RADIUS: f32 = 7.0;
    /// Compact 28px segmented track outer radius (`inner = 8 - 3 = 5`).
    pub const COMPACT_TRACK_RADIUS: f32 = 8.0;
    /// Compact 28px segmented thumb / control radius (`5px`).
    pub const COMPACT_CONTROL_RADIUS: f32 = 5.0;
    /// Inner track padding for concentric segmented controls (`3px`).
    pub const TRACK_PADDING: f32 = 3.0;
    /// Standard surface container card radius.
    pub const CARD_RADIUS: f32 = 10.0;
    /// Elevated rounded inner workspace sheet & modal corner radius.
    pub const SHEET_RADIUS: f32 = 16.0;
    /// Remote server pairing modal sheet width.
    pub const REMOTE_SHEET_W: f32 = 480.0;
    /// TopBar workspace switcher popover width.
    pub const WORKSPACE_POPOVER_W: f32 = 280.0;
    /// Slim active remote server sub-banner height.
    pub const REMOTE_BANNER_H: f32 = 28.0;
    /// Generous centered max reading width inside the workspace sheet.
    pub const CONTENT_MAX_W: f32 = 1360.0;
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

/// Strict typography scale: `(font_size_px, weight, line_height_px)`.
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
    /// Compact caption & helper hints (`12px`, Regular).
    pub const CAPTION: (f32, u16, f32) = (12.0, 400, 17.0);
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
