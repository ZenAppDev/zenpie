//! CPUI `Offscreen` headless renderer and PNG exporter for all 17 stable ZenPie desktop pages,
//! theme presets (`light` / `dark` / `glass` / all 14 `ThemePreset`s), and system tray popups.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use cpui::{App, Bitmap, ClipboardImage, Context, Locale, Offscreen, Snapshot, Ui};
use serde::{Deserialize, Serialize};
use zenpie_desktop::prefs::DesktopPrefs;
use zenpie_desktop::shell::{PageId, SettingsSection};
use zenpie_desktop::tokens::{AccentPreset, AppearanceMode, Palette, ThemeMode, ThemePreset, size};
use zenpie_desktop::tray::{
    POPOVER_WIDTH, PopoverAnchorEdge, QUICK_MENU_WIDTH, TraySnapshot, TrayStore,
};
use zenpie_desktop::tray_popover::{
    PopoverTab, TrayMenuView, TrayPopoverView, desired_quick_menu_height, fixed_popover_height,
};
use zenpie_desktop::ui::{ShellView, build_font_set, palette_to_cpui_theme};

use crate::{PreviewError, Result};

/// All 17 stable desktop page keys preserved across CLI, `desktop.json`, and CI smoke harnesses.
pub const STABLE_PAGE_KEYS: &[&str] = &[
    "overview",
    "agents",
    "mcp",
    "skills",
    "rules",
    "providers",
    "routing",
    "gateway",
    "usage",
    "requests",
    "logs",
    "plugins",
    "settings:appearance",
    "settings:network",
    "settings:general",
    "settings:sync",
    "settings:storage",
];

/// Return all 17 stable [`PageId`] values in canonical display order.
pub fn all_stable_pages() -> Vec<PageId> {
    vec![
        PageId::Overview,
        PageId::Agents,
        PageId::Mcp,
        PageId::Skills,
        PageId::GlobalRules,
        PageId::Providers,
        PageId::Routing,
        PageId::Gateway,
        PageId::Usage,
        PageId::Requests,
        PageId::Logs,
        PageId::Plugins,
        PageId::Settings(SettingsSection::Appearance),
        PageId::Settings(SettingsSection::Network),
        PageId::Settings(SettingsSection::General),
        PageId::Settings(SettingsSection::Sync),
        PageId::Settings(SettingsSection::Storage),
    ]
}

/// Resolved theme configuration for headless CPUI rendering.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PreviewTheme {
    /// Short stable label used in filenames and JSON reports.
    pub name: &'static str,
    /// ZenPie curated theme preset.
    pub preset: ThemePreset,
    /// Light / Dark polarity override.
    pub appearance: AppearanceMode,
    /// Accent color preset.
    pub accent: AccentPreset,
}

impl PreviewTheme {
    /// Standard light theme (`GraphiteLight`).
    pub const LIGHT: Self = Self {
        name: "light",
        preset: ThemePreset::GraphiteLight,
        appearance: AppearanceMode::Light,
        accent: AccentPreset::Graphite,
    };

    /// Standard dark theme (`GraphiteDark`).
    pub const DARK: Self = Self {
        name: "dark",
        preset: ThemePreset::GraphiteDark,
        appearance: AppearanceMode::Dark,
        accent: AccentPreset::Graphite,
    };

    /// Translucent light glass gradient theme (`SakuraGlass`).
    pub const GLASS_LIGHT: Self = Self {
        name: "glass",
        preset: ThemePreset::SakuraGlass,
        appearance: AppearanceMode::Light,
        accent: AccentPreset::Graphite,
    };

    /// Translucent dark frosted glass theme (`FrostedObsidian` / 磨砂黑曜).
    pub const GLASS_DARK: Self = Self {
        name: "glass-dark",
        preset: ThemePreset::FrostedObsidian,
        appearance: AppearanceMode::Dark,
        accent: AccentPreset::Graphite,
    };

    /// Core theme presets swept by `--all-themes`.
    pub const CORE_PRESETS: &'static [Self] =
        &[Self::LIGHT, Self::DARK, Self::GLASS_LIGHT, Self::GLASS_DARK];

