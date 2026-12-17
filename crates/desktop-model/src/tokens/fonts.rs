



pub const TEXT_SCALE_STEPS: [f32; 5] = [0.90, 1.00, 1.10, 1.15, 1.25];


pub const DEFAULT_TEXT_SCALE: f32 = 1.0;


pub const MIN_TEXT_SCALE: f32 = 0.90;


pub const MAX_TEXT_SCALE: f32 = 1.25;


pub fn clamp_text_scale(scale: f32) -> f32 {
    if !scale.is_finite() {
        return DEFAULT_TEXT_SCALE;
    }
    scale.clamp(MIN_TEXT_SCALE, MAX_TEXT_SCALE)
}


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


pub fn format_text_scale(scale: f32) -> String {
    format!("{}%", (clamp_text_scale(scale) * 100.0).round() as u32)
}




#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FontScheme {
    
    SystemDefault,
    
    CjkModern,
    
    CleanSans,
    
    Developer,
    
    PlexPro,
    
    WenKai,
}

impl FontScheme {
    
    pub const ALL: &'static [Self] = &[
        Self::SystemDefault,
        Self::CjkModern,
        Self::CleanSans,
        Self::Developer,
        Self::PlexPro,
        Self::WenKai,
    ];

    
    pub const fn as_key(self) -> &'static str {
        match self {
            Self::SystemDefault => "system_default",
            Self::CjkModern => "cjk_modern",
            Self::CleanSans => "clean_sans",
            Self::Developer => "developer",
            Self::PlexPro => "plex_pro",
            Self::WenKai => "wenkai",
        }
    }

    
    pub const fn label(self) -> &'static str {
        match self {
            Self::SystemDefault => "系统默认",
            Self::CjkModern => "现代中文",
            Self::CleanSans => "清晰经典",
            Self::Developer => "极客代码",
            Self::PlexPro => "专业工程",
            Self::WenKai => "霞鹜文楷",
        }
    }

    
    
    pub const fn is_downloadable_scheme(self) -> bool {
        matches!(self, Self::Developer | Self::PlexPro | Self::WenKai)
    }

    
    pub const fn subtitle(self) -> &'static str {
        match self {
            Self::SystemDefault => {
                #[cfg(target_os = "windows")]
                {
                    "跟随 Windows 原生默认"
                }
                #[cfg(target_os = "macos")]
                {
                    "跟随 macOS 原生默认"
                }
                #[cfg(not(any(target_os = "windows", target_os = "macos")))]
                {
                    "跟随系统原生默认"
                }
            }
            Self::CjkModern => {
                #[cfg(target_os = "windows")]
                {
                    "微软雅黑 UI · Cascadia Mono"
                }
                #[cfg(target_os = "macos")]
                {
                    "苹方 · SF Mono"
                }
                #[cfg(not(any(target_os = "windows", target_os = "macos")))]
                {
                    "思源黑体 · Noto Sans Mono"
                }
            }
            Self::CleanSans => {
                #[cfg(target_os = "windows")]
                {
                    "Segoe UI · Consolas"
                }
                #[cfg(target_os = "macos")]
                {
                    "Helvetica Neue · Menlo"
                }
                #[cfg(not(any(target_os = "windows", target_os = "macos")))]
                {
                    "Noto Sans · DejaVu Sans Mono"
                }
            }
            Self::Developer => "Inter · JetBrains Mono",
            Self::PlexPro => "IBM Plex Sans · IBM Plex Mono",
            Self::WenKai => "霞鹜文楷 · JetBrains Mono",
        }
    }

    
    pub const fn ui_font(self) -> Option<&'static str> {
        match self {
            Self::SystemDefault => None,
            Self::CjkModern => {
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
            Self::CleanSans => {
                #[cfg(target_os = "windows")]
                {
                    Some("Segoe UI")
                }
                #[cfg(target_os = "macos")]
                {
                    Some("Helvetica Neue")
                }
                #[cfg(not(any(target_os = "windows", target_os = "macos")))]
                {
                    Some("Noto Sans")
                }
            }
            Self::Developer => Some("Inter"),
            Self::PlexPro => Some("IBM Plex Sans"),
            Self::WenKai => Some("LXGW WenKai"),
        }
    }

    
    pub const fn mono_font(self) -> Option<&'static str> {
        match self {
            Self::SystemDefault => None,
            Self::CjkModern => {
                #[cfg(target_os = "windows")]
                {
                    Some("Cascadia Mono")
                }
                #[cfg(target_os = "macos")]
                {
                    Some("SF Mono")
                }
                #[cfg(not(any(target_os = "windows", target_os = "macos")))]
                {
                    Some("Noto Sans Mono")
                }
            }
            Self::CleanSans => Some(classic_mono_font()),
            Self::Developer | Self::WenKai => Some("JetBrains Mono"),
            Self::PlexPro => Some("IBM Plex Mono"),
        }
    }

    
    pub const fn resolved_ui_font(self) -> &'static str {
        match self.ui_font() {
            Some(f) => f,
            None => default_ui_font(),
        }
    }

    
    pub const fn resolved_mono_font(self) -> &'static str {
        match self.mono_font() {
            Some(f) => f,
            None => default_mono_font(),
        }
    }

    
    pub fn matches(self, ui_font: Option<&str>, mono_font: Option<&str>) -> bool {
        fn norm(opt: Option<&str>) -> Option<&str> {
            opt.map(str::trim).filter(|s| !s.is_empty())
        }
        let cur_ui = norm(ui_font);
        let cur_mono = norm(mono_font);
        let same_family = |cur: Option<&str>, target: Option<&str>, default_fam: &str| {
            cur.unwrap_or(default_fam)
                .eq_ignore_ascii_case(target.unwrap_or(default_fam))
        };
        same_family(cur_ui, self.ui_font(), default_ui_font())
            && same_family(cur_mono, self.mono_font(), default_mono_font())
    }
}


