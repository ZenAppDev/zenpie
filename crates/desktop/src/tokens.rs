//! 视觉 Token（[`docs/architecture/02-layout.md`](../../../docs/architecture/02-layout.md) §1–§3）。
//!
//! 只有数据，不依赖 gpui：渲染层与无头布局测试读同一份常量，规范改一处即可。

/// 一套主题色板（02-layout.md §1.1）。颜色为 `0xRRGGBB`。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Palette {
    /// 主工作区画布底色。
    pub canvas: u32,
    /// 左侧主导航与次级列表底色。
    pub sidebar: u32,
    /// 详情区、浮层抽屉、下拉菜单、命令面板。
    pub elevated: u32,
    /// 列表行悬停与分段控件轨道。
    pub hover: u32,
    /// 全部 1px 分割线。
    pub hairline: u32,
    /// 标题、主正文、输入值。
    pub text_primary: u32,
    /// 辅助说明、表头、次级元数据。
    pub text_secondary: u32,
    /// 唯一强调色（钴蓝）。
    pub accent: u32,
    /// 真实状态：正常。
    pub ok: u32,
    /// 真实状态：警告。
    pub warn: u32,
    /// 真实状态：错误。
    pub error: u32,
}

/// 浅色主题（默认 · Alabaster）。
pub const LIGHT: Palette = Palette {
    canvas: 0xF8F9FB,
    sidebar: 0xF1F3F6,
    elevated: 0xFFFFFF,
    hover: 0xE7EBF1,
    hairline: 0xE1E5EC,
    text_primary: 0x0F172A,
    text_secondary: 0x525E71,
    accent: 0x2563EB,
    ok: 0x16A34A,
    warn: 0xD97706,
    error: 0xDC2626,
};

/// 深色主题（Graphite）。
pub const DARK: Palette = Palette {
    canvas: 0x0D1015,
    sidebar: 0x12161E,
    elevated: 0x181D27,
    hover: 0x222938,
    hairline: 0x283042,
    text_primary: 0xF3F6FA,
    text_secondary: 0x9AA6BA,
    accent: 0x3B82F6,
    ok: 0x22C55E,
    warn: 0xF59E0B,
    error: 0xEF4444,
};

impl Palette {
    /// 当前色板是否为深色主题。
    pub const fn is_dark(&self) -> bool {
        self.canvas == DARK.canvas
    }

    /// 强调色文字（深色下提亮为高对比天钴蓝，避免蓝字在深底发暗）。
    pub const fn accent_text(&self) -> u32 {
        if self.is_dark() {
            0x60A5FA
        } else {
            self.accent
        }
    }

    /// 主强调按钮悬停态底色。
    pub const fn accent_hover(&self) -> u32 {
        if self.is_dark() { 0x2563EB } else { 0x1D4ED8 }
    }

    /// 主强调按钮按下态底色。
    pub const fn accent_active(&self) -> u32 {
        if self.is_dark() { 0x1D4ED8 } else { 0x1E40AF }
    }

    /// 次级微抬升面（表头、代码片、徽标底色）。
    pub const fn surface_subtle(&self) -> u32 {
        if self.is_dark() { 0x141923 } else { 0xF3F5F8 }
    }

    /// 分段控件轨道底色。
    pub const fn segment_track(&self) -> u32 {
        if self.is_dark() { 0x141923 } else { 0xE8ECF2 }
    }

    /// 分段控件选中滑块底色。
    pub const fn segment_active(&self) -> u32 {
        if self.is_dark() { 0x263042 } else { 0xFFFFFF }
    }

    /// 强化描边（输入框、轮廓按钮、选中卡片）。
    pub const fn border_strong(&self) -> u32 {
        if self.is_dark() { 0x354055 } else { 0xCBD3DF }
    }

    /// 三级弱化文字（时间戳、快捷键提示、占位符）。
    pub const fn text_tertiary(&self) -> u32 {
        if self.is_dark() { 0x738096 } else { 0x64748B }
    }
}

/// 主题。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ThemeMode {
    /// 浅色（默认）。
    #[default]
    Light,
    /// 深色。
    Dark,
}

impl ThemeMode {
    /// 对应色板。
    pub const fn palette(self) -> &'static Palette {
        match self {
            ThemeMode::Light => &LIGHT,
            ThemeMode::Dark => &DARK,
        }
    }
}

