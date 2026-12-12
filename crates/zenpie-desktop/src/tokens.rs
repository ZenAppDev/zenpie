//! ZenPie 桌面端设计 Token（单一事实源，与根目录 `DESIGN.md` frontmatter 一一对应）。
//!
//! 视图层不得散落裸 hex/rgb 字面量或零散像素值，所有色值、字号、间距、圆角、高度、投影与动效参数
//! 均从此模块及 `crate::theme` 读取。

use std::time::Duration;

use gpui_kit::base::Easing;
use gpui_kit::{BoxShadow, FontWeight, Hsla, Pixels, Rems, Rgba, px, rems};

/// 应用基准 rem 像素值（与 `gpui-component` 默认 `font_size = 16px` 一致）。
pub const BASE_REM_PX: f32 = 16.0;

/// 界面最小字号底线（`The 11px Floor Rule`）。
pub const FLOOR_FONT_SIZE_PX: f32 = 11.0;

/// 将设计稿像素值换算为相对于 `BASE_REM_PX`（16px）的 `Rems`。
#[inline]
pub const fn px_to_rems(value_px: f32) -> Rems {
    rems(value_px / BASE_REM_PX)
}

/// 将 24-bit sRGB hex 转为 GPUI `Hsla`（仅限本 token 定义文件内部使用）。
#[inline]
fn hex_color(rgb: u32) -> Hsla {
    let r = ((rgb >> 16) & 0xFF) as f32 / 255.0;
    let g = ((rgb >> 8) & 0xFF) as f32 / 255.0;
    let b = (rgb & 0xFF) as f32 / 255.0;
    Hsla::from(Rgba { r, g, b, a: 1.0 })
}

/// 将 sRGB 8-bit 通道与透明度转为 GPUI `Hsla`（仅限本 token 定义文件内部使用）。
#[inline]
fn rgba_color(r: u8, g: u8, b: u8, a: f32) -> Hsla {
    rgba_f32_to_hsla(
        f32::from(r) / 255.0,
        f32::from(g) / 255.0,
        f32::from(b) / 255.0,
        a,
    )
}

/// 将归一化 sRGB RGBA 分量转为 GPUI `Hsla`（供 `OrreryPalette` 等纯数值色板桥接使用）。
#[inline]
pub fn rgba_f32_to_hsla(r: f32, g: f32, b: f32, a: f32) -> Hsla {
    Hsla::from(Rgba { r, g, b, a })
}

/// 在 sRGB 空间对两种颜色做平滑插值，避免灰度/透明色在 HSLA 色相环上产生意外色偏。
///
/// 当 `t <= 0.0` 或 `t >= 1.0` 时直接返回原色，保证端点零浮点漂移。
#[inline]
pub fn smooth_lerp_hsla(from: Hsla, to: Hsla, t: f32) -> Hsla {
    let t = t.clamp(0.0, 1.0);
    if t <= 0.0 {
        return from;
    }
    if t >= 1.0 {
        return to;
    }
    let a = from.to_rgb();
    let b = to.to_rgb();
    rgba_f32_to_hsla(
        a.r + (b.r - a.r) * t,
        a.g + (b.g - a.g) * t,
        a.b + (b.b - a.b) * t,
        a.a + (b.a - a.a) * t,
    )
}

/// 外观主题模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ThemeMode {
    /// 浅色主题。
    #[default]
    Light,
    /// 深色主题。
    Dark,
}

impl ThemeMode {
    /// 是否为深色模式。
    #[inline]
    pub const fn is_dark(self) -> bool {
        matches!(self, Self::Dark)
    }

    /// 切换到另一模式。
    #[inline]
    pub const fn toggled(self) -> Self {
        match self {
            Self::Light => Self::Dark,
            Self::Dark => Self::Light,
        }
    }
}