#[cfg(target_os = "windows")]
pub const UI_PRESETS: &[(&str, &str)] = &[
    ("", "系统默认"),
    ("Microsoft YaHei UI", "微软雅黑 UI"),
    ("Segoe UI", "Segoe UI"),
    ("Segoe UI Variable Text", "Segoe UI Variable"),
    ("Inter", "Inter"),
    ("IBM Plex Sans", "IBM Plex Sans"),
    ("LXGW WenKai", "霞鹜文楷"),
    ("Noto Sans SC", "思源黑体"),
    ("HarmonyOS Sans SC", "鸿蒙黑体"),
    ("MiSans", "小米兰亭"),
];


#[cfg(target_os = "macos")]
pub const UI_PRESETS: &[(&str, &str)] = &[
    ("", "系统默认"),
    ("PingFang SC", "苹方"),
    ("SF Pro", "SF Pro"),
    ("Helvetica Neue", "Helvetica Neue"),
    ("Hiragino Sans GB", "冬青黑体"),
    ("Inter", "Inter"),
    ("IBM Plex Sans", "IBM Plex Sans"),
    ("LXGW WenKai", "霞鹜文楷"),
    ("Noto Sans SC", "思源黑体"),
    ("MiSans", "小米兰亭"),
];


#[cfg(not(any(target_os = "windows", target_os = "macos")))]
pub const UI_PRESETS: &[(&str, &str)] = &[
    ("", "系统默认"),
    ("Noto Sans CJK SC", "思源黑体"),
    ("Noto Sans", "Noto Sans"),
    ("Ubuntu", "Ubuntu"),
    ("Inter", "Inter"),
    ("IBM Plex Sans", "IBM Plex Sans"),
    ("LXGW WenKai", "霞鹜文楷"),
    ("HarmonyOS Sans SC", "鸿蒙黑体"),
    ("MiSans", "小米兰亭"),
];


#[cfg(target_os = "windows")]
pub const MONO_PRESETS: &[(&str, &str)] = &[
    ("", "系统默认"),
    ("Cascadia Mono", "Cascadia Mono"),
    ("Cascadia Code", "Cascadia Code"),
    ("Consolas", "Consolas"),
    ("JetBrains Mono", "JetBrains Mono"),
    ("Fira Code", "Fira Code"),
    ("IBM Plex Mono", "IBM Plex Mono"),
    ("Maple Mono", "Maple Mono"),
    ("Sarasa Mono SC", "更纱黑体等宽"),
];


#[cfg(target_os = "macos")]
pub const MONO_PRESETS: &[(&str, &str)] = &[
    ("", "系统默认"),
    ("SF Mono", "SF Mono"),
    ("Menlo", "Menlo"),
    ("JetBrains Mono", "JetBrains Mono"),
    ("Fira Code", "Fira Code"),
    ("IBM Plex Mono", "IBM Plex Mono"),
    ("Maple Mono", "Maple Mono"),
    ("Sarasa Mono SC", "更纱黑体等宽"),
];


#[cfg(not(any(target_os = "windows", target_os = "macos")))]
pub const MONO_PRESETS: &[(&str, &str)] = &[
    ("", "系统默认"),
    ("Noto Sans Mono", "Noto Sans Mono"),
    ("JetBrains Mono", "JetBrains Mono"),
    ("Fira Code", "Fira Code"),
    ("IBM Plex Mono", "IBM Plex Mono"),
    ("Ubuntu Mono", "Ubuntu Mono"),
    ("DejaVu Sans Mono", "DejaVu Sans Mono"),
    ("Maple Mono", "Maple Mono"),
    ("Sarasa Mono SC", "更纱黑体等宽"),
];


