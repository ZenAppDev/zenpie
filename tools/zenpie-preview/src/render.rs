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
    "settings:about",
];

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
        PageId::Settings(SettingsSection::About),
    ]
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PreviewTheme {
    pub name: &'static str,
    pub preset: ThemePreset,
    pub appearance: AppearanceMode,
    pub accent: AccentPreset,
}

impl PreviewTheme {
    pub const LIGHT: Self = Self {
        name: "light",
        preset: ThemePreset::GoogleLight,
        appearance: AppearanceMode::Light,
        accent: AccentPreset::GoogleBlue,
    };

    pub const DARK: Self = Self {
        name: "dark",
        preset: ThemePreset::GoogleDark,
        appearance: AppearanceMode::Dark,
        accent: AccentPreset::GoogleBlue,
    };

    pub const GLASS_LIGHT: Self = Self {
        name: "glass",
        preset: ThemePreset::SakuraGlass,
        appearance: AppearanceMode::Light,
        accent: AccentPreset::GoogleBlue,
    };

    pub const GLASS_DARK: Self = Self {
        name: "glass-dark",
        preset: ThemePreset::FrostedObsidian,
        appearance: AppearanceMode::Dark,
        accent: AccentPreset::GoogleBlue,
    };

    pub const CORE_PRESETS: &'static [Self] =
        &[Self::LIGHT, Self::DARK, Self::GLASS_LIGHT, Self::GLASS_DARK];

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
                    accent: AccentPreset::GoogleBlue,
                })
            }
        }
    }

    pub fn palette(self) -> Palette {
        let dark = self
            .appearance
            .resolve_dark(self.preset, self.preset.is_dark());
        Palette::resolve(self.preset, self.accent, dark)
    }

    pub fn mode(self) -> ThemeMode {
        if self.palette().is_dark() {
            ThemeMode::Dark
        } else {
            ThemeMode::Light
        }
    }
}

#[derive(Debug, Clone)]
pub struct PageRenderRequest {
    pub page: PageId,
    pub theme: PreviewTheme,
    pub drawer: bool,
    pub width: f32,
    pub height: f32,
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

#[derive(Debug, Clone)]
pub struct RenderedFrame {
    pub width: u32,
    pub height: u32,
    pub distinct_colors: usize,
    pub non_background_pixels: usize,
    pub png_bytes: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShotSummary {
    pub target: String,
    pub theme: String,
    pub width: u32,
    pub height: u32,
    pub distinct_colors: usize,
    pub non_background_pixels: usize,
    pub png_bytes: usize,
    pub output_path: Option<String>,
}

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

fn preview_prefs(theme: PreviewTheme) -> DesktopPrefs {
    DesktopPrefs {
        theme_preset: theme.preset,
        appearance_mode: theme.appearance,
        accent: theme.accent,
        reduce_motion: true,
        ..DesktopPrefs::default()
    }
}

fn render_offscreen_app(
    width: f32,
    height: f32,
    scale: f32,
    theme: PreviewTheme,
    transparent: bool,
    target_label: &str,
    app: &mut impl App,
) -> Result<RenderedFrame> {
    let scale = scale.clamp(1.0, 3.0);
    let palette = theme.palette();
    let cpui_theme = palette_to_cpui_theme(&palette, true);
    let fonts = build_font_set(None, None);

    let mut target = Offscreen::with_fonts(width, height, scale, &fonts).map_err(|e| {
        PreviewError::InvalidDocument(format!("创建 {target_label} Offscreen 渲染目标失败：{e}"))
    })?;
    if transparent {
        target = target.transparent(true);
    }
    let mut ctx = Context::new(cpui_theme);
    ctx.set_locale(Locale::zh_cn());

    ctx.frame(&mut target, app);
    ctx.frame(&mut target, app);

    let snap = target.snapshot();
    let (distinct_colors, non_background_pixels) = measure_snapshot(snap);
    let png_bytes = encode_snapshot_png(snap, transparent)?;
    Ok(RenderedFrame {
        width: snap.width,
        height: snap.height,
        distinct_colors,
        non_background_pixels,
        png_bytes,
    })
}

pub fn render_desktop_page(req: &PageRenderRequest) -> Result<RenderedFrame> {
    let mut view = ShellView::new(req.page.clone(), req.theme.mode(), req.drawer)
        .with_preview_live()
        .with_preview_appearance(
            req.theme.preset,
            req.theme.appearance,
            req.theme.accent,
            true,
        );
    render_offscreen_app(
        req.width,
        req.height,
        req.scale,
        req.theme,
        false,
        "桌面页面",
        &mut view,
    )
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

pub fn render_tray_popover(
    theme: PreviewTheme,
    tab: PopoverTab,
    edge: PopoverAnchorEdge,
    scale: f32,
) -> Result<RenderedFrame> {
    let mut view = TrayPopoverView::new(
        TrayStore::new(TraySnapshot::demo()),
        preview_prefs(theme),
        edge,
        Arc::new(|_| {}),
        Arc::new(|| {}),
    );
    view.set_tab(tab);
    let mut app = PopoverApp(view);
    render_offscreen_app(
        POPOVER_WIDTH,
        fixed_popover_height(1.0),
        scale,
        theme,
        true,
        "托盘浮窗",
        &mut app,
    )
}

pub fn render_tray_menu(theme: PreviewTheme, scale: f32) -> Result<RenderedFrame> {
    let mut app = MenuApp(TrayMenuView::new(
        TrayStore::new(TraySnapshot::demo()),
        preview_prefs(theme),
        Arc::new(|_| {}),
        Arc::new(|| {}),
    ));
    render_offscreen_app(
        QUICK_MENU_WIDTH,
        desired_quick_menu_height(1.0),
        scale,
        theme,
        true,
        "托盘菜单",
        &mut app,
    )
}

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

pub fn page_filename_slug(key: &str) -> String {
    key.replace(':', "-")
}
