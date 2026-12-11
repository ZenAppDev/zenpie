//! ZenPie 主题桥接层与内嵌字体注册。
//!
//! 职责：
//! 1. 将随包分发的官方 OFL 字体（Geist / Geist Mono / Geist Pixel Square）注册到 GPUI 文本系统，
//!    并在运行期探测实际识别出的字体家族名。
//! 2. 通过 `gpui_kit::component::Theme::change` + `Theme::update` 将 `DESIGN.md` Token 完整映射到
//!    GPUI Component 与 Base 主题。
//! 3. 向所有视图提供 `zp_colors(cx)` / `zp_tokens(cx)` / `ZpThemeExt`，杜绝视图层裸写 hex/rgb。

use std::borrow::Cow;
use std::sync::{Arc, LazyLock};

use gpui_kit::component::{ActiveTheme as _, Theme as GpuiTheme, ThemeMode as GpuiThemeMode};
use gpui_kit::{App, FontFeatures, Global, SharedString, Styled, px};

use crate::tokens::{BASE_REM_PX, ColorTokens, DesignTokens, FontRole, ThemeMode, TypeRole};

/// Geist Regular（OFL 1.1）。
const GEIST_REGULAR_TTF: &[u8] = include_bytes!("../assets/fonts/Geist-Regular.ttf");
/// Geist Medium（OFL 1.1）。
const GEIST_MEDIUM_TTF: &[u8] = include_bytes!("../assets/fonts/Geist-Medium.ttf");
/// Geist SemiBold（OFL 1.1）。
const GEIST_SEMIBOLD_TTF: &[u8] = include_bytes!("../assets/fonts/Geist-SemiBold.ttf");
/// Geist Mono Regular（OFL 1.1）。
const GEIST_MONO_REGULAR_TTF: &[u8] = include_bytes!("../assets/fonts/GeistMono-Regular.ttf");
/// Geist Pixel Square（OFL 1.1）。
const GEIST_PIXEL_SQUARE_TTF: &[u8] = include_bytes!("../assets/fonts/GeistPixel-Square.ttf");

/// 随包分发的 SIL OFL 1.1 许可全文。
pub const BUNDLED_FONT_LICENSE: &str = include_str!("../assets/fonts/OFL.txt");

/// 已向 GPUI 注册并校验后的字体家族名。
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct FontFamilies {
    /// 正文与控件无衬线字体（默认 `"Geist"`）。
    pub sans: SharedString,
    /// 等宽技术标识字体（默认 `"Geist Mono"`）。
    pub mono: SharedString,
    /// 像素主读数字体（优先 `"Geist Pixel Square"`，若平台按 Typographic Family 索引则回退 `"Geist Pixel"`）。
    pub readout: SharedString,
}

impl Default for FontFamilies {
    fn default() -> Self {
        Self {
            sans: SharedString::from("Geist"),
            mono: SharedString::from("Geist Mono"),
            readout: SharedString::from("Geist Pixel Square"),
        }
    }
}

impl FontFamilies {
    /// 按排版角色返回对应字体家族名。
    #[inline]
    pub fn for_role(&self, role: FontRole) -> SharedString {
        match role {
            FontRole::Sans => self.sans.clone(),
            FontRole::Mono => self.mono.clone(),
            FontRole::Readout => self.readout.clone(),
        }
    }
}

impl Global for FontFamilies {}

/// ZenPie 全局设计 Token 状态（由 `apply_theme` 统一更新）。
#[derive(Debug, Clone, Copy)]
struct ZpThemeState(DesignTokens);

impl Global for ZpThemeState {}

/// 返回需要加载到 GPUI 文本系统的全部内嵌字体切片。
pub fn bundled_fonts() -> Vec<Cow<'static, [u8]>> {
    vec![
        Cow::Borrowed(GEIST_REGULAR_TTF),
        Cow::Borrowed(GEIST_MEDIUM_TTF),
        Cow::Borrowed(GEIST_SEMIBOLD_TTF),
        Cow::Borrowed(GEIST_MONO_REGULAR_TTF),
        Cow::Borrowed(GEIST_PIXEL_SQUARE_TTF),
    ]
}