/// 尺寸（像素，02-layout.md §2–§3）。
pub mod size {
    /// 顶部栏高度。
    pub const TOPBAR_H: f32 = 44.0;
    /// 左侧导航宽度。
    pub const SIDEBAR_W: f32 = 220.0;
    /// 折叠后的图标栏宽度。
    pub const SIDEBAR_COLLAPSED_W: f32 = 56.0;
    /// 窗口宽度低于此值时导航折叠。
    pub const COLLAPSE_BELOW: f32 = 1080.0;
    /// 最小窗口。
    pub const MIN_WINDOW: (f32, f32) = (960.0, 640.0);
    /// 历史旧版默认窗口尺寸（用于识别未手动调整过的旧配置并无感升级）。
    pub const LEGACY_DEFAULT_WINDOW: (f32, f32) = (1240.0, 800.0);
    /// 默认窗口（越过 1280px 三列网格断点并兼顾高分屏与 1080p 缩放屏）。
    pub const DEFAULT_WINDOW: (f32, f32) = (1400.0, 880.0);
    /// macOS 红绿灯避让宽度。
    pub const MACOS_TRAFFIC_LIGHTS: f32 = 76.0;
    /// 命令面板条宽度（最小、最大）。
    pub const COMMAND_BAR_W: (f32, f32) = (320.0, 420.0);
    /// 主内容区内边距（纵、横）。
    pub const CONTENT_PAD: (f32, f32) = (24.0, 32.0);
    /// 异常横幅高度。
    pub const BANNER_H: f32 = 36.0;
    /// MasterDetail 左列表宽度。
    pub const MASTER_LIST_W: f32 = 280.0;
    /// MasterDetail 列表行高。
    pub const MASTER_ROW_H: f32 = 56.0;
    /// 选中项左侧竖条宽度。
    pub const SELECTED_BAR_W: f32 = 2.0;
    /// GridCards 列间距。
    pub const GRID_GAP: f32 = 16.0;
    /// GridCards 单张卡片的最小宽度：低于它就减列（抽屉打开时主区变窄）。
    pub const MIN_CARD_W: f32 = 260.0;
    /// GridCards 卡片圆角。
    pub const CARD_RADIUS: f32 = 8.0;
    /// 右侧抽屉宽度。
    pub const DRAWER_W: f32 = 520.0;
    /// FormSettings 最大宽度。
    pub const FORM_MAX_W: f32 = 720.0;
    /// FormSettings 左标签宽度。
    pub const FORM_LABEL_W: f32 = 200.0;
    /// 吸底操作条高度。
    pub const STICKY_BAR_H: f32 = 52.0;
    /// Dashboard 表格行高。
    pub const TABLE_ROW_H: f32 = 40.0;
    /// 分组之间的纵向留白。
    pub const SECTION_GAP: f32 = 24.0;
}

/// 字号阶梯：`(字号, 字重, 行高)`（02-layout.md §1.2）。
pub mod type_scale {
    /// 页面主标题。
    pub const H1: (f32, u16, f32) = (20.0, 600, 28.0);
    /// 正文与控件。
    pub const BODY: (f32, u16, f32) = (14.0, 400, 21.0);
    /// 分组标题。
    pub const GROUP: (f32, u16, f32) = (14.0, 600, 21.0);
    /// 辅助与表头。
    pub const SUB: (f32, u16, f32) = (13.0, 400, 18.0);
    /// 代码与 Diff（等宽）。
    pub const CODE: (f32, u16, f32) = (12.0, 400, 18.0);
    /// 指标大号数值。
    pub const METRIC: (f32, u16, f32) = (24.0, 600, 30.0);
}

/// GridCards 列数：`960–1279px` 两列，`>= 1280px` 三列（按窗口宽度判定）。
pub const fn grid_columns(window_width: f32) -> usize {
    if window_width >= 1280.0 { 3 } else { 2 }
}

/// 窗口宽度下导航是否折叠为图标栏。
pub const fn sidebar_collapsed(window_width: f32) -> bool {
    window_width < size::COLLAPSE_BELOW
}

/// 相对亮度对比度（WCAG），用于守住 §1.1 的对比度承诺。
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