/// 窗口基础尺寸常量（像素）。
pub mod size {
    /// 最小窗口尺寸。
    pub const MIN_WINDOW: (f32, f32) = (960.0, 640.0);
    /// 历史旧版默认窗口尺寸（用于平滑迁移旧配置）。
    pub const LEGACY_DEFAULT_WINDOW: (f32, f32) = (1240.0, 800.0);
    /// 默认窗口尺寸。
    pub const DEFAULT_WINDOW: (f32, f32) = (1400.0, 880.0);
}

/// ZenPie 语义色板（`DESIGN.md` colors frontmatter 的完整镜像）。
///
/// 浅色与深色两套数值挂载在同一语义字段名下，视图通过 `crate::theme::zp_colors(cx)` 读取。
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct ColorTokens {
    /// 工作台底：页面和列表的默认表面。
    pub bench: Hsla,
    /// 实面：页头、选中行、抽屉、浮层与操作态仪表底板。
    pub slab: Hsla,
    /// 天体仪空间：仅用于 Hero 背景。
    pub cosmos: Hsla,
    /// 悬停半透明叠加层。
    pub hover: Hsla,
    /// 按下半透明叠加层。
    pub pressed: Hsla,
    /// 遮罩层：仅用于确认面板与命令面板。
    pub scrim: Hsla,
    /// 同层内分隔发丝线。
    pub line: Hsla,
    /// 控件描边与抽屉左边缘发丝线。
    pub line_strong: Hsla,
    /// 一级墨色：主文字、主按钮底色、选中态与下划线。
    pub ink: Hsla,
    /// 二级墨色：次要文字与未选中名称。
    pub ink_2: Hsla,
    /// 三级墨色：键名、单位、未使用对象。
    pub ink_3: Hsla,
    /// 四级墨色：占位符与停用图标。
    pub ink_4: Hsla,
    /// 反色文字（用于 `ink` 底上）。
    pub ink_inv: Hsla,
    /// 运行状态色（图形点、指示器、游标尖端）。
    pub live: Hsla,
    /// 运行状态文字色（满足浅/深双主题 WCAG AA >= 4.5:1 对比度）。
    pub live_fg: Hsla,
    /// 运行状态柔和底色。
    pub live_soft: Hsla,
    /// 警示状态色（图形点、指示器、游标尖端）。
    pub warn: Hsla,
    /// 警示状态文字色（满足浅/深双主题 WCAG AA >= 4.5:1 对比度）。
    pub warn_fg: Hsla,
    /// 警示状态柔和底色。
    pub warn_soft: Hsla,
    /// 警示状态描边色。
    pub warn_line: Hsla,
    /// 错误状态色（图形点、指示器、描边）。
    pub err: Hsla,
    /// 错误 / 不可逆操作文字色（满足浅/深双主题 WCAG AA >= 4.5:1 对比度）。
    pub err_fg: Hsla,
    /// 错误状态柔和底色。
    pub err_soft: Hsla,
    /// 错误状态描边色。
    pub err_line: Hsla,
    /// Diff 新增行文字色。
    pub diff_add_fg: Hsla,
    /// Diff 新增行背景色。
    pub diff_add_bg: Hsla,
    /// Diff 删除行文字色。
    pub diff_del_fg: Hsla,
    /// Diff 删除行背景色。
    pub diff_del_bg: Hsla,
}