/// 根据 GPUI 报告的已安装/内存字体名列表，按优先级解析三组字体家族名。
pub fn resolve_font_families(available: &[String]) -> FontFamilies {
    let pick = |candidates: &[&str], fallback: &str| -> SharedString {
        for &candidate in candidates {
            if available.iter().any(|name| name == candidate) {
                return SharedString::from(candidate.to_owned());
            }
        }
        SharedString::from(fallback.to_owned())
    };

    let sans = pick(&["Geist"], ".SystemUIFont");
    let mono = pick(
        &["Geist Mono"],
        if cfg!(target_os = "macos") {
            "Menlo"
        } else if cfg!(target_os = "windows") {
            "Consolas"
        } else {
            "DejaVu Sans Mono"
        },
    );
    let readout = pick(&["Geist Pixel Square", "Geist Pixel"], mono.as_ref());

    FontFamilies {
        sans,
        mono,
        readout,
    }
}

/// 注册全部内嵌 Geist 字体到 GPUI，并探测平台实际识别的家族名后写入全局 `FontFamilies`。
pub fn register_fonts(cx: &mut App) -> FontFamilies {
    if let Err(err) = cx.text_system().add_fonts(bundled_fonts()) {
        tracing::warn!(error = %err, "注册内嵌 Geist 字体失败，将回退系统字体");
    }
    let available = cx.text_system().all_font_names();
    let geist_loaded: Vec<&str> = available
        .iter()
        .filter(|name| name.contains("Geist"))
        .map(String::as_str)
        .collect();
    let families = resolve_font_families(&available);
    tracing::debug!(
        geist_loaded = ?geist_loaded,
        sans = %families.sans,
        mono = %families.mono,
        readout = %families.readout,
        "已解析 ZenPie 字体家族名"
    );
    cx.set_global(families.clone());
    families
}

/// 将指定 `ThemeMode` 的完整 `DESIGN.md` Token 同步到 ZenPie 全局与 GPUI Component `Theme`。
///
/// 若当前开发会话已激活 `token_hot_reload` 覆盖，会自动叠加最新覆盖值，确保切换浅/深主题后不丢失热刷样式。
pub fn apply_theme(mode: ThemeMode, cx: &mut App) {
    let base = DesignTokens::for_mode(mode);
    let tokens = cx
        .try_global::<crate::token_hot_reload::ActiveTokenOverride>()
        .and_then(|ov| ov.0.as_ref())
        .and_then(|ov| crate::token_hot_reload::apply_overrides_to_tokens(base, ov).ok())
        .unwrap_or(base);
    apply_design_tokens(tokens, cx);
}