    /// Parse a CLI theme identifier (`light`, `dark`, `glass`, `glass-dark`, or any of the
    /// 14 [`ThemePreset`] keys).
    pub fn parse(raw: &str) -> Result<Self> {
        let key = raw.trim().to_ascii_lowercase();
        match key.as_str() {
            "light" => Ok(Self::LIGHT),
            "dark" => Ok(Self::DARK),
            "glass" | "glass-light" | "glass_light" | "sakura" => Ok(Self::GLASS_LIGHT),
            "glass-dark" | "glass_dark" | "obsidian" => Ok(Self::GLASS_DARK),
            other => {
                let normalized = other.replace('-', "_");
                let preset = ThemePreset::parse(&normalized).ok_or_else(|| {
                    PreviewError::InvalidDocument(format!(
                        "未知主题 `{raw}`（支持 light / dark / glass / glass-dark 或 14 套 ThemePreset key，兼容 `-` 与 `_`）"
                    ))
                })?;
                let appearance = if preset.is_dark() {
                    AppearanceMode::Dark
                } else {
                    AppearanceMode::Light
                };
                Ok(Self {
                    name: preset.as_key(),
                    preset,
                    appearance,
                    accent: AccentPreset::Graphite,
                })
            }
        }
    }

    /// Resolve the effective ZenPie [`Palette`].
    pub fn palette(self) -> Palette {
        let dark = self
            .appearance
            .resolve_dark(self.preset, self.preset.is_dark());
        Palette::resolve(self.preset, self.accent, dark)
    }

    /// Base [`ThemeMode`] for constructing `ShellView`.
    pub fn mode(self) -> ThemeMode {
        if self.palette().is_dark() {
            ThemeMode::Dark
        } else {
            ThemeMode::Light
        }
    }
}

/// Request parameters for rendering a desktop page in CPUI `Offscreen`.
#[derive(Debug, Clone)]
pub struct PageRenderRequest {
    /// Target page (`PageId`).
    pub page: PageId,
    /// Resolved theme preset.
    pub theme: PreviewTheme,
    /// Open initial drawer (`--drawer`).
    pub drawer: bool,
    /// Logical window width in pixels.
    pub width: f32,
    /// Logical window height in pixels.
    pub height: f32,
    /// Display scale factor (`1.0` or `2.0`).
    pub scale: f32,
}

impl Default for PageRenderRequest {
    fn default() -> Self {
        Self {
            page: PageId::Overview,
            theme: PreviewTheme::LIGHT,
            drawer: false,
            width: size::DEFAULT_WINDOW.0,
            height: size::DEFAULT_WINDOW.1,
            scale: 1.0,
        }
    }
}

/// Pixel metrics & PNG output from an offscreen CPUI render.
#[derive(Debug, Clone)]
pub struct RenderedFrame {
    /// Physical image width in pixels.
    pub width: u32,
    /// Physical image height in pixels.
    pub height: u32,
    /// Number of distinct RGB colors sampled across the frame.
    pub distinct_colors: usize,
    /// Number of pixels differing from the top-left corner background pixel.
    pub non_background_pixels: usize,
    /// Encoded PNG bytes.
    pub png_bytes: Vec<u8>,
}

/// Serializable metadata emitted by `--json` for rendered PNG screenshots.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShotSummary {
    /// Stable target key (`overview`, `settings:appearance`, `tray-popover`, `tray-menu`).
    pub target: String,
    /// Theme preset name.
    pub theme: String,
    /// Physical PNG width in pixels.
    pub width: u32,
    /// Physical PNG height in pixels.
    pub height: u32,
    /// Distinct RGB colors in the rendered frame.
    pub distinct_colors: usize,
    /// Pixels differing from corner background.
    pub non_background_pixels: usize,
    /// PNG file size in bytes.
    pub png_bytes: usize,
    /// Output PNG path on disk (when written).
    pub output_path: Option<String>,
}

/// Parse a `WxH` size string (e.g. `1240x800`) enforcing minimum window bounds.
pub fn parse_window_size(raw: &str) -> Result<(f32, f32)> {
    let (w_str, h_str) = raw
        .split_once('x')
        .ok_or_else(|| PreviewError::InvalidDocument(format!("尺寸 `{raw}` 应形如 1240x800")))?;
    let parse_dim = |s: &str| {
        s.trim()
            .parse::<f32>()
            .ok()
            .filter(|v| v.is_finite() && *v > 0.0)
            .ok_or_else(|| PreviewError::InvalidDocument(format!("尺寸 `{raw}` 不合法")))
    };
    let w = parse_dim(w_str)?.max(size::MIN_WINDOW.0);
    let h = parse_dim(h_str)?.max(size::MIN_WINDOW.1);
    Ok((w, h))
}