impl ColorTokens {
    /// 浅色主题完整色板（对应 `DESIGN.md` colors frontmatter）。
    pub fn light() -> Self {
        Self {
            bench: hex_color(0xFAFAFA),
            slab: hex_color(0xFFFFFF),
            cosmos: hex_color(0xF4F4F5),
            hover: rgba_color(0, 0, 0, 0.036),
            pressed: rgba_color(0, 0, 0, 0.068),
            scrim: rgba_color(0, 0, 0, 0.28),
            line: hex_color(0xEAEAEA),
            line_strong: hex_color(0xD4D4D4),
            ink: hex_color(0x171717),
            ink_2: hex_color(0x525252),
            ink_3: hex_color(0x737373),
            ink_4: hex_color(0xA3A3A3),
            ink_inv: hex_color(0xFFFFFF),
            live: hex_color(0x2F9E82),
            live_fg: hex_color(0x1F6F5B),
            live_soft: rgba_color(47, 158, 130, 0.15),
            warn: hex_color(0xC5893B),
            warn_fg: hex_color(0x946017),
            warn_soft: rgba_color(197, 137, 59, 0.10),
            warn_line: rgba_color(197, 137, 59, 0.28),
            err: hex_color(0xCF6666),
            err_fg: hex_color(0x9A3F3F),
            err_soft: rgba_color(207, 102, 102, 0.09),
            err_line: rgba_color(207, 102, 102, 0.28),
            diff_add_fg: hex_color(0x1F6F5B),
            diff_add_bg: rgba_color(47, 158, 130, 0.065),
            diff_del_fg: hex_color(0x9A3F3F),
            diff_del_bg: rgba_color(207, 102, 102, 0.065),
        }
    }

    /// 深色主题完整色板（对应 `DESIGN.md` colors frontmatter）。
    pub fn dark() -> Self {
        Self {
            bench: hex_color(0x0A0A0B),
            slab: hex_color(0x111113),
            cosmos: hex_color(0x040406),
            hover: rgba_color(255, 255, 255, 0.045),
            pressed: rgba_color(255, 255, 255, 0.085),
            scrim: rgba_color(0, 0, 0, 0.45),
            line: hex_color(0x1C1C1F),
            line_strong: hex_color(0x2C2C30),
            ink: hex_color(0xEDEDED),
            ink_2: hex_color(0xA1A1A6),
            ink_3: hex_color(0x7E7E84),
            ink_4: hex_color(0x4A4A4F),
            ink_inv: hex_color(0x0A0A0B),
            live: hex_color(0x4CC3A2),
            live_fg: hex_color(0x4CC3A2),
            live_soft: rgba_color(76, 195, 162, 0.16),
            warn: hex_color(0xDCA65C),
            warn_fg: hex_color(0xDCA65C),
            warn_soft: rgba_color(220, 166, 92, 0.12),
            warn_line: rgba_color(220, 166, 92, 0.28),
            err: hex_color(0xDF7E7E),
            err_fg: hex_color(0xDF7E7E),
            err_soft: rgba_color(223, 126, 126, 0.11),
            err_line: rgba_color(223, 126, 126, 0.28),
            diff_add_fg: hex_color(0x7DD8BE),
            diff_add_bg: rgba_color(76, 195, 162, 0.075),
            diff_del_fg: hex_color(0xE99D9D),
            diff_del_bg: rgba_color(223, 126, 126, 0.075),
        }
    }

    /// 按主题模式返回对应色板。
    #[inline]
    pub fn for_mode(mode: ThemeMode) -> Self {
        match mode {
            ThemeMode::Light => Self::light(),
            ThemeMode::Dark => Self::dark(),
        }
    }

    /// 在给定实面表面上叠合半透明 `hover` 层（保留底面不丢失）。
    #[inline]
    pub fn hover_on(self, surface: Hsla) -> Hsla {
        surface.blend(self.hover)
    }

    /// 在给定实面表面上叠合半透明 `pressed` 层（保留底面不丢失）。
    #[inline]
    pub fn pressed_on(self, surface: Hsla) -> Hsla {
        surface.blend(self.pressed)
    }
}

/// 字体语义角色（映射到随包分发的 Geist / Geist Mono / Geist Pixel Square）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FontRole {
    /// 正文与控件无衬线字体（Geist）。
    Sans,
    /// 等宽字体（Geist Mono）。
    Mono,
    /// 像素主读数字体（Geist Pixel Square，每页限一处）。
    Readout,
}

/// 单个排版角色定义。
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct TypeRole {
    /// 字体家族角色。
    pub font_role: FontRole,
    /// 设计稿字号（px）。
    pub size_px: f32,
    /// 相对字号（以 `BASE_REM_PX = 16px` 折算）。
    pub size: Rems,
    /// 字重。
    pub weight: FontWeight,
    /// 相对行高倍数。
    pub line_height: f32,
    /// 字距（em）。
    pub letter_spacing_em: f32,
}