/// 将任意已计算好的 [`DesignTokens`] 快照同步到 ZenPie 全局与 GPUI Component `Theme`。
///
/// 注意：先通过 `Theme::change` 切换亮/暗模式基础配置，再通过 `Theme::update` 覆盖色板、字体、
/// 圆角与动效，避免 `Theme::edit` 在同一次闭包中因 mode 变更而重载内置默认主题。
pub fn apply_design_tokens(tokens: DesignTokens, cx: &mut App) {
    let families = cx.try_global::<FontFamilies>().cloned().unwrap_or_default();
    cx.set_global(ZpThemeState(tokens));

    let gpui_mode = match tokens.mode {
        ThemeMode::Light => GpuiThemeMode::Light,
        ThemeMode::Dark => GpuiThemeMode::Dark,
    };
    GpuiTheme::change(gpui_mode, None, cx);

    let c = tokens.colors;
    let m = tokens.motion;
    GpuiTheme::update(cx, |theme| {
        theme.colors.background = c.bench;
        theme.colors.foreground = c.ink;

        theme.colors.popover = c.slab;
        theme.colors.popover_foreground = c.ink;

        theme.colors.primary = c.ink;
        theme.colors.primary_foreground = c.ink_inv;
        theme.colors.primary_hover = c.ink.opacity(0.88);
        theme.colors.primary_active = c.ink.opacity(0.80);

        theme.colors.secondary = c.slab;
        theme.colors.secondary_foreground = c.ink;
        theme.colors.secondary_hover = c.hover;
        theme.colors.secondary_active = c.pressed;

        theme.colors.accent = c.hover;
        theme.colors.accent_foreground = c.ink;

        theme.colors.muted = c.cosmos;
        // gpui-component Input 占位符读取 muted_foreground，采用 ink-3 满足浅/深双主题 WCAG AA 对比度
        theme.colors.muted_foreground = c.ink_3;

        theme.colors.border = c.line;
        theme.colors.input = c.line;
        theme.colors.ring = c.ink;
        theme.colors.caret = c.ink;
        theme.colors.selection = c.pressed;
        theme.colors.drag_border = c.line_strong;

        theme.colors.button = c.slab;
        theme.colors.button_foreground = c.ink;
        theme.colors.button_hover = c.hover;
        theme.colors.button_active = c.pressed;

        theme.colors.button_primary = c.ink;
        theme.colors.button_primary_foreground = c.ink_inv;
        theme.colors.button_primary_hover = c.ink.opacity(0.88);
        theme.colors.button_primary_active = c.ink.opacity(0.80);

        theme.colors.button_danger = c.err_soft;
        theme.colors.button_danger_foreground = c.err_fg;
        theme.colors.button_danger_hover = c.err_soft;
        theme.colors.button_danger_active = c.err_line;

        theme.colors.danger = c.err_fg;
        theme.colors.danger_foreground = c.ink_inv;
        theme.colors.danger_hover = c.err_fg.opacity(0.88);
        theme.colors.danger_active = c.err_fg.opacity(0.80);

        theme.colors.warning = c.warn_fg;
        theme.colors.warning_foreground = c.ink_inv;
        theme.colors.warning_hover = c.warn_fg.opacity(0.88);
        theme.colors.warning_active = c.warn_fg.opacity(0.80);

        theme.colors.success = c.live_fg;
        theme.colors.success_foreground = c.ink_inv;
        theme.colors.success_hover = c.live_fg.opacity(0.88);
        theme.colors.success_active = c.live_fg.opacity(0.80);

        theme.colors.title_bar = c.bench;
        theme.colors.title_bar_border = c.line;

        theme.colors.sidebar = c.bench;
        theme.colors.sidebar_foreground = c.ink_2;
        theme.colors.sidebar_border = c.line;
        theme.colors.sidebar_accent = c.slab;
        theme.colors.sidebar_accent_foreground = c.ink;
        theme.colors.sidebar_primary = c.ink;
        theme.colors.sidebar_primary_foreground = c.ink_inv;

        theme.colors.list = c.bench;
        theme.colors.list_even = c.bench;
        theme.colors.list_head = c.slab;
        theme.colors.list_hover = c.hover;
        theme.colors.list_active = c.slab;
        theme.colors.list_active_border = c.line;
        theme.colors.list_highlight_foreground = c.ink;

        theme.colors.tab_bar = c.bench;
        theme.colors.tab = c.bench;
        theme.colors.tab_foreground = c.ink_3;
        theme.colors.tab_active = c.slab;
        theme.colors.tab_active_foreground = c.ink;

        theme.colors.overlay = c.scrim;
        theme.colors.scrollbar = c.bench.opacity(0.0);
        theme.colors.scrollbar_thumb = c.line_strong;
        theme.colors.scrollbar_thumb_hover = c.ink_3;

        theme.font_family = families.sans;
        theme.mono_font_family = families.mono;
        theme.font_size = px(BASE_REM_PX);
        theme.mono_font_size = px(tokens.typography.mono.size_px);

        theme.radius = tokens.radius.md;
        theme.radius_lg = tokens.radius.lg;
        theme.window_radius = tokens.radius.window;
        // The Hairline Within, Shadow Above Rule：普通控件与列表不加投影，仅浮层与抽屉显式挂接投影
        theme.shadow = false;
        // 键盘焦态由控件内侧 1.5px ink 描边承担，不画外溢光晕环
        theme.focus_ring = false;

        theme.motion.duration_instant = m.instant;
        theme.motion.duration_fast = m.press;
        theme.motion.duration_normal = m.drawer_exit;
        theme.motion.duration_slow = m.transition_max;
        theme.motion.easing_enter = m.gpui_ease_out();
        // DESIGN.md 禁止 ease-in，退场同样使用 ease-out 且时长更短
        theme.motion.easing_exit = m.gpui_ease_out();
        theme.motion.easing_move = m.gpui_ease_drawer();
    });
}