pub const fn default_ui_font() -> &'static str {
    #[cfg(target_os = "windows")]
    {
        "Segoe UI"
    }
    #[cfg(target_os = "macos")]
    {
        "SF Pro"
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        "Noto Sans"
    }
}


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


pub const fn classic_mono_font() -> &'static str {
    #[cfg(target_os = "windows")]
    {
        "Consolas"
    }
    #[cfg(target_os = "macos")]
    {
        "Menlo"
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        "DejaVu Sans Mono"
    }
}


pub fn resolve_ui_font(custom: Option<&str>) -> String {
    custom
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(default_ui_font())
        .to_string()
}


pub fn resolve_mono_font(custom: Option<&str>) -> String {
    custom
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(default_mono_font())
        .to_string()
}


pub fn display_ui_font(custom: Option<&str>) -> String {
    match custom.map(str::trim).filter(|s| !s.is_empty()) {
        None => "系统默认".to_string(),
        Some(fam) => UI_PRESETS
            .iter()
            .find(|&&(val, _)| !val.is_empty() && val.eq_ignore_ascii_case(fam))
            .map_or_else(|| fam.to_string(), |&(_, label)| label.to_string()),
    }
}


pub fn display_mono_font(custom: Option<&str>) -> String {
    match custom.map(str::trim).filter(|s| !s.is_empty()) {
        None => "系统默认".to_string(),
        Some(fam) => MONO_PRESETS
            .iter()
            .find(|&&(val, _)| !val.is_empty() && val.eq_ignore_ascii_case(fam))
            .map_or_else(|| fam.to_string(), |&(_, label)| label.to_string()),
    }
}


pub mod size {
    
    pub const TOPBAR_H: f32 = 46.0;
    
    pub const SIDEBAR_W: f32 = 228.0;
    
    pub const SIDEBAR_COLLAPSED_W: f32 = 64.0;
    
    pub const COLLAPSE_BELOW: f32 = 1080.0;
    
    pub const MIN_WINDOW: (f32, f32) = (960.0, 640.0);
    
    pub const DEFAULT_WINDOW: (f32, f32) = (1560.0, 960.0);
    
    pub const MACOS_TRAFFIC_LIGHTS: f32 = 76.0;
    
    pub const COMMAND_BAR_W: (f32, f32) = (320.0, 420.0);
    
    pub const TRACK_RADIUS: f32 = 10.0;
    
    pub const CONTROL_RADIUS: f32 = 7.0;
    
    pub const COMPACT_TRACK_RADIUS: f32 = 8.0;
    
    pub const COMPACT_CONTROL_RADIUS: f32 = 5.0;
    
    pub const TRACK_PADDING: f32 = 3.0;
    
    pub const CARD_RADIUS: f32 = 10.0;
    
    pub const SHEET_RADIUS: f32 = 16.0;
    
    pub const REMOTE_SHEET_W: f32 = 480.0;
    
    pub const WORKSPACE_POPOVER_W: f32 = 280.0;
    
    pub const REMOTE_BANNER_H: f32 = 28.0;
    
    pub const CONTENT_MAX_W: f32 = 1360.0;
    
    pub const CONTENT_PAD: (f32, f32) = (24.0, 32.0);
    
    pub const MASTER_LIST_W: f32 = 280.0;
    
    pub const GRID_GAP: f32 = 16.0;
    
    pub const MIN_CARD_W: f32 = 260.0;
    
    pub const DRAWER_W: f32 = 520.0;
    
    pub const FORM_MAX_W: f32 = 720.0;
}





pub mod type_scale {
    
    pub const H1: (f32, u16, f32) = (20.0, 600, 28.0);
    
    pub const BODY: (f32, u16, f32) = (14.0, 400, 21.0);
    
    pub const GROUP: (f32, u16, f32) = (14.0, 600, 21.0);
    
    pub const SUB: (f32, u16, f32) = (13.0, 400, 19.0);
    
    pub const CAPTION: (f32, u16, f32) = (12.0, 400, 17.0);
    
    pub const CODE: (f32, u16, f32) = (12.0, 400, 18.0);
    
    pub const METRIC: (f32, u16, f32) = (24.0, 600, 30.0);

    
    pub fn scaled(base: (f32, u16, f32), scale: f32) -> (f32, u16, f32) {
        let s = super::clamp_text_scale(scale);
        (
            (base.0 * s * 2.0).round() / 2.0,
            base.1,
            (base.2 * s * 2.0).round() / 2.0,
        )
    }
}


pub const fn grid_columns(window_width: f32) -> usize {
    if window_width >= 1280.0 { 3 } else { 2 }
}


pub const fn sidebar_collapsed(window_width: f32) -> bool {
    window_width < size::COLLAPSE_BELOW
}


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