impl TypeRole {
    /// 构造一个排版角色。
    #[inline]
    pub const fn new(
        font_role: FontRole,
        size_px: f32,
        weight: FontWeight,
        line_height: f32,
        letter_spacing_em: f32,
    ) -> Self {
        Self {
            font_role,
            size_px,
            size: px_to_rems(size_px),
            weight,
            line_height,
            letter_spacing_em,
        }
    }

    /// 以 `Rems` 返回该角色的行高。
    #[inline]
    pub const fn line_height_rems(&self) -> Rems {
        px_to_rems(self.size_px * self.line_height)
    }
}

/// 全部 9 个排版角色（`DESIGN.md` typography frontmatter）。
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct TypographyTokens {
    /// 展开态天体仪 TPS 主读数：Geist Pixel Square 400 / 32px / lh 1.0。
    pub readout_hero: TypeRole,
    /// 页头主读数与操作态天体仪 TPS 读数：Geist Pixel Square 400 / 24px / lh 1.0。
    pub readout: TypeRole,
    /// 抽屉与详情区对象标题：Geist 600 / 18px / lh 1.2 / -0.025em。
    pub title: TypeRole,
    /// 抽屉内分区对象名：Geist 500 / 15px / lh 1.3。
    pub headline: TypeRole,
    /// 列表对象名称、顶部导航、命令面板条目：Geist 500 / 13px / lh 1.45 / -0.01em。
    pub name: TypeRole,
    /// 正文基准字号：Geist 400 / 13px / lh 1.45。
    pub body: TypeRole,
    /// 按钮、分段控件、行内次要信息、提示条：Geist 500 / 12px / lh 1.4。
    pub control: TypeRole,
    /// 键名、单位、行尾操作、计数（最小字号底线）：Geist 400 / 11px / lh 1.4。
    pub label: TypeRole,
    /// 模型 ID、文件路径、端口、密钥尾号：Geist Mono 400 / 12px / lh 1.4。
    pub mono: TypeRole,
}

impl TypographyTokens {
    /// 默认排版刻度（对应 `DESIGN.md` typography frontmatter）。
    pub const fn new() -> Self {
        Self {
            readout_hero: TypeRole::new(FontRole::Readout, 32.0, FontWeight::NORMAL, 1.0, 0.0),
            readout: TypeRole::new(FontRole::Readout, 24.0, FontWeight::NORMAL, 1.0, 0.0),
            title: TypeRole::new(FontRole::Sans, 18.0, FontWeight::SEMIBOLD, 1.2, -0.025),
            headline: TypeRole::new(FontRole::Sans, 15.0, FontWeight::MEDIUM, 1.3, 0.0),
            name: TypeRole::new(FontRole::Sans, 13.0, FontWeight::MEDIUM, 1.45, -0.01),
            body: TypeRole::new(FontRole::Sans, 13.0, FontWeight::NORMAL, 1.45, 0.0),
            control: TypeRole::new(FontRole::Sans, 12.0, FontWeight::MEDIUM, 1.4, 0.0),
            label: TypeRole::new(FontRole::Sans, 11.0, FontWeight::NORMAL, 1.4, 0.0),
            mono: TypeRole::new(FontRole::Mono, 12.0, FontWeight::NORMAL, 1.4, 0.0),
        }
    }
}

impl Default for TypographyTokens {
    fn default() -> Self {
        Self::new()
    }
}

/// 4px 网格上的七档间距刻度（`DESIGN.md` spacing frontmatter，以 `Rems` 表达）。
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct SpacingTokens {
    /// 2px (`0.125rem`)。
    pub xxs: Rems,
    /// 4px (`0.25rem`)。
    pub xs: Rems,
    /// 8px (`0.5rem`)。
    pub sm: Rems,
    /// 12px (`0.75rem`)。
    pub md: Rems,
    /// 16px (`1.0rem`)。
    pub lg: Rems,
    /// 24px (`1.5rem`)：页面统一左右边距。
    pub xl: Rems,
    /// 32px (`2.0rem`)。
    pub xxl: Rems,
}