/// 读取当前完整的 `DesignTokens`（未显式初始化时按 `cx.theme().is_dark()` 派生）。
#[inline]
pub fn zp_tokens(cx: &App) -> DesignTokens {
    if let Some(state) = cx.try_global::<ZpThemeState>() {
        state.0
    } else if cx.try_global::<GpuiTheme>().is_some_and(|t| t.is_dark()) {
        DesignTokens::for_mode(ThemeMode::Dark)
    } else {
        DesignTokens::for_mode(ThemeMode::Light)
    }
}

/// 读取当前主题语义色板（视图层统一入口，杜绝裸 hex/rgb）。
#[inline]
pub fn zp_colors(cx: &App) -> ColorTokens {
    zp_tokens(cx).colors
}

/// 读取当前注册解析后的字体家族名。
#[inline]
pub fn zp_fonts(cx: &App) -> FontFamilies {
    cx.try_global::<FontFamilies>().cloned().unwrap_or_default()
}

/// 读取当前主题模式。
#[inline]
pub fn zp_mode(cx: &App) -> ThemeMode {
    if let Some(state) = cx.try_global::<ZpThemeState>() {
        state.0.mode
    } else if cx.try_global::<GpuiTheme>().is_some_and(|t| t.is_dark()) {
        ThemeMode::Dark
    } else {
        ThemeMode::Light
    }
}

/// 在 `App` 上提供语义化的 ZenPie 主题访问扩展。
pub trait ZpThemeExt {
    /// 读取完整 `DesignTokens`。
    fn zp_tokens(&self) -> DesignTokens;
    /// 读取当前语义色板。
    fn zp_colors(&self) -> ColorTokens;
    /// 读取已解析的字体家族名。
    fn zp_fonts(&self) -> FontFamilies;
    /// 读取当前亮/暗主题模式。
    fn zp_mode(&self) -> ThemeMode;
    /// 读取当前 `gpui-component` 主题（保留互操作入口）。
    fn zp_gpui_theme(&self) -> &GpuiTheme;
}

impl ZpThemeExt for App {
    #[inline]
    fn zp_tokens(&self) -> DesignTokens {
        zp_tokens(self)
    }

    #[inline]
    fn zp_colors(&self) -> ColorTokens {
        zp_colors(self)
    }

    #[inline]
    fn zp_fonts(&self) -> FontFamilies {
        zp_fonts(self)
    }

    #[inline]
    fn zp_mode(&self) -> ThemeMode {
        zp_mode(self)
    }

    #[inline]
    fn zp_gpui_theme(&self) -> &GpuiTheme {
        self.theme()
    }
}

/// 返回启用 OpenType 等宽数字（`tnum`）的共享 [`FontFeatures`]。
///
/// 供读数、延迟、请求数与配额百分比等数字列使用，避免数值跳动引发水平抖动。
#[inline]
pub fn tabular_nums_features() -> FontFeatures {
    static TNUM: LazyLock<Arc<Vec<(String, u32)>>> =
        LazyLock::new(|| Arc::new(vec![("tnum".to_owned(), 1)]));
    FontFeatures(Arc::clone(&TNUM))
}

/// 将 `TypeRole` 与 OpenType 数字对齐特征一键应用到任意 GPUI `Styled` 元素。
///
/// 说明：`TypeRole::letter_spacing_em` 与 `DESIGN.md` 保持一一对应，当前锁定的 `gpui-pre 0.3.16`
/// `TextStyle` 尚未提供 `letter_spacing` 字段；待上游 GPUI 开放该能力后在此统一接入。
pub trait ZpTextStyled: Styled + Sized {
    /// 应用指定排版角色与已解析的字体家族（字体、字号、字重与行高）。
    fn zp_text(self, role: TypeRole, fonts: &FontFamilies) -> Self {
        self.font_family(fonts.for_role(role.font_role))
            .text_size(role.size)
            .font_weight(role.weight)
            .line_height(role.line_height_rems())
    }

    /// 启用 OpenType 等宽数字（`tnum`），适用于延迟、配额、计数与时间戳等数值展示。
    fn zp_tabular_nums(self) -> Self {
        self.font_features(tabular_nums_features())
    }
}