/// Convert a CPUI [`Snapshot`] (`0xAARRGGBB`) into straight 8-bit RGBA bytes and encode as PNG.
pub fn encode_snapshot_png(snapshot: &Snapshot, transparent: bool) -> Result<Vec<u8>> {
    if snapshot.width == 0 || snapshot.height == 0 || snapshot.pixels.is_empty() {
        return Err(PreviewError::InvalidDocument("无头渲染输出为空帧".into()));
    }
    let mut rgba = Vec::with_capacity(snapshot.pixels.len() * 4);
    for &px in &snapshot.pixels {
        let a = if transparent { (px >> 24) as u8 } else { 0xFF };
        let (mut r, mut g, mut b) = ((px >> 16) as u8, (px >> 8) as u8, px as u8);
        if transparent && a > 0 && a < 255 {
            let alpha = u32::from(a);
            r = ((u32::from(r) * 255 + alpha / 2) / alpha).min(255) as u8;
            g = ((u32::from(g) * 255 + alpha / 2) / alpha).min(255) as u8;
            b = ((u32::from(b) * 255 + alpha / 2) / alpha).min(255) as u8;
        }
        rgba.extend_from_slice(&[r, g, b, a]);
    }
    let bitmap = Bitmap::from_rgba(snapshot.width, snapshot.height, rgba)
        .ok_or_else(|| PreviewError::InvalidDocument("像素缓冲与图像尺寸不匹配".into()))?;
    let image = ClipboardImage::from_bitmap(&bitmap)
        .ok_or_else(|| PreviewError::InvalidDocument("PNG 编码失败".into()))?;
    Ok(image.into_png())
}

fn measure_snapshot(snapshot: &Snapshot) -> (usize, usize) {
    let Some(&bg) = snapshot.pixels.first() else {
        return (0, 0);
    };
    let mut colors = BTreeSet::new();
    let mut non_bg = 0usize;
    let step = (snapshot.pixels.len() / 20_000).max(1);
    for (idx, &px) in snapshot.pixels.iter().enumerate() {
        if px != bg {
            non_bg += 1;
        }
        if idx % step == 0 {
            colors.insert(px & 0x00FF_FFFF);
        }
    }
    (colors.len(), non_bg)
}

/// Render a ZenPie desktop [`PageId`] headlessly using `cpui::Offscreen` + `cpui::Context`.
pub fn render_desktop_page(req: &PageRenderRequest) -> Result<RenderedFrame> {
    let scale = req.scale.clamp(1.0, 3.0);
    let palette = req.theme.palette();
    let cpui_theme = palette_to_cpui_theme(&palette, true);
    let fonts = build_font_set(None, None);

    let mut target = Offscreen::with_fonts(req.width, req.height, scale, &fonts)
        .map_err(|e| PreviewError::InvalidDocument(format!("创建 Offscreen 渲染目标失败：{e}")))?;
    let mut ctx = Context::new(cpui_theme);
    ctx.set_locale(Locale::zh_cn());

    let mut view = ShellView::new(req.page.clone(), req.theme.mode(), req.drawer)
        .with_preview_live()
        .with_preview_appearance(
            req.theme.preset,
            req.theme.appearance,
            req.theme.accent,
            true,
        );

    // Run two frames so initial layout measurements and theme sync settle completely.
    ctx.frame(&mut target, &mut view);
    ctx.frame(&mut target, &mut view);

    let snap = target.snapshot();
    let (distinct_colors, non_background_pixels) = measure_snapshot(snap);
    let png_bytes = encode_snapshot_png(snap, false)?;
    Ok(RenderedFrame {
        width: snap.width,
        height: snap.height,
        distinct_colors,
        non_background_pixels,
        png_bytes,
    })
}

struct PopoverApp(TrayPopoverView);
impl App for PopoverApp {
    fn ui(&mut self, ui: &mut Ui<'_>) {
        self.0.render_ui(ui);
    }
}

struct MenuApp(TrayMenuView);
impl App for MenuApp {
    fn ui(&mut self, ui: &mut Ui<'_>) {
        self.0.render_ui(ui);
    }
}