impl SpacingTokens {
    /// 默认七档间距。
    pub const fn new() -> Self {
        Self {
            xxs: px_to_rems(2.0),
            xs: px_to_rems(4.0),
            sm: px_to_rems(8.0),
            md: px_to_rems(12.0),
            lg: px_to_rems(16.0),
            xl: px_to_rems(24.0),
            xxl: px_to_rems(32.0),
        }
    }
}

impl Default for SpacingTokens {
    fn default() -> Self {
        Self::new()
    }
}

/// 有限圆角档位（`DESIGN.md` rounded frontmatter + Shapes 节）。
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct RadiusTokens {
    /// 0px：点阵点、Agent 像素、工具星点、刻度线。
    pub none: Pixels,
    /// 1px：小计量竖条。
    pub px: Pixels,
    /// 2px：大计量竖条、配额轨道。
    pub xs: Pixels,
    /// 4px：勾选框、Agent 图标格、路径标签。
    pub sm: Pixels,
    /// 6px：按钮、输入框、图标按钮、命令面板条目、提示条。
    pub md: Pixels,
    /// 8px：浮层、命令面板。
    pub lg: Pixels,
    /// 12px：窗口外框。
    pub window: Pixels,
    /// 9999px：状态圆点、导航提示点。
    pub full: Pixels,
}

impl RadiusTokens {
    /// 默认圆角刻度。
    pub const fn new() -> Self {
        Self {
            none: px(0.0),
            px: px(1.0),
            xs: px(2.0),
            sm: px(4.0),
            md: px(6.0),
            lg: px(8.0),
            window: px(12.0),
            full: px(9999.0),
        }
    }
}

impl Default for RadiusTokens {
    fn default() -> Self {
        Self::new()
    }
}

/// 固定高度与几何档位（`DESIGN.md` Layout 与 Components 节）。
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct HeightTokens {
    /// 24px：小按钮、筛选输入框。
    pub small_control: Rems,
    /// 28px：按钮、输入框、图标按钮、提示条。
    pub control: Rems,
    /// 32px：列表分组标题栏、抽屉分区标签、工具条行。
    pub group_header: Rems,
    /// 36px：命令面板条目。
    pub command_item: Rems,
    /// 40px：抽屉内密集行（例如单把 API Key）。
    pub dense_row: Rems,
    /// 44px：顶栏、页面内输入条、命令面板输入框。
    pub topbar: Rems,
    /// 48px：能力勾选框网格单元。
    pub grid_cell: Rems,
    /// 56px：列表对象行、详情区标题栏。
    pub list_row: Rems,
    /// 86px：页头、操作态天体仪 Hero。
    pub page_head: Rems,
    /// 344px：展开态天体仪 Hero。
    pub hero_expanded: Rems,
}

impl HeightTokens {
    /// 默认高度档位（以 `BASE_REM_PX = 16px` 折算为 `Rems`）。
    pub const fn new() -> Self {
        Self {
            small_control: px_to_rems(24.0),
            control: px_to_rems(28.0),
            group_header: px_to_rems(32.0),
            command_item: px_to_rems(36.0),
            dense_row: px_to_rems(40.0),
            topbar: px_to_rems(44.0),
            grid_cell: px_to_rems(48.0),
            list_row: px_to_rems(56.0),
            page_head: px_to_rems(86.0),
            hero_expanded: px_to_rems(344.0),
        }
    }
}

impl Default for HeightTokens {
    fn default() -> Self {
        Self::new()
    }
}