impl<T: Styled + Sized> ZpTextStyled for T {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_fonts_and_ofl_license_are_non_empty_ttf_files() {
        let fonts = bundled_fonts();
        assert_eq!(fonts.len(), 5);
        for bytes in &fonts {
            assert!(
                bytes.len() > 10_000,
                "字体文件异常偏小：{} bytes",
                bytes.len()
            );
            // TrueType sfnt 头签名 0x00010000
            assert_eq!(
                &bytes[..4],
                &[0x00, 0x01, 0x00, 0x00],
                "应为标准 TrueType TTF"
            );
        }
        assert!(BUNDLED_FONT_LICENSE.contains("SIL OPEN FONT LICENSE Version 1.1"));
    }

    #[test]
    fn resolve_font_families_handles_square_and_typographic_family_names() {
        let exact = vec![
            "Geist".to_string(),
            "Geist Mono".to_string(),
            "Geist Pixel Square".to_string(),
        ];
        let resolved = resolve_font_families(&exact);
        assert_eq!(resolved.sans.as_ref(), "Geist");
        assert_eq!(resolved.mono.as_ref(), "Geist Mono");
        assert_eq!(resolved.readout.as_ref(), "Geist Pixel Square");

        let typographic = vec![
            "Geist".to_string(),
            "Geist Mono".to_string(),
            "Geist Pixel".to_string(),
        ];
        let resolved_typo = resolve_font_families(&typographic);
        assert_eq!(resolved_typo.readout.as_ref(), "Geist Pixel");

        let empty: Vec<String> = Vec::new();
        let fallback = resolve_font_families(&empty);
        assert_eq!(fallback.sans.as_ref(), ".SystemUIFont");
        assert_eq!(fallback.readout, fallback.mono);
    }

    #[gpui_kit::test]
    fn apply_theme_bridges_light_and_dark_tokens_into_gpui_theme(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            apply_theme(ThemeMode::Light, cx);
            let light = ColorTokens::light();
            assert_eq!(cx.zp_mode(), ThemeMode::Light);
            assert!(!cx.theme().is_dark());
            assert_eq!(cx.zp_colors(), light);
            assert_eq!(cx.theme().background, light.bench);
            assert_eq!(cx.theme().foreground, light.ink);
            assert_eq!(cx.theme().primary, light.ink);
            assert_eq!(cx.theme().primary_foreground, light.ink_inv);
            assert_eq!(cx.theme().danger, light.err_fg);
            assert_eq!(cx.theme().button_danger_foreground, light.err_fg);
            assert_eq!(cx.theme().warning, light.warn_fg);
            assert_eq!(cx.theme().success, light.live_fg);
            assert_eq!(cx.theme().overlay, light.scrim);
            assert_eq!(cx.theme().border, light.line);
            assert_eq!(cx.theme().muted_foreground, light.ink_3);
            assert_eq!(cx.theme().radius, px(6.0));
            assert_eq!(cx.theme().radius_lg, px(8.0));
            assert_eq!(cx.theme().font_size, px(BASE_REM_PX));
            assert!(!cx.theme().shadow);
            assert!(!cx.theme().focus_ring);

            apply_theme(ThemeMode::Dark, cx);
            let dark = ColorTokens::dark();
            assert_eq!(cx.zp_mode(), ThemeMode::Dark);
            assert!(cx.theme().is_dark());
            assert_eq!(cx.zp_colors(), dark);
            assert_eq!(cx.theme().background, dark.bench);
            assert_eq!(cx.theme().foreground, dark.ink);
            assert_eq!(cx.theme().popover, dark.slab);
            assert_eq!(cx.theme().border, dark.line);
            assert_eq!(cx.theme().muted_foreground, dark.ink_3);
            assert!(!cx.theme().shadow);
            assert!(!cx.theme().focus_ring);

            apply_theme(ThemeMode::Light, cx);
            assert_eq!(cx.zp_mode(), ThemeMode::Light);
            assert_eq!(cx.theme().background, light.bench);
        });
    }

    #[test]
    fn tabular_nums_features_enables_tnum_opentype_tag() {
        let features = tabular_nums_features();
        assert_eq!(features.tag_value_list(), &[("tnum".to_owned(), 1)]);
    }
}