/// Render the `440×392` CPUI system tray mini popover headlessly with per-pixel alpha.
pub fn render_tray_popover(
    theme: PreviewTheme,
    tab: PopoverTab,
    edge: PopoverAnchorEdge,
    scale: f32,
) -> Result<RenderedFrame> {
    let scale = scale.clamp(1.0, 3.0);
    let palette = theme.palette();
    let cpui_theme = palette_to_cpui_theme(&palette, true);
    let fonts = build_font_set(None, None);
    let height = fixed_popover_height(1.0);

    let mut target = Offscreen::with_fonts(POPOVER_WIDTH, height, scale, &fonts)
        .map_err(|e| PreviewError::InvalidDocument(format!("创建托盘浮窗 Offscreen 失败：{e}")))?
        .transparent(true);
    let mut ctx = Context::new(cpui_theme);
    ctx.set_locale(Locale::zh_cn());

    let prefs = DesktopPrefs {
        theme_preset: theme.preset,
        appearance_mode: theme.appearance,
        accent: theme.accent,
        reduce_motion: true,
        ..DesktopPrefs::default()
    };
    let mut view = TrayPopoverView::new(
        TrayStore::new(TraySnapshot::demo()),
        prefs,
        edge,
        Arc::new(|_| {}),
        Arc::new(|| {}),
    );
    view.set_tab(tab);
    let mut app = PopoverApp(view);
    ctx.frame(&mut target, &mut app);
    ctx.frame(&mut target, &mut app);

    let snap = target.snapshot();
    let (distinct_colors, non_background_pixels) = measure_snapshot(snap);
    let png_bytes = encode_snapshot_png(snap, true)?;
    Ok(RenderedFrame {
        width: snap.width,
        height: snap.height,
        distinct_colors,
        non_background_pixels,
        png_bytes,
    })
}

/// Render the `248×252` CPUI system tray right-click quick menu headlessly with per-pixel alpha.
pub fn render_tray_menu(theme: PreviewTheme, scale: f32) -> Result<RenderedFrame> {
    let scale = scale.clamp(1.0, 3.0);
    let palette = theme.palette();
    let cpui_theme = palette_to_cpui_theme(&palette, true);
    let fonts = build_font_set(None, None);
    let height = desired_quick_menu_height(1.0);

    let mut target = Offscreen::with_fonts(QUICK_MENU_WIDTH, height, scale, &fonts)
        .map_err(|e| PreviewError::InvalidDocument(format!("创建托盘菜单 Offscreen 失败：{e}")))?
        .transparent(true);
    let mut ctx = Context::new(cpui_theme);
    ctx.set_locale(Locale::zh_cn());

    let prefs = DesktopPrefs {
        theme_preset: theme.preset,
        appearance_mode: theme.appearance,
        accent: theme.accent,
        reduce_motion: true,
        ..DesktopPrefs::default()
    };
    let mut app = MenuApp(TrayMenuView::new(
        TrayStore::new(TraySnapshot::demo()),
        prefs,
        Arc::new(|_| {}),
        Arc::new(|| {}),
    ));
    ctx.frame(&mut target, &mut app);
    ctx.frame(&mut target, &mut app);

    let snap = target.snapshot();
    let (distinct_colors, non_background_pixels) = measure_snapshot(snap);
    let png_bytes = encode_snapshot_png(snap, true)?;
    Ok(RenderedFrame {
        width: snap.width,
        height: snap.height,
        distinct_colors,
        non_background_pixels,
        png_bytes,
    })
}

/// Write rendered PNG bytes to `path`, creating parent directories automatically.
pub fn write_png_file(path: &Path, frame: &RenderedFrame) -> Result<PathBuf> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent).map_err(|source| PreviewError::Io {
            context: format!("创建截图输出目录失败：{}", parent.display()),
            source,
        })?;
    }
    std::fs::write(path, &frame.png_bytes).map_err(|source| PreviewError::Io {
        context: format!("写入 PNG 截图失败：{}", path.display()),
        source,
    })?;
    Ok(path.to_path_buf())
}

/// Sanitize a page key (`settings:appearance` -> `settings-appearance`) for safe cross-platform filenames.
pub fn page_filename_slug(key: &str) -> String {
    key.replace(':', "-")
}