/// 组件固定几何规格（宽度、图标边长、刻度线尺寸）。
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct LayoutTokens {
    /// 工作台左侧 Agent 侧栏宽度：256px。
    pub sidebar_width: Rems,
    /// 右侧详情抽屉宽度：468px。
    pub drawer_width: Rems,
    /// 浮层宽度：280px。
    pub popover_width: Rems,
    /// 命令面板宽度：480px。
    pub command_palette_width: Rems,
    /// 方形勾选框边长：12px。
    pub checkbox_size: Rems,
    /// 能力页 Agent 条图标格边长：22px。
    pub agent_square_size: Rems,
    /// 导航与状态提示圆点直径：5px。
    pub status_dot_size: Pixels,
    /// 导航激活下划线厚度：1.5px。
    pub underline_height: Pixels,
    /// 键盘聚焦内描边宽度：1.5px。
    pub focus_stroke_width: Pixels,
    /// 小号计量竖条尺寸（工作台）：4×12px。
    pub meter_small: (Pixels, Pixels),
    /// 大号计量竖条尺寸（模型页）：8×16px。
    pub meter_large: (Pixels, Pixels),
    /// 计量竖条间距：2px。
    pub meter_gap: Pixels,
    /// 游标刻度尺竖线宽度：1.5px。
    pub vernier_tick_width: Pixels,
    /// 游标刻度尺竖线间距：2.5px。
    pub vernier_tick_gap: Pixels,
    /// 游标刻度尺普通刻度高度：4px。
    pub vernier_minor_height: Pixels,
    /// 游标刻度尺主刻度高度：7px。
    pub vernier_major_height: Pixels,
    /// 游标刻度尺尖端指针高度：8px。
    pub vernier_tip_height: Pixels,
}

impl LayoutTokens {
    /// 默认组件几何规格。
    pub const fn new() -> Self {
        Self {
            sidebar_width: px_to_rems(256.0),
            drawer_width: px_to_rems(468.0),
            popover_width: px_to_rems(280.0),
            command_palette_width: px_to_rems(480.0),
            checkbox_size: px_to_rems(12.0),
            agent_square_size: px_to_rems(22.0),
            status_dot_size: px(5.0),
            underline_height: px(1.5),
            focus_stroke_width: px(1.5),
            meter_small: (px(4.0), px(12.0)),
            meter_large: (px(8.0), px(16.0)),
            meter_gap: px(2.0),
            vernier_tick_width: px(1.5),
            vernier_tick_gap: px(2.5),
            vernier_minor_height: px(4.0),
            vernier_major_height: px(7.0),
            vernier_tip_height: px(8.0),
        }
    }
}

impl Default for LayoutTokens {
    fn default() -> Self {
        Self::new()
    }
}

/// 单层投影规范（记录 CSS 语义值，输出 GPUI `BoxShadow` 时按高斯 σ = blur / 2 换算）。
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct ShadowLayer {
    /// X 偏移（px）。
    pub offset_x: f32,
    /// Y 偏移（px）。
    pub offset_y: f32,
    /// CSS blur-radius（px）；转换为 GPUI 着色器标准差时取一半。
    pub blur_css: f32,
    /// 扩散半径（px）。
    pub spread: f32,
    /// 投影颜色。
    pub color: Hsla,
}

impl ShadowLayer {
    /// 转为 GPUI `BoxShadow`（与 `gpui-component` 一致：blur 减半对齐 CSS 高斯衰减）。
    #[inline]
    pub fn to_box_shadow(self) -> BoxShadow {
        BoxShadow::new(px(self.offset_x), px(self.offset_y), self.color)
            .blur_radius(px(self.blur_css * 0.5))
            .spread_radius(px(self.spread))
    }
}

/// 投影词汇表（`DESIGN.md` Shadow Vocabulary：浮层阴影 + 抽屉阴影，浅/深双套）。
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct ShadowTokens {
    /// 浮层与命令面板主投影。
    pub overlay_drop: ShadowLayer,
    /// 浮层与命令面板自带 1px 描边环。
    pub overlay_ring: ShadowLayer,
    /// 右侧详情抽屉阴影。
    pub drawer: ShadowLayer,
}

impl ShadowTokens {
    /// 浅色主题投影（`DESIGN.md` Shadow Vocabulary 节）。
    pub fn light() -> Self {
        Self {
            overlay_drop: ShadowLayer {
                offset_x: 0.0,
                offset_y: 18.0,
                blur_css: 46.0,
                spread: -10.0,
                color: rgba_color(0, 0, 0, 0.14),
            },
            overlay_ring: ShadowLayer {
                offset_x: 0.0,
                offset_y: 0.0,
                blur_css: 0.0,
                spread: 1.0,
                color: rgba_color(0, 0, 0, 0.08),
            },
            drawer: ShadowLayer {
                offset_x: -20.0,
                offset_y: 0.0,
                blur_css: 48.0,
                spread: -12.0,
                color: rgba_color(0, 0, 0, 0.10),
            },
        }
    }

    /// 深色主题投影（`DESIGN.md` Shadow Vocabulary 节）。
    pub fn dark() -> Self {
        Self {
            overlay_drop: ShadowLayer {
                offset_x: 0.0,
                offset_y: 24.0,
                blur_css: 60.0,
                spread: -10.0,
                color: rgba_color(0, 0, 0, 0.80),
            },
            overlay_ring: ShadowLayer {
                offset_x: 0.0,
                offset_y: 0.0,
                blur_css: 0.0,
                spread: 1.0,
                color: rgba_color(255, 255, 255, 0.11),
            },
            drawer: ShadowLayer {
                offset_x: -24.0,
                offset_y: 0.0,
                blur_css: 60.0,
                spread: -12.0,
                color: rgba_color(0, 0, 0, 0.68),
            },
        }
    }

    /// 按主题模式返回对应投影。
    #[inline]
    pub fn for_mode(mode: ThemeMode) -> Self {
        match mode {
            ThemeMode::Light => Self::light(),
            ThemeMode::Dark => Self::dark(),
        }
    }

    /// 返回可直接传给 `.shadow(...)` 的浮层投影列表（含 1px 外环）。
    pub fn overlay_shadows(&self) -> Vec<BoxShadow> {
        vec![
            self.overlay_ring.to_box_shadow(),
            self.overlay_drop.to_box_shadow(),
        ]
    }

    /// 返回可直接传给 `.shadow(...)` 的抽屉投影列表。
    pub fn drawer_shadows(&self) -> Vec<BoxShadow> {
        vec![self.drawer.to_box_shadow()]
    }
}

/// 运动语法参数（`DESIGN.md` 运动语法节）。
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct MotionTokens {
    /// 全局入场与反馈曲线：`cubic-bezier(0.23, 1, 0.32, 1)`。
    pub ease_out: [f32; 4],
    /// 抽屉与 Hero 姿态切换曲线：`cubic-bezier(0.32, 0.72, 0, 1)`。
    pub ease_drawer: [f32; 4],
    /// 高频键盘操作与命令面板开关：0ms。
    pub instant: Duration,
    /// 按下反馈时长：120ms。
    pub press: Duration,
    /// 悬停与颜色/透明度过渡：120ms（规范 110–140ms）。
    pub hover: Duration,
    /// 浮层进入：160ms。
    pub popover_enter: Duration,
    /// 浮层退出：110ms。
    pub popover_exit: Duration,
    /// 导航下划线滑动：200ms。
    pub nav_underline: Duration,
    /// 普通界面过渡上限：280ms。
    pub transition_max: Duration,
    /// 详情抽屉入场：240ms。
    pub drawer_enter: Duration,
    /// 详情抽屉退场：180ms。
    pub drawer_exit: Duration,
    /// 抽屉打开状态下原地切换内容：160ms。
    pub drawer_switch: Duration,
    /// 提示条入场：220ms。
    pub toast_enter: Duration,
    /// 提示条与悬浮暂存台退场：140ms。
    pub toast_exit: Duration,
    /// 勾选框对勾进出微弹：140ms。
    pub checkbox_check: Duration,
    /// 游标刻度尺停稳时长：550ms。
    pub vernier_settle: Duration,
    /// 真实事件亮起后褪回中性色时长：1400ms。
    pub event_flash: Duration,
    /// 按钮按下缩放比例：0.97。
    pub press_scale: f32,
    /// 勾选框按下缩放比例：0.84。
    pub checkbox_press_scale: f32,
    /// 预留浮层初始缩放标量：0.96（`DESIGN.md` 标量基准；GPUI 当前以方向性位移与透明度领先动效呈现）。
    pub popover_start_scale: f32,
    /// 游标刻度尺二阶阻尼振子自然角频率 ω（rad/s）。
    pub vernier_omega: f32,
    /// 游标刻度尺二阶阻尼振子阻尼比 ζ。
    pub vernier_zeta: f32,
}

impl MotionTokens {
    /// 默认运动参数。
    pub const fn new() -> Self {
        Self {
            ease_out: [0.23, 1.0, 0.32, 1.0],
            ease_drawer: [0.32, 0.72, 0.0, 1.0],
            instant: Duration::ZERO,
            press: Duration::from_millis(120),
            hover: Duration::from_millis(120),
            popover_enter: Duration::from_millis(160),
            popover_exit: Duration::from_millis(110),
            nav_underline: Duration::from_millis(200),
            transition_max: Duration::from_millis(280),
            drawer_enter: Duration::from_millis(240),
            drawer_exit: Duration::from_millis(180),
            drawer_switch: Duration::from_millis(160),
            toast_enter: Duration::from_millis(220),
            toast_exit: Duration::from_millis(140),
            checkbox_check: Duration::from_millis(140),
            vernier_settle: Duration::from_millis(550),
            event_flash: Duration::from_millis(1400),
            press_scale: 0.97,
            checkbox_press_scale: 0.84,
            popover_start_scale: 0.96,
            vernier_omega: 12.0,
            vernier_zeta: 0.6,
        }
    }

    /// 构造 GPUI `Easing` 版 `ease-out`。
    pub fn gpui_ease_out(&self) -> Easing {
        let [x1, y1, x2, y2] = self.ease_out;
        Easing::cubic_bezier(x1, y1, x2, y2).expect("DESIGN.md ease-out 贝塞尔控制点有效")
    }

    /// 构造 GPUI `Easing` 版 `ease-drawer`。
    pub fn gpui_ease_drawer(&self) -> Easing {
        let [x1, y1, x2, y2] = self.ease_drawer;
        Easing::cubic_bezier(x1, y1, x2, y2).expect("DESIGN.md ease-drawer 贝塞尔控制点有效")
    }
}

impl Default for MotionTokens {
    fn default() -> Self {
        Self::new()
    }
}

/// ZenPie 完整设计 Token 聚合（挂接为应用全局快照）。
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct DesignTokens {
    /// 当前主题模式。
    pub mode: ThemeMode,
    /// 语义色板。
    pub colors: ColorTokens,
    /// 排版刻度。
    pub typography: TypographyTokens,
    /// 间距刻度。
    pub spacing: SpacingTokens,
    /// 圆角刻度。
    pub radius: RadiusTokens,
    /// 高度档位。
    pub height: HeightTokens,
    /// 组件固定几何。
    pub layout: LayoutTokens,
    /// 投影词汇。
    pub shadow: ShadowTokens,
    /// 运动语法。
    pub motion: MotionTokens,
}

impl DesignTokens {
    /// 按主题模式生成完整 Token 快照。
    pub fn for_mode(mode: ThemeMode) -> Self {
        Self {
            mode,
            colors: ColorTokens::for_mode(mode),
            typography: TypographyTokens::new(),
            spacing: SpacingTokens::new(),
            radius: RadiusTokens::new(),
            height: HeightTokens::new(),
            layout: LayoutTokens::new(),
            shadow: ShadowTokens::for_mode(mode),
            motion: MotionTokens::new(),
        }
    }
}

#[cfg(test)]
mod tests;
